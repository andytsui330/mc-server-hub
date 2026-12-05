//! 2.1.0 任務 9：Simple Voice Chat 原生 UDP 探測、結果指紋與朋友回報。
//! 只用 127.0.0.1 上的小型 UDP 假服務與可注入的名稱查詢；不掃私有網路、不連外部服務、不碰防火牆。
use mc_hub_core::{voice_probe::{self, Dns, Limits}, voicechat};
use serde_json::{Value, json};
use std::{
    fs,
    net::{SocketAddr, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

static NEXT: AtomicU64 = AtomicU64::new(0);
fn temp(tag: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var_os("MCHUB_DATA_DIR").expect("tests require isolated MCHUB_DATA_DIR"));
    fs::create_dir_all(&base).unwrap();
    assert!(fs::canonicalize(&base).unwrap().starts_with(fs::canonicalize(std::env::temp_dir()).unwrap()));
    let d = base.join(format!("語音 探測-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))).join(tag);
    fs::create_dir_all(&d).unwrap();
    d
}

/// 官方檢查碼，從文字獨立換算（不引用產品常數）。
fn check_uuid() -> Vec<u8> {
    let hex: String = "58bc9ae9-c7a8-45e4-a11c-efbb67199425".chars().filter(|c| *c != '-').collect();
    (0..32).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Echo,
    Silent,
    WrongSource,
    OldId,
    Short,
    WrongTime,
    LongerPrefix,
    Late,
    GarbageThenEcho,
}
struct Fake {
    addr: SocketAddr,
    got: Arc<Mutex<Vec<Vec<u8>>>>,
}
/// 127.0.0.1 上的假語音服務：記下收到的每個封包，依模式回應。閒置 4 秒自動結束。
fn fake(mode: Mode) -> Fake {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    let other = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = s.local_addr().unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let g = got.clone();
    std::thread::spawn(move || {
        s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let mut buf = [0u8; 2048];
        while let Ok((n, from)) = s.recv_from(&mut buf) {
            let pkt = buf[..n].to_vec();
            g.lock().unwrap().push(pkt.clone());
            if n != 42 {
                continue;
            }
            let payload = &pkt[18..42];
            match mode {
                Mode::Echo => drop(s.send_to(payload, from)),
                Mode::Silent => {}
                Mode::Late => {
                    let p = payload.to_vec();
                    let s2 = s.try_clone().unwrap();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(300));
                        let _ = s2.send_to(&p, from);
                    });
                }
                Mode::WrongSource => drop(other.send_to(payload, from)),
                Mode::OldId => {
                    let mut p = payload.to_vec();
                    p[0] ^= 0xff;
                    drop(s.send_to(&p, from));
                }
                Mode::Short => drop(s.send_to(&payload[..23], from)),
                Mode::WrongTime => {
                    let mut p = payload.to_vec();
                    p[23] ^= 0x01;
                    drop(s.send_to(&p, from));
                }
                Mode::LongerPrefix => {
                    let mut p = payload.to_vec();
                    p.push(0);
                    drop(s.send_to(&p, from));
                }
                Mode::GarbageThenEcho => {
                    drop(s.send_to(b"hello", from));
                    drop(other.send_to(payload, from));
                    drop(s.send_to(payload, from));
                }
            }
        }
    });
    Fake { addr, got }
}
fn quick() -> Limits {
    Limits { attempts: 3, attempt: Duration::from_millis(200), total: Duration::from_secs(2) }
}
fn local_dns() -> Dns {
    Dns::new(|_, p| Ok(vec![SocketAddr::from(([127, 0, 0, 1], p))]))
}

