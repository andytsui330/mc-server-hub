//! 插件與語音設定的小型檔案交易（2.1.0 任務 4）：先預覽成計畫、確認後才換檔。
//! 流程：重新核對 → 寫「staging」紀錄 → 下載／複製到暫存並驗證 → 再核對 → 寫「swapping」紀錄 → 逐檔交換 → 「complete」。
//! 任一步失敗就把已移動的檔案按反序放回原位；放不回去時紀錄停在未完成狀態，開服、備份與新交易都會被擋下。
//! 舊檔一律搬進 `.mchub-artifact-backups/<交易編號>/`，不永久刪除，也不自動批次清理。舊模組交易（`.mchub-mods.json`）不受影響。
use crate::fs_safe::{reject_links, sha256_file};
use crate::{Result, UserError, net::Checksum};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, atomic::{AtomicU64, Ordering}},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const JOURNAL: &str = ".mchub-artifact-transaction.json";
pub const BACKUPS: &str = ".mchub-artifact-backups";
pub const DISABLED_PLUGINS: &str = ".mchub-disabled-plugins";
pub const PLUGIN_MANIFEST: &str = ".mchub-plugins.json";
pub const VOICE_STATE: &str = ".mchub-voicechat.json";
/// 語音設定檔：Paper 在 plugins 底下，Fabric 在 config 底下。呼叫端（語音模組）負責只送當前服型那一個。
pub const VOICE_CONFIG_PATHS: [&str; 2] = ["plugins/voicechat/voicechat-server.properties", "config/voicechat/voicechat-server.properties"];
const PLAN_TTL: Duration = Duration::from_secs(300);
const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
const MAX_BYTES_PAYLOAD: usize = 1024 * 1024;
const MAX_FILE: u64 = 2_147_483_648;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Plugins,
    VoiceConfig,
}
impl Scope {
    fn name(self) -> &'static str {
        match self {
            Scope::Plugins => "plugins",
            Scope::VoiceConfig => "voice_config",
        }
    }
    fn manifest(self) -> &'static str {
        match self {
            Scope::Plugins => PLUGIN_MANIFEST,
            Scope::VoiceConfig => VOICE_STATE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Replace,
    Park,
    Restore,
}
impl Op {
    fn name(self) -> &'static str {
        match self {
            Op::Replace => "replace",
            Op::Park => "park",
            Op::Restore => "restore",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Payload {
    None,
    /// sha512 核對下載內容；sha1 是平台清單日後辨認檔案用的，也要相符。
    Download { url: String, sha1: String, sha512: String, size: u64 },
    Local { path: PathBuf, sha256: String, size: u64 },
    Bytes(Vec<u8>),
    Parked { sha256: String, size: u64 },
}

#[derive(Clone, Debug, PartialEq)]
struct Change {
    rel: String,
    before: Option<String>,
    op: Op,
    payload: Payload,
}
impl Change {
    /// park 的目的地／restore 的來源：停用區裡同檔名。
    fn parked_rel(&self) -> String {
        format!("{DISABLED_PLUGINS}/{}", file_name(&self.rel))
    }
}

/// 後端私有的計畫；前端只看 `to_json()` 的摘要與 token，無法自行組一份送回來。
#[derive(Clone, Debug)]
pub struct Plan {
    root: PathBuf,
    scope: Scope,
    changes: Vec<Change>,
    manifest_before: Option<String>,
    next_manifest: Value,
    expected: BTreeMap<String, String>,
    notes: Value,
}
impl Plan {
    pub(crate) fn check_server_properties(&self, expected: Option<&str>) -> Result<()> {
        if self.expected.get("server.properties").map(String::as_str) != expected {
            return Err(err("server.properties 已變更，請重新預覽語音設定。"));
        }
        Ok(())
    }

    /// 呼叫端（插件／語音）附上給使用者看的說明，例如可選相依；不影響換檔內容。
    pub fn with_notes(mut self, notes: Value) -> Plan {
        self.notes = notes;
        self
    }
    pub fn to_json(&self) -> Value {
        let changes: Vec<Value> = self
            .changes
            .iter()
            .map(|c| {
                let (source, size) = match &c.payload {
                    Payload::None => ("existing", None),
                    Payload::Download { size, .. } => ("download", Some(*size)),
                    Payload::Local { size, .. } => ("local", Some(*size)),
                    Payload::Bytes(b) => ("generated", Some(b.len() as u64)),
                    Payload::Parked { size, .. } => ("disabled", Some(*size)),
                };
                json!({"relative_path":c.rel,"operation":c.op.name(),"before_sha256":c.before,"source":source,"size":size})
            })
            .collect();
        let download: u64 = self.changes.iter().filter_map(|c| match &c.payload {
            Payload::Download { size, .. } => Some(*size),
            _ => None,
        }).sum();
        json!({"scope":self.scope.name(),"changes":changes,"manifest":{"path":self.scope.manifest(),"updated":!self.next_manifest.is_null()},
            "download_bytes":download,"notes":self.notes,"backup":format!("換檔前的舊檔會保留在 {BACKUPS}／；外部資料庫與資料夾外的連結不在範圍內。"),
            "text":format!("將變更 {} 個檔案；確認並停服後才會下載、核對與換檔。",self.changes.len())})
    }
}

fn err(s: impl Into<String>) -> UserError {
    UserError::new(s)
}
fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}
fn safe_name(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    !(s.is_empty() || s.len() > 240 || reserved || s.starts_with('.') || s.ends_with(['.', ' ']) || s.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)))
}

