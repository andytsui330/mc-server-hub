// 任務 11：真官方服務抽測（Paper Fill v3、Modrinth、Simple Voice Chat）與真 Paper 測試服。平常不跑（#[ignore]），結果跟離線 fixture 分開存。
// 跑法（PowerShell，先設 MCHUB_DATA_DIR 到 TEMP）：
//   $env:MCHUB_LIVE_EVIDENCE = "<證據資料夾>"; cargo test -p mc-hub-core --test official_live --locked -- --ignored --nocapture --test-threads=1
// 可選 MC_REAL_VERSION=1.21.x 指定遊戲版本（預設：Paper 最新版裡 SVC 有 Paper 與 Fabric 配對的第一個）。
// 範圍：
//  - official_api_smoke：只連官方 API 與下載，不執行任何下載到的 JAR。Paper JAR 與 SVC 插件經平台核對 SHA 後落地到 TEMP 假服。
//  - paper_svc_live_server：從零建一台真的 Paper 測試服（TEMP，正式建服流程含第一次開機），裝 SVC 插件後開機，
//    用平台的原生 UDP 檢測打真的 SVC，再測插件更新、停用、啟用。全程不碰真服、正式設定、防火牆或路由器。
//    注意：正式建服流程的第一次開機（還沒有插件）跟一般使用者一樣聽所有網卡，約 20 秒後由測試關機；
//    之後才把 server-ip 設成 127.0.0.1（開機前確認寫進 server.properties），裝了 SVC 的每次開機都只綁本機，
//    語音服務啟動後再確認它的有效綁定位址是 127.0.0.1。
use mc_hub_core::hub::Hub;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn data_dir(tag: &str) -> PathBuf {
    let root = std::env::var_os("MCHUB_DATA_DIR").map(PathBuf::from).expect("要先把 MCHUB_DATA_DIR 設到 TEMP");
    // 先檢查再建立：用已存在的最近上層資料夾判斷，避免設錯時在 TEMP 外面建出資料夾
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let mut existing = root.clone();
    while !existing.exists() {
        assert!(existing.pop(), "MCHUB_DATA_DIR 要是完整路徑：{}", root.display());
    }
    assert!(root.is_absolute() && existing.canonicalize().unwrap().starts_with(&temp), "MCHUB_DATA_DIR 一定要在 TEMP 底下：{}", root.display());
    std::fs::create_dir_all(&root).unwrap();
    let d = root.join(format!("{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn evidence(name: &str, v: &Value) {
    if let Some(dir) = std::env::var_os("MCHUB_LIVE_EVIDENCE") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(Path::new(&dir).join(name), serde_json::to_string_pretty(v).unwrap()).unwrap();
    }
}

fn ok(hub: &Arc<Hub>, path: &str, body: Value) -> Value {
    let r = hub.call(path, &body);
    assert!(r.get("error").is_none(), "{path} {body} → {r}");
    r
}

fn wait(what: &str, secs: u64, mut f: impl FnMut() -> Option<Value>) -> Value {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "等太久：{what}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn snapshot(hub: &Arc<Hub>, id: &str) -> Value {
    hub.call("/api/state", &json!({}))["servers"].as_array().unwrap().iter().find(|s| s["id"] == id).cloned().unwrap()
}

fn wait_maintenance(hub: &Arc<Hub>, id: &str, what: &str) -> Value {
    let m = wait(what, 300, || Some(snapshot(hub, id)["maintenance"].clone()).filter(|m| m["busy"] == false && !m.is_null()));
    assert_eq!(m["ok"], true, "{what}：{m}");
    m
}

/// SVC 有 Paper 與 Fabric 兩邊配對的遊戲版本（照 Paper 版本清單由新到舊找）。
fn pick_version(hub: &Arc<Hub>) -> (String, Value, Value) {
    let versions = ok(hub, "/api/paper/catalog", json!({}))["versions"].as_array().unwrap().clone();
    assert!(!versions.is_empty(), "Paper 版本清單是空的");
    let wanted = std::env::var("MC_REAL_VERSION").ok();
    for v in versions.iter().filter_map(Value::as_str).filter(|v| wanted.as_deref().is_none_or(|w| w == *v)).take(6) {
        let Ok(list) = mc_hub_core::net::fetch_json_from(&mc_hub_core::voicechat::versions_url(v).unwrap(), &mc_hub_core::net::Source::Modrinth) else { continue };
        let list = list.as_array().cloned().unwrap_or_default();
        let paper = mc_hub_core::voicechat::resolve_pair_for(v, "paper", &list, None);
        let fabric = mc_hub_core::voicechat::resolve_pair_for(v, "fabric", &list, None);
        if let (Ok(p), Ok(f)) = (paper, fabric) {
            return (v.to_string(), p, f);
        }
    }
    panic!("找不到 SVC 有 Paper＋Fabric 配對的 Paper 版本（看了前 6 個）")
}

fn java_for(min: u64) -> PathBuf {
    mc_hub_core::java::installed_javas().into_iter().filter(|(m, _)| u64::from(*m) >= min).map(|(_, p)| p).next().unwrap_or_else(|| panic!("本機沒有 Java {min} 以上"))
}

/// 測試中途失敗時把這個 Hub 的每一台測試服關掉，不留下 Java 行程（先正常 stop，60 秒還沒停就強制結束）。
/// 在建服之前就設好，建服本身逾時也會清。
struct StopOnPanic(Arc<Hub>);
impl Drop for StopOnPanic {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        // 建服工作還在下載或第一次開機：等它結束（最多 3 分鐘）才關，免得之後才開出 Java
        let end = Instant::now() + Duration::from_secs(180);
        while Instant::now() < end && self.0.call("/api/state", &json!({}))["job"]["state"] == "running" {
            self.0.poll();
            std::thread::sleep(Duration::from_millis(500));
        }
        let running = |h: &Arc<Hub>| -> Vec<String> {
            h.call("/api/state", &json!({}))["servers"].as_array().into_iter().flatten().filter(|s| s["state"] != "stopped").filter_map(|s| s["id"].as_str().map(String::from)).collect()
        };
        for id in running(&self.0) {
            self.0.call("/api/stop", &json!({"id": id}));
        }
        let end = Instant::now() + Duration::from_secs(60);
        while Instant::now() < end && !running(&self.0).is_empty() {
            self.0.poll();
            std::thread::sleep(Duration::from_millis(500));
        }
        for id in running(&self.0) {
            self.0.call("/api/force", &json!({"id": id}));
        }
    }
}

