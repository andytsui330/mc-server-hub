// macOS 專屬行為：/tmp、/var 本身就是指向 /private 的連結，冒號是合法檔名。
#![cfg(target_os = "macos")]
use mc_hub_core::{fs_safe, java, java_install, platform, plugins, voicechat};
use std::fs;
use std::path::{Path, PathBuf};

/// 同一個資料夾的兩種寫法：(實際路徑 /private/…, 經過系統連結的路徑 /tmp/… 或 /var/…)。
fn aliased(name: &str) -> (PathBuf, PathBuf) {
    let base = fs::canonicalize(std::env::temp_dir()).unwrap();
    let real = base.join(format!("mchub-mac-{name}-{}", std::process::id()));
    fs::create_dir(&real).unwrap();
    let alias = Path::new("/").join(real.strip_prefix("/private").expect("macOS 暫存資料夾應在 /private 底下"));
    assert_ne!(real, alias);
    assert_eq!(fs::canonicalize(&alias).unwrap(), real);
    (real, alias)
}

#[test]
fn server_root_behind_system_link_and_colon_names_work() {
    let (real, alias) = aliased("root");
    let target = fs_safe::child(&alias, Path::new("whitelist.json")).unwrap();
    fs_safe::write_atomic(&target, b"[]").unwrap();
    assert_eq!(fs::read(real.join("whitelist.json")).unwrap(), b"[]");

    let colon = fs_safe::child(&alias, Path::new("world/12:30.txt")).unwrap();
    fs::create_dir(real.join("world")).unwrap();
    fs_safe::write_atomic(&colon, b"ok").unwrap();
    assert_eq!(fs::read(real.join("world/12:30.txt")).unwrap(), b"ok");

    // 伺服器資料夾「裡面」的連結仍要擋
    std::os::unix::fs::symlink("/private/tmp", real.join("plugins")).unwrap();
    assert!(fs_safe::child(&alias, Path::new("plugins/x.jar")).is_err());
    fs::remove_dir_all(real).unwrap();
}

#[test]
fn plugins_and_voice_stop_with_reason_when_parent_is_a_link() {
    let (real, alias) = aliased("parent-link");
    fs::create_dir(real.join("plugins")).unwrap();
    fs::write(real.join("server.properties"), b"server-port=25565\n").unwrap();
    let errors = [
        plugins::list_installed(&alias).unwrap_err(),
        voicechat::existing_install(&alias, "paper").unwrap_err(),
        voicechat::inspect_config(&alias, "paper", b"server-port=25565\n").unwrap_err(),
    ];
    for e in errors {
        assert!(e.msg.contains("包含捷徑連結"), "{}", e.msg);
    }
    assert_eq!(fs::read_dir(&real).unwrap().count(), 2, "停止時不能寫入任何檔案");
    // 改用實際路徑就能用
    plugins::list_installed(&real).unwrap();
    voicechat::existing_install(&real, "paper").unwrap();
    voicechat::inspect_config(&real, "paper", b"server-port=25565\n").unwrap();
    fs::remove_dir_all(real).unwrap();
}

/// 真下載並安裝 Temurin（約 200 MB），只裝進 TMPDIR：
/// cargo test -p mc-hub-core --test mac_platform -- --ignored --nocapture
#[test]
#[ignore]
fn live_temurin_install_runs_on_this_mac() {
    let (data, _) = aliased("temurin");
    let release = java_install::resolve_temurin(21, platform::OS, platform::mac_arch()).unwrap();
    println!("{release:?}");
    let exe = java_install::install_temurin(&data, &release, true, &mut |_| {}).unwrap();
    println!("{}", exe.display());
    assert!(exe.ends_with("Contents/Home/bin/java"));
    assert_eq!(java::java_major(&exe), Some(21));
    assert_eq!(java_install::installed_java(&data, 21), vec![(21, exe.clone())]);
    assert!(java::available_javas(&data).contains(&(21, exe)));
    fs::remove_dir_all(data).unwrap();
}
