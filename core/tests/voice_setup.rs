//! 2.1.0 任務 8：Simple Voice Chat 版本配對、語音設定檔與朋友指引。
//! 全部在 MCHUB_DATA_DIR（TEMP）下用手寫檔案與離線 Modrinth 樣本（2026-12-03 查證）；不連網、不執行任何 JAR、不開伺服器。
use mc_hub_core::{Result, UserError, artifact_tx, net::Checksum, voicechat};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// `<MCHUB_DATA_DIR>/語音 設定-<pid>-<n>/<tag>`（中文＋空白路徑）
fn temp(tag: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var_os("MCHUB_DATA_DIR").expect("tests require isolated MCHUB_DATA_DIR"));
    fs::create_dir_all(&base).unwrap();
    assert!(fs::canonicalize(&base).unwrap().starts_with(fs::canonicalize(std::env::temp_dir()).unwrap()));
    let d = base.join(format!("語音 設定-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))).join(tag);
    fs::create_dir_all(&d).unwrap();
    d
}
fn fixture(name: &str) -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/2.1.0/voicechat").join(name);
    serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
}
fn versions() -> Vec<Value> {
    fixture("versions-1.21.1.json").as_array().unwrap().clone()
}
const PAPER_CFG: &str = "plugins/voicechat/voicechat-server.properties";
const FABRIC_CFG: &str = "config/voicechat/voicechat-server.properties";
fn write(dir: &Path, rel: &str, bytes: &[u8]) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}
fn read(dir: &Path, rel: &str) -> Vec<u8> {
    fs::read(dir.join(rel)).unwrap()
}
fn no_download(_: &str, _: &Path, _: &Checksum, _: u64) -> Result<()> {
    panic!("語音設定不應下載任何東西")
}
/// 預覽 → 套用（交易），回傳套用後設定檔內容。
fn configure(dir: &Path, loader: &str, changes: Value) -> Result<Vec<u8>> {
    let plan = voicechat::plan_config(dir, loader, &changes)?;
    assert_eq!(plan.to_json()["scope"], "voice_config");
    artifact_tx::apply(dir, &plan, no_download)?;
    Ok(read(dir, voicechat::config_path(loader).unwrap()))
}
fn text_of(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

// ---- 1. 版本配對 ----

#[test]
fn selects_common_stable_pair_not_two_latest() {
    let all = versions();
    // Paper 服：伺服器端最新正式版 2.6.25、玩家端 2.6.22，共同正式版 2.6.21
    let pair = voicechat::resolve_pair("1.21.1", "paper", &all).unwrap();
    assert_eq!(pair["svc_version"], "2.6.21");
    assert_ne!(pair["svc_version"], "2.6.25");
    assert_eq!((pair["minecraft"].as_str(), pair["server_loader"].as_str(), pair["client_loader"].as_str()), (Some("1.21.1"), Some("paper"), Some("fabric")));
    assert_eq!(pair["server_version_id"], "62MVmInV"); // bukkit-2.6.21
    assert_eq!(pair["client_version_id"], "jd1cFrJn"); // fabric-1.21.1-2.6.21
    assert_eq!(pair["dependencies"], json!([]));
    // 大小寫與前後空白不影響
    assert_eq!(voicechat::resolve_pair("1.21.1", " Paper ", &all).unwrap()["svc_version"], "2.6.21");

    // Fabric 服＋Fabric 玩家：同一個正式版檔案兩端共用
    let fab = voicechat::resolve_pair("1.21.1", "fabric", &all).unwrap();
    assert_eq!(fab["svc_version"], "2.6.22");
    assert_eq!((fab["server_version_id"].as_str(), fab["client_version_id"].as_str()), (Some("VS5X7jZd"), Some("VS5X7jZd")));

    // 版號只從 version_number 正規化，不看下載檔名
    let mut renamed = all.clone();
    for v in &mut renamed {
        v["files"][0]["filename"] = json!("voicechat-9.9.99.jar");
    }
    assert_eq!(voicechat::resolve_pair("1.21.1", "paper", &renamed).unwrap()["svc_version"], "2.6.21");
    // 看不懂的 version_number 不採用（不從檔名猜）
    let mut weird = all.clone();
    for v in &mut weird {
        if v["id"] == "62MVmInV" {
            v["version_number"] = json!("bukkit-latest");
        }
    }
    assert_eq!(voicechat::resolve_pair("1.21.1", "paper", &weird).unwrap()["svc_version"], "2.6.20");
    // 別的專案混進來不算
    let mut foreign = all.clone();
    foreign.push(json!({"id":"zzzzzzzz","project_id":"AAAAAAAA","version_number":"bukkit-2.6.22","version_type":"release","status":"listed","loaders":["paper"],"game_versions":["1.21.1"],"date_published":"2026-11-01T00:00:00Z","dependencies":[],
        "files":[{"filename":"x.jar","url":"https://cdn.modrinth.com/data/AAAAAAAA/versions/zzzzzzzz/x.jar","hashes":{"sha1":"0000000000000000000000000000000000000000"},"size":1,"primary":true}]}));
    assert_eq!(voicechat::resolve_pair("1.21.1", "paper", &foreign).unwrap()["svc_version"], "2.6.21");

    // 沒有共同正式版：兩端都有 2.6.26 beta，也不默默改用
    let no_common: Vec<Value> = all.iter().filter(|v| !v["version_number"].as_str().unwrap().ends_with("2.6.21") && !v["version_number"].as_str().unwrap().ends_with("2.6.20")).cloned().collect();
    let e = voicechat::resolve_pair("1.21.1", "paper", &no_common).unwrap_err();
    assert!(e.msg.contains("正式版"), "{}", e.msg);
    assert!(e.msg.contains("2.6.23–2.6.25") && e.msg.contains("2.6.22"), "要列出兩端可行範圍（最舊–最新）：{}", e.msg);
    // 遊戲版本不符：不自動改版本
    assert!(voicechat::resolve_pair("1.20.1", "paper", &all).is_err());
    // Forge／NeoForge／其他：語音專用流程不開放，給官方手動說明
    for l in ["forge", "neoforge", "vanilla", "quilt", "spigot", ""] {
        let e = voicechat::resolve_pair("1.21.1", l, &all).unwrap_err();
        assert!(e.msg.contains("手動") && e.help_url.as_deref().is_some_and(|u| u.starts_with("https://modrepo.de/")), "{l}: {e:?}");
    }
}

// ---- 2. 既有設定保留：true／-1／空 bind ----

#[test]
fn preserves_existing_true_minus_one_and_bind_inheritance() {
    let d = temp("paper");
    let original = "# Simple Voice Chat server config v2.6.21\n\n# The port number\nport=-1\nbind_address=\nmax_voice_distance=48.0\nvoice_host=\nforce_voice_chat=true\nallow_pings=true\n";
    write(&d, PAPER_CFG, original.as_bytes());
    let props = b"#Minecraft server properties\nserver-port=25570\nserver-ip=192.168.1.20\nenable-query=false\n";
    write(&d, "server.properties", props);
    let v = voicechat::inspect_config(&d, "paper", props).unwrap();
    assert_eq!(v["path"], PAPER_CFG);
    assert_eq!(v["exists"], true);
    assert_eq!(v["values"]["port"], "-1");
    assert_eq!(v["values"]["force_voice_chat"], "true");
    assert_eq!(v["effective"]["port"], 25570);
    assert_eq!(v["effective"]["port_source"], "game_port");
    assert_eq!(v["effective"]["bind_address"], "192.168.1.20");
    assert_eq!(v["effective"]["bind_source"], "server-ip");
    assert_eq!(v["effective"]["force_voice_chat"], true);
    assert_eq!(v["conflicts"], json!([]));

    // 只改 voice_host：-1、空 bind、true 一個都不動
    let after = text_of(&configure(&d, "paper", json!({"values":{"voice_host":"play.example.com:24470"}})).unwrap());
    assert_eq!(after, original.replace("voice_host=\n", "voice_host=play.example.com:24470\n"));
    // 跟現值一樣＝沒有變更，不建交易
    assert!(voicechat::plan_config(&d, "paper", &json!({"values":{"port":-1,"force_voice_chat":true}})).unwrap_err().msg.contains("沒有變更"));

    // 空 server-ip：繼承成所有網路介面
    let wild = voicechat::inspect_config(&d, "paper", b"server-port=25570\n").unwrap();
    assert_eq!((wild["effective"]["bind_address"].as_str(), wild["effective"]["bind_source"].as_str()), (Some("*"), Some("wildcard")));
    // 沒有 server-port：遊戲埠預設 25565
    assert_eq!(voicechat::inspect_config(&d, "paper", b"").unwrap()["effective"]["port"], 25565);

    // 還沒產生設定：只顯示新設定會用的預設值；不搶先寫檔，要先正常開機一次
    let fresh = temp("fresh");
    let nv = voicechat::inspect_config(&fresh, "paper", props).unwrap();
    assert_eq!(nv["exists"], false);
    assert_eq!(nv["effective"]["port"], 24454);
    assert_eq!(nv["effective"]["port_source"], "default");
    assert_eq!(nv["defaults_for_new"], json!({"port":24454,"force_voice_chat":false}));
    let e = voicechat::plan_config(&fresh, "paper", &json!({"values":{"port":24460}})).unwrap_err();
    assert!(e.msg.contains("開機一次"), "{}", e.msg);
    assert!(!fresh.join("plugins").exists());

    // Fabric 服看 config/ 底下那一份；不同服型拿不到對方的檔
    let fab = temp("fabric");
    write(&fab, FABRIC_CFG, b"port=24454\nforce_voice_chat=false\n");
    let fv = voicechat::inspect_config(&fab, "fabric", b"server-port=25565\n").unwrap();
    assert_eq!((fv["path"].as_str(), fv["effective"]["port"].as_u64()), (Some(FABRIC_CFG), Some(24454)));
    assert_eq!(voicechat::inspect_config(&fab, "paper", b"").unwrap()["exists"], false);
    for l in ["forge", "neoforge", "vanilla"] {
        assert!(voicechat::inspect_config(&fab, l, b"").is_err());
        assert!(voicechat::plan_config(&fab, l, &json!({"values":{"port":24460}})).is_err());
    }
}

// ---- 3. 埠衝突：UDP Query 才算，TCP 同號不算 ----

#[test]
fn udp_query_conflicts_but_tcp_same_number_does_not() {
    let d = temp("ports");
    write(&d, PAPER_CFG, b"port=24454\nbind_address=\nvoice_host=\nforce_voice_chat=false\n");
    // Query（UDP）同埠：衝突
    let q = b"server-port=25565\nenable-query=true\nquery.port=24454\n";
    write(&d, "server.properties", q);
    let v = voicechat::inspect_config(&d, "paper", q).unwrap();
    assert_eq!(v["conflicts"][0]["kind"], "query");
    let e = voicechat::plan_config(&d, "paper", &json!({"values":{"voice_host":"a.example.com"}})).unwrap_err();
    assert!(e.msg.contains("Query"), "{}", e.msg);
    assert!(voicechat::plan_config(&d, "paper", &json!({"values":{"port":24455}})).is_ok());
    // -1 跟著遊戲埠，Query 沒設 query.port 時也是遊戲埠 → 衝突
    let minus = b"server-port=25565\nenable-query=true\n";
    write(&d, "server.properties", minus);
    let e = voicechat::plan_config(&d, "paper", &json!({"values":{"port":-1}})).unwrap_err();
    assert!(e.msg.contains("Query"), "{}", e.msg);
    // Query 綁不同的明確位址：不衝突
    let split = b"server-port=25565\nserver-ip=10.0.0.5\nenable-query=true\nquery.port=24454\n";
    write(&d, "server.properties", split);
    assert!(voicechat::plan_config(&d, "paper", &json!({"values":{"bind_address":"10.0.0.6"}})).is_ok());
    assert_eq!(voicechat::inspect_config(&d, "paper", split).unwrap()["conflicts"][0]["kind"], "query"); // 目前 bind 空白＝繼承 10.0.0.5，同位址

    // 遊戲埠／RCON 是 TCP：同數字不單憑數字拒絕，只提示
    let tcp = b"server-port=24460\nenable-rcon=true\nrcon.port=24461\nenable-query=false\n";
    write(&d, "server.properties", tcp);
    assert!(voicechat::plan_config(&d, "paper", &json!({"values":{"port":24460}})).is_ok());
    assert!(voicechat::plan_config(&d, "paper", &json!({"values":{"port":24461}})).is_ok());
    write(&d, PAPER_CFG, b"port=24460\nbind_address=\nvoice_host=\nforce_voice_chat=false\n");
    let t = voicechat::inspect_config(&d, "paper", tcp).unwrap();
    assert_eq!(t["conflicts"], json!([]));
    assert!(t["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("TCP")), "{t}");

    // 公開埠與本機埠分開列
    write(&d, PAPER_CFG, b"port=24454\nbind_address=\nvoice_host=mc.example.com:30000\nforce_voice_chat=false\n");
    let p = voicechat::inspect_config(&d, "paper", tcp).unwrap();
    assert_eq!(p["effective"]["port"], 24454);
    assert_eq!(p["public_endpoint"], json!({"host":"mc.example.com","port":30000,"port_from":"voice_host"}));
    write(&d, PAPER_CFG, b"port=24454\nbind_address=\nvoice_host=30001\nforce_voice_chat=false\n");
    assert_eq!(voicechat::inspect_config(&d, "paper", tcp).unwrap()["public_endpoint"], json!({"host":null,"port":30001,"port_from":"voice_host"}));
    // 只寫主機：玩家端用實際生效的語音埠
    write(&d, PAPER_CFG, b"port=24458
voice_host=mc.example.com
");
    assert_eq!(voicechat::inspect_config(&d, "paper", tcp).unwrap()["public_endpoint"], json!({"host":"mc.example.com","port":24458,"port_from":"effective_port"}));

    // 同機其他伺服器已用的 UDP：拒絕並提議下一個可用埠
    let e = voicechat::plan_config(&d, "paper", &json!({"values":{"port":24470},"other_udp_ports":[24470,24471]})).unwrap_err();
    assert!(e.msg.contains("24472"), "{}", e.msg);
    assert_eq!(voicechat::suggest_port(&[]), Some(24454));
    assert_eq!(voicechat::suggest_port(&[24454]), Some(24455));
    assert_eq!(voicechat::suggest_port(&[24454, 24455, 24457]), Some(24456));
    // 用光了：不回一個其實被占用的埠
    assert_eq!(voicechat::suggest_port(&(1024..=65535).collect::<Vec<u16>>()), None);
    assert_eq!(voicechat::suggest_port(&(24454..=65535).collect::<Vec<u16>>()), Some(1024), "到頂從 1024 繞回");
    // 建議值也避開這台自己的遊戲埠與 Query 埠
    write(&d, "server.properties", b"server-port=24472
enable-query=true
query.port=24473
");
    let e = voicechat::plan_config(&d, "paper", &json!({"values":{"port":24470},"other_udp_ports":[24470,24471]})).unwrap_err();
    assert!(e.msg.contains("24474"), "{}", e.msg);
    assert_eq!(voicechat::own_ports(b"server-port=24472
enable-query=TRUE
query.port=24473
"), vec![24472, 24473]);
    fs::remove_file(d.join("server.properties")).unwrap();
    // 範圍外、0、非數字都拒絕
    for bad in [json!(0), json!(65536), json!(-2), json!("abc"), json!(24454.5)] {
        assert!(voicechat::plan_config(&d, "paper", &json!({"values":{"port":bad}})).is_err(), "{bad}");
    }
    // 不認得的鍵、前端想改清單外的設定
    assert!(voicechat::plan_config(&d, "paper", &json!({"values":{"allow_recording":false}})).is_err());
}

// ---- 4. 改檔只動選定的 key ----

#[test]
fn config_patch_preserves_bytes_outside_selected_keys() {
    let d = temp("bytes");
    // CRLF、中文註解、非 UTF-8 位元組、未知鍵、`key = value` 寫法
    let mut original: Vec<u8> = Vec::new();
    original.extend_from_slice(b"# Simple Voice Chat server config v2.6.21\r\n# \xe8\xaa\x9e\xe9\x9f\xb3 \xff\xfe raw\r\n\r\n# The port\r\nport=24454\r\n");
    original.extend_from_slice(b"unknown_future_key=keep me\r\nbind_address=\r\nvoice_host = old.example.com\r\nforce_voice_chat=false\r\n");
    write(&d, PAPER_CFG, &original);
    let after = configure(&d, "paper", json!({"values":{"port":24460,"voice_host":"new.example.com:24460"}})).unwrap();
    let mut expected = original.clone();
    let s = |from: &[u8], to: &[u8], buf: &mut Vec<u8>| {
        let at = buf.windows(from.len()).position(|w| w == from).unwrap();
        buf.splice(at..at + from.len(), to.iter().copied());
    };
    s(b"port=24454\r\n", b"port=24460\r\n", &mut expected);
    s(b"voice_host = old.example.com\r\n", b"voice_host = new.example.com:24460\r\n", &mut expected);
    assert_eq!(after, expected);

    // LF、結尾沒有換行、缺的 key 補在最後
    let lf = temp("lf");
    write(&lf, PAPER_CFG, b"port=24454\nforce_voice_chat=false");
    assert_eq!(configure(&lf, "paper", json!({"values":{"voice_host":"x.example.com"}})).unwrap(), b"port=24454\nforce_voice_chat=false\nvoice_host=x.example.com\n".to_vec());
    // CRLF 檔補新 key 用 CRLF
    let crlf = temp("crlf");
    write(&crlf, PAPER_CFG, b"port=24454\r\n");
    assert_eq!(configure(&crlf, "paper", json!({"values":{"force_voice_chat":false}})).unwrap(), b"port=24454\r\nforce_voice_chat=false\r\n".to_vec());

    // 解析有歧義：目標 key 重複、續行 → 拒絕，檔案不動
    for (name, bytes) in [("dup", &b"port=24454\nport=24455\n"[..]), ("dup-other", &b"port=24454\nvoice_host=a\nvoice_host=b\n"[..]), ("cont", &b"port=24454\nvoice_host=a.example.com\\\n  .evil\n"[..])] {
        let x = temp(name);
        write(&x, PAPER_CFG, bytes);
        let e = voicechat::plan_config(&x, "paper", &json!({"values":{"port":24460}})).unwrap_err();
        assert!(e.msg.contains("重複") || e.msg.contains("續行"), "{name}: {}", e.msg);
        assert_eq!(read(&x, PAPER_CFG), bytes);
        assert!(voicechat::inspect_config(&x, "paper", b"").unwrap()["ambiguous"].is_string());
    }
    // 新值不能夾換行、反斜線或控制字元
    for bad in ["a\nport=1", "a\\b", "a\u{7}", "a\rb"] {
        assert!(voicechat::plan_config(&lf, "paper", &json!({"values":{"voice_host":bad}})).is_err(), "{bad:?}");
    }
    assert!(voicechat::plan_config(&lf, "paper", &json!({"values":{"bind_address":"not an ip"}})).is_err());
    assert!(voicechat::plan_config(&lf, "paper", &json!({"values":{"force_voice_chat":"yes"}})).is_err());
    // 預覽後原檔被改：套用拒絕、不覆蓋
    let plan = voicechat::plan_config(&lf, "paper", &json!({"values":{"port":24461}})).unwrap();
    let changed = b"port=24999\nforce_voice_chat=false\nvoice_host=x.example.com\n";
    write(&lf, PAPER_CFG, changed);
    assert!(artifact_tx::apply(&lf, &plan, no_download).is_err());
    assert_eq!(read(&lf, PAPER_CFG), changed);
}

// ---- 5. 給朋友的指引 ----

#[test]
fn client_share_contains_only_required_public_data() {
    let all = versions();
    let pair = voicechat::resolve_pair("1.21.1", "paper", &all).unwrap();
    let text = voicechat::share_text(&pair, "mc.example.com:25565").unwrap();
    for must in ["1.21.1", "2.6.21", "fabric-1.21.1-2.6.21", "https://modrinth.com/mod/simple-voice-chat/version/jd1cFrJn", "mods", "Fabric", "mc.example.com:25565", "加入伺服器", "V"] {
        assert!(text.contains(must), "缺少「{must}」：\n{text}");
    }
    // 伺服器端檔案、版本編號、本機路徑、私有清單都不給
    for never in ["bukkit", "62MVmInV", "server_version_id", ":\\", "/Users/", "C:/", "192.168.", "plugins/voicechat", "sha1"] {
        assert!(!text.contains(never), "不該出現「{never}」：\n{text}");
    }
    // 必要相依會列出來，附官方連結
    let mut with_dep = all.clone();
    for v in &mut with_dep {
        if v["id"] == "jd1cFrJn" {
            v["dependencies"] = json!([{"project_id":"P7dR8mSH","version_id":null,"file_name":null,"dependency_type":"required"}]);
        }
    }
    let p2 = voicechat::resolve_pair("1.21.1", "paper", &with_dep).unwrap();
    assert_eq!(p2["dependencies"][0]["project_id"], "P7dR8mSH");
    assert!(voicechat::share_text(&p2, "mc.example.com").unwrap().contains("https://modrinth.com/mod/P7dR8mSH"));
    // 身份不明的必要相依：停止，不猜
    let mut unknown_dep = all.clone();
    for v in &mut unknown_dep {
        if v["id"] == "jd1cFrJn" {
            v["dependencies"] = json!([{"project_id":null,"version_id":null,"file_name":"something.jar","dependency_type":"required"}]);
        }
    }
    assert!(voicechat::resolve_pair("1.21.1", "paper", &unknown_dep).is_err());
    // 端點只收一個主機／埠，不收換行或多筆
    for bad in ["", "a\nb", "a b", "a,b", "http://x", "x:0", "x:70000"] {
        assert!(voicechat::share_text(&pair, bad).is_err(), "{bad:?}");
    }
    assert!(voicechat::share_text(&pair, "[2001:db8::1]:25565").is_ok());
    // 配對物件裡多塞的欄位（例如本機路徑）不會被帶進文字
    let mut extra = pair.clone();
    extra["installed_version"] = json!("C:/Users/someone/plugins/voicechat.jar");
    extra["server_ip"] = json!("192.168.1.5");
    let t = voicechat::share_text(&extra, "mc.example.com").unwrap();
    assert!(!t.contains("C:/") && !t.contains("192.168."), "{t}");
    // 前端偽造的配對：缺欄位或不是本版組合就拒絕
    assert!(voicechat::share_text(&json!({"svc_version":"2.6.21"}), "x").is_err());
    let mut forged = pair.clone();
    forged["client_loader"] = json!("forge");
    assert!(voicechat::share_text(&forged, "x").is_err());
}

// ---- 安裝委派：Paper 走插件、Fabric 走模組 ----

fn write_jar(path: &Path, files: &[(&str, &[u8])]) {
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let common = |b: &mut Vec<u8>| {
            b.extend_from_slice(&20u16.to_le_bytes());
            b.extend_from_slice(&[0; 8]);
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
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, out).unwrap();
}
/// 只回離線樣本；其他網址一律失敗。
fn fake_fetch(url: &str) -> Result<Value> {
    if url == "https://api.modrinth.com/v2/project/9eGKb6K1" {
        return Ok(fixture("project.json"));
    }
    if let Some(id) = url.strip_prefix("https://api.modrinth.com/v2/version/") {
        return versions().into_iter().find(|v| v["id"] == id).ok_or_else(|| UserError::new("not found"));
    }
    Err(UserError::new(format!("unexpected url {url}")))
}

#[test]
fn install_delegates_to_plugin_or_mod_backend_and_reuses_existing() {
    let all = versions();
    // Paper：插件後端、指定配對版本（不是 latest 2.6.25）
    let pd = temp("install-paper");
    let pair = voicechat::resolve_pair("1.21.1", "paper", &all).unwrap();
    assert!(voicechat::existing_install(&pd, "paper").unwrap().is_none());
    let plan = voicechat::plan_install(&pd, "paper", "1.21.1", &pair, fake_fetch).unwrap().to_json();
    assert_eq!(plan["backend"], "plugins");
    assert_eq!(plan["side"], "server");
    assert_eq!(plan["plan"]["scope"], "plugins");
    assert_eq!(plan["plan"]["changes"][0]["relative_path"], "plugins/voicechat-bukkit-2.6.21.jar");
    assert_eq!(plan["svc_version"], "2.6.21");
    assert!(!pd.join("plugins/voicechat-bukkit-2.6.21.jar").exists(), "預覽不寫檔");

    // Fabric：模組後端
    let fd = temp("install-fabric");
    let fpair = voicechat::resolve_pair("1.21.1", "fabric", &all).unwrap();
    let fplan = voicechat::plan_install(&fd, "fabric", "1.21.1", &fpair, fake_fetch).unwrap().to_json();
    assert_eq!(fplan["backend"], "mods");
    assert_eq!(fplan["plan"]["files"][0]["filename"], "voicechat-fabric-1.21.1-2.6.22.jar");
    assert_eq!(fplan["plan"]["files"][0]["version_id"], "VS5X7jZd");

    // 配對與伺服器不符（前端拿別的配對來）：拒絕
    assert!(voicechat::plan_install(&fd, "fabric", "1.21.1", &pair, fake_fetch).is_err());
    assert!(voicechat::plan_install(&pd, "paper", "1.21.4", &pair, fake_fetch).is_err());
    // Forge／NeoForge：拒絕並給手動說明
    let e = voicechat::plan_install(&fd, "neoforge", "1.21.1", &fpair, fake_fetch).err().unwrap();
    assert!(e.msg.contains("手動"), "{}", e.msg);

    // 已有 SVC（不論誰裝的）：辨識出來、不另裝重複 JAR
    write_jar(&pd.join("plugins/SimpleVoice.jar"), &[("plugin.yml", b"name: voicechat\nversion: 2.6.20\nmain: de.maxhenkel.voicechat.Voicechat\n")]);
    let found = voicechat::existing_install(&pd, "paper").unwrap().unwrap();
    assert_eq!(found["filename"], "SimpleVoice.jar");
    assert_eq!((found["version"].as_str(), found["svc_version"].as_str()), (Some("2.6.20"), Some("2.6.20")));
    assert_eq!(found["duplicates"], json!([]));
    assert!(voicechat::plan_install(&pd, "paper", "1.21.1", &pair, fake_fetch).err().unwrap().msg.contains("已"));
    // 停用區裡也有：一樣不重裝
    let parked = temp("parked");
    write_jar(&parked.join(".mchub-disabled-plugins/voicechat-bukkit-2.6.21.jar"), &[("plugin.yml", b"name: voicechat\nversion: 2.6.21\nmain: de.maxhenkel.voicechat.Voicechat\n")]);
    assert_eq!(voicechat::existing_install(&parked, "paper").unwrap().unwrap()["disabled"], true);
    // 啟用中與停用區各一份：啟用中的為主，另一份列成重複
    write_jar(&parked.join("plugins/voicechat-old.jar"), &[("plugin.yml", b"name: voicechat
version: 2.6.20
main: de.maxhenkel.voicechat.Voicechat
")]);
    let both = voicechat::existing_install(&parked, "paper").unwrap().unwrap();
    assert_eq!((both["filename"].as_str(), both["duplicates"][0]["filename"].as_str()), (Some("voicechat-old.jar"), Some("voicechat-bukkit-2.6.21.jar")), "{both}");
    write_jar(&fd.join("mods/voice.jar"), &[("fabric.mod.json", br#"{"schemaVersion":1,"id":"voicechat","version":"1.21.1-2.6.22"}"#)]);
    let ff = voicechat::existing_install(&fd, "fabric").unwrap().unwrap();
    assert_eq!((ff["filename"].as_str(), ff["svc_version"].as_str()), (Some("voice.jar"), Some("2.6.22")));
    assert!(voicechat::plan_install(&fd, "fabric", "1.21.1", &fpair, fake_fetch).is_err());
    // 其他插件／模組不會被誤認
    let other = temp("other");
    write_jar(&other.join("plugins/Essentials.jar"), &[("plugin.yml", b"name: Essentials\nversion: 1\nmain: a.B\n")]);
    write_jar(&other.join("mods/fabric-api.jar"), &[("fabric.mod.json", br#"{"schemaVersion":1,"id":"fabric-api","version":"1"}"#)]);
    assert!(voicechat::existing_install(&other, "paper").unwrap().is_none());
    assert!(voicechat::existing_install(&other, "fabric").unwrap().is_none());
}

// ---- Hub 層：代號綁伺服器與動作、用一次；不支援的組合與只登記都拒絕 ----
fn paper_jar_bytes(mc: &str) -> Vec<u8> {
    let p = std::env::temp_dir().join(format!("mchub-voice-paperjar-{}-{}.zip", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let list = format!("{}\t{mc}\t{mc}/paper-{mc}.jar\n", "3".repeat(64));
    let version = format!("{{\"id\":\"{mc}\",\"name\":\"{mc}\",\"java_version\":21,\"stable\":true}}");
    write_jar(&p, &[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: io.papermc.paperclip.Main\r\n\r\n"), ("META-INF/versions.list", list.as_bytes()), ("version.json", version.as_bytes())]);
    let b = fs::read(&p).unwrap();
    let _ = fs::remove_file(p);
    b
}
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}
fn hub_paper(tag: &str, script: bool, voice_port: Option<u16>) -> PathBuf {
    let d = temp(tag);
    fs::write(d.join("paper.jar"), paper_jar_bytes("1.21.1")).unwrap();
    if script {
        fs::write(d.join(mc_hub_core::platform::start_script_name(mc_hub_core::platform::OS)), "java -Xmx2G -jar paper.jar nogui\n").unwrap();
    }
    fs::write(d.join("server.properties"), format!("server-port={}\n", free_port())).unwrap();
    if let Some(p) = voice_port {
        write(&d, PAPER_CFG, format!("port={p}\nbind_address=\nvoice_host=\nforce_voice_chat=false\n").as_bytes());
    }
    d
}
fn wait_idle(h: &std::sync::Arc<mc_hub_core::hub::Hub>, id: &Value) -> Value {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let st = h.call("/api/state", &json!({}));
        let s = st["servers"].as_array().unwrap().iter().find(|s| s["id"] == *id).cloned().unwrap();
        if s["maintenance"]["busy"] != true {
            return s["maintenance"].clone();
        }
        assert!(std::time::Instant::now() < until, "背景工作沒有結束");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn hub_voice_routes_bind_tokens_and_reject_unsupported() {
    use mc_hub_core::hub::Hub;
    let h = Hub::new(&temp("hub 資料")).unwrap();
    let a = hub_paper("語音 A", true, Some(24454));
    let b = hub_paper("語音 B", true, Some(24470));
    let ida = h.call("/api/add", &json!({"dir":a}))["id"].clone();
    let idb = h.call("/api/add", &json!({"dir":b}))["id"].clone();
    assert!(ida.is_string() && idb.is_string());

    let st = h.call("/api/voice/status", &json!({"id":ida}));
    assert_eq!((st["supported"].as_bool(), st["loader"].as_str(), st["minecraft"].as_str()), (Some(true), Some("paper"), Some("1.21.1")), "{st}");
    assert_eq!(st["config"]["effective"]["port"], 24454);
    assert_eq!(st["installed"], Value::Null);
    assert_eq!(st["other_udp_ports"], json!([24470]));
    assert_eq!(st["suggested_port"], 24454);

    // 另一台已用的 UDP：拒絕並提議
    let r = h.call("/api/voice/plan", &json!({"id":ida,"action":"configure","values":{"port":24470}}));
    assert!(r["error"].as_str().is_some_and(|e| e.contains("24471")), "{r}");
    // 不認得的動作
    assert!(h.call("/api/voice/plan", &json!({"id":ida,"action":"uninstall"}))["error"].is_string());

    let plan = |id: &Value| h.call("/api/voice/plan", &json!({"id":id,"action":"configure","values":{"port":24460}}));
    let p = plan(&ida);
    assert_eq!((p["action"].as_str(), p["side"].as_str(), p["scope"].as_str()), (Some("configure"), Some("server"), Some("voice_config")), "{p}");
    let token = p["token"].as_str().unwrap().to_string();
    assert!(h.call("/api/voice/apply", &json!({"id":ida,"action":"configure","token":token})).get("error").is_some(), "沒有 confirm 不套用");
    // 跨伺服器、動作不對：拒絕，而且試過就作廢
    let token = plan(&ida)["token"].as_str().unwrap().to_string();
    assert!(h.call("/api/voice/apply", &json!({"id":idb,"action":"configure","token":token,"confirm":true}))["error"].is_string());
    assert!(h.call("/api/voice/apply", &json!({"id":ida,"action":"configure","token":token,"confirm":true}))["error"].is_string());
    let token = plan(&ida)["token"].as_str().unwrap().to_string();
    assert!(h.call("/api/voice/apply", &json!({"id":ida,"action":"install","token":token,"confirm":true}))["error"].is_string());
    assert_eq!(read(&a, PAPER_CFG), b"port=24454\nbind_address=\nvoice_host=\nforce_voice_chat=false\n".to_vec());
    // 正常套用；同一代號第二次拒絕
    let token = plan(&ida)["token"].as_str().unwrap().to_string();
    let r = h.call("/api/voice/apply", &json!({"id":ida,"action":"configure","token":token,"confirm":true}));
    assert_eq!(r["ok"], true, "{r}");
    let done = wait_idle(&h, &ida);
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(read(&a, PAPER_CFG), b"port=24460\nbind_address=\nvoice_host=\nforce_voice_chat=false\n".to_vec());
    assert!(h.call("/api/voice/apply", &json!({"id":ida,"action":"configure","token":token,"confirm":true}))["error"].is_string());
    let state: Value = serde_json::from_slice(&fs::read(a.join(artifact_tx::VOICE_STATE)).unwrap()).unwrap();
    assert_eq!(state["last_config"]["keys"], json!(["port"]));
    assert_eq!(h.call("/api/voice/status", &json!({"id":idb}))["other_udp_ports"], json!([24460]));

    // 原版伺服器：沒有一鍵語音，只給手動說明
    let v = temp("原版");
    let list = format!("{}\t1.21.1\t1.21.1/server-1.21.1.jar\n", "b".repeat(64));
    write_jar(&v.join("server.jar"), &[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: net.minecraft.bundler.Main\r\n\r\n"), ("META-INF/versions.list", list.as_bytes()), ("version.json", br#"{"id":"1.21.1","java_version":21}"#)]);
    fs::write(v.join(mc_hub_core::platform::start_script_name(mc_hub_core::platform::OS)), "java -jar server.jar nogui\n").unwrap();
    fs::write(v.join("server.properties"), format!("server-port={}\n", free_port())).unwrap();
    let idv = h.call("/api/add", &json!({"dir":v}))["id"].clone();
    let sv = h.call("/api/voice/status", &json!({"id":idv}));
    assert_eq!(sv["supported"], false, "{sv}");
    assert!(sv["manual"]["help_url"].as_str().is_some_and(|u| u.starts_with("https://modrepo.de/")), "{sv}");
    for (path, body) in [("/api/voice/plan", json!({"id":idv,"action":"configure","values":{"port":24460}})), ("/api/voice/pair", json!({"id":idv})), ("/api/voice/share", json!({"id":idv,"endpoint":"x.example.com"}))] {
        let r = h.call(path, &body);
        assert!(r["error"].as_str().is_some_and(|e| e.contains("手動")), "{path}: {r}");
    }

    // 只登記盤點：預覽與套用都擋，讀狀態可以
    let c = hub_paper("只登記", false, Some(24480));
    let r = h.call("/api/add", &json!({"dir":c}));
    assert_eq!(r["mode"], "inventory_only", "{r}");
    let idc = r["id"].clone();
    for (path, body) in [("/api/voice/plan", json!({"id":idc,"action":"configure","values":{"port":24490}})), ("/api/voice/apply", json!({"id":idc,"action":"configure","token":"x","confirm":true}))] {
        assert!(h.call(path, &body)["error"].as_str().is_some_and(|e| e.contains("只登記")), "{path}");
    }
    assert_eq!(h.call("/api/voice/status", &json!({"id":idc}))["inventory_only"], true);
    assert_eq!(read(&c, PAPER_CFG), b"port=24480\nbind_address=\nvoice_host=\nforce_voice_chat=false\n".to_vec());
}

// ---- 審查補充：已裝版本、特殊設定檔寫法、萬用位址 ----

#[test]
fn installed_svc_pins_client_version_and_odd_files_are_safe() {
    let all = versions();
    // 情境 A：伺服器已裝 2.6.25（比共同正式版新）→ 玩家端也要 2.6.25（Modrinth 標成測試版，照實說）
    let a = voicechat::resolve_pair_for("1.21.1", "paper", &all, Some("2.6.25")).unwrap();
    assert_eq!((a["svc_version"].as_str(), a["client_version_id"].as_str(), a["basis"].as_str()), (Some("2.6.25"), Some("TpkODIVZ"), Some("installed")), "{a}");
    assert_eq!(a["server_version_id"], "5OqsnSs7");
    let text = voicechat::share_text(&a, "mc.example.com").unwrap();
    assert!(text.contains("fabric-1.21.1-2.6.25") && text.contains("測試版"), "{text}");
    // 情境 B：Fabric 服裝的是 2.6.21，共同最新已是 2.6.22 → 仍給 2.6.21
    let b = voicechat::resolve_pair_for("1.21.1", "fabric", &all, Some("1.21.1-2.6.21")).unwrap();
    assert_eq!((b["svc_version"].as_str(), b["client_version_id"].as_str()), (Some("2.6.21"), Some("jd1cFrJn")));
    assert_eq!(voicechat::resolve_pair("1.21.1", "fabric", &all).unwrap()["svc_version"], "2.6.22");
    // Modrinth 沒有的已裝版本：伺服器端編號留空，玩家端找不到同版就停止
    assert!(voicechat::resolve_pair_for("1.21.1", "paper", &all, Some("2.6.99")).unwrap_err().msg.contains("找不到"));
    assert!(voicechat::resolve_pair_for("1.21.1", "paper", &all, Some("2.6.21-SNAPSHOT")).unwrap_err().msg.contains("認不出"));
    let only_client: Vec<Value> = all.iter().filter(|v| v["id"] != "62MVmInV").cloned().collect();
    let c = voicechat::resolve_pair_for("1.21.1", "paper", &only_client, Some("bukkit-2.6.21")).unwrap();
    assert!(c["server_version_id"].is_null() && c["client_version_id"] == "jd1cFrJn", "{c}");
    assert!(voicechat::share_text(&c, "mc.example.com").is_ok());
    assert!(voicechat::plan_install(&temp("pin"), "paper", "1.21.1", &c, fake_fetch).is_err(), "已裝情境的配對不能拿去安裝");

    // 單獨的 CR（Java 當換行）、CR CR LF：標成歧義、不改寫
    for (name, bytes) in [("cr", &b"port=24454\rforce_voice_chat=true\n"[..]), ("crcr", &b"port=1\r\r\n"[..]), ("bom", &b"\xEF\xBB\xBFport=24454\n"[..]), ("u", &b"voice_host=\\u0041.example.com\n"[..])] {
        let x = temp(name);
        write(&x, PAPER_CFG, bytes);
        assert!(voicechat::inspect_config(&x, "paper", b"").unwrap()["ambiguous"].is_string(), "{name}");
        assert!(voicechat::plan_config(&x, "paper", &json!({"values":{"port":24460}})).is_err(), "{name}");
        assert_eq!(read(&x, PAPER_CFG), bytes);
    }
    // 只有鍵名的一行：改值時補上「=」，不會黏成另一個鍵
    let bare = temp("bare");
    write(&bare, PAPER_CFG, b"port=24454\nvoice_host\n");
    assert_eq!(configure(&bare, "paper", json!({"values":{"voice_host":"x.example.com"}})).unwrap(), b"port=24454\nvoice_host=x.example.com\n".to_vec());
    // 標準跳脫（\:）解開來讀，不擋設定；改別的鍵時原樣保留
    let esc = temp("escape");
    write(&esc, PAPER_CFG, b"port=24454\nvoice_host=mc.example.com\\:24460\n");
    let v = voicechat::inspect_config(&esc, "paper", b"").unwrap();
    assert!(v["ambiguous"].is_null(), "{v}");
    assert_eq!(v["values"]["voice_host"], "mc.example.com:24460");
    assert_eq!(v["public_endpoint"]["port"], 24460);
    assert_eq!(configure(&esc, "paper", json!({"values":{"port":24461}})).unwrap(), b"port=24461\nvoice_host=mc.example.com\\:24460\n".to_vec());
    // server.properties 的 server-ip 也照 Java 解開（IPv6 會寫成 \:）
    let v6 = temp("v6");
    write(&v6, PAPER_CFG, b"port=24454\nbind_address=\n");
    assert_eq!(voicechat::inspect_config(&v6, "paper", b"server-ip=fd00\\:\\:1\n").unwrap()["effective"]["bind_address"], "fd00::1");
    // server-ip 是本機位址、語音位址留空：SVC 會改聽所有位址，不能顯示成只聽本機（2026-12-07 真服實測）
    for ip in ["127.0.0.1", "127.0.0.2", "localhost", "\\:\\:1"] {
        let v = voicechat::inspect_config(&v6, "paper", format!("server-ip={ip}\n").as_bytes()).unwrap();
        assert_eq!((v["effective"]["bind_address"].as_str(), v["effective"]["bind_source"].as_str()), (Some("*"), Some("wildcard")), "{ip}");
        assert!(v["notes"].to_string().contains("所有位址"), "{v}");
    }
    write(&v6, PAPER_CFG, b"port=24454\nbind_address=127.0.0.1\n");
    assert_eq!(voicechat::inspect_config(&v6, "paper", b"server-ip=127.0.0.1\n").unwrap()["effective"]["bind_address"], "127.0.0.1");

    // 萬用位址：0.0.0.0、:: 和 * 一樣算「所有位址」，和 Query 同埠就衝突；不同的明確 IP 不衝突
    let w = temp("wild");
    let props = b"server-port=25565\nserver-ip=10.0.0.5\nenable-query=TRUE\nquery.port=24454\n";
    for bind in ["0.0.0.0", "::", "*", "10.0.0.5"] {
        write(&w, PAPER_CFG, format!("port=24454\nbind_address={bind}\n").as_bytes());
        assert_eq!(voicechat::inspect_config(&w, "paper", props).unwrap()["conflicts"][0]["kind"], "query", "{bind}");
    }
    write(&w, PAPER_CFG, b"port=24454\nbind_address=10.0.0.6\n");
    assert_eq!(voicechat::inspect_config(&w, "paper", props).unwrap()["conflicts"], json!([]));
    // 布林值照 Java：TRUE 算開、yes 不算
    write(&w, PAPER_CFG, b"port=24460\nforce_voice_chat=TRUE\nallow_pings=yes\n");
    let e = voicechat::inspect_config(&w, "paper", b"").unwrap();
    assert_eq!((e["effective"]["force_voice_chat"].as_bool(), e["effective"]["allow_pings"].as_bool()), (Some(true), Some(false)), "{e}");
}

#[test]
fn hub_voice_apply_waits_for_stopped_server_and_finished_transactions() {
    use mc_hub_core::hub::Hub;
    let h = Hub::new(&temp("hub 套用")).unwrap();
    let a = hub_paper("套用 A", true, Some(24454));
    let ida = h.call("/api/add", &json!({"dir":a}))["id"].clone();
    // 另一台裝了 SVC 但還沒第一次開機（沒有設定檔）：它會用 24454，這台要被提醒
    let b = hub_paper("套用 B", true, None);
    write_jar(&b.join("plugins/voicechat.jar"), &[("plugin.yml", b"name: voicechat\nversion: 2.6.21\nmain: de.maxhenkel.voicechat.Voicechat\n")]);
    h.call("/api/add", &json!({"dir":b}));
    let st = h.call("/api/voice/status", &json!({"id":ida}));
    assert_eq!(st["other_udp_ports"], json!([24454]), "{st}");
    assert!(st["port_warning"].as_str().is_some_and(|w| w.contains("24454")), "{st}");
    assert_ne!(st["suggested_port"], 24454);

    // 玩家指引填成語音 UDP 埠：擋下（不用連網就能判斷）
    let r = h.call("/api/voice/share", &json!({"id":ida,"endpoint":"mc.example.com:24454"}));
    assert!(r["error"].as_str().is_some_and(|e| e.contains("語音的 UDP 埠")), "{r}");

    let plan = || h.call("/api/voice/plan", &json!({"id":ida,"action":"configure","values":{"port":24460}}))["token"].as_str().unwrap().to_string();
    // 上次換檔還沒安全完成：拒絕，而且代號不作廢（處理好後可直接再確認）
    let token = plan();
    let journal = a.join(artifact_tx::JOURNAL);
    fs::write(&journal, br#"{"schema":1,"phase":"applying"}"#).unwrap();
    let r = h.call("/api/voice/apply", &json!({"id":ida,"action":"configure","token":token,"confirm":true}));
    assert!(r["error"].is_string(), "{r}");
    assert!(h.call("/api/voice/status", &json!({"id":ida}))["transaction"]["blocked"].is_string());
    fs::remove_file(&journal).unwrap();
    // 遊戲埠有人在用（等同伺服器還開著或別處開著）：拒絕，設定檔不動
    let port: u16 = String::from_utf8(read(&a, "server.properties")).unwrap().trim().trim_start_matches("server-port=").parse().unwrap();
    let busy = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let r = h.call("/api/voice/apply", &json!({"id":ida,"action":"configure","token":token,"confirm":true}));
    assert!(r["error"].as_str().is_some_and(|e| e.contains("關機")), "{r}");
    drop(busy);
    assert_eq!(read(&a, PAPER_CFG), b"port=24454\nbind_address=\nvoice_host=\nforce_voice_chat=false\n".to_vec());
    // 都處理好：重新預覽後可以套用
    let r = h.call("/api/voice/apply", &json!({"id":ida,"action":"configure","token":plan(),"confirm":true}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(wait_idle(&h, &ida)["ok"], true);
    assert_eq!(read(&a, PAPER_CFG), b"port=24460\nbind_address=\nvoice_host=\nforce_voice_chat=false\n".to_vec());
}

#[test]
fn voice_share_allows_game_tcp_and_voice_udp_to_have_the_same_port_number() {
    use mc_hub_core::hub::Hub;
    let h = Hub::new(&temp("hub 分享")).unwrap();
    let a = hub_paper("分享同埠", true, Some(24454));
    write(&a, PAPER_CFG, b"port=-1\n");
    let properties = String::from_utf8(read(&a, "server.properties")).unwrap();
    let port = properties.trim().trim_start_matches("server-port=");
    let id = h.call("/api/add", &json!({"dir":a}))["id"].clone();
    assert!(id.is_string());
    // 令版本查詢先在本機檔案檢查停住，以驗證通過位址檢查且不連網。
    write(&a, artifact_tx::DISABLED_PLUGINS, b"not a directory");
    let reply = h.call("/api/voice/share", &json!({"id":id,"endpoint":format!("mc.example.test:{port}")}));
    assert!(reply["error"].as_str().is_some_and(|e| e.contains(artifact_tx::DISABLED_PLUGINS)), "{reply}");
}

#[test]
fn voice_config_rejects_query_port_changes_after_preview() {
    let dir = temp("預覽後 Query 變更");
    let original = b"port=24454\n";
    write(&dir, PAPER_CFG, original);
    write(&dir, "server.properties", b"server-port=25565\nenable-query=false\nquery.port=24460\n");
    let plan = voicechat::plan_config(&dir, "paper", &json!({"values":{"port":24460}})).unwrap();
    write(&dir, "server.properties", b"server-port=25565\nenable-query=true\nquery.port=24460\n");

    assert!(artifact_tx::apply(&dir, &plan, no_download).is_err(), "舊預覽不能配置與 Query 衝突的語音埠");
    assert_eq!(read(&dir, PAPER_CFG), original);
    assert!(voicechat::plan_config(&dir, "paper", &json!({"values":{"port":24460}})).unwrap_err().msg.contains("Query"));
}

#[test]
fn hub_voice_config_rechecks_other_servers_after_preview() {
    use mc_hub_core::hub::Hub;
    let hub = Hub::new(&temp("hub 跨服配置")).unwrap();
    let a = hub_paper("跨服 A", true, Some(24454));
    let b = hub_paper("跨服 B", true, Some(24455));
    let original = read(&b, PAPER_CFG);
    let ida = hub.call("/api/add", &json!({"dir":a}))["id"].clone();
    let idb = hub.call("/api/add", &json!({"dir":b}))["id"].clone();
    let preview = |id: &Value| {
        let reply = hub.call("/api/voice/plan", &json!({"id":id,"action":"configure","values":{"port":24460}}));
        reply["token"].as_str().unwrap_or_else(|| panic!("{reply}")).to_string()
    };
    let ta = preview(&ida);
    let tb = preview(&idb);
    let apply = |id: &Value, token: &str| {
        hub.call("/api/voice/apply", &json!({"id":id,"action":"configure","token":token,"confirm":true}))
    };

    assert_eq!(apply(&ida, &ta)["ok"], true);
    assert_eq!(wait_idle(&hub, &ida)["ok"], true);
    let reply = apply(&idb, &tb);
    let rejected = if reply["ok"] == true { wait_idle(&hub, &idb) } else { reply };
    let reason = rejected["text"].as_str().or_else(|| rejected["error"].as_str()).unwrap_or("");
    assert!(reason.contains("24460") && reason.contains("另一台"), "{rejected}");
    assert_eq!(read(&b, PAPER_CFG), original);
}
