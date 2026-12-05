//! Paper：用官方 Fill v3 查版本、build、最低 Java 與下載資產；純解析可離線測試。
//! 只認 `channel=STABLE` 的 build，支援狀態（support.status）另外保留；不自動換遊戲版本或 build。
use crate::platform::Os;
use crate::{java, java_install, net, Result, UserError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const API: &str = "https://fill.papermc.io/v3/projects/paper";
/// 官方下載資產位置：`https://fill-data.papermc.io/v1/objects/<sha256>/<檔名>`。
pub const ASSET_BASE: &str = "https://fill-data.papermc.io/v1/objects/";
/// metadata 快取 15 分鐘（官方建議不要密集查詢）。
pub const CACHE_FOR: Duration = Duration::from_secs(15 * 60);
/// Paper JAR 目前約 40–60 MB；超過 256 MB 視為資料異常。
const MAX_JAR: u64 = 256 << 20;

fn bad(msg: impl Into<String>) -> UserError {
    UserError::new(format!("Paper：{}", msg.into()))
}

/// 已鎖定的 Paper 版本：遊戲版本、build、發布管道、官方支援狀態、最低 Java 與精確下載資訊。
#[derive(Debug, Clone, PartialEq)]
pub struct PaperRelease {
    pub minecraft: String,
    pub build: u64,
    pub channel: String,
    pub support: String,
    pub java_min: u32,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

impl PaperRelease {
    pub fn to_json(&self) -> Value {
        json!({"minecraft": self.minecraft, "build": self.build, "channel": self.channel, "support": self.support,
               "java_min": self.java_min, "url": self.url, "sha256": self.sha256, "size": self.size})
    }

    /// 從平台紀錄讀回（重試、接續用）；欄位不齊或不合規則就當沒有。
    pub fn from_json(v: &Value) -> Option<Self> {
        let r = PaperRelease {
            minecraft: v["minecraft"].as_str()?.to_string(),
            build: v["build"].as_u64()?,
            channel: v["channel"].as_str()?.to_string(),
            support: v["support"].as_str()?.to_string(),
            java_min: u32::try_from(v["java_min"].as_u64()?).ok()?,
            url: v["url"].as_str()?.to_string(),
            sha256: v["sha256"].as_str()?.to_string(),
            size: v["size"].as_u64()?,
        };
        check_release(&r).ok().map(|_| r)
    }

    pub fn jar_name(&self) -> String {
        format!("paper-{}-{}.jar", self.minecraft, self.build)
    }
}

/// 遊戲版本只收 ASCII 數字開頭的「英數、點、減號」，才組進網址與檔名。
fn check_mc(mc: &str) -> Result<()> {
    let ok = !mc.is_empty()
        && mc.len() <= 32
        && mc.as_bytes()[0].is_ascii_digit()
        && mc.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !mc.contains("..");
    if ok { Ok(()) } else { Err(bad("遊戲版本格式不正確")) }
}

fn valid_support(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
}

/// 某遊戲版本的 Fill v3 網址；builds 清單是後面加 `/builds`。
pub fn version_url(mc: &str) -> Result<String> {
    check_mc(mc)?;
    Ok(format!("{API}/versions/{mc}"))
}

/// 專案資料裡的正式版遊戲版本（新到舊）；pre／rc 不列進預設清單。
pub fn versions(project: &Value) -> Vec<String> {
    project["versions"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .filter(|v| check_mc(v).is_ok() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        .map(str::to_string)
        .collect()
}

/// 取這個遊戲版本最新的 STABLE build。
pub fn resolve(mc: &str, version: &Value, builds: &Value) -> Result<PaperRelease> {
    resolve_build(mc, version, builds, None)
}

/// 指定 build 時只接受那一個 STABLE build；找不到就停止，不換成別的 build 或遊戲版本。
pub fn resolve_build(mc: &str, version: &Value, builds: &Value, build: Option<u64>) -> Result<PaperRelease> {
    check_mc(mc)?;
    let v = &version["version"];
    if v["id"].as_str() != Some(mc) {
        return Err(bad(format!("官方回傳的版本資料不是 {mc}，已停止，不會換成其他遊戲版本")));
    }
    let java_min = v["java"]["version"]["minimum"]
        .as_u64()
        .filter(|n| (8..=99).contains(n))
        .ok_or_else(|| bad(format!("官方資料沒有寫 {mc} 需要的最低 Java，已停止，不會猜測 Java 版本")))? as u32;
    // 官方沒寫或寫法看不懂就標 UNKNOWN（畫面會顯示「支援狀態不明」），不當成支援中。
    let support = v["support"]["status"].as_str().filter(|s| valid_support(s)).unwrap_or("UNKNOWN").to_string();
    let list = builds.as_array().ok_or_else(|| bad(format!("{mc} 的 build 清單格式不正確，請稍後再試")))?;
    let mut stable = list.iter().filter(|b| b["channel"] == "STABLE" && b["id"].as_u64().is_some_and(|n| n > 0));
    let chosen = match build {
        Some(n) => stable.find(|b| b["id"].as_u64() == Some(n)).ok_or_else(|| bad(format!("找不到 {mc} 的穩定版 build {n}，已停止，不會換成其他 build")))?,
        None => stable
            .max_by_key(|b| b["id"].as_u64())
            .ok_or_else(|| bad(format!("{mc} 目前沒有穩定版 build，請換一個遊戲版本（不會自動改用測試版）")))?,
    };
    let d = &chosen["downloads"]["server:default"];
    let r = PaperRelease {
        minecraft: mc.to_string(),
        build: chosen["id"].as_u64().unwrap_or(0),
        channel: "STABLE".into(),
        support,
        java_min,
        url: d["url"].as_str().unwrap_or("").to_string(),
        sha256: d["checksums"]["sha256"].as_str().unwrap_or("").to_ascii_lowercase(),
        size: d["size"].as_u64().unwrap_or(0),
    };
    let name = d["name"].as_str().unwrap_or("");
    if name != r.jar_name() {
        return Err(bad("下載檔名和指定的版本、build 不符，已停止"));
    }
    check_release(&r)?;
    Ok(r)
}

/// 下載前的資產政策：只收官方資產網址，網址裡的 hash、檔名要與 metadata 完全一致。
pub fn check_release(r: &PaperRelease) -> Result<()> {
    check_mc(&r.minecraft)?;
    if r.build == 0 || r.channel != "STABLE" || !(8..=99).contains(&r.java_min) || !valid_support(&r.support) {
        return Err(bad("版本資料不完整"));
    }
    if r.sha256.len() != 64 || !r.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(bad("官方 SHA-256 格式不正確，已停止"));
    }
    if r.size == 0 || r.size > MAX_JAR {
        return Err(bad("官方檔案大小不合理，已停止"));
    }
    if r.url != format!("{ASSET_BASE}{}/{}", r.sha256, r.jar_name()) {
        return Err(bad("下載網址不是已核對的官方資產位置，已停止"));
    }
    net::check_url_from(&r.url, &net::Source::Paper)
}

/// 下載鎖定的 Paper JAR：再驗一次資產政策，核對大小與 SHA-256，不對就刪掉半成品。
pub fn download(r: &PaperRelease, dest: &Path, progress: &mut dyn FnMut(f64)) -> Result<()> {
    download_with(r, dest, progress, |url, dest, sum, size, progress| {
        net::download_from(url, dest, Some(sum), Some(size), progress, &net::Source::Paper)
    })
}

pub fn download_with(
    r: &PaperRelease,
    dest: &Path,
    progress: &mut dyn FnMut(f64),
    download: impl FnOnce(&str, &Path, &net::Checksum, u64, &mut dyn FnMut(f64)) -> Result<()>,
) -> Result<()> {
    check_release(r)?;
    download(&r.url, dest, &net::Checksum::Sha256(r.sha256.clone()), r.size, progress)
}

/// 依 Paper 的最低 Java 判斷：已有可用的就用；沒有就查同平台、同架構的平台專用 Java。
/// 查不到對應架構時回 `need_choice`，不拿 x64 代替 arm64，也不默默降級。
pub fn java_requirement(
    java_min: u32,
    os: Os,
    arch: &str,
    found: &[(u32, PathBuf)],
    fetch: impl FnMut(&str) -> Result<Value>,
) -> Value {
    if let Some((have, path)) = java::best_java(Some(java_min), found) {
        return json!({"state": "ready", "need": java_min, "arch": arch, "have": have, "path": path.display().to_string(), "release": null});
    }
    let need_choice = |reason: String| {
        json!({"state": "need_choice", "need": java_min, "arch": arch, "release": null,
               "reason": format!("電腦上沒有 Java {java_min} 以上，平台也找不到這台電腦（{arch}）可用的官方 Java：{reason}。請自行選擇已安裝的 Java，或先停止建立。")})
    };
    match java_install::resolve_temurin_with(java_min, os, arch, fetch) {
        Ok(r) if r.major == java_min && r.arch == arch => json!({"state": "download", "need": java_min, "arch": arch,
            "release": {"major": r.major, "version": r.version, "arch": r.arch, "size": r.size, "sha256": r.sha256, "url": r.archive_url}}),
        Ok(_) => need_choice("官方資產與需求不符".into()),
        Err(e) => need_choice(e.msg),
    }
}

/// Fill v3 查詢：同一網址 15 分鐘內共用，不密集打官方 API。
#[derive(Default)]
pub struct Fill {
    cache: Mutex<HashMap<String, (Instant, Value)>>,
}

impl Fill {
    fn get(&self, url: &str, fetch: &mut impl FnMut(&str) -> Result<Value>, fresh: bool) -> Result<Value> {
        if !fresh && let Some((_, v)) = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(url).filter(|(t, _)| t.elapsed() < CACHE_FOR) {
            return Ok(v.clone());
        }
        let v = fetch(url)?;
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, (t, _)| t.elapsed() < CACHE_FOR);
        cache.insert(url.to_string(), (Instant::now(), v.clone()));
        Ok(v)
    }

    pub fn release_with(&self, mc: &str, build: Option<u64>, mut fetch: impl FnMut(&str) -> Result<Value>) -> Result<PaperRelease> {
        let url = version_url(mc)?;
        let version = self.get(&url, &mut fetch, false)?;
        let builds_url = format!("{url}/builds");
        let builds = self.get(&builds_url, &mut fetch, false)?;
        let r = resolve_build(mc, &version, &builds, build);
        // 指定的 build 比快取還新：重抓一次 build 清單再判斷，仍找不到才停止。
        let pinned_missing = build.is_some_and(|n| builds.as_array().is_some_and(|l| !l.iter().any(|b| b["id"].as_u64() == Some(n))));
        if r.is_err() && pinned_missing {
            return resolve_build(mc, &version, &self.get(&builds_url, &mut fetch, true)?, build);
        }
        r
    }

    pub fn release(&self, mc: &str, build: Option<u64>) -> Result<PaperRelease> {
        self.release_with(mc, build, |u| net::fetch_json_from(u, &net::Source::Paper))
    }

    pub fn versions_with(&self, mut fetch: impl FnMut(&str) -> Result<Value>) -> Result<Vec<String>> {
        Ok(versions(&self.get(API, &mut fetch, false)?))
    }

    pub fn versions(&self) -> Result<Vec<String>> {
        self.versions_with(|u| net::fetch_json_from(u, &net::Source::Paper))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_versions_skip_prereleases() {
        let p = json!({"versions": {"26.3": ["26.3", "26.3-rc-3"], "1.21": ["1.21.11", "1.21.11-pre5", "1.21"]}});
        assert_eq!(versions(&p), vec!["26.3", "1.21.11", "1.21"]);
        assert!(versions(&json!({})).is_empty());
    }

    #[test]
    fn release_json_roundtrip_rechecks_policy() {
        let sha = "a".repeat(64);
        let r = PaperRelease { minecraft: "1.21.11".into(), build: 7, channel: "STABLE".into(), support: "SUPPORTED".into(), java_min: 21,
                               url: format!("{ASSET_BASE}{sha}/paper-1.21.11-7.jar"), sha256: sha, size: 10 };
        assert_eq!(PaperRelease::from_json(&r.to_json()), Some(r.clone()));
        let mut j = r.to_json();
        j["url"] = json!("https://evil.example/paper.jar");
        assert_eq!(PaperRelease::from_json(&j), None);
    }
}
