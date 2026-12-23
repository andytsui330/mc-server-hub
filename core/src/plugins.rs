//! Paper 插件（2.1.0 任務 5–6）：Modrinth 搜尋、版本與相依解析、JAR 描述檔身份；本機匯入、更新、停用／啟用、
//! 第一次開機前的插件資料快照與本次開機的載入結果。查詢與計畫都不動檔；
//! 真正換檔交給 `artifact_tx`。JAR 只讀 `plugin.yml`／`paper-plugin.yml` 文字，絕不執行插件程式。
//! 描述檔用本檔內的小型 YAML 子集讀取器：只取純文字、清單與巢狀表，遇到標籤、錨點、重複鍵或看不懂的寫法就停止，
//! 不建構任何物件（未新增第三方 YAML 套件）。
use crate::{Result, UserError, artifact_tx, net::Checksum};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub minecraft: String,
    pub platform: String,
}

pub struct Client<F> {
    fetch: F,
}

#[derive(Default)]
struct Resolution {
    selected: HashMap<String, String>,
    visiting: HashSet<String>,
    files: Vec<Value>,
    optional: Vec<Value>,
    embedded: Vec<Value>,
}

const API: &str = "https://api.modrinth.com/v2";
const MAX_DESCRIPTOR: u64 = 256 * 1024;

fn err(s: impl Into<String>) -> UserError {
    UserError::new(s)
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().filter(|s| !s.is_empty()).ok_or_else(|| err("Modrinth 或插件紀錄缺少必要欄位。"))
}
fn check_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 128 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)) {
        return Err(err("插件編號格式不對。"));
    }
    Ok(())
}
fn check_target(t: &Target) -> Result<()> {
    if t.platform != "paper" {
        return Err(err("這一版只支援 Paper 伺服器的插件管理；其他伺服器請用對應的模組管理或手動安裝。"));
    }
    if t.minecraft.is_empty() || t.minecraft.len() > 40 || !t.minecraft.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c)) {
        return Err(err("Minecraft 版本格式不對。"));
    }
    Ok(())
}
fn encode(s: &str) -> String {
    s.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-._~".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") }).collect()
}
fn check_filename(s: &str) -> Result<()> {
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if s.is_empty() || s.len() > 240 || reserved || s.starts_with('.') || s.ends_with(['.', ' ']) || s.chars().any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)) || !s.to_ascii_lowercase().ends_with(".jar") {
        return Err(err("插件檔名不安全或不是 jar，已停止。"));
    }
    Ok(())
}

