//! The support bundle: one zip with the diagnostics report, every launcher and client log, the
//! newest small crash dumps and the Easy Anti-Cheat and Windows records of `system_logs`. User names
//! in every text file are scrambled as in the report.

use super::report::scramble_user_names;
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};
use zip::{ZipWriter, write::SimpleFileOptions};

/// The newest minimal dumps that go in. Full memory dumps are far too large to attach.
const MAX_DUMPS: usize = 3;

/// Writes `genonline-support-<stamp>.zip` into `dir` and returns its path.
pub fn write(
    dir: &Path,
    stamp: &str,
    report: &str,
    logs_dir: &Path,
    dumps_dir: &Path,
    system: Vec<(String, Vec<u8>)>,
    names: &[String],
) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("genonline-support-{stamp}.zip"));
    let mut zip = ZipWriter::new(fs::File::create(&path)?);
    let options = SimpleFileOptions::default();
    zip.start_file("report.txt", options)?;
    zip.write_all(report.as_bytes())?;
    for (name, log) in files(logs_dir, |name| name.ends_with(".log")) {
        let Ok(bytes) = fs::read(&log) else { continue };
        let text = scramble_user_names(&String::from_utf8_lossy(&bytes), names);
        zip.start_file(format!("logs/{name}"), options)?;
        zip.write_all(text.as_bytes())?;
    }
    let dumps = files(dumps_dir, |name| {
        name.starts_with("CrashM") && name.ends_with(".dmp")
    });
    for (name, dump) in dumps.into_iter().take(MAX_DUMPS) {
        let Ok(bytes) = fs::read(&dump) else { continue };
        zip.start_file(format!("crashes/{name}"), options)?;
        zip.write_all(&bytes)?;
    }
    for (name, bytes) in system {
        zip.start_file(name.as_str(), options)?;
        if name.to_ascii_lowercase().ends_with(".mdmp") {
            zip.write_all(&bytes)?;
        } else {
            let text = scramble_user_names(&String::from_utf8_lossy(&bytes), names);
            zip.write_all(text.as_bytes())?;
        }
    }
    zip.finish()?;
    Ok(path)
}

/// The files in `dir` whose name passes `keep`, newest first.
pub(super) fn files(dir: &Path, keep: impl Fn(&str) -> bool) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|name| keep(name))?;
            Some((entry.metadata().ok()?.modified().ok()?, name, entry.path()))
        })
        .collect();
    found.sort_by_key(|(modified, ..)| std::cmp::Reverse(*modified));
    found
        .into_iter()
        .map(|(_, name, path)| (name, path))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn the_bundle_holds_the_report_and_the_logs_with_names_scrambled() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join("genonline_launcher.log"),
            r"C:\Users\Alice\AppData started",
        )
        .unwrap();
        fs::write(logs.join("genonline_zerohour.1.log"), "client").unwrap();
        fs::write(logs.join("notes.txt"), "other").unwrap();
        let dumps = root.path().join("dumps");
        fs::create_dir_all(&dumps).unwrap();
        for name in [
            "CrashMZH-1.dmp",
            "CrashMZH-2.dmp",
            "CrashMZH-3.dmp",
            "CrashMZH-4.dmp",
            "CrashFZH-1.dmp",
        ] {
            fs::write(dumps.join(name), "dump").unwrap();
        }
        let names = vec!["Alice".to_owned()];

        let path = write(
            &root.path().join("support"),
            "20261204-120000",
            "report",
            &logs,
            &dumps,
            vec![(
                "windows/events.txt".to_owned(),
                br"C:\Users\Alice\x".to_vec(),
            )],
            &names,
        )
        .unwrap();

        assert!(path.ends_with("genonline-support-20261204-120000.zip"));
        let mut zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
        let mut report = String::new();
        zip.by_name("report.txt")
            .unwrap()
            .read_to_string(&mut report)
            .unwrap();
        assert_eq!(report, "report");
        let mut log = String::new();
        zip.by_name("logs/genonline_launcher.log")
            .unwrap()
            .read_to_string(&mut log)
            .unwrap();
        assert!(
            log.ends_with("AppData started") && !log.contains("Alice"),
            "{log}"
        );
        let entries: Vec<String> = (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert!(
            entries
                .iter()
                .any(|name| name == "logs/genonline_zerohour.1.log")
        );
        assert!(
            !entries
                .iter()
                .any(|name| name.contains("notes") || name.contains("CrashF"))
        );
        assert_eq!(
            entries
                .iter()
                .filter(|name| name.starts_with("crashes/CrashM"))
                .count(),
            3
        );
        let mut events = String::new();
        zip.by_name("windows/events.txt")
            .unwrap()
            .read_to_string(&mut events)
            .unwrap();
        assert!(!events.contains("Alice"), "{events}");
    }

    #[test]
    fn a_missing_log_folder_still_gives_the_report() {
        let root = tempfile::tempdir().unwrap();
        let none = root.path().join("none");
        let path = write(root.path(), "x", "report", &none, &none, Vec::new(), &[]).unwrap();
        let zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(zip.len(), 1);
    }
}
