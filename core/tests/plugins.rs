//! 任務 5：插件搜尋、描述身份與相依解析。全部離線假資料；JAR 由測試自己組，不含第三方程式。
use mc_hub_core::{
    Result, UserError,
    artifact_tx,
    plugins::{self, Client, Target},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

fn temp(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let base = std::env::var_os("MCHUB_DATA_DIR").expect("tests require isolated MCHUB_DATA_DIR");
    let dir = PathBuf::from(base).join(format!(
        "plugins-{tag}-{}-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    fs::create_dir_all(dir.join("plugins")).unwrap();
    dir
}
fn paper() -> Target {
    Target { minecraft: "1.21.1".into(), platform: "paper".into() }
}
/// 樣本 ID 用隨機感的英數字，不對應真實專案。
fn project(id: &str, ptype: &str, side: &str) -> Value {
    json!({"id":id,"slug":format!("{id}-slug"),"title":format!("Title {id}"),"project_type":ptype,"server_side":side,"client_side":"unsupported"})
}
fn version(project: &str, id: &str, loaders: &[&str]) -> Value {
    json!({"id":id,"project_id":project,"name":id,"version_number":format!("1.0-{id}"),"version_type":"release","status":"listed",
        "date_published":"2026-01-01T00:00:00Z","game_versions":["1.21.1"],"loaders":loaders,"dependencies":[],
        "files":[{"filename":format!("{project}-{id}.jar"),"url":format!("https://cdn.modrinth.com/data/{project}/versions/{id}/{project}-{id}.jar"),
            "primary":true,"size":10,"hashes":{"sha1":"a9993e364706816aba3e25717850c26c9cd0d89d","sha512":"0".repeat(128)}}]})
}
type Seen = Arc<Mutex<Vec<String>>>;
fn client(projects: Vec<Value>, versions: Vec<Value>) -> (Client<impl FnMut(&str) -> Result<Value>>, Seen) {
    let mut map: HashMap<String, Value> = HashMap::new();
    for p in projects {
        map.insert(format!("/project/{}", p["id"].as_str().unwrap()), p);
    }
    for v in versions {
        let pid = v["project_id"].as_str().unwrap().to_string();
        map.insert(format!("/version/{}", v["id"].as_str().unwrap()), v.clone());
        map.entry(format!("/project/{pid}/version")).or_insert(json!([])).as_array_mut().unwrap().push(v);
    }
    map.insert("/search".into(), json!({"hits":[
        {"project_id":"WEdit001","slug":"we","title":"World Edit like","description":"d","downloads":5,"project_type":"mod","server_side":"unknown"},
        {"project_id":"Perm0002","slug":"perm","title":"Perms","description":"d","downloads":3,"project_type":"plugin","server_side":"required"}
    ]}));
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let c = Client::new(move |url: &str| {
        log.lock().unwrap().push(url.to_string());
        let key = url.strip_prefix("https://api.modrinth.com/v2").expect("only API origin").split('?').next().unwrap();
        map.get(key).cloned().ok_or_else(|| UserError::new(format!("missing fixture {url}")))
    });
    (c, seen)
}
fn decode(url: &str) -> String {
    let b = url.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&url[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}
/// 最小 zip（不壓縮）。
fn write_jar(path: &Path, files: &[(&str, &[u8])]) {
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let common = |b: &mut Vec<u8>| {
            b.extend_from_slice(&20u16.to_le_bytes());
            b.extend_from_slice(&0u16.to_le_bytes());
            b.extend_from_slice(&0u16.to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(&crc.sum().to_le_bytes());
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
            b.extend_from_slice(&(name.len() as u16).to_le_bytes());
            b.extend_from_slice(&0u16.to_le_bytes());
        };
        dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        dir.extend_from_slice(&20u16.to_le_bytes());
        common(&mut dir);
        dir.extend_from_slice(&[0; 10]);
        dir.extend_from_slice(&(out.len() as u32).to_le_bytes());
        dir.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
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
    fs::write(path, out).unwrap();
}
fn names(plan: &artifact_tx::Plan) -> Vec<String> {
    plan.to_json()["changes"].as_array().unwrap().iter().map(|c| c["relative_path"].as_str().unwrap().to_string()).collect()
}

#[test]
fn plugin_facet_accepts_mod_project_and_unknown_side() {
    let dir = temp("facet");
    let (mut api, seen) = client(
        vec![project("WEdit001", "mod", "unknown")],
        vec![version("WEdit001", "V0000001", &["bukkit", "folia", "paper", "spigot"])],
    );
    let hits = api.search(&paper(), "edit").unwrap();
    let url = decode(seen.lock().unwrap().last().unwrap());
    assert!(url.contains("project_type:plugin"), "{url}");
    assert!(url.contains("versions:1.21.1"), "{url}");
    assert!(!url.contains("project_type:mod"), "{url}");
    for c in ["categories:paper", "categories:spigot", "categories:bukkit"] {
        assert!(url.contains(c), "{c} 不在 {url}");
    }
    assert!(!url.contains("server_side"), "插件不能沿用模組的 server_side 篩選：{url}");
    assert_eq!(hits.len(), 2, "回傳型別是 mod、server_side 未知仍要保留");
    assert_eq!(hits[0]["project_id"], "WEdit001");
    assert_eq!(hits[0]["source"], "modrinth");

    let plan = api.plan_install(&paper(), "WEdit001", &dir).unwrap();
    assert_eq!(names(&plan), ["plugins/WEdit001-V0000001.jar"]);
    assert!(!dir.join("plugins/WEdit001-V0000001.jar").exists(), "預覽不改檔");
    assert_eq!(plan.to_json()["scope"], "plugins");

    // 真正的模組（只有 fabric loader）不能被當插件裝
    let (mut api, _) = client(vec![project("Fabr0001", "mod", "required")], vec![version("Fabr0001", "F0000001", &["fabric"])]);
    assert!(api.plan_install(&paper(), "Fabr0001", &dir).is_err());

    // 描述檔判斷：plugin.yml 是插件；只有 fabric.mod.json 的是模組
    let p = dir.join("x.jar");
    write_jar(&p, &[("plugin.yml", b"name: Sample\nversion: '1.0'\nmain: a.b.C\napi-version: '1.21'\n")]);
    let info = plugins::inspect_jar(&p).unwrap();
    assert_eq!(info["kind"], "bukkit");
    assert_eq!(info["name"], "Sample");
    write_jar(&p, &[("fabric.mod.json", br#"{"id":"x"}"#)]);
    assert_eq!(plugins::inspect_jar(&p).unwrap()["kind"], "mod");
    write_jar(&p, &[("readme.txt", b"hi")]);
    assert_eq!(plugins::inspect_jar(&p).unwrap()["kind"], "unknown");
}

#[test]
fn paper_family_compatibility_is_directional() {
    assert!(plugins::accepts("paper", &["paper"]));
    assert!(plugins::accepts("paper", &["spigot"]));
    assert!(plugins::accepts("paper", &["bukkit"]));
    assert!(!plugins::accepts("paper", &["folia"]), "Folia 專用不等於 Paper 可用");
    assert!(!plugins::accepts("paper", &["fabric"]));
    assert!(!plugins::accepts("spigot", &["paper"]), "Paper 專用不可套 Spigot");
    assert!(plugins::accepts("spigot", &["bukkit", "spigot"]));

    let dir = temp("family");
    let p = dir.join("p.jar");
    write_jar(&p, &[("paper-plugin.yml", b"name: PaperOnly\nversion: 2\nmain: a.B\napi-version: '1.21'\n")]);
    let info = plugins::inspect_jar(&p).unwrap();
    assert_eq!(info["kind"], "paper");
    assert!(plugins::descriptor_accepts("paper", &info));
    assert!(!plugins::descriptor_accepts("spigot", &info));
    write_jar(&p, &[("plugin.yml", b"name: Generic\nversion: 1\nmain: a.B\n")]);
    let info = plugins::inspect_jar(&p).unwrap();
    assert!(plugins::descriptor_accepts("paper", &info) && plugins::descriptor_accepts("spigot", &info));

    // 版本檔只標 bukkit 也要選得到；只標 fabric 的新版本不能蓋過可用的 bukkit 版
    let mut newer = version("Gen00001", "G0000002", &["fabric"]);
    newer["date_published"] = json!("2026-06-01T00:00:00Z");
    let (mut api, _) = client(vec![project("Gen00001", "plugin", "required")], vec![version("Gen00001", "G0000001", &["bukkit"]), newer]);
    assert_eq!(names(&api.plan_install(&paper(), "Gen00001", &dir).unwrap()), ["plugins/Gen00001-G0000001.jar"]);
    // 只有 beta：不默默降級
    let mut beta = version("Beta0001", "B0000001", &["paper"]);
    beta["version_type"] = json!("beta");
    let (mut api, _) = client(vec![project("Beta0001", "plugin", "required")], vec![beta]);
    assert!(api.plan_install(&paper(), "Beta0001", &dir).is_err());
    // 非 paper 平台在本版直接拒絕
    let spigot = Target { platform: "spigot".into(), ..paper() };
    assert!(api.plan_install(&spigot, "Beta0001", &dir).is_err());
    assert!(api.search(&Target { platform: "fabric".into(), ..paper() }, "x").is_err());
}

#[test]
fn pinned_embedded_and_bidirectional_incompatible_are_resolved() {
    let dir = temp("deps");
    // 根插件：必要相依釘舊版 L0000001（最新是 L0000002）、內含 E、可選 O
    let mut root = version("Root0001", "R0000001", &["paper"]);
    root["dependencies"] = json!([
        {"project_id":"Lib00001","version_id":"L0000001","file_name":null,"dependency_type":"required"},
        {"project_id":"Emb00001","version_id":null,"file_name":null,"dependency_type":"embedded"},
        {"project_id":"Opt00001","version_id":null,"file_name":null,"dependency_type":"optional"}
    ]);
    let mut latest = version("Lib00001", "L0000002", &["paper"]);
    latest["date_published"] = json!("2026-09-01T00:00:00Z");
    let projects = vec![project("Root0001", "plugin", "unknown"), project("Lib00001", "plugin", "unknown"), project("Emb00001", "plugin", "unknown"), project("Opt00001", "plugin", "unknown")];
    let versions = vec![root.clone(), version("Lib00001", "L0000001", &["paper"]), latest, version("Emb00001", "E0000001", &["paper"]), version("Opt00001", "O0000001", &["paper"])];
    let (mut api, _) = client(projects.clone(), versions.clone());
    let plan = api.plan_install(&paper(), "Root0001", &dir).unwrap();
    let mut got = names(&plan);
    got.sort();
    assert_eq!(got, ["plugins/Lib00001-L0000001.jar", "plugins/Root0001-R0000001.jar"], "釘版不換 latest、embedded 不另裝、optional 不自動裝");
    let view = plan.to_json();
    assert_eq!(view["notes"]["optional"][0]["project_id"], "Opt00001");
    assert_eq!(view["notes"]["embedded"][0]["project_id"], "Emb00001");

    // 新插件宣告與已安裝的管理插件不相容
    let installed = |id: &str, deps: Value| json!({"source":"modrinth","project_id":id,"version_id":"I0000001","filename":format!("{id}.jar"),
        "sha1":"a9993e364706816aba3e25717850c26c9cd0d89d","size":3,"identity":null,"enabled":true,"dependencies":deps});
    let mut bad = version("Bad00001", "X0000001", &["paper"]);
    bad["dependencies"] = json!([{"project_id":"Old00001","version_id":null,"file_name":null,"dependency_type":"incompatible"}]);
    fs::write(dir.join("plugins/Old00001.jar"), b"abc").unwrap();
    fs::write(dir.join(".mchub-plugins.json"), json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":[installed("Old00001", json!([]))]}).to_string()).unwrap();
    let (mut api, _) = client(vec![project("Bad00001", "plugin", "unknown")], vec![bad]);
    assert!(api.plan_install(&paper(), "Bad00001", &dir).is_err(), "新→舊不相容");

    // 反方向：已安裝插件宣告與新插件不相容
    fs::write(dir.join(".mchub-plugins.json"), json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":[installed("Old00001",
        json!([{"project_id":"New00001","version_id":null,"file_name":null,"dependency_type":"incompatible"}]))]}).to_string()).unwrap();
    let (mut api, _) = client(vec![project("New00001", "plugin", "unknown")], vec![version("New00001", "N0000001", &["paper"])]);
    assert!(api.plan_install(&paper(), "New00001", &dir).is_err(), "舊→新不相容");

    // 計畫後的清單保留既有已管理插件
    fs::write(dir.join(".mchub-plugins.json"), json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":[installed("Old00001", json!([]))]}).to_string()).unwrap();
    let (mut api, _) = client(vec![project("New00001", "plugin", "unknown")], vec![version("New00001", "N0000001", &["paper"])]);
    let plan = api.plan_install(&paper(), "New00001", &dir).unwrap();
    let managed = plan.to_json()["notes"]["managed_after"].clone();
    assert_eq!(managed, json!(["Old00001", "New00001"]));
    // 已管理的插件不能用安裝路徑重裝（走更新流程）
    let (mut api, _) = client(vec![project("Old00001", "plugin", "unknown")], vec![version("Old00001", "I0000002", &["paper"])]);
    assert!(api.plan_install(&paper(), "Old00001", &dir).is_err());

    // 必要相依已由平台管理且版本相符：沿用，不重複下載
    let mut needs_old = version("Use00001", "U0000001", &["paper"]);
    needs_old["dependencies"] = json!([{"project_id":"Old00001","version_id":"I0000001","file_name":null,"dependency_type":"required"}]);
    let (mut api, _) = client(vec![project("Use00001", "plugin", "unknown")], vec![needs_old.clone()]);
    assert_eq!(names(&api.plan_install(&paper(), "Use00001", &dir).unwrap()), ["plugins/Use00001-U0000001.jar"]);
    // 釘的版本與已安裝的不同：停止，不換掉既有插件
    let mut wants_other = needs_old.clone();
    wants_other["dependencies"][0]["version_id"] = json!("I0000009");
    let (mut api, _) = client(vec![project("Use00001", "plugin", "unknown")], vec![wants_other]);
    assert!(api.plan_install(&paper(), "Use00001", &dir).is_err());
    // 已停用或檔案遺失的已管理插件不能滿足必要相依
    fs::write(dir.join(".mchub-plugins.json"), json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":[{"enabled":false,
        "source":"modrinth","project_id":"Old00001","version_id":"I0000001","filename":"Old00001.jar","sha1":"a9993e364706816aba3e25717850c26c9cd0d89d","size":3,"identity":null,"dependencies":[]}]}).to_string()).unwrap();
    let (mut api, _) = client(vec![project("Use00001", "plugin", "unknown")], vec![needs_old.clone()]);
    assert!(api.plan_install(&paper(), "Use00001", &dir).is_err(), "停用中");
    fs::write(dir.join(".mchub-plugins.json"), json!({"schema":1,"minecraft":"1.21.1","platform":"paper","extra":"keep me","managed":[installed("Old00001", json!([]))]}).to_string()).unwrap();
    fs::remove_file(dir.join("plugins/Old00001.jar")).unwrap();
    let (mut api, _) = client(vec![project("Use00001", "plugin", "unknown")], vec![needs_old]);
    assert!(api.plan_install(&paper(), "Use00001", &dir).is_err(), "檔案遺失");
    fs::write(dir.join("plugins/Old00001.jar"), b"abc").unwrap();

    // 釘的版本本身不相容：停止，不改用 latest
    let mut pin_bad = version("Pin00001", "P0000001", &["paper"]);
    pin_bad["dependencies"] = json!([{"project_id":"Lib00001","version_id":"L0000003","file_name":null,"dependency_type":"required"}]);
    let mut l3 = version("Lib00001", "L0000003", &["fabric"]);
    l3["game_versions"] = json!(["1.21.1"]);
    let (mut api, seen) = client(vec![project("Pin00001", "plugin", "unknown"), project("Lib00001", "plugin", "unknown")],
        vec![pin_bad, l3, version("Lib00001", "L0000002", &["paper"])]);
    assert!(api.plan_install(&paper(), "Pin00001", &dir).is_err());
    assert!(seen.lock().unwrap().iter().all(|u| !u.contains("/project/Lib00001/version")), "不得去抓 latest");

    // 同一專案先被釘版選中、之後又被不釘版要求：視為滿足，不是衝突；既有清單其他欄位保留
    let mut a = version("Aaa00001", "A0000001", &["paper"]);
    a["dependencies"] = json!([{"project_id":"Lib00001","version_id":null,"file_name":null,"dependency_type":"required"}]);
    let mut top = version("Top00001", "T0000001", &["paper"]);
    top["dependencies"] = json!([{"project_id":"Lib00001","version_id":"L0000001","file_name":null,"dependency_type":"required"},
        {"project_id":"Aaa00001","version_id":null,"file_name":null,"dependency_type":"required"}]);
    let mut newest = version("Lib00001", "L0000002", &["paper"]);
    newest["date_published"] = json!("2026-09-01T00:00:00Z");
    let (mut api, _) = client(vec![project("Top00001", "plugin", "unknown"), project("Aaa00001", "plugin", "unknown"), project("Lib00001", "plugin", "unknown")],
        vec![top, a, version("Lib00001", "L0000001", &["paper"]), newest]);
    let plan = api.plan_install(&paper(), "Top00001", &dir).unwrap();
    assert!(names(&plan).contains(&"plugins/Lib00001-L0000001.jar".to_string()));
    assert!(!names(&plan).contains(&"plugins/Lib00001-L0000002.jar".to_string()));
}

#[test]
fn unknown_required_identity_does_not_guess_provider() {
    let dir = temp("unknown");
    let with_deps = |deps: Value| {
        let mut v = version("Root0001", "R0000001", &["paper"]);
        v["dependencies"] = deps;
        v
    };
    let base_projects = || vec![project("Root0001", "plugin", "unknown"), project("Dep00001", "plugin", "unknown"), project("Dep00002", "plugin", "unknown")];
    // 只有 file_name 的必要相依
    let (mut api, _) = client(base_projects(), vec![with_deps(json!([{"project_id":null,"version_id":null,"file_name":"lib.jar","dependency_type":"required"}]))]);
    assert!(api.plan_install(&paper(), "Root0001", &dir).is_err());
    // 缺 project 與 version 的必要相依
    let (mut api, _) = client(base_projects(), vec![with_deps(json!([{"project_id":null,"version_id":null,"file_name":null,"dependency_type":"required"}]))]);
    assert!(api.plan_install(&paper(), "Root0001", &dir).is_err());
    // 必要相依在 Modrinth 找不到符合版本
    let (mut api, _) = client(base_projects(), vec![with_deps(json!([{"project_id":"Dep00001","version_id":null,"file_name":null,"dependency_type":"required"}]))]);
    assert!(api.plan_install(&paper(), "Root0001", &dir).is_err());
    // 循環相依
    let mut d1 = version("Dep00001", "D0000001", &["paper"]);
    d1["dependencies"] = json!([{"project_id":"Root0001","version_id":null,"file_name":null,"dependency_type":"required"}]);
    let (mut api, _) = client(base_projects(), vec![with_deps(json!([{"project_id":"Dep00001","version_id":null,"file_name":null,"dependency_type":"required"}])), d1]);
    assert!(api.plan_install(&paper(), "Root0001", &dir).is_err());
    // 版本衝突：兩條路徑要求同一專案的不同版本
    let mut a = version("Dep00001", "D0000001", &["paper"]);
    a["dependencies"] = json!([{"project_id":"Dep00002","version_id":"Q0000001","file_name":null,"dependency_type":"required"}]);
    let (mut api, _) = client(base_projects(), vec![
        with_deps(json!([{"project_id":"Dep00001","version_id":null,"file_name":null,"dependency_type":"required"},{"project_id":"Dep00002","version_id":"Q0000002","file_name":null,"dependency_type":"required"}])),
        a, version("Dep00002", "Q0000001", &["paper"]), version("Dep00002", "Q0000002", &["paper"]),
    ]);
    assert!(api.plan_install(&paper(), "Root0001", &dir).is_err());
    // 不認得的相依類型
    let (mut api, _) = client(base_projects(), vec![with_deps(json!([{"project_id":"Dep00001","dependency_type":"suggests"}]))]);
    assert!(api.plan_install(&paper(), "Root0001", &dir).is_err());
    // 可選相依只提示，不阻擋
    let (mut api, _) = client(base_projects(), vec![with_deps(json!([{"project_id":"Nope0001","version_id":null,"file_name":"x.jar","dependency_type":"optional"}]))]);
    let plan = api.plan_install(&paper(), "Root0001", &dir).unwrap();
    assert_eq!(names(&plan).len(), 1);

    // 只有檔名的必要相依：停止，而且沒有任何搜尋或用檔名去查的請求
    let (mut api, seen) = client(base_projects(), vec![with_deps(json!([{"project_id":null,"version_id":null,"file_name":"EssentialsX-2.20.jar","dependency_type":"required"}]))]);
    let e = api.plan_install(&paper(), "Root0001", &dir).unwrap_err();
    assert!(e.msg.contains("身份不明"), "{}", e.msg);
    assert!(seen.lock().unwrap().iter().all(|u| !u.contains("/search") && !u.contains("Essentials")), "{:?}", seen.lock().unwrap());
    // 必要相依只有不相容的版本（只標 fabric）：因相容性停止，而不是缺資料
    let (mut api, _) = client(base_projects(), vec![
        with_deps(json!([{"project_id":"Dep00001","version_id":null,"file_name":null,"dependency_type":"required"}])),
        version("Dep00001", "D0000009", &["fabric"]),
    ]);
    let e = api.plan_install(&paper(), "Root0001", &dir).unwrap_err();
    assert!(e.msg.contains("找不到符合"), "{}", e.msg);

    // 描述身份衝突：下載的新 JAR 與既有（含未管理）插件同名或 provides 同名，停止
    write_jar(&dir.join("plugins/Hand.jar"), &[("plugin.yml", b"name: Essentials\nversion: 1\nmain: a.B\nprovides: [EssentialsCore]\n")]);
    let staged = dir.join("staged.jar");
    write_jar(&staged, &[("plugin.yml", b"name: essentials\nversion: 2\nmain: x.Y\n")]);
    let e = plugins::check_staged(&paper(), &dir, &[&staged], &[]).unwrap_err();
    assert!(e.msg.contains("Hand.jar"), "{}", e.msg);
    write_jar(&staged, &[("plugin.yml", b"name: Other\nversion: 2\nmain: x.Y\nprovides:\n  - EssentialsCore\n")]);
    assert!(plugins::check_staged(&paper(), &dir, &[&staged], &[]).is_err());
    // 空白與底線視為同一身份
    write_jar(&dir.join("plugins/Spacey.jar"), &[("plugin.yml", b"name: My_Plugin\nversion: 1\nmain: a.B\n")]);
    write_jar(&staged, &[("plugin.yml", b"name: My Plugin\nversion: 2\nmain: x.Y\n")]);
    assert!(plugins::check_staged(&paper(), &dir, &[&staged], &[]).is_err());
    fs::remove_file(dir.join("plugins/Spacey.jar")).unwrap();
    // 替換同一個檔案時不算與自己衝突
    write_jar(&staged, &[("plugin.yml", b"name: Essentials\nversion: 3\nmain: a.B\n")]);
    assert!(plugins::check_staged(&paper(), &dir, &[&staged], &["hand.jar"]).is_ok());
    // 同一批裡兩個檔案同身份：停止
    let staged2 = dir.join("staged2.jar");
    write_jar(&staged, &[("plugin.yml", b"name: Twin\nversion: 1\nmain: a.B\n")]);
    write_jar(&staged2, &[("plugin.yml", b"name: Other2\nversion: 1\nmain: a.B\nprovides: [twin]\n")]);
    assert!(plugins::check_staged(&paper(), &dir, &[&staged, &staged2], &[]).is_err());
    // 既有插件的描述檔讀不懂：無法確認不撞身份，停止（不是略過）
    write_jar(&dir.join("plugins/Weird.jar"), &[("plugin.yml", b"name: !!tag X\nversion: 1\nmain: a.B\n")]);
    write_jar(&staged, &[("plugin.yml", b"name: Fresh\nversion: 1\nmain: a.B\n")]);
    let e = plugins::check_staged(&paper(), &dir, &[&staged], &[]).unwrap_err();
    assert!(e.msg.contains("Weird.jar"), "{}", e.msg);
    fs::remove_file(dir.join("plugins/Weird.jar")).unwrap();
    // 沒有描述檔、也不是插件的 JAR 不參與比對
    fs::write(dir.join("plugins/notazip.jar"), b"junk").unwrap();
    assert!(plugins::check_staged(&paper(), &dir, &[&staged], &[]).is_ok());
    // 下載到的其實是模組或沒有描述檔：停止
    write_jar(&staged, &[("fabric.mod.json", b"{}")]);
    assert!(plugins::check_staged(&paper(), &dir, &[&staged], &[]).is_err());
    // 描述檔本身同時有兩份且名字不一致：停止
    write_jar(&staged, &[("plugin.yml", b"name: A\nversion: 1\nmain: a.B\n"), ("paper-plugin.yml", b"name: B\nversion: 1\nmain: a.B\n")]);
    assert!(plugins::inspect_jar(&staged).is_err());
}

#[test]
fn descriptor_yaml_is_parsed_as_data_only() {
    let dir = temp("yaml");
    let p = dir.join("y.jar");
    let yml = b"# comment\nname: \"Fancy Plugin\"\nversion: 1.2.3\nmain: com.example.Main\napi-version: '1.21'\ndepend: [Vault, 'LuckPerms']\nsoftdepend:\n  - PlaceholderAPI\n  - \"ProtocolLib\" # trailing\ncommands:\n  hello:\n    description: hi\n";
    write_jar(&p, &[("plugin.yml", yml)]);
    let info = plugins::inspect_jar(&p).unwrap();
    assert_eq!(info["name"], "Fancy Plugin");
    assert_eq!(info["version"], "1.2.3");
    assert_eq!(info["depend"], json!(["Vault", "LuckPerms"]));
    assert_eq!(info["softdepend"], json!(["PlaceholderAPI", "ProtocolLib"]));

    let paper_yml = b"name: Pp\nversion: '1'\nmain: a.B\napi-version: '1.21'\ndependencies:\n  bootstrap:\n    BootLib:\n      load: BEFORE\n      required: true\n  server:\n    Vault:\n      load: BEFORE\n      required: true\n    Maps:\n      required: false\n";
    write_jar(&p, &[("paper-plugin.yml", paper_yml)]);
    let info = plugins::inspect_jar(&p).unwrap();
    assert_eq!(info["depend"], json!(["BootLib", "Vault"]));
    assert_eq!(info["softdepend"], json!(["Maps"]));

    // 真實常見寫法：CRLF＋BOM、跳脫字元、多行說明、指令別名、權限巢狀、函式庫座標、折疊字串、流式表、非身份欄位重複
    let real = "\u{feff}name: Real\r\nversion: \"2.0\"\r\nmain: a.B\r\ndescription: \"line\\nnext \\u00a7a\"\r\nlong:\r\n  wrapped text\r\n  continues here\r\n\
authors: [a, b]\r\ncommands:\r\n  home:\r\n    aliases: [h, hh]\r\n    usage: |\r\n      ---\r\n      /home\r\npermissions:\r\n  real.*:\r\n    children:\r\n      real.home: true\r\n\
libraries:\r\n  - com.example:lib:1.0\r\nnote: >-\r\n  folded\r\ndefault-perms: {real.*: true, x: &notanchor}\r\nweird: [unclosed\r\nwebsite: a\r\nwebsite: b\r\ndepend: [Vault]\r\n";
    write_jar(&p, &[("plugin.yml", real.as_bytes())]);
    let info = plugins::inspect_jar(&p).unwrap();
    assert_eq!(info["name"], "Real");
    assert_eq!(info["version"], "2.0");
    assert_eq!(info["depend"], json!(["Vault"]));

    // 物件建構標籤、錨點、身份欄位重複、無效名稱：拒絕
    for bad in [
        &b"name: !!python/object:os.system x\nversion: 1\nmain: a.B\n"[..],
        b"name: &a X\nversion: 1\nmain: a.B\n",
        b"name: A\nname: B\nversion: 1\nmain: a.B\n",
        b"name: \"bad/name\"\nversion: 1\nmain: a.B\n",
        b"version: 1\nmain: a.B\n",
        b"name: A\nversion: 1\nmain: a.B\ndepend: |\n  x\n",
    ] {
        write_jar(&p, &[("plugin.yml", bad)]);
        assert!(plugins::inspect_jar(&p).is_err(), "{}", String::from_utf8_lossy(bad));
    }
    // 不是 zip
    fs::write(&p, b"not a jar").unwrap();
    assert!(plugins::inspect_jar(&p).is_err());
}

fn plugin_jar_bytes(name: &str, version: &str) -> Vec<u8> {
    let p = temp("jar-bytes").join("x.jar");
    write_jar(&p, &[("plugin.yml", format!("name: {name}\nversion: {version}\nmain: t.Main\n").as_bytes())]);
    fs::read(p).unwrap()
}
fn sha1_hex(b: &[u8]) -> String {
    use sha1::Digest;
    sha1::Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}
fn sha512_hex(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha512::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}
fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}
fn release(project: &str, id: &str, date: &str, file: &str, bytes: &[u8], deps: Value) -> Value {
    json!({"id":id,"project_id":project,"name":id,"version_number":id,"version_type":"release","status":"listed","date_published":date,
        "game_versions":["1.21.1"],"loaders":["paper"],"dependencies":deps,
        "files":[{"filename":file,"url":format!("https://cdn.modrinth.com/data/{project}/versions/{id}/{file}"),"primary":true,"size":bytes.len(),"hashes":{"sha1":sha1_hex(bytes),"sha512":sha512_hex(bytes)}}]})
}

/// 插件也一樣：來源沒給 SHA-512 就停在預覽；有給但不符就不換檔。兩種都不退回 SHA-1。
#[test]
fn plugin_download_requires_matching_sha512() {
    let dir = temp("sha512");
    let jar = plugin_jar_bytes("Managed", "1");
    let good = release("Mng00001", "MngV0001", "2026-01-01T00:00:00Z", "managed.jar", &jar, json!([]));
    let (mut missing, mut wrong) = (good.clone(), good.clone());
    missing["files"][0]["hashes"].as_object_mut().unwrap().remove("sha512");
    wrong["files"][0]["hashes"]["sha512"] = json!("0".repeat(128));
    let api = |v: Value| client(vec![project("Mng00001", "plugin", "required")], vec![v]).0;

    let e = api(missing).plan_install(&paper(), "Mng00001", &dir).map(|_| ()).unwrap_err();
    assert!(e.msg.contains("SHA-512"), "{}", e.msg);

    let put = |_: &str, p: &Path, sum: &mc_hub_core::net::Checksum, _: u64| -> Result<()> {
        assert!(matches!(sum, mc_hub_core::net::Checksum::Sha512(_)));
        fs::write(p, &jar).unwrap();
        Ok(())
    };
    let plan = api(wrong).plan_install(&paper(), "Mng00001", &dir).unwrap();
    let e = plugins::apply(&dir, &paper(), &plan, put).unwrap_err();
    assert!(e.msg.contains("SHA-512"), "{}", e.msg);
    assert!(!dir.join("plugins/managed.jar").exists());
    artifact_tx::ensure_safe(&dir).unwrap();

    let plan = api(good).plan_install(&paper(), "Mng00001", &dir).unwrap();
    plugins::apply(&dir, &paper(), &plan, put).unwrap();
    assert_eq!(fs::read(dir.join("plugins/managed.jar")).unwrap(), jar);
}

/// 任務 6：更新只針對平台安裝的插件；原檔名就地換新（不留兩份同身份 JAR），新增的必要相依一起裝，身份換掉就整批停止。
#[test]
fn updates_replace_in_place_and_keep_identity() {
    let dir = temp("update");
    let v1 = plugin_jar_bytes("Managed", "1");
    fs::write(dir.join("plugins/Managed.jar"), &v1).unwrap();
    let entry = json!({"source":"modrinth","project_id":"Mng00001","version_id":"MngV0001","version_number":"1","title":"Managed","date_published":"2026-01-01T00:00:00Z",
        "filename":"Managed.jar","sha1":sha1_hex(&v1),"size":v1.len(),"identity":"Managed","enabled":true,"dependency":false,"dependencies":[]});
    fs::write(dir.join(artifact_tx::PLUGIN_MANIFEST), serde_json::to_vec(&json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":[entry],"needs_start_checkpoint":false,"extra":"keep"})).unwrap()).unwrap();
    let (v2, dep) = (plugin_jar_bytes("Managed", "2"), plugin_jar_bytes("DepLib", "1"));
    let files: HashMap<String, Vec<u8>> = [("managed-2.jar".to_string(), v2.clone()), ("dep.jar".to_string(), dep.clone())].into();
    let (mut c, _) = client(
        vec![project("Mng00001", "plugin", "required"), project("Dep00001", "plugin", "required")],
        vec![release("Mng00001", "MngV0002", "2026-06-01T00:00:00Z", "managed-2.jar", &v2, json!([{"project_id":"Dep00001","version_id":null,"file_name":null,"dependency_type":"required"}])),
             release("Dep00001", "DepV0001", "2026-05-01T00:00:00Z", "dep.jar", &dep, json!([]))],
    );
    let ups = c.check_updates(&paper(), &dir).unwrap();
    assert_eq!(ups.len(), 1);
    assert_eq!(ups[0]["current_version_id"], "MngV0001");
    assert_eq!(ups[0]["version_id"], "MngV0002");

    let plan = c.plan_updates(&paper(), &["Mng00001".to_string()], &dir).unwrap();
    let view = plan.to_json();
    let changes = view["changes"].as_array().unwrap();
    let managed = changes.iter().find(|c| c["relative_path"] == "plugins/Managed.jar").unwrap();
    assert_eq!(managed["before_sha256"], sha256_hex(&v1), "就地換新，原檔名不變");
    assert!(changes.iter().any(|c| c["relative_path"] == "plugins/dep.jar" && c["before_sha256"].is_null()));
    let r = plugins::apply(&dir, &paper(), &plan, |url, p, _, _| {
        fs::write(p, &files[url.rsplit('/').next().unwrap()]).unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(fs::read(dir.join("plugins/Managed.jar")).unwrap(), v2);
    assert!(r["backup"].is_string());
    let m: Value = serde_json::from_slice(&fs::read(dir.join(artifact_tx::PLUGIN_MANIFEST)).unwrap()).unwrap();
    assert_eq!(m["extra"], "keep");
    assert_eq!(m["needs_start_checkpoint"], true, "更新後第一次開機前要快照");
    let e = m["managed"].as_array().unwrap().iter().find(|e| e["project_id"] == "Mng00001").unwrap();
    assert_eq!((e["version_id"].as_str(), e["filename"].as_str(), e["upstream_filename"].as_str(), e["identity"].as_str()), (Some("MngV0002"), Some("Managed.jar"), Some("managed-2.jar"), Some("Managed")));
    let d = m["managed"].as_array().unwrap().iter().find(|e| e["project_id"] == "Dep00001").unwrap();
    assert_eq!((d["identity"].as_str(), d["dependency"].as_bool()), (Some("DepLib"), Some(true)));
    assert!(c.check_updates(&paper(), &dir).unwrap().is_empty());
    assert!(c.plan_updates(&paper(), &["Mng00001".to_string()], &dir).is_err(), "已是最新");

    // 新版本的 JAR 其實是另一個插件：換檔前停止，原檔不動
    let v3 = plugin_jar_bytes("SomethingElse", "3");
    let (mut c3, _) = client(vec![project("Mng00001", "plugin", "required")], vec![release("Mng00001", "MngV0003", "2026-09-01T00:00:00Z", "managed-3.jar", &v3, json!([]))]);
    let plan = c3.plan_updates(&paper(), &["Mng00001".to_string()], &dir).unwrap();
    let e = plugins::apply(&dir, &paper(), &plan, |_, p, _, _| {
        fs::write(p, &v3).unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(e.msg.contains("身份"), "{}", e.msg);
    assert_eq!(fs::read(dir.join("plugins/Managed.jar")).unwrap(), v2);
    // 手動換過的檔案不自動更新
    fs::write(dir.join("plugins/Managed.jar"), plugin_jar_bytes("Managed", "hand")).unwrap();
    let e = c3.plan_updates(&paper(), &["Mng00001".to_string()], &dir).unwrap_err();
    assert!(e.msg.contains("手動"), "{}", e.msg);
}

#[test]
fn updates_never_downgrade_and_check_legacy_identity() {
    let dir = temp("no-downgrade");
    let v2 = plugin_jar_bytes("Managed", "2");
    fs::write(dir.join("plugins/Managed.jar"), &v2).unwrap();
    // 舊紀錄：沒有 identity；目前裝的是 2026-06 的版本
    let entry = json!({"source":"modrinth","project_id":"Mng00001","version_id":"MngV0002","version_number":"2","title":"Managed","date_published":"2026-06-01T00:00:00Z",
        "filename":"Managed.jar","sha1":sha1_hex(&v2),"size":v2.len(),"identity":null,"enabled":true,"dependency":false,"dependencies":[]});
    fs::write(dir.join(artifact_tx::PLUGIN_MANIFEST), serde_json::to_vec(&json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":[entry],"needs_start_checkpoint":false})).unwrap()).unwrap();
    // 作者刪掉 2.0 後 Modrinth 只剩較舊的 1.0：不降版
    let v1 = plugin_jar_bytes("Managed", "1");
    let (mut c, _) = client(vec![project("Mng00001", "plugin", "required")], vec![release("Mng00001", "MngV0001", "2026-01-01T00:00:00Z", "managed-1.jar", &v1, json!([]))]);
    assert!(c.check_updates(&paper(), &dir).unwrap().is_empty());
    let e = c.plan_updates(&paper(), &["Mng00001".to_string()], &dir).unwrap_err();
    assert!(e.msg.contains("降版"), "{}", e.msg);
    // 較新的版本其實是另一個插件：舊紀錄沒身份也要用目前 JAR 的身份擋下
    let other = plugin_jar_bytes("Impostor", "3");
    let (mut c, _) = client(vec![project("Mng00001", "plugin", "required")], vec![release("Mng00001", "MngV0003", "2026-09-01T00:00:00Z", "managed-3.jar", &other, json!([]))]);
    let plan = c.plan_updates(&paper(), &["Mng00001".to_string()], &dir).unwrap();
    let e = plugins::apply(&dir, &paper(), &plan, |_, p, _, _| {
        fs::write(p, &other).unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(e.msg.contains("身份"), "{}", e.msg);
    assert_eq!(fs::read(dir.join("plugins/Managed.jar")).unwrap(), v2);
}

#[test]
fn update_check_keeps_ineligible_plugins_out_of_the_applyable_batch() {
    let dir = temp("update-eligibility");
    let mut managed = Vec::new();
    let mut projects = Vec::new();
    let mut releases = Vec::new();
    for (name, id) in [("Ready", "Ready001"), ("Parked", "Parkd001"), ("Missing", "Missg001"), ("Edited", "Editd001")] {
        let old = plugin_jar_bytes(name, "1");
        let new = plugin_jar_bytes(name, "2");
        let file = format!("{name}.jar");
        let enabled = name != "Parked";
        match name {
            "Ready" => fs::write(dir.join("plugins").join(&file), &old).unwrap(),
            "Parked" => {
                let parked = dir.join(artifact_tx::DISABLED_PLUGINS);
                fs::create_dir(&parked).unwrap();
                fs::write(parked.join(&file), &old).unwrap();
            }
            "Edited" => fs::write(dir.join("plugins").join(&file), &new).unwrap(),
            "Missing" => {}
            _ => unreachable!(),
        }
        projects.push(project(id, "plugin", "required"));
        releases.push(release(id, &format!("{id}v2"), "2026-02-01T00:00:00Z", &file, &new, json!([])));
        managed.push(json!({"source":"modrinth","project_id":id,"version_id":format!("{id}v1"),"version_number":"1","title":name,"date_published":"2026-01-01T00:00:00Z",
            "filename":file,"sha1":sha1_hex(&old),"size":old.len(),"identity":name,"enabled":enabled,"dependency":false,"dependencies":[]}));
    }
    let manifest = json!({"schema":1,"minecraft":"1.21.1","platform":"paper","managed":managed});
    fs::write(dir.join(artifact_tx::PLUGIN_MANIFEST), serde_json::to_vec(&manifest).unwrap()).unwrap();
    let (mut c, _) = client(projects, releases);
    let rows = c.check_updates(&paper(), &dir).unwrap();
    let ids: Vec<String> = rows.iter().filter(|r| r["error"].is_null()).map(|r| r["project_id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids, ["Ready001"], "{rows:?}");
    assert!(c.plan_updates(&paper(), &ids, &dir).is_ok());
    for id in ["Parkd001", "Missg001", "Editd001"] {
        assert!(c.plan_updates(&paper(), &[id.into()], &dir).is_err());
    }
}
