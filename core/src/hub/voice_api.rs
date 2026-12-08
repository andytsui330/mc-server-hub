//! 語音（Simple Voice Chat）的平台入口（2.1.0 任務 8）：伺服器類型與版本一律從實際資料夾判定；
//! 安裝委派插件／模組後端、設定走 VoiceConfig 交易，兩者分開預覽、分開確認、分開結果。
//! 計畫只回摘要與一次性代號（綁伺服器＋動作＋環境、五分鐘到期），確認後停服、取得維護鎖才在背景換檔。
use super::*;
use crate::voicechat;

/// 代號背後的後端私有計畫：安裝（插件或模組計畫）或設定交易。
pub(super) enum VoicePlan {
    Install(voicechat::Install),
    Config { plan: crate::artifact_tx::Plan, port: u16 },
}

/// 正在做 UDP 檢查的伺服器：同一台同時只跑一個檢查。離開時（含出錯或當掉）自動釋放。
static PROBING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
struct Probing(String);
impl Probing {
    fn claim(id: &str) -> Option<Probing> {
        let mut busy = PROBING.lock().unwrap_or_else(|e| e.into_inner());
        if busy.iter().any(|x| x == id) {
            return None;
        }
        busy.push(id.to_string());
        Some(Probing(id.to_string()))
    }
}
impl Drop for Probing {
    fn drop(&mut self) {
        PROBING.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| *x != self.0);
    }
}
const ISSUED_MAX: usize = 20;

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// 讀 server.properties 原始內容（只讀；讀不到當空白，等同全部用預設值）。
fn server_props(dir: &Path) -> Vec<u8> {
    crate::fs_safe::child(dir, Path::new("server.properties")).ok().and_then(|p| std::fs::read(p).ok()).unwrap_or_default()
}

impl Hub {
    /// (伺服器類型小寫, 遊戲版本)；判定不出時類型或版本是空字串。
    fn voice_target(&self, s: &Server) -> crate::Result<(String, String)> {
        let cfg = s.cfg();
        let entry = cfg["adopt"]["entry"].as_str().filter(|e| e.to_ascii_lowercase().ends_with(".jar"));
        let v = crate::adopt::inspect(&s.dir(), entry)?;
        Ok((v["loader"].as_str().unwrap_or("").to_ascii_lowercase(), v["minecraft"].as_str().unwrap_or("").to_string()))
    }

    /// 同機其他伺服器已用的 UDP（語音與 Query）；不分服型，兩種語音設定位置都看。
    fn other_udp_ports(&self, me: &Server) -> Vec<u16> {
        let mut used = Vec::new();
        for s in self.all().into_iter().filter(|x| x.id() != me.id()) {
            let dir = s.dir();
            let props = server_props(&dir);
            for loader in ["paper", "fabric"] {
                // 設定檔已產生：用實際生效的埠；裝了 SVC 但還沒第一次開機：它會用預設 24454。
                let installed = || matches!(voicechat::existing_install(&dir, loader), Ok(Some(_)));
                if let Ok(v) = voicechat::inspect_config(&dir, loader, &props)
                    && (v["exists"] == true || installed())
                    && let Some(p) = v["effective"]["port"].as_u64()
                {
                    used.push(p as u16);
                }
            }
            used.extend(voicechat::query_udp_port(&props));
        }
        used.sort_unstable();
        used.dedup();
        used
    }

    /// 從 Modrinth 抓 SVC 版本並配對；不信畫面送來的配對。伺服器上已有 SVC 時，玩家端照它的版本挑。
    fn voice_pair(&self, dir: &Path, loader: &str, mc: &str) -> crate::Result<Value> {
        let installed = voicechat::existing_install(dir, loader)?;
        let list = net::fetch_json_from(&voicechat::versions_url(mc)?, &net::Source::Modrinth)?;
        let versions = list.as_array().ok_or_else(|| UserError::new("Modrinth 版本清單格式不對。"))?;
        voicechat::resolve_pair_for(mc, loader, versions, installed.as_ref().and_then(|i| i["version"].as_str()))
    }

    /// 這台要避開的 UDP 埠：同機其他伺服器的語音／Query 埠，加上自己的遊戲埠與 Query 埠。
    fn avoid_ports(&self, s: &Server) -> Vec<u16> {
        let mut v = self.other_udp_ports(s);
        v.extend(voicechat::own_ports(&server_props(&s.dir())));
        v
    }

