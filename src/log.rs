//! The launcher log (porting spec section 14.1): per-session log file with retention and
//! rotation, an in-memory ring for the diagnostics report, and a sanitiser that never records
//! URL credentials, query strings, auth values or the Windows user name.

use chrono::{DateTime, Utc};
use regex::{Regex, RegexBuilder};
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const MAXIMUM_FILE_BYTES: u64 = 512 * 1024;
const MAXIMUM_REPORT_CHARACTERS: usize = 64 * 1024;
const MAXIMUM_ENTRY_CHARACTERS: usize = 8192;
const RECENT_ENTRIES: usize = 400;
const KEPT_FILES: usize = 10;

#[cfg(windows)]
const NEW_LINE: &str = "\r\n";
#[cfg(not(windows))]
const NEW_LINE: &str = "\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

struct Inner {
    file_path: Option<PathBuf>,
    recent: VecDeque<String>,
}

pub struct Logger {
    inner: Mutex<Inner>,
    user_name: Option<String>,
    max_file_bytes: u64,
}

impl Logger {
    pub fn new(user_name: Option<String>) -> Self {
        Self::with_limit(user_name, MAXIMUM_FILE_BYTES)
    }

    fn with_limit(user_name: Option<String>, max_file_bytes: u64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                file_path: None,
                recent: VecDeque::new(),
            }),
            user_name,
            max_file_bytes,
        }
    }

    /// Chooses this session's log file in `directory` and prunes older launcher logs so that at
    /// most [`KEPT_FILES`] remain. Only `launcher-*.log` files are ever deleted. Until it is
    /// called the entries are kept in memory only; the ones kept so far are written first, so a
    /// launcher that waits for setup to be confirmed still logs its start. A second call does
    /// nothing while file logging is active.
    pub fn initialize(&self, directory: &Path) {
        let mut inner = self.lock();
        if inner.file_path.is_some() {
            return;
        }
        match fs::create_dir_all(directory) {
            Ok(()) => {
                let name = format!(
                    "launcher-{}-{}.log",
                    Utc::now().format("%Y%m%d-%H%M%S"),
                    std::process::id()
                );
                prune_old_logs(directory);
                let path = directory.join(name);
                let written = inner
                    .recent
                    .iter()
                    .try_for_each(|entry| append_with_rotation(&path, entry, self.max_file_bytes));
                inner.file_path = written.is_ok().then_some(path);
            }
            Err(error) => {
                inner.file_path = None;
                inner.recent.push_back(format!(
                    "File logging unavailable: {:?}. In-memory logs remain available.",
                    error.kind()
                ));
            }
        }
    }

    /// The current log file, if file logging is active.
    pub fn file_path(&self) -> Option<PathBuf> {
        self.lock().file_path.clone()
    }

    pub fn info(&self, area: &str, message: &str) {
        self.write(Level::Info, area, message, None);
    }

    pub fn warning(&self, area: &str, message: &str, error: Option<&dyn std::error::Error>) {
        self.write(Level::Warn, area, message, error);
    }

    pub fn error(&self, area: &str, message: &str, error: &dyn std::error::Error) {
        self.write(Level::Error, area, message, Some(error));
    }

    pub fn write(
        &self,
        level: Level,
        area: &str,
        message: &str,
        error: Option<&dyn std::error::Error>,
    ) {
        self.write_at(Utc::now(), level, area, message, error);
    }

    fn write_at(
        &self,
        now: DateTime<Utc>,
        level: Level,
        area: &str,
        message: &str,
        error: Option<&dyn std::error::Error>,
    ) {
        let detail = error.map_or_else(String::new, |e| format!("\n{}", describe(e)));
        let raw = format!(
            "{} [{}] [{area}] {message}{detail}",
            now.format("%Y-%m-%dT%H:%M:%S%.6f0Z"),
            level.tag()
        );
        let mut entry = sanitize_for(&raw, self.user_name.as_deref());
        if entry.chars().count() > MAXIMUM_ENTRY_CHARACTERS {
            entry = entry
                .chars()
                .take(MAXIMUM_ENTRY_CHARACTERS)
                .collect::<String>();
            entry.push_str(" [truncated]");
        }
        let mut inner = self.lock();
        inner.recent.push_back(entry.clone());
        while inner.recent.len() > RECENT_ENTRIES {
            inner.recent.pop_front();
        }
        let Some(path) = inner.file_path.clone() else {
            return;
        };
        if append_with_rotation(&path, &entry, self.max_file_bytes).is_err() {
            // Logging must never block launching, saving or repairing the game.
            inner.file_path = None;
        }
    }

    /// The session's recent entries for the diagnostics report, capped at 64 KiB of text.
    pub fn recent_for_report(&self) -> String {
        let inner = self.lock();
        let text = inner
            .recent
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(NEW_LINE);
        if text.is_empty() {
            return "No launcher events recorded in this session.".to_owned();
        }
        let count = text.chars().count();
        if count <= MAXIMUM_REPORT_CHARACTERS {
            return text;
        }
        let tail: String = text
            .chars()
            .skip(count - MAXIMUM_REPORT_CHARACTERS)
            .collect();
        format!("[Earlier session entries omitted]\n{tail}")
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn describe(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        text.push_str(&format!("\n ---> {inner}"));
        source = inner.source();
    }
    text
}