#[test]
fn accepts_only_matching_svc_response() {
    let dns = local_dns();
    let f = fake(Mode::Echo);
    let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let r = voice_probe::probe_with("127.0.0.1", f.addr.port(), &dns, &quick()).unwrap();
    assert_eq!(r["state"], "responded", "{r}");
    assert_eq!(r["attempts"], 1);
    assert_eq!(r["resolved_address"], f.addr.to_string());
    assert_eq!(r["endpoint"], format!("127.0.0.1:{}", f.addr.port()));
    assert_eq!(r["source"], "this_computer");
    // 請求格式：0xFF＋官方檢查碼＋VarInt(24)＋16 位元組識別碼＋大端毫秒時間
    let pkt = f.got.lock().unwrap()[0].clone();
    assert_eq!(pkt.len(), 42);
    assert_eq!(pkt[0], 0xFF);
    assert_eq!(pkt[1..17].to_vec(), check_uuid());
    assert_eq!(pkt[17], 24);
    let ts = i64::from_be_bytes(pkt[34..42].try_into().unwrap());
    assert!((ts - before).abs() < 10_000, "時間戳記要是現在的毫秒");
    // 主機名稱：走名稱查詢
    let r = voice_probe::probe_with("voice.example.test", f.addr.port(), &dns, &quick()).unwrap();
    assert_eq!((r["state"].as_str(), r["resolved_address"].as_str()), (Some("responded"), Some(f.addr.to_string().as_str())));
    // 先收到雜訊、別人的封包，再收到正確回應：仍然通過
    let g = fake(Mode::GarbageThenEcho);
    assert_eq!(voice_probe::probe_with("127.0.0.1", g.addr.port(), &dns, &quick()).unwrap()["state"], "responded");

    // 錯來源、舊識別碼、短包、時間不符、前綴對但多一位元組：都不算，三次後逾時
    for mode in [Mode::WrongSource, Mode::OldId, Mode::Short, Mode::WrongTime, Mode::LongerPrefix] {
        let f = fake(mode);
        let r = voice_probe::probe_with("127.0.0.1", f.addr.port(), &dns, &quick()).unwrap();
        assert_eq!(r["state"], "timeout", "{r}");
        assert_eq!(r["attempts"], 3);
        // 每次的識別碼都不同
        let got = f.got.lock().unwrap().clone();
        assert_eq!(got.len(), 3);
        assert!(got[0][18..34] != got[1][18..34] && got[1][18..34] != got[2][18..34]);
    }
    // 格式不對的輸入直接拒絕，不送封包
    for bad in ["", "a b", "http://x", "x,y", "a\nb", "::1", "1.2.3.4:5"] {
        assert!(voice_probe::probe_with(bad, 24454, &dns, &quick()).is_err(), "{bad:?}");
    }
    assert!(voice_probe::probe_with("127.0.0.1", 0, &dns, &quick()).is_err());
    // IPv6 要加中括號
    if UdpSocket::bind("[::1]:0").is_ok() {
        let r = voice_probe::probe_with("[::1]", 9, &dns, &Limits { attempts: 1, attempt: Duration::from_millis(100), total: Duration::from_millis(500) }).unwrap();
        assert_ne!(r["state"], "responded");
        assert_eq!(r["endpoint"], "[::1]:9");
    }
}

