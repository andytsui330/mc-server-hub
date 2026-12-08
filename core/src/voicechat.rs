//! Simple Voice Chat（2.1.0 任務 8）：兩端版本配對、語音設定檔檢查與改寫計畫、給朋友的安裝指引。
//! 首版只做 Paper 服＋Fabric 玩家端、Fabric 服＋Fabric 玩家端；Forge／NeoForge 與其他組合一律給官方手動說明。
//! 安裝委派既有後端：Paper 走 `plugins`、Fabric 走 `mods`（指定配對版本，不換 latest）；
//! 改設定走 `artifact_tx` 的 VoiceConfig 範圍，只改確認的 key，其他位元組（註解、未知鍵、換行、編碼）原樣保留。
//! 查詢與計畫都不寫檔；設定檔不存在時不搶先建立，等 SVC 第一次開機自己產生。
use crate::{Result, UserError, artifact_tx, mods, net::Checksum, plugins};
use serde_json::{Map, Value, json};
use std::{
    fs,
    net::IpAddr,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

/// Modrinth 上的 Simple Voice Chat 專案編號。
pub const PROJECT_ID: &str = "9eGKb6K1";
/// 新設定（SVC 自己產生的預設）使用的 UDP 埠。
pub const DEFAULT_PORT: u16 = 24454;
const HELP_INSTALL: &str = "https://modrepo.de/minecraft/voicechat/wiki/installation";
const HELP_CLIENT: &str = "https://modrepo.de/minecraft/voicechat/wiki/client_setup";
const HELP_MAC: &str = "https://modrepo.de/minecraft/voicechat/wiki/macos";
const MAX_CONFIG: u64 = 256 * 1024;
/// 平台允許改的設定；其他鍵只讀。
const KEYS: [&str; 4] = ["port", "bind_address", "voice_host", "force_voice_chat"];
/// 會讀來判斷狀態的鍵（重複就算解析歧義）。
const WATCHED: [&str; 5] = ["port", "bind_address", "voice_host", "force_voice_chat", "allow_pings"];

fn err(s: impl Into<String>) -> UserError {
    UserError::new(s)
}
fn manual(loader: &str) -> UserError {
    let name = match loader {
        "forge" => "Forge",
        "neoforge" => "NeoForge",
        "" => "這台伺服器",
        "vanilla" => "原版伺服器",
        _ => "這種伺服器",
    };
    UserError {
        msg: format!("語音一鍵設定這一版只支援 Paper 或 Fabric 伺服器，玩家端用 Fabric；{name}請照 Simple Voice Chat 官方說明手動安裝（平台不提供一鍵流程）。"),
        help_url: Some(HELP_INSTALL.into()),
    }
}
/// 語音專用流程不開放時給使用者的說明（Forge／NeoForge／原版給官方手動安裝連結；版本認不出另外說明）。
pub fn unsupported(loader: &str, minecraft: &str) -> UserError {
    match server_loader(loader) {
        Err(e) => e,
        Ok(_) if minecraft.trim().is_empty() => err("認不出這台伺服器的遊戲版本，暫時不能做語音一鍵設定；請確認伺服器 JAR 後再試。"),
        // 呼叫端只在不支援時才問；支援的組合不會走到這裡，保守回一般說明。
        Ok(_) => manual(""),
    }
}
/// Modrinth 上 SVC 指定遊戲版本的版本清單網址（離線測試用同一份格式的樣本）。
pub fn versions_url(minecraft: &str) -> Result<String> {
    if !valid_mc(minecraft) {
        return Err(err("Minecraft 版本格式不對。"));
    }
    Ok(format!("https://api.modrinth.com/v2/project/{PROJECT_ID}/version?game_versions=%5B%22{minecraft}%22%5D&include_changelog=false"))
}
/// 本版支援的伺服器類型；其他一律拒絕並給手動說明。
fn server_loader(loader: &str) -> Result<&'static str> {
    match loader.trim().to_ascii_lowercase().as_str() {
        "paper" => Ok("paper"),
        "fabric" => Ok("fabric"),
        other => Err(manual(other)),
    }
}
/// 當前服型對應的語音設定檔（相對伺服器資料夾）。
pub fn config_path(loader: &str) -> Option<&'static str> {
    match server_loader(loader).ok()? {
        "paper" => Some(artifact_tx::VOICE_CONFIG_PATHS[0]),
        _ => Some(artifact_tx::VOICE_CONFIG_PATHS[1]),
    }
}
fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric())
}
fn valid_mc(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c))
}

// ---- 1. 版本配對 ----

/// `version_number` 正規化：只接受 `<平台>-<SVC版>` 或 `<平台>-<MC版>-<SVC版>`，SVC 版為 2–4 段數字。不看下載檔名。
fn svc_of(v: &Value) -> Option<(String, Vec<u32>)> {
    let parts: Vec<&str> = v["version_number"].as_str()?.split('-').collect();
    if !(2..=3).contains(&parts.len()) || parts[0].is_empty() || !parts[0].bytes().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let nums: Vec<u32> = parts.last()?.split('.').map(|n| if !n.is_empty() && n.len() <= 6 && n.bytes().all(|c| c.is_ascii_digit()) { n.parse().ok() } else { None }).collect::<Option<_>>()?;
    (2..=4).contains(&nums.len()).then(|| (parts[0].to_string(), nums))
}
fn dotted(v: &[u32]) -> String {
    v.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}
