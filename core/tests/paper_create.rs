//! 任務 2：Paper 新建全流程。下載用可注入的假回應；首次開機用假 Java（印出 Paperclip／Done 訊息的小腳本），
//! 不連網、不執行任何真的 Paper 或第三方 JAR。
use mc_hub_core::create::{self, FirstStart, Progress};
use mc_hub_core::hub::Hub;
use mc_hub_core::paper::{PaperRelease, ASSET_BASE};
use mc_hub_core::server::Server;
use mc_hub_core::{net, platform};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use std::{fs, sync::atomic::{AtomicU64, Ordering}};

static NEXT: AtomicU64 = AtomicU64::new(0);
fn temp(tag: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var_os("MCHUB_DATA_DIR").expect("isolated MCHUB_DATA_DIR required"));
    assert!(fs::canonicalize(&base).unwrap().starts_with(fs::canonicalize(std::env::temp_dir()).unwrap()));
    let d = base.join(format!("paper-create-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&d).unwrap();
    d
}

const JAR: &[u8] = b"fake paper jar used only by tests";

fn release() -> PaperRelease {
    let sha = format!("{:x}", Sha256::digest(JAR));
    PaperRelease {
        minecraft: "1.21.11".into(), build: 132, channel: "STABLE".into(), support: "UNSUPPORTED".into(), java_min: 21,
        url: format!("{ASSET_BASE}{sha}/paper-1.21.11-132.jar"), sha256: sha, size: JAR.len() as u64,
    }
}

fn request(parent: &Path, name: &str) -> Value {
    json!({"eula": true, "java_confirmed": true, "name": name, "loader": "paper", "ram_gb": 2,
           "parent": parent.display().to_string(), "version": "1.21.11"})
}

/// 假 Java：`-version` 回報 Java 21；其他參數時照 mode 模擬 Paper 首次開機。
fn fake_java(dir: &Path, mode: &str) -> PathBuf {
    let win = platform::OS == platform::Os::Win;
    let (ready, fail) = if win {
        ("echo Done (3.2s)! For help, type \"help\"\r\nset /p line=\r\necho Stopping the server\r\nexit /b 0\r\n",
         "echo java.net.UnknownHostException: piston-data.mojang.com\r\necho Failed to download original game jar\r\nexit /b 1\r\n")
    } else {
        ("echo 'Done (3.2s)! For help, type \"help\"'\nread line\necho 'Stopping the server'\nexit 0\n",
         "echo 'java.net.UnknownHostException: piston-data.mojang.com'\necho 'Failed to download original game jar'\nexit 1\n")
    };
    let body = if mode == "ready" { ready } else { fail };
    if win {
        let p = dir.join(format!("fake-java-{mode}.bat"));
        fs::write(&p, format!("@echo off\r\nif \"%~1\"==\"-version\" goto version\r\necho [Paperclip] Downloading mojang_1.21.11.jar\r\n{body}:version\r\necho openjdk version \"21.0.8\" 2025-07-15 LTS\r\nexit /b 0\r\n")).unwrap();
        p
    } else {
        let p = dir.join(format!("fake-java-{mode}.sh"));
        fs::write(&p, format!("#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo 'openjdk version \"21.0.8\" 2025-07-15 LTS'; exit 0; fi\necho '[Paperclip] Downloading mojang_1.21.11.jar'\n{body}")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }
}

fn job() -> Mutex<Progress> {
    Mutex::new(Progress::default())
}

fn ok_download(url: &str, path: &Path, sum: &net::Checksum, size: u64, progress: &mut dyn FnMut(f64)) -> mc_hub_core::Result<()> {
    let r = release();
    assert_eq!((url, size), (r.url.as_str(), r.size));
    net::save_stream(JAR, path, size, Some(sum), progress)
}

#[test]
fn paper_create_requires_eula_and_confirmed_java() {
    let parent = temp("eula");
    let mut req = request(&parent, "紙服 測試");
    req["eula"] = json!(false);
    assert!(create::plan(&req).unwrap_err().contains("EULA"), "一定要使用者本人勾選 EULA");
    let mut req = request(&parent, "紙服 測試");
    req.as_object_mut().unwrap().remove("java_confirmed");
    assert!(create::plan(&req).unwrap_err().contains("Java"), "Paper 要先確認要用的 Java");
    req["java_confirmed"] = json!("true");
    assert!(create::plan(&req).is_err(), "只認 true");

    let mut plan = create::plan(&request(&parent, "紙服 測試")).unwrap();
    assert_eq!((plan.loader, plan.paper.as_ref()), ("paper", None));
    // 沒有後端鎖定的 Paper 版本：不建立
    let called = RefCell::new(false);
    let r = create::create_paper_with(&plan, &job(), &[], &[], |_, _, _, _, _| {
        *called.borrow_mut() = true;
        Ok(())
    });
    assert!(r.is_err() && !*called.borrow() && !plan.target.exists());

    // Java 不夠（要 21，只有 17）：不下載、不建資料夾、附下載說明
    plan.paper = Some(release());
    let java17 = vec![(17u32, parent.join("java17"))];
    let e = create::create_paper_with(&plan, &job(), &[], &java17, |_, _, _, _, _| {
        *called.borrow_mut() = true;
        Ok(())
    })
    .unwrap_err();
    assert!(e.msg.contains("Java 21") && e.help_url.is_some(), "{e:?}");
    assert!(!*called.borrow() && !plan.target.exists());

    // 經過平台入口：沒勾 EULA、或拿不出後端鎖定的版本代號，都不會建立也不會開機
    let data = temp("eula-hub");
    let hub = Hub::new(&data).unwrap();
    let mut body = request(&parent, "紙服 平台");
    body["eula"] = json!(false);
    assert!(hub.call("/api/create", &body)["error"].as_str().unwrap().contains("EULA"));
    let mut body = request(&parent, "紙服 平台");
    body["paper_token"] = json!("forged-token");
    body["paper"] = release().to_json();
    let e = hub.call("/api/create", &body);
    assert!(e["error"].as_str().unwrap().contains("Paper"), "{e}");
    let state = hub.call("/api/state", &json!({}));
    let server_started = !state["servers"].as_array().unwrap().is_empty() || !state["job"].is_null();
    assert!(!server_started, "{state}");
    assert!(!parent.join("紙服 平台").exists());
}

#[test]
fn paper_create_pins_download_and_records_release() {
    let parent = temp("pin");
    let java = fake_java(&parent, "ready");
    let found = vec![(21u32, java.clone())];
    let mut plan = create::plan(&request(&parent, "紙服 鎖版")).unwrap();
    plan.paper = Some(release());
    let seen = RefCell::new(Vec::new());

    // 第一次：下載中斷 → 失敗，清掉這次新建的資料夾
    let e = create::create_paper_with(&plan, &job(), &[], &found, |url, _, sum, size, _| {
        seen.borrow_mut().push((url.to_string(), format!("{sum:?}"), size));
        Err(mc_hub_core::UserError::new("下載不完整（網路可能中斷了），請再試一次。"))
    })
    .unwrap_err();
    assert!(e.msg.contains("不完整"));
    assert!(!plan.target.exists(), "失敗不留半成品");

    // 重試：同一份鎖定的 build／SHA-256／大小
    let made = create::create_paper_with(&plan, &job(), &[25565], &found, |url, path, sum, size, progress| {
        seen.borrow_mut().push((url.to_string(), format!("{sum:?}"), size));
        ok_download(url, path, sum, size, progress)
    })
    .unwrap();
    let seen = seen.into_inner();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], seen[1], "重試必須沿用相同 build 與 SHA");
    let r = release();
    assert_eq!(seen[1], (r.url.clone(), format!("{:?}", net::Checksum::Sha256(r.sha256.clone())), r.size));

    assert_eq!((made.loader, made.label.as_str(), made.java_need), ("Paper", "1.21.11 · Paper", 21));
    assert_eq!(made.paper, Some(r.to_json()), "平台紀錄要存精確來源、build、hash 與最低 Java");
    assert_ne!(made.port, 25565, "登記過的連接埠要跳過");
    let d = &plan.target;
    assert_eq!(fs::read(d.join("paper-1.21.11-132.jar")).unwrap(), JAR);
    let script = fs::read_to_string(d.join(made.bat)).unwrap();
    assert!(script.contains("-jar paper-1.21.11-132.jar nogui") && script.contains(&java.display().to_string()), "{script}");
    assert!(fs::read_to_string(d.join("server.properties")).unwrap().contains(&format!("server-port={}", made.port)));
    assert!(mc_hub_core::server::launch::eula_agreed(d));
    assert!(!d.join("plugins").exists() || d.join("plugins").read_dir().unwrap().next().is_none(), "不預裝任何插件");

    // 版本與遊戲版本不符：拒絕
    let mut other = create::plan(&request(&parent, "紙服 錯版")).unwrap();
    other.version = "1.21.10".into();
    other.paper = Some(release());
    assert!(create::create_paper_with(&other, &job(), &[], &found, ok_download).is_err());
    assert!(!other.target.exists());
}