fn check_rel(scope: Scope, rel: &str, op: Op) -> Result<()> {
    let bad = || err(format!("「{rel}」不在這次允許變更的範圍內，已停止。"));
    match scope {
        Scope::Plugins => {
            let name = rel.strip_prefix("plugins/").ok_or_else(bad)?;
            if !safe_name(name) || !name.to_ascii_lowercase().ends_with(".jar") {
                return Err(bad());
            }
        }
        Scope::VoiceConfig => {
            if !VOICE_CONFIG_PATHS.contains(&rel) || op != Op::Replace {
                return Err(bad());
            }
        }
    }
    Ok(())
}

fn parse_payload(scope: Scope, op: Op, v: &Value) -> Result<Payload> {
    let bad = || err("變更內容的來源資料不完整或不支援，已停止。");
    let size = |v: &Value| v["size"].as_u64().filter(|s| *s > 0 && *s <= MAX_FILE).ok_or_else(bad);
    let hash = |v: &Value, k: &str, n: usize| v[k].as_str().filter(|h| is_hex(h, n)).map(str::to_ascii_lowercase).ok_or_else(bad);
    match (op, v["kind"].as_str()) {
        (Op::Park, _) if v.is_null() => Ok(Payload::None),
        (Op::Restore, Some("parked")) => Ok(Payload::Parked { sha256: hash(v, "sha256", 64)?, size: size(v)? }),
        (Op::Replace, Some("download")) if scope == Scope::Plugins => {
            let url = v["url"].as_str().ok_or_else(bad)?;
            crate::net::check_url_from(url, &crate::net::Source::Modrinth)?;
            if !url.starts_with("https://cdn.modrinth.com/data/") {
                return Err(err("插件檔案不是 Modrinth 官方下載來源，已停止。"));
            }
            Ok(Payload::Download { url: url.into(), sha1: hash(v, "sha1", 40)?, sha512: hash(v, "sha512", 128)?, size: size(v)? })
        }
        (Op::Replace, Some("local")) if scope == Scope::Plugins => {
            let path = PathBuf::from(v["path"].as_str().filter(|p| !p.is_empty()).ok_or_else(bad)?);
            if !path.is_absolute() {
                return Err(bad());
            }
            Ok(Payload::Local { path, sha256: hash(v, "sha256", 64)?, size: size(v)? })
        }
        (Op::Replace, Some("bytes")) if scope == Scope::VoiceConfig => {
            let text = v["hex"].as_str().ok_or_else(bad)?;
            if text.len() % 2 != 0 || text.len() / 2 > MAX_BYTES_PAYLOAD || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(bad());
            }
            Ok(Payload::Bytes((0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()))
        }
        _ => Err(bad()),
    }
}

fn parse_change(scope: Scope, v: &Value) -> Result<Change> {
    let bad = || err("變更清單缺少必要欄位或格式不對，已停止。");
    let obj = v.as_object().ok_or_else(bad)?;
    for k in ["relative_path", "expected_before_sha256", "operation", "payload"] {
        if !obj.contains_key(k) {
            return Err(bad());
        }
    }
    let rel = v["relative_path"].as_str().ok_or_else(bad)?.to_string();
    let op = match v["operation"].as_str() {
        Some("replace") => Op::Replace,
        Some("park") => Op::Park,
        Some("restore") => Op::Restore,
        _ => return Err(err("不認得的檔案動作，已停止。")),
    };
    let before = match &v["expected_before_sha256"] {
        Value::Null => None,
        Value::String(h) if is_hex(h, 64) => Some(h.to_ascii_lowercase()),
        _ => return Err(bad()),
    };
    check_rel(scope, &rel, op)?;
    match (op, &before) {
        (Op::Park, None) | (Op::Restore, Some(_)) => return Err(bad()),
        _ => {}
    }
    let payload = parse_payload(scope, op, &v["payload"])?;
    Ok(Change { rel, before, op, payload })
}

