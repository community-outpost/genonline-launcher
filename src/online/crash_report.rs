//! Reports launcher panics to the Generals Online GlitchTip project.
//!
//! The crash report switch (`send_crash_reports` of launcher.json) decides: off, or no
//! launcher.json yet, sends nothing. A report holds the panic message, its source location,
//! the stack of the launcher's own code, the launcher version, the Windows edition, version and
//! build, and the environment `live`. The
//! user name, folder names, the host name and the IP address are left out. The event id of a
//! sent report goes to the launcher log so staff can find the report from a player's log.

use std::panic::PanicHookInfo;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use regex::Regex;
use sentry::protocol::{Context, Event, OsContext, Uuid};
use sentry::{Client, ClientOptions, TransportFactory};

use crate::platform::log;
use crate::platform::registry::{self, Hive, View};
use crate::settings::json::LauncherSettingsFile;

/// A public client key: it only allows sending events to this project.
const DSN: &str = "https://05365bb2080a4239b9e0383d95f41ae3@errors.generals.online/2";
pub const ENVIRONMENT: &str = "live";
const AREA: &str = "Crash report";
/// The panic hook waits this long for the report, as the process ends right after it.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(3);

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Follows the crash report switch for the rest of this process.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// A missing file or key, as an older launcher leaves it, means off, because reports go out only after the player chose them.
pub fn enabled_in(launcher_json: &Path) -> bool {
    std::fs::read_to_string(launcher_json)
        .ok()
        .and_then(|text| LauncherSettingsFile::parse(&text).ok())
        .is_some_and(|file| file.crash_reports_chosen())
}

/// `transport` replaces the HTTPS transport in tests.
fn options(transport: Option<Arc<dyn TransportFactory>>) -> ClientOptions {
    let mut options = ClientOptions::default();
    options.dsn = DSN.parse().ok();
    options.release = Some(format!("genonline-launcher@{}", env!("CARGO_PKG_VERSION")).into());
    options.environment = Some(ENVIRONMENT.into());
    // The panic integration would install a second panic hook beside the launcher's.
    options.default_integrations = false;
    options.send_default_pii = false;
    options.transport = transport;
    options.before_send = Some(Arc::new(|event| {
        Some(scrub(event, log::current_user_name().as_deref()))
    }));
    sentry::apply_defaults(options)
}

pub fn report_panic(info: &PanicHookInfo<'_>) {
    let mut event =
        sentry::integrations::panic::PanicIntegration::new().event_from_panic_info(info);
    if let Some(location) = info.location() {
        event.tags.insert(
            "location".into(),
            format!("{}:{}", location.file(), location.line()),
        );
    }
    let read = |value| {
        registry::read_string(
            Hive::LocalMachine,
            View::Registry64,
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            value,
        )
    };
    if let Some(os) = os_context(
        read("ProductName"),
        read("DisplayVersion"),
        read("CurrentBuild"),
    ) {
        event
            .contexts
            .insert("os".into(), Context::Os(Box::new(os)));
    }
    let client = || {
        static CLIENT: OnceLock<Client> = OnceLock::new();
        CLIENT
            .get_or_init(|| {
                crate::platform::tls::ensure_provider();
                Client::with_options(options(None))
            })
            .clone()
    };
    if let Some(id) = send(ENABLED.load(Ordering::Relaxed), client, event) {
        log::global().write(
            log::Level::Error,
            AREA,
            &format!("Crash report sent, event id {}", id.simple()),
            None,
        );
    }
}

/// The Windows edition, feature update and build, as `CurrentVersion` of the registry names them.
fn os_context(
    product: Option<String>,
    display: Option<String>,
    build: Option<String>,
) -> Option<OsContext> {
    if product.is_none() && display.is_none() && build.is_none() {
        return None;
    }
    Some(OsContext {
        name: Some(product.unwrap_or_else(|| "Windows".into())),
        version: display,
        build,
        ..Default::default()
    })
}