#[test]
fn downloaded_jar_is_not_ready_server() {
    let parent = temp("ready");
    for (mode, want_ready) in [("fail", false), ("ready", true)] {
        let java = fake_java(&parent, mode);
        let mut plan = create::plan(&request(&parent, &format!("紙服 {mode}"))).unwrap();
        plan.paper = Some(release());
        let made = create::create_paper_with(&plan, &job(), &[], &[(21, java)], ok_download).unwrap();
        let s = Server::new(json!({"id": format!("p-{mode}"), "name": mode, "dir": plan.target.display().to_string(),
                                   "bat": made.bat, "version": made.label, "loader": "Paper", "java_need": 21}));
        assert!(!s.saw_ready(), "JAR 已下載不等於伺服器可玩");
        s.start(Some(21)).unwrap_or_else(|e| panic!("{mode}: {e:?}"));
        let got = create::wait_first_ready(&s, Duration::from_millis(50), Duration::from_secs(60));
        match (&got, want_ready) {
            (FirstStart::Ready, true) => {
                assert!(s.saw_ready());
                s.stop().unwrap();
                for _ in 0..200 {
                    if s.snapshot()["state"] == "stopped" { break; }
                    std::thread::sleep(Duration::from_millis(50));
                }
                assert_eq!(s.snapshot()["state"], "stopped");
            }
            (FirstStart::NotReady(msg), false) => {
                assert!(msg.contains("第一次開機沒有完成"), "{msg}");
                assert!(msg.contains("原版遊戲檔") && msg.contains("下載"), "Paperclip 的首啟下載失敗要單獨說明：{msg}");
                assert!(msg.contains("不用重建"), "{msg}");
                assert!(!s.saw_ready());
                assert_eq!(s.snapshot()["state"], "stopped");
            }
            other => panic!("{mode}: {other:?}"),
        }
    }
}