/// 伺服器根目錄：存在、不是連結、回傳 canonical 路徑。
fn root_of(dir: &Path) -> Result<PathBuf> {
    reject_links(dir)?;
    if !dir.is_dir() {
        return Err(err("伺服器資料夾不存在。"));
    }
    fs::canonicalize(dir).map_err(|_| err("伺服器資料夾無法讀取。"))
}
/// root 底下的相對路徑，每一層都不准是連結。
fn path(dir: &Path, rel: &str) -> Result<PathBuf> {
    let p = crate::fs_safe::child(dir, Path::new(rel))?;
    reject_links(&p)?;
    Ok(p)
}
/// 回傳同資料夾裡與 name 不分大小寫相同的實際檔名（若有）。
fn entry_named(parent: &Path, name: &str) -> Result<Option<String>> {
    let rd = match fs::read_dir(parent) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(err(format!("無法讀取「{}」。", parent.display()))),
    };
    let want = name.to_lowercase();
    for e in rd {
        let e = e.map_err(|_| err("無法讀取資料夾內容。"))?;
        let n = e.file_name().to_string_lossy().into_owned();
        if n.to_lowercase() == want {
            return Ok(Some(n));
        }
    }
    Ok(None)
}
/// 目前檔案內容：None＝不存在（大小寫不同的同名檔視為衝突）。
fn current(dir: &Path, rel: &str) -> Result<Option<String>> {
    let p = path(dir, rel)?;
    let parent = p.parent().ok_or_else(|| err("路徑不對。"))?;
    match entry_named(parent, file_name(rel))? {
        None => Ok(None),
        Some(actual) if actual != file_name(rel) => Err(err(format!("「{rel}」與既有檔案「{actual}」只差大小寫，不會覆蓋或並存。"))),
        Some(_) => {
            if !fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) {
                return Err(err(format!("「{rel}」不是一般檔案，已停止。")));
            }
            Ok(Some(sha256_file(&p).map_err(|_| err(format!("「{rel}」無法讀取。")))?.0))
        }
    }
}
fn manifest_digest(dir: &Path, scope: Scope) -> Result<Option<String>> {
    let name = scope.manifest();
    let p = path(dir, name)?;
    let bytes = match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(err(format!("{name} 無法讀取。"))),
        Ok(m) if !m.is_file() || m.len() > MAX_MANIFEST => return Err(err(format!("{name} 不是正常的紀錄檔，請先人工確認。"))),
        Ok(_) => fs::read(&p).map_err(|_| err(format!("{name} 無法讀取。")))?,
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| err(format!("{name} 不是正確 JSON；平台不會覆寫，請先人工確認或從 {BACKUPS} 找回舊版。")))?;
    if value["schema"] != 1 {
        return Err(err(format!("{name} 的格式版本不支援（可能來自較新版本）；平台只讀不寫，請先人工確認或從 {BACKUPS} 找回舊版。")));
    }
    use sha2::{Digest, Sha256};
    Ok(Some(Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()))
}
/// 影響預覽的其他檔案。插件追蹤 JAR 集合，語音追蹤決定遊戲／Query 埠及監聽位址的 server.properties。
fn file_set(dir: &Path, scope: Scope) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    if scope == Scope::VoiceConfig {
        if let Some(hash) = current(dir, "server.properties")? {
            out.insert("server.properties".to_string(), hash);
        }
        return Ok(out);
    }
    for folder in ["plugins", DISABLED_PLUGINS] {
        let p = path(dir, folder)?;
        let rd = match fs::read_dir(&p) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(err(format!("無法讀取 {folder} 資料夾。"))),
        };
        for e in rd {
            let e = e.map_err(|_| err("無法讀取插件資料夾。"))?;
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".jar") {
                continue;
            }
            let m = fs::symlink_metadata(e.path()).map_err(|_| err("無法讀取插件檔案。"))?;
            let stamp = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
            out.insert(format!("{folder}/{name}"), format!("{}:{}:{}", m.is_file(), m.len(), stamp));
        }
    }
    Ok(out)
}

/// 舊模組交易、世界還原、本交易三者任一未完成都不能開始新交易。
fn ensure_all_safe(dir: &Path) -> Result<()> {
    crate::backup::ensure_restore_safe(dir)?;
    crate::mods::ensure_safe(dir)?;
    ensure_safe(dir)
}

