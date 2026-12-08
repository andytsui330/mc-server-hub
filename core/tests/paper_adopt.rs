//! 任務 3：既有 Paper 原地接管與世界保護。全部在 MCHUB_DATA_DIR（TEMP）下用假 JAR 建 fixture；不執行任何 JAR 或啟動檔。
use mc_hub_core::backup::{backup_world_to, restore_world};
use mc_hub_core::hub::Hub;
use mc_hub_core::{adopt, platform};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn base() -> PathBuf {
    let base = PathBuf::from(std::env::var_os("MCHUB_DATA_DIR").expect("tests require isolated MCHUB_DATA_DIR"));
    fs::create_dir_all(&base).unwrap();
    assert!(fs::canonicalize(&base).unwrap().starts_with(fs::canonicalize(std::env::temp_dir()).unwrap()));
    base
}

/// 中文＋空白路徑：`<MCHUB_DATA_DIR>/接管 測試-<n>/<name>`
fn fixture(name: &str) -> PathBuf {
    let d = base().join(format!("接管 測試-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))).join(name);
    fs::create_dir_all(&d).unwrap();
    d
}

/// 手寫 stored ZIP（不壓縮），讓正式的 jar 讀取器去解析。
fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let mut common = Vec::new();
        common.extend_from_slice(&20u16.to_le_bytes());
        common.extend_from_slice(&[0; 8]);
        common.extend_from_slice(&crc.sum().to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        dir.extend_from_slice(&0x02014b50u32.to_le_bytes());
        dir.extend_from_slice(&0x0314u16.to_le_bytes());
        dir.extend_from_slice(&common);
        dir.extend_from_slice(&[0; 10]);
        dir.extend_from_slice(&(out.len() as u32).to_le_bytes());
        dir.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&common);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
    }
    let at = out.len() as u32;
    out.extend_from_slice(&dir);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&[0; 2]);
    out
}

/// 依 2026-12-03 實際 Paper 1.21.11 build 132 的結構：Paperclip 主類別、versions.list 第三欄 paper-<mc>.jar、根目錄 version.json。
fn paper_jar(mc: &str, java: u32) -> Vec<u8> {
    let list = format!("{}\t{mc}\t{mc}/paper-{mc}.jar\n", "3".repeat(64));
    let version = format!("{{\"id\":\"{mc}\",\"name\":\"{mc}\",\"java_version\":{java},\"stable\":true}}");
    zip(&[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: io.papermc.paperclip.Main\r\n\r\n"),
          ("META-INF/versions.list", list.as_bytes()), ("version.json", version.as_bytes())])
}

/// 原版 1.18+ 伺服器（bundler）：versions.list 第三欄是 server-<mc>.jar。
fn vanilla_jar(mc: &str, java: u32) -> Vec<u8> {
    let list = format!("{}\t{mc}\t{mc}/server-{mc}.jar\n", "4".repeat(64));
    let version = format!("{{\"id\":\"{mc}\",\"name\":\"{mc}\",\"java_version\":{java},\"stable\":true}}");
    zip(&[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: net.minecraft.bundler.Main\r\n\r\n"),
          ("META-INF/versions.list", list.as_bytes()), ("version.json", version.as_bytes())])
}

fn plugin_jar(name: &str) -> Vec<u8> {
    zip(&[("plugin.yml", format!("name: {name}\nversion: 1.0\nmain: x.Main\n").as_bytes())])
}

fn script_name() -> &'static str {
    platform::start_script_name(platform::OS)
}

/// 只寫檔，不執行。Windows 寫 .bat、Mac 寫 .sh。
fn write_script(dir: &Path, java_line: &str) {
    let text = if platform::OS == platform::Os::Win { format!("@echo off\r\n{java_line}\r\npause\r\n") } else { format!("#!/bin/sh\ncd \"$(dirname \"$0\")\"\n{java_line}\n") };
    fs::write(dir.join(script_name()), text).unwrap();
}

fn put(dir: &Path, rel: &str, bytes: &[u8]) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