#[test]
fn other_server_creation_stays_compatible() {
    let parent = temp("compat");
    for loader in ["vanilla", "fabric", "forge", "neoforge"] {
        let req = json!({"eula": true, "name": format!("舊類型 {loader}"), "loader": loader, "ram_gb": "4",
                         "parent": parent.display().to_string(), "version": "1.21.1"});
        let plan = create::plan(&req).unwrap_or_else(|e| panic!("{loader}: {e}"));
        assert_eq!((plan.loader, plan.ram, plan.paper.as_ref()), (loader, 4, None), "{loader} 不需要 Java 確認或 Paper 版本");
        assert_eq!(plan.target, parent.join(format!("舊類型 {loader}")));
        // Paper 專用流程不接受其他類型
        assert!(create::create_paper_with(&plan, &job(), &[], &[], ok_download).is_err());
        assert!(!plan.target.exists());
    }
    let bad = json!({"eula": true, "name": "x", "loader": "spigot", "ram_gb": 4, "parent": parent.display().to_string(), "version": "1.21.1"});
    assert_eq!(create::plan(&bad).unwrap_err(), "類型只能選原版、Paper、Fabric、Forge 或 NeoForge");
    let mut forge = bad.clone();
    forge["loader"] = json!("forge");
    forge["name"] = json!("驚嘆號!");
    assert!(create::plan(&forge).unwrap_err().contains("驚嘆號"));
    // 平台入口的既有回應不變
    let hub = Hub::new(&temp("compat-hub")).unwrap();
    let mut no_eula = bad.clone();
    no_eula["loader"] = json!("vanilla");
    no_eula["eula"] = json!(false);
    assert_eq!(hub.call("/api/create", &no_eula), json!({"error": "要先勾選同意 Minecraft 授權合約（EULA）才能建立"}));
    assert_eq!(hub.call("/api/state", &json!({}))["job"], Value::Null);
}