/// Paper 家族相容方向：Paper 可跑 Spigot／Bukkit 插件；Spigot 不能跑 Paper 專用插件。Folia 專用不等於 Paper 可用。
pub fn accepts(platform: &str, loaders: &[&str]) -> bool {
    let ok: &[&str] = match platform {
        "paper" => &["paper", "spigot", "bukkit"],
        "spigot" => &["spigot", "bukkit"],
        _ => &[],
    };
    loaders.iter().any(|l| ok.contains(l))
}
/// 描述檔層面的相容：`paper-plugin.yml` 只有 Paper 能載入；`plugin.yml` 兩者皆可。
pub fn descriptor_accepts(platform: &str, info: &Value) -> bool {
    match info["kind"].as_str() {
        Some("paper") => platform == "paper",
        Some("bukkit") => matches!(platform, "paper" | "spigot"),
        _ => false,
    }
}
fn loaders(v: &Value) -> Vec<&str> {
    v["loaders"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}
fn compatible(v: &Value, t: &Target, pinned: bool) -> bool {
    let types: &[&str] = if pinned { &["release", "beta", "alpha"] } else { &["release"] };
    v["game_versions"].as_array().is_some_and(|a| a.iter().any(|x| x == &t.minecraft))
        && accepts(&t.platform, &loaders(v))
        && v["version_type"].as_str().is_some_and(|s| types.contains(&s))
        && v["status"].as_str().is_none_or(|s| matches!(s, "listed" | "unlisted" | "archived"))
}

impl<F: FnMut(&str) -> Result<Value>> Client<F> {
    pub fn new(fetch: F) -> Self {
        Self { fetch }
    }

    /// 用 plugin facet 搜尋；回傳型別是 mod 或 server_side 未知的專案也保留，之後按版本與描述檔判斷。
    pub fn search(&mut self, target: &Target, query: &str) -> Result<Vec<Value>> {
        check_target(target)?;
        if query.chars().count() > 160 || query.chars().any(char::is_control) {
            return Err(err("搜尋字太長或含不適用的字元。"));
        }
        let facets = json!([["project_type:plugin"], [format!("versions:{}", target.minecraft)], ["categories:paper", "categories:spigot", "categories:bukkit"]]);
        let value = (self.fetch)(&format!("{API}/search?query={}&facets={}&limit=20", encode(query), encode(&facets.to_string())))?;
        let hits = value["hits"].as_array().ok_or_else(|| err("Modrinth 搜尋結果格式不對。"))?;
        Ok(hits
            .iter()
            .filter(|h| matches!(h["project_type"].as_str(), Some("plugin" | "mod")) && h["project_id"].as_str().is_some_and(|id| check_id(id).is_ok()))
            .map(|h| json!({"project_id":h["project_id"],"slug":h["slug"],"title":h["title"],"description":h["description"],"downloads":h["downloads"],
                "source":"modrinth","project_type":h["project_type"],"server_side":h["server_side"]}))
            .collect())
    }

    /// 安裝一個插件與其必要相依的計畫（不下載、不改檔）。已由平台管理的插件請走更新流程。
    pub fn plan_install(&mut self, target: &Target, project: &str, dir: &Path) -> Result<artifact_tx::Plan> {
        self.plan_install_at(target, project, None, dir)
    }

    /// 同 `plan_install`，但精確採用指定版本（語音配對用），不換成 latest；不相容就停止。
    pub fn plan_install_version(&mut self, target: &Target, project: &str, version_id: &str, dir: &Path) -> Result<artifact_tx::Plan> {
        check_id(version_id)?;
        self.plan_install_at(target, project, Some(version_id), dir)
    }

    fn plan_install_at(&mut self, target: &Target, project: &str, version: Option<&str>, dir: &Path) -> Result<artifact_tx::Plan> {
        check_target(target)?;
        check_id(project)?;
        let base = manifest(dir)?;
        check_manifest_target(&base, target)?;
        let managed = entries(&base)?.clone();
        let p = self.project(project)?;
        let pid = text(&p, "id")?.to_string();
        if managed.iter().any(|e| e["project_id"] == pid.as_str()) {
            return Err(err("這個插件已由平台安裝；請改用「檢查更新」。"));
        }
        // 只有「啟用中且檔案還在」的已管理插件才算得上滿足必要相依。
        let active: Vec<Value> = managed
            .iter()
            .filter(|e| e["enabled"] == true && e["filename"].as_str().is_some_and(|f| crate::fs_safe::child(dir, &Path::new("plugins").join(f)).is_ok_and(|p| p.is_file())))
            .cloned()
            .collect();
        let mut state = Resolution::default();
        self.resolve(target, Some(&pid), version, false, &managed, &active, &mut state)?;
        let mut names = HashSet::new();
        for f in state.files.iter().chain(managed.iter()) {
            if !names.insert(text(f, "filename")?.to_lowercase()) {
                return Err(err("不同插件使用相同檔名，無法安全安裝。"));
            }
        }
        let mut after: Vec<Value> = managed.clone();
        after.extend(state.files.iter().map(manifest_entry));
        let mut after_active = active.clone();
        after_active.extend(state.files.iter().map(manifest_entry));
        validate_dependencies(&after, &after_active)?;
        let changes: Vec<Value> = state
            .files
            .iter()
            .map(|f| json!({"relative_path":format!("plugins/{}",f["filename"].as_str().unwrap_or_default()),"expected_before_sha256":null,"operation":"replace",
                "payload":{"kind":"download","url":f["url"],"sha1":f["sha1"],"sha512":f["sha512"],"size":f["size"]}}))
            .collect();
        // 從既有清單出發，保留其他欄位。
        let mut next = base.clone();
        next["schema"] = json!(1);
        next["minecraft"] = json!(target.minecraft);
        next["platform"] = json!(target.platform);
        next["managed"] = json!(after);
        next["needs_start_checkpoint"] = json!(true);
        let notes = json!({
            "files":state.files.iter().map(|f|json!({"project_id":f["project_id"],"version_id":f["version_id"],"title":f["title"],"version_number":f["version_number"],"version_type":f["version_type"],"filename":f["filename"],"size":f["size"],"dependency":f["dependency"]})).collect::<Vec<_>>(),
            "optional":state.optional,"embedded":state.embedded,
            "managed_after":after.iter().map(|e|e["project_id"].clone()).collect::<Vec<_>>(),
            "warning":"只管理本平台安裝的插件；來源不明的既有 JAR 不會被自動配對或更新。安裝後需正常重開伺服器，Ready 不代表每個插件都載入成功。"});
        Ok(artifact_tx::prepare(dir, artifact_tx::Scope::Plugins, &changes, &next)?.with_notes(notes))
    }

    /// 只查平台從 Modrinth 安裝的插件；來源不明或本機匯入的完全不查（也不拿名稱去搜尋）。
    /// 單一插件查不到不影響其他插件，那一列帶 error。
    pub fn check_updates(&mut self, target: &Target, dir: &Path) -> Result<Vec<Value>> {
        check_target(target)?;
        let base = manifest(dir)?;
        check_manifest_target(&base, target)?;
        let mut out = Vec::new();
        for e in entries(&base)? {
            let pid = text(e, "project_id")?;
            match self.latest(target, pid) {
                Ok(newest) => {
                    if newest["id"] != e["version_id"] && newest["date_published"].as_str().unwrap_or("") > e["date_published"].as_str().unwrap_or("") {
                        let mut row = json!({"project_id":pid,"title":e["title"],"current_version_id":e["version_id"],"current_version_number":e["version_number"],
                            "version_id":newest["id"],"version_number":newest["version_number"],"enabled":e["enabled"]});
                        if let Err(error) = check_update_file(dir, e) {
                            row["error"] = json!(error.msg);
                        }
                        out.push(row);
                    }
                }
                Err(x) => out.push(json!({"project_id":pid,"title":e["title"],"current_version_id":e["version_id"],"error":x.msg})),
            }
        }
        Ok(out)
    }

    /// 更新計畫：只限平台安裝、啟用中、檔案與安裝時相同的插件。新版就地換掉原檔名（插件不在乎檔名，
    /// 也避免同身份兩份 JAR 並存），舊檔由交易留在換檔備份；新增的必要相依一起安裝。不降版、不改插件資料。
    pub fn plan_updates(&mut self, target: &Target, ids: &[String], dir: &Path) -> Result<artifact_tx::Plan> {
        check_target(target)?;
        if ids.is_empty() || ids.len() > 50 {
            return Err(err("請選擇 1 到 50 個要更新的插件。"));
        }
        let base = manifest(dir)?;
        check_manifest_target(&base, target)?;
        let managed = entries(&base)?.clone();
        let mut updating: Vec<Value> = Vec::new();
        for id in ids {
            let e = managed.iter().find(|e| e["project_id"] == id.as_str()).ok_or_else(|| err("只能更新由平台從 Modrinth 安裝的插件；來源不明或本機匯入的插件不會自動更新。"))?;
            if updating.iter().any(|u| u["project_id"] == e["project_id"]) {
                continue;
            }
            check_update_file(dir, e)?;
            updating.push(e.clone());
        }
        let others: Vec<Value> = managed.iter().filter(|e| !updating.iter().any(|u| u["project_id"] == e["project_id"])).cloned().collect();
        let active: Vec<Value> = others
            .iter()
            .filter(|e| e["enabled"] == true && e["filename"].as_str().is_some_and(|f| crate::fs_safe::child(dir, &Path::new("plugins").join(f)).is_ok_and(|p| p.is_file())))
            .cloned()
            .collect();
        let mut state = Resolution::default();
        for u in &updating {
            self.resolve(target, Some(text(u, "project_id")?), None, false, &others, &active, &mut state)?;
        }
        let present: HashSet<String> = jars(dir, "plugins")?.into_iter().map(|(n, _)| n.to_lowercase()).collect();
        let mut names: HashSet<String> = others.iter().filter_map(|e| e["filename"].as_str()).map(str::to_lowercase).collect();
        let (mut changes, mut after, mut after_active, mut files) = (Vec::new(), others.clone(), active.clone(), Vec::new());
        for f in &state.files {
            let mut entry = manifest_entry(f);
            match updating.iter().find(|u| u["project_id"] == f["project_id"]) {
                Some(old) => {
                    if old["version_id"] == f["version_id"] {
                        return Err(err(format!("「{}」已是最新的相容正式版。", old["title"].as_str().unwrap_or(""))));
                    }
                    // 不降版：Modrinth 上相容的最新正式版必須比目前裝的新（作者刪版、或原本裝的是測試版時會更舊）。
                    if let (Some(new_at), Some(old_at)) = (f["date_published"].as_str(), old["date_published"].as_str())
                        && new_at <= old_at
                    {
                        return Err(err(format!("「{}」在 Modrinth 上相容的正式版沒有比目前安裝的新，不會降版。", old["title"].as_str().unwrap_or(""))));
                    }
                    let name = text(old, "filename")?;
                    names.insert(name.to_lowercase());
                    let (h, _) = crate::fs_safe::sha256_file(&crate::fs_safe::child(dir, &Path::new("plugins").join(name))?).map_err(|_| err(format!("「{name}」無法讀取。")))?;
                    entry["filename"] = json!(name);
                    entry["upstream_filename"] = f["filename"].clone();
                    // 舊紀錄沒有身份時，用目前這個 JAR 的描述檔當預期身份，套用時新版必須是同一個插件。
                    entry["identity"] = match old["identity"].as_str() {
                        Some(id) => json!(id),
                        None => json!(inspect_jar(&crate::fs_safe::child(dir, &Path::new("plugins").join(name))?)?["name"]),
                    };
                    entry["dependency"] = old["dependency"].clone();
                    changes.push(json!({"relative_path":format!("plugins/{name}"),"expected_before_sha256":h,"operation":"replace","payload":{"kind":"download","url":f["url"],"sha1":f["sha1"],"sha512":f["sha512"],"size":f["size"]}}));
                    files.push(json!({"project_id":f["project_id"],"title":f["title"],"from":old["version_number"],"to":f["version_number"],"filename":name,"size":f["size"],"dependency":false}));
                }
                None => {
                    let name = text(f, "filename")?;
                    if !names.insert(name.to_lowercase()) || present.contains(&name.to_lowercase()) {
                        return Err(err(format!("新的必要相依「{name}」與既有檔案同名，無法安全安裝。")));
                    }
                    changes.push(json!({"relative_path":format!("plugins/{name}"),"expected_before_sha256":null,"operation":"replace","payload":{"kind":"download","url":f["url"],"sha1":f["sha1"],"sha512":f["sha512"],"size":f["size"]}}));
                    files.push(json!({"project_id":f["project_id"],"title":f["title"],"from":null,"to":f["version_number"],"filename":name,"size":f["size"],"dependency":true}));
                }
            }
            after_active.push(entry.clone());
            after.push(entry);
        }
        validate_dependencies(&after, &after_active)?;
        let mut next = base.clone();
        next["schema"] = json!(1);
        next["minecraft"] = json!(target.minecraft);
        next["platform"] = json!(target.platform);
        next["managed"] = json!(after);
        next["needs_start_checkpoint"] = json!(true);
        let notes = json!({"files":files,"optional":state.optional,"embedded":state.embedded,
            "warning":"新版會換掉原本的 JAR（舊檔留在換檔備份）；插件自己的資料與設定不會被降版或改回。更新後第一次開機前，平台會先快照 plugins 資料夾與設定。"});
        Ok(artifact_tx::prepare(dir, artifact_tx::Scope::Plugins, &changes, &next)?.with_notes(notes))
    }

    fn project(&mut self, id: &str) -> Result<Value> {
        check_id(id)?;
        let p = (self.fetch)(&format!("{API}/project/{id}"))?;
        check_id(text(&p, "id")?)?;
        // 搜尋 facet、專案型別與實際檔案環境分開判斷：插件專案常被標成 mod。
        if !matches!(p["project_type"].as_str(), Some("plugin" | "mod")) {
            return Err(err("這個專案不是插件，已停止。"));
        }
        Ok(p)
    }

    fn latest(&mut self, target: &Target, id: &str) -> Result<Value> {
        let url = format!("{API}/project/{id}/version?loaders={}&game_versions={}&include_changelog=false", encode(&json!(["paper", "spigot", "bukkit"]).to_string()), encode(&json!([target.minecraft]).to_string()));
        let value = (self.fetch)(&url)?;
        let mut versions: Vec<&Value> = value.as_array().ok_or_else(|| err("Modrinth 版本清單格式不對。"))?.iter().filter(|v| compatible(v, target, false)).collect();
        versions.sort_by(|a, b| b["date_published"].as_str().cmp(&a["date_published"].as_str()));
        versions.first().map(|v| (*v).clone()).ok_or_else(|| err("找不到符合目前 Minecraft 版本與 Paper 的正式版插件；不會改用測試版或升級遊戲。"))
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve(&mut self, target: &Target, project: Option<&str>, version: Option<&str>, dependency: bool, managed: &[Value], active: &[Value], state: &mut Resolution) -> Result<()> {
        if state.selected.len() + state.visiting.len() >= 100 {
            return Err(err("插件相依過多，請人工確認。"));
        }
        // 已由平台管理：版本符合且啟用中、檔案還在就沿用，不重裝；釘的版本不同、已停用或檔案遺失就停止。
        if dependency && let Some(m) = managed.iter().find(|e| project.is_some_and(|p| e["project_id"] == p) || version.is_some_and(|v| e["version_id"] == v)) {
            if version.is_some_and(|v| m["version_id"] != v) || project.is_some_and(|p| m["project_id"] != p) {
                return Err(err("必要相依要求的版本與已安裝的插件不同，已停止。"));
            }
            if !active.iter().any(|a| a["project_id"] == m["project_id"]) {
                return Err(err("必要相依已安裝但目前停用或檔案遺失；請先啟用或人工確認後再安裝。"));
            }
            return Ok(());
        }
        // 沒有釘版本的要求：同專案已選過（任何版本）就算滿足，不再抓 latest 比對。
        if version.is_none() && let Some(p) = project {
            if state.visiting.contains(p) {
                return Err(err("插件有循環相依，請人工確認。"));
            }
            if state.selected.contains_key(p) {
                return Ok(());
            }
        }
        let v = match version {
            Some(id) => {
                check_id(id)?;
                (self.fetch)(&format!("{API}/version/{id}"))?
            }
            None => {
                let p = self.project(project.ok_or_else(|| err("必要相依缺少專案或版本編號。"))?)?;
                self.latest(target, text(&p, "id")?)?
            }
        };
        let (pid, vid) = (text(&v, "project_id")?.to_string(), text(&v, "id")?.to_string());
        check_id(&pid)?;
        check_id(&vid)?;
        if version.is_some_and(|id| id != vid) || project.is_some_and(|id| id != pid) {
            return Err(err("Modrinth 回傳的相依與指定的專案或版本不一致。"));
        }
        let p = self.project(&pid)?;
        // 釘版必須精確採用；不相容就停止，不換成 latest。
        if !compatible(&v, target, version.is_some()) {
            return Err(err("必要相依的指定版本不支援目前 Minecraft 版本或 Paper，已停止。"));
        }
        if state.visiting.contains(&pid) {
            return Err(err("插件有循環相依，請人工確認。"));
        }
        if let Some(chosen) = state.selected.get(&pid) {
            return if chosen == &vid { Ok(()) } else { Err(err("同一插件被要求互相衝突的版本，已停止。")) };
        }
        if managed.iter().any(|e| e["project_id"] == pid.as_str()) {
            return Err(err("必要相依與已安裝的插件版本不同，已停止。"));
        }
        state.visiting.insert(pid.clone());
        for dep in v["dependencies"].as_array().ok_or_else(|| err("插件相依資料格式不對。"))? {
            let (dp, dv, file) = (dep["project_id"].as_str(), dep["version_id"].as_str(), dep["file_name"].as_str());
            let brief = json!({"project_id":dp,"version_id":dv,"file_name":file,"by":pid});
            match dep["dependency_type"].as_str() {
                Some("required") => {
                    if dp.is_none() && dv.is_none() {
                        return Err(err("插件需要一個身份不明的必要相依（只有檔名或沒有編號），請人工確認來源後再安裝。"));
                    }
                    self.resolve(target, dp, dv, true, managed, active, state)?;
                }
                Some("optional") => state.optional.push(brief),
                Some("embedded") => state.embedded.push(brief),
                Some("incompatible") => {}
                _ => return Err(err("Modrinth 回傳不認得的相依類型。")),
            }
        }
        let mut file = version_file(&v)?;
        file["dependency"] = json!(dependency);
        file["title"] = p["title"].clone();
        state.visiting.remove(&pid);
        state.selected.insert(pid, vid);
        state.files.push(file);
        Ok(())
    }
}

fn check_update_file(dir: &Path, entry: &Value) -> Result<()> {
    let project = text(entry, "project_id")?;
    let title = entry["title"].as_str().unwrap_or(project);
    let file = crate::fs_safe::child(dir, &Path::new("plugins").join(text(entry, "filename")?))?;
    if entry["enabled"] != true || !file.is_file() {
        return Err(err(format!("「{title}」目前停用或檔案不在 plugins，請先啟用再更新。")));
    }
    if sha1_of(&file).ok().as_deref() != entry["sha1"].as_str() {
        return Err(err(format!("「{title}」的檔案和平台安裝時不同（可能被手動換過），不會自動更新；請人工確認。")));
    }
    Ok(())
}

fn version_file(v: &Value) -> Result<Value> {
    let files = v["files"].as_array().ok_or_else(|| err("插件沒有檔案資料。"))?;
    let f = files.iter().find(|f| f["primary"] == true).or(if files.len() == 1 { files.first() } else { None }).ok_or_else(|| err("插件沒有明確的主要檔案。"))?;
    check_filename(text(f, "filename")?)?;
    let url = text(f, "url")?;
    crate::net::check_url_from(url, &crate::net::Source::Modrinth)?;
    if !url.starts_with("https://cdn.modrinth.com/data/") {
        return Err(err("插件檔案不是 Modrinth 官方下載來源。"));
    }
    let sha1 = text(&f["hashes"], "sha1")?;
    if sha1.len() != 40 || !sha1.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(err("Modrinth 缺少正確的 SHA-1 檢查碼，已停止。"));
    }
    let sha512 = crate::net::modrinth_sha512(f)?;
    let size = f["size"].as_u64().filter(|s| *s > 0 && *s <= 2_147_483_648).ok_or_else(|| err("插件檔案大小不合理。"))?;
    Ok(json!({"project_id":v["project_id"],"version_id":v["id"],"version_number":v["version_number"],"version_type":v["version_type"],"date_published":v["date_published"],
        "filename":f["filename"],"url":url,"sha1":sha1.to_ascii_lowercase(),"sha512":sha512,"size":size,"dependencies":v["dependencies"]}))
}
fn manifest_entry(f: &Value) -> Value {
    json!({"source":"modrinth","project_id":f["project_id"],"version_id":f["version_id"],"version_number":f["version_number"],"title":f["title"],
        "date_published":f["date_published"],"filename":f["filename"],"sha1":f["sha1"],"size":f["size"],"identity":null,"enabled":true,
        "dependency":f["dependency"],"dependencies":f["dependencies"]})
}

/// 以安裝後的完整狀態檢查：啟用中插件的必要相依都由啟用中插件滿足（釘版要精確相符），任一方向的不相容都阻擋。
fn validate_dependencies(all: &[Value], active: &[Value]) -> Result<()> {
    for e in all {
        let is_active = active.iter().any(|a| a["project_id"] == e["project_id"]);
        for d in e["dependencies"].as_array().ok_or_else(|| err("插件紀錄缺少相依資料。"))? {
            let (pid, vid, file) = (d["project_id"].as_str(), d["version_id"].as_str(), d["file_name"].as_str());
            let matches = |c: &&Value| pid.is_none_or(|id| c["project_id"] == id) && vid.is_none_or(|id| c["version_id"] == id);
            let present = all.iter().any(|c| matches(&c));
            let present_active = active.iter().any(|c| matches(&c));
            match d["dependency_type"].as_str() {
                Some("required") if is_active && ((pid.is_none() && vid.is_none()) || !present_active) => return Err(err("必要相依缺失、已停用或版本衝突，已停止。")),
                Some("incompatible") if pid.is_none() && vid.is_none() => {
                    let _ = file;
                    return Err(err("插件宣告與某個外部檔案不相容，無法自動判斷，請人工確認。"));
                }
                Some("incompatible") if present => return Err(err("插件宣告與另一個已安裝或將安裝的插件不相容，已停止。")),
                Some("required" | "optional" | "embedded" | "incompatible") => {}
                _ => return Err(err("插件紀錄有不認得的相依類型。")),
            }
        }
    }
    Ok(())
}

// ---- 平台插件清單 `.mchub-plugins.json` ----
fn entries(base: &Value) -> Result<&Vec<Value>> {
    base["managed"].as_array().ok_or_else(|| err("插件安裝紀錄損壞；請先人工確認，避免蓋掉既有檔案。"))
}
fn manifest(dir: &Path) -> Result<Value> {
    artifact_tx::ensure_safe(dir)?;
    crate::fs_safe::reject_links(dir)?;
    if !dir.is_dir() {
        return Err(err("伺服器資料夾不存在。"));
    }
    let p = crate::fs_safe::child(dir, Path::new(artifact_tx::PLUGIN_MANIFEST))?;
    let base: Value = match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({"schema":1,"managed":[]})),
        Err(_) => return Err(err("無法讀取插件安裝紀錄。")),
        Ok(m) if !m.is_file() || m.len() > 4 * 1024 * 1024 => return Err(err("插件安裝紀錄不是正常檔案，請先人工確認。")),
        Ok(_) => serde_json::from_slice(&fs::read(&p).map_err(|_| err("無法讀取插件安裝紀錄。"))?).map_err(|_| err("插件安裝紀錄（.mchub-plugins.json）不是正確 JSON；平台不會覆寫，請先人工確認。"))?,
    };
    if base["schema"] != 1 {
        return Err(err("插件安裝紀錄（.mchub-plugins.json）的格式版本不支援；平台只讀不寫，請先人工確認。"));
    }
    let (mut ids, mut names) = (HashSet::new(), HashSet::new());
    for e in entries(&base)? {
        check_id(text(e, "project_id")?)?;
        check_id(text(e, "version_id")?)?;
        check_filename(text(e, "filename")?)?;
        let sha1 = text(e, "sha1")?;
        if sha1.len() != 40 || !sha1.bytes().all(|c| c.is_ascii_hexdigit()) || e["size"].as_u64().is_none() || !e["dependencies"].is_array()
            || e["source"] != "modrinth" || !e["enabled"].is_boolean()
            || !ids.insert(text(e, "project_id")?.to_string()) || !names.insert(text(e, "filename")?.to_lowercase())
        {
            return Err(err("插件安裝紀錄內容不完整或重複。"));
        }
    }
    // 本機匯入（任務 6）：只記檔名、雜湊與描述檔身份，不配對任何專案編號。
    if !base["imported"].is_null() {
        for e in base["imported"].as_array().ok_or_else(|| err("插件安裝紀錄的本機匯入清單損壞。"))? {
            check_filename(text(e, "filename")?)?;
            let h = text(e, "sha256")?;
            if h.len() != 64 || !h.bytes().all(|c| c.is_ascii_hexdigit()) || e["size"].as_u64().is_none() || !names.insert(text(e, "filename")?.to_lowercase()) {
                return Err(err("插件安裝紀錄的本機匯入清單內容不完整或重複。"));
            }
        }
    }
    Ok(base)
}
fn mismatch_note(base: &Value, t: &Target) -> bool {
    check_manifest_target(base, t).is_err()
}
fn check_manifest_target(base: &Value, t: &Target) -> Result<()> {
    if !entries(base)?.is_empty() && (base["minecraft"] != t.minecraft.as_str() || base["platform"] != t.platform.as_str()) {
        return Err(err("目前伺服器版本或類型與插件安裝紀錄不同；請先人工確認插件相容性。"));
    }
    Ok(())
}

