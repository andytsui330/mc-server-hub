//! 任務 1：Paper Fill v3 版本、下載與 Java 解析（全部離線，用 fixtures/2.1.0/paper 的官方樣本）。
use mc_hub_core::{net, paper, platform::Os};
use serde_json::{json, Value};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::{fs, sync::atomic::{AtomicU64, Ordering}};

fn sample(name: &str) -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/2.1.0/paper").join(name);
    serde_json::from_slice(&fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap()
}

fn pair(mc: &str) -> (Value, Value) {
    (sample(&format!("version-{mc}.json")), sample(&format!("builds-{mc}.json")))
}

static NEXT: AtomicU64 = AtomicU64::new(0);
fn temp() -> PathBuf {
    let base = PathBuf::from(std::env::var_os("MCHUB_DATA_DIR").expect("isolated MCHUB_DATA_DIR required"));
    assert!(fs::canonicalize(&base).unwrap().starts_with(fs::canonicalize(std::env::temp_dir()).unwrap()));
    let d = base.join(format!("paper-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn resolves_java_and_support_from_selected_version() {
    let (v, b) = pair("1.20.4");
    let got = paper::resolve("1.20.4", &v, &b).unwrap();
    assert_eq!(got.java_min, 17);
    assert_eq!((got.channel.as_str(), got.support.as_str()), ("STABLE", "UNSUPPORTED"), "有穩定檔不代表官方仍支援，兩種資訊都要留");
    assert_eq!((got.minecraft.as_str(), got.build), ("1.20.4", 499));
    assert_eq!(got.sha256, "cabed3ae77cf55deba7c7d8722bc9cfd5e991201c211665f9265616d9fe5c77b", "用 server:default，不拿 mojang 映射檔");
    assert_eq!(got.size, 42781488);
    assert_eq!(got.url, format!("https://fill-data.papermc.io/v1/objects/{}/paper-1.20.4-499.jar", got.sha256));

    let (v, b) = pair("1.21.11");
    let got = paper::resolve("1.21.11", &v, &b).unwrap();
    assert_eq!(got.java_min, 21);
    assert_eq!((got.build, got.support.as_str()), (132, "UNSUPPORTED"));

    let (v, b) = pair("26.3");
    let got = paper::resolve("26.3", &v, &b).unwrap();
    assert_eq!(got.java_min, 25);
    assert_eq!((got.build, got.support.as_str(), got.channel.as_str()), (273, "SUPPORTED", "STABLE"));
    let j = got.to_json();
    for key in ["minecraft", "build", "channel", "support", "java_min", "url", "sha256", "size"] {
        assert!(j.get(key).is_some(), "to_json 缺 {key}");
    }

    // 最新 build 不是 STABLE：挑最新的 STABLE，不拿 BETA
    let (v, mut b) = pair("1.21.11");
    let mut beta = b[2].clone();
    beta["id"] = json!(999);
    b.as_array_mut().unwrap().insert(0, beta);
    assert_eq!(paper::resolve("1.21.11", &v, &b).unwrap().build, 132);

    // 指定 build（重試沿用已確認版本）：鎖定那一個，不因上游有新 build 而換
    let (v, b) = pair("1.21.11");
    assert_eq!(paper::resolve_build("1.21.11", &v, &b, Some(131)).unwrap().build, 131);
}

#[test]
fn missing_stable_or_unknown_java_does_not_substitute() {
    // 只有 ALPHA build：不能拿測試版或其他遊戲版本頂替
    let (v, b) = pair("26.3-rc-3");
    let r = paper::resolve("26.3-rc-3", &v, &b);
    assert!(r.is_err());
    assert!(r.unwrap_err().msg.contains("穩定"));

    // 缺最低 Java、Java 不是數字、或數字不合理：不猜 Java 8
    let (v, b) = pair("1.21.11");
    for bad in [json!(null), json!("21"), json!(0), json!(7), json!(1000)] {
        let mut v2 = v.clone();
        if bad.is_null() {
            v2["version"]["java"]["version"].as_object_mut().unwrap().remove("minimum");
        } else {
            v2["version"]["java"]["version"]["minimum"] = bad.clone();
        }
        assert!(paper::resolve("1.21.11", &v2, &b).is_err(), "最低 Java = {bad}");
    }

    // 版本資料是別的遊戲版本：不默默替換
    let (v, b) = pair("1.21.11");
    assert!(paper::resolve("1.21.10", &v, &b).is_err());
    // build 檔名不是這個遊戲版本
    let (v, _) = pair("1.21.11");
    let (_, b26) = pair("26.3");
    assert!(paper::resolve("1.21.11", &v, &b26).is_err());
    // 指定的 build 不存在或不是 STABLE：停止，不換成別的 build
    let (v, b) = pair("1.21.11");
    assert!(paper::resolve_build("1.21.11", &v, &b, Some(130)).is_err());
    assert!(paper::resolve_build("1.21.11", &v, &b, Some(66)).is_err(), "BETA build 不能當穩定版");
    // 回應不是清單
    assert!(paper::resolve("1.21.11", &v, &json!({"ok": false, "error": "version_not_found"})).is_err());
    // 遊戲版本字串不安全，不組進網址
    for bad in ["", "../1.21", "1.21/builds", "1.21?x=1", "１.21"] {
        assert!(paper::version_url(bad).is_err(), "{bad}");
    }
    assert_eq!(paper::version_url("1.21.11").unwrap(), "https://fill.papermc.io/v3/projects/paper/versions/1.21.11");
}

#[test]
fn paper_asset_policy_rejects_wrong_hash_host_or_redirect() {
    let (v, b) = pair("1.21.11");
    let good = paper::resolve("1.21.11", &v, &b).unwrap();
    let sha = good.sha256.clone();
    let tamper = |f: &dyn Fn(&mut Value)| {
        let mut b2 = b.clone();
        f(&mut b2[0]["downloads"]["server:default"]);
        paper::resolve("1.21.11", &v, &b2)
    };
    // 外站、內網、http、自訂埠、帳密、其他路徑
    for url in [
        format!("https://evil.example/v1/objects/{sha}/paper-1.21.11-132.jar"),
        format!("https://127.0.0.1/v1/objects/{sha}/paper-1.21.11-132.jar"),
        format!("https://10.0.0.5/v1/objects/{sha}/paper-1.21.11-132.jar"),
        format!("http://fill-data.papermc.io/v1/objects/{sha}/paper-1.21.11-132.jar"),
        format!("https://fill-data.papermc.io:8443/v1/objects/{sha}/paper-1.21.11-132.jar"),
        format!("https://user@fill-data.papermc.io/v1/objects/{sha}/paper-1.21.11-132.jar"),
        format!("https://fill-data.papermc.io/v2/objects/{sha}/paper-1.21.11-132.jar"),
        format!("https://fill-data.papermc.io/v1/objects/{}/paper-1.21.11-132.jar", "b".repeat(64)),
        format!("https://fill-data.papermc.io/v1/objects/{sha}/../paper-1.21.11-132.jar"),
        format!("https://fill-data.papermc.io/v1/objects/{sha}/paper-1.21.11-132.jar?x=1"),
    ] {
        assert!(tamper(&|d| d["url"] = json!(url)).is_err(), "{url}");
    }
    // 錯誤 hash 格式、大小 0／過大／非數字、檔名不符
    for (k, val) in [("sha256", json!("abc")), ("sha256", json!("z".repeat(64)))] {
        assert!(tamper(&|d| d["checksums"][k] = val.clone()).is_err());
    }
    for size in [json!(0), json!(1u64 << 40), json!("54846016"), json!(-1)] {
        assert!(tamper(&|d| d["size"] = size.clone()).is_err(), "size={size}");
    }
    assert!(tamper(&|d| d["name"] = json!("paper-1.21.11-131.jar")).is_err());
    assert!(tamper(&|d| d["name"] = json!("../paper-1.21.11-132.jar")).is_err());

    // 下載網址白名單：只有 Fill API 與已核對的資產路徑
    let ok = [
        "https://fill.papermc.io/v3/projects/paper",
        "https://fill.papermc.io/v3/projects/paper/versions/1.21.11/builds",
        &good.url,
    ];
    for url in ok {
        assert!(net::check_url_from(url, &net::Source::Paper).is_ok(), "{url}");
    }
    for url in [
        "https://fill.papermc.io/v3/projects/velocity",
        "https://fill.papermc.io/v2/projects/paper",
        "https://api.papermc.io/v2/projects/paper",
        "https://papermc.io/downloads",
        "https://fill-data.papermc.io/other",
        "https://cdn.modrinth.com/data/x",
        "https://fill-data.papermc.io:443/v1/objects/a/b.jar",
        "https://user@fill-data.papermc.io/v1/objects/a/b.jar",
        "https://user:pw@fill.papermc.io/v3/projects/paper",
        "https://[::1]/v1/objects/a/b.jar",
        "https://127.0.0.1/v1/objects/a/b.jar",
        "https://FILL-DATA.papermc.io/v1/objects/a/b.jar",
        "https://fill-data.papermc.io/v1/objects/%2e%2e/x.jar",
        "https://fill-data.papermc.io/v1/objects/../x.jar",
        "https://fill.papermc.io/v3/projects/paper/../velocity",
        "https://fill.papermc.io/v3/projects/paperx",
        "https://fill-data.papermc.io.evil.example/v1/objects/a/b.jar",
        "http://fill.papermc.io/v3/projects/paper",
    ] {
        assert!(net::check_url_from(url, &net::Source::Paper).is_err(), "{url}");
    }
    // 開連線時真的用的那一步：轉址重查、429 擋住同一個網站、非 2xx 停止
    let api = "https://fill.papermc.io/v3/projects/paper";
    assert_eq!(net::next_hop(api, 200, None, None, &net::Source::Paper).unwrap(), net::Hop::Done);
    assert_eq!(net::next_hop(&good.url, 302, Some("https://10.0.0.1/x.jar"), None, &net::Source::Paper).map_err(|e| e.msg).unwrap_err(), "下載網址不在這項功能的官方來源白名單，已停止。");
    assert!(net::next_hop(&good.url, 301, None, None, &net::Source::Paper).is_err(), "沒有目的地的轉址要停止");
    assert_eq!(net::next_hop(api, 307, Some("/v3/projects/paper/versions/1.21.11"), None, &net::Source::Paper).unwrap(),
               net::Hop::Redirect("https://fill.papermc.io/v3/projects/paper/versions/1.21.11".into()));
    assert_eq!(net::next_hop(api, 429, None, Some("90"), &net::Source::Paper).unwrap(), net::Hop::RateLimited(90));
    assert!(net::next_hop(api, 404, None, None, &net::Source::Paper).unwrap_err().msg.contains("404"));
    let mut limits = net::RateLimits::default();
    let t0 = std::time::Instant::now();
    limits.block("fill.papermc.io", 90, t0);
    assert_eq!(limits.left("fill.papermc.io", t0), Some(90));
    assert_eq!(limits.left("fill.papermc.io", t0 + std::time::Duration::from_millis(89_500)), Some(1), "不到 1 秒也要等，無條件進位");
    assert_eq!(limits.left("api.modrinth.com", t0), None, "只擋要求稍候的那個網站");
    assert_eq!(limits.left("fill.papermc.io", t0 + std::time::Duration::from_secs(90)), None);
    assert_eq!(limits.left("fill.papermc.io", t0), None, "期限到就移除");
    // 每一跳轉址都重查：外站、內網、協定相對與相對路徑全部拒絕
    let from = good.url.as_str();
    for loc in ["https://evil.example/x.jar", "https://192.168.1.1/x.jar", "//evil.example/x", "x.jar", "http://fill-data.papermc.io/v1/objects/a/b"] {
        assert!(net::follow_redirect(from, loc, &net::Source::Paper).is_err(), "{loc}");
    }
    assert_eq!(
        net::follow_redirect("https://fill.papermc.io/v3/projects/paper/versions/1.21.11", "/v3/projects/paper/versions/1.21.11/", &net::Source::Paper).unwrap(),
        "https://fill.papermc.io/v3/projects/paper/versions/1.21.11/"
    );

    // 下載前再驗一次：被改過的 release 不會交給下載器
    let called = Cell::new(false);
    let mut bad = good.clone();
    bad.url = "https://evil.example/paper.jar".into();
    let dest = temp().join("server.jar");
    let r = paper::download_with(&bad, &dest, &mut |_| {}, |_, _, _, _, _| {
        called.set(true);
        Ok(())
    });
    assert!(r.is_err() && !called.get());

    // 實際收到的內容 hash／大小不符：拒絕、不留下半成品
    let r = paper::download_with(&good, &dest, &mut |_| {}, |url, path, sum, size, progress| {
        assert_eq!((url, size), (good.url.as_str(), good.size));
        assert!(matches!(sum, net::Checksum::Sha256(s) if *s == good.sha256));
        net::save_stream(&b"not paper"[..], path, 0, Some(sum), progress)
    });
    assert!(r.unwrap_err().msg.contains("SHA-256"));
    let r = paper::download_with(&good, &dest, &mut |_| {}, |_, path, sum, size, progress| net::save_stream(&b"short"[..], path, size, Some(sum), progress));
    assert!(r.unwrap_err().msg.contains("不完整"));
    assert!(!dest.exists());

    // 429：照 Retry-After 等，數字以外的寫法用保守預設，上限一小時
    assert_eq!(net::parse_retry_after(Some("120")), 120);
    assert_eq!(net::parse_retry_after(Some(" 5 ")), 5);
    assert_eq!(net::parse_retry_after(None), 60);
    assert_eq!(net::parse_retry_after(Some("Wed, 21 Oct 2015 07:28:00 GMT")), 60);
    assert_eq!(net::parse_retry_after(Some("999999")), 3600);
}

fn temurin(os: &str, arch: &str, major: u32) -> Value {
    let (osn, ext) = if os == "windows" { ("windows", "zip") } else { ("mac", "tar.gz") };
    let name = format!("OpenJDK{major}U-jdk_{arch}_{osn}_hotspot_{major}.0.1_9.{ext}");
    json!([{"release_type":"ga","vendor":"eclipse","version":{"major":major,"openjdk_version":format!("{major}.0.1+9")},"binary":{
        "os":os,"architecture":arch,"image_type":"jdk","jvm_impl":"hotspot","heap_size":"normal",
        "package":{"name":name,"link":format!("https://github.com/adoptium/temurin{major}-binaries/releases/download/jdk-{major}.0.1%2B9/{name}"),"checksum":"c".repeat(64),"size":4321}}}])
}

#[test]
fn missing_java_for_target_arch_is_explicit() {
    // 已有夠新的 Java：直接可用
    let found = vec![(17u32, PathBuf::from("/j17/bin/java")), (25, PathBuf::from("/j25/bin/java"))];
    let got = paper::java_requirement(21, Os::Win, "x64", &found, |_| panic!("夠用就不該查下載"));
    assert_eq!((got["state"].as_str(), got["have"].as_u64()), (Some("ready"), Some(25)));

    // 不夠：查同平台、同架構、指定主版本的平台專用 Java
    let asked = Cell::new(String::new());
    let got = paper::java_requirement(21, Os::Win, "x64", &found[..1], |url| {
        asked.set(url.to_string());
        Ok(temurin("windows", "x64", 21))
    });
    assert_eq!(got["state"], "download");
    assert_eq!((got["release"]["major"].as_u64(), got["release"]["arch"].as_str()), (Some(21), Some("x64")));
    let url = asked.take();
    assert!(url.contains("/latest/21/") && url.contains("architecture=x64") && url.contains("os=windows"), "{url}");

    // Apple 晶片只拿得到 x64 資產：不拿 x64 代 arm64，明確要求選 Java 或停止
    let got = paper::java_requirement(25, Os::Mac, "aarch64", &[], |_| Ok(temurin("mac", "x64", 25)));
    assert_eq!(got["state"], "need_choice");
    assert!(got["release"].is_null());
    assert_eq!((got["need"].as_u64(), got["arch"].as_str()), (Some(25), Some("aarch64")));
    assert!(got["reason"].as_str().is_some_and(|r| !r.is_empty()));

    // 不支援的架構、查詢失敗：同樣明確，不默默改用別的
    let got = paper::java_requirement(21, Os::Win, "arm", &[], |_| panic!("不支援的架構不該查詢"));
    assert_eq!(got["state"], "need_choice");
    let got = paper::java_requirement(21, Os::Win, "x64", &[], |_| Err(mc_hub_core::UserError::new("offline")));
    assert_eq!(got["state"], "need_choice");
    // 資產主版本不符（要 25 卻只有 21）也不接受
    let got = paper::java_requirement(25, Os::Win, "x64", &[], |_| Ok(temurin("windows", "x64", 21)));
    assert_eq!(got["state"], "need_choice");
}

#[test]
fn fill_metadata_is_cached_and_pinned() {
    let (v, b) = pair("1.21.11");
    let calls = Cell::new(0);
    let fill = paper::Fill::default();
    let fetch = |url: &str| {
        calls.set(calls.get() + 1);
        if url.ends_with("/builds") { Ok(b.clone()) } else { Ok(v.clone()) }
    };
    let first = fill.release_with("1.21.11", None, fetch).unwrap();
    let again = fill.release_with("1.21.11", Some(first.build), fetch).unwrap();
    assert_eq!(first, again);
    assert_eq!(calls.get(), 2, "15 分鐘內共用快取，不重打官方 API");
    let err = fill.release_with("1.21.11", None, |_| Err(mc_hub_core::UserError::new("offline")));
    assert!(err.is_ok(), "已快取的資料不受網路影響");

    // 指定的 build 比快取還新：只重抓一次 build 清單，抓到就用、抓不到就停止
    let mut newer = b.clone();
    let mut top = newer[0].clone();
    top["id"] = json!(133);
    top["downloads"]["server:default"]["name"] = json!("paper-1.21.11-133.jar");
    let sha = top["downloads"]["server:default"]["checksums"]["sha256"].as_str().unwrap().to_string();
    top["downloads"]["server:default"]["url"] = json!(format!("{}{sha}/paper-1.21.11-133.jar", paper::ASSET_BASE));
    newer.as_array_mut().unwrap().insert(0, top);
    let refetched = Cell::new(0);
    let got = fill.release_with("1.21.11", Some(133), |url: &str| {
        assert!(url.ends_with("/builds"), "版本資料仍用快取：{url}");
        refetched.set(refetched.get() + 1);
        Ok(newer.clone())
    });
    assert_eq!((got.unwrap().build, refetched.get()), (133, 1));
    let refetched = Cell::new(0);
    let missing = fill.release_with("1.21.11", Some(999), |_| {
        refetched.set(refetched.get() + 1);
        Ok(newer.clone())
    });
    assert!(missing.is_err());
    assert_eq!(refetched.get(), 1, "找不到只重抓一次，不密集重試");

    // 支援狀態缺漏或看不懂：標 UNKNOWN，不當成支援中
    let (mut v, b) = pair("26.3");
    v["version"]["support"]["status"] = json!("supported; drop table");
    assert_eq!(paper::resolve("26.3", &v, &b).unwrap().support, "UNKNOWN");
    v["version"].as_object_mut().unwrap().remove("support");
    assert_eq!(paper::resolve("26.3", &v, &b).unwrap().support, "UNKNOWN");
}