    /// 換檔前的同步檢查：世界沒被占用、外掛／語音交易與（Fabric）模組交易都已安全完成。
    fn voice_safe(dir: &Path, loader: &str) -> crate::Result<()> {
        if let Some(w) = crate::adopt::world_in_use(dir) {
            return Err(UserError::new(format!("另一個程式正在使用世界「{w}」，請先關掉它再改語音")));
        }
        crate::artifact_tx::ensure_safe(dir)?;
        if loader == "fabric" {
            crate::mods::ensure_safe(dir)?;
        }
        Ok(())
    }

    pub(super) fn voice_api(self: &Arc<Self>, s: &Server, path: &str, body: &Value) -> Value {
        let (loader, mc) = match self.voice_target(s) {
            Ok(t) => t,
            Err(e) => return user_err(e),
        };
        let supported = matches!(loader.as_str(), "paper" | "fabric") && !mc.is_empty();
        if path == "/api/voice/status" {
            return self.voice_status(s, &loader, &mc, supported);
        }
        if !supported {
            // Forge／NeoForge／原版／版本認不出：語音專用 API 一律拒絕，給官方手動說明
            return user_err(voicechat::unsupported(&loader, &mc));
        }
        let dir = s.dir();
        let action = |a: &str| format!("voice:{a}:{loader}:{mc}");
        match path {
            "/api/voice/pair" => self.voice_pair(&dir, &loader, &mc).unwrap_or_else(user_err),
            "/api/voice/share" => match self.voice_share(s, &loader, &mc, body) {
                Ok(text) => json!({"text": text, "note": "這段文字只顯示在這裡，請自己複製給朋友；平台不會寄送，也不會改朋友的電腦。"}),
                Err(e) => user_err(e),
            },
            "/api/voice/plan" => match body["action"].as_str() {
                Some("install") => {
                    let made = self.voice_pair(&dir, &loader, &mc).and_then(|pair| {
                        voicechat::plan_install(&dir, &loader, &mc, &pair, |url: &str| net::fetch_json_from(url, &net::Source::Modrinth))
                    });
                    match made {
                        Ok(plan) => {
                            let mut view = plan.to_json();
                            view["action"] = json!("install");
                            let others = self.other_udp_ports(s);
                            if others.contains(&voicechat::DEFAULT_PORT) {
                                let hint = voicechat::suggest_port(&self.avoid_ports(s)).map_or_else(|| "另一個可用的埠".to_string(), |p| p.to_string());
                                view["port_warning"] = json!(format!("這台電腦上另一台伺服器已經（或第一次開機後會）用 UDP {}；這台裝好、第一次開機產生設定後，請把語音埠改成 {hint}，兩台才不會搶同一個埠。", voicechat::DEFAULT_PORT));
                            }
                            view["token"] = json!(self.voice_plans.insert(&s.id(), &action("install"), VoicePlan::Install(plan)));
                            view
                        }
                        Err(e) => user_err(e),
                    }
                }
                Some("configure") => {
                    let changes = json!({"values": body["values"], "other_udp_ports": self.other_udp_ports(s)});
                    match voicechat::plan_config(&dir, &loader, &changes) {
                        Ok(plan) => {
                            let mut view = plan.to_json();
                            let Some(port) = view["notes"]["effective"]["port"].as_u64().and_then(|p| u16::try_from(p).ok()) else {
                                return json!({"error": "無法確認預覽的語音埠，請重新檢查。"});
                            };
                            view["action"] = json!("configure");
                            view["side"] = json!("server");
                            view["token"] = json!(self.voice_plans.insert(&s.id(), &action("configure"), VoicePlan::Config { plan, port }));
                            view
                        }
                        Err(e) => user_err(e),
                    }
                }
                _ => json!({"error": "語音動作只有安裝（install）或設定（configure）"}),
            },
            "/api/voice/apply" => self.voice_apply(s, &loader, &action, body),
            "/api/voice/test_id" => {
                // 代號綁定「發出當下」的指紋（版本、埠、位址、這次開機）；之後重開或改設定，用這個代號的回報就是舊結果。
                let id = voicechat::new_test_id();
                let (ctx, _) = self.voice_context(s, &loader);
                let mut issued: Vec<Value> = Self::voice_issued(s).into_iter().map(|(i, c)| json!({"id": i, "context": c})).collect();
                issued.push(json!({"id": id, "context": ctx}));
                let keep = issued.len().saturating_sub(ISSUED_MAX);
                match self.voice_store(s, "issued", json!(issued.split_off(keep))) {
                    Ok(()) => json!({"test_id": id, "running": s.alive(), "note": if s.alive() { "這個代號綁定這次開機；重開伺服器或改語音設定後，請重新產生。" } else {
                        "伺服器現在沒開：用這個代號回報的結果不會算進目前狀態。請先開機，再重新產生代號給朋友。" }}),
                    Err(e) => json!({"error": e}),
                }
            }
            "/api/voice/probe" => self.voice_probe(s, &loader, body),
            "/api/voice/report" => {
                // 回報用「發代號當下」的指紋，不用現在的：朋友在上一次開機測的結果，重開後補記也只算舊結果。
                let issued = Self::voice_issued(s);
                let want = body["test_id"].as_str().unwrap_or("").trim().to_ascii_uppercase();
                let ctx = issued.iter().find(|(i, _)| *i == want).map(|(_, c)| c.clone()).unwrap_or(Value::Null);
                let ids: Vec<String> = issued.into_iter().map(|(i, _)| i).collect();
                match voicechat::user_report(body, &ids, &ctx, now_ms()) {
                    Ok(entry) => self.voice_record(s, entry),
                    Err(e) => user_err(e),
                }
            }
            _ => json!({"error": "not found"}),
        }
    }