fn is_launcher_log(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("launcher-") && lower.ends_with(".log")
}

fn prune_old_logs(directory: &Path) {
    let Ok(read) = fs::read_dir(directory) else {
        return;
    };
    let mut files: Vec<_> = read
        .filter_map(Result::ok)
        .filter(|entry| is_launcher_log(&entry.file_name().to_string_lossy()))
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            metadata.is_file().then(|| {
                (
                    metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
                    entry.path(),
                )
            })
        })
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    // The new session file counts towards the limit, so keep one fewer existing file.
    for (_, path) in files.into_iter().skip(KEPT_FILES - 1) {
        let _ = fs::remove_file(path);
    }
}

fn append_with_rotation(path: &Path, entry: &str, max_bytes: u64) -> std::io::Result<()> {
    let line = format!("{entry}{NEW_LINE}");
    if let Ok(metadata) = fs::metadata(path)
        && metadata.len() + entry.len() as u64 > max_bytes
    {
        let _ = fs::remove_file(previous_path(path));
        fs::rename(path, previous_path(path))?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(line.as_bytes())
}

/// `launcher-….log` becomes `launcher-….previous.log`.
fn previous_path(path: &Path) -> PathBuf {
    path.with_extension("previous.log")
}

/// The case-insensitive `pattern`, compiled once into `cell`.
fn cached_regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| {
        RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .expect("static regex")
    })
}

fn url_regex() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    cached_regex(&R, r#"https?://[^\s<>"']+"#)
}

fn bearer_regex() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    cached_regex(&R, r"\bBearer\s+[^\s,;]+")
}

fn secret_regex() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    cached_regex(
        &R,
        r#"\b(authorization|token|password|secret|api[_-]?key)\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,;]+)"#,
    )
}

/// The Windows user name.
pub fn current_user_name() -> Option<String> {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .ok()
        .filter(|name| !name.is_empty())
}

/// Removes credentials, query strings, auth values and the current user name from `text`.
pub fn sanitize(text: &str) -> String {
    sanitize_for(text, current_user_name().as_deref())
}

pub fn sanitize_for(text: &str, user_name: Option<&str>) -> String {
    let text = url_regex().replace_all(text, |caps: &regex::Captures<'_>| {
        match url::Url::parse(&caps[0]) {
            Ok(mut parsed) => {
                let _ = parsed.set_username("");
                let _ = parsed.set_password(None);
                parsed.set_query(None);
                parsed.set_fragment(None);
                parsed.to_string()
            }
            Err(_) => "[URL redacted]".to_owned(),
        }
    });
    let text = bearer_regex().replace_all(&text, "Bearer [redacted]");
    let text = secret_regex().replace_all(&text, "${1}=[redacted]");
    match user_name.filter(|name| name.chars().count() > 1) {
        Some(name) => RegexBuilder::new(&regex::escape(name))
            .case_insensitive(true)
            .build()
            .map_or_else(
                |_| text.to_string(),
                |re| re.replace_all(&text, "[user]").into_owned(),
            ),
        None => text.into_owned(),
    }
}

