//! 安全檔案操作：先寫暫存再替換（寫到一半斷電不會留下半個檔）、路徑不准跑出指定資料夾、不跟隨捷徑連結。
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

/// 先寫到同資料夾的暫存檔、存到硬碟後再一次換掉正本。
/// 暫存檔名每次唯一且用 create_new 開：既有同名檔（含指向別處資料的硬連結／捷徑）永遠不會被截斷或寫入，
/// 上次當機留下的舊暫存也不會讓之後的存檔失敗。
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = None;
    let mut tmp = PathBuf::new();
    for _ in 0..16 {
        tmp = unique_sibling(path, "tmp")?;
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => { f = Some(file); break; }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let mut f = f.ok_or_else(|| io::Error::other("無法建立暫存檔"))?;
    let result = (|| {
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// 同資料夾、每次不同的暫存檔名：`<檔名>.<pid>-<奈秒>-<序號>.<ext>`。
pub fn unique_sibling(path: &Path, ext: &str) -> io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().ok_or_else(|| io::Error::other("沒有檔名"))?.to_string_lossy();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    Ok(path.with_file_name(format!("{name}.{}-{nanos}-{}.{ext}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed))))
}

/// root 底下的 rel：不准絕對路徑、`..`，沿路已存在的每一層都不能是捷徑連結（含 Windows 連接點）。
pub fn child(root: &Path, rel: &Path) -> crate::Result<PathBuf> {
    let bad = || crate::UserError::new(format!("路徑「{}」超出伺服器資料夾，已停止。", rel.display()));
    // Windows 的 `檔名:串流` 會寫進替代資料流；macOS／Linux 的冒號是合法檔名字元，不擋。
    let stream = cfg!(windows) && rel.to_string_lossy().contains(':');
    if rel.as_os_str().is_empty() || stream || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(bad());
    }
    // root 本身與它的上層是使用者自選的位置（例如搬到別顆硬碟再用連接點接回），不檢查；只擋 root「裡面」的連結。
    let mut path = root.to_path_buf();
    for part in rel.components() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_symlink() => return Err(bad()),
            Ok(_) => {}
            Err(_) => break, // 還不存在的部分不可能是連結
        }
    }
    Ok(root.join(rel))
}

/// 整條路徑（含已存在的每一層上層）都不能是捷徑連結；Windows 一律擋下任何重新導向點（含連接點）。
pub fn reject_links(path: &Path) -> crate::Result<()> {
    let absolute = std::path::absolute(path).map_err(|_| crate::UserError::new("無法檢查檔案路徑。"))?;
    for at in absolute.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match fs::symlink_metadata(at) {
            Ok(m) => {
                #[cfg(windows)]
                let link = {
                    use std::os::windows::fs::MetadataExt;
                    m.file_attributes() & 0x400 != 0 || m.file_type().is_symlink()
                };
                #[cfg(not(windows))]
                let link = m.file_type().is_symlink();
                if link {
                    return Err(crate::UserError::new(format!("路徑「{}」包含捷徑連結，已停止以保護其他資料。", at.display())));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(_) => return Err(crate::UserError::new("無法檢查檔案路徑。")),
        }
    }
    Ok(())
}

/// 檔案的 SHA-256（小寫十六進位）與大小。
pub fn sha256_file(path: &Path) -> io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = File::open(path)?;
    let (mut sha, mut buf, mut size) = (Sha256::new(), vec![0u8; 65536], 0u64);
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        sha.update(&buf[..n]);
    }
    Ok((sha.finalize().iter().map(|b| format!("{b:02x}")).collect(), size))
}

/// 新伺服器的資料夾名稱：1–40 字、沒有 Windows 不准的符號、不以句點或空白結尾、不是 CON／COM1 這類保留名。
pub fn check_folder_name(name: &str) -> Option<&'static str> {
    let len = name.chars().count();
    if len == 0 || len > 40 {
        return Some("伺服器名稱要 1 到 40 個字");
    }
    let stem = name.split('.').next().unwrap_or("").to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if name.chars().any(|c| r#"<>:"/\|?*"#.contains(c) || c < ' ') || name.ends_with(['.', ' ']) || reserved {
        return Some(r#"伺服器名稱不能有 < > : " / \ | ? * 這些符號，也不能以句點或空白結尾"#);
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mchub-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn atomic_replaces_and_leaves_no_tmp() {
        let d = temp("atomic");
        let f = d.join("a.json");
        write_atomic(&f, b"one").unwrap();
        write_atomic(&f, b"two").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1, "不能留下暫存檔");
        assert!(write_atomic(&d.join("no/such/dir/x"), b"x").is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn child_stays_inside() {
        let d = temp("child");
        assert_eq!(child(&d, Path::new("world/level.dat")).unwrap(), d.join("world/level.dat"));
        for bad in ["../x", "a/../../x", "", "/etc/passwd", "C:\\Windows"] {
            if bad.contains(':') && !cfg!(windows) {
                continue;
            }
            assert!(child(&d, Path::new(bad)).is_err(), "{bad} 應該被擋");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/", d.join("link")).unwrap();
            assert!(child(&d, Path::new("link/etc")).is_err());
        }
        #[cfg(windows)]
        {
            // 一般帳號不能建符號連結，用不需權限的「連接點」測
            let ok = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"]).arg(d.join("link")).arg(std::env::temp_dir())
                .output().unwrap().status.success();
            assert!(ok);
            assert!(child(&d, Path::new("link/x")).is_err());
            fs::remove_dir(d.join("link")).unwrap();
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn security_atomic_does_not_truncate_preexisting_temp_hardlink() {
        let d = temp("security-atomic-link");
        let victim = d.join("unrelated.txt");
        fs::write(&victim, b"keep").unwrap();
        fs::hard_link(&victim, d.join("config.json.tmp")).unwrap();
        write_atomic(&d.join("config.json"), b"overwrite").unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert_eq!(fs::read(d.join("config.json.tmp")).unwrap(), b"keep", "foreign temp must remain untouched");
        assert_eq!(fs::read(d.join("config.json")).unwrap(), b"overwrite");
    }

    #[test]
    fn security_regression_atomic_recovers_from_stale_crash_temp() {
        // 上次當機／斷電留下的普通 .tmp 不能讓之後每次存檔都失敗
        let d = temp("security-atomic-stale");
        fs::write(d.join("config.json.tmp"), b"half-written").unwrap();
        write_atomic(&d.join("config.json"), b"new").unwrap();
        assert_eq!(fs::read(d.join("config.json")).unwrap(), b"new");
        write_atomic(&d.join("config.json"), b"again").unwrap();
        assert_eq!(fs::read(d.join("config.json")).unwrap(), b"again");
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn security_regression_user_root_behind_junction_still_works() {
        // 使用者把伺服器資料夾搬到別顆硬碟再用連接點接回：根目錄本身與其上層是使用者的選擇，不能因此整個不能用；
        // 但根目錄「裡面」的連接點仍要擋。
        let d = temp("security-junction-root");
        let real = d.join("real-disk");
        fs::create_dir(&real).unwrap();
        let link = d.join("servers");
        assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap().status.success());
        let server = link.join("my-server");
        fs::create_dir(&server).unwrap();
        let r1 = child(&server, Path::new("whitelist.json"));
        let r2 = write_atomic(&server.join("eula.txt"), b"eula=true");
        let inner = server.join("plugins");
        let mk = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&inner).arg(&d).output().unwrap().status.success();
        let r3 = child(&server, Path::new("plugins/x.jar"));
        fs::remove_dir(&inner).unwrap();
        fs::remove_dir(&link).unwrap();
        assert!(r1.is_ok(), "{:?}", r1.err().map(|e| e.msg));
        assert!(r2.is_ok(), "{r2:?}");
        assert!(mk && r3.is_err(), "root 底下的連接點仍要擋");
        assert!(child(&d, Path::new("config.json:payload")).is_err(), "Windows 替代資料流仍要擋");
        fs::remove_dir_all(d).unwrap();
    }
}
