//! Simple Voice Chat 原生 UDP 探測（2.1.0 任務 9）：對使用者在畫面確認的單一端點，送官方語音服務的
//! ping 封包，只有「從預期位址回來、長度與格式正確、帶著本次識別碼與時間」的回應才算通過。
//! 依公開協定獨立實作（未打包或複製官方 CLI 程式碼）：請求＝0xFF、固定檢查 UUID
//! （58bc9ae9-c7a8-45e4-a11c-efbb67199425）、長度 24 的 VarInt、本次隨機 16 位元組識別碼＋8 位元組大端毫秒時間；
//! 語音服務在 `allow_pings=true`（預設）時原樣回傳那 24 位元組。
//! 最多三次、每次一秒；含名稱查詢的總時間上限五秒。名稱查詢交給單一常駐工作者（同時最多一個查詢、
//! 佇列長度一），到期就先回報，過期的查詢不再發封包，也不會每次逾時就多開一條執行緒。
//! 結果只說「從執行平台的這台電腦測得」，不自稱外網。
use crate::{Result, UserError};
use serde_json::{Value, json};
use std::{
    io,
    net::{IpAddr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket},
    sync::{
        Mutex, OnceLock,
        mpsc::{self, SyncSender, TrySendError},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// 官方 ping 檢查碼 58bc9ae9-c7a8-45e4-a11c-efbb67199425（大端位元組）。
pub const CHECK_V1: [u8; 16] = [0x58, 0xbc, 0x9a, 0xe9, 0xc7, 0xa8, 0x45, 0xe4, 0xa1, 0x1c, 0xef, 0xbb, 0x67, 0x19, 0x94, 0x25];
const MAGIC: u8 = 0xFF;
const PAYLOAD: usize = 24;

/// 探測上限：預設三次、每次一秒、總共五秒（含名稱查詢）。
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub attempts: u32,
    pub attempt: Duration,
    pub total: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Limits { attempts: 3, attempt: Duration::from_secs(1), total: Duration::from_secs(5) }
    }
}

type Resolve = Box<dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send>;
struct Job {
    host: String,
    port: u16,
    deadline: Instant,
    reply: mpsc::Sender<io::Result<Vec<SocketAddr>>>,
}

/// 名稱查詢工作者：一條常駐執行緒，佇列長度一。前一個查詢卡住時，新的請求最多排一個，再多就直接回「忙碌」。
pub struct Dns {
    tx: Mutex<SyncSender<Job>>,
}
impl Dns {
    pub fn new(resolve: impl Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + 'static) -> Dns {
        let resolve: Resolve = Box::new(resolve);
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        // 建不出執行緒時不當掉：接收端隨著閉包一起丟掉，之後的查詢都回「出錯」。
        let _ = std::thread::Builder::new()
            .name("mchub-voice-dns".into())
            .spawn(move || {
                for job in rx {
                    // 已經過期（呼叫端早就回報逾時）：不查、也不會有人拿結果去發封包。
                    if Instant::now() >= job.deadline {
                        let _ = job.reply.send(Err(io::Error::new(io::ErrorKind::TimedOut, "expired")));
                        continue;
                    }
                    let _ = job.reply.send(resolve(&job.host, job.port));
                }
            });
        Dns { tx: Mutex::new(tx) }
    }
    /// 平台共用的系統名稱查詢。
    pub fn system() -> &'static Dns {
        static SYSTEM: OnceLock<Dns> = OnceLock::new();
        SYSTEM.get_or_init(|| Dns::new(|h, p| (h, p).to_socket_addrs().map(|a| a.collect())))
    }
    fn lookup(&self, host: &str, port: u16, deadline: Instant) -> std::result::Result<Vec<SocketAddr>, &'static str> {
        let (reply, rx) = mpsc::channel();
        let job = Job { host: host.to_string(), port, deadline, reply };
        match self.tx.lock().unwrap_or_else(|e| e.into_inner()).try_send(job) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return Err("busy"),
            Err(TrySendError::Disconnected(_)) => return Err("error"),
        }
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(a)) => Ok(a),
            Ok(Err(e)) if e.kind() == io::ErrorKind::TimedOut => Err("timeout"),
            Ok(Err(_)) => Err("error"),
            Err(mpsc::RecvTimeoutError::Timeout) => Err("timeout"),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("error"),
        }
    }
}

