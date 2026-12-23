//! 任務 4：插件與語音設定的小型檔案交易（artifact_tx）。全部離線、只用 MCHUB_DATA_DIR 底下的暫存資料夾。
use mc_hub_core::{
    Result, UserError,
    artifact_tx::{self, PlanStore, Scope},
    net::Checksum,
    server::Server,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn temp(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let base = std::env::var_os("MCHUB_DATA_DIR").expect("tests require isolated MCHUB_DATA_DIR");
    let dir = PathBuf::from(base).join(format!(
        "artifact-{tag}-{}-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}
fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}
fn sha1(b: &[u8]) -> String {
    use sha1::Sha1;
    Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}
fn sha512(b: &[u8]) -> String {
    sha2::Sha512::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}
/// 測試伺服器：plugins/a.jar、plugins/b.jar、一個未管理的 Other.jar 與既有清單。
fn server(tag: &str) -> (PathBuf, PathBuf) {
    let root = temp(tag);
    let srv = root.join("srv 中文");
    fs::create_dir_all(srv.join("plugins/WorldEdit")).unwrap();
    fs::write(srv.join("plugins/a.jar"), b"old-a").unwrap();
    fs::write(srv.join("plugins/b.jar"), b"old-b").unwrap();
    fs::write(srv.join("plugins/Other.jar"), b"unmanaged").unwrap();
    fs::write(srv.join("plugins/WorldEdit/config.yml"), b"keep: true\n").unwrap();
    fs::write(srv.join(".mchub-plugins.json"), manifest(1).to_string()).unwrap();
    fs::write(srv.join("server.properties"), b"server-port=25565\n").unwrap();
    (root, srv)
}
fn manifest(n: u64) -> Value {
    json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":[],"rev":n})
}
fn local(root: &Path, name: &str, data: &[u8]) -> Value {
    let p = root.join(name);
    fs::write(&p, data).unwrap();
    json!({"kind":"local","path":p.to_string_lossy(),"sha256":sha(data),"size":data.len()})
}
fn replace(rel: &str, before: Option<&[u8]>, payload: Value) -> Value {
    json!({"relative_path":rel,"expected_before_sha256":before.map(sha),"operation":"replace","payload":payload})
}
/// 整個資料夾的「相對路徑 → 內容」；exclude_tx 為真時略過交易紀錄與備份，用來比對使用者檔案。
fn snapshot(dir: &Path, exclude_tx: bool) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, at: &Path, out: &mut BTreeMap<String, Vec<u8>>, exclude_tx: bool) {
        for e in fs::read_dir(at).unwrap() {
            let e = e.unwrap();
            let rel = e.path().strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if exclude_tx && (rel.starts_with(".mchub-artifact-backups") || rel == ".mchub-artifact-transaction.json") {
                continue;
            }
            if e.file_type().unwrap().is_dir() {
                out.insert(format!("{rel}/"), vec![]);
                walk(base, &e.path(), out, exclude_tx);
            } else {
                out.insert(rel, fs::read(e.path()).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out, exclude_tx);
    out
}
fn no_download(_: &str, _: &Path, _: &Checksum, _: u64) -> Result<()> {
    panic!("this plan must not download")
}
fn journal(srv: &Path) -> Value {
    serde_json::from_slice(&fs::read(srv.join(".mchub-artifact-transaction.json")).unwrap()).unwrap()
}
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap().status.success();
    assert!(ok, "mklink /J failed");
}
#[cfg(unix)]
fn junction(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn changed_base_or_retargeted_root_rejects_apply() {
    let (root, srv) = server("base");
    let changes = [replace("plugins/a.jar", Some(b"old-a"), local(&root, "new-a.jar", b"new-a"))];

    // 預覽後 JAR 被手動換掉：拒絕且零變動
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    fs::write(srv.join("plugins/a.jar"), b"hand-edited").unwrap();
    let before = snapshot(&srv, false);
    assert!(artifact_tx::apply(&srv, &plan, no_download).is_err());
    assert_eq!(snapshot(&srv, false), before);
    fs::write(srv.join("plugins/a.jar"), b"old-a").unwrap();

    // 預覽後清單被改：拒絕
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    fs::write(srv.join(".mchub-plugins.json"), manifest(9).to_string()).unwrap();
    let before = snapshot(&srv, false);
    assert!(artifact_tx::apply(&srv, &plan, no_download).is_err());
    assert_eq!(snapshot(&srv, false), before);
    fs::write(srv.join(".mchub-plugins.json"), manifest(1).to_string()).unwrap();

    // 預覽後多了一個新 JAR（插件集合變了，相依判斷已過期）：拒絕
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    fs::write(srv.join("plugins/late.jar"), b"late").unwrap();
    let before = snapshot(&srv, false);
    assert!(artifact_tx::apply(&srv, &plan, no_download).is_err());
    assert_eq!(snapshot(&srv, false), before);
    fs::remove_file(srv.join("plugins/late.jar")).unwrap();

    // 預覽後本機來源檔被換：拒絕
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    fs::write(root.join("new-a.jar"), b"swapped source").unwrap();
    let before = snapshot(&srv, false);
    assert!(artifact_tx::apply(&srv, &plan, no_download).is_err());
    assert_eq!(snapshot(&srv, false), before);
    fs::write(root.join("new-a.jar"), b"new-a").unwrap();

    // 計畫拿去套另一台內容相同的伺服器：拒絕
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    let twin = root.join("twin");
    fs::create_dir_all(twin.join("plugins")).unwrap();
    for (rel, data) in snapshot(&srv, false) {
        if !rel.ends_with('/') {
            fs::create_dir_all(twin.join(&rel).parent().unwrap()).unwrap();
            fs::write(twin.join(&rel), data).unwrap();
        }
    }
    let before = snapshot(&twin, false);
    assert!(artifact_tx::apply(&twin, &plan, no_download).is_err());
    assert_eq!(snapshot(&twin, false), before);

    // 預覽後原路徑被換成指向另一份資料的連結：拒絕，另一份資料零變動
    let moved = root.join("srv-moved");
    fs::rename(&srv, &moved).unwrap();
    junction(&srv, &twin);
    assert!(artifact_tx::apply(&srv, &plan, no_download).is_err());
    assert_eq!(snapshot(&twin, false), before);
    #[cfg(windows)]
    fs::remove_dir(&srv).unwrap();
    #[cfg(unix)]
    fs::remove_file(&srv).unwrap();
    fs::rename(&moved, &srv).unwrap();

    // 原計畫仍然可以在核對都符合時套用
    artifact_tx::apply(&srv, &plan, no_download).unwrap();
    assert_eq!(fs::read(srv.join("plugins/a.jar")).unwrap(), b"new-a");
    assert_eq!(fs::read(root.join("new-a.jar")).unwrap(), b"new-a", "本機來源是複製，不移走");
    assert_eq!(journal(&srv)["phase"], "complete");
    artifact_tx::ensure_safe(&srv).unwrap();
}

#[test]
fn failure_after_first_swap_restores_prior_files() {
    let (root, srv) = server("swap");
    let changes = [
        replace("plugins/a.jar", Some(b"old-a"), local(&root, "a2.jar", b"new-a")),
        replace("plugins/b.jar", Some(b"old-b"), local(&root, "b2.jar", b"new-b")),
        replace("plugins/c.jar", None, local(&root, "c.jar", b"new-c")),
    ];
    let before = snapshot(&srv, true);
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    // 第一檔已換好；搬動第二檔（b.jar）時失敗
    let mut failed = false;
    let err = artifact_tx::apply_with_rename(&srv, &plan, no_download, |from: &Path, to: &Path| {
        if !failed && from.ends_with("plugins/b.jar") {
            failed = true;
            return Err(std::io::Error::other("injected rename failure"));
        }
        fs::rename(from, to)
    })
    .unwrap_err();
    assert!(failed);
    assert!(!err.msg.is_empty());
    assert_eq!(snapshot(&srv, true), before);
    assert_eq!(journal(&srv)["phase"], "rolled_back");
    artifact_tx::ensure_safe(&srv).unwrap();

    // 最後一步（換清單）失敗也要全部回復
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    let mut failed = false;
    artifact_tx::apply_with_rename(&srv, &plan, no_download, |from: &Path, to: &Path| {
        if !failed && to.ends_with(".mchub-plugins.json") {
            failed = true;
            return Err(std::io::Error::other("injected manifest failure"));
        }
        fs::rename(from, to)
    })
    .unwrap_err();
    assert!(failed);
    assert_eq!(snapshot(&srv, true), before);
    artifact_tx::ensure_safe(&srv).unwrap();

    // 唯讀／權限不足：第一個動作就失敗
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    artifact_tx::apply_with_rename(&srv, &plan, no_download, |_: &Path, _: &Path| {
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
    })
    .unwrap_err();
    assert_eq!(snapshot(&srv, true), before);
    artifact_tx::ensure_safe(&srv).unwrap();

    // 磁碟不足／下載中斷：下載階段就停，伺服器檔案完全沒動
    let dl = [replace(
        "plugins/d.jar",
        None,
        json!({"kind":"download","url":"https://cdn.modrinth.com/data/AABBCCDD/versions/EEFFGGHH/d.jar","sha1":sha1(b"new-d"),"sha512":sha512(b"new-d"),"size":5}),
    )];
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &dl, &manifest(3)).unwrap();
    let err = artifact_tx::apply(&srv, &plan, |_: &str, _: &Path, _: &Checksum, _: u64| -> Result<()> {
        Err(UserError::new("磁碟空間不足"))
    })
    .unwrap_err();
    assert!(err.msg.contains("磁碟空間不足"));
    assert_eq!(snapshot(&srv, true), before);
    artifact_tx::ensure_safe(&srv).unwrap();

    // 下載檔與計畫的大小／檢查碼不符：不換檔
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &dl, &manifest(3)).unwrap();
    artifact_tx::apply(&srv, &plan, |_: &str, dest: &Path, _: &Checksum, _: u64| -> Result<()> {
        fs::write(dest, b"evil!").unwrap();
        Ok(())
    })
    .unwrap_err();
    assert_eq!(snapshot(&srv, true), before);

    // 大小與 SHA-1 都對、只有 SHA-512 不符：一樣不換檔
    let mut wrong = dl[0].clone();
    wrong["payload"]["sha512"] = json!(sha512(b"other"));
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &[wrong], &manifest(3)).unwrap();
    let e = artifact_tx::apply(&srv, &plan, |_: &str, dest: &Path, _: &Checksum, _: u64| -> Result<()> {
        fs::write(dest, b"new-d").unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(e.msg.contains("SHA-512"), "{}", e.msg);
    assert_eq!(snapshot(&srv, true), before);
    artifact_tx::ensure_safe(&srv).unwrap();

    // 正常下載可完成；之後換檔途中還原失敗則保持阻擋狀態
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &dl, &manifest(3)).unwrap();
    let out = artifact_tx::apply(&srv, &plan, |url: &str, dest: &Path, sum: &Checksum, size: u64| -> Result<()> {
        assert!(url.starts_with("https://cdn.modrinth.com/data/"));
        assert!(matches!(sum, Checksum::Sha512(h) if *h == sha512(b"new-d")));
        assert_eq!(size, 5);
        fs::write(dest, b"new-d").unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(fs::read(srv.join("plugins/d.jar")).unwrap(), b"new-d");
    assert_eq!(out["changes"][0]["after_sha256"], sha(b"new-d"));
    let backup = out["backup"].as_str().unwrap().to_string();
    assert!(backup.starts_with(".mchub-artifact-backups/"));

    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(4)).unwrap();
    let mut calls = 0;
    artifact_tx::apply_with_rename(&srv, &plan, no_download, |from: &Path, to: &Path| {
        calls += 1;
        if calls >= 3 {
            return Err(std::io::Error::other("disk vanished"));
        }
        fs::rename(from, to)
    })
    .unwrap_err();
    let blocked = artifact_tx::ensure_safe(&srv).unwrap_err();
    assert!(blocked.msg.contains(".mchub-artifact-backups"), "{}", blocked.msg);
    let j = journal(&srv);
    assert_eq!(j["phase"], "rollback_failed");
    assert!(j["moves"].as_array().is_some_and(|m| m.iter().any(|x| x["restored"] == false)), "紀錄要寫出哪些檔沒放回：{j}");
}

#[test]
fn interrupted_or_unknown_journal_blocks_start() {
    let (root, srv) = server("journal");
    fs::write(srv.join("start.bat"), "java -jar paper.jar nogui\n").unwrap();
    fs::write(srv.join("eula.txt"), "eula=true\n").unwrap();
    // 罕用埠，避免因本機 25565 被佔用而「為了錯的理由」拒絕
    fs::write(srv.join("server.properties"), b"server-port=45613\n").unwrap();
    let path = srv.join(".mchub-artifact-transaction.json");
    let cases: Vec<Vec<u8>> = vec![
        json!({"schema":1,"phase":"swapping","backup":".mchub-artifact-backups/123"}).to_string().into_bytes(),
        json!({"schema":1,"phase":"staging","backup":".mchub-artifact-backups/123"}).to_string().into_bytes(),
        json!({"schema":1,"phase":"rollback_failed","backup":".mchub-artifact-backups/123"}).to_string().into_bytes(),
        json!({"schema":2,"phase":"complete","backup":".mchub-artifact-backups/123"}).to_string().into_bytes(),
        json!({"schema":1,"phase":"something-new"}).to_string().into_bytes(),
        b"{not json".to_vec(),
    ];
    let changes = [replace("plugins/a.jar", Some(b"old-a"), local(&root, "a2.jar", b"new-a"))];
    for bytes in cases {
        fs::write(&path, &bytes).unwrap();
        let e = artifact_tx::ensure_safe(&srv).unwrap_err();
        assert!(e.msg.contains(".mchub-artifact-backups"), "應顯示備份位置：{}", e.msg);
        // 新交易拒絕
        assert!(artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).is_err());
        // 開服、備份、還原拒絕
        let s = Server::new(json!({"id":"t","name":"t","dir":srv.to_string_lossy(),"bat":"start.bat"}));
        assert!(s.start(None).is_err());
        let b = s.backup().unwrap_err();
        assert!(b.contains(".mchub-artifact-backups"), "備份要因交易紀錄被擋：{b}");
        let r = s.restore("whatever").unwrap_err();
        assert!(r.contains(".mchub-artifact-backups"), "還原要因交易紀錄被擋：{r}");
        match s.start(None) {
            Err(mc_hub_core::server::Blocked::Error(e)) => assert!(e.msg.contains(".mchub-artifact-backups"), "{}", e.msg),
            _ => panic!("開服要因交易紀錄被擋"),
        }
    }
    // 交易紀錄位置被換成資料夾：同樣阻擋
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(artifact_tx::ensure_safe(&srv).is_err());
    fs::remove_dir(&path).unwrap();
    artifact_tx::ensure_safe(&srv).unwrap();
}

#[test]
fn shared_maintenance_blocks_update_restart_and_other_apply() {
    let (root, srv) = server("shared");
    fs::write(srv.join("start.bat"), "java -jar paper.jar nogui\n").unwrap();
    fs::write(srv.join("server.properties"), b"server-port=45611\n").unwrap();

    // 同一台的維護鎖：插件／語音／模組套用都走 begin_maintenance，排程、備份、還原、開服不可插入
    let s = Server::new(json!({"id":"m","name":"m","dir":srv.to_string_lossy(),"bat":"start.bat",
        "automation":{"schedule_enabled":true,"schedule_time":"00:00","countdown":30,"crash_enabled":true}}));
    s.begin_maintenance().unwrap();
    assert!(s.begin_maintenance().is_err(), "第二個換檔工作不能插入");
    assert!(s.backup().is_err());
    assert!(s.restore("x").is_err());
    assert!(s.start(None).is_err());
    assert!(s.busy(), "平台更新會檢查 busy，維護中必須回報忙碌");
    let _ = s.schedule_restart();
    assert!(s.automation_tick().iter().all(|a| !matches!(a, mc_hub_core::automation::Action::Start)));
    s.finish_maintenance(Ok(json!({"text":"done"})));
    assert!(!s.busy());

    // 交易本身也有同資料夾互斥：套用中另一份套用、開服與新預覽都被拒絕
    let changes = [replace(
        "plugins/e.jar",
        None,
        json!({"kind":"download","url":"https://cdn.modrinth.com/data/AABBCCDD/versions/EEFFGGHH/e.jar","sha1":sha1(b"new-e"),"sha512":sha512(b"new-e"),"size":5}),
    )];
    let other = [replace("plugins/a.jar", Some(b"old-a"), local(&root, "a3.jar", b"new-a"))];
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    let plan2 = artifact_tx::prepare(&srv, Scope::Plugins, &other, &manifest(2)).unwrap();
    let srv2 = srv.clone();
    artifact_tx::apply(&srv, &plan, move |_: &str, dest: &Path, _: &Checksum, _: u64| -> Result<()> {
        assert!(artifact_tx::apply(&srv2, &plan2, no_download).is_err(), "同服第二份交易必須等待");
        assert!(artifact_tx::ensure_safe(&srv2).is_err(), "交易進行中不能開服");
        let s = Server::new(json!({"id":"n","name":"n","dir":srv2.to_string_lossy(),"bat":"start.bat"}));
        assert!(s.start(None).is_err());
        fs::write(dest, b"new-e").unwrap();
        Ok(())
    })
    .unwrap();
    artifact_tx::ensure_safe(&srv).unwrap();
    assert_eq!(fs::read(srv.join("plugins/a.jar")).unwrap(), b"old-a");
}

#[test]
fn plan_tokens_are_single_use_bound_and_expire() {
    let (root, srv) = server("token");
    let changes = [replace("plugins/a.jar", Some(b"old-a"), local(&root, "a2.jar", b"new-a"))];
    let mk = || artifact_tx::prepare(&srv, Scope::Plugins, &changes, &manifest(2)).unwrap();
    let store = PlanStore::default();
    let now = Instant::now();

    let t = store.insert_at("srv-1", "plugins:install", mk(), now);
    assert!(store.take_at("srv-2", "plugins:install", &t, now).is_err(), "跨服");
    assert!(store.take_at("srv-1", "plugins:install", &t, now).is_err(), "嘗試錯誤後作廢");

    let t = store.insert_at("srv-1", "plugins:install", mk(), now);
    assert!(store.take_at("srv-1", "voice:configure", &t, now).is_err(), "動作不符");

    let t = store.insert_at("srv-1", "plugins:install", mk(), now);
    assert!(store.take_at("srv-1", "plugins:install", &t, now + Duration::from_secs(301)).is_err(), "五分鐘到期");

    let t = store.insert_at("srv-1", "plugins:install", mk(), now);
    let plan = store.take_at("srv-1", "plugins:install", &t, now + Duration::from_secs(299)).unwrap();
    assert!(store.take_at("srv-1", "plugins:install", &t, now).is_err(), "用後失效");
    assert_eq!(plan.to_json()["scope"], "plugins");

    // 同一服同一動作重新預覽：舊 token 失效
    let old = store.insert_at("srv-1", "plugins:install", mk(), now);
    let new = store.insert_at("srv-1", "plugins:install", mk(), now);
    assert_ne!(old, new);
    assert!(store.take_at("srv-1", "plugins:install", &old, now).is_err());
    assert!(store.take_at("srv-1", "plugins:install", &new, now).is_ok());
    assert!(store.take_at("srv-1", "plugins:install", "", now).is_err());
}

#[test]
fn scope_paths_links_and_collisions_are_rejected() {
    let (root, srv) = server("scope");
    let jar = local(&root, "x.jar", b"x");
    let bad_paths = [
        "config/x.jar",
        "plugins/sub/x.jar",
        "../x.jar",
        "plugins/../x.jar",
        "plugins\\x.jar",
        "plugins/x.txt",
        "plugins/CON.jar",
        ".mchub-plugins.json",
        ".mchub-artifact-transaction.json",
        "/plugins/x.jar",
        "plugins/voicechat/voicechat-server.properties",
    ];
    for rel in bad_paths {
        let c = [replace(rel, None, jar.clone())];
        assert!(artifact_tx::prepare(&srv, Scope::Plugins, &c, &manifest(2)).is_err(), "{rel} 應被擋");
    }
    // VoiceConfig 只能動語音設定檔，且只能 replace、只能給新 bytes
    let cfg = json!({"kind":"bytes","hex":hex(b"port=24454\n")});
    assert!(artifact_tx::prepare(&srv, Scope::VoiceConfig, &[replace("plugins/a.jar", Some(b"old-a"), cfg.clone())], &Value::Null).is_err());
    assert!(artifact_tx::prepare(&srv, Scope::VoiceConfig, &[replace("server.properties", None, cfg.clone())], &Value::Null).is_err());
    assert!(artifact_tx::prepare(&srv, Scope::VoiceConfig, &[replace("plugins/voicechat/voicechat-server.properties", None, jar.clone())], &Value::Null).is_err());
    let vplan = artifact_tx::prepare(&srv, Scope::VoiceConfig, &[replace("plugins/voicechat/voicechat-server.properties", None, cfg.clone())], &json!({"schema":1})).unwrap();
    assert_eq!(vplan.to_json()["scope"], "voice_config");
    // Plugins 不接受直接寫 bytes
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &[replace("plugins/z.jar", None, cfg.clone())], &manifest(2)).is_err());

    // 欄位缺漏／未知動作／未知 payload／重複路徑
    let malformed = [
        json!({"relative_path":"plugins/z.jar","operation":"replace","payload":jar}),
        json!({"relative_path":"plugins/z.jar","expected_before_sha256":null,"operation":"delete","payload":jar}),
        json!({"relative_path":"plugins/z.jar","expected_before_sha256":null,"operation":"replace","payload":{"kind":"magic"}}),
        json!({"relative_path":"plugins/z.jar","expected_before_sha256":"zz","operation":"replace","payload":jar}),
        json!({"relative_path":"plugins/z.jar","expected_before_sha256":null,"operation":"replace","payload":{"kind":"download","url":"https://evil.example/z.jar","sha1":sha1(b"z"),"sha512":sha512(b"z"),"size":1}}),
        // 沒有 SHA-512 或格式不對：不退回 SHA-1
        json!({"relative_path":"plugins/z.jar","expected_before_sha256":null,"operation":"replace","payload":{"kind":"download","url":"https://cdn.modrinth.com/data/A/z.jar","sha1":sha1(b"z"),"size":1}}),
        json!({"relative_path":"plugins/z.jar","expected_before_sha256":null,"operation":"replace","payload":{"kind":"download","url":"https://cdn.modrinth.com/data/A/z.jar","sha1":sha1(b"z"),"sha512":"short","size":1}}),
        json!({"relative_path":"plugins/z.jar","expected_before_sha256":null,"operation":"replace","payload":{"kind":"download","url":"https://cdn.modrinth.com/data/A/z.jar","sha1":"short","sha512":sha512(b"z"),"size":1}}),
        json!({"relative_path":"plugins/z.jar","expected_before_sha256":null,"operation":"replace","payload":{"kind":"local","path":root.join("x.jar").to_string_lossy(),"sha256":sha(b"different"),"size":1}}),
    ];
    for c in malformed {
        assert!(artifact_tx::prepare(&srv, Scope::Plugins, std::slice::from_ref(&c), &manifest(2)).is_err(), "{c}");
    }
    let dup = [replace("plugins/z.jar", None, jar.clone()), replace("plugins/Z.jar", None, jar.clone())];
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &dup, &manifest(2)).is_err());
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &[], &manifest(2)).is_err());

    // 大小寫檔名碰撞：既有 Other.jar 不准被新的 other.jar 蓋掉或並存
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &[replace("plugins/other.jar", None, jar.clone())], &manifest(2)).is_err());
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &[replace("plugins/other.jar", Some(b"unmanaged"), jar.clone())], &manifest(2)).is_err());
    // 預期不存在卻已存在
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &[replace("plugins/a.jar", None, jar.clone())], &manifest(2)).is_err());

    // 未知 schema 的清單唯讀，不覆寫
    fs::write(srv.join(".mchub-plugins.json"), json!({"schema":7}).to_string()).unwrap();
    let e = artifact_tx::prepare(&srv, Scope::Plugins, &[replace("plugins/z.jar", None, jar.clone())], &manifest(2)).unwrap_err();
    assert!(e.msg.contains(".mchub-plugins.json"), "{}", e.msg);
    fs::write(srv.join(".mchub-plugins.json"), manifest(1).to_string()).unwrap();
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &[replace("plugins/z.jar", None, jar.clone())], &json!({"schema":2})).is_err());

    // plugins 資料夾是連結：拒絕
    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let real = srv.join("plugins-real");
    fs::rename(srv.join("plugins"), &real).unwrap();
    junction(&srv.join("plugins"), &elsewhere);
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &[replace("plugins/z.jar", None, jar.clone())], &manifest(2)).is_err());
    assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
    #[cfg(windows)]
    fs::remove_dir(srv.join("plugins")).unwrap();
    #[cfg(unix)]
    fs::remove_file(srv.join("plugins")).unwrap();
    fs::rename(&real, srv.join("plugins")).unwrap();

    // 本機來源本身是連結：拒絕
    let link_src = root.join("link-src");
    junction(&link_src, &elsewhere);
    let p = link_src.join("y.jar");
    fs::write(&p, b"y").unwrap();
    let c = json!({"relative_path":"plugins/y.jar","expected_before_sha256":null,"operation":"replace","payload":{"kind":"local","path":p.to_string_lossy(),"sha256":sha(b"y"),"size":1}});
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &[c], &manifest(2)).is_err());
}

