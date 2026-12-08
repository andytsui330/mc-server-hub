use mc_hub_core::hub::Hub;
use serde_json::json;
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(windows)]
#[test]
fn player_files_reject_parent_junctions() {
    let root = std::env::temp_dir().join(format!(
        "mchub-p1-player-link-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let real = root.join("actual");
    fs::create_dir_all(&real).unwrap();
    let link = root.join("linked");
    assert!(
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .output()
            .unwrap()
            .status
            .success()
    );
    let r = mc_hub_core::players::change(
        &link,
        &json!({"action":"op","name":"Andy","uuid":"12345678-1234-1234-1234-123456789abc","confirm":true}),
    );
    assert!(r.is_err());
    assert!(!real.join("ops.json").exists());
}

#[test]
fn offline_management_backs_up_preserves_and_validates() {
    let root = std::env::temp_dir().join(format!(
        "mchub-p1-players-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let srv = root.join("server");
    fs::create_dir_all(&srv).unwrap();
    fs::write(srv.join("start.bat"), "java -jar server.jar nogui\n").unwrap();
    fs::write(srv.join("start.sh"), "java -jar server.jar nogui\n").unwrap();
    fs::write(srv.join("server.properties"), "server-port=48998\n").unwrap();
    let hub = Hub::new(&root.join("data")).unwrap();
    let id = hub.call("/api/add", &json!({"dir":srv}))["id"].clone();
    let uuid = "12345678-1234-1234-1234-123456789abc";
    let original = format!(
        r#"[{{"uuid":"{uuid}","name":"Andy","level":2,"bypassesPlayerLimit":true,"future":42}}]"#
    );
    fs::write(srv.join("ops.json"), &original).unwrap();
    let list = hub.call("/api/players", &json!({"id":id}));
    assert_eq!(list["ops"][0]["name"], "Andy");
    let action = |action: &str, name: &str| {
        hub.call(
            "/api/players/action",
            &json!({"id":id,"action":action,"name":name,"uuid":uuid,"confirm":true}),
        )
    };
    assert_eq!(action("deop", "Andy")["ok"], true);
    assert_eq!(
        fs::read_to_string(srv.join("ops.json.bak")).unwrap(),
        original
    );
    assert_eq!(action("whitelist-add", "Andy")["ok"], true);
    assert_eq!(action("ban", "Andy")["ok"], true);
    assert_eq!(action("pardon", "Andy")["ok"], true);
    assert!(action("op", "@a")["error"].is_string());
    assert!(action("op", "Andy\nstop")["error"].is_string());
    assert!(action("kick", "Andy")["error"].is_string());
    fs::write(srv.join("ops.json"), "{broken").unwrap();
    assert!(action("op", "Andy")["error"].is_string());
    assert_eq!(fs::read_to_string(srv.join("ops.json")).unwrap(), "{broken");
    assert!(hub.begin_update().is_ok());
    assert!(action("op", "Andy")["error"].is_string());
    hub.finish_update();
}

/// 遊戲正在寫名單時讀到一半，不能誤報成檔案損壞；真的損壞仍要擋下且不改檔（2026-12-07 真服實測）。
#[test]
fn half_written_list_is_read_again_before_reporting_damage() {
    let base = std::env::temp_dir().join(format!("mchub-half-written-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let d = mc_hub_core::adopt::canonical(&base).unwrap();
    let file = d.join("usercache.json");
    let full = r#"[{"name":"Friend_1","uuid":"00000000-0000-0000-0000-000000000001"}]"#;
    std::fs::write(&file, &full[..20]).unwrap();
    let writer = { let file = file.clone(); std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(120)); std::fs::write(file, full).unwrap(); }) };
    let got = mc_hub_core::players::read(&d);
    writer.join().unwrap();
    assert_eq!(got.unwrap()["known"][0]["name"], "Friend_1");
    std::fs::write(&file, &full[..20]).unwrap();
    assert!(mc_hub_core::players::read(&d).unwrap_err().msg.contains("格式損壞"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), &full[..20]);
}
