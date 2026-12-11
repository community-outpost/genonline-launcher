//! Safe extraction of the verified package (`ExtractArchiveSafelyAsync`) and of
//! the single Easy Anti-Cheat setup entry.

use super::{Cancel, UpdateError};
use crate::platform::fsutil;
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

/// The EAC setup must be non-empty and at most 64 MiB (`DownloadEasyAntiCheatSetupAsync`).
pub const MAXIMUM_EAC_SETUP_BYTES: u64 = 64 * 1024 * 1024;

/// Normalizes an entry name, refusing a drive or stream separator (`:`), control characters, any name that would leave the folder, Windows device names and segments Windows would trim (a trailing `.` or space).
pub fn checked_name(name: &str) -> Result<String, UpdateError> {
    let unsafe_name = || UpdateError::UnsafeArchive(name.to_owned());
    if name.contains(':') || name.chars().any(char::is_control) {
        return Err(unsafe_name());
    }
    fsutil::validate_relative(name, false).map_err(|_| unsafe_name())?;
    let normalized: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect();
    if normalized.is_empty()
        || normalized
            .iter()
            .any(|segment| segment.ends_with(['.', ' ']) || fsutil::is_device_name(segment))
    {
        return Err(unsafe_name());
    }
    Ok(normalized.join("\\"))
}

fn open_zip(archive: &Path) -> Result<zip::ZipArchive<fs::File>, UpdateError> {
    zip::ZipArchive::new(fs::File::open(archive)?)
        .map_err(|e| UpdateError::UnsafeArchive(format!("not a valid zip archive: {e}")))
}

/// Extracts every entry below `payload`, refusing entries that stay outside it, duplicate files, and files whose length differs from the header.
pub fn extract_safely(
    archive: &Path,
    payload: &Path,
    cancel: &Cancel,
) -> Result<usize, UpdateError> {
    fs::create_dir_all(payload)?;
    if fsutil::is_reparse_point(payload)? {
        return Err(UpdateError::UnsafePath(payload.display().to_string()));
    }
    let mut zip = open_zip(archive)?;
    let mut files = 0;
    for index in 0..zip.len() {
        cancel.check()?;
        let mut entry = zip
            .by_index(index)
            .map_err(|e| UpdateError::UnsafeArchive(format!("entry {index}: {e}")))?;
        let raw = entry.name().map_or_else(
            |_| String::from_utf8_lossy(entry.name_raw()).into_owned(),
            |name| name.into_owned(),
        );
        let relative = checked_name(&raw)?;
        if entry.is_symlink() {
            return Err(UpdateError::UnsafeArchive(raw));
        }
        let destination = fsutil::resolve_below(payload, &relative)
            .map_err(|_| UpdateError::UnsafeArchive(raw.clone()))?;
        fsutil::ensure_no_reparse_below(payload, &destination)
            .map_err(|e| UpdateError::UnsafePath(format!("{raw}: {e}")))?;
        if entry.is_dir() {
            fs::create_dir_all(&destination)?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    UpdateError::UnsafeArchive(format!("duplicate entry {raw}"))
                } else {
                    UpdateError::Io(e)
                }
            })?;
        let expected = entry.size();
        let written = copy_entry(&mut entry, &mut file, &raw)?;
        if written != expected {
            return Err(UpdateError::UnsafeArchive(format!(
                "{raw}: {written} bytes instead of {expected}"
            )));
        }
        file.flush()?;
        files += 1;
    }
    Ok(files)
}

/// A full volume becomes [`UpdateError::DiskFull`], while any other failure, mostly a damaged entry, refuses the archive.
fn copy_entry(
    entry: &mut impl Read,
    file: &mut impl Write,
    name: &str,
) -> Result<u64, UpdateError> {
    io::copy(entry, file).map_err(|e| {
        if super::diskspace::is_disk_full(&e) {
            UpdateError::DiskFull(format!("{name}: {e}"))
        } else {
            UpdateError::UnsafeArchive(format!("{name}: {e}"))
        }
    })
}

