//! 2.0.2 把 Paper 1.21（資料夾自帶 libraries/net/neoforged 改名工具）記成 NeoForge；升到 2.1.0 開機要自動改正。
use mc_hub_core::hub::Hub;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

fn temp(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let d = std::env::temp_dir().join(format!("mchub-paperfix-{name}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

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

/// Mac 驗收重現素材的樣子：真 Paper 1.21.11＋自帶的 neoforged 工具、沒有 neoforged/neoforge 本體。
fn paper_folder(d: &Path) {
    let list = format!("{}\t1.21.11\t1.21.11/paper-1.21.11.jar\n", "3".repeat(64));
    write_jar(&d.join("paper-1.21.11-55.jar"), &[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: io.papermc.paperclip.Main\r\n\r\n"), ("META-INF/versions.list", list.as_bytes()), ("version.json", br#"{"id":"1.21.11","java_version":21}"#)]);
    for t in ["AutoRenamingTool/2.0.3", "installertools/2.1.2", "javadoctor/2.0.4", "srgutils/1.0.0"] {
        fs::create_dir_all(d.join("libraries/net/neoforged").join(t)).unwrap();
    }
    fs::write(d.join(mc_hub_core::platform::start_script_name(mc_hub_core::platform::OS)), "java -Xmx2G -jar paper-1.21.11-55.jar nogui\n").unwrap();
}

fn backups(data: &Path) -> Vec<PathBuf> {
    fs::read_dir(data).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("config.before-paper-fix-")).collect()
}

#[test]
fn upgrade_fixes_paper_recorded_as_neoforge_and_keeps_everything_else() {
    let data = temp("data");
    let paper = temp("升級測試Paper");
    paper_folder(&paper);
    let neo = temp("真NeoForge");
    fs::create_dir_all(neo.join("libraries/net/neoforged/neoforge/21.1.266")).unwrap();
    fs::create_dir_all(neo.join("libraries/net/neoforged/AutoRenamingTool/2.0.3")).unwrap();
    // 真 NeoForge 資料夾裡就算剛好有個 paper JAR，有本體就不動
    write_jar(&neo.join("paper-stray.jar"), &[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: io.papermc.paperclip.Main\r\n\r\n")]);
    let gone = data.join("已刪除的資料夾");
    // 2.0.2 格式的 config.json
    let old = json!({"servers": [
        {"id": "sPaper", "name": "升級測試Paper", "version": "1.21.11 · NeoForge", "dir": paper.display().to_string(), "bat": "start.bat", "loader": "NeoForge", "java_need": 21, "accent": "#7c9cff", "address": "", "future": {"keep": true}},
        {"id": "sNeo", "name": "真 NeoForge", "version": "1.21.1 · NeoForge", "dir": neo.display().to_string(), "bat": "start.bat", "loader": "NeoForge"},
        {"id": "sGone", "name": "資料夾不見了", "version": "1.21.1 · NeoForge", "dir": gone.display().to_string(), "bat": "start.bat", "loader": "NeoForge"}
    ], "update_check": false, "zzz": 1});
    let old_text = serde_json::to_string_pretty(&old).unwrap();
    fs::write(data.join("config.json"), &old_text).unwrap();

    let hub = Hub::new(&data).unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(data.join("config.json")).unwrap()).unwrap();
    let mut want = old.clone();
    want["servers"][0]["loader"] = json!("Paper");
    want["servers"][0]["version"] = json!("1.21.11 · Paper");
    assert_eq!(saved, want, "只改記錯那台的 loader 與版本標籤，其他台、其他欄位與順序都不動");
    let b = backups(&data);
    assert_eq!(b.len(), 1);
    assert_eq!(fs::read_to_string(&b[0]).unwrap(), old_text, "改之前的整份原檔要留著");

    let state = hub.call("/api/state", &json!({}));
    let s = state["servers"].as_array().unwrap().iter().find(|s| s["id"] == "sPaper").unwrap();
    assert_eq!(s["loader"], "Paper");
    assert_eq!(s["version"], "1.21.11 · Paper");
    // 模組安裝那條路不能再把 NeoForge 模組裝進 Paper（就算畫面送 neoforge 也一樣）
    let r = hub.call("/api/mods/search", &json!({"id": "sPaper", "loader": "neoforge", "query": "jei"}));
    assert!(r["error"].as_str().unwrap_or("").contains("Paper"), "{r}");
    let r = hub.call("/api/mods/plan", &json!({"id": "sPaper"}));
    assert!(r["error"].as_str().unwrap_or("").contains("Paper"), "{r}");

    // 第二次開：沒有要改的，不再多留備份
    drop(hub);
    Hub::new(&data).unwrap();
    assert_eq!(backups(&data).len(), 1);
}
