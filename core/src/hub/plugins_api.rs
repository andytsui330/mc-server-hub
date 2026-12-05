//! 插件管理的平台入口（2.1.0 任務 6）：伺服器類型與版本一律從實際資料夾判定，畫面送來的只拿來比對；
//! 計畫只回摘要與一次性代號（綁伺服器＋環境、五分鐘到期），確認後在背景換檔，進度走維護狀態。
use super::*;
use crate::plugins::{self, Target};

/// 只讀的插件路由；其餘（預覽計畫、套用）都算寫入路徑，只登記盤點的伺服器一律拒絕。
fn read_only(path: &str) -> bool {
    matches!(path, "/api/plugins/list" | "/api/plugins/search" | "/api/plugins/updates")
}

impl Hub {
    /// 從伺服器資料夾判定（不信畫面自填的 paper／版本）；畫面有送 platform／loader／minecraft 就必須一致。
    fn plugin_target(&self, s: &Server, body: &Value) -> crate::Result<Target> {
        let cfg = s.cfg();
        let entry = cfg["adopt"]["entry"].as_str().filter(|e| e.to_ascii_lowercase().ends_with(".jar"));
        let v = crate::adopt::inspect(&s.dir(), entry)?;
        let loader = v["loader"].as_str().unwrap_or("").to_ascii_lowercase();
        let minecraft = v["minecraft"].as_str().unwrap_or("").to_string();
        if loader != "paper" || minecraft.is_empty() {
            return Err(UserError::new("插件管理只支援認得出遊戲版本的 Paper 伺服器；Fabric／Forge 請用模組管理，原版不能裝插件。"));
        }
        let differs = |k: &str, actual: &str| body.get(k).and_then(Value::as_str).filter(|x| !x.is_empty()).is_some_and(|x| !x.eq_ignore_ascii_case(actual));
        if differs("platform", &loader) || differs("loader", &loader) || differs("minecraft", &minecraft) {
            return Err(UserError::new("畫面上的伺服器類型或版本與實際伺服器不同，請重新整理後再試。"));
        }
        Ok(Target { minecraft, platform: loader })
    }

    pub(super) fn plugins_api(&self, s: &Server, path: &str, body: &Value) -> Value {
        if !read_only(path) && crate::settings::inventory_only(&s.cfg()) {
            return json!({"error": crate::settings::INVENTORY_ONLY_MSG});
        }
        let target = match self.plugin_target(s, body) {
            Ok(t) => t,
            Err(e) => return user_err(e),
        };
        // 代號綁「這台＋這個環境」：伺服器版本或類型在預覽後變了，舊代號就取不回來。
        let action = format!("plugins:{}:{}", target.platform, target.minecraft);
        let dir = s.dir();
        let client = || plugins::Client::new(|url: &str| net::fetch_json_from(url, &net::Source::Modrinth));
        let plan = match path {
            "/api/plugins/list" => return self.plugin_list(s, &target),
            "/api/plugins/search" => return client().search(&target, body["query"].as_str().unwrap_or("")).map(|hits| json!({"hits": hits})).unwrap_or_else(user_err),
            "/api/plugins/updates" => return client().check_updates(&target, &dir).map(|updates| json!({"updates": updates})).unwrap_or_else(user_err),
            "/api/plugins/plan" => client().plan_install(&target, body["project_id"].as_str().unwrap_or(""), &dir),
            "/api/plugins/update-plan" => {
                let ids: Vec<String> = body["projects"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
                client().plan_updates(&target, &ids, &dir)
            }
            "/api/plugins/import-plan" => plugins::plan_local(&target, Path::new(body["source_path"].as_str().unwrap_or("")), &dir),
            "/api/plugins/action-plan" => plugins::plan_action(&target, &dir, body["plugin_id"].as_str().unwrap_or(""), body["action"].as_str().unwrap_or("")),
            "/api/plugins/apply" => return self.plugin_apply(s, target, &action, body),
            _ => return json!({"error": "not found"}),
        };
        match plan {
            Ok(plan) => {
                let mut view = plan.to_json();
                view["token"] = json!(self.plugin_plans.insert(&s.id(), &action, plan));
                view["target"] = json!({"minecraft": target.minecraft, "platform": target.platform});
                view
            }
            Err(e) => user_err(e),
        }
    }

    /// 一次性取回計畫（試過就作廢）→ 確認世界沒被別的程式占用、沒有未完成交易 → 取得維護鎖 → 背景換檔。
    fn plugin_apply(&self, s: &Server, target: Target, action: &str, body: &Value) -> Value {
        if body["confirm"] != true {
            return json!({"error": "請先確認插件變更清單"});
        }
        let plan = match self.plugin_plans.take(&s.id(), action, body["token"].as_str().unwrap_or("")) {
            Ok(p) => p,
            Err(e) => return user_err(e),
        };
        let dir = s.dir();
        if let Some(w) = crate::adopt::world_in_use(&dir) {
            return json!({"error": format!("另一個程式正在使用世界「{w}」，請先關掉它再換插件")});
        }
        if let Err(e) = crate::artifact_tx::ensure_safe(&dir) {
            return user_err(e);
        }
        if let Err(e) = s.begin_maintenance() {
            return json!({"error": e});
        }
        let me = s.clone();
        std::thread::spawn(move || {
            me.maintenance_progress("正在下載、核對並換插件檔…");
            let r = plugins::apply(&me.dir(), &target, &plan, |url, p, hash, size| {
                me.maintenance_progress("正在下載並核對插件…");
                net::download_from(url, p, Some(hash), Some(size), &mut |_| {}, &net::Source::Modrinth)
            });
            me.finish_maintenance(r.map(|mut v| {
                v["text"] = json!(format!("{}要重開伺服器才會載入。", v["text"].as_str().unwrap_or("")));
                v
            }));
        });
        json!({"ok": true})
    }

    /// 清單＋本次開機的載入結果＋開機前快照；只讀。
    fn plugin_list(&self, s: &Server, t: &Target) -> Value {
        let dir = s.dir();
        let mut v = match plugins::list_installed(&dir) {
            Ok(v) => v,
            Err(e) => return user_err(e),
        };
        let lines: Vec<String> = s.logs_since(0).1.into_iter().map(|(_, l)| l).collect();
        v["load"] = plugins::load_report(&dir, &lines, s.alive()).unwrap_or_else(user_err);
        v["target"] = json!({"minecraft": t.minecraft, "platform": t.platform});
        v["inventory_only"] = json!(crate::settings::inventory_only(&s.cfg()));
        v["transaction"] = match crate::artifact_tx::ensure_safe(&dir) {
            Ok(()) => Value::Null,
            Err(e) => json!({"blocked": e.msg}),
        };
        v
    }
}
