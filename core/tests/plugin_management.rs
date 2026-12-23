//! 2.1.0 任務 6：插件匯入、安裝、更新、停用／啟用與啟動結果。
//! 全部在 MCHUB_DATA_DIR（TEMP）下用手寫假 JAR；不連網、不執行任何 JAR、不開伺服器。
use mc_hub_core::{
    Result, UserError, artifact_tx,
    hub::Hub,
    net::Checksum,
    platform,
    plugins::{self, Client, Target},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// `<MCHUB_DATA_DIR>/插件 管理-<pid>-<n>/<tag>`（中文＋空白路徑）
fn temp(tag: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var_os("MCHUB_DATA_DIR").expect("tests require isolated MCHUB_DATA_DIR"));
    fs::create_dir_all(&base).unwrap();
    assert!(fs::canonicalize(&base).unwrap().starts_with(fs::canonicalize(std::env::temp_dir()).unwrap()));
    let d = base.join(format!("插件 管理-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))).join(tag);
    fs::create_dir_all(&d).unwrap();
    d
}
fn server(tag: &str) -> PathBuf {
    let d = temp(tag);
    fs::create_dir_all(d.join("plugins")).unwrap();
    d
}
fn paper() -> Target {
    Target { minecraft: "1.21.1".into(), platform: "paper".into() }
}

fn write_jar(path: &Path, files: &[(&str, &[u8])]) {
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let common = |b: &mut Vec<u8>| {
            b.extend_from_slice(&20u16.to_le_bytes());
            b.extend_from_slice(&[0; 8]);
            b.extend_from_slice(&crc.sum().to_le_bytes());
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
            b.extend_from_slice(&(name.len() as u16).to_le_bytes());
            b.extend_from_slice(&0u16.to_le_bytes());
        };
        dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        dir.extend_from_slice(&20u16.to_le_bytes());
        common(&mut dir);
        dir.extend_from_slice(&[0; 10]);
        dir.extend_from_slice(&(out.len() as u32).to_le_bytes());
        dir.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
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
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, out).unwrap();
}
/// 只有 plugin.yml 的假插件（沒有任何 class，不能執行）。
fn plugin_jar(path: &Path, name: &str, extra: &str) {
    let yml = format!("name: {name}\nversion: 1.0\nmain: test.{}.Main\n{extra}", name.replace(' ', ""));
    write_jar(path, &[("plugin.yml", yml.as_bytes())]);
}
fn sha256(p: &Path) -> String {
    Sha256::digest(fs::read(p).unwrap()).iter().map(|b| format!("{b:02x}")).collect()
}
fn sha512(p: &Path) -> String {
    sha2::Sha512::digest(fs::read(p).unwrap()).iter().map(|b| format!("{b:02x}")).collect()
}
fn sha1(p: &Path) -> String {
    use sha1::Digest as _;
    sha1::Sha1::digest(fs::read(p).unwrap()).iter().map(|b| format!("{b:02x}")).collect()
}
/// 相對路徑 → 內容雜湊（資料夾記 "dir"）。
fn snapshot(dir: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, at: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = fs::read_dir(at) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                out.insert(format!("{rel}/"), "dir".into());
                walk(root, &p, out);
            } else {
                out.insert(rel, sha256(&p));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}
fn no_download(_: &str, _: &Path, _: &Checksum, _: u64) -> Result<()> {
    panic!("本機匯入與停用／啟用不應下載任何東西")
}
fn read_manifest(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join(artifact_tx::PLUGIN_MANIFEST)).unwrap()).unwrap()
}

