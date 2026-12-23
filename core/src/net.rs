//! 下載：只連列名的官方網域、只走 HTTPS、轉址每一跳都重新檢查網域、核對檢查碼。
use crate::{Result, UserError};
use sha1::{Digest, Sha1};
use sha2::{Sha256, Sha512};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use ureq::http::Uri;

pub const ALLOWED_HOSTS: [&str; 8] = [
    "piston-meta.mojang.com", "piston-data.mojang.com", "launchermeta.mojang.com", "launcher.mojang.com",
    "meta.fabricmc.net", "files.minecraftforge.net", "maven.minecraftforge.net", "maven.neoforged.net",
];
/// 新版提醒只讀這個固定網址上的版本號，不下載、不換檔。
pub const VERSION_URL: &str = "https://mc-hub-version.pages.dev/version.json";
/// 產品名稱、版本與公開專案聯絡網址（Paper 等官方 API 要求可聯絡的 User-Agent；不放私人 Email）。
const USER_AGENT: &str = concat!("MCServerHub/", env!("CARGO_PKG_VERSION"), " (+https://github.com/andytsui330/mc-server-hub)");

#[derive(Clone,Copy)]
pub enum Source { Existing,Modrinth,Temurin,Paper }

pub fn check_url_from(url:&str,source:&Source)->Result<()> {
    if matches!(source,Source::Existing){return check_url(url);}
    let ok=url.parse::<Uri>().is_ok_and(|u|{
        if u.scheme_str()!=Some("https")||u.port().is_some()||u.authority().is_none_or(|a|Some(a.as_str())!=u.host()){return false;}
        let host=u.host().unwrap_or("");let path=u.path();
        match source{
            Source::Modrinth=>(host=="api.modrinth.com"&&path.starts_with("/v2/"))||(host=="cdn.modrinth.com"&&path.starts_with("/data/")),
            Source::Temurin=>{
                if host=="api.adoptium.net"{return path.starts_with("/v3/");}
                if host=="release-assets.githubusercontent.com"{return true;}
                let lower=path.to_ascii_lowercase();
                if host!="github.com"||["%2f","%5c","%2e","\\"].iter().any(|s|lower.contains(s)) {return false;}
                let parts:Vec<_>=path.split('/').collect();
                parts.len()>=7&&parts[1]=="adoptium"&&parts[2].strip_prefix("temurin").and_then(|s|s.strip_suffix("-binaries")).is_some_and(|n|!n.is_empty()&&n.bytes().all(|b|b.is_ascii_digit()))&&parts[3]=="releases"&&parts[4]=="download"&&!parts.iter().any(|p|*p==".."||*p==".")
            },
            Source::Paper=>{
                let lower=path.to_ascii_lowercase();
                if ["%2f","%5c","%2e","\\"].iter().any(|s|lower.contains(s))||path.split('/').any(|p|p==".."||p=="."){return false;}
                (host=="fill.papermc.io"&&(path=="/v3/projects/paper"||path.starts_with("/v3/projects/paper/")))||(host=="fill-data.papermc.io"&&path.starts_with("/v1/objects/"))
            },
            Source::Existing=>false
        }
    });
    if ok{Ok(())}else{Err(UserError::new("下載網址不在這項功能的官方來源白名單，已停止。"))}
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0) // 轉址自己處理，才能每一跳都檢查網域
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .timeout_connect(Some(timeout))
        .timeout_recv_response(Some(timeout))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(900)))
        .build()
        .into()
}

pub fn check_url(url: &str) -> Result<()> {
    let ok = url.parse::<Uri>().is_ok_and(|u| {
        u.scheme_str() == Some("https") && u.host().is_some_and(|h| ALLOWED_HOSTS.contains(&h)) && u.port().is_none()
    });
    if ok { Ok(()) } else { Err(UserError::new("下載網址不是官方來源，已停止。")) }
}

/// 轉址目的地：完整網址或同網站的 /路徑；其他寫法一律不接受。
fn redirect_target(from: &str, location: &str) -> Option<String> {
    if location.starts_with("https://") || location.starts_with("http://") {
        return Some(location.to_string());
    }
    let u = from.parse::<Uri>().ok()?;
    if !location.starts_with('/') || location.starts_with("//") {
        return None;
    }
    Some(format!("{}://{}{location}", u.scheme_str()?, u.authority()?))
}

fn open(url: &str) -> Result<ureq::Body> {
    open_from(url,&Source::Existing)
}

