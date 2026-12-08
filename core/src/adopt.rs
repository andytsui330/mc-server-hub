//! 既有伺服器原地接管：唯讀盤點（不執行啟動檔、不開程序、不寫任何檔），判定實際入口、版本、世界涵蓋，
//! 以及平台能不能安全地開關機（managed）或只能登記盤點（inventory_only）。檔名與日誌只是線索，不當答案。
use crate::jar::Jar;
use crate::server::launch::{self, Mode};
use crate::{create, java, platform, Result, UserError};
use serde_json::{json, Value};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

pub const MANAGED: &str = "managed";
pub const INVENTORY_ONLY: &str = "inventory_only";

fn err(msg: impl Into<String>) -> UserError {
    UserError::new(msg.into())
}

/// 真正位置：解析 junction／symlink；Windows 去掉 `\\?\` 前綴，讓畫面與比對都用一般寫法。
pub fn canonical(p: &Path) -> io::Result<PathBuf> {
    let c = fs::canonicalize(p)?;
    #[cfg(windows)]
    {
        let s = c.to_string_lossy();
        if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{r}")));
        }
        if let Some(r) = s.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(r));
        }
    }
    Ok(c)
}

/// 同一個資料夾的比對鍵：真正位置（解析連結），Windows／Mac 不分大小寫。
pub fn same_dir_key(p: &Path) -> String {
    let c = canonical(p).or_else(|_| std::path::absolute(p)).unwrap_or_else(|_| p.to_path_buf());
    let s = c.to_string_lossy().trim_end_matches(['\\', '/']).to_string();
    if platform::OS == platform::Os::Other { s } else { s.to_lowercase() }
}

/// 這個路徑本身是不是連結（symlink、junction 或其他 reparse point）。
pub fn is_link(p: &Path) -> bool {
    let Ok(m) = fs::symlink_metadata(p) else { return false };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return true; // FILE_ATTRIBUTE_REPARSE_POINT
        }
    }
    m.file_type().is_symlink()
}

/// session.lock 被別的程序鎖住＝有 Minecraft 伺服器正在用這個世界。只開唯讀、只試共享鎖，不改檔案。
fn locked(p: &Path) -> bool {
    let Ok(f) = fs::File::open(p) else { return false };
    match f.try_lock_shared() {
        Ok(()) => {
            let _ = f.unlock();
            false
        }
        Err(fs::TryLockError::WouldBlock) => true,
        Err(_) => false,
    }
}

/// 啟動檔有沒有把伺服器帶離這個資料夾或丟到背景（切到別的資料夾、start、nohup、結尾 &…）。
/// 有的話平台無法確認實際工作資料夾與正常 stop 通道，只能登記盤點；其他複雜寫法照 2.0.2 由平台直接執行。
fn detached(text: &str) -> Option<&'static str> {
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('@').trim();
        let low = line.to_lowercase();
        if low.is_empty() || low.starts_with("::") || low.starts_with("rem ") || low.starts_with('#') {
            continue;
        }
        let (word, rest) = low.split_once(char::is_whitespace).map_or((low.as_str(), ""), |(w, r)| (w, r.trim()));
        if matches!(word, "cd" | "chdir" | "pushd") {
            let arg = rest.trim_start_matches("/d").trim().trim_matches('"').trim_end_matches(['\\', '/']);
            let own = matches!(arg, "%~dp0" | "." | "%cd%" | "") || (rest.contains("dirname") && rest.contains("$0"));
            if !own {
                return Some("啟動檔會切換到別的資料夾再開服，平台無法確認實際的工作資料夾與世界");
            }
        }
        if matches!(word, "start" | "nohup" | "setsid" | "screen" | "tmux" | "disown") || (low.ends_with('&') && !low.ends_with("&&")) {
            return Some("啟動檔會把伺服器丟到另一個視窗或背景執行，平台接不到主控台，也無法正常關機");
        }
    }
    None
}