#[test]
fn local_import_rechecks_source_and_identity() {
    let dir = server("匯入 伺服器");
    plugin_jar(&dir.join("plugins/Existing.jar"), "Existing Plug", "");
    let src = temp("匯入 來源");

    // 身份撞名（不分大小寫、空白視同底線）：拒絕
    plugin_jar(&src.join("Other.jar"), "existing_plug", "");
    let e = plugins::plan_local(&paper(), &src.join("Other.jar"), &dir).unwrap_err();
    assert!(e.msg.contains("existing_plug"), "{}", e.msg);
    // 檔名只差大小寫：拒絕
    plugin_jar(&src.join("EXISTING.jar"), "Fresh", "");
    let e = plugins::plan_local(&paper(), &src.join("EXISTING.jar"), &dir).unwrap_err();
    assert!(e.msg.contains("Existing.jar"), "{}", e.msg);
    // 模組（fabric.mod.json）、相對路徑、伺服器裡面的檔案：拒絕
    write_jar(&src.join("Mod.jar"), &[("fabric.mod.json", b"{}")]);
    assert!(plugins::plan_local(&paper(), &src.join("Mod.jar"), &dir).is_err());
    assert!(plugins::plan_local(&paper(), Path::new("NewPlug.jar"), &dir).is_err());
    assert!(plugins::plan_local(&paper(), &dir.join("plugins/Existing.jar"), &dir).is_err());
    // 非 Paper 目標：拒絕（前端偽裝 loader 也一樣）
    let spigot = Target { minecraft: "1.21.1".into(), platform: "fabric".into() };
    plugin_jar(&src.join("NewPlug.jar"), "NewPlug", "");
    assert!(plugins::plan_local(&spigot, &src.join("NewPlug.jar"), &dir).is_err());

    // 預覽後來源檔被換：套用拒絕、伺服器零寫入
    let before = snapshot(&dir);
    let plan = plugins::plan_local(&paper(), &src.join("NewPlug.jar"), &dir).unwrap();
    let view = plan.to_json();
    assert_eq!(view["changes"][0]["relative_path"], "plugins/NewPlug.jar");
    assert_eq!(view["changes"][0]["source"], "local");
    assert_eq!(view["notes"]["file"]["identity"], "NewPlug");
    plugin_jar(&src.join("NewPlug.jar"), "NewPlug", "description: swapped\n");
    let e = plugins::apply(&dir, &paper(), &plan, no_download).unwrap_err();
    assert!(e.msg.contains("更換"), "{}", e.msg);
    assert_eq!(snapshot(&dir), before, "來源被換：伺服器資料夾不得有任何寫入");

    // 預覽後有人丟進同身份的 JAR：套用拒絕
    let plan = plugins::plan_local(&paper(), &src.join("NewPlug.jar"), &dir).unwrap();
    plugin_jar(&dir.join("plugins/Sneaky.jar"), "newplug", "");
    assert!(plugins::plan_local(&paper(), &src.join("NewPlug.jar"), &dir).is_err(), "預覽也要擋同身份");
    assert!(plugins::apply(&dir, &paper(), &plan, no_download).is_err());
    assert!(!dir.join("plugins/NewPlug.jar").exists());
    fs::remove_file(dir.join("plugins/Sneaky.jar")).unwrap();

    // 成功：複製（來源不移走）、清單記本機匯入身份、標記第一次開機前要快照
    let src_hash = sha256(&src.join("NewPlug.jar"));
    let plan = plugins::plan_local(&paper(), &src.join("NewPlug.jar"), &dir).unwrap();
    let r = plugins::apply(&dir, &paper(), &plan, no_download).unwrap();
    assert!(r["backup"].as_str().unwrap().starts_with(artifact_tx::BACKUPS));
    assert_eq!(sha256(&dir.join("plugins/NewPlug.jar")), src_hash);
    assert_eq!(sha256(&src.join("NewPlug.jar")), src_hash, "來源檔要留在原地、內容不變");
    let m = read_manifest(&dir);
    assert_eq!(m["needs_start_checkpoint"], true);
    assert_eq!(m["imported"][0]["filename"], "NewPlug.jar");
    assert_eq!(m["imported"][0]["identity"], "NewPlug");
    assert_eq!(m["managed"], json!([]), "本機匯入不配對任何 Modrinth 專案");
    // 再匯入一次同一檔：拒絕
    assert!(plugins::plan_local(&paper(), &src.join("NewPlug.jar"), &dir).is_err());
}