/// 清單：平台管理的、來源不明的（只列出、不配對）、已停用的。
pub fn list_installed(dir: &Path) -> Result<Value> {
    let base = manifest(dir)?;
    let mut managed = Vec::new();
    for e in entries(&base)? {
        let p = crate::fs_safe::child(dir, &Path::new("plugins").join(text(e, "filename")?))?;
        let parked = crate::fs_safe::child(dir, &Path::new(artifact_tx::DISABLED_PLUGINS).join(text(e, "filename")?))?;
        let mut row = e.clone();
        if let Some(o) = row.as_object_mut() {
            o.remove("dependencies");
        }
        let at = if p.is_file() { Some(&p) } else if parked.is_file() { Some(&parked) } else { None };
        row["id"] = e["project_id"].clone();
        row["auto_update"] = json!(true);
        row["location"] = json!(if p.is_file() { "plugins" } else if parked.is_file() { "disabled" } else { "missing" });
        row["missing"] = json!(at.is_none());
        row["modified"] = json!(at.is_some_and(|f| sha1_of(f).ok().as_deref() != e["sha1"].as_str()));
        managed.push(row);
    }
    let known: HashMap<String, &Value> = entries(&base)?.iter().filter_map(|e| e["filename"].as_str().map(|f| (f.to_lowercase(), e))).collect();
    let imported: HashMap<String, &Value> = base["imported"].as_array().into_iter().flatten().filter_map(|e| e["filename"].as_str().map(|f| (f.to_lowercase(), e))).collect();
    let mut unknown = Vec::new();
    for (name, path) in jars(dir, "plugins")? {
        if !known.contains_key(&name.to_lowercase()) {
            let info = inspect_jar(&path).ok();
            // 本機匯入的也一樣不配對專案、不自動更新；只標示「是你從本機匯入的那一份」。
            let local = imported.get(&name.to_lowercase()).is_some_and(|e| crate::fs_safe::sha256_file(&path).ok().map(|(h, _)| h).as_deref() == e["sha256"].as_str());
            unknown.push(json!({"id":file_id(&name),"filename":name,"project_id":null,"identity":info.as_ref().map(|i|i["name"].clone()),"version":info.as_ref().map(|i|i["version"].clone()),
                "kind":info.as_ref().map(|i|i["kind"].clone()),"auto_update":false,"imported":local}));
        }
    }
    let mut disabled = Vec::new();
    for (name, path) in jars(dir, artifact_tx::DISABLED_PLUGINS)? {
        let m = known.get(&name.to_lowercase()).filter(|e| sha1_of(&path).ok().as_deref() == e["sha1"].as_str());
        let info = inspect_jar(&path).ok();
        disabled.push(json!({"id":m.map(|e|e["project_id"].clone()).unwrap_or_else(||json!(file_id(&name))),"filename":name,"managed":m.is_some(),
            "title":m.map(|e|e["title"].clone()),"identity":info.as_ref().map(|i|i["name"].clone())}));
    }
    Ok(json!({"managed":managed,"unknown":unknown,"disabled":disabled,"needs_start_checkpoint":base["needs_start_checkpoint"]==true,"checkpoints":checkpoints(dir)}))
}
fn file_id(name: &str) -> String {
    format!("file:{name}")
}
fn jars(dir: &Path, folder: &str) -> Result<Vec<(String, std::path::PathBuf)>> {
    let p = crate::fs_safe::child(dir, Path::new(folder))?;
    crate::fs_safe::reject_links(&p)?;
    let mut out = Vec::new();
    match fs::read_dir(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(err(format!("無法讀取 {folder} 資料夾。"))),
        Ok(rd) => {
            for e in rd {
                let e = e.map_err(|_| err("無法讀取插件資料夾。"))?;
                let name = e.file_name().to_string_lossy().into_owned();
                if name.to_ascii_lowercase().ends_with(".jar") && fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_file()) {
                    out.push((name, e.path()));
                }
            }
        }
    }
    out.sort();
    Ok(out)
}
fn sha1_of(p: &Path) -> std::io::Result<String> {
    use sha1::{Digest, Sha1};
    use std::io::Read;
    let mut f = fs::File::open(p)?;
    let (mut sha, mut buf) = (Sha1::new(), vec![0u8; 65536]);
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    Ok(sha.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// 插件身份比對用的正規化：不分大小寫，空白當底線（Bukkit 載入時同樣處理）。
fn identity_key(s: &str) -> String {
    s.to_lowercase().replace(' ', "_")
}
fn identities(i: &Value) -> HashSet<String> {
    std::iter::once(&i["name"]).chain(i["provides"].as_array().into_iter().flatten()).filter_map(Value::as_str).map(identity_key).collect()
}
/// 下載／匯入的整批 JAR 換檔前核對：每個都必須是此平台能載入的插件；名稱與 provides 不得彼此重複，
/// 也不得和 plugins 裡其他 JAR 撞身份。replaced 是這次要被換掉的檔名（不與自己比）。
/// 既有 JAR 有描述檔卻讀不懂時直接停止（無法確認不撞身份）；完全不是 jar 或沒有描述檔的才略過。
pub fn check_staged(target: &Target, dir: &Path, staged: &[&Path], replaced: &[&str]) -> Result<Vec<Value>> {
    check_target(target)?;
    let mut infos = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    for (n, path) in staged.iter().enumerate() {
        let info = inspect_jar(path)?;
        if !descriptor_accepts(&target.platform, &info) {
            return Err(err("檔案不是這台伺服器能載入的插件（可能是模組或缺少描述檔），已停止。"));
        }
        for id in identities(&info) {
            if seen.insert(id.clone(), format!("#{n}")).is_some() {
                return Err(err(format!("這次要安裝的檔案裡有兩個插件都叫「{id}」，已停止。")));
            }
        }
        infos.push(info);
    }
    let replaced: HashSet<String> = replaced.iter().map(|r| r.to_lowercase()).collect();
    for (name, path) in jars(dir, "plugins")? {
        if replaced.contains(&name.to_lowercase()) {
            continue;
        }
        let has_descriptor = crate::jar::Jar::open(&path).is_ok_and(|j| j.entry_size("plugin.yml").is_some() || j.entry_size("paper-plugin.yml").is_some());
        if !has_descriptor {
            continue;
        }
        let other = inspect_jar(&path).map_err(|e| err(format!("既有插件「{name}」的描述檔無法確認（{}），不能確定是否撞身份，請人工確認。", e.msg)))?;
        if let Some(hit) = identities(&other).into_iter().find(|id| seen.contains_key(id)) {
            return Err(err(format!("新插件的身份「{hit}」與既有的「{name}」重複；不會並存或覆蓋，請人工確認。")));
        }
    }
    Ok(infos)
}

// ---- 任務 6：本機匯入、停用／啟用、換檔前核對、開機前快照、載入結果 ----

fn next_base(base: &Value, target: &Target) -> Value {
    let mut next = base.clone();
    next["schema"] = json!(1);
    next["minecraft"] = json!(target.minecraft);
    next["platform"] = json!(target.platform);
    next
}

/// 匯入使用者在本機選的插件 JAR：只複製、不移動來源；預覽時就讀描述檔、核對身份與檔名，套用時再重新核對來源雜湊。
pub fn plan_local(target: &Target, source: &Path, dir: &Path) -> Result<artifact_tx::Plan> {
    check_target(target)?;
    let base = manifest(dir)?;
    check_manifest_target(&base, target)?;
    if !source.is_absolute() {
        return Err(err("請用「選擇檔案」選插件 JAR（需要完整路徑）。"));
    }
    if source.to_string_lossy().starts_with(r"\\") {
        return Err(err("不能直接從網路位置匯入；請先把 JAR 複製到這台電腦再選。"));
    }
    crate::fs_safe::reject_links(source)?;
    if !fs::symlink_metadata(source).is_ok_and(|m| m.is_file()) {
        return Err(err("選擇的檔案不存在或不是一般檔案。"));
    }
    let name = source.file_name().and_then(|n| n.to_str()).ok_or_else(|| err("檔名無法辨識，請先改成一般英數字檔名。"))?.to_string();
    check_filename(&name)?;
    let root = fs::canonicalize(dir).map_err(|_| err("伺服器資料夾無法讀取。"))?;
    if fs::canonicalize(source).is_ok_and(|s| s.starts_with(&root)) {
        return Err(err("請選伺服器資料夾以外的檔案；已經在伺服器裡的插件不用再匯入。"));
    }
    for folder in ["plugins", artifact_tx::DISABLED_PLUGINS] {
        if let Some((n, _)) = jars(dir, folder)?.into_iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
            return Err(err(format!("{folder} 裡已經有同名（不分大小寫）的「{n}」，不會覆蓋或並存。")));
        }
    }
    if let Some(e) = entries(&base)?.iter().find(|e| e["filename"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(&name))) {
        return Err(err(format!("「{name}」是平台安裝的「{}」用的檔名，不能用本機檔取代；請改用更新。", e["title"].as_str().unwrap_or(""))));
    }
    let info = inspect_jar(source)?;
    if !descriptor_accepts(&target.platform, &info) {
        return Err(err("這個檔案不是 Paper 能載入的插件（可能是模組或缺少 plugin.yml），已停止。"));
    }
    check_staged(target, dir, &[source], &[])?;
    let (sha256, size) = crate::fs_safe::sha256_file(source).map_err(|_| err("選擇的檔案無法讀取。"))?;
    let changes = [json!({"relative_path":format!("plugins/{name}"),"expected_before_sha256":null,"operation":"replace",
        "payload":{"kind":"local","path":source.display().to_string(),"sha256":sha256,"size":size}})];
    let mut next = next_base(&base, target);
    let mut imported: Vec<Value> = base["imported"].as_array().cloned().unwrap_or_default();
    imported.retain(|e| !e["filename"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(&name)));
    imported.push(json!({"filename":name,"sha256":sha256,"size":size,"identity":info["name"],"version":info["version"],
        "imported_at":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()}));
    next["imported"] = json!(imported);
    next["needs_start_checkpoint"] = json!(true);
    let notes = json!({"file":{"filename":name,"identity":info["name"],"version":info["version"],"kind":info["kind"],"size":size,"sha256":sha256},
        "source":source.display().to_string(),
        "warning":"會把檔案「複製」進 plugins，原檔不移動也不刪除；來源由你自己確認，平台不會替它配對 Modrinth 或自動更新。裝好後要重開伺服器才會載入。"});
    Ok(artifact_tx::prepare(dir, artifact_tx::Scope::Plugins, &changes, &next)?.with_notes(notes))
}

/// 停用（把 JAR 移到 `.mchub-disabled-plugins`，資料夾原地保留）或啟用（移回）。plugin_id 是清單裡的 `id`：
/// 平台安裝的用專案編號，其他用 `file:檔名`。停用前查有沒有插件必要依賴它；啟用前重查它的必要相依與身份。
pub fn plan_action(target: &Target, dir: &Path, plugin_id: &str, action: &str) -> Result<artifact_tx::Plan> {
    check_target(target)?;
    let base = manifest(dir)?;
    // 伺服器升級後版本和安裝紀錄不同：仍允許「停用」（把壞掉的插件移開），紀錄裡的版本不改，其他動作要先人工確認。
    let mismatch = check_manifest_target(&base, target);
    if action != "disable" {
        mismatch?;
    }
    let managed = entries(&base)?;
    let (name, entry) = match plugin_id.strip_prefix("file:") {
        Some(f) => {
            check_filename(f)?;
            (f.to_string(), managed.iter().find(|e| e["filename"] == f))
        }
        None => {
            check_id(plugin_id)?;
            let e = managed.iter().find(|e| e["project_id"] == plugin_id).ok_or_else(|| err("找不到這個插件，請重新整理清單。"))?;
            (text(e, "filename")?.to_string(), Some(e))
        }
    };
    let title = entry.and_then(|e| e["title"].as_str()).unwrap_or(&name).to_string();
    let active = jars(dir, "plugins")?;
    let parked = jars(dir, artifact_tx::DISABLED_PLUGINS)?;
    let is_active = |e: &Value| e["enabled"] == true && e["filename"].as_str().is_some_and(|f| active.iter().any(|(n, _)| n == f));
    let mut next = match entry {
        Some(_) if action == "disable" => {
            let mut n = base.clone();
            n["schema"] = json!(1);
            n
        }
        Some(_) => next_base(&base, target),
        None => Value::Null,
    };
    let mut cautions: Vec<String> = Vec::new();
    if let Some(list) = next.get_mut("managed").and_then(Value::as_array_mut) {
        for e in list.iter_mut().filter(|e| e["filename"] == name.as_str()) {
            e["enabled"] = json!(action == "enable");
        }
    }
    let change = match action {
        "disable" => {
            let (_, at) = active.iter().find(|(n, _)| *n == name).ok_or_else(|| err(format!("「{name}」不在 plugins 裡（可能已停用或被移走），請重新整理。")))?;
            if let Some((n, _)) = parked.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                return Err(err(format!("停用區已經有同名的「{n}」，不會覆蓋；請先人工確認。")));
            }
            let mut mine = inspect_jar(at).map(|i| identities(&i)).unwrap_or_default();
            if let Some(id) = entry.and_then(|e| e["identity"].as_str()) {
                mine.insert(identity_key(id));
            }
            if mine.is_empty() {
                cautions.push(format!("讀不到「{name}」的插件描述檔，無法確認有沒有其他插件依賴它。"));
            }
            let mut blockers: Vec<String> = Vec::new();
            let mut unreadable: Vec<String> = Vec::new();
            for (other, path) in &active {
                if *other == name {
                    continue;
                }
                match inspect_jar(path) {
                    Ok(i) if i["depend"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|d| mine.contains(&identity_key(d))) => {
                        blockers.push(i["name"].as_str().unwrap_or(other).to_string());
                    }
                    Ok(_) => {}
                    Err(_) => unreadable.push(other.clone()),
                }
            }
            if !unreadable.is_empty() {
                cautions.push(format!("讀不到 {} 的插件描述檔，無法確認它們是否依賴「{title}」；停用後如果它們載入失敗，再啟用回來即可。", unreadable.join("、")));
            }
            if let Some(pid) = entry.and_then(|e| e["project_id"].as_str()) {
                for e in managed.iter().filter(|e| e["project_id"] != pid && is_active(e)) {
                    if e["dependencies"].as_array().into_iter().flatten().any(|d| d["dependency_type"] == "required" && d["project_id"] == pid) {
                        blockers.push(e["title"].as_str().unwrap_or("").to_string());
                    }
                }
            }
            blockers.sort();
            blockers.dedup();
            if !blockers.is_empty() {
                return Err(err(format!("「{title}」是 {} 的必要相依，不能直接停用；請先停用它們。", blockers.join("、"))));
            }
            let (h, _) = crate::fs_safe::sha256_file(at).map_err(|_| err(format!("「{name}」無法讀取。")))?;
            json!({"relative_path":format!("plugins/{name}"),"expected_before_sha256":h,"operation":"park","payload":null})
        }
        "enable" => {
            let (_, at) = parked.iter().find(|(n, _)| *n == name).ok_or_else(|| err(format!("停用區裡沒有「{name}」，請重新整理。")))?;
            if let Some((n, _)) = active.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                return Err(err(format!("plugins 裡已經有同名的「{n}」，不會覆蓋；請先人工確認。")));
            }
            let info = inspect_jar(at)?;
            if !descriptor_accepts(&target.platform, &info) {
                return Err(err("這個檔案不是 Paper 能載入的插件，不能啟用。"));
            }
            let mut provided = HashSet::new();
            for (_, path) in &active {
                if let Ok(i) = inspect_jar(path) {
                    provided.extend(identities(&i));
                }
            }
            let mut missing: Vec<String> = info["depend"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|d| !provided.contains(&identity_key(d))).map(String::from).collect();
            for d in entry.and_then(|e| e["dependencies"].as_array()).into_iter().flatten().filter(|d| d["dependency_type"] == "required") {
                if let Some(pid) = d["project_id"].as_str()
                    && !managed.iter().any(|e| e["project_id"] == pid && is_active(e))
                {
                    missing.push(managed.iter().find(|e| e["project_id"] == pid).and_then(|e| e["title"].as_str()).unwrap_or(pid).to_string());
                }
            }
            missing.sort();
            missing.dedup();
            if !missing.is_empty() {
                return Err(err(format!("要先啟用（或安裝）必要相依：{}。", missing.join("、"))));
            }
            check_staged(target, dir, &[at.as_path()], &[])?;
            let (h, n) = crate::fs_safe::sha256_file(at).map_err(|_| err(format!("「{name}」無法讀取。")))?;
            json!({"relative_path":format!("plugins/{name}"),"expected_before_sha256":null,"operation":"restore","payload":{"kind":"parked","sha256":h,"size":n}})
        }
        _ => return Err(err("不認得的插件動作（只有停用與啟用）。")),
    };
    let mut warning = if action == "disable" { "停用只是把 JAR 移到 .mchub-disabled-plugins；插件的設定與資料資料夾都留在 plugins 裡，不會刪除。要重開伺服器才生效。" } else { "把 JAR 從停用區移回 plugins；要重開伺服器才會載入。" }.to_string();
    if mismatch_note(&base, target) {
        cautions.push("伺服器版本和插件安裝紀錄不同；這次只停用，不更新紀錄，其他插件動作仍要先人工確認相容性。".to_string());
    }
    for c in &cautions {
        warning.push_str(c);
    }
    let notes = json!({"action":action,"filename":name,"title":title,"managed":entry.is_some(),"warning":warning});
    Ok(artifact_tx::prepare(dir, artifact_tx::Scope::Plugins, &[change], &next)?.with_notes(notes))
}

