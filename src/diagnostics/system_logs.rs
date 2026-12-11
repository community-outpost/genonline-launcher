//! Easy Anti-Cheat and Windows records for the support bundle. A game that dies without its own
//! dump, through a fail fast, a heap corruption stop, a driver reset or a system crash, leaves its
//! only trace here.

use super::bundle::files;
use crate::anticheat::{eac, eaclog};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// A file for the bundle: its name in the zip and its bytes.
pub type Entry = (String, Vec<u8>);

/// The newest launch logs of each Easy Anti-Cheat deployment that go in.
const EAC_LAUNCH_LOGS: usize = 6;
/// The service log is shared by every product and grows without bound, so only its end goes in.
const EAC_SERVICE_TAIL: u64 = 256 * 1024;
/// The newest Windows Error Reporting folders of the game that go in.
const WER_REPORTS: usize = 5;
/// Windows Error Reporting keeps heap dumps next to the minidumps, which are far too large to attach.
const WER_DUMP_LIMIT: u64 = 8 * 1024 * 1024;

/// Every record that exists on this PC. Each part that cannot be read is left out.
pub fn collect() -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(root) = eaclog::root() {
        entries.extend(eac_logs(&root));
    }
    let wer_roots: Vec<PathBuf> = ["ProgramData", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|root| PathBuf::from(root).join(r"Microsoft\Windows\WER"))
        .collect();
    entries.extend(wer_reports(&wer_roots));
    #[cfg(windows)]
    if let Some(events) = windows::events() {
        entries.push(("windows/events.txt".to_owned(), events.into_bytes()));
    }
    entries
}

/// The Easy Anti-Cheat launch logs of the client product and the end of the service log.
fn eac_logs(root: &Path) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(tail) = read_tail(&root.join("service.log"), EAC_SERVICE_TAIL) {
        entries.push(("eac/service.log".to_owned(), tail));
    }
    let Ok(deployments) = fs::read_dir(root.join(eac::CLIENT_PRODUCT)) else {
        return entries;
    };
    for deployment in deployments.flatten() {
        let deployment_name = deployment.file_name().to_string_lossy().into_owned();
        let logs = files(&deployment.path(), |name| {
            name.starts_with("anticheatlauncher") && name.ends_with(".log")
        });
        for (name, path) in logs.into_iter().take(EAC_LAUNCH_LOGS) {
            if let Ok(bytes) = fs::read(&path) {
                entries.push((format!("eac/{deployment_name}/{name}"), bytes));
            }
        }
    }
    entries
}

/// The report text and small minidumps of the newest Windows Error Reporting folders of the game,
/// archived or still queued.
fn wer_reports(roots: &[PathBuf]) -> Vec<Entry> {
    let mut reports: Vec<(SystemTime, String, PathBuf)> = roots
        .iter()
        .flat_map(|root| [root.join("ReportArchive"), root.join("ReportQueue")])
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let lower = name.to_ascii_lowercase();
            if !(lower.contains("genonline") || lower.contains("generalsonline")) {
                return None;
            }
            Some((entry.metadata().ok()?.modified().ok()?, name, entry.path()))
        })
        .collect();
    reports.sort_by_key(|(modified, ..)| std::cmp::Reverse(*modified));
    let mut entries = Vec::new();
    for (_, report, dir) in reports.into_iter().take(WER_REPORTS) {
        let wanted = files(&dir, |name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".wer") || lower.ends_with(".mdmp")
        });
        for (name, path) in wanted {
            let is_dump = name.to_ascii_lowercase().ends_with(".mdmp");
            if is_dump && fs::metadata(&path).map_or(true, |meta| meta.len() > WER_DUMP_LIMIT) {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else { continue };
            let bytes = if is_dump { bytes } else { utf16_to_utf8(bytes) };
            entries.push((format!("wer/{report}/{name}"), bytes));
        }
    }
    entries
}

/// Report.wer files are UTF-16 with a byte order mark. Anything else stays as it is.
fn utf16_to_utf8(bytes: Vec<u8>) -> Vec<u8> {
    let Some(body) = bytes.strip_prefix(&[0xFF, 0xFE]) else {
        return bytes;
    };
    let units: Vec<u16> = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units).into_bytes()
}