/// 來源 manifest：每個檔案的相對路徑 → (大小, SHA-256)；資料夾記 "dir"。
fn manifest(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, d: &Path, out: &mut BTreeMap<String, String>) {
        let mut items: Vec<_> = fs::read_dir(d).unwrap().flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for e in items {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let meta = fs::symlink_metadata(&p).unwrap();
            if meta.is_dir() {
                out.insert(rel, "dir".into());
                walk(root, &p, out);
            } else {
                let bytes = fs::read(&p).unwrap();
                out.insert(rel, format!("{}:{:x}", bytes.len(), Sha256::digest(&bytes)));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// 一台典型的老 Paper：自訂 JAR 名、自訂世界名、插件、舊日誌寫著別的版本（不能被當成答案）。
fn old_paper(name: &str) -> PathBuf {
    let d = fixture(name);
    put(&d, "我的 伺服器.jar", &paper_jar("1.21.11", 21));
    write_script(&d, "java -Xms1G -Xmx4G -jar \"我的 伺服器.jar\" nogui");
    put(&d, "server.properties", "level-name=生存 世界\nserver-port=25599\nmotd=老服\n".as_bytes());
    put(&d, "eula.txt", b"eula=true\n");
    put(&d, "生存 世界/level.dat", b"overworld");
    put(&d, "生存 世界/region/r.0.0.mca", b"chunks");
    put(&d, "生存 世界_nether/DIM-1/region/r.0.0.mca", b"nether");
    put(&d, "生存 世界_the_end/DIM1/region/r.0.0.mca", b"end");
    put(&d, "plugins/EssentialsX.jar", &plugin_jar("Essentials"));
    put(&d, "plugins/Essentials/config.yml", b"x: 1\n");
    put(&d, "logs/latest.log", b"[00:00:00 INFO]: Starting minecraft server version 1.20.4\n");
    d
}

fn hub(tag: &str) -> std::sync::Arc<Hub> {
    let d = base().join(format!("adopt-hub-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&d).unwrap();
    Hub::new(&d).unwrap()
}

fn server_cfg(h: &std::sync::Arc<Hub>, id: &Value) -> Value {
    let st = h.call("/api/state", &json!({}));
    st["servers"].as_array().unwrap().iter().find(|s| &s["id"] == id).cloned().expect("registered server")
}

fn err(v: &Value) -> &str {
    v["error"].as_str().unwrap_or_else(|| panic!("expected an error, got {v}"))
}

#[test]
fn inventory_add_preserves_every_source_byte() {
    let d = old_paper("老 Paper 服");
    let before = manifest(&d);

    let v = adopt::inspect(&d, None).unwrap();
    assert_eq!(v["minecraft"], "1.21.11", "版本來自實際入口 JAR，不是舊日誌：{v}");
    assert_eq!(v["loader"], "Paper");
    assert_eq!(v["java_min"], 21);
    assert_eq!(v["entry"], "我的 伺服器.jar", "自訂檔名也要靠 JAR 內容認出 Paper");
    assert_eq!(v["mode"], "managed", "{v}");
    let canon = PathBuf::from(v["canonical_root"].as_str().unwrap());
    assert!(canon.is_absolute() && canon.ends_with("老 Paper 服"), "{canon:?}");
    assert!(v["coverage"]["covered"].as_array().unwrap().contains(&json!("生存 世界")), "{v}");
    assert_eq!(manifest(&d), before, "預覽不能改任何來源檔");

    let h = hub("inventory");
    let r = h.call("/api/add", &json!({"dir": d.display().to_string(), "name": "老服"}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(manifest(&d), before, "加入管理後來源 manifest 完全相等：只改平台登記");
    let s = server_cfg(&h, &r["id"]);
    assert_eq!(s["version"], "1.21.11 · Paper");
    assert_eq!(s["adopt"]["mode"], "managed");
    assert_eq!(s["adopt"]["entry"], "我的 伺服器.jar");

    // 同一個資料夾換個寫法（結尾斜線、大小寫）也要認得是同一台
    let again = format!("{}{}", d.display(), std::path::MAIN_SEPARATOR);
    let dup = h.call("/api/add", &json!({"dir": again}));
    assert!(err(&dup).contains("已經在清單"), "{dup}");
    assert_eq!(manifest(&d), before);
}

#[test]
fn custom_name_and_multiple_jars_require_valid_entry() {
    let d = fixture("多個 JAR");
    put(&d, "paper-backup.jar", &vanilla_jar("1.20.4", 17)); // 檔名有 paper，其實是原版
    put(&d, "伺服器 本體.jar", &paper_jar("1.21.11", 21)); // 檔名沒有 paper，其實是 Paper
    put(&d, "lib.jar", &plugin_jar("NotAServer"));
    put(&d, "world/level.dat", b"w");
    put(&d, "logs/latest.log", b"[00:00:00 INFO]: Starting minecraft server version 1.20.4\n");
    let before = manifest(&d);

    let v = adopt::inspect(&d, None).unwrap();
    assert_eq!(v["entry"], Value::Null, "多個入口不能自己挑第一個：{v}");
    assert_eq!(v["needs_entry"], true);
    assert_eq!(v["mode"], "inventory_only");
    assert_eq!(v["minecraft"], Value::Null, "不能拿日誌或檔名當答案");
    let kinds: BTreeMap<String, String> = v["entries"].as_array().unwrap().iter()
        .map(|e| (e["name"].as_str().unwrap().to_string(), e["kind"].as_str().unwrap().to_string())).collect();
    assert_eq!(kinds.get("paper-backup.jar").map(String::as_str), Some("vanilla"), "{kinds:?}");
    assert_eq!(kinds.get("伺服器 本體.jar").map(String::as_str), Some("paper"), "{kinds:?}");
    assert!(!kinds.contains_key("lib.jar"), "不是伺服器的 JAR 不列為入口");

    for bad in ["lib.jar", "../伺服器 本體.jar", "不存在.jar", "world/level.dat"] {
        assert!(adopt::inspect(&d, Some(bad)).is_err(), "{bad} 不是有效入口");
    }
    let picked = adopt::inspect(&d, Some("伺服器 本體.jar")).unwrap();
    assert_eq!(picked["entry"], "伺服器 本體.jar");
    assert_eq!(picked["minecraft"], "1.21.11");
    assert_eq!(picked["loader"], "Paper");
    assert_eq!(picked["mode"], "inventory_only", "沒有啟動檔：先只登記，建立獨立啟動檔要另外確認");
    assert_eq!(picked["launch"]["script"], Value::Null);
    assert!(picked["launch"]["new_script"]["preview"].as_str().unwrap().contains("伺服器 本體.jar"), "{picked}");
    assert_eq!(manifest(&d), before);

    let h = hub("entries");
    let r = h.call("/api/add", &json!({"dir": d.display().to_string()}));
    assert!(err(&r).contains("入口"), "多入口未選不能加入：{r}");
    let r = h.call("/api/add", &json!({"dir": d.display().to_string(), "entry": "lib.jar"}));
    assert!(r["error"].is_string(), "{r}");
    let r = h.call("/api/add", &json!({"dir": d.display().to_string(), "entry": "伺服器 本體.jar"}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(server_cfg(&h, &r["id"])["adopt"]["mode"], "inventory_only");
    assert_eq!(manifest(&d), before, "只登記：來源不變");
    let start = h.call("/api/start", &json!({"id": r["id"]}));
    assert!(err(&start).contains("只登記"), "{start}");
    assert_eq!(h.call("/api/remove", &json!({"id": r["id"]}))["ok"], true);

    // 另一次明確確認：建立獨立啟動檔（只新增這一個檔，不覆蓋、不動其他檔）
    let r = h.call("/api/add", &json!({"dir": d.display().to_string(), "entry": "伺服器 本體.jar", "create_launch": true}));
    // Windows 系統編碼存不了中文檔名（例如英文版 Windows）：平台要拒絕建立、不動任何檔
    if platform::OS == platform::Os::Win && platform::encode_text("伺服器 本體.jar").is_none() {
        assert!(err(&r).contains("系統編碼"), "{r}");
        assert_eq!(manifest(&d), before, "被拒絕的建立不能改任何檔");
        return;
    }
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(server_cfg(&h, &r["id"])["adopt"]["mode"], "managed");
    let mut after = manifest(&d);
    let script = after.remove(script_name()).expect("新建的啟動檔");
    assert_ne!(script, "dir");
    assert_eq!(after, before, "除了新啟動檔，其他來源檔不變");
    // Windows 跟平台自己的啟動檔一樣用系統編碼（cmd 才讀得懂中文檔名），所以用平台的讀法
    let text = mc_hub_core::server::launch::read_text_any(&d.join(script_name())).unwrap();
    assert!(text.contains("-jar \"伺服器 本體.jar\""), "{text}");
    assert!(text.contains("%~dp0") || text.contains("dirname"), "啟動檔要先切回自己的資料夾：{text}");
    assert!(text.lines().filter(|l| l.starts_with("REM") || l.starts_with('#')).all(|l| l.is_ascii()), "註解只用 ASCII：{text}");

    // 已經有啟動檔：不能再要求建立，也絕不覆蓋
    assert_eq!(h.call("/api/remove", &json!({"id": r["id"]}))["ok"], true);
    let with_script = manifest(&d);
    let again = h.call("/api/add", &json!({"dir": d.display().to_string(), "entry": "伺服器 本體.jar", "create_launch": true}));
    assert!(err(&again).contains("不能建立啟動檔"), "{again}");
    assert_eq!(manifest(&d), with_script, "被拒絕的建立不能改任何檔");
}

/// 2.0.2 相容：只是寫法複雜（沒有切走資料夾、沒有背景執行）的啟動檔照舊可管理，由平台直接執行；
/// 啟動檔指到不存在的 server.jar 也照舊可管理，版本只寫「版本未知」，不拿日誌或檔名猜。
#[test]
fn complex_local_scripts_stay_managed_and_versions_never_come_from_logs() {
    let win = platform::OS == platform::Os::Win;
    let d = fixture("複雜 啟動檔");
    put(&d, "server.jar", &paper_jar("1.21.11", 21));
    let script = if win { "set MEM=4G
if exist server.jar (java -Xmx%MEM% -jar server.jar nogui) else (echo missing)" } else { "MEM=4G
if [ -f server.jar ]; then java -Xmx$MEM -jar server.jar nogui; fi" };
    write_script(&d, script);
    let v = adopt::inspect(&d, None).unwrap();
    assert_eq!(v["mode"], "managed", "{v}");
    assert!(v["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("直接執行")), "{v}");

    let m = fixture("缺 JAR 舊服");
    write_script(&m, "java -Xmx2G -jar server.jar nogui");
    put(&m, "logs/latest.log", b"[00:00:00 INFO]: Starting minecraft server version 1.20.4
");
    put(&m, "server-1.20.4.jar.bak", b"not a jar");
    let h = hub("compat");
    let r = h.call("/api/add", &json!({"dir": m.display().to_string()}));
    assert_eq!(r["ok"], true, "{r}");
    let s = server_cfg(&h, &r["id"]);
    assert_eq!(s["adopt"]["mode"], "managed");
    assert_eq!(s["version"], "版本未知", "版本不能來自日誌或檔名：{s}");
}

#[test]
fn external_owner_or_detached_entry_is_inventory_only() {
    let win = platform::OS == platform::Os::Win;
    let detached = [
        ("切到別的資料夾", if win { "cd /d C:\\別處\r\njava -jar server.jar nogui" } else { "cd /tmp\njava -jar server.jar nogui" }),
        ("脫離程序", if win { "start \"\" java -jar server.jar nogui" } else { "nohup java -jar server.jar nogui &" }),
        ("入口在外面", if win { "java -jar ..\\別台\\server.jar nogui" } else { "java -jar ../別台/server.jar nogui" }),
    ];
    for (label, line) in detached {
        let d = fixture(label);
        put(&d, "server.jar", &paper_jar("1.21.11", 21));
        put(&d, "world/level.dat", b"w");
        write_script(&d, line);
        let before = manifest(&d);
        let v = adopt::inspect(&d, None).unwrap();
        assert_eq!(v["mode"], "inventory_only", "{label}：{v}");
        assert!(!v["reason"].as_str().unwrap().is_empty(), "{label} 要說明原因");
        assert_eq!(manifest(&d), before);
    }

    // 另一個程式正在用這個世界（session.lock 被鎖住）：不能只看遊戲埠
    let d = fixture("外部 程序");
    put(&d, "server.jar", &paper_jar("1.21.11", 21));
    put(&d, "world/level.dat", b"w");
    put(&d, "world/session.lock", b"\xe2\x98\x83");
    write_script(&d, "java -Xmx2G -jar server.jar nogui");
    let before = manifest(&d);
    assert_eq!(adopt::inspect(&d, None).unwrap()["mode"], "managed", "沒人用時可管理");
    let holder = fs::OpenOptions::new().read(true).write(true).open(d.join("world/session.lock")).unwrap();
    holder.lock().unwrap();
    let v = adopt::inspect(&d, None).unwrap();
    assert_eq!(v["mode"], "inventory_only", "{v}");
    assert!(v["reason"].as_str().unwrap().contains("正在使用"), "{v}");

    let h = hub("external");
    let r = h.call("/api/add", &json!({"dir": d.display().to_string(), "name": "外部"}));
    assert_eq!(r["ok"], true, "{r}");
    let id = r["id"].clone();
    assert_eq!(server_cfg(&h, &id)["adopt"]["mode"], "inventory_only");
    holder.unlock().unwrap();
    drop(holder);
    // 只登記：開關機與所有寫入都拒絕（即使外部程序已結束，也要使用者重新確認入口）
    for (path, body) in [
        ("/api/start", json!({"id": id})),
        ("/api/backup", json!({"id": id})),
        ("/api/restore", json!({"id": id, "name": "x", "confirm": true})),
        ("/api/eula", json!({"id": id, "agree": true})),
        ("/api/properties", json!({"id": id, "values": {"motd": "改了"}})),
        ("/api/server-settings", json!({"id": id, "ram_gb": 6})),
        ("/api/mods/apply", json!({"id": id, "token": "x", "confirm": true})),
        ("/api/cmd", json!({"id": id, "cmd": "say hi"})),
        ("/api/run", json!({"id": id, "cmd": "list"})),
        ("/api/stop", json!({"id": id})),
        ("/api/force", json!({"id": id})),
        ("/api/preflight", json!({"id": id})),
        ("/api/players/action", json!({"id": id, "action": "whitelist_add", "name": "Steve"})),
        ("/api/automation", json!({"id": id, "policy": {"crash_enabled": true}})),
        ("/api/open", json!({"id": id, "what": "backups"})),
        ("/api/mods/plan", json!({"id": id, "project_id": "x"})),
    ] {
        let out = h.call(path, &body);
        assert!(err(&out).contains("只登記"), "{path} 必須被只登記模式擋下：{out}");
    }
    assert_eq!(manifest(&d), before, "被擋下的操作不能留下任何寫入");
    let auto = h.call("/api/settings", &json!({"preferences": {"auto_start": [id]}}));
    assert!(err(&auto).contains("只登記"), "只登記盤點不能設成自動開機：{auto}");

    // 可管理的已接管服：開機前再查一次外部使用（session.lock），不能只看遊戲埠
    let d2 = fixture("接管後 被占用");
    put(&d2, "server.jar", &paper_jar("1.21.11", 21));
    put(&d2, "world/session.lock", b"x");
    write_script(&d2, "java -Xmx2G -jar server.jar nogui");
    let r = h.call("/api/add", &json!({"dir": d2.display().to_string()}));
    assert_eq!(server_cfg(&h, &r["id"])["adopt"]["mode"], "managed", "{r}");
    let holder = fs::OpenOptions::new().read(true).write(true).open(d2.join("world/session.lock")).unwrap();
    holder.lock().unwrap();
    let out = h.call("/api/start", &json!({"id": r["id"]}));
    assert!(err(&out).contains("正在使用"), "開機前要發現世界被別的程式占用：{out}");
    drop(holder);

    // 連結路徑：資料夾本身是 junction／symlink → 只登記
    let real = fixture("真正 位置");
    put(&real, "server.jar", &paper_jar("1.21.11", 21));
    write_script(&real, "java -jar server.jar nogui");
    let link = real.parent().unwrap().join("連結 入口");
    #[cfg(windows)]
    {
        let ok = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap();
        assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let v = adopt::inspect(&link, None).unwrap();
    assert_eq!(v["mode"], "inventory_only", "{v}");
    assert!(v["reason"].as_str().unwrap().contains("連結"), "{v}");
    let canon = PathBuf::from(v["canonical_root"].as_str().unwrap());
    assert!(canon.ends_with("真正 位置"), "canonical root 要解析到真正位置：{canon:?}");
}

/// Windows：真的另一個程序（PowerShell）鎖住 session.lock，模擬外部 Java 正在跑這個世界。
#[cfg(windows)]
#[test]
fn external_process_holding_world_lock_is_detected() {
    let d = fixture("外部 PowerShell");
    put(&d, "server.jar", &paper_jar("1.21.11", 21));
    put(&d, "world/session.lock", b"x");
    write_script(&d, "java -jar server.jar nogui");
    let lock = d.join("world/session.lock");
    let script = format!("$f=[IO.File]::Open('{}','Open','ReadWrite','ReadWrite');$f.Lock(0,[long]::MaxValue);[Console]::Out.WriteLine('locked');[Console]::Out.Flush();Start-Sleep -Seconds 30", lock.display().to_string().replace('\'', "''"));
    let mut child = std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
    assert_eq!(line.trim(), "locked");
    let v = adopt::inspect(&d, None).unwrap();
    child.kill().ok();
    child.wait().ok();
    assert_eq!(v["mode"], "inventory_only", "{v}");
    assert!(v["reason"].as_str().unwrap().contains("正在使用"), "{v}");
}

#[test]
fn paper_world_layouts_and_extra_worlds_are_not_lost() {
    let d = fixture("世界 布局");
    put(&d, "server.jar", &paper_jar("26.3", 25));
    write_script(&d, "java -jar server.jar nogui");
    put(&d, "server.properties", b"level-name=world\n");
    put(&d, "world/level.dat", b"overworld");
    put(&d, "world/region/r.0.0.mca", b"o");
    put(&d, "world/dimensions/minecraft/the_nether/region/r.0.0.mca", b"new-nether"); // 新版 dimensions 布局
    put(&d, "world/dimensions/minecraft/the_end/region/r.0.0.mca", b"new-end");
    put(&d, "world_nether/DIM-1/region/r.0.0.mca", b"old-nether"); // 舊版三資料夾布局
    put(&d, "world_the_end/DIM1/region/r.0.0.mca", b"old-end");
    put(&d, "creative/level.dat", b"extra"); // 插件建立的額外世界
    put(&d, "creative/region/r.0.0.mca", b"extra-chunks");
    put(&d, "plugins/Multiverse-Core/worlds.yml", b"creative: {}\n");

    let v = adopt::inspect(&d, None).unwrap();
    assert_eq!(v["coverage"]["covered"], json!(["world", "world_nether", "world_the_end"]), "{v}");
    let uncovered: Vec<&str> = v["coverage"]["uncovered"].as_array().unwrap().iter().map(|u| u["name"].as_str().unwrap()).collect();
    assert_eq!(uncovered, ["creative"], "{v}");
    let layouts: Vec<String> = v["worlds"].as_array().unwrap().iter().map(|w| w["layout"].as_str().unwrap_or("").to_string()).collect();
    assert!(layouts.iter().any(|l| l.contains("dimensions")), "要辨識新版 dimensions 布局：{layouts:?}");

    let root = base().join(format!("adopt-backups-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let b = backup_world_to(&d, &root, 5).unwrap();
    let saved = PathBuf::from(b["path"].as_str().unwrap());
    for rel in ["world/dimensions/minecraft/the_nether/region/r.0.0.mca", "world/dimensions/minecraft/the_end/region/r.0.0.mca",
                "world_nether/DIM-1/region/r.0.0.mca", "world_the_end/DIM1/region/r.0.0.mca"] {
        assert!(saved.join(rel).is_file(), "備份要涵蓋 {rel}");
    }
    let unc: Vec<&str> = b["coverage"]["uncovered"].as_array().unwrap().iter().map(|u| u["name"].as_str().unwrap()).collect();
    assert_eq!(unc, ["creative"], "備份結果要明列沒涵蓋的額外世界：{b}");

    let extra_before = manifest(&d.join("creative"));
    put(&d, "world/dimensions/minecraft/the_nether/region/r.0.0.mca", b"changed");
    restore_world(&d, &root, b["name"].as_str().unwrap()).unwrap();
    assert_eq!(fs::read(d.join("world/dimensions/minecraft/the_nether/region/r.0.0.mca")).unwrap(), b"new-nether");
    assert_eq!(manifest(&d.join("creative")), extra_before, "額外世界不能被刪除或搬移");
    assert!(d.join("plugins/Multiverse-Core/worlds.yml").is_file());

    // 自訂 level-name 放在子資料夾：平台備份不涵蓋，要明講，不能假裝備份成功
    let n = fixture("巢狀 世界");
    put(&n, "server.jar", &paper_jar("1.21.11", 21));
    put(&n, "server.properties", b"level-name=worlds/survival\n");
    put(&n, "worlds/survival/level.dat", b"nested");
    let v = adopt::inspect(&n, None).unwrap();
    let unc: Vec<&str> = v["coverage"]["uncovered"].as_array().unwrap().iter().map(|u| u["name"].as_str().unwrap()).collect();
    assert!(unc.contains(&"worlds/survival"), "{v}");
    let r = backup_world_to(&n, &root.join("nested"), 5);
    assert!(r.is_err(), "世界在子資料夾時備份要拒絕，不能回報成功：{r:?}");
    assert!(n.join("worlds/survival/level.dat").is_file());

    // 根目錄剛好也有一個同名的舊資料夾：它不是現役世界，不能拿來備份，也不能列為已涵蓋
    put(&n, "survival/level.dat", b"stale");
    let v = adopt::inspect(&n, None).unwrap();
    assert_eq!(v["coverage"]["covered"], json!([]), "{v}");
    assert!(v["coverage"]["backup_blocked"].is_string(), "{v}");
    assert!(backup_world_to(&n, &root.join("nested2"), 5).is_err(), "同名舊資料夾不能被當成世界備份");
}

/// 26.x 模組服的 Java 需求要讀安裝器留下的官方檔，不能當成未知而挑到較舊的 Java（2026-12-07 真服實測）。
#[test]
fn modloader_java_comes_from_official_server_jar() {
    for (tag, args, loader) in [
        ("forge", "net/minecraftforge/forge/26.3-66.1.9", "Forge"),
        ("neoforge", "net/neoforged/neoforge/26.3.0.119", "NeoForge"),
    ] {
        let d = fixture(&format!("modloader-java-{tag}"));
        std::fs::create_dir_all(d.join("libraries").join(args)).unwrap();
        for f in ["run.bat", "run.sh"] {
            let os = if f == "run.bat" { "win" } else { "unix" };
            std::fs::write(d.join(f), format!("java @user_jvm_args.txt @libraries/{args}/{os}_args.txt\n")).unwrap();
        }
        let jars = d.join("libraries/net/minecraft/server/26.3");
        std::fs::create_dir_all(&jars).unwrap();
        // 別的版本的殘留檔不能拿來當答案
        std::fs::write(jars.join("a-old.jar"), zip(&[("version.json", br#"{"id":"1.20.1","java_version":17}"#)])).unwrap();
        std::fs::write(jars.join("server-26.3.jar"), zip(&[("version.json", br#"{"id":"26.3","java_version":25}"#)])).unwrap();
        let v = mc_hub_core::adopt::inspect(&d, None).unwrap();
        assert_eq!((v["loader"].as_str(), v["java_min"].as_u64()), (Some(loader), Some(25)), "{v}");
        assert_eq!(mc_hub_core::create::inspect_server(&d)["java"], 25);
    }
}
