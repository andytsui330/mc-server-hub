//! Paper 建服的平台入口：查版本並鎖定 build（後端保存，前端只拿代號）、確認 Java、背景建立、第一次開機等到 Ready。
use super::*;
use crate::paper::{self, PaperRelease};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// 版本代號保留 30 分鐘；登記成功才作廢，失敗重試沿用同一個 build／SHA。
const PAPER_PLAN_FOR: Duration = Duration::from_secs(30 * 60);
/// 第一次開機最多等 30 分鐘（Paperclip 要另外下載原版遊戲檔，再產生世界）。
const FIRST_START_WAIT: Duration = Duration::from_secs(30 * 60);
/// 代號失效的固定開頭：畫面看到這句就重新查詢版本（不必使用者自己換版本再換回來）。
pub const PAPER_EXPIRED: &str = "Paper 版本資訊已失效";

/// 下載函式（正式＝PaperMC 官方＋SHA-256；測試可換成假的）。
pub(super) type PaperDownload = Box<dyn FnOnce(&str, &Path, &net::Checksum, u64, &mut dyn FnMut(f64)) -> crate::Result<()> + Send>;

fn support_note(support: &str) -> &'static str {
    match support {
        "SUPPORTED" => "PaperMC 官方目前仍支援這個遊戲版本",
        "UNSUPPORTED" => "PaperMC 官方已停止支援這個遊戲版本：仍可建立穩定版，但不會再收到修正；有舊世界或指定插件需求再選",
        _ => "PaperMC 官方沒有標示支援狀態，請自行確認",
    }
}

impl Hub {
    /// 平台能用的 Java：使用者在設定指定的那支；沒指定就掃電腦裡的與平台專用的。
    fn paper_javas(&self) -> Vec<(u32, PathBuf)> {
        let prefs = self.preferences();
        if let Some(p) = prefs["java_path"].as_str().filter(|s| !s.is_empty()) {
            return java::java_major(Path::new(p)).map(|v| vec![(v, PathBuf::from(p))]).unwrap_or_default();
        }
        java::available_javas(&self.data_dir)
    }

    /// `/api/paper/catalog`：沒帶遊戲版本回可選清單；帶了就查最新穩定 build、支援狀態、最低 Java，並發一個版本代號。唯讀。
    pub(super) fn paper_catalog(&self, body: &Value) -> Value {
        let Some(mc) = body["minecraft"].as_str().filter(|s| !s.is_empty()) else {
            return self.paper.versions().map(|v| json!({"versions": v})).unwrap_or_else(user_err);
        };
        let release = match self.paper.release(mc, None) {
            Ok(r) => r,
            Err(e) => return user_err(e),
        };
        let arch = if platform::OS == platform::Os::Mac { platform::mac_arch() } else { "x64" };
        let java = paper::java_requirement(release.java_min, platform::OS, arch, &self.paper_javas(), |u| net::fetch_json_from(u, &net::Source::Temurin));
        let token = random_hex(24);
        let mut plans = lock(&self.paper_plans);
        plans.retain(|_, (t, _)| t.elapsed() < PAPER_PLAN_FOR);
        plans.insert(token.clone(), (Instant::now(), release.clone()));
        json!({"release": release.to_json(), "token": token, "java": java, "support_note": support_note(&release.support)})
    }

    fn paper_release(&self, token: &Value) -> Result<PaperRelease, String> {
        let gone = || format!("{PAPER_EXPIRED}，請重新查詢版本");
        let token = token.as_str().ok_or_else(gone)?;
        let plans = lock(&self.paper_plans);
        match plans.get(token) {
            Some((t, r)) if t.elapsed() < PAPER_PLAN_FOR => Ok(r.clone()),
            _ => Err(gone()),
        }
    }

    /// 建服前：換回後端鎖定的版本，確認使用者在畫面上確認的那支 Java 夠新（不接受前端送來的版本資料，也不偷換 Java）。
    pub(super) fn prepare_paper(&self, plan: &mut create::Plan, token: &Value) -> Result<(), String> {
        let r = self.paper_release(token)?;
        if r.minecraft != plan.version {
            return Err("Paper 版本和選的遊戲版本不同，請重新選擇版本".into());
        }
        let Some(p) = &plan.java_path else {
            return Err("要先在畫面上確認這台 Paper 伺服器要用哪一個 Java".into());
        };
        if !java::java_major(p).is_some_and(|m| m >= r.java_min) {
            return Err(format!("選的 Java 不夠新或無法執行：Paper {} 需要 Java {} 以上", r.minecraft, r.java_min));
        }
        plan.paper = Some(r);
        Ok(())
    }

