use super::ui_state::UI_STATE_LIMIT;
use crate::platform::fsutil;
use std::{io, path::Path};

/// The version of the License Agreement this launcher shows (`resources/legal/EULA.md`).
pub const AGREEMENT_VERSION: &str = "1.0";

/// The License Agreement as plain text, without the draft banner, markdown marks or review notes.
pub fn agreement_text() -> String {
    plain_text(include_str!("../../../resources/legal/EULA.md"))
}

fn plain_text(markdown: &str) -> String {
    let mut out = String::new();
    for line in markdown.lines() {
        if line.starts_with("## Notes for review") {
            break;
        }
        if line.starts_with('>') || line.trim() == "---" {
            continue;
        }
        let line = line.replace(['*', '`'], "");
        let text = if let Some(title) = line.strip_prefix("# ") {
            title.to_uppercase()
        } else if let Some(heading) = line.strip_prefix("## ") {
            if !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            heading.to_owned()
        } else if let Some(item) = line.strip_prefix("- ") {
            format!("\u{2022} {item}")
        } else {
            line
        };
        if text.trim().is_empty() && out.ends_with("\n\n") {
            continue;
        }
        out.push_str(&text);
        out.push('\n');
    }
    out.trim().to_owned()
}

/// Records the acceptance under `agreement` in `settings.launcher.json`, keeping every other key.
pub fn record_agreement(path: &Path) -> io::Result<()> {
    let mut file = match fsutil::read_limited(path, UI_STATE_LIMIT) {
        Ok(bytes) => {
            serde_json::from_slice::<serde_json::Value>(&bytes).map_err(io::Error::other)?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e),
    };
    let object = file
        .as_object_mut()
        .ok_or_else(|| io::Error::other("settings.launcher.json is not an object"))?;
    object.insert(
        "agreement".to_owned(),
        serde_json::json!({
            "version": AGREEMENT_VERSION,
            "accepted_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        }),
    );
    let json = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &json)
}

#[cfg(test)]
mod tests {
    use crate::launcher::app_state::{AGREEMENT_VERSION, agreement_text, record_agreement};
    use std::fs;

    #[test]
    fn the_agreement_text_is_plain_and_complete() {
        let text = agreement_text();
        assert!(text.starts_with("GENERALS ONLINE LICENSE AGREEMENT"));
        assert!(text.contains("1. It is open source"));
        assert!(text.contains("Epic Online Services and Easy Anti-Cheat are provided \"as is\""));
        for bad in ["**", "DRAFT", "Notes for review", "```", "\n\n\n"] {
            assert!(!text.contains(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_acceptance_is_recorded_next_to_the_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.launcher.json");
        fs::write(&path, r#"{"windowed": true, "ui": {"language": "x"}}"#).unwrap();
        record_agreement(&path).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["agreement"]["version"], AGREEMENT_VERSION);
        assert!(
            saved["agreement"]["accepted_at"]
                .as_str()
                .unwrap()
                .ends_with('Z')
        );
        assert_eq!(saved["windowed"], true);
        assert_eq!(saved["ui"]["language"], "x");
    }
}