/// 逐項核對目前狀態與計畫相符（預覽時建立、套用時重查）。
fn check_state(dir: &Path, changes: &[Change]) -> Result<()> {
    for c in changes {
        let cur = current(dir, &c.rel)?;
        if cur != c.before {
            return Err(err(format!("「{}」在預覽後已被修改或與預期不同，已停止；請重新檢查。", c.rel)));
        }
        match (&c.op, &c.payload) {
            (Op::Park, _) => {
                if current(dir, &c.parked_rel())?.is_some() {
                    return Err(err(format!("停用區已有同名檔「{}」，不會覆蓋。", file_name(&c.rel))));
                }
            }
            (Op::Restore, Payload::Parked { sha256, size }) => {
                let p = path(dir, &c.parked_rel())?;
                if current(dir, &c.parked_rel())?.as_ref() != Some(sha256) || fs::metadata(&p).map(|m| m.len()).ok() != Some(*size) {
                    return Err(err(format!("停用區的「{}」不存在或已被修改，已停止。", file_name(&c.rel))));
                }
            }
            _ => {}
        }
        if let Payload::Local { path: src, sha256, size } = &c.payload {
            reject_links(src)?;
            if !fs::symlink_metadata(src).is_ok_and(|m| m.is_file()) {
                return Err(err("選擇的本機檔案不存在或不是一般檔案。"));
            }
            let (h, n) = sha256_file(src).map_err(|_| err("選擇的本機檔案無法讀取。"))?;
            if &h != sha256 || n != *size {
                return Err(err("選擇的本機檔案在預覽後已被更換，已停止；請重新選擇。"));
            }
        }
    }
    Ok(())
}

/// 只檢查、不寫檔。changes 每項固定為 `{relative_path, expected_before_sha256, operation, payload}`；
/// next_manifest 為 Null 表示這次不更新平台清單。
pub fn prepare(dir: &Path, scope: Scope, changes: &[Value], next_manifest: &Value) -> Result<Plan> {
    let root = root_of(dir)?;
    ensure_all_safe(dir)?;
    if changes.is_empty() || changes.len() > 200 {
        return Err(err("請選擇 1 到 200 個檔案變更。"));
    }
    let changes: Vec<Change> = changes.iter().map(|c| parse_change(scope, c)).collect::<Result<_>>()?;
    let mut seen = HashSet::new();
    for c in &changes {
        if !seen.insert(file_name(&c.rel).to_lowercase()) {
            return Err(err("同一次變更裡有重複或只差大小寫的檔名，已停止。"));
        }
    }
    if !next_manifest.is_null() && (!next_manifest.is_object() || next_manifest["schema"] != 1) {
        return Err(err("新的平台清單格式不對，已停止。"));
    }
    let manifest_before = manifest_digest(dir, scope)?;
    check_state(dir, &changes)?;
    let expected = file_set(dir, scope)?;
    Ok(Plan { root, scope, changes, manifest_before, next_manifest: next_manifest.clone(), expected, notes: Value::Null })
}

// ---- 同資料夾互斥（同一個程式內） ----
static ACTIVE: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
struct ActiveGuard(PathBuf);
impl ActiveGuard {
    fn acquire(root: &Path) -> Result<ActiveGuard> {
        let mut set = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if !set.get_or_insert_with(HashSet::new).insert(root.to_path_buf()) {
            return Err(err("這台伺服器已有另一個換檔工作進行中，請等它完成。"));
        }
        Ok(ActiveGuard(root.to_path_buf()))
    }
}
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Some(set) = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            set.remove(&self.0);
        }
    }
}

fn sync_file(p: &Path) -> Result<()> {
    fs::OpenOptions::new().write(true).open(p).and_then(|f| f.sync_all()).map_err(|_| err("暫存檔無法確實存入硬碟，已停止。"))
}

struct Journal<'a> {
    dir: &'a Path,
    tx: PathBuf,
    id: String,
    backup: String,
    scope: Scope,
    seq: u32,
}
impl Journal<'_> {
    /// 先寫交易資料夾裡的新檔並同步，再一次換掉根目錄的紀錄。
    fn write(&mut self, phase: &str, changes: &[Value], manifest: &Value, error: Option<&str>, moves: &Value) -> Result<()> {
        self.seq += 1;
        let value = json!({"schema":1,"transaction_id":self.id,"phase":phase,"scope":self.scope.name(),"backup":self.backup,
            "changes":changes,"manifest":manifest,"moves":moves,"error":error,"updated_at":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()});
        let bytes = serde_json::to_string_pretty(&value).unwrap_or_default();
        // 兩份都只在交易資料夾裡新建（不跟隨任何既有連結）並同步：一份留作階段紀錄，一份換到根目錄。
        let new_file = |name: String| -> Result<PathBuf> {
            let p = self.tx.join(name);
            let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|_| err("無法建立換檔紀錄，已停止。"))?;
            f.write_all(bytes.as_bytes()).and_then(|_| f.sync_all()).map_err(|_| err("換檔紀錄無法存入硬碟，已停止。"))?;
            Ok(p)
        };
        new_file(format!("journal-{:03}-{phase}.json", self.seq))?;
        let live = new_file(format!("live-{:03}.json", self.seq))?;
        let dest = path(self.dir, JOURNAL)?;
        fs::rename(&live, &dest).map_err(|_| err("無法更新換檔紀錄；請先人工確認備份再開服。"))
    }
}