    /// 一次性取回計畫 → 世界沒被別的程式占用、沒有未完成交易 → 維護鎖（同時確認已停服）→ 背景套用。
    fn voice_apply(self: &Arc<Self>, s: &Server, loader: &str, action: &dyn Fn(&str) -> String, body: &Value) -> Value {
        if body["confirm"] != true {
            return json!({"error": "請先確認語音變更清單"});
        }
        let kind = match body["action"].as_str() {
            Some(k @ ("install" | "configure")) => k,
            _ => return json!({"error": "語音動作只有安裝（install）或設定（configure）"}),
        };
        let dir = s.dir();
        // 先做同步檢查再取代號：使用者忘了關機時，關機後可以直接再按確認，不必重新預覽。
        if s.alive() {
            return json!({"error": "請先把伺服器關機，再按確認。"});
        }
        if let Err(e) = Self::voice_safe(&dir, loader) {
            return user_err(e);
        }
        let plan = match self.voice_plans.take(&s.id(), &action(kind), body["token"].as_str().unwrap_or("")) {
            Ok(p) => p,
            Err(e) => return user_err(e),
        };
        if let Err(e) = s.begin_maintenance() {
            return json!({"error": format!("{e}；這次的預覽已用掉，處理好後請重新預覽。")});
        }
        let me = s.clone();
        let hub = Arc::clone(self);
        let loader = loader.to_string();
        std::thread::spawn(move || {
            let dir = me.dir();
            let r = match &plan {
                VoicePlan::Install(p) => {
                    me.maintenance_progress("正在下載並核對 Simple Voice Chat…");
                    voicechat::apply_install(&dir, p, |url, path, hash, size| net::download_from(url, path, Some(hash), Some(size), &mut |_| {}, &net::Source::Modrinth)).map(|mut v| {
                        v["text"] = json!(format!("{}Simple Voice Chat 已安裝；請正常開機一次讓它產生語音設定，關機後再回來設定語音埠。", v["text"].as_str().unwrap_or("")));
                        v
                    })
                }
                VoicePlan::Config { plan, port } => (|| {
                    // 同機多台服可能各自預覽到同一埠。同一把鎖保護重查到寫入，第二台會看到第一台的新設定。
                    let updating = lock(&hub.operation);
                    if *updating {
                        return Err(UserError::new("平台正在更新，請稍後重新預覽。"));
                    }
                    if me.alive() || !launch::port_free(launch::read_port(&dir, me.port())) {
                        return Err(UserError::new("請先把伺服器關機，再重新預覽語音設定。"));
                    }
                    Self::voice_safe(&dir, &loader)?;
                    if hub.other_udp_ports(&me).contains(port) {
                        return Err(UserError::new(format!("UDP 埠 {port} 已被這台電腦上另一台伺服器的語音或 Query 使用，請重新預覽。")));
                    }
                    me.maintenance_progress("正在寫入語音設定…");
                    crate::artifact_tx::apply(&dir, plan, |_, _, _, _| Err(UserError::new("語音設定不需要下載。"))).map(|mut v| {
                        v["text"] = json!(format!("{}語音設定已寫入，重開伺服器後生效；先前的連線檢查結果已失效。", v["text"].as_str().unwrap_or("")));
                        v
                    })
                })(),
            };
            me.finish_maintenance(r);
        });
        json!({"ok": true})
    }