fn random_id() -> [u8; 16] {
    use std::hash::{BuildHasher, RandomState};
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut out = [0u8; 16];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let v = RandomState::new().hash_one((SystemTime::now(), i, SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        chunk.copy_from_slice(&v.to_le_bytes());
    }
    out
}
fn now_millis() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
fn request(id: &[u8; 16], ts: i64) -> Vec<u8> {
    let mut b = Vec::with_capacity(1 + 16 + 1 + PAYLOAD);
    b.push(MAGIC);
    b.extend_from_slice(&CHECK_V1);
    b.push(PAYLOAD as u8); // VarInt(24) 只有一個位元組
    b.extend_from_slice(id);
    b.extend_from_slice(&ts.to_be_bytes());
    b
}

/// 主機：IPv4、`[IPv6]` 或不含冒號的主機名稱；不收網址、空白或多筆。
fn parse_host(raw: &str) -> Result<(String, Option<IpAddr>)> {
    let bad = || UserError::new("要檢查的位址格式不對：請填一個主機名稱或 IP（IPv6 請加中括號）。");
    let h = raw.trim();
    if h.is_empty() || h.len() > 253 || h.contains("://") || h.chars().any(|c| c.is_control() || c.is_whitespace() || ",;/\\#?@".contains(c)) {
        return Err(bad());
    }
    if let Some(inner) = h.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        let ip: Ipv6Addr = inner.parse().map_err(|_| bad())?;
        return Ok((format!("[{ip}]"), Some(IpAddr::V6(ip))));
    }
    // 沒加中括號的冒號：可能是 IPv6，也可能是「主機:埠」寫錯地方；不猜，請使用者寫清楚。
    if h.contains(':') {
        return Err(bad());
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return Ok((ip.to_string(), Some(ip)));
    }
    // 只有數字和點、卻不是正常 IPv4（例如 1.2.3、010.0.0.1、2130706433）：系統可能把它當成別的 IP，不猜。
    if h.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return Err(bad());
    }
    let h = h.strip_suffix('.').unwrap_or(h);
    let label_ok = |l: &str| !l.is_empty() && l.len() <= 63 && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') && !l.starts_with('-') && !l.ends_with('-');
    if !h.split('.').all(label_ok) {
        return Err(bad());
    }
    Ok((h.to_ascii_lowercase(), None))
}

/// 用平台共用的名稱查詢與預設上限探測。
pub fn probe(host: &str, port: u16) -> Result<Value> {
    probe_with(host, port, Dns::system(), &Limits::default())
}