/// 暫存完成、換檔之前交給呼叫端整批核對的一項變更。`path` 是新內容目前所在（下載／複製的暫存檔，
/// 或啟用時停用區裡的原檔）；停用（park）沒有新內容，為 None。
pub struct Staged {
    pub relative_path: String,
    pub operation: &'static str,
    pub path: Option<PathBuf>,
}

/// 呼叫端須持有伺服器維護鎖並確認已停服；計畫只能從後端 token 取回。
pub fn apply(dir: &Path, plan: &Plan, download: impl FnMut(&str, &Path, &Checksum, u64) -> Result<()>) -> Result<Value> {
    apply_with_rename(dir, plan, download, |from: &Path, to: &Path| fs::rename(from, to))
}

/// 同 `apply`，但全部新檔暫存並驗證完、換檔之前，先把整批交給 `check` 核對（例如插件身份）。
/// `check` 回傳要寫入的平台清單：計畫本來就有清單時，可以回傳補上內容的同 schema 版本；計畫沒有清單時必須回傳 Null。
/// `check` 失敗＝還沒動到任何伺服器檔案，記成已還原。
pub fn apply_checked(
    dir: &Path,
    plan: &Plan,
    download: impl FnMut(&str, &Path, &Checksum, u64) -> Result<()>,
    check: impl FnOnce(&[Staged], &Value) -> Result<Value>,
) -> Result<Value> {
    run(dir, plan, download, |from: &Path, to: &Path| fs::rename(from, to), check)
}