/// 轉址每一跳：先換成完整網址，再用同一個來源白名單重查；外站、內網、相對寫法一律停止。
pub fn follow_redirect(from:&str,location:&str,source:&Source)->Result<String>{
    let next=redirect_target(from,location).ok_or_else(|| UserError::new("官方伺服器轉到看不懂的網址，已停止。"))?;
    check_url_from(&next,source)?;
    Ok(next)
}

/// 429 的 Retry-After：只收秒數，其他寫法用保守的 60 秒，最多等一小時。
pub fn parse_retry_after(value:Option<&str>)->u64{
    value.and_then(|v|v.trim().parse::<u64>().ok()).map_or(60,|n|n.clamp(1,3600))
}

/// 各網站要求稍候到何時；期限內不再連線（不密集重試）。
#[derive(Default)]
pub struct RateLimits(HashMap<String,Instant>);

impl RateLimits{
    pub fn block(&mut self,host:&str,secs:u64,now:Instant){self.0.insert(host.to_string(),now+Duration::from_secs(secs));}
    /// 還要等幾秒（無條件進位）；期限已到就移除並回 None。
    pub fn left(&mut self,host:&str,now:Instant)->Option<u64>{
        let until=*self.0.get(host)?;
        if now>=until{self.0.remove(host);return None;}
        let d=until-now;Some(d.as_secs()+u64::from(d.subsec_nanos()>0))
    }
}

static RETRY_AT:LazyLock<Mutex<RateLimits>>=LazyLock::new(||Mutex::new(RateLimits::default()));

/// 一次回應之後該怎麼走：拿到資料、照白名單轉址、或被要求稍候。
#[derive(Debug,PartialEq)]
pub enum Hop{Done,Redirect(String),RateLimited(u64)}

/// 每一跳的判斷（純函式，可離線測）：轉址目的地重查白名單，429 依 Retry-After，其他非 2xx 停止。
pub fn next_hop(url:&str,status:u16,location:Option<&str>,retry_after:Option<&str>,source:&Source)->Result<Hop>{
    if (300..400).contains(&status){return follow_redirect(url,location.unwrap_or(""),source).map(Hop::Redirect);}
    if status==429{return Ok(Hop::RateLimited(parse_retry_after(retry_after)));}
    if !(200..300).contains(&status){return Err(UserError::new(format!("官方伺服器回應錯誤（{status}），請稍後再試。")));}
    Ok(Hop::Done)
}

fn open_from(url:&str,source:&Source)->Result<ureq::Body>{
    let agent = agent(Duration::from_secs(30));
    let mut url = url.to_string();
    check_url_from(&url,source)?;
    for _ in 0..5 {
        let host=url.parse::<Uri>().ok().and_then(|u|u.host().map(str::to_string)).unwrap_or_default();
        if let Some(n)=RETRY_AT.lock().unwrap_or_else(|e|e.into_inner()).left(&host,Instant::now()){return Err(UserError::new(format!("官方伺服器請平台稍候，請約 {n} 秒後再試。")));}
        let resp = agent.get(&url).call().map_err(|_| UserError::new("連不上官方伺服器，請檢查網路後再試。"))?;
        let header=|k:&str|resp.headers().get(k).and_then(|v|v.to_str().ok()).map(str::to_string);
        match next_hop(&url,resp.status().as_u16(),header("location").as_deref(),header("retry-after").as_deref(),source)?{
            Hop::Redirect(next)=>url=next,
            Hop::RateLimited(n)=>{
                RETRY_AT.lock().unwrap_or_else(|e|e.into_inner()).block(&host,n,Instant::now());
                return Err(UserError::new(format!("官方伺服器請求太頻繁，請約 {n} 秒後再試。")));
            }
            Hop::Done=>return Ok(resp.into_body()),
        }
    }
    Err(UserError::new("官方網址轉址太多次，已停止。"))
}

pub fn fetch_json_from(url:&str,source:&Source)->Result<serde_json::Value>{
    let data=open_from(url,source)?.with_config().limit(16<<20).read_to_vec().map_err(|_|UserError::new("官方資料下載不完整，請稍後再試"))?;
    serde_json::from_slice(&data).map_err(|_|UserError::new("官方資料格式不正確，請稍後再試"))
}