/// The last `limit` bytes of `path`.
fn read_tail(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(limit))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(windows)]
mod windows {
    use std::{
        io::{Read, Write},
        os::windows::process::CommandExt,
        path::PathBuf,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    /// The reliability records can take tens of seconds on a PC with a long history.
    const TIMEOUT: Duration = Duration::from_secs(60);
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Every statement is one line, because PowerShell runs a script read from standard input line by line.
    const SCRIPT: &str = r#"$ErrorActionPreference = 'SilentlyContinue'; $ProgressPreference = 'SilentlyContinue'; [Console]::OutputEncoding = [Text.Encoding]::UTF8
$game = 'genonline|generalsonline|easyanticheat'; $ms = 604800000; $since = (Get-Date).AddDays(-7)
function Show-Events($title, $events) { "=== $title"; foreach ($e in ($events | Sort-Object TimeCreated)) { '[{0:u}] {1} {2} {3}' -f $e.TimeCreated.ToUniversalTime(), $e.ProviderName, $e.Id, $e.LevelDisplayName; $e.Message; '' } }
Show-Events 'Application: game and anti-cheat errors, last 7 days' (Get-WinEvent -LogName Application -FilterXPath "*[System[(Provider[@Name='Application Error'] or Provider[@Name='Application Hang'] or Provider[@Name='Windows Error Reporting']) and TimeCreated[timediff(@SystemTime) <= $ms]]]" | Where-Object { $_.Message -match $game })
Show-Events 'System: unexpected shutdowns, bug checks, driver resets and hardware errors, last 7 days' (Get-WinEvent -LogName System -FilterXPath "*[System[(EventID=41 or EventID=6008 or EventID=1001 or EventID=4101 or EventID=2004 or Provider[@Name='nvlddmkm'] or Provider[@Name='amdkmdag'] or Provider[@Name='Microsoft-Windows-WHEA-Logger']) and TimeCreated[timediff(@SystemTime) <= $ms]]]" | Where-Object { $_.Id -ne 2004 -or $_.Message -match $game })
'=== Reliability Monitor: game, anti-cheat and Windows failures, last 7 days'; $windows = 'Microsoft-Windows-Kernel-Power|^EventLog$|WER-SystemErrorReporting|^Display$|WHEA-Logger'
foreach ($r in (Get-CimInstance Win32_ReliabilityRecords -Filter ("TimeGenerated >= '{0}'" -f [Management.ManagementDateTimeConverter]::ToDmtfDateTime($since)) | Where-Object { $_.SourceName -match $windows -or "$($_.ProductName) $($_.Message)" -match "$game|LiveKernelEvent" } | Sort-Object TimeGenerated)) { '[{0:u}] {1} {2} {3}' -f $r.TimeGenerated.ToUniversalTime(), $r.SourceName, $r.EventIdentifier, $r.ProductName; $r.Message; '' }

"#;

    /// The game's application errors, the system's crash and driver records and the matching
    /// Reliability Monitor entries of the last 7 days, as text. `None` when PowerShell gives nothing.
    pub fn events() -> Option<String> {
        let exe = PathBuf::from(std::env::var_os("SystemRoot")?)
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut child = Command::new(exe)
            .args(["-NoProfile", "-NonInteractive", "-Command", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.read_to_end(&mut out);
            out
        });
        // Dropping standard input ends the script.
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(SCRIPT.as_bytes());
        }
        let deadline = Instant::now() + TIMEOUT;
        while matches!(child.try_wait(), Ok(None)) {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let out = reader.join().ok()?;
        (!out.is_empty()).then(|| String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eac_logs_take_the_client_product_and_the_service_log_end() {
        let root = tempfile::tempdir().unwrap();
        let deployment = root.path().join(eac::CLIENT_PRODUCT).join("deploy");
        fs::create_dir_all(&deployment).unwrap();
        for i in 0..8 {
            fs::write(
                deployment.join(format!("anticheatlauncher-backup-{i}.log")),
                "old",
            )
            .unwrap();
        }
        fs::write(deployment.join("easyanticheat_x64.eac"), "module").unwrap();
        let other = root.path().join(eac::LEGACY_PRODUCT).join("deploy");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("anticheatlauncher.log"), "other game").unwrap();
        let service = "x".repeat(EAC_SERVICE_TAIL as usize) + "end";
        fs::write(root.path().join("service.log"), &service).unwrap();

        let entries = eac_logs(root.path());

        let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names
                .iter()
                .filter(|name| name.starts_with("eac/deploy/anticheatlauncher"))
                .count(),
            EAC_LAUNCH_LOGS
        );
        assert!(!names.iter().any(|name| name.ends_with(".eac")));
        assert!(!entries.iter().any(|(_, bytes)| bytes == b"other game"));
        let (_, tail) = entries
            .iter()
            .find(|(name, _)| name == "eac/service.log")
            .unwrap();
        assert_eq!(tail.len() as u64, EAC_SERVICE_TAIL);
        assert!(tail.ends_with(b"end"));
    }

    #[test]
    fn wer_reports_keep_the_game_text_and_small_dumps() {
        let root = tempfile::tempdir().unwrap();
        let game = root
            .path()
            .join("ReportArchive")
            .join("AppCrash_genonline_zeroh_abc");
        let other = root.path().join("ReportQueue").join("AppCrash_dwm.exe_abc");
        fs::create_dir_all(&game).unwrap();
        fs::create_dir_all(&other).unwrap();
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(
                "Sig[0].Value=genonline_zerohour.exe"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            )
            .collect();
        fs::write(game.join("Report.wer"), utf16).unwrap();
        fs::write(game.join("minidump.mdmp"), "dump").unwrap();
        fs::File::create(game.join("memory.hdmp"))
            .unwrap()
            .set_len(16)
            .unwrap();
        fs::write(other.join("Report.wer"), "dwm").unwrap();

        let entries = wer_reports(&[root.path().to_path_buf()]);

        let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        let (_, report) = entries
            .iter()
            .find(|(name, _)| name == "wer/AppCrash_genonline_zeroh_abc/Report.wer")
            .unwrap();
        assert_eq!(report, b"Sig[0].Value=genonline_zerohour.exe");
        assert!(names.contains(&"wer/AppCrash_genonline_zeroh_abc/minidump.mdmp"));
    }
}