/// 某一端（伺服器 paper／fabric、玩家 fabric）在指定遊戲版本可用的版本，依 SVC 版號；同版號取最新發布那筆。
fn side<'a>(versions: &'a [Value], mc: &str, loader: &str, stable: bool) -> Vec<(Vec<u32>, &'a Value)> {
    let prefixes: &[&str] = if loader == "paper" { &["bukkit", "paper"] } else { &["fabric"] };
    let mut out: Vec<(Vec<u32>, &Value)> = Vec::new();
    for v in versions {
        let ok = v["project_id"] == PROJECT_ID
            && v["id"].as_str().is_some_and(valid_id)
            && v["game_versions"].as_array().is_some_and(|a| a.iter().any(|x| x == mc))
            && v["loaders"].as_array().is_some_and(|a| a.iter().any(|x| x == loader))
            && v["status"].as_str().is_none_or(|s| s == "listed")
            && (if stable { v["version_type"] == "release" } else { matches!(v["version_type"].as_str(), Some("beta" | "alpha")) });
        let Some((_, svc)) = svc_of(v).filter(|(p, _)| prefixes.contains(&p.as_str())) else { continue };
        if !ok {
            continue;
        }
        match out.iter_mut().find(|(s, _)| *s == svc) {
            Some(slot) if slot.1["date_published"].as_str() < v["date_published"].as_str() => slot.1 = v,
            Some(_) => {}
            None => out.push((svc, v)),
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out
}
fn primary_file(v: &Value) -> Result<Value> {
    let files = v["files"].as_array().ok_or_else(|| err("Simple Voice Chat 版本沒有檔案資料。"))?;
    let f = files.iter().find(|f| f["primary"] == true).or(if files.len() == 1 { files.first() } else { None }).ok_or_else(|| err("Simple Voice Chat 版本沒有明確的主要檔案。"))?;
    let name = f["filename"].as_str().filter(|n| !n.is_empty() && n.len() <= 200 && n.to_ascii_lowercase().ends_with(".jar") && !n.contains(['/', '\\'])).ok_or_else(|| err("Simple Voice Chat 檔名不對。"))?;
    let url = f["url"].as_str().filter(|u| u.starts_with(&format!("https://cdn.modrinth.com/data/{PROJECT_ID}/"))).ok_or_else(|| err("Simple Voice Chat 檔案不是 Modrinth 官方下載來源。"))?;
    let sha1 = f["hashes"]["sha1"].as_str().filter(|h| h.len() == 40 && h.bytes().all(|c| c.is_ascii_hexdigit())).ok_or_else(|| err("Simple Voice Chat 缺少正確的 SHA-1。"))?;
    let size = f["size"].as_u64().filter(|s| *s > 0).ok_or_else(|| err("Simple Voice Chat 檔案大小不對。"))?;
    Ok(json!({"filename":name,"url":url,"sha1":sha1.to_ascii_lowercase(),"size":size}))
}
/// 必要相依：一定要有專案編號（只有檔名就停止，不猜）。
fn required(v: &Value, side: &str, out: &mut Vec<Value>) -> Result<()> {
    for d in v["dependencies"].as_array().ok_or_else(|| err("Simple Voice Chat 相依資料格式不對。"))? {
        if d["dependency_type"] != "required" {
            continue;
        }
        let pid = d["project_id"].as_str().filter(|p| valid_id(p)).ok_or_else(|| err("Simple Voice Chat 需要一個身份不明的必要相依（只有檔名或沒有編號），請照官方說明手動確認。"))?;
        if d["version_id"].as_str().is_some_and(|x| !valid_id(x)) {
            return Err(err("Simple Voice Chat 必要相依的版本編號格式不對。"));
        }
        if !out.iter().any(|o| o["project_id"] == pid && o["side"] == side) {
            out.push(json!({"project_id":pid,"version_id":d["version_id"],"side":side}));
        }
    }
    Ok(())
}

/// 已裝 SVC 的版本字串（plugin.yml 或 fabric.mod.json 的 version，例如 `2.6.21`、`1.21.1-2.6.21`、`bukkit-2.6.21`）→ SVC 版號。
/// 認不出（例如帶 SNAPSHOT）就回 None，由呼叫端停止，不猜。
pub fn installed_svc(version: &str) -> Option<Vec<u32>> {
    let last = version.trim().rsplit('-').next()?;
    let last = last.split('+').next()?;
    let nums: Vec<u32> = last.split('.').map(|n| if !n.is_empty() && n.len() <= 6 && n.bytes().all(|c| c.is_ascii_digit()) { n.parse().ok() } else { None }).collect::<Option<_>>()?;
    (2..=4).contains(&nums.len()).then_some(nums)
}
/// 某一端恰好是指定 SVC 版號的版本：先找正式版，沒有才找測試版（伺服器已裝的就是那一版）。
fn exact<'a>(versions: &'a [Value], mc: &str, loader: &str, want: &[u32]) -> Option<&'a Value> {
    [true, false].into_iter().find_map(|stable| side(versions, mc, loader, stable).into_iter().find(|(v, _)| v.as_slice() == want).map(|(_, v)| v))
}
/// 一端的正式版範圍「最舊–最新」。
fn range(s: &[(Vec<u32>, &Value)]) -> String {
    match (s.last(), s.first()) {
        (Some(o), Some(n)) if o.0 != n.0 => format!("{}–{}", dotted(&o.0), dotted(&n.0)),
        (Some(o), _) => dotted(&o.0),
        _ => "無".into(),
    }
}

/// 為「伺服器 server_loader＋Fabric 玩家端」挑兩端都有的最新正式版 SVC。沒有共同正式版就列兩端範圍並停止，
/// 不默默改用測試版、也不改遊戲版本。versions 是 Modrinth 專案 `9eGKb6K1` 的版本清單。
pub fn resolve_pair(mc: &str, server_loader: &str, versions: &[Value]) -> Result<Value> {
    resolve_pair_for(mc, server_loader, versions, None)
}

/// 同 [`resolve_pair`]，但伺服器上已經有 SVC 時（installed＝它的版本字串），玩家端一律挑「同一個 SVC 版號」，
/// 不跟著 Modrinth 最新共同版走；找不到同版就停止說明，不叫玩家裝不同版本。
pub fn resolve_pair_for(mc: &str, server_loader: &str, versions: &[Value], installed: Option<&str>) -> Result<Value> {
    let loader = self::server_loader(server_loader)?;
    let mc = mc.trim();
    if !valid_mc(mc) {
        return Err(err("Minecraft 版本格式不對。"));
    }
    let (svc, sv, cv, basis): (Vec<u32>, Option<&Value>, &Value, &str) = match installed {
        Some(raw) => {
            let want = installed_svc(raw).ok_or_else(|| err(format!("認不出伺服器上 Simple Voice Chat 的版本（{raw}），無法挑出相同版本的玩家端；請照官方說明手動確認。")))?;
            let cv = exact(versions, mc, "fabric", &want).ok_or_else(|| UserError {
                msg: format!(
                    "伺服器上已裝 Simple Voice Chat {}，但 Modrinth 上找不到 Minecraft {mc} 的 Fabric 玩家端同一版。平台不會叫玩家裝不同版本；請把伺服器端換成兩端都有的版本，或照官方說明手動處理。",
                    dotted(&want)
                ),
                help_url: Some(HELP_INSTALL.into()),
            })?;
            let sv = exact(versions, mc, loader, &want);
            (want, sv, cv, "installed")
        }
        None => {
            let server = side(versions, mc, loader, true);
            let client = side(versions, mc, "fabric", true);
            let pick = server.iter().find(|(v, _)| client.iter().any(|(c, _)| c == v));
            let Some((svc, sv)) = pick else {
                let beta = !side(versions, mc, loader, false).is_empty() && !side(versions, mc, "fabric", false).is_empty();
                return Err(UserError {
                    msg: format!(
                        "Minecraft {mc} 找不到伺服器端與 Fabric 玩家端都有的 Simple Voice Chat 正式版（伺服器端正式版：{}；玩家端正式版：{}）。{}平台不會自動改用測試版或改遊戲版本；可以等官方更新，或照官方說明手動安裝。",
                        range(&server),
                        range(&client),
                        if beta { "目前只有測試版（beta）兩端都有；" } else { "" }
                    ),
                    help_url: Some(HELP_INSTALL.into()),
                });
            };
            let cv = client.iter().find(|(c, _)| c == svc).map(|(_, v)| *v).ok_or_else(|| err("配對資料不一致。"))?;
            (svc.clone(), Some(*sv), cv, "latest_common")
        }
    };
    let mut deps = Vec::new();
    required(cv, "client", &mut deps)?;
    if let Some(sv) = sv.filter(|sv| sv["id"] != cv["id"]) {
        required(sv, "server", &mut deps)?;
    }
    let cf = primary_file(cv)?;
    let sf = sv.map(primary_file).transpose()?;
    Ok(json!({
        "svc_version": dotted(&svc), "minecraft": mc, "server_loader": loader, "client_loader": "fabric", "basis": basis,
        "installed_version": installed,
        "server_version_id": sv.map(|v| v["id"].clone()), "client_version_id": cv["id"],
        "server_version_number": sv.map(|v| v["version_number"].clone()), "client_version_number": cv["version_number"],
        "client_version_type": cv["version_type"],
        "server_file": sf.map(|f| json!({"filename": f["filename"], "size": f["size"]})), "client_file": cf,
        "dependencies": deps, "source": format!("modrinth:{PROJECT_ID}"),
    }))
}
/// 從平台內或畫面送來的配對：欄位齊全、是本版兩種組合之一、編號格式正確才用。
fn check_pair(pair: &Value) -> Result<()> {
    let s = |k: &str| pair[k].as_str().unwrap_or("");
    let ok = matches!(s("server_loader"), "paper" | "fabric")
        && s("client_loader") == "fabric"
        && valid_mc(s("minecraft"))
        && (valid_id(s("server_version_id")) || (s("basis") == "installed" && pair["server_version_id"].is_null()))
        && valid_id(s("client_version_id"))
        && !s("svc_version").is_empty()
        && s("svc_version").bytes().all(|c| c.is_ascii_digit() || c == b'.')
        && s("client_version_number").starts_with("fabric-")
        && pair["client_file"]["filename"].as_str().is_some_and(|f| f.ends_with(".jar") && !f.contains(['/', '\\']))
        && pair["dependencies"].is_array();
    if !ok {
        return Err(err("語音版本配對資料不完整或不是本版支援的組合，請重新檢查。"));
    }
    Ok(())
}