pub fn download_from(url:&str,dest:&Path,want:Option<&Checksum>,size:Option<u64>,progress:&mut dyn FnMut(f64),source:&Source)->Result<()>{
    let body=open_from(url,source)?;let total=size.or_else(||body.content_length()).unwrap_or(0);save_stream(body.into_reader(),dest,total,want,progress)
}

pub fn fetch_json(url: &str, sha1: Option<&str>) -> Result<serde_json::Value> {
    let data = open(url)?
        .with_config()
        .limit(50 << 20)
        .read_to_vec()
        .map_err(|_| UserError::new("官方版本資料下載不完整，請稍後再試。"))?;
    if sha1.is_some_and(|want| hex(&Sha1::digest(&data)) != want.to_ascii_lowercase()) {
        return Err(UserError::new("官方版本資料核對不符，已停止。請稍後再試。"));
    }
    serde_json::from_slice(&data).map_err(|_| UserError::new("官方版本資料格式不對，請稍後再試。"))
}

#[derive(Clone, Debug)]
pub enum Checksum {
    Sha1(String),
    Sha256(String),
    Sha512(String),
}

/// 檢查碼只能防「下載壞掉」，防不了來源本身被換。
pub fn download(url: &str, dest: &Path, want: Option<&Checksum>, size: Option<u64>, progress: &mut dyn FnMut(f64)) -> Result<()> {
    let body = open(url)?;
    let total = size.or_else(|| body.content_length()).unwrap_or(0);
    save_stream(body.into_reader(), dest, total, want, progress)
}

/// 邊收邊寫到 .part、邊算檢查碼；長度或檢查碼不對就刪掉 .part，對了才改成正式檔名。
pub fn save_stream(mut r: impl Read, dest: &Path, total: u64, want: Option<&Checksum>, progress: &mut dyn FnMut(f64)) -> Result<()> {
    const MAX_DOWNLOAD: u64 = 2 << 30;
    if total > MAX_DOWNLOAD { return Err(UserError::new("下載檔案超過 2 GB 安全限制，已停止。")); }
    // 每次唯一的 .part＋create_new：既有同名檔（含硬連結／捷徑）不會被截斷；上次中斷留下的舊 .part 也不會擋住重新下載。
    let mut opened = None;
    for _ in 0..16 {
        let part = crate::fs_safe::unique_sibling(dest, "part").map_err(|_| UserError::new("下載目的地檔名不對，已停止。"))?;
        match OpenOptions::new().write(true).create_new(true).open(&part) {
            Ok(f) => { opened = Some((f, part)); break; }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(UserError::new(format!("無法建立下載暫存檔：{e}"))),
        }
    }
    let (mut f, part) = opened.ok_or_else(|| UserError::new("無法建立下載暫存檔，已停止並保留原檔。"))?;
    let part = part.as_path();
    let (mut s1, mut s256, mut s512, mut got) = (Sha1::new(), Sha256::new(), Sha512::new(), 0u64);
    let written = (|| -> std::io::Result<()> {
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                return f.sync_all();
            }
            if got.saturating_add(n as u64)>MAX_DOWNLOAD || total>0&&got.saturating_add(n as u64)>total{return Err(std::io::Error::other("下載資料超過安全限制或官方宣告大小"));}
            f.write_all(&buf[..n])?;
            match want {
                Some(Checksum::Sha256(_)) => s256.update(&buf[..n]),
                Some(Checksum::Sha512(_)) => s512.update(&buf[..n]),
                _ => s1.update(&buf[..n]),
            }
            got += n as u64;
            if total > 0 {
                progress(got as f64 / total as f64);
            }
        }
    })();
    drop(f);
    let fail = |msg: String| {
        let _ = fs::remove_file(part);
        Err(UserError::new(msg))
    };
    if written.is_err() || (total > 0 && got != total) {
        return fail("下載不完整（網路可能中斷了），請再試一次。".into());
    }
    let (name, expect, actual) = match want {
        Some(Checksum::Sha1(w)) => ("SHA-1", w, hex(&s1.finalize())),
        Some(Checksum::Sha256(w)) => ("SHA-256", w, hex(&s256.finalize())),
        Some(Checksum::Sha512(w)) => ("SHA-512", w, hex(&s512.finalize())),
        None => return fs::rename(part, dest).map_err(|e| UserError::new(format!("存不了下載的檔案：{e}"))),
    };
    if actual != expect.to_ascii_lowercase() {
        return fail(format!("下載的檔案核對不符（{name} 不一致），已刪除。請再試一次。"));
    }
    fs::rename(part, dest).map_err(|e| UserError::new(format!("存不了下載的檔案：{e}")))
}