#[test]
fn dns_timeout_reports_within_total_deadline() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let dns = Dns::new(move |_, p| {
        c.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_secs(6)); // 卡住的名稱查詢
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], p))])
    });
    let t = Instant::now();
    let r = voice_probe::probe_with("hang.example.test", 24454, &dns, &Limits::default()).unwrap();
    let took = t.elapsed();
    assert_eq!(r["state"], "timeout", "{r}");
    assert_eq!(r["attempts"], 0, "逾時的查詢不能再送 UDP");
    assert!(took >= Duration::from_millis(4900) && took <= Duration::from_millis(5700), "總時間要在五秒上限內回報：{took:?}");
    // 前一個查詢還卡著：下一個最多排隊一個，到期就回報；再下一個直接說忙碌，不另開執行緒
    let t = Instant::now();
    let short = Limits { attempts: 3, attempt: Duration::from_millis(200), total: Duration::from_millis(300) };
    assert_eq!(voice_probe::probe_with("queued.example.test", 24454, &dns, &short).unwrap()["state"], "timeout");
    assert!(t.elapsed() <= Duration::from_millis(900));
    let t = Instant::now();
    let busy = voice_probe::probe_with("third.example.test", 24454, &dns, &short).unwrap();
    assert_eq!(busy["state"], "error");
    assert!(busy["detail"].as_str().unwrap().contains("還沒結束"));
    assert!(t.elapsed() <= Duration::from_millis(200));
    // 卡住的查詢結束後：排隊那個已過期，不會再查；總共只查過一次
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 沒有回應的服務：預設最多三次、每次一秒
    let f = fake(Mode::Silent);
    let t = Instant::now();
    let r = voice_probe::probe_with("127.0.0.1", f.addr.port(), &local_dns(), &Limits::default()).unwrap();
    let took = t.elapsed();
    assert_eq!((r["state"].as_str(), r["attempts"].as_u64()), (Some("timeout"), Some(3)));
    assert_eq!(f.got.lock().unwrap().len(), 3);
    assert!(took >= Duration::from_millis(2900) && took <= Duration::from_millis(5700), "{took:?}");
    assert_eq!(Limits::default().attempts, 3);
    assert_eq!(Limits::default().total, Duration::from_secs(5));
}

// ---- 結果指紋與分層 ----
const PAPER_CFG: &str = "plugins/voicechat/voicechat-server.properties";
fn config(port: u16, bind: &str, voice_host: &str) -> Value {
    let d = temp("cfg");
    let p = d.join(PAPER_CFG);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, format!("port={port}\nbind_address={bind}\nvoice_host={voice_host}\nforce_voice_chat=false\n")).unwrap();
    voicechat::inspect_config(&d, "paper", b"server-port=25565\n").unwrap()
}
fn responded(endpoint: &str) -> Value {
    json!({"state":"responded","endpoint":endpoint,"resolved_address":endpoint,"elapsed_ms":12,"attempts":1,"source":"this_computer","detail":"ok"})
}