/// 有世界正被別的程式使用就回世界名稱（不能只看遊戲埠）。
pub fn world_in_use(root: &Path) -> Option<String> {
    let cov = world_coverage(root);
    let mut names: Vec<String> = cov["covered"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
    names.extend(cov["uncovered"].as_array().into_iter().flatten().filter_map(|u| u["name"].as_str()).map(String::from));
    names.into_iter().find(|n| locked(&root.join(n).join("session.lock")))
}

/// 世界與備份涵蓋：level-name 的三個世界（含新版 world/dimensions 內容）算平台涵蓋；
/// 子資料夾世界、連結世界、插件建立的額外世界列「未涵蓋」，平台不刪也不搬。
pub fn world_coverage(root: &Path) -> Value {
    let raw = launch::read_prop(root, "level-name").filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "world".into());
    let nested = raw.contains(['/', '\\']);
    let level = Path::new(&raw).file_name().and_then(|s| s.to_str()).unwrap_or("world").to_string();
    let names = [(level.clone(), "overworld"), (format!("{level}_nether"), "nether"), (format!("{level}_the_end"), "end")];
    let (mut worlds, mut covered, mut uncovered) = (Vec::new(), Vec::new(), Vec::new());
    let nested_rel = raw.replace('\\', "/");
    // level-name 含路徑且那個子資料夾存在：實際世界在子資料夾，根目錄同名資料夾（若有）不是現役世界，全部不算涵蓋
    let nested_live = nested && root.join(&raw).is_dir();
    for (name, role) in names.iter().filter(|_| !nested_live) {
        let p = root.join(name);
        if fs::symlink_metadata(&p).is_err() {
            worlds.push(json!({"name": name, "role": role, "exists": false}));
            continue;
        }
        let linked = is_link(&p);
        let layout = match *role {
            "overworld" if p.join("dimensions").is_dir() => "dimensions（新版：地獄、終界等維度在世界資料夾的 dimensions 裡）",
            "nether" if p.join("DIM-1").is_dir() => "classic（舊版分開資料夾，維度在 DIM-1）",
            "end" if p.join("DIM1").is_dir() => "classic（舊版分開資料夾，維度在 DIM1）",
            _ => "classic",
        };
        worlds.push(json!({"name": name, "role": role, "exists": true, "linked": linked, "layout": layout}));
        if linked {
            uncovered.push(json!({"name": name, "why": "世界資料夾是連結，平台不備份連結指到的內容"}));
        } else {
            covered.push(json!(name));
        }
    }
    if nested_live {
        uncovered.push(json!({"name": nested_rel, "why": "世界放在子資料夾（level-name 含路徑），平台備份不涵蓋，請自行備份"}));
    }
    let mut extra: Vec<String> = fs::read_dir(root).into_iter().flatten().flatten()
        .filter(|e| e.path().is_dir() && e.path().join("level.dat").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.') && (nested_live || !names.iter().any(|(w, _)| w == n)) && nested_rel.split('/').next() != Some(n.as_str()))
        .collect();
    extra.sort();
    for n in extra {
        uncovered.push(json!({"name": n, "why": "額外世界（多半是插件建立），平台備份不涵蓋，也不會刪除或搬移"}));
    }
    // 平台備份遇到連結世界或子資料夾世界會整個拒絕：明講，不讓畫面以為其他世界照常備份
    let blocked = if nested_live {
        Some("世界在子資料夾，平台目前無法備份這台，請自行備份")
    } else if worlds.iter().any(|w| w["linked"] == true) {
        Some("有世界資料夾是連結，平台目前無法備份這台，請自行備份")
    } else {
        None
    };
    json!({"worlds": worlds, "covered": covered, "uncovered": uncovered, "backup_blocked": blocked})
}

/// 看 JAR 內容判斷是不是伺服器本體（Paperclip／原版 bundler／Fabric 啟動器）；不是就回 None。
pub fn classify(path: &Path) -> Option<Value> {
    let mut z = Jar::open(path).ok()?;
    let mut text = |n: &str| z.read(n).ok().flatten().map(|b| String::from_utf8_lossy(&b).into_owned());
    let manifest = text("META-INF/MANIFEST.MF").unwrap_or_default();
    let main = manifest.lines().find_map(|l| l.strip_prefix("Main-Class:")).map(|s| s.trim().to_string()).unwrap_or_default();
    let version: Option<Value> = text("version.json").and_then(|t| serde_json::from_str(&t).ok());
    let listed: Vec<String> = text("META-INF/versions.list").and_then(|t| t.lines().next().map(|l| l.split('\t').map(String::from).collect())).unwrap_or_default();
    let install = text("install.properties").unwrap_or_default();
    let patch = text("patch.properties").unwrap_or_default();
    let prop = |t: &str, k: &str| t.lines().find_map(|l| l.trim().strip_prefix(k)).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let bundled = listed.get(2).map(|f| f.rsplit('/').next().unwrap_or("").to_lowercase());
    let mut mc = version.as_ref().and_then(|v| v["id"].as_str()).map(String::from).or_else(|| listed.get(1).cloned());
    let mut evidence = vec![json!({"field": "類型", "source": format!("JAR 內 Main-Class：{main}")})];
    let (kind, loader) = if main.starts_with("io.papermc.paperclip") {
        match bundled.as_deref() {
            Some(f) if f.starts_with("paper-") => ("paper".to_string(), "Paper".to_string()),
            Some(f) => {
                let fork = f.split('-').next().unwrap_or("paper").to_string();
                let mut label = fork.clone();
                if let Some(c) = label.get_mut(0..1) {
                    c.make_ascii_uppercase();
                }
                (fork, label)
            }
            None => {
                mc = mc.or_else(|| prop(&patch, "version="));
                ("paper".to_string(), "Paper".to_string())
            }
        }
    } else if matches!(main.as_str(), "net.minecraft.bundler.Main" | "net.minecraft.server.Main" | "net.minecraft.server.MinecraftServer") {
        ("vanilla".to_string(), String::new())
    } else if main.contains("fabricmc") {
        mc = mc.or_else(|| prop(&install, "game-version="));
        ("fabric".to_string(), "Fabric".to_string())
    } else {
        return None;
    };
    if bundled.is_some() {
        evidence.push(json!({"field": "版本", "source": "JAR 內 META-INF/versions.list"}));
    }
    if version.is_some() {
        evidence.push(json!({"field": "版本與 Java", "source": "JAR 內 version.json"}));
    }
    let java_min = version.as_ref().and_then(|v| v["java_version"].as_u64()).map(|n| n as u32).or_else(|| mc.as_deref().and_then(java::java_for_mc));
    Some(json!({"name": path.file_name().map(|n| n.to_string_lossy().into_owned()), "kind": kind, "loader": loader,
                "minecraft": mc, "java_min": java_min, "evidence": evidence}))
}

/// 資料夾根目錄裡看得出是伺服器本體的 JAR（依檔名排序）。
fn candidates(root: &Path) -> Vec<Value> {
    let mut jars: Vec<PathBuf> = fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jar")) && fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))
        .collect();
    jars.sort();
    jars.iter().filter_map(|p| classify(p)).collect()
}

/// 2.0.2 曾把 Paper 1.21（資料夾自帶 neoforged 改名工具）記成 NeoForge：
/// 紀錄是 NeoForge／Forge、資料夾裡沒有該載入器本體、根目錄有 JAR 內容確定是 Paper（Paperclip 打包的 paper-*），才算記錯。
pub fn misrecorded_paper(dir: &Path, loader: &str) -> bool {
    let body = match loader.to_ascii_lowercase().as_str() {
        "neoforge" => "libraries/net/neoforged/neoforge",
        "forge" => "libraries/net/minecraftforge/forge",
        _ => return false,
    };
    dir.is_dir() && !dir.join(body).exists() && candidates(dir).iter().any(|c| c["kind"] == "paper")
}

/// 使用者選的入口只能是這個資料夾裡、看得出是伺服器本體的 JAR（不接受 ..、絕對路徑或資料夾）。
fn check_entry(root: &Path, entry: &str) -> Result<Value> {
    let bad = || err("選的入口不是這個資料夾裡的伺服器 JAR，請重新選擇");
    let rel = Path::new(entry);
    if entry.is_empty() || rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(bad());
    }
    let p = root.join(rel);
    if !fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) {
        return Err(bad());
    }
    classify(&p).ok_or_else(bad)
}