/// 套用插件計畫：全部新檔暫存完、換檔之前整批核對（是插件、不撞既有身份；更新不得換成另一個插件），
/// 並把描述檔身份補進平台清單。呼叫端須持有維護鎖並確認已停服。
pub fn apply(dir: &Path, target: &Target, plan: &artifact_tx::Plan, download: impl FnMut(&str, &Path, &Checksum, u64) -> Result<()>) -> Result<Value> {
    check_target(target)?;
    artifact_tx::apply_checked(dir, plan, download, |staged, next| {
        let incoming: Vec<&artifact_tx::Staged> = staged.iter().filter(|s| s.path.is_some()).collect();
        if incoming.is_empty() {
            return Ok(next.clone());
        }
        let paths: Vec<&Path> = incoming.iter().filter_map(|s| s.path.as_deref()).collect();
        let leaving: Vec<&str> = staged.iter().filter(|s| s.operation != "restore").map(|s| s.relative_path.rsplit('/').next().unwrap_or("")).collect();
        let infos = check_staged(target, dir, &paths, &leaving)?;
        let mut next = next.clone();
        for (s, info) in incoming.iter().zip(&infos) {
            let file = s.relative_path.rsplit('/').next().unwrap_or("");
            let name = info["name"].as_str().unwrap_or("");
            for list in ["managed", "imported"] {
                for e in next.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten().filter(|e| e["filename"] == file) {
                    if let Some(old) = e["identity"].as_str()
                        && identity_key(old) != identity_key(name)
                    {
                        return Err(err(format!("「{file}」的新內容是另一個插件（身份「{name}」，原本是「{old}」），已停止，沒有換檔。")));
                    }
                    e["identity"] = json!(name);
                }
            }
        }
        Ok(next)
    })
}