#[test]
fn probe_does_not_upgrade_local_to_wan() {
    let ctx = voicechat::context(Some("2.6.21"), &config(24454, "", ""), Some("s1"));
    // 對公開位址（NAT 迴路）測到回應：仍然只是「這台電腦」的檢測
    let e = voicechat::probe_evidence(&responded("203.0.113.5:24454"), "T3ST2A", &ctx, 1_000).unwrap();
    assert_eq!((e["source"].as_str(), e["network"].as_str(), e["kind"].as_str()), (Some("platform"), Some("this_computer"), Some("platform_probe")));
    let l = voicechat::layers(std::slice::from_ref(&e), &ctx);
    assert_eq!(l["local_udp"]["state"], "ok");
    assert_eq!(l["local_udp"]["source"], "platform");
    for k in ["lan", "wan", "two_way"] {
        assert_eq!(l[k]["state"], "unverified", "{k}: {l}");
    }
    // 結果自稱外網：拒收
    let mut forged = responded("203.0.113.5:24454");
    forged["source"] = json!("wan");
    assert!(voicechat::probe_evidence(&forged, "T3ST2A", &ctx, 1_000).is_err());
    // 真的探測一次（loopback）沒回應：只說無法確認，不診斷成防火牆或 CGNAT
    let f = fake(Mode::Silent);
    let r = voice_probe::probe_with("127.0.0.1", f.addr.port(), &local_dns(), &quick()).unwrap();
    let detail = r["detail"].as_str().unwrap();
    assert!(detail.contains("無法判斷"), "{detail}");
    assert!(!detail.contains("CGNAT") && !detail.contains("防火牆擋"), "{detail}");
    // 對公開位址或主機名稱沒回應：提醒路由器可能轉不回自己（不代表外網不通）
    let h = voice_probe::probe_with("voice.example.test", f.addr.port(), &local_dns(), &quick()).unwrap();
    assert!(h["detail"].as_str().unwrap().contains("路由器"), "{h}");
    assert!(!detail.contains("路由器"), "對 127.0.0.1 不需要這段：{detail}");
    // 對到別的埠（例如同機另一台伺服器）：只記錄，不算這台的本機 UDP
    let e2 = voicechat::probe_evidence(&r, "", &ctx, 2_000).unwrap();
    assert_eq!((e2["matches_server"].as_bool(), e2["test_id"].is_null()), (Some(false), true), "平台檢測不發朋友代號：{e2}");
    let l = voicechat::layers(&[e.clone(), e2], &ctx);
    assert_eq!(l["local_udp"]["state"], "ok", "別的埠不覆蓋這台的結果：{l}");
    // 同一台的埠沒回應：最新一次為準
    let fctx = voicechat::context(Some("2.6.21"), &config(f.addr.port(), "", ""), Some("s1"));
    let ok = voicechat::probe_evidence(&responded(&format!("127.0.0.1:{}", f.addr.port())), "", &fctx, 1_000).unwrap();
    let miss = voicechat::probe_evidence(&r, "", &fctx, 2_000).unwrap();
    let l = voicechat::layers(&[ok, miss], &fctx);
    assert_eq!(l["local_udp"]["state"], "no_response", "最新一次為準：{l}");
    assert_eq!(l["wan"]["state"], "unverified");
    // 平台檢測太多次也不會擠掉朋友的回報
    let rep = voicechat::user_report(&json!({"test_id":"ABC234","network":"wan","player_test":"ok"}), &["ABC234".into()], &ctx, 3_000).unwrap();
    let mut h = voicechat::push_history(&json!([]), rep);
    for i in 0..30 {
        h = voicechat::push_history(&h, voicechat::probe_evidence(&responded("127.0.0.1:24454"), "", &ctx, 4_000 + i).unwrap());
    }
    let arr = h.as_array().unwrap();
    assert_eq!((arr.len(), arr.iter().filter(|e| e["kind"] == "user_report").count()), (21, 1));
}

#[test]
fn probe_target_pairs_host_with_its_port_and_rejects_bad_ports() {
    let pick = |cfg: &Value, body: Value| voicechat::probe_target(cfg, &body);
    // 沒有對外位址：127.0.0.1＋實際語音埠
    assert_eq!(pick(&config(24454, "", ""), json!({})).unwrap(), ("127.0.0.1".into(), 24454));
    // 監聽特定 IP：檢查那個 IP
    assert_eq!(pick(&config(24454, "192.168.1.5", ""), json!({})).unwrap(), ("192.168.1.5".into(), 24454));
    // 對外位址有埠：主機和對外埠成對；自己填 127.0.0.1 就用本機語音埠，不用對外埠
    let fwd = config(24454, "", "mc.example.com:30000");
    assert_eq!(pick(&fwd, json!({})).unwrap(), ("mc.example.com".into(), 30000));
    assert_eq!(pick(&fwd, json!({"host":"127.0.0.1"})).unwrap(), ("127.0.0.1".into(), 24454));
    assert_eq!(pick(&fwd, json!({"host":"MC.example.com"})).unwrap().1, 30000);
    // 對外位址沒寫埠：用實際語音埠
    assert_eq!(pick(&config(24460, "", "mc.example.com"), json!({})).unwrap(), ("mc.example.com".into(), 24460));
    // 埠可以是數字或數字字串；其他拒絕
    assert_eq!(pick(&fwd, json!({"host":"127.0.0.1","port":"24455"})).unwrap().1, 24455);
    for bad in [json!("abc"), json!(0), json!(70000), json!(true)] {
        assert!(pick(&fwd, json!({"port":bad})).is_err(), "{bad}");
    }
}