/// 從 Direct 啟動指令抽出 `-jar` 後面的檔案（引號照 Windows／sh 規則拿掉）。
fn jar_of(cmd: &str) -> Option<String> {
    let words = launch::sh_split(cmd).or_else(|| Some(cmd.split_whitespace().map(|w| w.trim_matches('"').to_string()).collect()))?;
    words.iter().position(|w| w.eq_ignore_ascii_case("-jar")).and_then(|i| words.get(i + 1).cloned())
}

/// 沒有啟動檔時，建議新建的獨立啟動檔內容（只預覽；另一次確認才寫入）。
/// 格式同平台自己產生的啟動檔（platform::start_script）：先切回啟動檔所在資料夾，註解只用 ASCII。
pub fn new_script_text(entry: &str, ram_gb: u32) -> Result<String> {
    if entry.contains(['"', '%', '$', '`', '^', '&', '|', '<', '>', '!', '\n', '\r']) {
        return Err(err("這個 JAR 的檔名含有特殊符號，平台不幫它建立啟動檔；請改成一般檔名再試"));
    }
    let ram = ram_gb.clamp(1, 64);
    Ok(if platform::OS == platform::Os::Win {
        format!("@echo off\r\nREM MC Server Hub launcher for an adopted server\r\ncd /d \"%~dp0\"\r\njava -Xms1G -Xmx{ram}G -jar \"{entry}\" nogui\r\npause\r\n")
    } else {
        format!("#!/bin/sh\n# MC Server Hub launcher for an adopted server\ncd \"$(dirname \"$0\")\" || exit 1\nexec java -Xms1G -Xmx{ram}G -jar \"{entry}\" nogui\n")
    })
}