// ---- 第一次開機前的插件資料快照 ----
/// 設定快照涵蓋的伺服器設定檔（存在才複製）；`config/` 整個資料夾（Paper 1.19+ 的 paper-global.yml 等）另外處理。
const CONFIG_FILES: [&str; 7] = ["server.properties", "bukkit.yml", "spigot.yml", "commands.yml", "permissions.yml", "help.yml", "paper.yml"];

/// 平台清單標記安裝／更新後還沒做過開機前快照。沒有清單＝不需要；清單損壞＝回錯誤（開機會被擋下）。
pub fn needs_checkpoint(dir: &Path) -> Result<bool> {
    let p = crate::fs_safe::child(dir, Path::new(artifact_tx::PLUGIN_MANIFEST))?;
    match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Ok(manifest(dir)?["needs_start_checkpoint"] == true),
    }
}

/// 開機前（停服中、呼叫端持有維護狀態）把本機 `plugins/` 整個資料夾與伺服器設定複製到
/// `.mchub-artifact-backups/checkpoint-<時間>/`，成功才清除旗標。遇到連結不跟隨、列為未涵蓋；外部資料庫一律未涵蓋。
/// 不需要時回 None；失敗回錯誤，呼叫端不得繼續開機。
pub fn start_checkpoint(dir: &Path) -> Result<Option<Value>> {
    if !needs_checkpoint(dir)? {
        return Ok(None);
    }
    let base = manifest(dir)?;
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut uncovered: Vec<String> = Vec::new();
    fn walk(root: &Path, at: &Path, files: &mut Vec<(String, PathBuf)>, uncovered: &mut Vec<String>) -> Result<()> {
        let rd = match fs::read_dir(at) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(err(format!("無法讀取「{}」，不能建立插件資料快照。", at.display()))),
        };
        for e in rd {
            let e = e.map_err(|_| err("無法讀取插件資料夾。"))?;
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            if crate::fs_safe::reject_links(&p).is_err() {
                uncovered.push(format!("{rel}（連結，沒有跟著複製）"));
                continue;
            }
            let m = fs::symlink_metadata(&p).map_err(|_| err(format!("無法讀取「{rel}」。")))?;
            if m.is_dir() {
                walk(root, &p, files, uncovered)?;
            } else if m.is_file() {
                files.push((rel, p));
            }
        }
        Ok(())
    }
    let plugins = crate::fs_safe::child(dir, Path::new("plugins"))?;
    crate::fs_safe::reject_links(&plugins)?;
    walk(dir, &plugins, &mut files, &mut uncovered)?;
    let config = crate::fs_safe::child(dir, Path::new("config"))?;
    if crate::fs_safe::reject_links(&config).is_ok() {
        walk(dir, &config, &mut files, &mut uncovered)?;
    } else {
        uncovered.push("config（連結，沒有跟著複製）".into());
    }
    for f in CONFIG_FILES {
        let p = crate::fs_safe::child(dir, Path::new(f))?;
        if fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) && crate::fs_safe::reject_links(&p).is_ok() {
            files.push((f.to_string(), p));
        }
    }
    uncovered.push("外部資料庫（MySQL、MariaDB、Redis 等）與插件連到伺服器資料夾外的路徑：不在快照內".into());
    uncovered.push("世界：不在這份插件快照內（請用世界備份）".into());
    let bytes: u64 = files.iter().filter_map(|(_, p)| fs::metadata(p).ok()).map(|m| m.len()).sum();
    if crate::server::sys::disk_free(dir).is_some_and(|free| free < bytes + 64 * 1024 * 1024) {
        return Err(err("硬碟空間不足以在開機前快照 plugins 資料夾，已停止開機；請先騰出空間。"));
    }
    let id = format!("checkpoint-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos());
    let rel = format!("{}/{id}", artifact_tx::BACKUPS);
    let backups = crate::fs_safe::child(dir, Path::new(artifact_tx::BACKUPS))?;
    fs::create_dir_all(&backups).map_err(|_| err("無法建立快照資料夾，已停止開機。"))?;
    crate::fs_safe::reject_links(&backups)?;
    let dest = crate::fs_safe::child(dir, Path::new(&rel))?;
    fs::create_dir(&dest).map_err(|_| err("無法建立快照資料夾，已停止開機。"))?;
    let copied = (|| -> Result<()> {
        for (r, src) in &files {
            let to = dest.join(r);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|_| err("無法建立快照資料夾。"))?;
            }
            fs::copy(src, &to).map_err(|_| err(format!("「{r}」複製失敗（可能被占用或空間不足）。")))?;
        }
        let covered = vec!["plugins（插件 JAR 與資料夾）".to_string(), "伺服器設定（server.properties、bukkit.yml、spigot.yml、config/ 等）".to_string()];
        let info = json!({"schema":1,"id":id,"created_at":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
            "covered":covered,"uncovered":uncovered,"files":files.len(),"bytes":bytes,
            "note":"開機前的插件資料快照；平台不會自動拿它還原。需要時請關機後人工比對、複製回去。"});
        fs::write(dest.join("checkpoint.json"), serde_json::to_vec_pretty(&info).unwrap_or_default()).map_err(|_| err("無法寫入快照說明。"))?;
        // 成功才清除旗標：先寫到暫存檔再換掉清單。
        let mut next = base.clone();
        next["needs_start_checkpoint"] = json!(false);
        next["last_checkpoint"] = json!(rel);
        let m = crate::fs_safe::child(dir, Path::new(artifact_tx::PLUGIN_MANIFEST))?;
        let tmp = dest.join("manifest.next.json");
        fs::write(&tmp, serde_json::to_vec_pretty(&next).unwrap_or_default()).map_err(|_| err("無法更新插件安裝紀錄。"))?;
        fs::copy(m.as_path(), dest.join("manifest.before.json")).map_err(|_| err("無法保留插件安裝紀錄。"))?;
        fs::rename(&tmp, &m).map_err(|_| err("無法更新插件安裝紀錄。"))
    })();
    if let Err(e) = copied {
        let _ = fs::remove_dir_all(&dest); // 只清本次新建的快照資料夾
        return Err(err(format!("開機前的插件資料快照失敗：{}已停止開機，沒有改動伺服器檔案。", e.msg)));
    }
    Ok(Some(json!({"text":format!("已在開機前建立插件資料快照：{rel}"),"path":rel,"covered":["plugins","伺服器設定"],"uncovered":uncovered,"bytes":bytes,"files":files.len()})))
}