    /// 玩家指引：填的是加入伺服器的位址；如果填成語音 UDP 埠就擋下（玩家在遊戲裡填語音埠會連不上）。
    fn voice_share(&self, s: &Server, loader: &str, mc: &str, body: &Value) -> crate::Result<String> {
        let dir = &s.dir();
        let endpoint = body["endpoint"].as_str().unwrap_or("");
        let wanted = body["test_id"].as_str().map(|t| t.trim().to_ascii_uppercase());
        let test_id = match wanted.as_deref() {
            None => None,
            Some(id) if Self::voice_issued(s).iter().any(|(i, _)| i == id) => Some(id),
            Some(_) => return Err(UserError::new("測試代號不是這台平台發的，請重新產生。")),
        };
        let cfg = voicechat::inspect_config(dir, loader, &server_props(dir))?;
        if let Some(p) = cfg["effective"]["port"].as_u64()
            && cfg["effective"]["game_port"].as_u64() != Some(p)
            && endpoint.rsplit_once(':').is_some_and(|(_, tail)| tail.parse::<u64>() == Ok(p))
        {
            return Err(UserError::new(format!("這裡要填玩家「加入伺服器」用的位址；{p} 是語音的 UDP 埠，填在遊戲裡會連不上。請改填遊戲位址（可不加埠，或加遊戲埠）。")));
        }
        let pair = self.voice_pair(dir, loader, mc)?;
        voicechat::share_text_with(&pair, endpoint, test_id)
    }

    /// 平台設定裡這台的語音紀錄（issued：發出去的測試代號與當時的指紋；history：檢測與回報）。
    fn voice_issued(s: &Server) -> Vec<(String, Value)> {
        s.cfg()["voice"]["issued"].as_array().into_iter().flatten().filter_map(|v| v["id"].as_str().map(|i| (i.to_string(), v["context"].clone()))).collect()
    }
    fn voice_store(&self, s: &Server, key: &str, value: Value) -> Result<(), String> {
        let old = s.cfg()["voice"].clone();
        let mut next = if old.is_object() { old.clone() } else { json!({}) };
        next[key] = value;
        s.set_cfg("voice", next);
        self.save().inspect_err(|_| s.set_cfg("voice", old))
    }
    fn voice_record(&self, s: &Server, entry: Value) -> Value {
        let history = voicechat::push_history(&s.cfg()["voice"]["history"], entry.clone());
        match self.voice_store(s, "history", history) {
            Ok(()) => json!({"ok": true, "entry": entry}),
            Err(e) => json!({"error": e}),
        }
    }

    /// 這次開機的工作階段：程序編號＋平台開機時記下的序號（主控台紀錄被擠出緩衝也不變）；沒在跑就是 None。
    fn voice_session(s: &Server) -> Option<String> {
        if !s.alive() {
            return None;
        }
        let (pid, _) = s.pid_java();
        Some(format!("{}-{}", pid.map_or_else(|| "ext".to_string(), |p| p.to_string()), s.boot_seq()))
    }
    /// 證據指紋（版本、埠、監聽位址、對外位址、工作階段）與目前的語音設定檢查。
    fn voice_context(&self, s: &Server, loader: &str) -> (Value, Value) {
        let dir = s.dir();
        let config = voicechat::inspect_config(&dir, loader, &server_props(&dir)).unwrap_or(Value::Null);
        let installed = voicechat::existing_install(&dir, loader).ok().flatten().filter(|i| i["disabled"] != true);
        let version = installed.as_ref().and_then(|i| i["svc_version"].as_str());
        (voicechat::context(version, &config, Self::voice_session(s).as_deref()), config)
    }