#[test]
fn probe_rejects_late_replies_and_survives_closed_ports() {
    let dns = local_dns();
    // 每個回應都晚到（落在下一次嘗試）：舊回應不算，最後逾時
    let f = fake(Mode::Late);
    let r = voice_probe::probe_with("127.0.0.1", f.addr.port(), &dns, &quick()).unwrap();
    assert_eq!((r["state"].as_str(), r["attempts"].as_u64()), (Some("timeout"), Some(3)), "{r}");
    // 沒人在聽的埠（Windows 會回報連線被重設）：一樣三次後逾時，不是出錯
    let closed = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let r = voice_probe::probe_with("127.0.0.1", closed, &dns, &quick()).unwrap();
    assert_eq!((r["state"].as_str(), r["attempts"].as_u64()), (Some("timeout"), Some(3)), "{r}");
    // 長得像 IP 卻不是正常 IPv4：拒絕；結尾的點可以
    for bad in ["1.2.3", "010.0.0.1", "2130706433"] {
        assert!(voice_probe::probe_with(bad, 24454, &dns, &quick()).is_err(), "{bad}");
    }
    let g = fake(Mode::Echo);
    assert_eq!(voice_probe::probe_with("voice.example.test.", g.addr.port(), &dns, &quick()).unwrap()["endpoint"], format!("voice.example.test:{}", g.addr.port()));
    // IPv6 迴路有的話：中括號位址正規化後也能收到回應
    if let Ok(s6) = UdpSocket::bind("[::1]:0") {
        let p6 = s6.local_addr().unwrap().port();
        std::thread::spawn(move || {
            s6.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut b = [0u8; 64];
            if let Ok((n, from)) = s6.recv_from(&mut b)
                && n == 42
            {
                let _ = s6.send_to(&b[18..42], from);
            }
        });
        let r = voice_probe::probe_with("[0:0:0:0:0:0:0:1]", p6, &dns, &quick()).unwrap();
        assert_eq!((r["state"].as_str(), r["endpoint"].as_str()), (Some("responded"), Some(format!("[::1]:{p6}").as_str())), "{r}");
    }
}

#[test]
fn changed_session_or_endpoint_invalidates_evidence() {
    let cfg = config(24454, "", "");
    let ctx = voicechat::context(Some("2.6.21"), &cfg, Some("s1"));
    let e = voicechat::probe_evidence(&responded("127.0.0.1:24454"), "T3ST3A", &ctx, 1_000).unwrap();
    let wan = voicechat::user_report(&json!({"test_id":"T3ST3A","network":"wan","endpoint":"mc.example.com:24454","tested_at":"2026-12-03T20:00:00+08:00","player_test":"ok","two_way":"ok"}), &["T3ST3A".into()], &ctx, 1_100).unwrap();
    let history = vec![e, wan];
    let ok = voicechat::layers(&history, &ctx);
    assert_eq!((ok["local_udp"]["state"].as_str(), ok["wan"]["state"].as_str()), (Some("ok"), Some("ok")));
    let changed = [
        ("SVC 版本", voicechat::context(Some("2.6.22"), &cfg, Some("s1"))),
        ("重新開機", voicechat::context(Some("2.6.21"), &cfg, Some("s2"))),
        ("已關機", voicechat::context(Some("2.6.21"), &cfg, None)),
        ("語音埠", voicechat::context(Some("2.6.21"), &config(24455, "", ""), Some("s1"))),
        ("監聽位址", voicechat::context(Some("2.6.21"), &config(24454, "10.0.0.2", ""), Some("s1"))),
        ("公開端點", voicechat::context(Some("2.6.21"), &config(24454, "", "mc.example.com:30000"), Some("s1"))),
        ("沒裝", voicechat::context(None, &cfg, Some("s1"))),
    ];
    for (why, c) in changed {
        let l = voicechat::layers(&history, &c);
        for k in ["local_udp", "lan", "wan", "two_way"] {
            assert_eq!(l[k]["state"], "unverified", "{why} 後 {k} 還是舊結果：{l}");
        }
        assert_eq!(l["stale"], 2, "{why}");
        // 歷史保留、標成舊的
        let marked = voicechat::mark_current(&history, &c);
        assert!(marked.iter().all(|h| h["current"] == false), "{why}");
    }
    assert!(voicechat::mark_current(&history, &ctx).iter().all(|h| h["current"] == true));
    // 同一個設定的「埠 -1」：遊戲埠變了，實際語音埠就變了
    let d = temp("minus");
    fs::create_dir_all(d.join("plugins/voicechat")).unwrap();
    fs::write(d.join(PAPER_CFG), "port=-1\n").unwrap();
    let a = voicechat::context(Some("2.6.21"), &voicechat::inspect_config(&d, "paper", b"server-port=25565\n").unwrap(), Some("s1"));
    let b = voicechat::context(Some("2.6.21"), &voicechat::inspect_config(&d, "paper", b"server-port=25570\n").unwrap(), Some("s1"));
    assert_ne!(a, b);
    // 歷史最多留 20 筆，新的在後
    let mut h = Value::Array(vec![]);
    for i in 0..25 {
        h = voicechat::push_history(&h, json!({"n":i}));
    }
    assert_eq!(h.as_array().unwrap().len(), 20);
    assert_eq!(h[19]["n"], 24);
}