/// Writes the one entry whose normalized name equals `archive_path`, case-insensitively, to `destination`.
pub fn extract_single(
    archive: &Path,
    archive_path: &str,
    destination: &Path,
) -> Result<(), UpdateError> {
    let wanted = crate::game::inventory::normalize_path(archive_path);
    let mut zip = open_zip(archive)?;
    let matches: Vec<usize> = (0..zip.len())
        .filter(|&index| {
            zip.name_for_index(index)
                .and_then(Result::ok)
                .is_some_and(|name| {
                    crate::game::inventory::normalize_path(&name).eq_ignore_ascii_case(&wanted)
                })
        })
        .collect();
    let [index] = matches[..] else {
        return Err(UpdateError::InvalidManifest(
            "The release does not contain Easy Anti-Cheat setup.".into(),
        ));
    };
    let entry = zip
        .by_index(index)
        .map_err(|e| UpdateError::UnsafeArchive(e.to_string()))?;
    let size = entry.size();
    if size == 0 || size > MAXIMUM_EAC_SETUP_BYTES || entry.is_dir() {
        return Err(UpdateError::InvalidManifest(
            "The Easy Anti-Cheat installer has an unexpected size.".into(),
        ));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    let written = io::copy(&mut entry.take(MAXIMUM_EAC_SETUP_BYTES + 1), &mut file)?;
    if written != size {
        return Err(UpdateError::UnsafeArchive(
            "The Easy Anti-Cheat installer entry is truncated".into(),
        ));
    }
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::zip_bytes;

    fn archive(dir: &Path, entries: &[(&str, &[u8])]) -> std::path::PathBuf {
        let path = dir.join("package.zip");
        fs::write(&path, zip_bytes(entries)).unwrap();
        path
    }

    #[test]
    fn files_and_directories_are_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let zip = archive(
            dir.path(),
            &[
                ("empty/", b""),
                ("a.txt", b"A"),
                ("sub/./b.txt", b"BB"),
                ("sub\\c.txt", b"C"),
            ],
        );
        let payload = dir.path().join("payload");
        assert_eq!(extract_safely(&zip, &payload, &Cancel::new()).unwrap(), 3);
        assert!(payload.join("empty").is_dir());
        assert_eq!(fs::read(payload.join("sub/b.txt")).unwrap(), b"BB");
        assert_eq!(fs::read(payload.join("sub/c.txt")).unwrap(), b"C");
    }

    #[test]
    fn zip_slip_and_odd_names_are_rejected() {
        for bad in [
            "../evil.txt",
            "a/../../evil.txt",
            "..\\evil.txt",
            "/abs.txt",
            "\\abs.txt",
            "C:/abs.txt",
            "C:rel.txt",
            "file.txt:stream",
            "ctl\u{1}.txt",
            "./",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let zip = archive(dir.path(), &[(bad, b"x")]);
            let payload = dir.path().join("payload");
            let result = extract_safely(&zip, &payload, &Cancel::new());
            assert!(
                matches!(result, Err(UpdateError::UnsafeArchive(_))),
                "{bad}: {result:?}"
            );
            assert!(!dir.path().join("evil.txt").exists());
        }
    }

    #[test]
    fn device_names_and_names_windows_would_trim_are_refused() {
        for bad in [
            "CON",
            "nul.txt",
            "Data/aux.big",
            "com1.dll",
            "LPT9",
            "conin$",
            "CONOUT$.log",
            "con .txt",
            "Prn  ",
            "a.",
            "a ",
            "Data./a.ini",
            "Data /a.ini",
        ] {
            assert!(checked_name(bad).is_err(), "{bad}");
        }
    }

    /// Names the updater accepted before the device-name rule still pass, unchanged.
    #[test]
    fn plain_names_are_still_accepted() {
        for (name, normalized) in [
            ("a.txt", "a.txt"),
            ("empty/", "empty"),
            ("sub/./b.txt", "sub\\b.txt"),
            ("sub\\c.txt", "sub\\c.txt"),
            ("Data/INI/console.ini", "Data\\INI\\console.ini"),
            ("auxiliary.big", "auxiliary.big"),
            ("COM10", "COM10"),
            ("COM0.txt", "COM0.txt"),
            ("a.con", "a.con"),
            ("conin.txt", "conin.txt"),
            ("GeneralsOnlineZH_30.exe", "GeneralsOnlineZH_30.exe"),
            (".hidden", ".hidden"),
            ("a/..b/c", "a\\..b\\c"),
        ] {
            assert_eq!(checked_name(name).unwrap(), normalized, "{name}");
        }
    }

    #[test]
    fn duplicate_entries_fail() {
        let dir = tempfile::tempdir().unwrap();
        let zip = archive(dir.path(), &[("a.txt", b"1"), ("A.TXT", b"2")]);
        let result = extract_safely(&zip, &dir.path().join("payload"), &Cancel::new());
        assert!(
            matches!(result, Err(UpdateError::UnsafeArchive(_))),
            "{result:?}"
        );
    }

    #[test]
    fn a_link_inside_the_payload_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("payload");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&payload).unwrap();
        fs::create_dir_all(&outside).unwrap();
        if !crate::updater::testkit::make_dir_link(&payload.join("sub"), &outside) {
            eprintln!("skipped: cannot create a directory junction here");
            return;
        }
        let zip = archive(dir.path(), &[("sub/x.txt", b"x")]);
        let result = extract_safely(&zip, &payload, &Cancel::new());
        assert!(
            matches!(result, Err(UpdateError::UnsafePath(_))),
            "{result:?}"
        );
        assert!(!outside.join("x.txt").exists());
    }

    #[test]
    fn cancellation_is_checked_per_entry() {
        let dir = tempfile::tempdir().unwrap();
        let zip = archive(dir.path(), &[("a.txt", b"1")]);
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(matches!(
            extract_safely(&zip, &dir.path().join("payload"), &cancel),
            Err(UpdateError::Cancelled)
        ));
    }

    #[test]
    fn the_eac_setup_is_extracted_alone() {
        let dir = tempfile::tempdir().unwrap();
        let zip = archive(
            dir.path(),
            &[
                ("other.bin", b"o"),
                ("EasyAntiCheat_EOS_Setup.exe", b"MZsetup"),
            ],
        );
        let target = dir.path().join("setup.exe");
        extract_single(&zip, "EasyAntiCheat_EOS_Setup.exe", &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"MZsetup");
        // Missing or empty entries are errors.
        let empty = archive(dir.path(), &[("EasyAntiCheat_EOS_Setup.exe", b"")]);
        assert!(
            extract_single(
                &empty,
                "EasyAntiCheat_EOS_Setup.exe",
                &dir.path().join("e.exe")
            )
            .is_err()
        );
        let none = archive(dir.path(), &[("x", b"x")]);
        assert!(
            extract_single(
                &none,
                "EasyAntiCheat_EOS_Setup.exe",
                &dir.path().join("n.exe")
            )
            .is_err()
        );
    }

    /// A volume that takes `room` bytes and then reports `error`.
    struct FullVolume {
        room: usize,
        error: fn() -> io::Error,
    }

    impl Write for FullVolume {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.room == 0 {
                return Err((self.error)());
            }
            let n = buf.len().min(self.room);
            self.room -= n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_full_disk_during_extraction_is_a_full_disk_not_an_unsafe_archive() {
        for error in [
            || io::Error::from_raw_os_error(112),
            || io::Error::from_raw_os_error(39),
            || io::Error::from(io::ErrorKind::StorageFull),
        ] {
            let mut volume = FullVolume { room: 3, error };
            let outcome = copy_entry(&mut &b"payload bytes"[..], &mut volume, "Data/big.big");
            assert!(
                matches!(&outcome, Err(UpdateError::DiskFull(detail)) if detail.starts_with("Data/big.big")),
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn a_damaged_entry_is_still_refused_as_unsafe() {
        struct Damaged;
        impl Read for Damaged {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::from(io::ErrorKind::InvalidData))
            }
        }
        let outcome = copy_entry(&mut Damaged, &mut Vec::new(), "a.bin");
        assert!(
            matches!(outcome, Err(UpdateError::UnsafeArchive(_))),
            "{outcome:?}"
        );
    }
}