    /// `/api/create`（Paper）：先在建服鎖外確認版本代號與 Java（會執行 `java -version`），再背景下載、登記、第一次開機。
    pub(super) fn start_paper_create(self: &Arc<Self>, req: &Value, download: PaperDownload) -> Result<(), String> {
        let mut plan = create::plan(req)?;
        self.prepare_paper(&mut plan, &req["paper_token"])?;
        let token = req["paper_token"].as_str().unwrap_or_default().to_string();
        let progress = Arc::new(Mutex::new(Progress { msg: "準備中…".into(), ..Default::default() }));
        {
            let mut job = lock(&self.job);
            if job.as_ref().is_some_and(|j| j.state == "running") {
                return Err("已經在建立另一台了，請等它完成".into());
            }
            *job = Some(Job { state: "running", id: None, error: None, help_url: None, progress: progress.clone() });
        }
        let me = self.clone();
        std::thread::spawn(move || me.run_paper_create(&plan, &token, &progress, download));
        Ok(())
    }

    fn finish_job(&self, state: &'static str, id: Option<String>, err: Option<UserError>) {
        let mut j = lock(&self.job);
        if let Some(job) = j.as_mut() {
            job.state = state;
            if id.is_some() {
                job.id = id;
            }
            (job.error, job.help_url) = err.map_or((None, None), |e| (Some(e.msg), e.help_url));
        }
    }

    fn run_paper_create(&self, plan: &create::Plan, token: &str, progress: &Mutex<Progress>, download: PaperDownload) {
        let used: Vec<u16> = self.all().iter().map(Server::port).collect();
        let found = plan.java_path.iter().filter_map(|p| java::java_major(p).map(|v| (v, p.clone()))).collect::<Vec<_>>();
        let made = match create::create_paper_with(plan, progress, &used, &found, download) {
            Ok(m) => m,
            Err(e) => return self.finish_job("error", None, Some(e)),
        };
        // 來源與「還沒完成第一次開機」跟登記一起第一次寫入
        let extra = json!({"paper": made.paper.clone().unwrap_or(Value::Null), "established": false});
        let s = match self.register_with(&plan.target, &plan.name, &made.label, made.loader, Some(made.java_need), made.bat, &extra) {
            Ok(s) => s,
            Err(e) => {
                return self.finish_job("error", None, Some(UserError::new(format!("建立的伺服器沒能加入清單（{e}）。已完成的檔案保留在「{}」，平台設定恢復後可用「加入現有伺服器」接管。", plan.target.display()))));
            }
        };
        lock(&self.paper_plans).remove(token);
        if let Some(j) = lock(&self.job).as_mut() {
            j.id = Some(s.id());
        }
        lock(progress).msg = "第一次開機：Paper 會先下載原版遊戲檔，再產生世界（約 1–5 分鐘）…".into();
        let (state, err) = self.paper_first_start(&s, progress);
        self.finish_job(state, Some(s.id()), err.map(UserError::new));
    }