// ---- 2. 設定檔 ----

/// 一行裡被平台關心的鍵：值在 [start, end) 的位元組範圍；bare＝整行只有鍵名（沒有 =、: 或空白），改值時要補「=」。
struct Entry {
    key: &'static str,
    start: usize,
    end: usize,
    bare: bool,
}
struct Parsed {
    entries: Vec<Entry>,
    ambiguous: Option<String>,
    crlf: bool,
}
impl Parsed {
    /// 同鍵以最後一筆為準（Java properties 語意）；重複時 ambiguous 已標出。值的標準跳脫（`\:`、`\=`、`\\`…）會解開。
    fn get(&self, bytes: &[u8], key: &str) -> Option<String> {
        self.entries.iter().rev().find(|e| e.key == key).map(|e| {
            let raw = &bytes[e.start..e.end];
            String::from_utf8_lossy(&unescape(raw).unwrap_or_else(|| raw.to_vec())).trim().to_string()
        })
    }
}
fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | 0x0c)
}
/// Java properties 值的跳脫：`\t` `\n` `\r` `\f` 轉成對應字元、其他「`\x`」就是 x；
/// 遇到 `\u`（Unicode 跳脫）或結尾單獨的反斜線回 None（不猜）。
fn unescape(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] != b'\\' {
            out.push(raw[i]);
            i += 1;
            continue;
        }
        let c = *raw.get(i + 1)?;
        out.push(match c {
            b'u' => return None,
            b't' => b'\t',
            b'n' => b'\n',
            b'r' => b'\r',
            b'f' => 0x0c,
            other => other,
        });
        i += 2;
    }
    Some(out)
}
/// 逐行讀，位元組層級（不轉碼，非 UTF-8 的註解也不動）。續行、Unicode 跳脫、開頭 BOM、單獨的 CR 換行、
/// 關心的鍵重複都標成歧義（Java 和平台可能讀出不同結果，平台不改寫）。
fn parse_cfg(bytes: &[u8]) -> Parsed {
    let mut entries = Vec::new();
    let mut ambiguous = None;
    let mut crlf = false;
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        ambiguous = Some("設定檔開頭有 UTF-8 BOM 標記（Java 會把它當成第一個設定名稱的一部分）".to_string());
    }
    if bytes.iter().enumerate().any(|(i, &c)| c == b'\r' && bytes.get(i + 1) != Some(&b'\n')) {
        ambiguous.get_or_insert_with(|| "設定檔有單獨的 CR 換行（Java 會當成換行，平台的位置計算可能不同）".to_string());
    }
    let mut at = 0;
    while at < bytes.len() {
        let nl = bytes[at..].iter().position(|&c| c == b'\n').map(|i| at + i);
        let mut end = nl.unwrap_or(bytes.len());
        if end > at && bytes[end - 1] == b'\r' {
            end -= 1;
            crlf = true;
        }
        let line = &bytes[at..end];
        let lead = line.iter().take_while(|&&c| is_space(c)).count();
        let body = &line[lead..];
        if !body.is_empty() && body[0] != b'#' && body[0] != b'!' {
            let slashes = body.iter().rev().take_while(|&&c| c == b'\\').count();
            if slashes % 2 == 1 {
                ambiguous.get_or_insert_with(|| "設定檔有續行（行尾反斜線），平台無法確定實際內容".to_string());
            }
            let klen = body.iter().position(|&c| c == b'=' || c == b':' || is_space(c)).unwrap_or(body.len());
            let key = &body[..klen];
            let mut v = klen;
            while v < body.len() && is_space(body[v]) {
                v += 1;
            }
            if v < body.len() && (body[v] == b'=' || body[v] == b':') {
                v += 1;
                while v < body.len() && is_space(body[v]) {
                    v += 1;
                }
            }
            if key.contains(&b'\\') {
                ambiguous.get_or_insert_with(|| "設定檔的鍵名含跳脫字元，平台無法確定實際內容".to_string());
            }
            if let Some(k) = WATCHED.iter().find(|k| k.as_bytes() == key) {
                if unescape(&body[v..]).is_none() {
                    ambiguous.get_or_insert_with(|| format!("設定 {k} 的值含 Unicode 跳脫或結尾反斜線，平台無法確定實際內容"));
                }
                if entries.iter().any(|e: &Entry| e.key == *k) {
                    ambiguous.get_or_insert_with(|| format!("設定 {k} 重複出現，平台無法確定哪一筆有效"));
                }
                entries.push(Entry { key: k, start: at + lead + v, end, bare: klen == body.len() });
            }
        }
        at = nl.map_or(bytes.len(), |n| n + 1);
    }
    Parsed { entries, ambiguous, crlf }
}

/// server.properties 寬鬆讀取（只讀，不改）：最後一筆為準。
fn props_get(props: &[u8], key: &str) -> Option<String> {
    let text = String::from_utf8_lossy(props);
    let mut found = None;
    for line in text.lines() {
        let l = line.trim_start();
        if l.starts_with('#') || l.starts_with('!') {
            continue;
        }
        let (k, v) = match l.find(['=', ':']) {
            Some(i) => (&l[..i], &l[i + 1..]),
            None => (l, ""),
        };
        if k.trim() == key {
            let v = v.trim();
            found = Some(unescape(v.as_bytes()).map_or_else(|| v.to_string(), |b| String::from_utf8_lossy(&b).trim().to_string()));
        }
    }
    found
}
fn props_port(props: &[u8], key: &str, default: u16) -> u16 {
    props_get(props, key).and_then(|v| v.parse::<u16>().ok()).filter(|p| *p > 0).unwrap_or(default)
}
/// 這台伺服器啟用 Query 時占用的 UDP 埠（沒設 query.port 就是遊戲埠）；沒啟用回 None。
pub fn query_udp_port(server_properties: &[u8]) -> Option<u16> {
    props_get(server_properties, "enable-query").is_some_and(|v| is_true(&v))
        .then(|| props_port(server_properties, "query.port", props_port(server_properties, "server-port", 25565)))
}

/// `host`、`host:port`、`port`、`[IPv6]:port`；不收空白、換行、逗號、網址或多筆。
fn parse_endpoint(raw: &str) -> Result<(Option<String>, Option<u16>)> {
    let bad = || err("位址格式不對：請填一個主機名稱或 IP，可加「:埠號」，不要加 http:// 或多筆。");
    let s = raw.trim();
    if s.is_empty() || s.len() > 255 || s.contains("://") || s.chars().any(|c| c.is_control() || c.is_whitespace() || ",;/\\#?@".contains(c)) {
        return Err(bad());
    }
    let port = |p: &str| p.parse::<u16>().ok().filter(|n| *n > 0).ok_or_else(bad);
    if s.bytes().all(|c| c.is_ascii_digit()) {
        return Ok((None, Some(port(s)?)));
    }
    if let Some(rest) = s.strip_prefix('[') {
        let (host, tail) = rest.split_once(']').ok_or_else(bad)?;
        host.parse::<std::net::Ipv6Addr>().map_err(|_| bad())?;
        let p = match tail {
            "" => None,
            t => Some(port(t.strip_prefix(':').ok_or_else(bad)?)?),
        };
        return Ok((Some(format!("[{host}]")), p));
    }
    let (host, p) = match s.rsplit_once(':') {
        Some((h, p)) => (h, Some(port(p)?)),
        None => (s, None),
    };
    let label_ok = |l: &str| !l.is_empty() && l.len() <= 63 && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') && !l.starts_with('-') && !l.ends_with('-');
    if host.contains(':') || !host.split('.').all(label_ok) {
        return Err(bad());
    }
    Ok((Some(host.to_string()), p))
}