#[test]
fn manual_report_is_labelled_and_does_not_execute_text() {
    let ctx = voicechat::context(Some("2.6.21"), &config(24454, "", ""), Some("s1"));
    let issued = vec!["ABC234".to_string()];
    let body = json!({"test_id":"ABC234","network":"wan","endpoint":"mc.example.com:24454","tested_at":"2026-12-03T20:00:00+08:00","player_test":"ok","two_way":"ok","command":"stop","note":"$(shutdown)"});
    let r = voicechat::user_report(&body, &issued, &ctx, 5_000).unwrap();
    assert_eq!((r["kind"].as_str(), r["source"].as_str(), r["network"].as_str()), (Some("user_report"), Some("user"), Some("wan")));
    assert!(r["label"].as_str().unwrap().contains("使用者回報"));
    assert!(r.get("command").is_none() && r.get("note").is_none(), "只存白名單欄位：{r}");
    let l = voicechat::layers(std::slice::from_ref(&r), &ctx);
    assert_eq!((l["wan"]["state"].as_str(), l["wan"]["source"].as_str()), (Some("ok"), Some("user")));
    assert_eq!((l["two_way"]["state"].as_str(), l["two_way"]["source"].as_str()), (Some("ok"), Some("user")));
    assert_eq!(l["local_udp"]["state"], "unverified", "使用者回報不會變成平台檢測");
    // 網路來源不明：unknown，不能算外網或區網
    let mut b = body.clone();
    b.as_object_mut().unwrap().remove("network");
    let u = voicechat::user_report(&b, &issued, &ctx, 5_000).unwrap();
    assert_eq!(u["network"], "unknown");
    let l = voicechat::layers(&[u], &ctx);
    assert_eq!((l["wan"]["state"].as_str(), l["lan"]["state"].as_str(), l["two_way"]["state"].as_str()), (Some("unverified"), Some("unverified"), Some("ok")));
    // 失敗也照實記
    let mut b = body.clone();
    b["network"] = json!("lan");
    b["player_test"] = json!("failed");
    b["two_way"] = json!("not_tested");
    let f = voicechat::layers(&[voicechat::user_report(&b, &issued, &ctx, 5_000).unwrap()], &ctx);
    assert_eq!((f["lan"]["state"].as_str(), f["two_way"]["state"].as_str()), (Some("failed"), Some("unverified")));
    // 格式不對或代號不是這台發的：拒絕
    let mut lower = body.clone();
    lower["test_id"] = json!(" abc234 ");
    assert_eq!(voicechat::user_report(&lower, &issued, &ctx, 5_000).unwrap()["test_id"], "ABC234", "朋友念成小寫也收");
    for (k, v) in [("tested_at", json!("2")), ("tested_at", json!("20261203T2000")), ("test_id", json!("ZZZ999")), ("network", json!("internet")), ("endpoint", json!("x; rm -rf /")), ("tested_at", json!("$(reboot)")), ("player_test", json!("maybe")), ("two_way", json!(true))] {
        let mut b = body.clone();
        b[k] = v;
        assert!(voicechat::user_report(&b, &issued, &ctx, 5_000).is_err(), "{k}");
    }
    // 朋友指引帶測試代號；仍不放本機路徑
    let versions: Vec<Value> = serde_json::from_slice(&fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/2.1.0/voicechat/versions-1.21.1.json")).unwrap()).unwrap();
    let pair = voicechat::resolve_pair("1.21.1", "paper", &versions).unwrap();
    let text = voicechat::share_text_with(&pair, "mc.example.com:24454", Some("ABC234")).unwrap();
    assert!(text.contains("ABC234") && text.contains("/voicechat test"), "{text}");
    assert!(voicechat::share_text_with(&pair, "mc.example.com", Some("bad id")).is_err());
    let id = voicechat::new_test_id();
    assert!(id.len() == 6 && id.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()), "{id}");
}