/// Modrinth 檔案資料裡的 SHA-512。沒給或格式不對就停止，不退回較弱的 SHA-1。
pub fn modrinth_sha512(file: &serde_json::Value) -> Result<String> {
    file["hashes"]["sha512"].as_str().filter(|h| h.len() == 128 && h.bytes().all(|b| b.is_ascii_hexdigit())).map(str::to_ascii_lowercase)
        .ok_or_else(|| UserError::new("Modrinth 沒有提供正確的 SHA-512 檢查碼，無法確認檔案是否完整，已停止下載。請稍後再試，或改到官方頁面手動處理。"))
}

/// 換檔前重讀暫存檔，再核對一次大小與 SHA-512。
pub fn check_sha512(p: &Path, want: &str, size: u64) -> Result<()> {
    let mut f = fs::File::open(p).map_err(|_| UserError::new("下載的檔案無法讀取。"))?;
    let (mut sha, mut buf, mut n) = (Sha512::new(), vec![0u8; 65536], 0u64);
    loop {
        let k = f.read(&mut buf).map_err(|_| UserError::new("下載的檔案無法讀取。"))?;
        if k == 0 { break; }
        n += k as u64;
        sha.update(&buf[..k]);
    }
    if n != size || hex(&sha.finalize()) != want {
        return Err(UserError::new("下載檔案的大小或 SHA-512 與來源資料不符，已停止，沒有換檔。"));
    }
    Ok(())
}

/// 讀官方的 .sha1／.sha256 小檔（最多 200 bytes）。
pub fn fetch_checksum(url: &str, algo: &str) -> Result<String> {
    let mut data = Vec::new();
    open(url)?.into_reader().take(201).read_to_end(&mut data)
        .map_err(|_| UserError::new("連不上官方伺服器，請檢查網路後再試。"))?;
    parse_checksum(&data, algo)
}

/// 只收對的長度的十六進位，取第一個字（官方檔有時後面接檔名）。
pub fn parse_checksum(data: &[u8], algo: &str) -> Result<String> {
    let len = if algo == "sha1" { 40 } else { 64 };
    let text = String::from_utf8_lossy(data);
    match text.split_whitespace().next() {
        Some(w) if data.len() <= 200 && w.len() == len && w.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(w.to_ascii_lowercase()),
        _ => Err(UserError::new("官方的檢查碼檔案格式不對，已停止。請稍後再試。")),
    }
}

/// 有比 current 新的版本就回傳版本號；內容不是「數字.數字.數字」一律當沒有。
pub fn newer_version(body: &[u8], current: &str) -> Option<String> {
    let ws = |b: &u8| b" \t\n\r\x0b\x0c".contains(b);
    let start = body.iter().position(|b| !ws(b)).unwrap_or(body.len());
    let end = body.iter().rposition(|b| !ws(b)).map_or(start, |i| i + 1);
    let parse = |s: &[u8]| -> Option<Vec<u32>> {
        let parts: Vec<&[u8]> = s.split(|&b| b == b'.').collect();
        (parts.len() == 3 && parts.iter().all(|p| (1..=4).contains(&p.len()) && p.iter().all(u8::is_ascii_digit)))
            .then(|| parts.iter().map(|p| std::str::from_utf8(p).unwrap().parse().unwrap()).collect())
    };
    let latest = parse(&body[start..end])?;
    let now: Vec<u32> = current.split('.').map(|x| x.parse().unwrap_or(0)).collect();
    (latest > now).then(|| latest.iter().map(u32::to_string).collect::<Vec<_>>().join("."))
}