    /// 第一次開機：看到 Ready 才標記建立完成；等待時把主控台最後幾行帶到建服畫面。
    fn paper_first_start(&self, s: &Server, progress: &Mutex<Progress>) -> (&'static str, Option<String>) {
        if let Err(b) = self.start(s) {
            return ("error", Some(match b {
                Blocked::NeedEula => "要先同意 EULA".to_string(),
                Blocked::Error(e) => e.msg,
            }));
        }
        let done = AtomicBool::new(false);
        let got = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let lines: Vec<String> = s.logs_since(0).1.into_iter().map(|l| l.1).collect();
                    lock(progress).lines = lines[lines.len().saturating_sub(200)..].to_vec();
                    std::thread::sleep(Duration::from_millis(300));
                }
            });
            let got = create::wait_first_ready(s, Duration::from_millis(500), FIRST_START_WAIT);
            done.store(true, Ordering::Relaxed);
            got
        });
        match got {
            create::FirstStart::Ready => {
                s.set_cfg("established", json!(true));
                match self.save() {
                    Ok(()) => ("done", None),
                    Err(e) => ("done", Some(format!("伺服器已開好、可以進遊戲；但平台設定沒存進去（{e}），下次開平台可能會再提醒第一次開機"))),
                }
            }
            create::FirstStart::NotReady(msg) => ("error", Some(msg)),
        }
    }

    /// 之後的任何一次開機看到 Ready，就把「第一次開機還沒完成」的 Paper 服標記為已完成。
    pub(super) fn paper_poll(&self) {
        let changed: Vec<Server> = self.all().into_iter().filter(|s| s.cfg()["established"] == json!(false) && s.saw_ready()).collect();
        for s in &changed {
            s.set_cfg("established", json!(true));
        }
        if !changed.is_empty() && self.save().is_err() {
            for s in &changed {
                s.set_cfg("established", json!(false)); // 存不進去：下次輪詢再試
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_safe::tests::temp;
    use sha2::{Digest, Sha256};

    const JAR: &[u8] = b"fake paper jar for hub tests";

    fn release() -> PaperRelease {
        let sha = format!("{:x}", Sha256::digest(JAR));
        PaperRelease { minecraft: "1.21.11".into(), build: 7, channel: "STABLE".into(), support: "SUPPORTED".into(), java_min: 21,
                       url: format!("{}{sha}/paper-1.21.11-7.jar", paper::ASSET_BASE), sha256: sha, size: JAR.len() as u64 }
    }

    /// 假 Java：`-version` 回 21；開機時印 Done 等 stdin（ready），或印 Paperclip 下載失敗後結束（fail）。
    fn fake_java(path: &Path, mode: &str) {
        let win = platform::OS == platform::Os::Win;
        let body = match (win, mode) {
            (true, "ready") => "echo Done (1.0s)! For help, type \"help\"\r\nset /p line=\r\nexit /b 0\r\n",
            (true, _) => "echo java.net.UnknownHostException: piston-data.mojang.com\r\necho Failed to download original game jar\r\nexit /b 1\r\n",
            (false, "ready") => "echo 'Done (1.0s)! For help, type \"help\"'\nread line\nexit 0\n",
            (false, _) => "echo 'java.net.UnknownHostException: piston-data.mojang.com'\necho 'Failed to download original game jar'\nexit 1\n",
        };
        let text = if win { format!("@echo off\r\nif \"%~1\"==\"-version\" goto version\r\n{body}:version\r\necho openjdk version \"21.0.8\" 2025-07-15 LTS\r\nexit /b 0\r\n") }
                   else { format!("#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo 'openjdk version \"21.0.8\" 2025-07-15 LTS'; exit 0; fi\n{body}") };
        std::fs::write(path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn ok_download() -> PaperDownload {
        Box::new(|_, dest, _, _, _| std::fs::write(dest, JAR).map_err(|e| UserError::new(e.to_string())))
    }

    fn wait_job(hub: &Hub, mut seen: impl FnMut(&Value)) -> Value {
        for _ in 0..1200 {
            let j = hub.job_json();
            seen(&j);
            if j["state"] != "running" {
                return j;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("建服工作沒有結束");
    }

    #[test]
    fn paper_token_is_pinned_until_success_and_expires() {
        let hub = Hub::new(&temp("paper-token")).unwrap();
        lock(&hub.paper_plans).insert("t1".into(), (Instant::now(), release()));
        assert_eq!(hub.paper_release(&json!("t1")).unwrap(), release());
        assert_eq!(hub.paper_release(&json!("t1")).unwrap(), release(), "失敗重試沿用同一個 build／SHA");
        assert!(hub.paper_release(&json!("t2")).unwrap_err().starts_with(PAPER_EXPIRED));
        assert!(hub.paper_release(&json!(null)).is_err());
        let old = Instant::now().checked_sub(PAPER_PLAN_FOR + Duration::from_secs(1));
        if let Some(old) = old {
            lock(&hub.paper_plans).insert("t3".into(), (old, release()));
            assert!(hub.paper_release(&json!("t3")).unwrap_err().starts_with(PAPER_EXPIRED), "超過 30 分鐘失效");
        }
        let parent = temp("paper-token-parent");
        let req = json!({"eula": true, "java_confirmed": true, "name": "x", "loader": "paper", "ram_gb": 2, "parent": parent.display().to_string(), "version": "1.21.10"});
        let mut plan = create::plan(&req).unwrap();
        assert!(hub.prepare_paper(&mut plan, &json!("t1")).unwrap_err().contains("遊戲版本不同"));
        plan.version = "1.21.11".into();
        assert!(hub.prepare_paper(&mut plan, &json!("t1")).unwrap_err().contains("確認"), "沒有使用者確認的 Java 路徑不能偷換一支");
        plan.java_path = Some(parent.join("not-java.exe"));
        assert!(hub.prepare_paper(&mut plan, &json!("t1")).unwrap_err().contains("Java"));
        assert!(plan.paper.is_none());
    }

    #[test]
    fn audit_regression_keeps_finished_paper_files_when_registration_fails() {
        let root = temp("audit-paper-register-fail");
        let hub = Hub::new(&root.join("data")).unwrap();
        lock(&hub.settings).path = root.join("missing-parent/config.json");
        let ext = if platform::OS == platform::Os::Win { "bat" } else { "sh" };
        let java = root.join(format!("fake-java.{ext}"));
        fake_java(&java, "ready");
        lock(&hub.paper_plans).insert("t".into(), (Instant::now(), release()));
        let req = json!({"eula": true, "java_confirmed": true, "name": "server", "loader": "paper", "ram_gb": 2,
            "parent": root, "version": "1.21.11", "paper_token": "t", "java_path": java});
        hub.start_paper_create(&req, ok_download()).unwrap();
        let job = wait_job(&hub, |_| {});
        assert_eq!(job["state"], "error");
        assert!(hub.all().is_empty());
        assert!(lock(&hub.paper_plans).contains_key("t"));
        let target = root.join("server");
        assert_eq!(std::fs::read(target.join(release().jar_name())).unwrap(), JAR, "已完成檔案應保留，可之後接管");
        assert!(job["error"].as_str().unwrap().contains(&*target.to_string_lossy()));
    }

    #[test]
    fn paper_job_is_done_only_after_ready_and_token_survives_failures() {
        let root = temp("paper-job");
        let hub = Hub::new(&root.join("data")).unwrap();
        let parent = root.join("伺服器 放這");
        let ext = if platform::OS == platform::Os::Win { "bat" } else { "sh" };
        let java = root.join(format!("fake java.{ext}"));
        let req = |name: &str| json!({"eula": true, "java_confirmed": true, "name": name, "loader": "paper", "ram_gb": 1,
                                       "parent": parent.display().to_string(), "version": "1.21.11", "paper_token": "tok", "java_path": java.display().to_string()});
        lock(&hub.paper_plans).insert("tok".into(), (Instant::now(), release()));
        fake_java(&java, "ready");

        // 1. 下載失敗：沒有 id、沒登記、沒留資料夾，代號還在（重試同一個 build）
        hub.start_paper_create(&req("紙服 A"), Box::new(|_, _, _, _, _| Err(UserError::new("下載不完整")))).unwrap();
        let j = wait_job(&hub, |_| {});
        assert_eq!((j["state"].as_str(), j["id"].is_null()), (Some("error"), true), "{j}");
        assert!(hub.all().is_empty() && !parent.join("紙服 A").exists());
        assert!(lock(&hub.paper_plans).contains_key("tok"));

        // 2. 第一次開機失敗（Paperclip 下載原版檔失敗）：有 id、已登記但 established=false，不說建立完成
        fake_java(&java, "fail");
        hub.start_paper_create(&req("紙服 A"), ok_download()).unwrap();
        let j = wait_job(&hub, |_| {});
        assert_eq!(j["state"], "error", "{j}");
        let id = j["id"].as_str().expect("已登記要帶 id").to_string();
        assert!(j["error"].as_str().unwrap().contains("第一次開機沒有完成"), "{j}");
        let s = hub.find(&json!(id)).unwrap();
        assert_eq!(s.cfg()["established"], false);
        assert_eq!(s.cfg()["paper"]["build"], 7);
        assert!(!lock(&hub.paper_plans).contains_key("tok"), "登記成功後代號作廢");
        let saved: Value = serde_json::from_slice(&std::fs::read(root.join("data").join(crate::settings::FILE)).unwrap()).unwrap();
        assert_eq!(saved["servers"][0]["established"], false, "established=false 要跟登記一起存進設定檔");
        for _ in 0..100 {
            if s.snapshot()["state"] == "stopped" { break; }
            std::thread::sleep(Duration::from_millis(50));
        }

        // 3. 之後再開機看到 Ready：輪詢時補記為已完成
        fake_java(&java, "ready");
        assert_eq!(hub.call("/api/start", &json!({"id": id})), json!({"ok": true}));
        for _ in 0..400 {
            if s.saw_ready() { break; }
            std::thread::sleep(Duration::from_millis(50));
        }
        hub.paper_poll();
        assert_eq!(s.cfg()["established"], true);
        s.stop().unwrap();

        // 4. 成功：等待期間 running（且已有 id），看到 Ready 才 done
        lock(&hub.paper_plans).insert("tok".into(), (Instant::now(), release()));
        hub.start_paper_create(&req("紙服 B"), ok_download()).unwrap();
        let mut running_with_id = false;
        let j = wait_job(&hub, |j| running_with_id |= j["state"] == "running" && j["id"].is_string());
        assert_eq!((j["state"].as_str(), j["error"].is_null()), (Some("done"), true), "{j}");
        let b = hub.find(&j["id"]).unwrap();
        assert!(b.saw_ready() && b.cfg()["established"] == true);
        assert!(running_with_id || b.saw_ready(), "登記後、Ready 前要一直是 running");
        b.stop().unwrap();
        for s in hub.all() {
            for _ in 0..200 {
                if s.snapshot()["state"] == "stopped" { break; }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}