#[test]
fn park_and_restore_keep_data_and_list_snapshots() {
    let (_root, srv) = server("park");
    let park = [json!({"relative_path":"plugins/a.jar","expected_before_sha256":sha(b"old-a"),"operation":"park","payload":null})];
    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &park, &manifest(2)).unwrap();
    assert_eq!(plan.to_json()["changes"][0]["operation"], "park");
    artifact_tx::apply(&srv, &plan, no_download).unwrap();
    assert!(!srv.join("plugins/a.jar").exists());
    assert_eq!(fs::read(srv.join(".mchub-disabled-plugins/a.jar")).unwrap(), b"old-a");
    assert_eq!(fs::read(srv.join("plugins/WorldEdit/config.yml")).unwrap(), b"keep: true\n");
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(srv.join(".mchub-plugins.json")).unwrap()).unwrap(), manifest(2));

    // 已停用區有同名檔：不能再停用另一個同名 JAR
    fs::write(srv.join("plugins/a.jar"), b"another-a").unwrap();
    let again = [json!({"relative_path":"plugins/a.jar","expected_before_sha256":sha(b"another-a"),"operation":"park","payload":null})];
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &again, &manifest(3)).is_err());
    // 啟用時目標已有同名檔：拒絕
    let restore = [json!({"relative_path":"plugins/a.jar","expected_before_sha256":null,"operation":"restore","payload":{"kind":"parked","sha256":sha(b"old-a"),"size":5}})];
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &restore, &manifest(3)).is_err());
    fs::remove_file(srv.join("plugins/a.jar")).unwrap();
    // 停用區的檔案被改過：拒絕
    let wrong = [json!({"relative_path":"plugins/a.jar","expected_before_sha256":null,"operation":"restore","payload":{"kind":"parked","sha256":sha(b"zzz"),"size":3}})];
    assert!(artifact_tx::prepare(&srv, Scope::Plugins, &wrong, &manifest(3)).is_err());

    let plan = artifact_tx::prepare(&srv, Scope::Plugins, &restore, &manifest(3)).unwrap();
    let out = artifact_tx::apply(&srv, &plan, no_download).unwrap();
    assert_eq!(fs::read(srv.join("plugins/a.jar")).unwrap(), b"old-a");
    assert!(!srv.join(".mchub-disabled-plugins/a.jar").exists());

    // 快照保留、列出大小與路徑，不自動清除
    let list = artifact_tx::list_backups(&srv).unwrap();
    let items = list["backups"].as_array().unwrap();
    assert!(items.len() >= 2);
    assert!(items.iter().any(|b| b["path"] == out["backup"]));
    assert!(items.iter().all(|b| b["bytes"].as_u64().is_some()));
}