/// 任務 5 預告：遠端插件在預覽時拿不到 JAR，下載完、換檔前要整批核對身份；撞到既有插件就整批停止。
/// 假下載給的是檢查碼與大小都正確的 JAR，所以擋下它的是身份核對，不是雜湊。
#[test]
fn downloaded_jar_identity_is_checked_before_swap() {
    let dir = server("下載 核對");
    plugin_jar(&dir.join("plugins/Hand.jar"), "Perms", "");
    let made = temp("下載 樣本").join("perms-2.0.jar");
    plugin_jar(&made, "perms", "");
    let bytes = fs::read(&made).unwrap();
    let v = json!({"id":"Ver00001","project_id":"Perm0002","name":"v","version_number":"2.0","version_type":"release","status":"listed",
        "date_published":"2026-01-01T00:00:00Z","game_versions":["1.21.1"],"loaders":["paper"],"dependencies":[],
        "files":[{"filename":"perms-2.0.jar","url":"https://cdn.modrinth.com/data/Perm0002/versions/Ver00001/perms-2.0.jar","primary":true,"size":bytes.len(),"hashes":{"sha1":sha1(&made),"sha512":sha512(&made)}}]});
    let mut fixtures: HashMap<String, Value> = HashMap::new();
    fixtures.insert("/project/Perm0002".into(), json!({"id":"Perm0002","title":"Perms","project_type":"plugin","server_side":"required"}));
    fixtures.insert("/project/Perm0002/version".into(), json!([v]));
    let mut c = Client::new(move |url: &str| {
        let key = url.strip_prefix("https://api.modrinth.com/v2").unwrap().split('?').next().unwrap();
        fixtures.get(key).cloned().ok_or_else(|| UserError::new(format!("missing fixture {url}")))
    });
    let plan = c.plan_install(&paper(), "Perm0002", &dir).unwrap();
    let before = snapshot(&dir);
    let e = plugins::apply(&dir, &paper(), &plan, |_, p, _, _| {
        fs::write(p, &bytes).unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(e.msg.contains("perms") && e.msg.contains("Hand.jar"), "{}", e.msg);
    let after = snapshot(&dir);
    let changed: Vec<_> = after.keys().filter(|k| !k.starts_with(artifact_tx::BACKUPS) && k.as_str() != artifact_tx::JOURNAL && before.get(*k) != after.get(*k)).collect();
    assert!(changed.is_empty(), "換檔前停止：{changed:?}");
    assert!(!dir.join("plugins/perms-2.0.jar").exists());
    artifact_tx::ensure_safe(&dir).unwrap();

    // 同一個下載若身份不撞，換檔後清單補上描述檔身份（預覽時是 null）
    fs::remove_file(dir.join("plugins/Hand.jar")).unwrap();
    let plan = c.plan_install(&paper(), "Perm0002", &dir).unwrap();
    plugins::apply(&dir, &paper(), &plan, |_, p, _, _| {
        fs::write(p, &bytes).unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(read_manifest(&dir)["managed"][0]["identity"], "perms");
}

/// 啟用（從停用區移回）也要重查身份：停用期間可能有人放進同名插件。
#[test]
fn enable_rechecks_identity_against_active_plugins() {
    let dir = server("啟用 身份");
    plugin_jar(&dir.join("plugins/A.jar"), "Alpha", "");
    let plan = plugins::plan_action(&paper(), &dir, "file:A.jar", "disable").unwrap();
    plugins::apply(&dir, &paper(), &plan, no_download).unwrap();
    // 停用期間放進另一個同身份的 JAR：啟用要擋
    plugin_jar(&dir.join("plugins/A2.jar"), "ALPHA", "");
    let e = plugins::plan_action(&paper(), &dir, "file:A.jar", "enable").unwrap_err();
    assert!(e.msg.to_lowercase().contains("alpha"), "{}", e.msg);
    assert!(dir.join(artifact_tx::DISABLED_PLUGINS).join("A.jar").is_file());
}

#[test]
fn unknown_plugins_are_listed_but_not_auto_updated() {
    let dir = server("來源 不明");
    // 來源不明：描述檔名稱剛好和 Modrinth 上某專案的標題一樣，也不能被套上專案編號
    plugin_jar(&dir.join("plugins/Mystery.jar"), "Perms", "");
    plugin_jar(&dir.join("plugins/Managed.jar"), "Managed", "");
    let entry = json!({"source":"modrinth","project_id":"Mng00001","version_id":"MngV0001","version_number":"1.0","title":"Managed","date_published":"2026-01-01T00:00:00Z",
        "filename":"Managed.jar","sha1":sha1(&dir.join("plugins/Managed.jar")),"size":fs::metadata(dir.join("plugins/Managed.jar")).unwrap().len(),"identity":"Managed","enabled":true,"dependency":false,"dependencies":[]});
    fs::write(dir.join(artifact_tx::PLUGIN_MANIFEST), serde_json::to_vec_pretty(&json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":[entry],"needs_start_checkpoint":false})).unwrap()).unwrap();

    let list = plugins::list_installed(&dir).unwrap();
    let unknown = list["unknown"].as_array().unwrap();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0]["filename"], "Mystery.jar");
    assert_eq!(unknown[0]["identity"], "Perms");
    assert!(unknown[0]["project_id"].is_null(), "來源不明不套專案編號");
    assert_eq!(unknown[0]["id"], "file:Mystery.jar");
    let auto_update_allowed = unknown[0]["auto_update"].as_bool().unwrap();
    assert!(!auto_update_allowed);
    assert_eq!(list["managed"][0]["id"], "Mng00001");
    assert_eq!(list["managed"][0]["auto_update"], true);

    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    let newer = json!({"id":"MngV0002","project_id":"Mng00001","name":"v2","version_number":"2.0","version_type":"release","status":"listed",
        "date_published":"2026-06-01T00:00:00Z","game_versions":["1.21.1"],"loaders":["paper"],"dependencies":[],
        "files":[{"filename":"managed-2.0.jar","url":"https://cdn.modrinth.com/data/Mng00001/versions/MngV0002/managed-2.0.jar","primary":true,"size":5,"hashes":{"sha1":"1".repeat(40)}}]});
    let mut fixtures: HashMap<String, Value> = HashMap::new();
    fixtures.insert("/project/Mng00001".into(), json!({"id":"Mng00001","title":"Managed","project_type":"plugin"}));
    fixtures.insert("/project/Mng00001/version".into(), json!([newer]));
    fixtures.insert("/project/Perm0002".into(), json!({"id":"Perm0002","title":"Perms","project_type":"plugin"}));
    let mut c = Client::new(move |url: &str| {
        log.lock().unwrap().push(url.to_string());
        let key = url.strip_prefix("https://api.modrinth.com/v2").unwrap().split('?').next().unwrap();
        fixtures.get(key).cloned().ok_or_else(|| UserError::new(format!("missing fixture {url}")))
    });
    let updates = c.check_updates(&paper(), &dir).unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["project_id"], "Mng00001");
    assert_eq!(updates[0]["version_number"], "2.0");
    assert!(seen.lock().unwrap().iter().all(|u| !u.contains("Perm0002")), "來源不明的插件不查更新");
    for id in ["file:Mystery.jar", "Perm0002"] {
        let e = c.plan_updates(&paper(), &[id.to_string()], &dir).unwrap_err();
        assert!(e.msg.contains("只能更新"), "{}", e.msg);
    }
}

#[test]
fn disable_preserves_data_and_blocks_required_dependents() {
    let dir = server("停用 相依");
    plugin_jar(&dir.join("plugins/Base.jar"), "BaseLib", "");
    plugin_jar(&dir.join("plugins/Addon.jar"), "Addon", "depend: [BaseLib]\n");
    plugin_jar(&dir.join("plugins/Soft.jar"), "Soft", "softdepend: [Addon]\n");
    fs::create_dir_all(dir.join("plugins/BaseLib")).unwrap();
    fs::write(dir.join("plugins/BaseLib/config.yml"), "keep: true\n").unwrap();
    fs::create_dir_all(dir.join("plugins/Addon")).unwrap();
    fs::write(dir.join("plugins/Addon/data.db"), "rows").unwrap();
    // 平台管理的必要相依：Mng0000A 需要 Mng0000B
    plugin_jar(&dir.join("plugins/A.jar"), "ManagedA", "");
    plugin_jar(&dir.join("plugins/B.jar"), "ManagedB", "");
    let e = |id: &str, file: &str, ident: &str, deps: Value| json!({"source":"modrinth","project_id":id,"version_id":format!("{id}V"),"version_number":"1.0","title":format!("Title {ident}"),
        "date_published":"2026-01-01T00:00:00Z","filename":file,"sha1":sha1(&dir.join("plugins").join(file)),"size":fs::metadata(dir.join("plugins").join(file)).unwrap().len(),
        "identity":ident,"enabled":true,"dependency":false,"dependencies":deps});
    let manifest = json!({"schema":1,"minecraft":"1.21.1","platform":"paper","needs_start_checkpoint":false,"managed":[
        e("Mng0000A","A.jar","ManagedA",json!([{"project_id":"Mng0000B","version_id":null,"file_name":null,"dependency_type":"required"}])),
        e("Mng0000B","B.jar","ManagedB",json!([]))]});
    fs::write(dir.join(artifact_tx::PLUGIN_MANIFEST), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    let data = |d: &Path| snapshot(d).into_iter().filter(|(k, _)| k.starts_with("plugins/") && !k.ends_with(".jar")).collect::<BTreeMap<_, _>>();
    let data_before = data(&dir);

    // 被必要相依的不能直接停用（描述檔 depend 與平台清單兩種來源都算）；軟相依不擋
    let err = plugins::plan_action(&paper(), &dir, "file:Base.jar", "disable").unwrap_err();
    assert!(err.msg.contains("Addon"), "{}", err.msg);
    let err = plugins::plan_action(&paper(), &dir, "Mng0000B", "disable").unwrap_err();
    assert!(err.msg.contains("Title ManagedA"), "{}", err.msg);
    assert!(plugins::plan_action(&paper(), &dir, "file:Base.jar", "delete").is_err(), "只有 disable／enable");

    // 停用 Addon：JAR 移到停用區，資料夾原地保留；Soft 只是軟相依
    let plan = plugins::plan_action(&paper(), &dir, "file:Addon.jar", "disable").unwrap();
    assert_eq!(plan.to_json()["changes"][0]["operation"], "park");
    plugins::apply(&dir, &paper(), &plan, no_download).unwrap();
    assert!(!dir.join("plugins/Addon.jar").exists());
    assert!(dir.join(artifact_tx::DISABLED_PLUGINS).join("Addon.jar").is_file());
    let list = plugins::list_installed(&dir).unwrap();
    assert!(list["disabled"].as_array().unwrap().iter().any(|d| d["filename"] == "Addon.jar" && d["id"] == "file:Addon.jar"));
    // 依賴者停用後，BaseLib 就能停用
    plugins::apply(&dir, &paper(), &plugins::plan_action(&paper(), &dir, "file:Base.jar", "disable").unwrap(), no_download).unwrap();
    // 啟用 Addon 也要重查相依：BaseLib 停用中 → 擋
    let err = plugins::plan_action(&paper(), &dir, "file:Addon.jar", "enable").unwrap_err();
    assert!(err.msg.contains("BaseLib"), "{}", err.msg);
    plugins::apply(&dir, &paper(), &plugins::plan_action(&paper(), &dir, "file:Base.jar", "enable").unwrap(), no_download).unwrap();
    plugins::apply(&dir, &paper(), &plugins::plan_action(&paper(), &dir, "file:Addon.jar", "enable").unwrap(), no_download).unwrap();
    assert!(dir.join("plugins/Addon.jar").is_file() && dir.join("plugins/Base.jar").is_file());

    // 平台管理的：先停 A 再停 B；清單同步 enabled；啟用 A 要等 B 先啟用
    plugins::apply(&dir, &paper(), &plugins::plan_action(&paper(), &dir, "Mng0000A", "disable").unwrap(), no_download).unwrap();
    assert_eq!(read_manifest(&dir)["managed"][0]["enabled"], false);
    plugins::apply(&dir, &paper(), &plugins::plan_action(&paper(), &dir, "Mng0000B", "disable").unwrap(), no_download).unwrap();
    let err = plugins::plan_action(&paper(), &dir, "Mng0000A", "enable").unwrap_err();
    assert!(err.msg.contains("Title ManagedB"), "{}", err.msg);
    plugins::apply(&dir, &paper(), &plugins::plan_action(&paper(), &dir, "Mng0000B", "enable").unwrap(), no_download).unwrap();
    plugins::apply(&dir, &paper(), &plugins::plan_action(&paper(), &dir, "Mng0000A", "enable").unwrap(), no_download).unwrap();
    let m = read_manifest(&dir);
    assert!(m["managed"].as_array().unwrap().iter().all(|e| e["enabled"] == true));
    assert_eq!(m["needs_start_checkpoint"], false, "停用／啟用不是新插件或更新，不強制開機前快照");

    assert_eq!(data(&dir), data_before, "停用／啟用全程不碰插件資料");
}

#[test]
fn post_start_failure_does_not_autorevert_data() {
    let dir = server("首啟 失敗");
    fs::create_dir_all(dir.join("world")).unwrap();
    fs::write(dir.join("world/level.dat"), "world").unwrap();
    fs::write(dir.join("server.properties"), "server-port=25599\n").unwrap();
    fs::write(dir.join("bukkit.yml"), "settings: {}\n").unwrap();
    fs::create_dir_all(dir.join("config")).unwrap();
    fs::write(dir.join("config/paper-global.yml"), "x: 1\n").unwrap();
    plugin_jar(&dir.join("plugins/Good.jar"), "Good", "");
    fs::create_dir_all(dir.join("plugins/Good")).unwrap();
    fs::write(dir.join("plugins/Good/config.yml"), "good: 1\n").unwrap();
    assert!(!plugins::needs_checkpoint(&dir).unwrap(), "沒有平台清單：不需要快照");

    let src = temp("首啟 來源");
    plugin_jar(&src.join("NewPlug.jar"), "NewPlug", "");
    plugins::apply(&dir, &paper(), &plugins::plan_local(&paper(), &src.join("NewPlug.jar"), &dir).unwrap(), no_download).unwrap();
    assert!(plugins::needs_checkpoint(&dir).unwrap());

    // 開機前（停服）快照：本機 plugins 整個資料夾＋設定；外部資料庫明列不涵蓋；之後不重複建立
    let pending = plugins::load_report(&dir, &[], false).unwrap();
    assert_eq!(pending["state"], "pending_restart");
    let cp = plugins::start_checkpoint(&dir).unwrap().expect("第一次開機前要建立快照");
    let cp_dir = dir.join(cp["path"].as_str().unwrap());
    assert!(cp["path"].as_str().unwrap().starts_with(&format!("{}/checkpoint-", artifact_tx::BACKUPS)));
    assert_eq!(fs::read_to_string(cp_dir.join("plugins/Good/config.yml")).unwrap(), "good: 1\n");
    assert!(cp_dir.join("plugins/NewPlug.jar").is_file());
    assert!(cp_dir.join("server.properties").is_file() && cp_dir.join("bukkit.yml").is_file() && cp_dir.join("config/paper-global.yml").is_file());
    assert!(!cp_dir.join("world").exists(), "世界不在插件資料快照內（另有世界備份）");
    let uncovered = cp["uncovered"].to_string();
    assert!(uncovered.contains("外部資料庫"), "{uncovered}");
    assert!(!plugins::needs_checkpoint(&dir).unwrap());
    assert!(plugins::start_checkpoint(&dir).unwrap().is_none(), "沒有新變更就不重複快照");

    // 這次開機：Ready，但 NewPlug 啟用失敗；插件已經寫了資料
    fs::create_dir_all(dir.join("plugins/NewPlug")).unwrap();
    fs::write(dir.join("plugins/NewPlug/data.yml"), "migrated: true\n").unwrap();
    let before = snapshot(&dir);
    let lines: Vec<String> = [
        "» 平台：開機中…（java -jar paper.jar nogui）",
        "[12:00:00 INFO]: [Good] Enabling Good v1.0",
        "[12:00:00 INFO]: [NewPlug] Enabling NewPlug v1.0",
        "[12:00:01 ERROR]: Error occurred while enabling NewPlug v1.0 (Is it up to date?)",
        "[12:00:02 INFO]: Done (3.104s)! For help, type \"help\"",
    ]
    .map(String::from)
    .to_vec();
    let r = plugins::load_report(&dir, &lines, true).unwrap();
    assert_eq!(r["state"], "ready");
    let row = |f: &str| r["plugins"].as_array().unwrap().iter().find(|p| p["filename"] == f).cloned().unwrap();
    assert_eq!(row("NewPlug.jar")["load"], "failed");
    assert!(row("NewPlug.jar")["detail"].as_str().unwrap().contains("Error occurred while enabling NewPlug"));
    assert_eq!(row("Good.jar")["load"], "loaded");
    assert!(r["note"].as_str().unwrap().contains("Ready"), "要說明 Ready 不等於每個插件都載入成功");
    // 兩種復原分開說明：檔案（換檔備份）與資料（開機前快照，不自動、不含外部資料庫）
    let files = r["recovery"]["files"].as_str().unwrap();
    let data = r["recovery"]["data"].as_str().unwrap();
    assert!(files.contains(artifact_tx::BACKUPS) && files.contains("不會"), "{files}");
    assert!(data.contains(cp["path"].as_str().unwrap()) && data.contains("外部資料庫") && data.contains("不會自動"), "{data}");
    assert_ne!(files, data);
    // 不自動降版、不改資料、不開新交易、不動世界
    assert_eq!(snapshot(&dir), before);
    artifact_tx::ensure_safe(&dir).unwrap();

    // 沒看到任何訊息 → 不能確認；JAR 載入失敗、啟動中自己停用 → 失敗；關機時的 Disabling 不算
    plugin_jar(&dir.join("plugins/Quiet.jar"), "Quiet", "");
    plugin_jar(&dir.join("plugins/Broken.jar"), "Broken", "");
    plugin_jar(&dir.join("plugins/Quitter.jar"), "Quitter", "");
    let lines: Vec<String> = [
        "» 平台：開機中…（java -jar paper.jar nogui）",
        "[12:00:00 ERROR]: Could not load plugin 'Broken.jar' in folder 'plugins'",
        "[12:00:00 INFO]: [Good] Enabling Good v1.0",
        "[12:00:00 INFO]: [NewPlug] Enabling NewPlug v1.0",
        "[12:00:00 INFO]: [Quitter] Enabling Quitter v1.0",
        "[12:00:00 INFO]: [Quitter] Disabling Quitter v1.0",
        "[12:00:02 INFO]: Done (3.104s)! For help, type \"help\"",
        "[12:30:00 INFO]: Stopping server",
        "[12:30:00 INFO]: [Good] Disabling Good v1.0",
    ]
    .map(String::from)
    .to_vec();
    let r = plugins::load_report(&dir, &lines, false).unwrap();
    let row = |f: &str| r["plugins"].as_array().unwrap().iter().find(|p| p["filename"] == f).cloned().unwrap();
    assert_eq!(row("Quiet.jar")["load"], "unconfirmed");
    assert_eq!(row("Broken.jar")["load"], "failed");
    assert_eq!(row("Quitter.jar")["load"], "failed");
    assert_eq!(row("Good.jar")["load"], "loaded");
    assert_eq!(row("NewPlug.jar")["load"], "loaded");
    // 這次開機之後又換過檔：舊結果不算數
    let mut later = lines.clone();
    later.push("» 平台：已完成 1 個檔案變更，舊檔保留在 .mchub-artifact-backups/x。".into());
    assert_eq!(plugins::load_report(&dir, &later, false).unwrap()["state"], "pending_restart");
}

#[test]
fn disable_still_works_after_server_upgrade_and_reports_unchecked_dependents() {
    let dir = server("升級 後 停用");
    plugin_jar(&dir.join("plugins/A.jar"), "ManagedA", "");
    write_jar(&dir.join("plugins/Broken.jar"), &[("plugin.yml", b"\xff\xfe broken")]);
    let e = json!({"source":"modrinth","project_id":"Mng0000A","version_id":"Mng0000AV","version_number":"1.0","title":"Title A","date_published":"2026-01-01T00:00:00Z",
        "filename":"A.jar","sha1":sha1(&dir.join("plugins/A.jar")),"size":fs::metadata(dir.join("plugins/A.jar")).unwrap().len(),"identity":"ManagedA","enabled":true,"dependency":false,"dependencies":[]});
    fs::write(dir.join(artifact_tx::PLUGIN_MANIFEST), serde_json::to_vec(&json!({"schema":1,"minecraft":"1.21.1","platform":"paper","needs_start_checkpoint":false,"managed":[e]})).unwrap()).unwrap();
    // 伺服器升級到 1.21.4：安裝／匯入／啟用要先人工確認，但壞掉的插件仍要能停用
    let upgraded = Target { minecraft: "1.21.4".into(), platform: "paper".into() };
    let src = temp("升級 來源");
    plugin_jar(&src.join("New.jar"), "New", "");
    assert!(plugins::plan_local(&upgraded, &src.join("New.jar"), &dir).unwrap_err().msg.contains("人工確認"));
    let plan = plugins::plan_action(&upgraded, &dir, "Mng0000A", "disable").unwrap();
    let warning = plan.to_json()["notes"]["warning"].as_str().unwrap().to_string();
    assert!(warning.contains("Broken.jar"), "讀不到描述檔的插件要明講無法確認相依：{warning}");
    assert!(warning.contains("版本"), "{warning}");
    plugins::apply(&dir, &upgraded, &plan, no_download).unwrap();
    assert!(dir.join(artifact_tx::DISABLED_PLUGINS).join("A.jar").is_file());
    let m = read_manifest(&dir);
    assert_eq!((m["minecraft"].as_str(), m["managed"][0]["enabled"].as_bool()), (Some("1.21.1"), Some(false)), "只停用，不偷偷改紀錄裡的版本");
    assert!(plugins::plan_action(&upgraded, &dir, "Mng0000A", "enable").unwrap_err().msg.contains("人工確認"));
    // 停用區的同名檔被換過：不再算成平台管理的那個專案
    fs::write(dir.join(artifact_tx::DISABLED_PLUGINS).join("A.jar"), fs::read(dir.join("plugins/Broken.jar")).unwrap()).unwrap();
    let list = plugins::list_installed(&dir).unwrap();
    let d = list["disabled"].as_array().unwrap().iter().find(|d| d["filename"] == "A.jar").unwrap().clone();
    assert_eq!((d["id"].as_str(), d["managed"].as_bool()), (Some("file:A.jar"), Some(false)));
    // 網路位置不能直接匯入（`\\server\share` 只有 Windows 會當成網路位置；Mac 上只是怪檔名）
    #[cfg(windows)]
    {
        let e = plugins::plan_local(&paper(), Path::new(r"\\server\share\X.jar"), &dir).unwrap_err();
        assert!(e.msg.contains("網路位置"), "{}", e.msg);
    }
}

#[test]
fn load_report_handles_rotated_console_and_other_failure_lines() {
    let dir = server("載入 訊息");
    for n in ["Remapped", "Early", "Spaced", "Fine"] {
        plugin_jar(&dir.join(format!("plugins/{n}.jar")), n, "");
    }
    // 開著，但平台的開機訊息已被主控台緩衝擠掉：不能說成「尚未開機」
    let r = plugins::load_report(&dir, &["[12:00:00 INFO]: [Fine] Enabling Fine v1.0".to_string()], true).unwrap();
    assert_eq!(r["state"], "log_rotated");
    assert!(r["plugins"].as_array().unwrap().iter().all(|p| p["load"] == "unconfirmed"));
    let lines: Vec<String> = [
        "» 平台：開機中…（java -jar paper.jar nogui）",
        "[12:00:00 ERROR]: Could not load 'plugins/.paper-remapped/Remapped.jar' in folder 'plugins/.paper-remapped'",
        "[12:00:00 ERROR]: Error occurred (in the plugin loader) while initializing Early v2.0 (Is it up to date?)",
        "[12:00:00 INFO]: [Spaced] Enabling Spaced v1.0 beta 3",
        "[12:00:00 INFO]: [Fine] Enabling Fine v1.0",
        "[12:00:02 INFO]: Done (3.104s)! For help, type \"help\"",
    ]
    .map(String::from)
    .to_vec();
    let r = plugins::load_report(&dir, &lines, true).unwrap();
    let row = |f: &str| r["plugins"].as_array().unwrap().iter().find(|p| p["filename"] == f).unwrap()["load"].clone();
    assert_eq!((row("Remapped.jar"), row("Early.jar"), row("Spaced.jar"), row("Fine.jar")), (json!("failed"), json!("failed"), json!("loaded"), json!("loaded")));
}

// ---- Hub 層：代號綁伺服器、用一次、前端偽裝與只登記 ----
fn paper_jar(mc: &str) -> Vec<u8> {
    let p = std::env::temp_dir().join(format!("mchub-paperjar-{}-{}.zip", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let list = format!("{}\t{mc}\t{mc}/paper-{mc}.jar\n", "3".repeat(64));
    let version = format!("{{\"id\":\"{mc}\",\"name\":\"{mc}\",\"java_version\":21,\"stable\":true}}");
    write_jar(&p, &[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: io.papermc.paperclip.Main\r\n\r\n"), ("META-INF/versions.list", list.as_bytes()), ("version.json", version.as_bytes())]);
    let b = fs::read(&p).unwrap();
    let _ = fs::remove_file(p);
    b
}
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}
fn paper_server(tag: &str, jar: Vec<u8>, script: bool) -> PathBuf {
    let d = server(tag);
    fs::write(d.join("paper.jar"), jar).unwrap();
    if script {
        fs::write(d.join(platform::start_script_name(platform::OS)), "java -Xmx2G -jar paper.jar nogui\n").unwrap();
    }
    fs::write(d.join("server.properties"), format!("server-port={}\n", free_port())).unwrap();
    d
}
fn wait_idle(h: &Arc<Hub>, id: &Value) -> Value {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let st = h.call("/api/state", &json!({}));
        let s = st["servers"].as_array().unwrap().iter().find(|s| s["id"] == *id).cloned().unwrap();
        if s["maintenance"]["busy"] != true {
            return s["maintenance"].clone();
        }
        assert!(Instant::now() < until, "背景換檔沒有結束");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn plugin_tokens_are_bound_to_server_and_single_use() {
    let h = Hub::new(&temp("hub 資料")).unwrap();
    let a = paper_server("服 A", paper_jar("1.21.1"), true);
    let b = paper_server("服 B", paper_jar("1.21.1"), true);
    let ida = h.call("/api/add", &json!({"dir":a}))["id"].clone();
    let idb = h.call("/api/add", &json!({"dir":b}))["id"].clone();
    assert!(ida.is_string() && idb.is_string());
    let src = temp("hub 來源");
    plugin_jar(&src.join("NewPlug.jar"), "NewPlug", "");
    let body = |id: &Value| json!({"id":id,"source_path":src.join("NewPlug.jar")});

    let p = h.call("/api/plugins/import-plan", &body(&ida));
    assert!(p["error"].is_null(), "{p}");
    assert_eq!(p["target"]["platform"], "paper");
    assert_eq!(p["target"]["minecraft"], "1.21.1");
    let token = p["token"].as_str().unwrap().to_string();
    assert!(h.call("/api/plugins/apply", &json!({"id":ida,"token":token})).get("error").is_some(), "沒有 confirm 不套用");
    // 跨伺服器：拒絕，而且這個代號被試過一次就作廢
    let p = h.call("/api/plugins/import-plan", &body(&ida));
    let token = p["token"].as_str().unwrap().to_string();
    assert!(h.call("/api/plugins/apply", &json!({"id":idb,"token":token,"confirm":true}))["error"].is_string());
    assert!(h.call("/api/plugins/apply", &json!({"id":ida,"token":token,"confirm":true}))["error"].is_string());
    assert!(!b.join("plugins/NewPlug.jar").exists() && !a.join("plugins/NewPlug.jar").exists());
    // 正常套用；同一代號第二次：拒絕
    let token = h.call("/api/plugins/import-plan", &body(&ida))["token"].as_str().unwrap().to_string();
    let r = h.call("/api/plugins/apply", &json!({"id":ida,"token":token,"confirm":true}));
    assert_eq!(r["ok"], true, "{r}");
    let done = wait_idle(&h, &ida);
    assert_eq!(done["ok"], true, "{done}");
    assert!(a.join("plugins/NewPlug.jar").is_file());
    assert!(h.call("/api/plugins/apply", &json!({"id":ida,"token":token,"confirm":true}))["error"].is_string());
    // 清單：讀的是實際伺服器，含載入狀態與待重開
    let list = h.call("/api/plugins/list", &json!({"id":ida}));
    assert_eq!(list["load"]["state"], "pending_restart", "{list}");
    assert_eq!(list["inventory_only"], false);
}

#[test]
fn spoofed_loader_and_non_paper_servers_are_rejected() {
    let h = Hub::new(&temp("hub 偽裝")).unwrap();
    let a = paper_server("紙", paper_jar("1.21.1"), true);
    let ida = h.call("/api/add", &json!({"dir":a}))["id"].clone();
    let src = temp("偽裝 來源");
    plugin_jar(&src.join("NewPlug.jar"), "NewPlug", "");
    for spoof in [json!({"platform":"spigot"}), json!({"loader":"fabric"}), json!({"minecraft":"1.20.4"})] {
        let mut body = json!({"id":ida,"source_path":src.join("NewPlug.jar")});
        body.as_object_mut().unwrap().extend(spoof.as_object().unwrap().clone());
        let r = h.call("/api/plugins/import-plan", &body);
        assert!(r["error"].as_str().is_some_and(|e| e.contains("不同")), "{spoof}: {r}");
    }
    // 原版伺服器：就算畫面說是 paper 也不行
    let v = server("原版");
    let list = format!("{}\t1.21.1\t1.21.1/server-1.21.1.jar\n", "b".repeat(64));
    write_jar(&v.join("server.jar"), &[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: net.minecraft.bundler.Main\r\n\r\n"), ("META-INF/versions.list", list.as_bytes()), ("version.json", br#"{"id":"1.21.1","java_version":21}"#)]);
    fs::write(v.join(platform::start_script_name(platform::OS)), "java -jar server.jar nogui\n").unwrap();
    fs::write(v.join("server.properties"), format!("server-port={}\n", free_port())).unwrap();
    let idv = h.call("/api/add", &json!({"dir":v}))["id"].clone();
    assert!(idv.is_string());
    for path in ["/api/plugins/import-plan", "/api/plugins/list", "/api/plugins/action-plan"] {
        let r = h.call(path, &json!({"id":idv,"platform":"paper","minecraft":"1.21.1","source_path":src.join("NewPlug.jar"),"plugin_id":"file:x.jar","action":"disable"}));
        assert!(r["error"].as_str().is_some_and(|e| e.contains("Paper")), "{path}: {r}");
    }
    assert!(!v.join("plugins/NewPlug.jar").exists());
}

#[test]
fn inventory_only_rejects_every_plugin_write() {
    let h = Hub::new(&temp("hub 只登記")).unwrap();
    // 沒有啟動檔 → 只登記盤點
    let d = paper_server("只登記", paper_jar("1.21.1"), false);
    plugin_jar(&d.join("plugins/Here.jar"), "Here", "");
    let r = h.call("/api/add", &json!({"dir":d}));
    let id = r["id"].clone();
    assert_eq!(r["mode"], "inventory_only", "{r}");
    let before = snapshot(&d);
    let src = temp("只登記 來源");
    plugin_jar(&src.join("NewPlug.jar"), "NewPlug", "");
    let calls = [
        ("/api/plugins/plan", json!({"id":id,"project_id":"Perm0002"})),
        ("/api/plugins/update-plan", json!({"id":id,"projects":["Perm0002"]})),
        ("/api/plugins/import-plan", json!({"id":id,"source_path":src.join("NewPlug.jar")})),
        ("/api/plugins/action-plan", json!({"id":id,"plugin_id":"file:Here.jar","action":"disable"})),
        ("/api/plugins/apply", json!({"id":id,"token":"x","confirm":true})),
    ];
    for (path, body) in calls {
        let r = h.call(path, &body);
        assert!(r["error"].as_str().is_some_and(|e| e.contains("只登記")), "{path}: {r}");
    }
    // 讀清單可以（盤點），但會標示只登記
    let list = h.call("/api/plugins/list", &json!({"id":id}));
    assert_eq!(list["inventory_only"], true, "{list}");
    assert_eq!(list["unknown"][0]["filename"], "Here.jar");
    assert_eq!(snapshot(&d), before, "只登記：零寫入");
}