/// Sends nothing and builds no client while the switch is off.
fn send(enabled: bool, client: impl FnOnce() -> Client, event: Event<'static>) -> Option<Uuid> {
    if !enabled {
        return None;
    }
    let client = client();
    let id = client.capture_event(event, None);
    client.flush(Some(FLUSH_TIMEOUT));
    (!id.is_nil()).then_some(id)
}

/// Removes the user name, folder names, the host and the user from `event`, and a path keeps only its last part.
fn scrub(mut event: Event<'static>, user_name: Option<&str>) -> Event<'static> {
    let clean = |text: &str| strip_paths(&log::sanitize_for(text, user_name));
    event.server_name = None;
    event.user = None;
    if let Some(message) = event.message.as_mut() {
        *message = clean(message);
    }
    for tag in event.tags.values_mut() {
        *tag = clean(tag);
    }
    for exception in event.exception.values.iter_mut() {
        if let Some(value) = exception.value.as_mut() {
            *value = clean(value);
        }
        for frame in exception
            .stacktrace
            .iter_mut()
            .flat_map(|stack| stack.frames.iter_mut())
        {
            frame.abs_path = None;
            if let Some(file) = frame.filename.as_mut() {
                *file = clean(file);
            }
        }
    }
    event
}

/// A folder may hold spaces but not a colon or a trailing space, which Windows strips, so a path ends before the text that follows it.
fn strip_paths(text: &str) -> String {
    static PATH: OnceLock<Regex> = OnceLock::new();
    PATH.get_or_init(|| {
        Regex::new(concat!(
            r#"(?i)(?:\b[a-z]:|\\\\[^\\\s"'<>|]+|/(?:home|users|root))[\\/]"#,
            r#"(?:[^\\/:*?"<>|\r\n\t]*[^\\/:*?"<>|\s][\\/])*[^\s"'<>|]*"#,
        ))
        .expect("valid path pattern")
    })
    .replace_all(text, |caps: &regex::Captures<'_>| {
        let path = caps[0].trim_end_matches(['\\', '/']);
        path.rsplit(['\\', '/']).next().unwrap_or("").to_owned()
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_os_context_names_the_windows_version_and_build() {
        let os = super::os_context(
            Some("Windows 10 Pro".into()),
            Some("22H2".into()),
            Some("19045".into()),
        )
        .unwrap();
        assert_eq!(os.name.as_deref(), Some("Windows 10 Pro"));
        assert_eq!(os.version.as_deref(), Some("22H2"));
        assert_eq!(os.build.as_deref(), Some("19045"));
        assert!(super::os_context(None, None, None).is_none());
        assert_eq!(
            super::os_context(None, None, Some("7601".into()))
                .unwrap()
                .name
                .as_deref(),
            Some("Windows")
        );
    }

    use super::*;
    use sentry::protocol::{Exception, Frame, Stacktrace};
    use sentry::{Envelope, Transport};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<Envelope>>);

    impl Transport for Recorder {
        fn send_envelope(&self, envelope: Envelope) {
            self.0.lock().unwrap().push(envelope);
        }
    }

    fn client(recorder: &Arc<Recorder>) -> Client {
        let recorder = recorder.clone();
        let factory = move |_: &ClientOptions| recorder.clone() as Arc<dyn Transport>;
        Client::with_options(options(Some(Arc::new(factory))))
    }

    fn panic_event(value: &str) -> Event<'static> {
        Event {
            exception: vec![Exception {
                ty: "panic".into(),
                value: Some(value.into()),
                stacktrace: Some(Stacktrace {
                    frames: vec![Frame {
                        filename: Some(r"C:\Users\Bob\src\main.rs".into()),
                        abs_path: Some(r"C:\Users\Bob\src\main.rs".into()),
                        ..Frame::default()
                    }],
                    ..Stacktrace::default()
                }),
                ..Exception::default()
            }]
            .into(),
            server_name: Some("BOBS-PC".into()),
            ..Event::default()
        }
    }

    #[test]
    fn reports_go_to_the_generals_online_project_as_live() {
        let options = options(None);
        let dsn = options.dsn.as_ref().unwrap();
        assert_eq!(dsn.host(), "errors.generals.online");
        assert_eq!(dsn.project_id().to_string(), "2");
        assert_eq!(dsn.scheme().to_string(), "https");
        assert_eq!(options.environment.as_deref(), Some("live"));
        assert!(!options.send_default_pii);
        assert!(options.integrations.is_empty());
    }

    #[test]
    fn a_sent_report_is_live_and_holds_no_user_name_or_folder() {
        let recorder = Arc::new(Recorder::default());
        let user = log::current_user_name().unwrap_or_else(|| "Bob".into());
        let id = send(
            true,
            || client(&recorder),
            panic_event(&format!(
                r"cannot read C:\Users\{user}\AppData\Local\genonline\launcher.json: denied"
            )),
        );
        assert!(id.is_some());
        let sent = recorder.0.lock().unwrap();
        assert_eq!(sent.len(), 1);
        let event = sent[0].event().unwrap();
        assert_eq!(event.environment.as_deref(), Some("live"));
        assert!(
            event
                .release
                .as_deref()
                .unwrap()
                .starts_with("genonline-launcher@")
        );
        assert_eq!(event.server_name, None);
        let exception = &event.exception.values[0];
        assert_eq!(
            exception.value.as_deref(),
            Some("cannot read launcher.json: denied")
        );
        let frame = &exception.stacktrace.as_ref().unwrap().frames[0];
        assert_eq!(frame.abs_path, None);
        assert_eq!(frame.filename.as_deref(), Some("main.rs"));
    }

    #[test]
    fn scrub_replaces_the_user_name_and_keeps_only_the_last_part_of_a_path() {
        let mut event = panic_event(r"bob failed at \\server\share\Bob\x.dat and /home/bob/y.txt");
        event.tags.insert(
            "location".into(),
            r"K:\cargo\registry\src\zip\lib.rs:12".into(),
        );
        let event = scrub(event, Some("Bob"));
        assert_eq!(
            event.exception.values[0].value.as_deref(),
            Some("[user] failed at x.dat and y.txt")
        );
        assert_eq!(event.tags["location"], "lib.rs:12");
        assert_eq!(strip_paths(r"src\main.rs:3"), r"src\main.rs:3");
    }

    #[test]
    fn scrub_removes_folder_names_that_hold_spaces() {
        let event = scrub(
            panic_event(
                r"cannot read C:\Users\Alice Smith\AppData\Local\genonline\launcher.json: denied",
            ),
            Some("admin"),
        );
        assert_eq!(
            event.exception.values[0].value.as_deref(),
            Some("cannot read launcher.json: denied")
        );
        assert_eq!(
            strip_paths(
                r"open C:\Users\bob\OneDrive - Contoso Ltd\Documents\x.ini and D:\a b\y.ini"
            ),
            "open x.ini and y.ini"
        );
        assert_eq!(
            strip_paths(r"at \\server\share\x.dat and /home/bob smith/y.txt"),
            "at x.dat and y.txt"
        );
    }

    #[test]
    fn the_switch_is_read_from_launcher_json_and_is_off_until_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launcher.json");
        assert!(!enabled_in(&path));
        std::fs::write(&path, r#"{"send_crash_reports":false}"#).unwrap();
        assert!(!enabled_in(&path));
        std::fs::write(&path, "{}").unwrap();
        assert!(!enabled_in(&path));
        std::fs::write(&path, r#"{"send_crash_reports":true}"#).unwrap();
        assert!(enabled_in(&path));
    }

    #[test]
    fn nothing_is_reported_while_the_switch_is_off() {
        let recorder = Arc::new(Recorder::default());
        assert_eq!(send(false, || client(&recorder), panic_event("off")), None);
        assert!(recorder.0.lock().unwrap().is_empty());
    }
}