#[test]
fn voice_config_bytes_replace_and_preserve_rest() {
    let (_root, srv) = server("voice");
    fs::create_dir_all(srv.join("config/voicechat")).unwrap();
    let old = b"# comment\r\nport=-1\r\n";
    fs::write(srv.join("config/voicechat/voicechat-server.properties"), old).unwrap();
    let new = b"# comment\r\nport=24455\r\n";
    let c = [replace("config/voicechat/voicechat-server.properties", Some(old), json!({"kind":"bytes","hex":hex(new)}))];
    let state = json!({"schema":1,"pair":{"svc_version":"2.6.21"}});
    let plan = artifact_tx::prepare(&srv, Scope::VoiceConfig, &c, &state).unwrap();
    artifact_tx::apply(&srv, &plan, no_download).unwrap();
    assert_eq!(fs::read(srv.join("config/voicechat/voicechat-server.properties")).unwrap(), new);
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(srv.join(".mchub-voicechat.json")).unwrap()).unwrap(), state);
    // 插件清單沒被語音交易碰到
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(srv.join(".mchub-plugins.json")).unwrap()).unwrap(), manifest(1));
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 任務 6：暫存全部完成、換檔之前的整批核對掛鉤。核對失敗＝什麼都沒換；核對可補上新清單內容（例如插件身份）。
#[test]
fn checked_apply_runs_after_staging_and_before_swap() {
    let (_root, srv) = server("checked");
    fs::create_dir_all(srv.join("config/voicechat")).unwrap();
    let old = b"port=-1\n";
    fs::write(srv.join("config/voicechat/voicechat-server.properties"), old).unwrap();
    let new = b"port=24455\n";
    let c = [replace("config/voicechat/voicechat-server.properties", Some(old), json!({"kind":"bytes","hex":hex(new)}))];
    let state = json!({"schema":1,"pair":null});
    let before = snapshot(&srv, true);
    let plan = artifact_tx::prepare(&srv, Scope::VoiceConfig, &c, &state).unwrap();
    let e = artifact_tx::apply_checked(&srv, &plan, no_download, |staged, next| {
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].relative_path, "config/voicechat/voicechat-server.properties");
        assert_eq!(fs::read(staged[0].path.as_ref().unwrap()).unwrap(), new, "核對時新檔已暫存");
        assert_eq!(fs::read(srv.join("config/voicechat/voicechat-server.properties")).unwrap(), old, "核對時還沒換檔");
        assert_eq!(next, &state);
        Err(mc_hub_core::UserError::new("核對不通過"))
    })
    .unwrap_err();
    assert_eq!(e.msg, "核對不通過");
    assert_eq!(snapshot(&srv, true), before);
    assert_eq!(journal(&srv)["phase"], "rolled_back");
    artifact_tx::ensure_safe(&srv).unwrap();

    // 核對可以換一份同 schema 的清單；計畫沒有清單時不能憑空加
    let plan = artifact_tx::prepare(&srv, Scope::VoiceConfig, &c, &state).unwrap();
    let filled = json!({"schema":1,"pair":{"filled":true}});
    artifact_tx::apply_checked(&srv, &plan, no_download, |_, _| Ok(filled.clone())).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(srv.join(".mchub-voicechat.json")).unwrap()).unwrap(), filled);
    let c2 = [replace("config/voicechat/voicechat-server.properties", Some(new), json!({"kind":"bytes","hex":hex(old)}))];
    let plan = artifact_tx::prepare(&srv, Scope::VoiceConfig, &c2, &Value::Null).unwrap();
    assert!(artifact_tx::apply_checked(&srv, &plan, no_download, |_, _| Ok(json!({"schema":1}))).is_err());
    assert_eq!(fs::read(srv.join("config/voicechat/voicechat-server.properties")).unwrap(), new);
}