/// 列出開機前快照（新到舊）。
fn checkpoints(dir: &Path) -> Vec<Value> {
    let Ok(root) = crate::fs_safe::child(dir, Path::new(artifact_tx::BACKUPS)) else { return vec![] };
    let mut out: Vec<Value> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("checkpoint-"))
        .filter_map(|e| {
            let v: Value = serde_json::from_slice(&fs::read(e.path().join("checkpoint.json")).ok()?).ok()?;
            Some(json!({"path":format!("{}/{}",artifact_tx::BACKUPS,e.file_name().to_string_lossy()),"created_at":v["created_at"],"uncovered":v["uncovered"],"bytes":v["bytes"]}))
        })
        .collect();
    out.sort_by(|a, b| b["path"].as_str().cmp(&a["path"].as_str()));
    out
}

// ---- 本次開機的插件載入結果 ----
/// 依「這次由平台開機的主控台訊息」判斷每個插件：loaded／failed／unconfirmed（Ready 但沒看到訊息）。
/// lines 是平台主控台（含「» 平台：」訊息）；不讀舊日誌、不猜。結果只供顯示：不自動降版、不改資料、不回復世界。
pub fn load_report(dir: &Path, lines: &[String], alive: bool) -> Result<Value> {
    use regex::Regex;
    use std::sync::LazyLock;
    static ENABLING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\] Enabling (.+?) v\S").unwrap());
    static DISABLING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\] Disabling (.+?) v\S").unwrap());
    static FAIL_NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:Error occurred (?:\(in the plugin loader\) )?while (?:enabling|initializing|loading) (.+?) v\S|Please download and install these plugins to run '([^']+)'|Ambiguous plugin name `([^`']+)')").unwrap()
    });
    static FAIL_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Could not load (?:plugin )?'(?:[^']*[/\\])?([^'/\\]+\.jar)'").unwrap());
    let base = manifest(dir)?;
    let start = lines.iter().rposition(|l| l.starts_with("» 平台：開機中"));
    let run: &[String] = start.map(|i| &lines[i + 1..]).unwrap_or(&[]);
    let changed_after = run.iter().any(|l| l.starts_with("» 平台：已完成 ") && l.contains("個檔案變更"));
    let ready = run.iter().any(|l| l.contains("Done (") && l.contains("help"));
    let stop = run.iter().position(|l| l.contains("Stopping server") || l.contains("Stopping the server")).unwrap_or(run.len());
    let done_at = run.iter().position(|l| l.contains("Done (") && l.contains("help")).unwrap_or(run.len());
    let state = if base["needs_start_checkpoint"] == true || changed_after {
        "pending_restart"
    } else if start.is_none() && alive {
        "log_rotated"
    } else if start.is_none() {
        "not_started"
    } else if ready {
        "ready"
    } else if alive {
        "starting"
    } else {
        "stopped_before_ready"
    };
    let clip = |l: &str| l.chars().take(300).collect::<String>();
    let mut rows = Vec::new();
    for (name, path) in jars(dir, "plugins")? {
        let identity = inspect_jar(&path).ok().and_then(|i| i["name"].as_str().map(String::from));
        let key = identity.as_deref().map(identity_key);
        let is_me = |n: &str| key.as_deref() == Some(identity_key(n.trim()).as_str());
        let (mut load, mut detail) = (None::<&str>, None::<String>);
        if state != "pending_restart" {
            for (i, l) in run[..stop].iter().enumerate() {
                let failed = FAIL_FILE.captures(l).is_some_and(|c| c[1].eq_ignore_ascii_case(&name))
                    || FAIL_NAME.captures(l).is_some_and(|c| (1..=3).filter_map(|k| c.get(k)).any(|m| is_me(m.as_str())))
                    || (i < done_at && DISABLING.captures(l).is_some_and(|c| is_me(&c[1])));
                if failed {
                    (load, detail) = (Some("failed"), Some(clip(l)));
                } else if load.is_none() && ENABLING.captures(l).is_some_and(|c| is_me(&c[1])) {
                    (load, detail) = (Some("loaded"), Some(clip(l)));
                }
            }
        }
        let load = match (state, load) {
            ("pending_restart", _) => "pending_restart",
            (_, Some(l)) => l,
            ("ready", None) | ("stopped_before_ready", None) | ("log_rotated", None) => "unconfirmed",
            ("starting", None) => "starting",
            _ => "not_started",
        };
        rows.push(json!({"filename":name,"identity":identity,"load":load,"detail":detail}));
    }
    let cps = checkpoints(dir);
    let data = match cps.first() {
        Some(c) => {
            let gaps: Vec<&str> = c["uncovered"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            format!("插件第一次啟動後可能已改寫 plugins 裡的資料。最近一份開機前快照在「{}」（最近一次安裝或更新後、第一次開機前建立；停用或啟用不會另建快照，可能比目前的變更更早）。平台不會自動還原它，需要時請關機後人工比對、複製回去。快照不包含：{}，這些無法由平台恢復。",
                c["path"].as_str().unwrap_or(""), if gaps.is_empty() { "外部資料庫與資料夾外的連結路徑".to_string() } else { gaps.join("、") })
        }
        None => "沒有開機前的插件資料快照：插件已改寫的資料無法由平台恢復；外部資料庫也不在平台範圍內。".to_string(),
    };
    Ok(json!({"state":state,"plugins":rows,
        "note":"Ready 只代表伺服器開好，不代表每個插件都載入成功；這裡只依這次由平台開機的主控台訊息判斷，看不到就標「無法確認」。平台不會因此自動降版、改資料庫或回復世界。",
        "recovery":{"files":format!("換檔前的舊 JAR 留在 {}／<交易編號>/previous：只能把「檔案」放回原樣（可用停用／啟用或人工複製），不會把插件已寫入的資料改回去。",artifact_tx::BACKUPS),
            "data":data}}))
}

/// 讀 JAR 的插件描述檔（不執行程式）：kind 為 paper（paper-plugin.yml）、bukkit（plugin.yml）、mod 或 unknown。
pub fn inspect_jar(path: &Path) -> Result<Value> {
    crate::fs_safe::reject_links(path)?;
    let mut jar = crate::jar::Jar::open(path).map_err(|_| err("檔案不是可讀的 jar。"))?;
    let mut read = |name: &str| -> Result<Option<String>> {
        match jar.entry_size(name) {
            None => Ok(None),
            Some(n) if n > MAX_DESCRIPTOR => Err(err(format!("{name} 過大，已停止。"))),
            Some(_) => {
                let bytes = jar.read(name).map_err(|_| err(format!("{name} 讀取失敗或已損壞。")))?.unwrap_or_default();
                let s = String::from_utf8(bytes).map_err(|_| err(format!("{name} 不是 UTF-8 文字。")))?;
                Ok(Some(s.trim_start_matches('\u{feff}').to_string()))
            }
        }
    };
    let paper = read("paper-plugin.yml")?;
    let bukkit = read("plugin.yml")?;
    let modish = ["fabric.mod.json", "quilt.mod.json", "META-INF/mods.toml", "META-INF/neoforge.mods.toml"].iter().any(|n| jar.entry_size(n).is_some());
    let parsed_paper = paper.as_deref().map(|s| descriptor(s, true)).transpose()?;
    let parsed_bukkit = bukkit.as_deref().map(|s| descriptor(s, false)).transpose()?;
    if let (Some(a), Some(b)) = (&parsed_paper, &parsed_bukkit)
        && !a["name"].as_str().unwrap_or("").eq_ignore_ascii_case(b["name"].as_str().unwrap_or(""))
    {
        return Err(err("plugin.yml 與 paper-plugin.yml 的插件名稱不一致，身份無法確認，已停止。"));
    }
    let mut descriptors = Vec::new();
    if paper.is_some() {
        descriptors.push("paper-plugin.yml");
    }
    if bukkit.is_some() {
        descriptors.push("plugin.yml");
    }
    let (kind, mut info) = match (parsed_paper, parsed_bukkit) {
        (Some(p), _) => ("paper", p),
        (None, Some(b)) => ("bukkit", b),
        (None, None) => (if modish { "mod" } else { "unknown" }, json!({"name":null})),
    };
    info["kind"] = json!(kind);
    info["descriptors"] = json!(descriptors);
    Ok(info)
}

fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || " _.-".contains(c))
}
fn descriptor(src: &str, paper: bool) -> Result<Value> {
    let file = if paper { "paper-plugin.yml" } else { "plugin.yml" };
    let doc = yaml::parse(src).map_err(|e| err(format!("{file} 格式無法安全解讀（{e}），已停止。")))?;
    let bad = |k: &str| err(format!("{file} 的 {k} 欄位缺少或格式不對，已停止。"));
    let scalar = |k: &str| -> Result<Option<String>> {
        match yaml::get(&doc, k) {
            None => Ok(None),
            Some(yaml::Y::Str(s)) => Ok(Some(s.clone())),
            Some(_) => Err(bad(k)),
        }
    };
    let list = |k: &str| -> Result<Vec<String>> {
        let items = match yaml::get(&doc, k) {
            None => vec![],
            Some(yaml::Y::Str(s)) if s.is_empty() => vec![],
            Some(yaml::Y::Str(s)) => vec![s.clone()],
            Some(yaml::Y::List(l)) => l.clone(),
            Some(_) => return Err(bad(k)),
        };
        if items.iter().any(|n| !valid_name(n)) {
            return Err(bad(k));
        }
        Ok(items)
    };
    let name = scalar("name")?.filter(|n| valid_name(n)).ok_or_else(|| bad("name"))?;
    let version = scalar("version")?.filter(|v| !v.is_empty()).ok_or_else(|| bad("version"))?;
    let main = scalar("main")?.filter(|v| !v.is_empty()).ok_or_else(|| bad("main"))?;
    let (mut depend, mut softdepend) = (list("depend")?, list("softdepend")?);
    if paper {
        // Paper 格式：dependencies.bootstrap／server 底下每個名稱可設 required（預設 true）
        match yaml::get(&doc, "dependencies") {
            None => {}
            Some(yaml::Y::Map(groups)) => {
                for (group, deps) in groups {
                    if !matches!(group.as_str(), "bootstrap" | "server") {
                        return Err(bad("dependencies"));
                    }
                    let yaml::Y::Map(deps) = deps else { return Err(bad("dependencies")) };
                    for (dep, opts) in deps {
                        let required = match opts {
                            yaml::Y::Map(o) => match o.iter().find(|(k, _)| k == "required").map(|(_, v)| v) {
                                None => true,
                                Some(yaml::Y::Str(s)) if s == "true" => true,
                                Some(yaml::Y::Str(s)) if s == "false" => false,
                                _ => return Err(bad("dependencies")),
                            },
                            yaml::Y::Str(s) if s.is_empty() => true,
                            _ => return Err(bad("dependencies")),
                        };
                        if !valid_name(dep) {
                            return Err(bad("dependencies"));
                        }
                        if required { depend.push(dep.clone()) } else { softdepend.push(dep.clone()) }
                    }
                }
            }
            Some(_) => return Err(bad("dependencies")),
        }
    }
    Ok(json!({"name":name,"version":version,"main":main,"api_version":scalar("api-version")?,"provides":list("provides")?,
        "depend":depend,"softdepend":softdepend,"loadbefore":list("loadbefore")?}))
}