/// 同 `apply`，但換檔／還原的每次搬移都經過 `rename`，供測試注入失敗。
#[doc(hidden)]
pub fn apply_with_rename(
    dir: &Path,
    plan: &Plan,
    download: impl FnMut(&str, &Path, &Checksum, u64) -> Result<()>,
    rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<Value> {
    run(dir, plan, download, rename, |_: &[Staged], next: &Value| Ok(next.clone()))
}

fn run(
    dir: &Path,
    plan: &Plan,
    mut download: impl FnMut(&str, &Path, &Checksum, u64) -> Result<()>,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    check: impl FnOnce(&[Staged], &Value) -> Result<Value>,
) -> Result<Value> {
    let stale = || err("變更計畫已過期或伺服器不同，請重新檢查與確認。");
    let root = root_of(dir).map_err(|_| stale())?;
    if root != plan.root {
        return Err(stale());
    }
    let _guard = ActiveGuard::acquire(&root)?;
    ensure_all_safe(dir)?;
    let recheck = || -> Result<()> {
        if root_of(dir).ok().as_ref() != Some(&plan.root) || manifest_digest(dir, plan.scope)? != plan.manifest_before || file_set(dir, plan.scope)? != plan.expected {
            return Err(stale());
        }
        check_state(dir, &plan.changes)
    };
    recheck()?;
    let need: u64 = plan.changes.iter().map(|c| match &c.payload {
        Payload::Download { size, .. } | Payload::Local { size, .. } => *size,
        Payload::Bytes(b) => b.len() as u64,
        _ => 0,
    }).sum();
    if crate::server::sys::disk_free(dir).is_some_and(|free| free < need.saturating_mul(2) + 64 * 1024 * 1024) {
        return Err(err("硬碟剩餘空間不足以安全換檔（需保留新檔、舊檔備份與餘裕），已停止，沒有改動任何檔案。"));
    }

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let id = format!("{}-{}-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos(), std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    let backups = path(dir, BACKUPS)?;
    fs::create_dir_all(&backups).map_err(|_| err("無法建立換檔備份資料夾。"))?;
    let tx = path(dir, &format!("{BACKUPS}/{id}"))?;
    fs::create_dir(&tx).map_err(|_| err("無法建立本次換檔備份。"))?;
    let (stage, previous) = (tx.join("stage"), tx.join("previous"));
    fs::create_dir(&stage).and_then(|_| fs::create_dir(&previous)).map_err(|_| err("無法建立換檔暫存資料夾。"))?;
    let mut journal = Journal { dir, tx: tx.clone(), id: id.clone(), backup: format!("{BACKUPS}/{id}"), scope: plan.scope, seq: 0 };
    let summary = |after: &[Option<String>]| -> Vec<Value> {
        plan.changes.iter().enumerate().map(|(i, c)| json!({"relative_path":c.rel,"operation":c.op.name(),"before_sha256":c.before,"after_sha256":after.get(i).cloned().flatten(),
            "previous":(c.op == Op::Replace && c.before.is_some()).then(|| format!("{}/previous/{i}",journal_backup(&id))),
            "parked":(c.op != Op::Replace).then(|| c.parked_rel())})).collect()
    };
    let manifest_info = |after: Option<&str>| json!({"path":plan.scope.manifest(),"before_sha256":plan.manifest_before,"after_sha256":after,"updated":!plan.next_manifest.is_null()});
    journal.write("staging", &summary(&[]), &manifest_info(None), None, &Value::Null)?;

    // ---- 1. 暫存並驗證全部新檔（只碰交易資料夾） ----
    let next_path = stage.join("manifest.next.json");
    let staged = (|| -> Result<(Vec<Option<String>>, Option<String>)> {
        let mut after = Vec::new();
        for (i, c) in plan.changes.iter().enumerate() {
            let dest = stage.join(i.to_string());
            let want = match &c.payload {
                Payload::Download { url, sha1, sha512, size } => {
                    download(url, &dest, &Checksum::Sha512(sha512.clone()), *size)?;
                    crate::net::check_sha512(&dest, sha512, *size)?;
                    check_sha1(&dest, sha1, *size)?;
                    None
                }
                Payload::Local { path: src, sha256, size } => {
                    reject_links(src)?;
                    fs::copy(src, &dest).map_err(|_| err("無法複製選擇的本機檔案（可能是硬碟空間不足或沒有權限）。"))?;
                    Some((sha256.clone(), *size))
                }
                Payload::Bytes(b) => {
                    fs::write(&dest, b).map_err(|_| err("無法寫入新的設定暫存檔。"))?;
                    None
                }
                Payload::None | Payload::Parked { .. } => {
                    after.push(match &c.payload { Payload::Parked { sha256, .. } => Some(sha256.clone()), _ => None });
                    continue;
                }
            };
            sync_file(&dest)?;
            let (h, n) = sha256_file(&dest).map_err(|_| err("暫存檔無法讀取。"))?;
            if want.is_some_and(|(w, s)| w != h || s != n) {
                return Err(err("複製後的檔案與預覽時不符，已停止。"));
            }
            after.push(Some(h));
        }
        // 整批核對：新內容都已就位（暫存或停用區），伺服器檔案還沒動。
        let staged: Vec<Staged> = plan
            .changes
            .iter()
            .enumerate()
            .map(|(i, c)| -> Result<Staged> {
                let path = match (&c.op, &c.payload) {
                    (Op::Replace, _) => Some(stage.join(i.to_string())),
                    (Op::Restore, _) => Some(path(dir, &c.parked_rel())?),
                    (Op::Park, _) => None,
                };
                Ok(Staged { relative_path: c.rel.clone(), operation: c.op.name(), path })
            })
            .collect::<Result<_>>()?;
        let next_manifest = check(&staged, &plan.next_manifest)?;
        if plan.next_manifest.is_null() != next_manifest.is_null() || (!next_manifest.is_null() && (!next_manifest.is_object() || next_manifest["schema"] != 1)) {
            return Err(err("核對後的平台清單格式不對，已停止。"));
        }
        let manifest_after = if next_manifest.is_null() {
            None
        } else {
            let bytes = serde_json::to_vec_pretty(&next_manifest).map_err(|_| err("無法整理平台清單。"))?;
            fs::write(&next_path, &bytes).map_err(|_| err("無法暫存平台清單（可能是硬碟空間不足）。"))?;
            sync_file(&next_path)?;
            use sha2::{Digest, Sha256};
            Some(Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>())
        };
        // 下載期間仍可能被外部程式改檔，換檔前再核對一次。
        recheck()?;
        Ok((after, manifest_after))
    })();
    // 還沒動到伺服器檔案時失敗：清掉暫存、記成已還原；連「已還原」都寫不進去才維持阻擋。
    let (after, manifest_after) = match staged {
        Ok(a) => a,
        Err(e) => {
            let _ = fs::remove_dir_all(&stage);
            journal.write("rolled_back", &summary(&[]), &manifest_info(None), Some(&e.msg), &Value::Null)?;
            return Err(e);
        }
    };

    // ---- 2. 交換 ----
    if let Err(e) = journal.write("swapping", &summary(&after), &manifest_info(manifest_after.as_deref()), None, &Value::Null) {
        let _ = fs::remove_dir_all(&stage);
        journal.write("rolled_back", &summary(&[]), &manifest_info(None), Some(&e.msg), &Value::Null)?;
        return Err(e);
    }
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new(); // (目前位置, 原位置)：還原時把目前位置搬回原位置
    let mut created: Vec<PathBuf> = Vec::new();
    let result = (|| -> Result<()> {
        let ensure_parent = |p: &Path, created: &mut Vec<PathBuf>| -> Result<()> {
            let parent = p.parent().ok_or_else(|| err("路徑不對。"))?;
            let mut missing = Vec::new();
            let mut at = parent;
            while !at.exists() {
                missing.push(at.to_path_buf());
                at = at.parent().ok_or_else(|| err("路徑不對。"))?;
            }
            for m in missing.into_iter().rev() {
                fs::create_dir(&m).map_err(|_| err("無法建立資料夾。"))?;
                created.push(m);
            }
            reject_links(parent)
        };
        let mut mv = |from: &Path, to: &Path, done: &mut Vec<(PathBuf, PathBuf)>| -> Result<()> {
            reject_links(from)?;
            reject_links(to)?;
            if fs::symlink_metadata(to).is_ok() {
                return Err(err("換檔前發現同名檔案，已停止。"));
            }
            rename(from, to).map_err(|e| err(format!("搬移檔案失敗（{e}），正在還原。")))?;
            done.push((to.to_path_buf(), from.to_path_buf()));
            Ok(())
        };
        for (i, c) in plan.changes.iter().enumerate() {
            let target = path(dir, &c.rel)?;
            match c.op {
                Op::Replace => {
                    if c.before.is_some() {
                        mv(&target, &previous.join(i.to_string()), &mut done)?;
                    }
                    ensure_parent(&target, &mut created)?;
                    mv(&stage.join(i.to_string()), &target, &mut done)?;
                }
                Op::Park => {
                    let dest = path(dir, &c.parked_rel())?;
                    ensure_parent(&dest, &mut created)?;
                    mv(&target, &dest, &mut done)?;
                }
                Op::Restore => {
                    let src = path(dir, &c.parked_rel())?;
                    ensure_parent(&target, &mut created)?;
                    mv(&src, &target, &mut done)?;
                }
            }
        }
        if manifest_after.is_some() {
            let m = path(dir, plan.scope.manifest())?;
            if plan.manifest_before.is_some() {
                mv(&m, &previous.join("manifest"), &mut done)?;
            }
            mv(&next_path, &m, &mut done)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        let mut failed = false;
        let mut moves = Vec::new();
        for (now, orig) in done.iter().rev() {
            // 原位置若又出現檔案或連結，不覆蓋，留給人工判斷。
            let ok = reject_links(now).is_ok() && reject_links(orig).is_ok() && fs::symlink_metadata(orig).is_err() && rename(now, orig).is_ok();
            failed |= !ok;
            moves.push(json!({"from":orig,"moved_to":now,"restored":ok}));
        }
        let moves = Value::Array(moves);
        for d in created.iter().rev() {
            let _ = fs::remove_dir(d); // 只移除本次建立且仍為空的資料夾
        }
        if failed {
            let msg = format!("{}；部分檔案未能放回原位。舊檔保留在 {}，請先人工還原再開服。", e.msg, journal.backup);
            journal.write("rollback_failed", &summary(&after), &manifest_info(manifest_after.as_deref()), Some(&msg), &moves)?;
            return Err(err(msg));
        }
        journal.write("rolled_back", &summary(&after), &manifest_info(manifest_after.as_deref()), Some(&e.msg), &moves)?;
        return Err(e);
    }
    let _ = fs::remove_dir(&stage);
    journal.write("complete", &summary(&after), &manifest_info(manifest_after.as_deref()), None, &Value::Null)?;
    Ok(json!({"text":format!("已完成 {} 個檔案變更，舊檔保留在 {}。",plan.changes.len(),journal.backup),"transaction_id":id,"backup":journal.backup,
        "changes":summary(&after),"manifest":manifest_info(manifest_after.as_deref())}))
}
fn journal_backup(id: &str) -> String {
    format!("{BACKUPS}/{id}")
}
fn check_sha1(p: &Path, want: &str, size: u64) -> Result<()> {
    use sha1::{Digest, Sha1};
    use std::io::Read;
    let mut f = fs::File::open(p).map_err(|_| err("下載的檔案無法讀取。"))?;
    let (mut sha, mut buf, mut n) = (Sha1::new(), vec![0u8; 65536], 0u64);
    loop {
        let k = f.read(&mut buf).map_err(|_| err("下載的檔案無法讀取。"))?;
        if k == 0 {
            break;
        }
        n += k as u64;
        sha.update(&buf[..k]);
    }
    let got: String = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if n != size || got != want {
        return Err(err("下載檔案的大小或 SHA-1 與來源資料不符，已停止，沒有換檔。"));
    }
    Ok(())
}

/// 開服、備份、還原與新交易前都要通過：沒有紀錄，或紀錄是已知格式且已完成／已還原。
pub fn ensure_safe(dir: &Path) -> Result<()> {
    let p = path(dir, JOURNAL)?;
    let blocked = |backup: &str, why: &str| {
        err(format!("{why}，已停止開服、備份與換檔。換檔前的舊檔保留在「{}」，交易紀錄：{JOURNAL}。請先人工確認並把檔案放回原位，再處理交易紀錄。", dir.join(backup).display()))
    };
    let m = match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(blocked(BACKUPS, "插件／語音換檔紀錄無法讀取")),
        Ok(m) => m,
    };
    if !m.is_file() || m.len() > MAX_MANIFEST {
        return Err(blocked(BACKUPS, "插件／語音換檔紀錄不是正常檔案"));
    }
    let v: Value = fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(|| blocked(BACKUPS, "插件／語音換檔紀錄損壞"))?;
    let backup = v["backup"].as_str().filter(|b| b.strip_prefix(&format!("{BACKUPS}/")).is_some_and(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))).unwrap_or(BACKUPS);
    if v["schema"] != 1 {
        return Err(blocked(backup, "插件／語音換檔紀錄的格式版本不支援（可能來自較新版本）"));
    }
    match v["phase"].as_str() {
        Some("complete" | "rolled_back") => Ok(()),
        _ => Err(blocked(backup, "上次插件／語音換檔尚未安全完成")),
    }
}

/// 列出交易備份（路徑與大小）；不自動清除。
pub fn list_backups(dir: &Path) -> Result<Value> {
    fn size(p: &Path) -> u64 {
        match fs::symlink_metadata(p) {
            Ok(m) if m.is_dir() => fs::read_dir(p).into_iter().flatten().flatten().map(|e| size(&e.path())).sum(),
            Ok(m) if m.is_file() => m.len(),
            _ => 0,
        }
    }
    let root = path(dir, BACKUPS)?;
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                let name = e.file_name().to_string_lossy().into_owned();
                out.push(json!({"id":name,"path":format!("{BACKUPS}/{name}"),"bytes":size(&e.path())}));
            }
        }
    }
    out.sort_by(|a, b| b["id"].as_str().cmp(&a["id"].as_str()));
    Ok(json!({"backups":out,"note":"換檔備份不會自動刪除；確認不需要後可人工移除。"}))
}