fn is_true(v: &str) -> bool {
    v.trim().eq_ignore_ascii_case("true")
}
/// 空白、`*`、`0.0.0.0`、`::` 都是「所有位址」。
fn wildcard(a: &str) -> Option<IpAddr> {
    let a = a.trim().trim_start_matches('[').trim_end_matches(']');
    if a.is_empty() || a == "*" {
        return None;
    }
    a.parse::<IpAddr>().ok().filter(|ip| !ip.is_unspecified())
}
/// 兩個監聽位址會不會搶同一個埠：任一邊是所有位址就算重疊；兩邊都是 IP 就比 IP；看不懂的名稱保守當成重疊。
fn overlaps(a: &str, b: &str) -> bool {
    let parsed = |s: &str| {
        let t = s.trim().trim_start_matches('[').trim_end_matches(']');
        if t.is_empty() || t == "*" || t.parse::<IpAddr>().is_ok() { Some(wildcard(s)) } else { None }
    };
    match (parsed(a), parsed(b)) {
        (Some(Some(x)), Some(Some(y))) => x == y,
        _ => true,
    }
}

/// 依設定值（可能是合併後的新值）與 server.properties 算出實際生效的埠、監聽位址與衝突。
fn evaluate(get: &dyn Fn(&str) -> Option<String>, exists: bool, props: &[u8]) -> Value {
    let game = props_port(props, "server-port", 25565);
    let mut notes: Vec<String> = Vec::new();
    let (port, port_source) = match get("port") {
        _ if !exists => (Some(DEFAULT_PORT), "default"),
        None => (Some(DEFAULT_PORT), "default"),
        Some(v) if v == "-1" => (Some(game), "game_port"),
        Some(v) => match v.parse::<u16>() {
            Ok(p) if p > 0 => (Some(p), "config"),
            _ => {
                notes.push(format!("語音埠設定「{v}」看不懂，實際使用的埠無法確認。"));
                (None, "invalid")
            }
        },
    };
    let server_ip = props_get(props, "server-ip").filter(|s| !s.is_empty());
    let (bind, bind_source) = match get("bind_address").filter(|s| !s.is_empty()) {
        Some(b) if b == "*" => ("*".to_string(), "wildcard"),
        Some(b) => (b, "config"),
        None => match &server_ip {
            // SVC 本身的行為（2.6.22 Fabric、2.6.25 Bukkit 實測／反組譯）：server-ip 是本機位址時不沿用，改聽所有位址。
            Some(ip) if ip.trim().eq_ignore_ascii_case("localhost") || ip.trim().parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback()) => {
                notes.push(format!("server-ip 是本機位址（{}），但語音監聽位址留空時，Simple Voice Chat 會改聽這台電腦的所有位址。只想在本機測試，請把監聽位址明確填成 127.0.0.1。", ip.trim()));
                ("*".to_string(), "wildcard")
            }
            Some(ip) => (ip.clone(), "server-ip"),
            None => ("*".to_string(), "wildcard"),
        },
    };
    // Java Boolean.parseBoolean：只有 true（不分大小寫）算開。
    let force = get("force_voice_chat").is_some_and(|v| is_true(&v));
    let pings = get("allow_pings").is_none_or(|v| is_true(&v));
    let mut conflicts = Vec::new();
    if let Some(p) = port {
        if let Some(qport) = query_udp_port(props) {
            let qaddr = server_ip.clone().unwrap_or_default();
            if qport == p && overlaps(&bind, &qaddr) {
                conflicts.push(json!({"kind":"query","port":p,"text":format!("語音埠 {p} 和 Query（也是 UDP）用同一個埠、同一個位址，開服時會衝突；請換語音埠或關掉 Query。")}));
            }
        }
        if p == game {
            let query = if query_udp_port(props) == Some(game) { "；目前 Query 也開在遊戲埠的 UDP" } else { "" };
            notes.push(format!("語音埠 {p} 和遊戲埠同號：遊戲是 TCP、語音是 UDP，同號不一定衝突，但官方不建議{query}。"));
        }
        if props_get(props, "enable-rcon").is_some_and(|v| is_true(&v)) && props_port(props, "rcon.port", 25575) == p {
            notes.push(format!("語音埠 {p} 和 RCON 同號：RCON 是 TCP，不會只因數字相同就衝突。"));
        }
    }
    if !pings {
        notes.push("allow_pings=false：語音服務不回應外部檢測，平台的 UDP 檢查只會顯示「無法確認」。".into());
    }
    if force {
        notes.push("force_voice_chat=true：沒裝語音模組的玩家會被擋在伺服器外；平台不會自動改掉。".into());
    }
    let public_endpoint = match get("voice_host").filter(|s| !s.is_empty()) {
        None => Value::Null,
        Some(h) => match parse_endpoint(&h) {
            // 沒寫埠：玩家端用伺服器告訴它的語音埠，也就是實際生效的那個。
            Ok((host, p)) => json!({"host":host,"port":p.or(port),"port_from":if p.is_some() { "voice_host" } else { "effective_port" }}),
            Err(_) => {
                notes.push(format!("voice_host「{h}」格式看不懂，玩家實際連的位址無法確認。"));
                Value::Null
            }
        },
    };
    json!({"effective":{"port":port,"port_source":port_source,"bind_address":bind,"bind_source":bind_source,"force_voice_chat":force,"allow_pings":pings,"game_port":game},
        "public_endpoint":public_endpoint,"conflicts":conflicts,"notes":notes})
}

/// 讀語音設定檔：不存在回 None；連結、過大、不是一般檔案都停止。
fn read_config(dir: &Path, rel: &str) -> Result<Option<Vec<u8>>> {
    crate::fs_safe::reject_links(dir)?;
    let p = crate::fs_safe::child(dir, Path::new(rel))?;
    crate::fs_safe::reject_links(&p)?;
    match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(err("語音設定檔無法讀取。")),
        Ok(m) if !m.is_file() || m.len() > MAX_CONFIG => Err(err("語音設定檔不是正常大小的一般檔案，請先人工確認。")),
        Ok(_) => fs::read(&p).map(Some).map_err(|_| err("語音設定檔無法讀取。")),
    }
}
fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// 唯讀：語音設定的原值、實際生效值（含 -1 與空白 bind 的繼承）、衝突與提醒。
/// server_properties 是這台伺服器 server.properties 的原始內容（呼叫端讀）。
pub fn inspect_config(dir: &Path, loader: &str, server_properties: &[u8]) -> Result<Value> {
    let loader = server_loader(loader)?;
    let rel = config_path(loader).ok_or_else(|| manual(loader))?;
    let bytes = read_config(dir, rel)?;
    let parsed = bytes.as_deref().map(parse_cfg);
    let get = |k: &str| match (&bytes, &parsed) {
        (Some(b), Some(p)) => p.get(b, k),
        _ => None,
    };
    let mut v = evaluate(&get, bytes.is_some(), server_properties);
    let values: Map<String, Value> = WATCHED.iter().map(|k| (k.to_string(), get(k).map_or(Value::Null, Value::from))).collect();
    v["loader"] = json!(loader);
    v["path"] = json!(rel);
    v["exists"] = json!(bytes.is_some());
    v["values"] = Value::Object(values);
    v["sha256"] = bytes.as_deref().map_or(Value::Null, |b| json!(sha256(b)));
    v["ambiguous"] = parsed.and_then(|p| p.ambiguous).map_or(Value::Null, Value::from);
    v["defaults_for_new"] = json!({"port":DEFAULT_PORT,"force_voice_chat":false});
    Ok(v)
}