/// 探測一個端點。輸入格式錯才回 Err；查不到、送不出、沒回應都是 `state` 的結果。
pub fn probe_with(host: &str, port: u16, dns: &Dns, limits: &Limits) -> Result<Value> {
    let start = Instant::now();
    if port == 0 {
        return Err(UserError::new("語音埠要是 1 到 65535。"));
    }
    let (host, literal) = parse_host(host)?;
    let endpoint = format!("{host}:{port}");
    let deadline = start + limits.total;
    let elapsed = || start.elapsed().as_millis() as u64;
    let done = |state: &str, resolved: Option<SocketAddr>, attempts: u32, detail: String| {
        json!({"state":state,"endpoint":endpoint,"resolved_address":resolved.map(|a| a.to_string()),"elapsed_ms":elapsed(),"attempts":attempts,
            "source":"this_computer","source_label":"從執行平台的這台電腦測得（不是外網）","detail":detail})
    };
    // ---- 名稱查詢（IP 直接用） ----
    let addrs = match literal {
        Some(ip) => vec![SocketAddr::new(ip, port)],
        None => match dns.lookup(&host, port, deadline) {
            Ok(a) => a,
            Err("timeout") => return Ok(done("timeout", None, 0, format!("在 {} 秒內查不到「{host}」的 IP 位址（DNS 查詢太久），沒有送出檢測封包。", limits.total.as_secs()))),
            Err("busy") => return Ok(done("error", None, 0, "上一個主機位址查詢還沒結束，請稍後再試。".into())),
            Err(_) => return Ok(done("error", None, 0, format!("查不到「{host}」的 IP 位址，請確認主機名稱。"))),
        },
    };
    let Some(addr) = addrs.iter().find(|a| a.is_ipv4()).or_else(|| addrs.first()).copied() else {
        return Ok(done("error", None, 0, format!("「{host}」沒有可用的位址。")));
    };
    if Instant::now() >= deadline {
        return Ok(done("timeout", Some(addr), 0, "查詢主機位址用完了檢測時間，沒有送出檢測封包。".into()));
    }
    // ---- UDP ----
    let bind: SocketAddr = if addr.is_ipv6() { "[::]:0".parse().unwrap() } else { "0.0.0.0:0".parse().unwrap() };
    let socket = match UdpSocket::bind(bind) {
        Ok(s) => s,
        Err(e) => return Ok(done("error", Some(addr), 0, format!("這台電腦無法開啟 UDP 傳送（{e}）。"))),
    };
    let mut attempts = 0;
    // 64 KiB：比 UDP 最大封包還大，收到奇怪的大封包也不會讓接收出錯。
    let mut buf = vec![0u8; 65536];
    while attempts < limits.attempts && Instant::now() < deadline {
        attempts += 1;
        let (id, ts) = (random_id(), now_millis());
        if let Err(e) = socket.send_to(&request(&id, ts), addr) {
            return Ok(done("error", Some(addr), attempts, format!("送不出 UDP 封包（{e}）；這台電腦的網路設定可能不允許連到這個位址。")));
        }
        let sent = Instant::now();
        let until = (sent + limits.attempt).min(deadline);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if let Err(e) = socket.set_read_timeout(Some(left.max(Duration::from_millis(1)))) {
                return Ok(done("error", Some(addr), attempts, format!("無法設定等待時間（{e}）。")));
            }
            match socket.recv_from(&mut buf) {
                Ok((n, from)) => {
                    // 只接受：預期位址與埠、恰好 24 位元組、本次識別碼與時間。其他（舊封包、別人、短包）丟掉繼續等。
                    if from != addr || n != PAYLOAD || buf[..16] != id || buf[16..24] != ts.to_be_bytes() {
                        continue;
                    }
                    let rtt = sent.elapsed().as_millis() as u64;
                    let mut v = done("responded", Some(addr), attempts, format!("收到語音服務的正確回應（約 {rtt} 毫秒）：從這台電腦到 {endpoint} 的 UDP 路徑正常。這不代表外網玩家一定連得到。"));
                    v["rtt_ms"] = json!(rtt);
                    return Ok(v);
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => break,
                // Windows 收到「埠不可達」會在 recv 回報連線被重設；當成這次沒回應，繼續下一次。
                Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused) => {
                    std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(50)));
                }
                // 其他接收錯誤（例如對方送來的封包太大）：不算這次的回應，稍等後繼續等到這次的期限。
                Err(_) => std::thread::sleep(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(50))),
            }
        }
    }
    // 對公開位址或主機名稱檢查：很多家用路由器不支援「從家裡連自己的公開位址」（NAT 迴路），沒回應不代表外面的玩家連不到。
    let public = match literal {
        None => true,
        Some(IpAddr::V4(ip)) => !(ip.is_loopback() || ip.is_private() || ip.is_link_local()),
        Some(IpAddr::V6(ip)) => !(ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()),
    };
    let hairpin = if public { "另外，從開服電腦連自己的公開位址時，有些路由器本來就轉不回來，所以這裡沒回應不代表外面的玩家連不到；外網要請朋友實際測。" } else { "" };
    Ok(done(
        "timeout",
        Some(addr),
        attempts,
        format!("送了 {attempts} 次都沒有收到正確回應。可能是語音服務沒啟動、allow_pings 被關掉、埠或位址不對，或路徑中間被擋；平台無法判斷是哪一個。{hairpin}"),
    ))
}