#[test]
fn service_state_comes_from_this_session_log() {
    let lines = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let old = lines(&["» 平台：開機中…（java）", "[voicechat] Voice chat server started at port 24454", "» 平台：開機中…（java）", "[Server thread/INFO]: Done (3.1s)!"]);
    assert_eq!(voicechat::service_report(&old, true)["state"], "not_seen", "上一次開機的紀錄不算這次");
    let ok = lines(&["» 平台：開機中…（java）", "[12:00:00] [VoiceChatServerThread/INFO]: [voicechat] Voice chat server started at port 24460"]);
    let s = voicechat::service_report(&ok, true);
    assert_eq!((s["state"].as_str(), s["port"].as_u64()), (Some("started"), Some(24460)));
    let bound = lines(&["» 平台：開機中…（java）", "[voicechat] Voice chat server started at 10.0.0.5:24460"]);
    assert_eq!(voicechat::service_report(&bound, true)["port"], 24460);
    let failed = lines(&["» 平台：開機中…（java）", "[VoiceChatServerThread/ERROR]: [voicechat] Voice chat server error java.net.BindException: Address already in use"]);
    assert_eq!(voicechat::service_report(&failed, true)["state"], "failed");
    assert_eq!(voicechat::service_report(&ok, false)["state"], "not_running");
    assert_eq!(voicechat::service_report(&lines(&["[voicechat] Voice chat server started at port 1"]), true)["state"], "unconfirmed", "看不到平台開機紀錄（被擠出緩衝）就不確定");
}

// ---- Hub 層：檢查要開機、回報要用平台發的代號、紀錄存進平台設定 ----
fn write_jar(path: &Path, files: &[(&str, &[u8])]) {
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let at = out.len() as u32;
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let common = |b: &mut Vec<u8>| {
            b.extend_from_slice(&20u16.to_le_bytes());
            b.extend_from_slice(&[0; 8]);
            b.extend_from_slice(&crc.sum().to_le_bytes());
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
            b.extend_from_slice(&(name.len() as u16).to_le_bytes());
        };
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        dir.extend_from_slice(&20u16.to_le_bytes());
        common(&mut dir);
        dir.extend_from_slice(&[0; 12]);
        dir.extend_from_slice(&at.to_le_bytes());
        dir.extend_from_slice(name.as_bytes());
    }
    let at = out.len() as u32;
    out.extend_from_slice(&dir);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, out).unwrap();
}