/// 從 start 起找第一個沒被用的埠（到 65535 再從 1024 繞回）；全被占用回 None。
fn next_free(start: u16, used: &[u16]) -> Option<u16> {
    let start = start.max(1024);
    (start..=u16::MAX).chain(1024..start).find(|p| !used.contains(p))
}
/// 這台伺服器自己要避開的埠：遊戲埠（同號官方不建議）與 Query 的 UDP 埠。
pub fn own_ports(server_properties: &[u8]) -> Vec<u16> {
    let mut v = vec![props_port(server_properties, "server-port", 25565)];
    v.extend(query_udp_port(server_properties));
    v
}
/// 避開 used（同機其他伺服器的語音／Query 埠，加上這台自己的 own_ports）後，從 24454 起的第一個可用埠。
pub fn suggest_port(used: &[u16]) -> Option<u16> {
    next_free(DEFAULT_PORT, used)
}

/// 新值檢查與正規化成設定檔裡的文字。
fn normalize(key: &str, v: &Value) -> Result<String> {
    let text = |v: &Value| -> Result<String> {
        let s = v.as_str().ok_or_else(|| err(format!("{key} 要填文字。")))?.trim().to_string();
        if s.len() > 255 || s.chars().any(|c| c.is_control() || c == '\\' || !c.is_ascii()) {
            return Err(err(format!("{key} 含不允許的字元（換行、反斜線、控制字元或非英文字元）。")));
        }
        Ok(s)
    };
    match key {
        "port" => {
            let n = match v {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => s.trim().parse::<i64>().ok(),
                _ => None,
            };
            match n {
                Some(-1) => Ok("-1".into()),
                Some(p) if (1..=65535).contains(&p) => Ok(p.to_string()),
                _ => Err(err("語音埠要是 1 到 65535 的整數（或 -1 代表跟遊戲埠同號）。")),
            }
        }
        "force_voice_chat" => match v {
            Value::Bool(b) => Ok(b.to_string()),
            Value::String(s) if s == "true" || s == "false" => Ok(s.clone()),
            _ => Err(err("強制語音只能是開或關。")),
        },
        "bind_address" => {
            let s = text(v)?;
            if s.is_empty() || s == "*" || s.parse::<IpAddr>().is_ok() {
                Ok(s)
            } else {
                Err(err("監聽位址只能留空（跟 server-ip）、填 * 或這台電腦的一個 IP。"))
            }
        }
        "voice_host" => {
            let s = text(v)?;
            if !s.is_empty() {
                parse_endpoint(&s)?;
            }
            Ok(s)
        }
        _ => Err(err("平台只能設定語音埠、監聽位址、對外語音位址與強制語音四項；其他設定請人工修改。")),
    }
}

/// 改語音設定的計畫（不寫檔）。changes = `{"values":{port?,bind_address?,voice_host?,force_voice_chat?},"other_udp_ports":[…]}`；
/// other_udp_ports 由平台算（同機其他伺服器的語音／Query 埠），不收畫面自填。設定檔要已由 SVC 產生，
/// 只改有變的 key，其他位元組原樣保留；檔案在預覽後被改，交易會拒絕套用。
pub fn plan_config(dir: &Path, loader: &str, changes: &Value) -> Result<artifact_tx::Plan> {
    let loader = server_loader(loader)?;
    let rel = config_path(loader).ok_or_else(|| manual(loader))?;
    let values = changes["values"].as_object().filter(|v| !v.is_empty()).ok_or_else(|| err("請選擇要修改的語音設定。"))?;
    let mut wanted: Vec<(&'static str, String)> = Vec::new();
    for (k, v) in values {
        let key = KEYS.iter().find(|x| *x == k).ok_or_else(|| err("平台只能設定語音埠、監聽位址、對外語音位址與強制語音四項；其他設定請人工修改。"))?;
        wanted.push((key, normalize(key, v)?));
    }
    let bytes = read_config(dir, rel)?.ok_or_else(|| {
        err(format!("語音設定檔還沒產生（{rel}）。請先正常開機一次讓 Simple Voice Chat 自己產生設定，再正常關機後回來設定；平台不會搶先建立或在執行中改設定。"))
    })?;
    let parsed = parse_cfg(&bytes);
    if let Some(why) = &parsed.ambiguous {
        return Err(err(format!("{why}，平台不會改寫；請先人工整理 {rel}。")));
    }
    let current = |k: &str| parsed.get(&bytes, k);
    let changed: Vec<&(&str, String)> = wanted.iter().filter(|(k, v)| current(k).as_deref() != Some(v.as_str())).collect();
    if changed.is_empty() {
        return Err(err("語音設定沒有變更。"));
    }
    let merged = |k: &str| wanted.iter().find(|(w, _)| *w == k).map(|(_, v)| v.clone()).or_else(|| current(k));
    let properties = read_config(dir, "server.properties")?;
    let props = properties.as_deref().unwrap_or_default();
    let check = evaluate(&merged, true, props);
    if let Some(c) = check["conflicts"].as_array().and_then(|a| a.first()) {
        return Err(err(c["text"].as_str().unwrap_or("語音埠衝突。")));
    }
    let port = check["effective"]["port"].as_u64().map(|p| p as u16).ok_or_else(|| err("語音埠設定看不懂，請先改成一個 1 到 65535 的埠。"))?;
    let others: Vec<u16> = changes["other_udp_ports"].as_array().into_iter().flatten().filter_map(Value::as_u64).filter(|p| *p <= 65535).map(|p| p as u16).collect();
    if others.contains(&port) {
        let mut avoid = others.clone();
        avoid.extend(own_ports(props));
        let hint = next_free(port, &avoid).map_or_else(|| "目前找不到可用的埠".to_string(), |p| format!("建議改用 {p}"));
        return Err(err(format!("UDP 埠 {port} 已被這台電腦上另一台伺服器的語音或 Query 使用；{hint}。")));
    }

    // 位元組層級改寫：後面的先改，前面的位置不會跑掉；缺的鍵補在最後。
    let mut next = bytes.clone();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut append: Vec<(&str, &str)> = Vec::new();
    for (k, v) in &changed {
        match parsed.entries.iter().find(|e| e.key == *k) {
            Some(e) => edits.push((e.start, e.end, if e.bare { format!("={v}") } else { v.clone() })),
            None => append.push((k, v.as_str())),
        }
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    for (s, e, v) in edits {
        next.splice(s..e, v.bytes());
    }
    let nl: &[u8] = if parsed.crlf { b"\r\n" } else { b"\n" };
    if !append.is_empty() && !next.is_empty() && !next.ends_with(b"\n") {
        next.extend_from_slice(nl);
    }
    for (k, v) in append {
        next.extend_from_slice(format!("{k}={v}").as_bytes());
        next.extend_from_slice(nl);
    }

    let mut state = voice_state(dir)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    state["schema"] = json!(1);
    state["last_config"] = json!({"loader":loader,"path":rel,"keys":changed.iter().map(|(k, _)| *k).collect::<Vec<_>>(),"at":now});
    let change = json!({"relative_path":rel,"expected_before_sha256":sha256(&bytes),"operation":"replace","payload":{"kind":"bytes","hex":next.iter().map(|b| format!("{b:02x}")).collect::<String>()}});
    let notes = json!({"side":"server","path":rel,
        "changes":changed.iter().map(|(k, v)| json!({"key":k,"from":current(k),"to":v})).collect::<Vec<_>>(),
        "effective":check["effective"],"public_endpoint":check["public_endpoint"],"notes":check["notes"],
        "warning":"只改上面這幾項，設定檔其他內容、註解與換行原樣保留；要先正常關機才會寫入，舊檔留在換檔備份，改完重開伺服器才生效。"});
    let plan = artifact_tx::prepare(dir, artifact_tx::Scope::VoiceConfig, &[change], &state)?;
    plan.check_server_properties(properties.as_deref().map(sha256).as_deref())?;
    Ok(plan.with_notes(notes))
}

/// `.mchub-voicechat.json`：不存在給新的 schema 1；格式不對或版本不支援就停止（只讀不寫）。
fn voice_state(dir: &Path) -> Result<Value> {
    let p = crate::fs_safe::child(dir, Path::new(artifact_tx::VOICE_STATE))?;
    crate::fs_safe::reject_links(&p)?;
    let v: Value = match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({"schema":1})),
        Err(_) => return Err(err("語音狀態紀錄無法讀取。")),
        Ok(m) if !m.is_file() || m.len() > 4 * 1024 * 1024 => return Err(err("語音狀態紀錄不是正常檔案，請先人工確認。")),
        Ok(_) => serde_json::from_slice(&fs::read(&p).map_err(|_| err("語音狀態紀錄無法讀取。"))?).map_err(|_| err("語音狀態紀錄（.mchub-voicechat.json）不是正確 JSON；平台不會覆寫，請先人工確認。"))?,
    };
    if v["schema"] != 1 || !v.is_object() {
        return Err(err("語音狀態紀錄（.mchub-voicechat.json）的格式版本不支援；平台只讀不寫，請先人工確認。"));
    }
    Ok(v)
}