/// 只讀資料的 YAML 子集：`key: value`、流式清單 `[a, b]`、區塊清單 `- a`、以縮排表示的巢狀表；註解與引號字串。
/// 標籤（!）、錨點（&）、別名（*）、tab 縮排、多文件、重複鍵一律拒絕；區塊字串（| >）與流式表只當不透明內容。
mod yaml {
    #[derive(Clone, Debug, PartialEq)]
    pub enum Y {
        Str(String),
        List(Vec<String>),
        Map(Vec<(String, Y)>),
        Opaque,
    }
    struct Line {
        indent: usize,
        text: String,
    }
    pub fn get<'a>(doc: &'a [(String, Y)], k: &str) -> Option<&'a Y> {
        doc.iter().find(|(key, _)| key == k).map(|(_, v)| v)
    }
    fn strip_comment(s: &str) -> String {
        let (mut out, mut q) = (String::new(), None::<char>);
        let mut prev = ' ';
        for c in s.chars() {
            match (q, c) {
                (None, '#') if prev.is_whitespace() => break,
                (None, '\'' | '"') => q = Some(c),
                (Some(x), c2) if c2 == x => q = None,
                _ => {}
            }
            out.push(c);
            prev = c;
        }
        out.trim_end().to_string()
    }
    pub fn parse(src: &str) -> Result<Vec<(String, Y)>, String> {
        let mut lines = Vec::new();
        let mut started = false;
        for raw in src.lines() {
            let lead = &raw[..raw.len() - raw.trim_start().len()];
            if lead.contains('\t') {
                return Err("縮排不能用 tab".into());
            }
            let t = strip_comment(raw);
            if t.trim().is_empty() {
                continue;
            }
            if lead.is_empty() && t.trim() == "---" {
                if started {
                    return Err("不支援多份文件".into());
                }
                continue;
            }
            started = true;
            lines.push(Line { indent: lead.len(), text: t.trim().to_string() });
        }
        let mut i = 0;
        let doc = map(&lines, &mut i, 0, true)?;
        if i != lines.len() {
            return Err("縮排不一致".into());
        }
        Ok(doc)
    }
    fn split_key(t: &str) -> Option<(String, String)> {
        let mut q = None;
        let b: Vec<char> = t.chars().collect();
        for (idx, &c) in b.iter().enumerate() {
            match (q, c) {
                (None, '\'' | '"') => q = Some(c),
                (Some(x), c2) if c2 == x => q = None,
                (None, ':') if idx + 1 == b.len() || b[idx + 1] == ' ' => {
                    let key: String = b[..idx].iter().collect();
                    let val: String = b[idx + 1..].iter().collect();
                    return Some((key.trim().to_string(), val.trim().to_string()));
                }
                _ => {}
            }
        }
        None
    }
    fn scalar(s: &str) -> Result<String, String> {
        if s.starts_with(['!', '&', '*', '%', '@', '`']) {
            return Err("含有標籤、錨點或保留字元".into());
        }
        if let Some(inner) = s.strip_prefix('\'') {
            let body = inner.strip_suffix('\'').ok_or("引號沒有結束")?;
            return Ok(body.replace("''", "'"));
        }
        if let Some(inner) = s.strip_prefix('"') {
            let body = inner.strip_suffix('"').filter(|b| !b.ends_with('\\') || b.ends_with("\\\\")).ok_or("引號沒有結束")?;
            // 常見跳脫轉成字元；\u 等其他跳脫原樣保留（只當文字，不解讀）。
            let (mut out, mut chars) = (String::new(), body.chars());
            while let Some(c) = chars.next() {
                if c != '\\' {
                    out.push(c);
                    continue;
                }
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('0') => out.push('\0'),
                    Some(x @ ('"' | '\\' | '/' | ' ')) => out.push(x),
                    Some(x) => {
                        out.push('\\');
                        out.push(x);
                    }
                    None => return Err("引號沒有結束".into()),
                }
            }
            return Ok(out);
        }
        Ok(s.to_string())
    }
    fn flow_list(s: &str) -> Result<Vec<String>, String> {
        let body = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')).ok_or("清單括號沒有結束")?;
        if body.trim().is_empty() {
            return Ok(vec![]);
        }
        let (mut out, mut cur, mut q) = (Vec::new(), String::new(), None);
        for c in body.chars() {
            match (q, c) {
                (None, '\'' | '"') => q = Some(c),
                (Some(x), c2) if c2 == x => q = None,
                (None, '[' | ']' | '{' | '}') => return Err("不支援巢狀流式內容".into()),
                (None, ',') => {
                    out.push(scalar(cur.trim())?);
                    cur.clear();
                    continue;
                }
                _ => {}
            }
            cur.push(c);
        }
        out.push(scalar(cur.trim())?);
        Ok(out)
    }
    /// 把比 indent 更深的後續行都吃掉（不透明內容）。
    fn skip_deeper(lines: &[Line], i: &mut usize, indent: usize) {
        while *i < lines.len() && lines[*i].indent > indent {
            *i += 1;
        }
    }
    /// 決定插件身份與相依的鍵：這些鍵讀不懂就整份停止；其他鍵讀不懂只當不透明內容，不影響安裝判斷。
    const IDENTITY: [&str; 9] = ["name", "version", "main", "api-version", "depend", "softdepend", "loadbefore", "provides", "dependencies"];
    fn is_list_item(t: &str) -> bool {
        t.starts_with("- ") || t == "-"
    }
    fn value(lines: &[Line], i: &mut usize, indent: usize, v: &str) -> Result<Y, String> {
        Ok(if v.is_empty() {
            match lines.get(*i) {
                Some(n) if n.indent > indent && is_list_item(&n.text) => Y::List(list(lines, i, n.indent)?),
                Some(n) if n.indent == indent && is_list_item(&n.text) => Y::List(list(lines, i, indent)?),
                // 下一行更深但不是「鍵: 值」：多行純文字
                Some(n) if n.indent > indent && split_key(&n.text).is_none() => Y::Str(continuation(lines, i, indent, String::new())?),
                Some(n) if n.indent > indent => Y::Map(map(lines, i, n.indent, false)?),
                _ => Y::Str(String::new()),
            }
        } else if v.starts_with('|') || v.starts_with('>') {
            skip_deeper(lines, i, indent);
            Y::Opaque
        } else if v.starts_with('{') {
            if !v.ends_with('}') {
                return Err("流式表沒有結束".into());
            }
            Y::Opaque
        } else if v.starts_with('[') {
            Y::List(flow_list(v)?)
        } else {
            let s = scalar(v)?;
            Y::Str(continuation(lines, i, indent, s)?)
        })
    }
    /// 多行純文字（如長說明）：比 indent 深的續行接在後面。
    fn continuation(lines: &[Line], i: &mut usize, indent: usize, mut s: String) -> Result<String, String> {
        while *i < lines.len() && lines[*i].indent > indent {
            if lines[*i].text.starts_with(['!', '&', '*']) {
                return Err("含有標籤或錨點".into());
            }
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(&lines[*i].text);
            *i += 1;
        }
        Ok(s)
    }
    fn map(lines: &[Line], i: &mut usize, indent: usize, top: bool) -> Result<Vec<(String, Y)>, String> {
        let mut out: Vec<(String, Y)> = Vec::new();
        while *i < lines.len() {
            let l = &lines[*i];
            if l.indent < indent {
                break;
            }
            if l.indent > indent {
                return Err("縮排不一致".into());
            }
            if is_list_item(&l.text) {
                return Err("清單出現在不該出現的位置".into());
            }
            let (k, v) = split_key(&l.text).ok_or("看不懂的行")?;
            let key = scalar(&k)?;
            if key.is_empty() {
                return Err("空白的鍵".into());
            }
            let identity = top && IDENTITY.contains(&key.as_str());
            *i += 1;
            let start = *i;
            let parsed = match value(lines, i, indent, &v) {
                Ok(y) => y,
                Err(e) if identity || !top => return Err(e),
                Err(_) => {
                    *i = start;
                    skip_deeper(lines, i, indent);
                    Y::Opaque
                }
            };
            match out.iter_mut().find(|(e, _)| *e == key) {
                // 身份欄位重複代表意思不明確，停止；其他欄位照 YAML 載入器慣例以後者為準。
                Some(_) if identity => return Err(format!("鍵「{key}」重複")),
                Some(slot) => slot.1 = parsed,
                None => out.push((key, parsed)),
            }
        }
        Ok(out)
    }
    fn list(lines: &[Line], i: &mut usize, indent: usize) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        while *i < lines.len() && lines[*i].indent == indent && (lines[*i].text.starts_with("- ") || lines[*i].text == "-") {
            let item = lines[*i].text[1..].trim().to_string();
            *i += 1;
            if item.is_empty() || item.starts_with(['[', '{']) || split_key(&item).is_some() {
                return Err("清單項目不是單純文字".into());
            }
            out.push(scalar(&item)?);
            if *i < lines.len() && lines[*i].indent > indent {
                return Err("清單項目不是單純文字".into());
            }
        }
        Ok(out)
    }
}
