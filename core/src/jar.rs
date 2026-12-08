//! 讀 jar（zip）裡的小檔、核對整個 jar 完整（1.x 用 Python zipfile）。
//! 只自己讀目錄與解壓，不另加 zip 套件：要的只有「讀一個檔」和「逐檔核對 CRC」兩件事。
//! shortcut: 不支援 zip64（4 GB 以上或 6 萬 5 千個檔以上的 jar）與加密, 伺服器 jar 都遠小於此，遇到就當讀不到
use flate2::{read::DeflateDecoder, Crc};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// 單一檔案解壓後最多讀這麼大，防止壞掉或惡意的 jar 把記憶體吃光。
const MAX_ENTRY: u64 = 64 << 20;
const MAX_DIRECTORY: u64 = 16 << 20;
const MAX_TOTAL: u64 = 2 << 30;

struct Entry {
    name: String,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
}

pub struct Jar {
    file: File,
    entries: Vec<Entry>,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("不是正常的 jar：{what}"))
}

impl Jar {
    pub fn open(path: &Path) -> io::Result<Jar> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        // 結尾的「目錄位置」紀錄最多在檔尾 22＋65535 bytes 內
        let tail_len = len.min(22 + 65535);
        file.seek(SeekFrom::Start(len - tail_len))?;
        let mut tail = vec![0; tail_len as usize];
        file.read_exact(&mut tail)?;
        let end = (0..tail.len().saturating_sub(21)).rev().find(|&i| {
            u32_at(&tail, i) == 0x0605_4b50 && i + 22 + usize::from(u16_at(&tail, i + 20)) == tail.len()
        }).ok_or_else(|| bad("找不到目錄"))?;
        let (count, dir_len, dir_at) = (u16_at(&tail, end + 10) as usize, u32_at(&tail, end + 12) as u64, u32_at(&tail, end + 16) as u64);
        if dir_at == 0xFFFF_FFFF || dir_len > MAX_DIRECTORY || dir_at + dir_len != len - tail_len + end as u64
            || count == 65535 || u16_at(&tail, end + 4) != 0 || u16_at(&tail, end + 6) != 0 || u16_at(&tail, end + 8) as usize != count {
            return Err(bad("目錄位置不對"));
        }
        file.seek(SeekFrom::Start(dir_at))?;
        let mut dir = vec![0; dir_len as usize];
        file.read_exact(&mut dir)?;
        let (mut entries, mut i) = (Vec::with_capacity(count), 0);
        let mut total = 0u64;
        while entries.len() < count {
            if i + 46 > dir.len() || u32_at(&dir, i) != 0x0201_4b50 {
                return Err(bad("目錄內容不對"));
            }
            let (n, extra, comment) = (u16_at(&dir, i + 28) as usize, u16_at(&dir, i + 30) as usize, u16_at(&dir, i + 32) as usize);
            let size = u32_at(&dir, i + 24) as u64;
            total = total.checked_add(size).ok_or_else(|| bad("解壓大小溢位"))?;
            // 開檔只擋「整包」層級的問題：加密（bit 0、6）／遮蔽標頭（bit 13）、分片、宣告總量過大。
            // 單檔大小與壓縮方式留到真的讀那個檔時才檢查（read_entry），大型資源檔或冷門壓縮法不能讓整包連 fabric.mod.json 都讀不到；
            // deflate 等級提示位元（bit 1、2）是合法常見值。
            if i + 46 + n + extra + comment > dir.len() || total > MAX_TOTAL
                || u16_at(&dir, i + 8) & (1 | 1 << 6 | 1 << 13) != 0 || u16_at(&dir, i + 34) != 0 {
                return Err(bad("不支援的格式或超過安全解壓限制"));
            }
            let name = dir.get(i + 46..i + 46 + n).ok_or_else(|| bad("檔名不完整"))?;
            entries.push(Entry {
                name: String::from_utf8_lossy(name).into_owned(),
                method: u16_at(&dir, i + 10),
                crc: u32_at(&dir, i + 16),
                packed: u32_at(&dir, i + 20) as u64,
                size: u32_at(&dir, i + 24) as u64,
                offset: u32_at(&dir, i + 42) as u64,
            });
            i += 46 + n + extra + comment;
        }
        if i != dir.len() { return Err(bad("目錄有多餘資料")); }
        Ok(Jar { file, entries })
    }

    /// 某個檔解壓後的大小（讀之前先限制大小用）；沒有這個檔回 None。
    pub fn entry_size(&self, name: &str) -> Option<u64> {
        self.entries.iter().find(|e| e.name == name).map(|e| e.size)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    fn read_entry(&mut self, idx: usize) -> io::Result<Vec<u8>> {
        let e = &self.entries[idx];
        if e.size > MAX_ENTRY {
            return Err(bad("檔案太大"));
        }
        let mut head = [0u8; 30];
        self.file.seek(SeekFrom::Start(e.offset))?;
        self.file.read_exact(&mut head)?;
        if u32_at(&head, 0) != 0x0403_4b50 {
            return Err(bad("檔案位置不對"));
        }
        let skip = u16_at(&head, 26) as i64 + u16_at(&head, 28) as i64;
        self.file.seek(SeekFrom::Current(skip))?;
        let packed = (&mut self.file).take(e.packed);
        let mut out = Vec::with_capacity(e.size as usize);
        match e.method {
            0 => packed.take(e.size + 1).read_to_end(&mut out)?,
            8 => DeflateDecoder::new(packed).take(e.size + 1).read_to_end(&mut out)?,
            _ => return Err(bad("不認得的壓縮方式")),
        };
        let mut crc = Crc::new();
        crc.update(&out);
        if out.len() as u64 != e.size || crc.sum() != e.crc {
            return Err(bad(&format!("{} 核對不符", e.name)));
        }
        Ok(out)
    }

    /// 讀某個檔；jar 裡沒有這個檔回 Ok(None)。
    pub fn read(&mut self, name: &str) -> io::Result<Option<Vec<u8>>> {
        match self.entries.iter().position(|e| e.name == name) {
            Some(i) => self.read_entry(i).map(Some),
            None => Ok(None),
        }
    }

    /// 每個檔都解壓並核對 CRC（1.x 的 testzip）；全部正確回 Ok(())。
    pub fn test(&mut self) -> io::Result<()> {
        for i in 0..self.entries.len() {
            if !self.entries[i].name.ends_with('/') {
                self.read_entry(i)?;
            }
        }
        Ok(())
    }
}