// ---- 3. 給朋友的指引 ----

/// 給玩家的純文字安裝指引（由使用者自己複製分享，平台不寄送）：只放 Fabric 版本、官方連結、必要相依、
/// 實例 mods 說明與一個連線位址；不放本機路徑、伺服器端檔案、私有 IP 清單、log 或憑證。
pub fn share_text(pair: &Value, endpoint: &str) -> Result<String> {
    check_pair(pair)?;
    let (host, port) = parse_endpoint(endpoint)?;
    let addr = match (host, port) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h,
        (None, _) => return Err(err("請填玩家要連的主機名稱或 IP（可加「:埠號」）。")),
    };
    let s = |k: &str| pair[k].as_str().unwrap_or("");
    let mc = s("minecraft");
    let server = if s("server_loader") == "paper" { "Paper" } else { "Fabric" };
    let deps: Vec<String> = pair["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["side"] == "client" && d["project_id"].as_str().is_some_and(valid_id))
        .map(|d| match d["version_id"].as_str().filter(|v| valid_id(v)) {
            Some(v) => format!("   - https://modrinth.com/mod/{}/version/{v}", d["project_id"].as_str().unwrap_or("")),
            None => format!("   - https://modrinth.com/mod/{}（選 Minecraft {mc}、Fabric 的版本）", d["project_id"].as_str().unwrap_or("")),
        })
        .collect();
    let deps = if deps.is_empty() { "   Modrinth 上沒有列出其他必要模組；如果遊戲啟動時提示缺少模組，照提示到官方頁面補裝。".to_string() } else { deps.join("\n") };
    let beta = if pair["client_version_type"].as_str().is_some_and(|t| t != "release") { "（這一版在 Modrinth 標成測試版；因為伺服器裝的就是這一版，兩邊要一樣）" } else { "" };
    Ok(format!(
        "【Minecraft 遊戲內語音：玩家安裝說明】\n\
伺服器：Minecraft {mc}（{server} 伺服器）\n\
語音模組：Simple Voice Chat {svc}，玩家端請裝 Fabric 版「{cvn}」{beta}，版本要和伺服器一樣\n\
1. 用 Fabric Loader 開一個 Minecraft {mc} 的遊戲實例（啟動器自選）。\n\
2. 從官方 Modrinth 下載：https://modrinth.com/mod/simple-voice-chat/version/{cid}\n\
   必要相依：\n{deps}\n\
3. 把下載的 {file} 放進「這個遊戲實例」的 mods 資料夾（不要放到別的實例）。\n\
4. 開遊戲連到伺服器，按 V 打開語音設定，選麥克風與耳機，用測試功能聽自己的回放，再試按鍵說話。\n\
加入伺服器時填的位址（多人遊戲 → 新增伺服器）：{addr}（語音會自動連，不用另外填語音埠）\n\
玩家端官方設定教學：{HELP_CLIENT}\n\
Mac 玩家：請先看官方的 macOS 說明（麥克風權限等）：{HELP_MAC}\n",
        svc = s("svc_version"),
        cvn = s("client_version_number"),
        cid = s("client_version_id"),
        file = pair["client_file"]["filename"].as_str().unwrap_or(""),
    ))
}

// ---- 4. 安裝（委派插件／模組後端） ----

/// 伺服器端安裝計畫：Paper 是插件交易計畫，Fabric 是模組安裝計畫。
pub enum Install {
    Plugins { target: plugins::Target, plan: artifact_tx::Plan, pair: Value },
    Mods { plan: mods::InstallPlan, pair: Value },
}
impl Install {
    pub fn to_json(&self) -> Value {
        let (backend, plan, pair) = match self {
            Install::Plugins { plan, pair, .. } => ("plugins", plan.to_json(), pair),
            Install::Mods { plan, pair } => ("mods", plan.to_json(), pair),
        };
        json!({"backend":backend,"side":"server","svc_version":pair["svc_version"],"server_version_id":pair["server_version_id"],
            "server_version_number":pair["server_version_number"],"plan":plan,
            "text":format!("在開服電腦安裝 Simple Voice Chat {}（{}）；請先自己把伺服器關機，再按確認，平台才會下載、核對與換檔。裝好後要正常開機一次，語音設定檔才會產生。",
                pair["svc_version"].as_str().unwrap_or(""), if backend == "plugins" { "Paper 插件，放 plugins" } else { "Fabric 模組，放 mods" })})
    }
}

fn jars(dir: &Path, folder: &str) -> Result<Vec<(String, std::path::PathBuf)>> {
    let p = crate::fs_safe::child(dir, Path::new(folder))?;
    let rd = match fs::read_dir(&p) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(err(format!("無法讀取 {folder} 資料夾。"))),
    };
    let mut out: Vec<(String, std::path::PathBuf)> = rd
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(n, p)| n.to_ascii_lowercase().ends_with(".jar") && fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))
        .collect();
    out.sort();
    Ok(out)
}
/// Fabric 模組的 id 與版本（只讀 fabric.mod.json 文字，不執行）。
fn fabric_mod(path: &Path) -> Option<(String, String)> {
    let mut jar = crate::jar::Jar::open(path).ok()?;
    if jar.entry_size("fabric.mod.json")? > 256 * 1024 {
        return None;
    }
    let bytes = jar.read("fabric.mod.json").ok()??;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    Some((v["id"].as_str()?.to_string(), v["version"].as_str().unwrap_or("").to_string()))
}