#[test]
fn hub_probe_needs_running_server_and_reports_keep_provenance() {
    use mc_hub_core::hub::Hub;
    let data = temp("hub 資料");
    let d = temp("語音服");
    let list = format!("{}\t1.21.1\t1.21.1/paper-1.21.1.jar\n", "3".repeat(64));
    write_jar(&d.join("paper.jar"), &[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: io.papermc.paperclip.Main\r\n\r\n"), ("META-INF/versions.list", list.as_bytes()), ("version.json", br#"{"id":"1.21.1","name":"1.21.1","java_version":21,"stable":true}"#)]);
    fs::write(d.join(mc_hub_core::platform::start_script_name(mc_hub_core::platform::OS)), "java -Xmx2G -jar paper.jar nogui\n").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    fs::write(d.join("server.properties"), format!("server-port={port}\n")).unwrap();
    fs::create_dir_all(d.join("plugins/voicechat")).unwrap();
    fs::write(d.join(PAPER_CFG), "port=24454\nbind_address=\nvoice_host=\nforce_voice_chat=false\n").unwrap();
    write_jar(&d.join("plugins/voicechat.jar"), &[("plugin.yml", b"name: voicechat\nversion: 2.6.21\nmain: de.maxhenkel.voicechat.Voicechat\n")]);

    let id;
    {
        let h = Hub::new(&data).unwrap();
        id = h.call("/api/add", &json!({"dir":d}))["id"].clone();
        // 沒開機：不送檢測封包
        let r = h.call("/api/voice/probe", &json!({"id":id,"host":"127.0.0.1","port":24454}));
        assert!(r["error"].as_str().is_some_and(|e| e.contains("沒有在執行")), "{r}");
        // 不是平台發的代號：回報與朋友指引都拒絕（指引在連網前就擋）
        assert!(h.call("/api/voice/report", &json!({"id":id,"test_id":"ABC234","network":"wan","player_test":"ok"}))["error"].is_string());
        assert!(h.call("/api/voice/share", &json!({"id":id,"endpoint":"mc.example.com","test_id":"ABC234"}))["error"].as_str().is_some_and(|e| e.contains("不是這台")));
        let t = h.call("/api/voice/test_id", &json!({"id":id}))["test_id"].as_str().unwrap().to_string();
        let r = h.call("/api/voice/report", &json!({"id":id,"test_id":t,"network":"wan","endpoint":"mc.example.com","player_test":"ok","two_way":"ok","command":"stop"}));
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!((r["entry"]["source"].as_str(), r["entry"]["kind"].as_str()), (Some("user"), Some("user_report")));
        assert!(r["entry"].get("command").is_none());
        // 伺服器沒在跑：回報存下來，但不算目前的外網證據
        let st = h.call("/api/voice/status", &json!({"id":id}));
        assert_eq!(st["history"].as_array().unwrap().len(), 1, "{st}");
        assert_eq!(st["history"][0]["current"], false);
        assert_eq!(st["layers"]["wan"]["state"], "unverified");
        assert_eq!(st["service"]["state"], "not_running");
        assert_eq!(st["evidence_context"]["svc_version"], "2.6.21");
        assert_eq!(st["test_ids_current"], json!([]), "沒開機發的代號不算這次開機的代號");
        // 代號只留最近 20 個
        for _ in 0..20 {
            h.call("/api/voice/test_id", &json!({"id":id}));
        }
        assert!(h.call("/api/voice/report", &json!({"id":id,"test_id":t,"network":"lan","player_test":"ok"}))["error"].is_string(), "太舊的代號不收");
    }
    // 紀錄存在平台設定：重開平台還在
    let h = Hub::new(&data).unwrap();
    let st = h.call("/api/voice/status", &json!({"id":id}));
    assert_eq!(st["history"].as_array().map(Vec::len), Some(1), "{st}");
    assert_eq!(st["history"][0]["network"], "wan");
}