/// 測試用：寫一個 zip（`deflate` 為真就壓縮，否則原樣存）。
#[cfg(test)]
pub(crate) fn write_zip(path: &Path, files: &[(&str, &[u8], bool)]) {
    use flate2::{write::DeflateEncoder, Compression};
    use std::io::Write;
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (name, data, deflate) in files {
        let mut crc = Crc::new();
        crc.update(data);
        let body = if *deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            enc.finish().unwrap()
        } else {
            data.to_vec()
        };
        let common = |b: &mut Vec<u8>| {
            b.extend_from_slice(&20u16.to_le_bytes()); // 版本
            b.extend_from_slice(&0u16.to_le_bytes()); // 旗標
            b.extend_from_slice(&(if *deflate { 8u16 } else { 0 }).to_le_bytes());
            b.extend_from_slice(&[0; 4]); // 時間日期
            b.extend_from_slice(&crc.sum().to_le_bytes());
            b.extend_from_slice(&(body.len() as u32).to_le_bytes());
            b.extend_from_slice(&(data.len() as u32).to_le_bytes());
            b.extend_from_slice(&(name.len() as u16).to_le_bytes());
            b.extend_from_slice(&0u16.to_le_bytes());
        };
        dir.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        dir.extend_from_slice(&20u16.to_le_bytes());
        common(&mut dir);
        dir.extend_from_slice(&[0; 10]); // 註解長度、磁碟、內部屬性、外部屬性
        dir.extend_from_slice(&(out.len() as u32).to_le_bytes());
        dir.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&body);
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
    std::fs::write(path, out).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_jar_rejects_oversized_directory_before_allocation() {
        use std::io::Write;
        let p = crate::fs_safe::tests::temp("security-jar-dir").join("bad.jar");
        let mut f = File::create(&p).unwrap();
        let size = (16u32 << 20) + 1;
        f.set_len(size as u64).unwrap();
        f.seek(SeekFrom::End(0)).unwrap();
        let mut end = vec![0; 22];
        end[..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
        end[12..16].copy_from_slice(&size.to_le_bytes());
        f.write_all(&end).unwrap();
        drop(f);
        assert!(Jar::open(&p).is_err());
    }

    #[test]
    fn security_jar_rejects_aggregate_bomb_and_encrypted_entries() {
        let p = crate::fs_safe::tests::temp("security-jar-bomb").join("bad.jar");
        let files: Vec<_> = (0..33).map(|_| ("x", &b"x"[..], false)).collect();
        write_zip(&p, &files);
        let mut bytes = std::fs::read(&p).unwrap();
        let positions: Vec<_> = bytes.windows(4).enumerate().filter_map(|(i,b)| (b == b"PK\x01\x02").then_some(i)).collect();
        for i in &positions { bytes[i+24..i+28].copy_from_slice(&(64u32 << 20).to_le_bytes()); }
        std::fs::write(&p, &bytes).unwrap();
        assert!(Jar::open(&p).is_err());
        write_zip(&p, &[("x", b"x", false)]);
        let mut bytes = std::fs::read(&p).unwrap();
        let i = bytes.windows(4).position(|b| b == b"PK\x01\x02").unwrap();
        bytes[i+8] |= 1;
        std::fs::write(&p, bytes).unwrap();
        assert!(Jar::open(&p).is_err());
    }

    /// 中央目錄各筆的起點（測試用，只找簽章）。
    fn central(bytes: &[u8]) -> Vec<usize> {
        bytes.windows(4).enumerate().filter_map(|(i, b)| (b == b"PK").then_some(i)).collect()
    }

    #[test]
    fn security_regression_deflate_level_flags_are_accepted() {
        // 一般用途旗標 bit 1／2 是 deflate 壓縮等級提示（zip -9、-1 常見），不能把合法 jar 當壞檔
        let p = crate::fs_safe::tests::temp("security-jar-flags").join("ok.jar");
        let body = "a=1
".repeat(50);
        write_zip(&p, &[("fabric.mod.json", body.as_bytes(), true)]);
        for flag in [2u8, 4, 6] {
            let mut bytes = std::fs::read(&p).unwrap();
            for i in central(&bytes) { bytes[i + 8] = flag; }
            let q = p.with_file_name(format!("flag{flag}.jar"));
            std::fs::write(&q, bytes).unwrap();
            let mut j = Jar::open(&q).unwrap_or_else(|e| panic!("flag {flag}: {e}"));
            assert_eq!(j.read("fabric.mod.json").unwrap().unwrap(), body.as_bytes());
        }
    }

    #[test]
    fn security_regression_one_huge_entry_does_not_block_reading_small_ones() {
        // 模組常帶大型資源；只讀 fabric.mod.json 時，不能因另一個大檔超過單檔上限就整包打不開
        let p = crate::fs_safe::tests::temp("security-jar-huge").join("mod.jar");
        let zeros = vec![0u8; 1 << 20];
        write_zip(&p, &[("fabric.mod.json", b"{}", false), ("assets/big.bin", &zeros, true)]);
        let mut bytes = std::fs::read(&p).unwrap();
        let i = central(&bytes)[1];
        bytes[i + 24..i + 28].copy_from_slice(&(100u32 << 20).to_le_bytes());
        std::fs::write(&p, &bytes).unwrap();
        let mut j = Jar::open(&p).unwrap();
        assert_eq!(j.read("fabric.mod.json").unwrap().unwrap(), b"{}");
        assert!(j.read("assets/big.bin").is_err(), "超過單檔上限的檔本身仍不能讀");
    }

    /// 本機真 jar 回歸（只讀）：`MCHUB_REAL_JARS` 指向每行一個 jar 路徑的清單檔。
    #[test]
    #[ignore]
    fn security_real_jars_open_and_verify() {
        let Ok(list) = std::env::var("MCHUB_REAL_JARS") else { return };
        let text = std::fs::read_to_string(list).unwrap();
        let (mut ok, mut failed) = (0, Vec::new());
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            match Jar::open(Path::new(line)) {
                Err(e) => failed.push(format!("open {line}: {e}")),
                Ok(mut j) => match j.test() { Ok(()) => ok += 1, Err(e) => failed.push(format!("test {line}: {e}")) },
            }
        }
        eprintln!("REAL_JARS ok={ok} failed={}", failed.len());
        for f in &failed { eprintln!("FAIL {f}"); }
        assert!(failed.is_empty());
    }

    #[test]
    fn audit_regression_zip_comment_can_contain_end_marker_bytes() {
        let path = crate::fs_safe::tests::temp("audit-jar-comment").join("server.jar");
        write_zip(&path, &[("version.json", b"{}", false)]);
        let mut bytes = std::fs::read(&path).unwrap();
        let comment = b"PK\x05\x06 A valid ZIP archive comment";
        let comment_size = bytes.len() - 2;
        bytes[comment_size..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        bytes.extend_from_slice(comment);
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(Jar::open(&path).unwrap().read("version.json").unwrap().unwrap(), b"{}");
    }

    #[test]
    fn read_and_check() {
        let p = crate::fs_safe::tests::temp("jar").join("a.jar");
        let big = "game-version=1.21.1\n".repeat(200);
        write_zip(&p, &[("META-INF/", b"", false), ("version.json", br#"{"id":"1.21.1"}"#, false), ("install.properties", big.as_bytes(), true)]);
        let mut j = Jar::open(&p).unwrap();
        assert_eq!(j.names().collect::<Vec<_>>(), ["META-INF/", "version.json", "install.properties"]);
        assert_eq!(j.read("version.json").unwrap().unwrap(), br#"{"id":"1.21.1"}"#);
        assert_eq!(j.read("install.properties").unwrap().unwrap(), big.as_bytes());
        assert!(j.read("nope").unwrap().is_none());
        j.test().unwrap();
        // 壓縮內容被改一個 byte → 核對不符
        let mut data = std::fs::read(&p).unwrap();
        let at = data.windows(2).position(|w| w == b"1.").unwrap();
        data[at] = b'9';
        std::fs::write(&p, &data).unwrap();
        assert!(Jar::open(&p).unwrap().test().is_err());
        std::fs::write(&p, b"not a zip").unwrap();
        assert!(Jar::open(&p).is_err());
    }
}
