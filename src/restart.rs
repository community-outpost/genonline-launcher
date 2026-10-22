//! `pending-system-restart.json` (porting spec sections 1.3 and 3): after Easy Anti-Cheat is
//! installed, protected play is unavailable until Windows has restarted. Only reading and
//! clearing the marker is needed to launch; writing it belongs to the updater.

use crate::fsutil;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

/// The same shape and PascalCase property names as the C# record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PendingRestart {
    pub component: String,
    pub boot_started_utc: DateTime<Utc>,
}

/// Milliseconds since boot (`Environment.TickCount64`).
#[cfg(windows)]
pub fn uptime_millis() -> u64 {
    // SAFETY: `GetTickCount64` has no preconditions.
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

#[cfg(not(windows))]
pub fn uptime_millis() -> u64 {
    0
}

fn boot_started(now: DateTime<Utc>, uptime_ms: u64) -> DateTime<Utc> {
    now - Duration::milliseconds(i64::try_from(uptime_ms).unwrap_or(i64::MAX))
}

/// Records that a restart is required (used by the updater in a later phase).
pub fn mark_required(
    path: &Path,
    component: &str,
    now: DateTime<Utc>,
    uptime_ms: u64,
) -> io::Result<()> {
    let marker = PendingRestart {
        component: component.to_owned(),
        boot_started_utc: boot_started(now, uptime_ms),
    };
    let json = serde_json::to_vec(&marker).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

/// `TryGetPending`: the marker if Windows has not restarted since it was written. A marker from
/// an earlier boot, or an unreadable one, is deleted.
pub fn pending(path: &Path, now: DateTime<Utc>, uptime_ms: u64) -> Option<PendingRestart> {
    let bytes = fs::read(path).ok()?;
    let marker: Option<PendingRestart> = serde_json::from_slice(&bytes).ok();
    let Some(marker) = marker else {
        clear(path);
        return None;
    };
    if boot_started(now, uptime_ms) > marker.boot_started_utc + Duration::seconds(1) {
        clear(path);
        return None;
    }
    Some(marker)
}

/// `pending` with the real clock and uptime.
pub fn pending_now(path: &Path) -> Option<PendingRestart> {
    pending(path, Utc::now(), uptime_millis())
}

fn clear(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 1, hour, 0, 0).unwrap()
    }

    #[test]
    fn marker_is_pending_until_the_next_boot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending-system-restart.json");
        assert!(pending(&path, at(10), 1000).is_none());
        // Written at 10:00 with the machine up for one hour.
        mark_required(&path, "Easy Anti-Cheat", at(10), 3_600_000).unwrap();
        // Two hours later, uptime 3 h: same boot.
        let still = pending(&path, at(12), 3 * 3_600_000).unwrap();
        assert_eq!(still.component, "Easy Anti-Cheat");
        // After a reboot uptime is small; the marker is stale and removed.
        assert!(pending(&path, at(13), 60_000).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn unreadable_marker_is_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending-system-restart.json");
        fs::write(&path, "not json").unwrap();
        assert!(pending(&path, at(10), 0).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn reads_the_csharp_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.json");
        fs::write(
            &path,
            r#"{"Component":"Easy Anti-Cheat","BootStartedUtc":"2026-01-01T09:00:00.1234567Z"}"#,
        )
        .unwrap();
        // Now is 09:30 and the machine has been up for 30 minutes: same boot.
        assert!(pending(&path, at(9) + Duration::minutes(30), 30 * 60_000).is_some());
    }

    #[test]
    fn written_marker_uses_pascal_case_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.json");
        mark_required(&path, "X", at(1), 0).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"Component\":\"X\""));
        assert!(text.contains("\"BootStartedUtc\""));
    }
}