    /// 從這台電腦對使用者確認的端點送 SVC 檢測封包（最多三次、五秒內回報）；結果記成「平台檢測」。
    fn voice_probe(&self, s: &Server, loader: &str, body: &Value) -> Value {
        if !s.alive() {
            return json!({"error": "伺服器沒有在執行，語音服務也不會回應；請先開機再檢查。"});
        }
        let (ctx, config) = self.voice_context(s, loader);
        let (host, port) = match voicechat::probe_target(&config, body) {
            Ok(t) => t,
            Err(e) => return user_err(e),
        };
        let Some(_busy) = Probing::claim(&s.id()) else {
            return json!({"error": "這台的上一個語音檢查還沒結束，請稍候。"});
        };
        let result = match crate::voice_probe::probe(&host, port) {
            Ok(v) => v,
            Err(e) => return user_err(e),
        };
        // 記錄時和回報、發代號一樣拿平台的變更鎖，避免同時寫歷史互相蓋掉；平台更新中就不記。
        let updating = lock(&self.operation);
        if *updating {
            return json!({"error": "平台正在更新，這次檢查結果沒有記錄。"});
        }
        match voicechat::probe_evidence(&result, "", &ctx, now_ms()) {
            Ok(entry) => self.voice_record(s, entry),
            Err(e) => user_err(e),
        }
    }


    /// 只讀：環境、是否支援、已裝的 SVC、設定檢查、建議埠與交易狀態。
    fn voice_status(&self, s: &Server, loader: &str, mc: &str, supported: bool) -> Value {
        let base = json!({"loader": loader, "minecraft": mc, "supported": supported, "inventory_only": crate::settings::inventory_only(&s.cfg()),
            "running": s.alive(), "client_loader": "fabric"});
        if !supported {
            let e = voicechat::unsupported(loader, mc);
            let mut v = base;
            v["manual"] = json!({"text": e.msg, "help_url": e.help_url});
            return v;
        }
        let dir = s.dir();
        let mut v = base;
        v["installed"] = match voicechat::existing_install(&dir, loader) {
            Ok(found) => found.unwrap_or(Value::Null),
            Err(e) => json!({"error": e.msg}),
        };
        v["config"] = voicechat::inspect_config(&dir, loader, &server_props(&dir)).unwrap_or_else(user_err);
        let others = self.other_udp_ports(s);
        v["suggested_port"] = json!(voicechat::suggest_port(&self.avoid_ports(s)));
        if let Some(p) = v["config"]["effective"]["port"].as_u64().filter(|p| others.contains(&(*p as u16)))
            && (v["config"]["exists"] == true || !v["installed"].is_null())
        {
            v["port_warning"] = json!(format!("UDP {p} 已被這台電腦上另一台伺服器的語音或 Query 使用；請把這台的語音埠改成建議的埠。"));
        }
        v["other_udp_ports"] = json!(others);
        let lines: Vec<String> = s.logs_since(0).1.into_iter().map(|(_, l)| l).collect();
        v["service"] = voicechat::service_report(&lines, s.alive());
        let (ctx, _) = self.voice_context(s, loader);
        let history: Vec<Value> = s.cfg()["voice"]["history"].as_array().cloned().unwrap_or_default();
        v["layers"] = voicechat::layers(&history, &ctx);
        v["history"] = json!(voicechat::mark_current(&history, &ctx));
        let issued = Self::voice_issued(s);
        v["test_ids"] = json!(issued.iter().map(|(i, _)| i).collect::<Vec<_>>());
        v["test_ids_current"] = json!(issued.iter().filter(|(_, c)| voicechat::usable(&ctx) && *c == ctx).map(|(i, _)| i).collect::<Vec<_>>());
        let mut notes: Vec<String> = Vec::new();
        if v["installed"]["filename"].is_string() && v["installed"]["svc_version"].is_null() {
            notes.push("認不出已裝 Simple Voice Chat 的版本號，檢查結果無法對應到版本，所以不會顯示為通過。".into());
        }
        if let (Some(run), Some(cfg)) = (v["service"]["port"].as_u64(), ctx["port"].as_u64())
            && run != cfg
        {
            notes.push(format!("這次開機語音服務用的是 UDP {run}，但設定檔現在是 {cfg}（設定改過但還沒重開？）。重開伺服器後再檢查。"));
        }
        v["evidence_notes"] = json!(notes);
        v["evidence_context"] = ctx;
        let check = crate::artifact_tx::ensure_safe(&dir).and_then(|_| if loader == "fabric" { crate::mods::ensure_safe(&dir) } else { Ok(()) });
        v["transaction"] = match check {
            Ok(()) => Value::Null,
            Err(e) => json!({"blocked": e.msg}),
        };
        v
    }
}