static GLOBAL: OnceLock<Logger> = OnceLock::new();

/// The process-wide logger.
pub fn global() -> &'static Logger {
    GLOBAL.get_or_init(|| Logger::new(current_user_name()))
}

pub fn init(directory: &Path) {
    global().initialize(directory);
}

pub fn info(area: &str, message: &str) {
    global().info(area, message);
}

pub fn warning(area: &str, message: &str) {
    global().warning(area, message, None);
}

pub fn error(area: &str, message: &str, error: &dyn std::error::Error) {
    global().error(area, message, error);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_lose_credentials_query_and_fragment() {
        let out = sanitize_for(
            "GET https://user:pw@api.example.com/path/x?token=abc&y=1#frag failed",
            None,
        );
        assert_eq!(out, "GET https://api.example.com/path/x failed");
        assert_eq!(
            sanitize_for("see http://host.example", None),
            "see http://host.example/"
        );
    }

    #[test]
    fn unparseable_urls_are_redacted() {
        assert_eq!(sanitize_for("x https://[bad y", None), "x [URL redacted] y");
    }

    #[test]
    fn auth_values_are_redacted() {
        assert_eq!(
            sanitize_for("Authorization: Bearer abc.def-123 end", None),
            "Authorization=[redacted] [redacted] end"
        );
        assert_eq!(
            sanitize_for("sent Bearer abc123, then", None),
            "sent Bearer [redacted], then"
        );
        assert_eq!(
            sanitize_for(
                "password=hunter2; api_key: \"a b c\" token='x y' Secret : z",
                None
            ),
            "password=[redacted]; api_key=[redacted] token=[redacted] Secret=[redacted]"
        );
        assert_eq!(sanitize_for("API-KEY=1", None), "API-KEY=[redacted]");
        // Words that merely contain a keyword are not matched.
        assert_eq!(sanitize_for("tokens are fine", None), "tokens are fine");
    }

    #[test]
    fn user_name_is_replaced_case_insensitively() {
        assert_eq!(
            sanitize_for("C:\\Users\\Bob\\x and BOB", Some("bob")),
            "C:\\Users\\[user]\\x and [user]"
        );
        // One-character names are left alone.
        assert_eq!(sanitize_for("a b", Some("a")), "a b");
        assert_eq!(sanitize_for("a.b", Some("a.b")), "[user]");
    }

    fn logger_in(dir: &Path, limit: u64) -> Logger {
        let logger = Logger::with_limit(None, limit);
        logger.initialize(dir);
        logger
    }

    #[test]
    fn entries_have_the_documented_format_and_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let logger = logger_in(dir.path(), MAXIMUM_FILE_BYTES);
        logger.info("Game", "Launching x");
        let path = logger.file_path().unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let pattern = Regex::new(r"^launcher-\d{8}-\d{6}-\d+\.log$").unwrap();
        assert!(pattern.is_match(&name), "{name}");
        let text = fs::read_to_string(&path).unwrap();
        let line = Regex::new(
            r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{7}Z \[INFO\] \[Game\] Launching x\r?\n$",
        )
        .unwrap();
        assert!(line.is_match(&text), "{text:?}");
    }

    #[test]
    fn entries_before_the_file_wait_in_memory_and_are_written_once_it_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let logger = Logger::new(None);
        logger.info("Startup", "before");
        assert!(
            !logs.exists(),
            "nothing is written before the file is chosen"
        );
        logger.initialize(&logs);
        logger.info("Startup", "after");
        logger.initialize(&logs);
        let text = fs::read_to_string(logger.file_path().unwrap()).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.lines().next().unwrap().ends_with("before"));
        assert!(text.lines().nth(1).unwrap().ends_with("after"));
    }

    #[test]
    fn errors_append_their_chain() {
        let dir = tempfile::tempdir().unwrap();
        let logger = logger_in(dir.path(), MAXIMUM_FILE_BYTES);
        let error = std::io::Error::other("boom");
        logger.error("Game", "failed", &error);
        logger.warning("Game", "careful", None);
        let report = logger.recent_for_report();
        assert!(report.contains("[ERROR] [Game] failed"));
        assert!(report.contains("\nboom"));
        assert!(report.contains("[WARN] [Game] careful"));
    }

    #[test]
    fn long_entries_are_truncated() {
        let logger = Logger::new(None);
        logger.info("x", &"a".repeat(10_000));
        let report = logger.recent_for_report();
        assert!(report.ends_with(" [truncated]"));
        assert_eq!(report.chars().count(), MAXIMUM_ENTRY_CHARACTERS + 12);
    }

    #[test]
    fn ring_keeps_the_latest_400_entries() {
        let logger = Logger::new(None);
        assert_eq!(
            logger.recent_for_report(),
            "No launcher events recorded in this session."
        );
        for i in 0..450 {
            logger.info("t", &format!("entry-{i}"));
        }
        let report = logger.recent_for_report();
        assert_eq!(report.lines().count(), 400);
        assert!(!report.contains("entry-49 ") && !report.contains("entry-49\n"));
        assert!(report.contains("entry-449"));
    }

    #[test]
    fn report_is_capped_with_a_marker() {
        let logger = Logger::new(None);
        for _ in 0..30 {
            logger.info("t", &"x".repeat(4000));
        }
        let report = logger.recent_for_report();
        assert!(report.starts_with("[Earlier session entries omitted]\n"));
        assert_eq!(
            report.chars().count(),
            "[Earlier session entries omitted]\n".len() + MAXIMUM_REPORT_CHARACTERS
        );
    }

    #[test]
    fn file_rotates_to_previous_log() {
        let dir = tempfile::tempdir().unwrap();
        let logger = logger_in(dir.path(), 400);
        for i in 0..10 {
            logger.info("t", &format!("{i} {}", "y".repeat(60)));
        }
        let path = logger.file_path().unwrap();
        assert!(fs::metadata(&path).unwrap().len() <= 400 + 200);
        assert!(previous_path(&path).exists());
        assert!(
            previous_path(&path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(".previous.log")
        );
    }

    #[test]
    fn retention_keeps_only_launcher_logs_and_nine_old_ones() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..14 {
            fs::write(dir.path().join(format!("launcher-old-{i:02}.log")), "x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        fs::write(dir.path().join("notes.txt"), "keep me").unwrap();
        fs::write(dir.path().join("other.log"), "keep me too").unwrap();
        let _logger = logger_in(dir.path(), MAXIMUM_FILE_BYTES);
        let launcher_logs = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| is_launcher_log(&e.file_name().to_string_lossy()))
            .count();
        assert_eq!(launcher_logs, 9);
        assert!(dir.path().join("notes.txt").exists());
        assert!(dir.path().join("other.log").exists());
        // The newest old files survive.
        assert!(dir.path().join("launcher-old-13.log").exists());
        assert!(!dir.path().join("launcher-old-00.log").exists());
    }

    #[test]
    fn unusable_directory_falls_back_to_memory() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        fs::write(&blocker, "x").unwrap();
        let logger = Logger::new(None);
        logger.initialize(&blocker.join("logs"));
        assert!(logger.file_path().is_none());
        logger.info("t", "still recorded");
        let report = logger.recent_for_report();
        assert!(report.contains("File logging unavailable"));
        assert!(report.contains("still recorded"));
    }

    #[test]
    fn entries_are_sanitised_before_storage() {
        let logger = Logger::with_limit(Some("alice".into()), MAXIMUM_FILE_BYTES);
        logger.info("t", "open https://x.example/a?token=1 as Alice");
        let report = logger.recent_for_report();
        assert!(report.contains("https://x.example/a as [user]"));
        assert!(!report.contains("token=1"));
    }
}
