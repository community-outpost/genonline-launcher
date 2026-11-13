//! BIG archive ("BIGF") directory parser.
//!
//! Format (GenVersion `internal/gamecrc/bigdirectory.go`, engine
//! `Win32BIGFileSystem::openArchiveFile`): magic `BIGF`, u32 archive size,
//! u32 BE file count, u32 header size, then per entry u32 BE offset, u32 BE
//! size and a NUL-terminated path.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::inicheck::paths::normalize_key;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BigEntry {
    /// Path as stored in the archive, with `/` converted to `\`.
    pub path: String,
    pub offset: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BigError {
    InvalidHeader,
    Truncated,
    InvalidEntry,
    Io(String),
}

impl fmt::Display for BigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BigError::InvalidHeader => write!(f, "not a BIG archive (bad header)"),
            BigError::Truncated => write!(f, "truncated BIG directory"),
            BigError::InvalidEntry => write!(f, "invalid BIG directory entry"),
            BigError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// Parses a BIG directory. `head` holds at least the directory bytes (may be
/// the whole archive); `total_len` is the archive's full size, used to
/// validate entry ranges. Keys are lower-case, `\`-separated paths.
pub fn parse_directory(
    head: &[u8],
    total_len: u64,
) -> Result<BTreeMap<String, BigEntry>, BigError> {
    if head.len() < 16 || &head[..4] != b"BIGF" {
        return Err(BigError::InvalidHeader);
    }
    let count = u32::from_be_bytes([head[8], head[9], head[10], head[11]]) as usize;
    let mut pos = 16usize;
    let mut entries = BTreeMap::new();
    for _ in 0..count {
        if pos + 8 > head.len() {
            return Err(BigError::Truncated);
        }
        let offset =
            u32::from_be_bytes([head[pos], head[pos + 1], head[pos + 2], head[pos + 3]]) as u64;
        let size =
            u32::from_be_bytes([head[pos + 4], head[pos + 5], head[pos + 6], head[pos + 7]]) as u64;
        pos += 8;
        let Some(nul) = head[pos..].iter().position(|&b| b == 0) else {
            return Err(BigError::Truncated);
        };
        let end = pos + nul;
        if size > total_len || offset > total_len - size {
            return Err(BigError::InvalidEntry);
        }
        let raw: String = head[pos..end].iter().map(|&b| b as char).collect();
        let path = raw.replace('/', "\\");
        entries.insert(normalize_key(&path), BigEntry { path, offset, size });
        pos = end + 1;
    }
    Ok(entries)
}

/// Reads only the directory of an archive on disk.
pub fn read_directory(path: &Path) -> Result<(BTreeMap<String, BigEntry>, u64), BigError> {
    let mut f = File::open(path).map_err(|e| BigError::Io(e.to_string()))?;
    let total = f.metadata().map_err(|e| BigError::Io(e.to_string()))?.len();
    let mut head = vec![0u8; 16.min(total as usize)];
    f.read_exact(&mut head)
        .map_err(|e| BigError::Io(e.to_string()))?;
    if head.len() < 16 || &head[..4] != b"BIGF" {
        return Err(BigError::InvalidHeader);
    }
    // The header-size field normally covers the whole directory; grow the
    // buffer if a writer under-reports it.
    let declared = u32::from_be_bytes([head[12], head[13], head[14], head[15]]) as u64;
    let mut want = declared.clamp(16, total).max(4096.min(total));
    loop {
        f.seek(SeekFrom::Start(0))
            .map_err(|e| BigError::Io(e.to_string()))?;
        let mut buf = vec![0u8; want as usize];
        f.read_exact(&mut buf)
            .map_err(|e| BigError::Io(e.to_string()))?;
        match parse_directory(&buf, total) {
            Err(BigError::Truncated) if want < total => {
                want = (want * 2).min(total);
            }
            other => return other.map(|e| (e, total)),
        }
    }
}

/// Reads one entry's bytes.
pub fn read_entry(path: &Path, entry: &BigEntry) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(entry.offset))?;
    let mut buf = vec![0u8; entry.size as usize];
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// Builds a BIG archive in memory (tests and fixtures).
pub fn build(files: &[(&str, &[u8])]) -> Vec<u8> {
    let header: usize = 16 + files.iter().map(|(n, _)| 8 + n.len() + 1).sum::<usize>();
    let total = header + files.iter().map(|(_, d)| d.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"BIGF");
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(files.len() as u32).to_be_bytes());
    out.extend_from_slice(&(header as u32).to_be_bytes());
    let mut offset = header;
    for (name, data) in files {
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        offset += data.len();
    }
    for (_, data) in files {
        out.extend_from_slice(data);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_archive() {
        let data = build(&[
            ("Data/INI/GameData.ini", b"A"),
            ("Data\\INI\\Object\\X.INI", b"BC"),
        ]);
        let d = parse_directory(&data, data.len() as u64).unwrap();
        assert_eq!(d.len(), 2);
        let e = &d["data\\ini\\gamedata.ini"];
        assert_eq!(e.path, "Data\\INI\\GameData.ini");
        assert_eq!(&data[e.offset as usize..(e.offset + e.size) as usize], b"A");
        let e = &d["data\\ini\\object\\x.ini"];
        assert_eq!(
            &data[e.offset as usize..(e.offset + e.size) as usize],
            b"BC"
        );
    }

    #[test]
    fn empty_archive_is_valid() {
        let mut data = vec![0u8; 16];
        data[..4].copy_from_slice(b"BIGF");
        assert!(parse_directory(&data, 16).unwrap().is_empty());
    }

    #[test]
    fn rejects_bad_magic_truncation_and_ranges() {
        assert_eq!(
            parse_directory(b"BIG4xxxxxxxxxxxx", 16),
            Err(BigError::InvalidHeader)
        );
        assert_eq!(parse_directory(b"BIGF", 4), Err(BigError::InvalidHeader));
        let mut data = build(&[("a.ini", b"xyz")]);
        let len = data.len() as u64;
        // count says 2 entries but there is only one
        data[11] = 2;
        assert_eq!(parse_directory(&data, len), Err(BigError::Truncated));
        let mut data = build(&[("a.ini", b"xyz")]);
        data[20..24].copy_from_slice(&1000u32.to_be_bytes());
        assert_eq!(parse_directory(&data, len), Err(BigError::InvalidEntry));
    }

    #[test]
    fn duplicate_paths_last_wins_like_reference() {
        let data = build(&[("a.ini", b"1"), ("A.INI", b"2")]);
        let d = parse_directory(&data, data.len() as u64).unwrap();
        let e = &d["a.ini"];
        assert_eq!(&data[e.offset as usize..(e.offset + e.size) as usize], b"2");
    }

    #[test]
    fn reads_directory_from_disk_with_underreported_header() {
        let dir = std::env::temp_dir().join(format!("gic-big-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut data = build(&[("Data\\INI\\A.ini", b"hello")]);
        data[12..16].copy_from_slice(&16u32.to_be_bytes());
        let p = dir.join("t.big");
        std::fs::write(&p, &data).unwrap();
        let (d, total) = read_directory(&p).unwrap();
        assert_eq!(total, data.len() as u64);
        assert_eq!(read_entry(&p, &d["data\\ini\\a.ini"]).unwrap(), b"hello");
        std::fs::remove_dir_all(&dir).ok();
    }
}