/// 問固定網址有沒有新版；連不上、內容不對一律回 None，不影響開服。只讀 32 bytes、不跟隨轉址。
pub fn check_update() -> Option<String> {
    let resp = agent(Duration::from_secs(8)).get(VERSION_URL).call().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut data = Vec::new();
    resp.into_body().into_reader().take(32).read_to_end(&mut data).ok()?;
    newer_version(&data, env!("CARGO_PKG_VERSION"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_official_https() {
        assert!(check_url("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json").is_ok());
        for bad in ["http://piston-meta.mojang.com/x", "https://evil.com/x", "https://piston-meta.mojang.com.evil.com/x",
                    "https://piston-meta.mojang.com:8443/x", "ftp://maven.neoforged.net/x", "not a url"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn security_download_preserves_foreign_part_hardlink() {
        let d = crate::fs_safe::tests::temp("security-part");
        let victim = d.join("unrelated.txt");
        fs::write(&victim, b"keep").unwrap();
        fs::hard_link(&victim, d.join("server.jar.part")).unwrap();
        save_stream(&b"new"[..], &d.join("server.jar"), 3, None, &mut |_| {}).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert_eq!(fs::read(d.join("server.jar.part")).unwrap(), b"keep", "既有 .part 不可被寫入");
        assert_eq!(fs::read(d.join("server.jar")).unwrap(), b"new");
    }

    #[test]
    fn security_regression_download_recovers_from_stale_part() {
        // 下載中斷留下的 .part 不能讓之後永遠下載不了
        let d = crate::fs_safe::tests::temp("security-stale-part");
        fs::write(d.join("server.jar.part"), b"half").unwrap();
        save_stream(&b"abc"[..], &d.join("server.jar"), 3, None, &mut |_| {}).unwrap();
        assert_eq!(fs::read(d.join("server.jar")).unwrap(), b"abc");
    }

    #[test]
    fn security_download_rejects_unbounded_declared_size_without_reading() {
        struct NeverRead;
        impl Read for NeverRead {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> { panic!("must reject before reading"); }
        }
        let d = crate::fs_safe::tests::temp("security-size");
        assert!(save_stream(NeverRead, &d.join("server.jar"), u64::MAX, None, &mut |_| {}).is_err());
    }

    #[test]
    fn redirects() {
        let from = "https://maven.neoforged.net/a/b";
        assert_eq!(redirect_target(from, "/c").as_deref(), Some("https://maven.neoforged.net/c"));
        assert_eq!(redirect_target(from, "https://evil.com/x").as_deref(), Some("https://evil.com/x")); // 交給下一輪 check_url 擋
        assert_eq!(redirect_target(from, "//evil.com/x"), None);
        assert_eq!(redirect_target(from, "c"), None);
    }

    #[test]
    fn checksum_file() {
        let h = "A".repeat(40);
        assert_eq!(parse_checksum(format!("{h}  forge.jar\n").as_bytes(), "sha1").unwrap(), "a".repeat(40));
        assert!(parse_checksum(h.as_bytes(), "sha256").is_err());
        assert!(parse_checksum(b"<html>", "sha1").is_err());
        assert!(parse_checksum(&[b'a'; 201], "sha1").is_err());
    }

    #[test]
    fn stream_checks_size_and_hash() {
        let d = std::env::temp_dir().join(format!("mchub-net-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let dest = d.join("server.jar");
        let sha1_abc = "a9993e364706816aba3e25717850c26c9cd0d89d";
        let mut seen = 0.0;
        save_stream(&b"abc"[..], &dest, 3, Some(&Checksum::Sha1(sha1_abc.to_uppercase())), &mut |p| seen = p).unwrap();
        assert_eq!((fs::read(&dest).unwrap(), seen), (b"abc".to_vec(), 1.0));
        let e = save_stream(&b"abc"[..], &dest, 4, None, &mut |_| {}).unwrap_err();
        assert!(e.msg.contains("不完整"));
        let e = save_stream(&b"abd"[..], &dest, 0, Some(&Checksum::Sha256("0".repeat(64))), &mut |_| {}).unwrap_err();
        assert!(e.msg.contains("SHA-256"));
        let sha512_abc = "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";
        let e = save_stream(&b"abd"[..], &dest, 3, Some(&Checksum::Sha512(sha512_abc.into())), &mut |_| {}).unwrap_err();
        assert!(e.msg.contains("SHA-512"));
        assert!(!fs::read_dir(&d).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".part")), "失敗要清掉 .part");
        assert_eq!(fs::read(&dest).unwrap(), b"abc", "失敗不能動到舊檔");
        save_stream(&b"abc"[..], &d.join("s512.jar"), 3, Some(&Checksum::Sha512(sha512_abc.to_uppercase())), &mut |_| {}).unwrap();
        fs::remove_dir_all(d).unwrap();
    }

    /// 真的連一次 Mojang，確認 HTTPS 憑證與白名單能用。要連網，平常不跑：cargo test -- --ignored
    #[test]
    #[ignore]
    fn live_mojang_manifest() {
        let v = fetch_json("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json", None).unwrap();
        assert!(v["versions"].as_array().unwrap().len() > 100);
    }
}