// ---- 計畫 token：綁伺服器與動作、五分鐘到期、用一次就失效 ----
struct Stored<T> {
    server: String,
    action: String,
    created: Instant,
    plan: T,
}
/// 預設存交易計畫；語音安裝（插件或模組計畫）也共用同一套代號規則。
pub struct PlanStore<T = Plan> {
    plans: Mutex<HashMap<String, Stored<T>>>,
}
impl<T> Default for PlanStore<T> {
    fn default() -> Self {
        PlanStore { plans: Mutex::new(HashMap::new()) }
    }
}
impl<T> PlanStore<T> {
    pub fn insert(&self, server_id: &str, action: &str, plan: T) -> String {
        self.insert_at(server_id, action, plan, Instant::now())
    }
    /// 同一台、同一動作只留最新一份計畫。
    pub fn insert_at(&self, server_id: &str, action: &str, plan: T, now: Instant) -> String {
        let mut plans = self.plans.lock().unwrap_or_else(|e| e.into_inner());
        plans.retain(|_, s| !(s.server == server_id && s.action == action) && now.saturating_duration_since(s.created) < PLAN_TTL);
        let token = random_token();
        plans.insert(token.clone(), Stored { server: server_id.into(), action: action.into(), created: now, plan });
        token
    }
    pub fn take(&self, server_id: &str, action: &str, token: &str) -> Result<T> {
        self.take_at(server_id, action, token, Instant::now())
    }
    /// 不論成功與否，這個 token 都會作廢。
    pub fn take_at(&self, server_id: &str, action: &str, token: &str, now: Instant) -> Result<T> {
        let stored = self.plans.lock().unwrap_or_else(|e| e.into_inner()).remove(token);
        match stored {
            Some(s) if s.server == server_id && s.action == action && now.saturating_duration_since(s.created) < PLAN_TTL => Ok(s.plan),
            _ => Err(err("變更清單已失效（逾時、已使用或不屬於這台伺服器），請重新檢查。")),
        }
    }
}
fn random_token() -> String {
    use std::hash::{BuildHasher, RandomState};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let mut value = String::new();
    while value.len() < 32 {
        let v = RandomState::new().hash_one((SystemTime::now(), SEQ.fetch_add(1, Ordering::Relaxed)));
        value.push_str(&format!("{v:016x}"));
    }
    value.truncate(32);
    value
}