/// 使用者第二次確認後才呼叫：只新建啟動檔，已有同名檔就拒絕（絕不覆蓋）。
/// Windows 跟平台自己的啟動檔一樣用系統編碼（cmd 才讀得懂中文檔名）。
pub fn create_launch(root: &Path, entry: &str, ram_gb: u32) -> Result<String> {
    check_entry(root, entry)?;
    let name = platform::start_script_name(platform::OS);
    let text = new_script_text(entry, ram_gb)?;
    let bytes = if platform::OS == platform::Os::Win {
        platform::encode_text(&text).ok_or_else(|| err("JAR 檔名裡有這台電腦的系統編碼存不了的字，平台不幫它建立啟動檔；請改檔名再試"))?
    } else {
        text.into_bytes()
    };
    let p = root.join(name);
    let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|e| err(format!("建立啟動檔失敗（不會覆蓋既有檔案）：{e}")))?;
    io::Write::write_all(&mut f, &bytes).and_then(|_| f.sync_all()).map_err(|e| {
        let _ = fs::remove_file(&p);
        err(format!("建立啟動檔失敗：{e}"))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o755));
    }
    Ok(name.to_string())
}

/// 唯讀預覽：回 minecraft, loader, java_min, entry, canonical_root, mode, reason, worlds, coverage（§1.3），
/// 另附 entries（候選入口）、needs_entry、launch（現有／建議新建的啟動檔）、warnings、evidence。
pub fn inspect(dir: &Path, selected_entry: Option<&str>) -> Result<Value> {
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(err("找不到這個資料夾，請重新選擇"));
    }
    let root = canonical(dir).map_err(|e| err(format!("讀不到這個資料夾：{e}")))?;
    let (mut reasons, mut warnings): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    // 結尾斜線會讓 POSIX 的 lstat 跟著連結走：先拿掉再判斷
    let plain = dir.to_string_lossy();
    let plain = plain.trim_end_matches(['\\', '/']);
    let plain = if plain.is_empty() || plain.ends_with(':') { dir.to_path_buf() } else { PathBuf::from(plain) };
    if is_link(&plain) || is_link(dir) {
        reasons.push("這個資料夾是捷徑／連結（junction 或 symlink），真正位置在別處；平台只登記，不開關機也不寫入".into());
    }
    let entries = candidates(&root);
    let script = launch::find_bat(&root, platform::OS);
    let parsed = script.as_ref().map(|b| launch::parse_launch(&root, b));
    let active_modloader = parsed.as_ref().and_then(|entry| entry.as_ref().ok())
        .filter(|entry| entry.mode == Mode::Direct).and_then(|entry| create::modloader_from_launch(&entry.cmd));
    let mut script_entry: Option<String> = None;
    let mut modloader = false;
    let mode = match &parsed {
        Some(Ok(l)) if l.mode == Mode::Direct => {
            if let Some(j) = jar_of(&l.cmd) {
                let rel = Path::new(&j);
                let outside = rel.is_absolute() || rel.components().any(|c| matches!(c, Component::ParentDir));
                match canonical(&root.join(rel)) {
                    Ok(c) if c.starts_with(&root) => script_entry = Some(c.strip_prefix(&root).unwrap_or(rel).to_string_lossy().replace('\\', "/")),
                    Ok(_) => reasons.push(format!("啟動檔指定的 {j} 不在這個資料夾裡（實際是 JAR 在別處），平台無法確認它的資料")),
                    Err(_) if outside => reasons.push(format!("啟動檔指定的 {j} 不在這個資料夾裡，平台無法確認它的資料")),
                    Err(_) => {
                        warnings.push(format!("啟動檔指定的 {j} 不存在，開機前請確認"));
                        script_entry = Some(j.replace('\\', "/"));
                    }
                }
            } else if active_modloader.is_some() || l.cmd.contains("@libraries/") {
                modloader = true;
            } else {
                reasons.push("啟動檔裡看不出實際入口（沒有 -jar），平台無法確認要執行哪個檔".into());
            }
            Some("direct")
        }
        Some(Ok(_)) => {
            let text = script.as_ref().and_then(|s| launch::read_text_any(&root.join(s)).ok()).unwrap_or_default();
            match detached(&text) {
                Some(r) => reasons.push(r.into()),
                None => warnings.push("啟動檔寫法比較複雜，平台會直接執行它；看不出實際入口與版本，請自行確認".into()),
            }
            Some("script")
        }
        Some(Err(e)) => {
            reasons.push(format!("啟動檔讀不到（{e}）"));
            None
        }
        None => None,
    };
    let picked = match selected_entry.filter(|s| !s.is_empty()) {
        Some(sel) => {
            let info = check_entry(&root, sel)?;
            if let Some(se) = &script_entry
                && !se.eq_ignore_ascii_case(sel)
            {
                return Err(err(format!("啟動檔用的是 {se}，和選的 {sel} 不一樣；要換入口請先改啟動檔")));
            }
            Some((sel.to_string(), Some(info)))
        }
        None => match (&script_entry, script.is_some()) {
            (Some(se), _) => Some((se.clone(), classify(&root.join(se)))),
            (None, false) if entries.len() == 1 => Some((entries[0]["name"].as_str().unwrap_or_default().to_string(), Some(entries[0].clone()))),
            _ => None,
        },
    };
    let needs_entry = picked.is_none() && !modloader && entries.len() > 1 && script.is_none();
    let info = picked.as_ref().and_then(|(_, i)| i.clone());
    let (mut minecraft, mut loader, mut java_min) = (info.as_ref().and_then(|i| i["minecraft"].as_str().map(String::from)), info.as_ref().map(|i| i["loader"].as_str().unwrap_or("").to_string()), info.as_ref().and_then(|i| i["java_min"].as_u64()));
    if modloader && let Some((mc, l)) = active_modloader.or_else(|| create::modloader_version(&root)) {
        java_min = create::modloader_java(&root, &mc).map(u64::from);
        (minecraft, loader) = (Some(mc), Some(l.to_string()));
    }
    if picked.as_ref().is_some_and(|(_, i)| i.is_none()) && script_entry.as_ref().is_some_and(|e| root.join(e).is_file()) {
        warnings.push("入口 JAR 看不出是哪種伺服器或哪個版本，請自行確認".into());
    }
    if script.is_none() {
        reasons.push(if needs_entry {
            "這個資料夾有多個伺服器 JAR，請選實際入口（平台不會用檔名或日誌猜）".into()
        } else if picked.is_some() {
            "沒有啟動檔：可以先只登記；要讓平台開關機，請另外確認建立獨立啟動檔".into()
        } else {
            "找不到啟動檔，也看不出伺服器 JAR".into()
        });
    }
    let coverage = world_coverage(&root);
    for w in coverage["worlds"].as_array().into_iter().flatten() {
        if w["linked"] == true {
            reasons.push(format!("世界資料夾 {} 是連結，平台不寫入也不開關機", w["name"].as_str().unwrap_or("")));
        }
    }
    let in_use = world_in_use(&root);
    if let Some(w) = &in_use {
        reasons.push(format!("另一個程式正在使用世界「{w}」（session.lock 被鎖住）：可能是外部 Java 或其他管理工具；平台只登記，不開關機也不寫入"));
    }
    let log_hint = launch::read_text_any(&root.join("logs/latest.log")).ok().and_then(|t| {
        t.lines().find_map(|l| l.split("Starting minecraft server version ").nth(1).map(|v| v.trim().to_string()))
    });
    let new_script = match (&script, &picked) {
        (None, Some((e, _))) => Some(match new_script_text(e, 4) {
            Ok(t) => json!({"name": platform::start_script_name(platform::OS), "preview": t}),
            Err(x) => json!({"name": platform::start_script_name(platform::OS), "preview": "", "error": x.msg}),
        }),
        _ => None,
    };
    // 沒啟動檔時唯一的原因就是「沒有啟動檔」、且檔名能安全寫進啟動檔，才能經另一次確認建立獨立啟動檔
    let can_create_launch = new_script.as_ref().is_some_and(|n| n.get("error").is_none()) && reasons.len() == 1;
    let mode_str = if reasons.is_empty() { MANAGED } else { INVENTORY_ONLY };
    let mut evidence: Vec<Value> = info.as_ref().map(|i| i["evidence"].as_array().cloned().unwrap_or_default()).unwrap_or_default();
    if let Some(s) = &script {
        evidence.push(json!({"field": "入口", "source": format!("啟動檔 {s}")}));
    }
    if let Some(v) = &log_hint {
        evidence.push(json!({"field": "參考", "source": format!("logs/latest.log 寫著 {v}（只當參考，不當答案）")}));
    }
    Ok(json!({
        "minecraft": minecraft, "loader": loader, "java_min": java_min,
        "entry": picked.as_ref().map(|(e, _)| e.clone()).or_else(|| modloader.then(|| "@libraries（安裝器的啟動參數）".to_string())),
        "canonical_root": root.display().to_string(), "mode": mode_str, "reason": reasons.join("；"),
        "worlds": coverage["worlds"], "coverage": {"covered": coverage["covered"], "uncovered": coverage["uncovered"], "backup_blocked": coverage["backup_blocked"]},
        "entries": entries, "needs_entry": needs_entry, "in_use": in_use,
        "launch": {"script": script, "mode": mode, "new_script": new_script, "can_create": can_create_launch},
        "plugins": fs::read_dir(root.join("plugins")).map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("jar"))).count()).unwrap_or(0),
        "warnings": warnings, "evidence": evidence, "log_hint": log_hint,
    }))
}