/// 這次開機的主控台裡，SVC 插件是不是有載入（看不到就回 None）。
fn svc_load(list: &Value) -> Option<String> {
    assert_eq!(list["load"]["state"], "ready", "插件載入結果要是這次開機的最終結果：{list}");
    list["load"]["plugins"].as_array().expect("載入結果沒有插件清單").iter().find(|p| p["identity"] == "voicechat").and_then(|p| p["load"].as_str()).map(String::from)
}

fn poller(hub: &Arc<Hub>) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let (h, s) = (hub.clone(), stop.clone());
    std::thread::spawn(move || {
        while !s.load(Ordering::Relaxed) {
            h.poll();
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    stop
}

fn set_property(dir: &Path, key: &str, value: &str) {
    let p = dir.join("server.properties");
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    let mut lines: Vec<String> = text.lines().filter(|l| !l.starts_with(&format!("{key}="))).map(String::from).collect();
    lines.push(format!("{key}={value}"));
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
}

#[test]
#[ignore]
fn official_api_smoke() {
    let data = data_dir("official-smoke");
    let hub = Hub::new(&data).unwrap();
    let mut report = json!({"checked_at_unix": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()});

    // Paper Fill v3：版本清單、指定版本的最新穩定 build、下載與 SHA-256、最低 Java
    let (mc, svc_paper, svc_fabric) = pick_version(&hub);
    let cat = ok(&hub, "/api/paper/catalog", json!({"minecraft": mc}));
    let release = mc_hub_core::paper::PaperRelease::from_json(&cat["release"]).expect("Paper 版本資料格式不對");
    mc_hub_core::paper::check_release(&release).unwrap();
    report["paper"] = json!({"versions_head": ok(&hub, "/api/paper/catalog", json!({}))["versions"].as_array().unwrap().iter().take(8).collect::<Vec<_>>(),
        "release": cat["release"], "java": cat["java"], "support_note": cat["support_note"]});
    let srv = data.join("假 Paper 服");
    std::fs::create_dir_all(&srv).unwrap();
    let jar = srv.join(release.jar_name());
    mc_hub_core::paper::download(&release, &jar, &mut |_| {}).expect("Paper 官方下載或 SHA-256 核對失敗");
    report["paper"]["downloaded_bytes"] = json!(std::fs::metadata(&jar).unwrap().len());
    println!("Paper {mc} build {} java>={} 下載並核對 SHA-256", release.build, release.java_min);

    // SVC 配對（Modrinth 版本清單）：Paper 插件與 Fabric 模組兩邊
    report["svc_pair"] = json!({"minecraft": mc, "paper": svc_paper, "fabric": svc_fabric});
    // 最新幾個 Paper 版本（含 26.x 年份版號）各自的平台查詢與 SVC 配對結果：只記錄，失敗要是使用者看得懂的訊息、不能當掉
    let mut latest = Vec::new();
    for v in ok(&hub, "/api/paper/catalog", json!({}))["versions"].as_array().unwrap().iter().filter_map(Value::as_str).take(6) {
        let catalog = hub.call("/api/paper/catalog", &json!({"minecraft": v}));
        let list = mc_hub_core::voicechat::versions_url(v).map_err(|e| e.msg).and_then(|u| mc_hub_core::net::fetch_json_from(&u, &mc_hub_core::net::Source::Modrinth).map_err(|e| e.msg));
        let pair = |loader: &str| match &list {
            Ok(l) => mc_hub_core::voicechat::resolve_pair_for(v, loader, l.as_array().map(Vec::as_slice).unwrap_or(&[]), None).map_or_else(|e| json!({"error": e.msg}), |p| json!({"svc_version": p["svc_version"], "basis": p["basis"]})),
            Err(e) => json!({"error": e}),
        };
        latest.push(json!({"minecraft": v, "paper": catalog.get("release").map_or_else(|| json!({"error": catalog["error"]}), |r| json!({"build": r["build"], "channel": r["channel"], "support": r["support"], "java_min": r["java_min"]})),
            "svc_versions_listed": list.as_ref().map_or(0, |l| l.as_array().map_or(0, Vec::len)), "svc_paper": pair("paper"), "svc_fabric": pair("fabric")}));
    }
    report["latest_versions"] = json!(latest);

    // Modrinth 插件：把假服登記成 Paper（只看 JAR 內容，不執行），搜尋 SVC → 預覽 → 套用（真下載、核對、換檔）→ 讀 plugin.yml
    // 啟動檔依平台：Windows 認 start.bat，Mac 認 start.sh（Mac 只寫 bat 會被判成只登記）
    #[cfg(windows)]
    std::fs::write(srv.join("start.bat"), format!("@echo off\r\njava -Xmx1G -jar {} nogui\r\n", release.jar_name())).unwrap();
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let sh = srv.join("start.sh");
        std::fs::write(&sh, format!("#!/bin/sh\ncd \"$(dirname \"$0\")\"\njava -Xmx1G -jar {} nogui\n", release.jar_name())).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(srv.join("server.properties"), "server-port=25681\n").unwrap();
    let added = ok(&hub, "/api/add", json!({"dir": srv.display().to_string(), "name": "官方抽測 假 Paper"}));
    let id = added["id"].as_str().unwrap().to_string();
    assert_eq!(added["mode"], "managed", "{added}");
    let hits = ok(&hub, "/api/plugins/search", json!({"id": id, "query": "simple voice chat"}))["hits"].as_array().unwrap().clone();
    let svc = hits.iter().find(|h| h["slug"] == "simple-voice-chat").unwrap_or_else(|| panic!("Modrinth 搜不到 simple-voice-chat：{hits:?}")).clone();
    let plan = ok(&hub, "/api/plugins/plan", json!({"id": id, "project_id": svc["project_id"]}));
    ok(&hub, "/api/plugins/apply", json!({"id": id, "token": plan["token"], "confirm": true}));
    let done = wait_maintenance(&hub, &id, "Modrinth 插件安裝");
    let list = ok(&hub, "/api/plugins/list", json!({"id": id}));
    let text = list.to_string();
    assert!(text.contains("voicechat"), "插件清單看不到 voicechat：{list}");
    report["modrinth"] = json!({"search_top": hits.iter().take(5).map(|h| json!({"slug": h["slug"], "title": h["title"]})).collect::<Vec<_>>(),
        "svc_hit": svc, "plan": plan, "apply": done, "installed": list["managed"].clone()});
    report["voice_status_after_install"] = ok(&hub, "/api/voice/status", json!({"id": id}));
    report["updates"] = ok(&hub, "/api/plugins/updates", json!({"id": id}));
    evidence("official-api-smoke.json", &report);
    println!("Modrinth 搜尋／預覽／下載核對／安裝 SVC 完成（沒有執行任何 JAR）");
}

#[test]
#[ignore]
fn paper_svc_live_server() {
    let data = data_dir("official-server");
    let hub = Hub::new(&data).unwrap();
    let stop_poll = poller(&hub);
    let mut report = json!({});
    let (mc, _, _) = pick_version(&hub);
    let cat = ok(&hub, "/api/paper/catalog", json!({"minecraft": mc}));
    let java = java_for(cat["release"]["java_min"].as_u64().unwrap());
    report["java"] = json!(java.display().to_string());

    let _cleanup = StopOnPanic(hub.clone());

    // A1：從零建 Paper（正式建服流程：下載、核對、登記、第一次開機到 Ready）
    let t = Instant::now();
    ok(&hub, "/api/create", json!({"eula": true, "name": "官方實測 Paper", "loader": "paper", "java_confirmed": true, "java_path": java.display().to_string(),
        "paper_token": cat["token"], "ram_gb": 2, "parent": data.display().to_string(), "version": mc}));
    let job = wait("Paper 建服＋第一次開機", 900, || Some(hub.call("/api/state", &json!({}))["job"].clone()).filter(|j| j["state"] != "running"));
    assert_eq!(job["state"], "done", "{job}");
    let id = job["id"].as_str().unwrap().to_string();
    let dir = PathBuf::from(snapshot(&hub, &id)["dir"].as_str().unwrap());
    report["create"] = json!({"minecraft": mc, "seconds": t.elapsed().as_secs(), "job": job, "snapshot": snapshot(&hub, &id)});
    // 建服完成後平台讓伺服器保持開著（可以直接進遊戲）；這裡由測試正常關機
    assert_eq!(snapshot(&hub, &id)["state"], "running", "建服完成時伺服器應該是開著的");
    ok(&hub, "/api/stop", json!({"id": id}));
    wait("建服後關機", 180, || (snapshot(&hub, &id)["state"] == "stopped").then(|| json!(null)));
    assert!(dir.join("world").is_dir(), "第一次開機要產生世界");
    let level = std::fs::read(dir.join("world/level.dat")).unwrap();
    assert!(!level.is_empty(), "第一次開機產生的 level.dat 是空的");
    println!("Paper {mc} 從零建服＋第一次開機 {} 秒", t.elapsed().as_secs());
    // 之後的開機只綁本機；SVC 遇到本機 server-ip 會改聽所有位址，所以語音位址要先明確寫好
    std::fs::create_dir_all(dir.join("plugins/voicechat")).unwrap();
    std::fs::write(dir.join("plugins/voicechat/voicechat-server.properties"), "bind_address=127.0.0.1\n").unwrap();
    set_property(&dir, "server-ip", "127.0.0.1");
    assert!(std::fs::read_to_string(dir.join("server.properties")).unwrap().lines().any(|l| l.trim() == "server-ip=127.0.0.1"), "server-ip 沒寫進去");

    // A4 前半：搜尋 → 預覽 → 安裝 SVC
    let hits = ok(&hub, "/api/plugins/search", json!({"id": id, "query": "simple voice chat"}))["hits"].as_array().unwrap().clone();
    let svc = hits.iter().find(|h| h["slug"] == "simple-voice-chat").cloned().expect("搜不到 SVC");
    let plan = ok(&hub, "/api/plugins/plan", json!({"id": id, "project_id": svc["project_id"]}));
    ok(&hub, "/api/plugins/apply", json!({"id": id, "token": plan["token"], "confirm": true}));
    report["install"] = wait_maintenance(&hub, &id, "安裝 SVC");

    let boot = |label: &str| -> Value {
        ok(&hub, "/api/start", json!({"id": id}));
        wait(&format!("{label}：開到 Ready"), 300, || Some(snapshot(&hub, &id)).filter(|s| s["state"] == "running"));
        wait(&format!("{label}：插件載入結果"), 120, || Some(ok(&hub, "/api/plugins/list", json!({"id": id}))).filter(|l| l["load"]["state"].as_str().is_some_and(|s| s != "pending" && s != "starting")))
    };
    let stop = |label: &str| {
        ok(&hub, "/api/stop", json!({"id": id}));
        wait(&format!("{label}：關機"), 180, || (snapshot(&hub, &id)["state"] == "stopped").then(|| json!(null)));
    };

    // 第一次帶 SVC 開機：SVC 產生設定、語音服務啟動；平台原生 UDP 檢測打真的 SVC
    let load1 = boot("裝好 SVC 後第一次開機");
    let status = wait("語音服務啟動", 120, || Some(ok(&hub, "/api/voice/status", json!({"id": id}))).filter(|v| v["service"]["state"] == "started"));
    let port = status["service"]["port"].as_u64().expect("語音服務沒有回報埠");
    assert_eq!(status["config"]["effective"]["bind_address"], "127.0.0.1", "語音只能綁本機：{status}");
    let probe = ok(&hub, "/api/voice/probe", json!({"id": id, "host": "127.0.0.1", "port": port}));
    // 對照組：拿一個剛確認沒人在用的本機 UDP 埠（綁一下就放掉）
    let idle = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let wrong = ok(&hub, "/api/voice/probe", json!({"id": id, "host": "127.0.0.1", "port": idle}));
    let after = ok(&hub, "/api/voice/status", json!({"id": id}));
    report["voice"] = json!({"load": load1, "status_running": status, "probe_real_svc": probe, "probe_wrong_port": wrong, "status_after_probe": after});
    assert_eq!(svc_load(&load1).as_deref(), Some("loaded"), "裝好後開機，SVC 要載入：{load1}");
    assert_eq!(probe["entry"]["state"], "responded", "真 SVC 沒有回應平台的原生 UDP 檢測：{probe}");
    assert_eq!(probe["entry"]["matches_server"], true, "{probe}");
    assert_ne!(wrong["entry"]["state"], "responded", "沒人在聽的埠不能算通：{wrong}");
    println!("平台原生 UDP 檢測：真 SVC 在 127.0.0.1:{port} 回應");
    stop("第一次帶 SVC");
    let cfg = std::fs::read_to_string(dir.join("plugins/voicechat/voicechat-server.properties")).expect("SVC 應該產生設定檔");
    report["svc_config_written_by_svc"] = json!(cfg);

    // A4 後半：停用 → 開機看沒載入 → 啟用 → 開機看有載入；世界一直在
    let disable = ok(&hub, "/api/plugins/action-plan", json!({"id": id, "plugin_id": svc["project_id"], "action": "disable"}));
    ok(&hub, "/api/plugins/apply", json!({"id": id, "token": disable["token"], "confirm": true}));
    report["disable"] = wait_maintenance(&hub, &id, "停用 SVC");
    report["load_disabled"] = boot("停用後開機");
    assert_eq!(svc_load(&report["load_disabled"]), None, "停用後開機不能載入 SVC：{}", report["load_disabled"]);
    stop("停用後");
    let enable = ok(&hub, "/api/plugins/action-plan", json!({"id": id, "plugin_id": svc["project_id"], "action": "enable"}));
    ok(&hub, "/api/plugins/apply", json!({"id": id, "token": enable["token"], "confirm": true}));
    report["enable"] = wait_maintenance(&hub, &id, "啟用 SVC");
    report["load_enabled"] = boot("啟用後開機");
    assert_eq!(svc_load(&report["load_enabled"]).as_deref(), Some("loaded"), "啟用後開機要載入 SVC：{}", report["load_enabled"]);
    stop("啟用後");
    assert_eq!(std::fs::read_to_string(dir.join("plugins/voicechat/voicechat-server.properties")).unwrap(), cfg, "停用／啟用不能動到插件資料");

    // A4 更新：平台安裝一律取最新正式版，所以用「上一個正式版的官方檔＋對應清單」模擬「之前裝的是舊版」，
    // 再走真的 Modrinth 更新檢查 → 更新計畫 → 套用 → 開機載入新版。
    let manifest_path = dir.join(".mchub-plugins.json");
    let mut manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let entry = manifest["managed"].as_array().unwrap().iter().position(|e| e["project_id"] == svc["project_id"]).unwrap();
    let current = manifest["managed"][entry].clone();
    let list = mc_hub_core::net::fetch_json_from(&mc_hub_core::voicechat::versions_url(&mc).unwrap(), &mc_hub_core::net::Source::Modrinth).unwrap();
    let mut older: Vec<Value> = list.as_array().unwrap().iter()
        .filter(|v| v["version_type"] == "release" && v["loaders"].as_array().is_some_and(|l| l.iter().any(|x| x == "paper")))
        .filter(|v| v["date_published"].as_str().unwrap_or("") < current["date_published"].as_str().unwrap_or(""))
        .cloned().collect();
    older.sort_by(|a, b| b["date_published"].as_str().cmp(&a["date_published"].as_str()));
    let old = older.first().cloned().expect("找不到比目前更舊的 SVC Paper 正式版");
    let file = old["files"].as_array().unwrap().iter().find(|f| f["primary"] == true).or_else(|| old["files"].as_array().unwrap().first()).unwrap().clone();
    let old_name = file["filename"].as_str().unwrap().to_string();
    mc_hub_core::net::download_from(file["url"].as_str().unwrap(), &dir.join("plugins").join(&old_name),
        Some(&mc_hub_core::net::Checksum::Sha1(file["hashes"]["sha1"].as_str().unwrap().to_string())), file["size"].as_u64(), &mut |_| {}, &mc_hub_core::net::Source::Modrinth).unwrap();
    std::fs::remove_file(dir.join("plugins").join(current["filename"].as_str().unwrap())).unwrap();
    let e = &mut manifest["managed"][entry];
    e["version_id"] = old["id"].clone();
    e["version_number"] = old["version_number"].clone();
    e["date_published"] = old["date_published"].clone();
    e["filename"] = json!(old_name);
    e["sha1"] = file["hashes"]["sha1"].clone();
    e["size"] = file["size"].clone();
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    let listed = ok(&hub, "/api/plugins/list", json!({"id": id}));
    let me = listed["managed"].as_array().unwrap().iter().find(|m| m["project_id"] == svc["project_id"]).unwrap().clone();
    assert_eq!((me["modified"].clone(), me["missing"].clone(), me["version_number"].clone()), (json!(false), json!(false), old["version_number"].clone()), "模擬的舊版要被當成平台裝的正常檔：{me}");
    let updates = ok(&hub, "/api/plugins/updates", json!({"id": id}));
    let found = updates["updates"].as_array().unwrap().iter().find(|u| u["project_id"] == svc["project_id"]).cloned().unwrap_or_else(|| panic!("真 Modrinth 更新檢查沒抓到 SVC 新版：{updates}"));
    assert_eq!(found["version_id"], current["version_id"], "{found}");
    let up = ok(&hub, "/api/plugins/update-plan", json!({"id": id, "projects": [svc["project_id"]]}));
    ok(&hub, "/api/plugins/apply", json!({"id": id, "token": up["token"], "confirm": true}));
    report["update"] = json!({"from": old["version_number"], "to": current["version_number"], "check": updates, "apply": wait_maintenance(&hub, &id, "更新 SVC")});
    report["load_updated"] = boot("更新後開機");
    assert_eq!(svc_load(&report["load_updated"]).as_deref(), Some("loaded"), "更新後開機要載入 SVC：{}", report["load_updated"]);
    stop("更新後");
    // 設計：更新沿用原本的檔名、只換內容（官方檔名另記在 upstream_filename），資料夾裡只有一個 SVC JAR，內容是新版。
    let jars: Vec<String> = std::fs::read_dir(dir.join("plugins")).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".jar")).collect();
    assert_eq!(jars, vec![old_name.clone()], "更新後 plugins 只能有一個 SVC JAR");
    let after_update: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let ue = after_update["managed"].as_array().unwrap().iter().find(|e| e["project_id"] == svc["project_id"]).unwrap().clone();
    assert_eq!((ue["version_id"].clone(), ue["sha1"].clone(), ue["upstream_filename"].clone()), (current["version_id"].clone(), current["sha1"].clone(), current["filename"].clone()), "{ue}");
    use sha1::Digest;
    let on_disk = format!("{:x}", sha1::Sha1::digest(std::fs::read(dir.join("plugins").join(&old_name)).unwrap()));
    assert_eq!(json!(on_disk), current["sha1"], "檔案內容要是新版");
    report["update"]["kept_filename"] = json!(old_name);
    assert_eq!(std::fs::read_to_string(dir.join("plugins/voicechat/voicechat-server.properties")).unwrap(), cfg, "更新不能動到插件設定");
    println!("插件更新：{} → {}，開機載入正常", old["version_number"], current["version_number"]);
    assert!(std::fs::metadata(dir.join("world/level.dat")).is_ok_and(|m| m.len() > 0), "世界要一直在");
    report["final"] = snapshot(&hub, &id);
    stop_poll.store(true, Ordering::Relaxed);
    evidence("paper-svc-live-server.json", &report);
}