/// 伺服器上已經有的 SVC（不論是不是平台裝的）：Paper 看 plugins 與停用區的 plugin.yml 名稱，Fabric 看 mods 的模組 id。
pub fn existing_install(dir: &Path, loader: &str) -> Result<Option<Value>> {
    let loader = server_loader(loader)?;
    crate::fs_safe::reject_links(dir)?;
    let folders: &[&str] = if loader == "paper" { &["plugins", artifact_tx::DISABLED_PLUGINS] } else { &["mods"] };
    let mut found_all: Vec<Value> = Vec::new();
    for folder in folders {
        for (name, path) in jars(dir, folder)? {
            let found = if loader == "paper" {
                plugins::inspect_jar(&path).ok().filter(|i| i["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("voicechat"))).map(|i| i["version"].as_str().unwrap_or("").to_string())
            } else {
                fabric_mod(&path).filter(|(id, _)| id == "voicechat").map(|(_, v)| v)
            };
            if let Some(version) = found {
                found_all.push(json!({"filename":name,"folder":folder,"version":version,"disabled":*folder == artifact_tx::DISABLED_PLUGINS}));
            }
        }
    }
    // 第一個（啟用中的優先，因為 plugins／mods 先掃）為主；其他列在 duplicates，畫面提醒使用者自己整理。
    let mut it = found_all.into_iter();
    Ok(it.next().map(|mut first| {
        let rest: Vec<Value> = it.collect();
        first["svc_version"] = first["version"].as_str().and_then(installed_svc).map_or(Value::Null, |v| json!(dotted(&v)));
        first["duplicates"] = json!(rest);
        first
    }))
}

/// 伺服器端安裝計畫（不下載、不改檔），精確採用配對選出的伺服器端版本。已有 SVC 就停止，不另裝重複 JAR。
pub fn plan_install(dir: &Path, loader: &str, minecraft: &str, pair: &Value, fetch: impl FnMut(&str) -> Result<Value>) -> Result<Install> {
    let loader = server_loader(loader)?;
    check_pair(pair)?;
    if pair["server_loader"] != loader || pair["minecraft"] != minecraft {
        return Err(err("語音版本配對和這台伺服器的類型或遊戲版本不同，請重新檢查。"));
    }
    if let Some(found) = existing_install(dir, loader)? {
        let where_ = if found["disabled"] == true { "（目前在停用區，請到插件管理啟用）" } else { "" };
        return Err(err(format!("這台已經有 Simple Voice Chat（{}{where_}），不會重複安裝；請直接進行語音設定。", found["filename"].as_str().unwrap_or(""))));
    }
    let vid = pair["server_version_id"].as_str().unwrap_or("");
    Ok(match loader {
        "paper" => {
            let target = plugins::Target { minecraft: minecraft.into(), platform: "paper".into() };
            let plan = plugins::Client::new(fetch).plan_install_version(&target, PROJECT_ID, vid, dir)?;
            Install::Plugins { target, plan, pair: pair.clone() }
        }
        _ => {
            let target = mods::Target { minecraft: minecraft.into(), loader: "fabric".into() };
            Install::Mods { plan: mods::Modrinth::new(fetch).plan_install_version(&target, PROJECT_ID, vid, dir)?, pair: pair.clone() }
        }
    })
}

/// 套用安裝計畫：呼叫端須持有維護鎖、確認已停服。
pub fn apply_install(dir: &Path, plan: &Install, download: impl FnMut(&str, &Path, &Checksum, u64) -> Result<()>) -> Result<Value> {
    match plan {
        Install::Plugins { target, plan, .. } => plugins::apply(dir, target, plan, download),
        Install::Mods { plan, .. } => mods::apply_plan(dir, plan, download),
    }
}

// ---- 5. 連線證據（任務 9）：平台檢測與使用者回報分開標示，指紋變了舊結果就不算 ----

/// 歷史最多留幾筆（含平台檢測與使用者回報）。
pub const HISTORY_MAX: usize = 20;
const TEST_ID_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn valid_test_id(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
/// 給朋友測試用的六碼代號（不含容易看錯的 0／O／1／I）。
pub fn new_test_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut n = RandomState::new().hash_one((SystemTime::now(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    (0..6)
        .map(|_| {
            let c = TEST_ID_CHARS[(n % TEST_ID_CHARS.len() as u64) as usize];
            n /= TEST_ID_CHARS.len() as u64;
            c as char
        })
        .collect()
}

/// 證據指紋：已裝 SVC 版本、實際語音埠、有效監聽位址、對外語音位址、這次開機的工作階段。
/// 任一項變了（或沒裝、已關機），之前的結果都不算「目前」。
pub fn context(installed_version: Option<&str>, config: &Value, session: Option<&str>) -> Value {
    json!({"svc_version": installed_version, "port": config["effective"]["port"], "bind": config["effective"]["bind_address"],
        "public_endpoint": config["public_endpoint"], "session": session})
}
/// 指紋齊全（有版本、有語音埠、伺服器正在跑）才可能有「目前」的結果。
pub fn usable(ctx: &Value) -> bool {
    ctx["svc_version"].is_string() && ctx["session"].is_string() && ctx["port"].is_u64()
}
fn is_current(entry: &Value, ctx: &Value) -> bool {
    usable(ctx) && entry["context"] == *ctx
}

/// 檢查的端點是不是這台的語音服務：埠要等於實際生效的語音埠，或（主機也相同時）等於對外語音位址的埠。
/// 對到別的埠（例如同機另一台伺服器的語音）就只記錄、不算這台的證據。
fn probe_matches(endpoint: &str, ctx: &Value) -> bool {
    let Some((host, port)) = endpoint.rsplit_once(':') else { return false };
    let Ok(port) = port.parse::<u64>() else { return false };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    let public = &ctx["public_endpoint"];
    ctx["port"].as_u64() == Some(port)
        || (public["port"].as_u64() == Some(port) && public["host"].as_str().is_some_and(|h| h.trim_start_matches('[').trim_end_matches(']').eq_ignore_ascii_case(&host)))
}

/// 平台檢測結果 → 一筆證據。只收 voice_probe 的「這台電腦」結果；網路層級永遠是 this_computer，不會變成區網或外網。
pub fn probe_evidence(result: &Value, test_id: &str, ctx: &Value, now: u64) -> Result<Value> {
    if result["source"] != "this_computer" || !matches!(result["state"].as_str(), Some("responded" | "timeout" | "error")) || !result["endpoint"].is_string() {
        return Err(err("檢測結果格式不對，沒有記錄。"));
    }
    // 平台檢測不需要代號（代號是給朋友的）；有給就要格式正確。
    let test_id = match test_id {
        "" => Value::Null,
        t if valid_test_id(t) => json!(t),
        _ => return Err(err("測試代號格式不對。")),
    };
    Ok(json!({"kind":"platform_probe","source":"platform","network":"this_computer","label":"平台檢測（從開服這台電腦送出，不代表外網）",
        "matches_server":probe_matches(result["endpoint"].as_str().unwrap_or(""), ctx),"test_id":test_id,"at":now,"state":result["state"],"endpoint":result["endpoint"],"resolved_address":result["resolved_address"],
        "elapsed_ms":result["elapsed_ms"],"attempts":result["attempts"],"rtt_ms":result["rtt_ms"],"detail":result["detail"],"context":ctx}))
}

/// 服主回填朋友的測試結果。只收白名單欄位、格式不對就拒絕；文字只會被存成資料，不會被執行或寄出。
/// test_id 必須是這台平台發出去的代號；network 沒填就是 unknown（不能算區網或外網）。
pub fn user_report(body: &Value, issued: &[String], ctx: &Value, now: u64) -> Result<Value> {
    let id = body["test_id"].as_str().map(|s| s.trim().to_ascii_uppercase()).filter(|s| valid_test_id(s) && issued.iter().any(|i| i == s)).ok_or_else(|| err("測試代號不對：請填平台給朋友的那組六碼代號。"))?;
    let network = match &body["network"] {
        Value::Null => "unknown",
        Value::String(s) if matches!(s.as_str(), "lan" | "wan" | "unknown") => s.as_str(),
        _ => return Err(err("朋友的網路只能選：同一個區網、外網、或不確定。")),
    };
    let endpoint = match &body["endpoint"] {
        Value::Null => Value::Null,
        Value::String(s) => match parse_endpoint(s)? {
            (Some(h), Some(p)) => json!(format!("{h}:{p}")),
            (Some(h), None) => json!(h),
            (None, _) => return Err(err("朋友連的位址要有主機名稱或 IP。")),
        },
        _ => return Err(err("朋友連的位址格式不對。")),
    };
    let tested_at = match &body["tested_at"] {
        Value::Null => Value::Null,
        Value::String(s)
            if (10..=40).contains(&s.len())
                && s.as_bytes()[..10].iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() })
                && s.bytes().all(|c| c.is_ascii_digit() || b"-:T+Z. ".contains(&c)) =>
        {
            json!(s)
        }
        _ => return Err(err("測試時間格式不對（例如 2026-12-03T20:00:00+08:00）。")),
    };
    let result = |k: &str| match &body[k] {
        Value::Null => Ok("not_tested"),
        Value::String(s) if matches!(s.as_str(), "ok" | "failed" | "not_tested") => Ok(s.as_str()),
        _ => Err(err("結果只能選：成功、失敗、沒測。")),
    };
    let (player, two_way) = (result("player_test")?, result("two_way")?);
    Ok(json!({"kind":"user_report","source":"user","label":"使用者回報（服主自述，平台沒有自己驗證）","test_id":id,"network":network,
        "endpoint":endpoint,"tested_at":tested_at,"player_test":player,"two_way":two_way,"at":now,"context":ctx}))
}

/// 四層狀態：本機 UDP（只看平台檢測）、區網／外網（只看標明網路的使用者回報）、雙向通話（使用者回報）。
/// 只用「目前」的證據，同層以最新一筆為準；沒有證據就是 unverified。
pub fn layers(history: &[Value], ctx: &Value) -> Value {
    let current: Vec<&Value> = history.iter().filter(|h| is_current(h, ctx)).collect();
    let view = |e: &Value, state: &str| json!({"state":state,"source":e["source"],"label":e["label"],"test_id":e["test_id"],"at":e["at"],"endpoint":e["endpoint"]});
    let latest = |f: &dyn Fn(&Value) -> Option<&'static str>| current.iter().rev().find_map(|e| f(e).map(|s| view(e, s))).unwrap_or_else(|| json!({"state":"unverified"}));
    let report = |e: &Value, net: &str| -> Option<&'static str> {
        if e["kind"] != "user_report" || e["network"] != net {
            return None;
        }
        match e["player_test"].as_str() {
            Some("ok") => Some("ok"),
            Some("failed") => Some("failed"),
            _ => None,
        }
    };
    json!({
        "local_udp": latest(&|e| if e["kind"] != "platform_probe" || e["matches_server"] == false { None } else {
            match e["state"].as_str() { Some("responded") => Some("ok"), Some("timeout") => Some("no_response"), Some("error") => Some("error"), _ => None }
        }),
        "lan": latest(&|e| report(e, "lan")),
        "wan": latest(&|e| report(e, "wan")),
        "two_way": latest(&|e| if e["kind"] != "user_report" { None } else {
            match e["two_way"].as_str() { Some("ok") => Some("ok"), Some("failed") => Some("failed"), _ => None }
        }),
        "stale": history.len() - current.len(),
    })
}
/// 歷史每筆加上 current（是否符合目前指紋），舊的保留給使用者看、但標成舊結果。
pub fn mark_current(history: &[Value], ctx: &Value) -> Vec<Value> {
    history
        .iter()
        .map(|h| {
            let mut h = h.clone();
            h["current"] = json!(is_current(&h, ctx));
            h
        })
        .collect()
}
/// 加一筆到歷史：平台檢測與使用者回報各自只留最新 HISTORY_MAX 筆（多按幾次檢查不會擠掉朋友的回報）。
pub fn push_history(history: &Value, entry: Value) -> Value {
    let mut v: Vec<Value> = history.as_array().cloned().unwrap_or_default();
    let kind = entry["kind"].clone();
    v.push(entry);
    let same = v.iter().filter(|e| e["kind"] == kind).count();
    let mut extra = same.saturating_sub(HISTORY_MAX);
    v.retain(|e| {
        if extra > 0 && e["kind"] == kind {
            extra -= 1;
            return false;
        }
        true
    });
    Value::Array(v)
}

/// 玩家指引加上測試代號與回報方式（代號由平台發，朋友只要把代號和結果告訴服主）。
pub fn share_text_with(pair: &Value, endpoint: &str, test_id: Option<&str>) -> Result<String> {
    let base = share_text(pair, endpoint)?;
    let Some(id) = test_id else { return Ok(base) };
    if !valid_test_id(id) {
        return Err(err("測試代號格式不對。"));
    }
    Ok(format!(
        "{base}\n【測試與回報】測試代號：{id}\n\
- 進到伺服器後，請服主幫你在遊戲裡輸入 /voicechat test 你的玩家名稱，確認你的語音有連上；再找一個人互相講話試試。\n\
- 把「測試代號、你是在同一個網路還是外面連、有沒有連上、雙方能不能互相聽到」告訴服主，由服主在平台上記錄。\n"
    ))
}

/// 從主控台紀錄判斷這次開機的語音服務狀態：只看最後一個「» 平台：開機中」之後的行。
/// 看不到開機紀錄（被擠出緩衝區）就回 unconfirmed，不拿舊紀錄當證據。
pub fn service_report(lines: &[String], alive: bool) -> Value {
    if !alive {
        return json!({"state":"not_running","text":"伺服器沒有在執行。"});
    }
    let Some(start) = lines.iter().rposition(|l| l.starts_with("» 平台：開機中")) else {
        return json!({"state":"unconfirmed","text":"找不到這次開機的紀錄，無法從主控台確認語音服務。"});
    };
    let mut out = json!({"state":"not_seen","text":"這次開機還沒看到語音服務啟動的訊息（可能還在載入，或 Simple Voice Chat 沒有載入）。"});
    for l in &lines[start + 1..] {
        if let Some(i) = l.find("Voice chat server started at ") {
            let rest = &l[i + "Voice chat server started at ".len()..];
            let tail = rest.trim().strip_prefix("port ").unwrap_or(rest.trim());
            let digits: String = tail.rsplit(':').next().unwrap_or("").chars().take_while(char::is_ascii_digit).collect();
            out = json!({"state":"started","port":digits.parse::<u16>().ok(),"text":"這次開機語音服務已啟動。"});
        } else if l.contains("Voice chat server error") {
            out = json!({"state":"failed","line":l.chars().take(300).collect::<String>(),"text":"這次開機語音服務出錯（常見原因：語音埠被別的程式占用）。"});
        }
    }
    out
}

/// 檢查目標：主機與埠成對決定。沒填主機時，有對外語音位址就用（主機＋對外埠），否則用監聽位址（所有位址＝127.0.0.1）＋實際語音埠；
/// 填了主機沒填埠時，主機是對外語音位址就用對外埠，其他用實際語音埠。埠要是 1–65535 的數字。
pub fn probe_target(config: &Value, body: &Value) -> crate::Result<(String, u16)> {
    let effective = config["effective"]["port"].as_u64();
    let public_host = config["public_endpoint"]["host"].as_str();
    let public_port = config["public_endpoint"]["port"].as_u64();
    let bind = config["effective"]["bind_address"].as_str().filter(|b| *b != "*" && !b.is_empty() && *b != "0.0.0.0" && *b != "::");
    let typed = body["host"].as_str().map(str::trim).filter(|h| !h.is_empty());
    let (host, default_port) = match typed {
        Some(h) if public_host.is_some_and(|p| p.eq_ignore_ascii_case(h)) => (h.to_string(), public_port.or(effective)),
        Some(h) => (h.to_string(), effective),
        None => match public_host {
            Some(h) => (h.to_string(), public_port.or(effective)),
            None => (bind.map_or_else(|| "127.0.0.1".to_string(), |b| if b.contains(':') { format!("[{b}]") } else { b.to_string() }), effective),
        },
    };
    let port = match &body["port"] {
        Value::Null => default_port,
        Value::String(t) if t.trim().is_empty() => default_port,
        Value::String(t) => Some(t.trim().parse::<u64>().map_err(|_| UserError::new("要檢查的埠要是 1 到 65535 的數字。"))?),
        Value::Number(n) => n.as_u64(),
        _ => None,
    };
    let port = port.filter(|p| (1..=65535).contains(p)).ok_or_else(|| UserError::new("認不出要檢查的語音埠：請填 1 到 65535 的數字，或先確認語音設定。"))?;
    Ok((host, port as u16))
}
