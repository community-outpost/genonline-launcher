//! The window of the patch packer: the same `pack` function as the command line, run on a worker
//! thread. The last-used fields are remembered in `%LOCALAPPDATA%\GeneralsOnline\patch-pack.json`
//! (override: `PATCH_PACK_STATE`), a file of its own, never one of the launcher's data files.

use generals_online_prototype::{
    config::UpdaterSettings,
    updater::pack::{PackRequest, pack},
};
use serde::{Deserialize, Serialize};
use slint::ComponentHandle;
use std::{env, fs, path::PathBuf, process::Command};

slint::slint! {
    import { Button, CheckBox, LineEdit, Palette, TextEdit } from "std-widgets.slint";

    component Field inherits HorizontalLayout {
        in property <string> label;
        in property <string> placeholder;
        in property <bool> browse;
        in property <bool> enabled: true;
        in-out property <string> value;
        callback browse-clicked();
        spacing: 8px;
        Text { text: root.label; width: 96px; vertical-alignment: center; }
        LineEdit {
            text <=> root.value;
            placeholder-text: root.placeholder;
            enabled: root.enabled;
        }
        if root.browse: Button {
            text: "Browse...";
            enabled: root.enabled;
            clicked => { root.browse-clicked(); }
        }
    }

    export component PatchWindow inherits Window {
        title: "Generals Online patch packer";
        preferred-width: 560px;
        preferred-height: 560px;
        min-width: 480px;

        in-out property <string> input;
        in-out property <string> version;
        in-out property <string> url-base;
        in-out property <string> name;
        in-out property <string> notes;
        in-out property <string> output;
        in property <bool> busy;
        in property <bool> packed;
        in property <string> result;
        callback browse-input();
        callback browse-output();
        callback pack();
        callback open-output();

        init => { Palette.color-scheme = ColorScheme.dark; }

        VerticalLayout {
            padding: 12px;
            spacing: 8px;
            Field {
                label: "Input folder"; browse: true; enabled: !root.busy;
                value <=> root.input;
                browse-clicked => { root.browse-input(); }
            }
            Field { label: "Version"; placeholder: "e.g. 250101"; enabled: !root.busy; value <=> root.version; }
            Field {
                label: "URL base"; enabled: !root.busy; value <=> root.url-base;
                placeholder: "https://... (default: the first content base)";
            }
            Field {
                label: "Zip name"; enabled: !root.busy; value <=> root.name;
                placeholder: "optional, default GeneralsOnline_portable_<version>.zip";
            }
            HorizontalLayout {
                spacing: 8px;
                Text { text: "Release notes"; width: 96px; vertical-alignment: top; }
                TextEdit {
                    text <=> root.notes;
                    height: 64px;
                    placeholder-text: "optional: an https link to the patch notes";
                    enabled: !root.busy;
                }
            }
            Field {
                label: "Output folder"; browse: true; enabled: !root.busy;
                value <=> root.output;
                browse-clicked => { root.browse-output(); }
            }
            HorizontalLayout {
                spacing: 8px;
                alignment: end;
                Button {
                    text: "Open output folder";
                    enabled: root.packed && !root.busy;
                    clicked => { root.open-output(); }
                }
                Button {
                    text: root.busy ? "Packing..." : "Pack";
                    primary: true;
                    enabled: !root.busy;
                    clicked => { root.pack(); }
                }
            }
            TextEdit {
                text: root.result;
                read-only: true;
                wrap: no-wrap;
                vertical-stretch: 1;
                min-height: 120px;
            }
        }
    }
}

/// The remembered fields.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Remembered {
    input: String,
    version: String,
    url_base: String,
    name: String,
    notes: String,
    output: String,
}

fn state_path() -> Option<PathBuf> {
    if let Some(path) = env::var_os("PATCH_PACK_STATE") {
        return Some(path.into());
    }
    let local = env::var_os("LOCALAPPDATA")?;
    Some(
        PathBuf::from(local)
            .join("GeneralsOnline")
            .join("patch-pack.json"),
    )
}

fn load() -> Remembered {
    let read = || fs::read(state_path()?).ok();
    read()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Best effort: a missing state file only means empty fields next time.
fn save(state: &Remembered) {
    let Some(path) = state_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(state) {
        let _ = fs::write(path, json);
    }
}

fn read(window: &PatchWindow) -> Remembered {
    Remembered {
        input: window.get_input().to_string(),
        version: window.get_version().to_string(),
        url_base: window.get_url_base().to_string(),
        name: window.get_name().to_string(),
        notes: window.get_notes().to_string(),
        output: window.get_output().to_string(),
    }
}

/// Empty text is "not given".
fn optional(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn request(fields: &Remembered) -> PackRequest {
    PackRequest {
        input: fields.input.trim().into(),
        version: fields.version.clone(),
        url_base: optional(&fields.url_base),
        notes: optional(&fields.notes),
        name: optional(&fields.name),
        out: fields.output.trim().into(),
    }
}

/// Runs the native folder picker and puts the answer in a field.
fn browse(window: &slint::Weak<PatchWindow>, set: fn(&PatchWindow, slint::SharedString)) {
    if let (Some(window), Some(dir)) = (window.upgrade(), rfd::FileDialog::new().pick_folder()) {
        set(&window, dir.display().to_string().into());
    }
}

pub fn run() -> Result<(), slint::PlatformError> {
    let window = PatchWindow::new()?;
    let saved = load();
    window.set_input(saved.input.into());
    window.set_version(saved.version.into());
    window.set_url_base(saved.url_base.into());
    window.set_name(saved.name.into());
    window.set_notes(saved.notes.into());
    window.set_output(saved.output.into());

    let weak = window.as_weak();
    window.on_browse_input(move || browse(&weak, PatchWindow::set_input));
    let weak = window.as_weak();
    window.on_browse_output(move || browse(&weak, PatchWindow::set_output));

    let weak = window.as_weak();
    window.on_open_output(move || {
        if let Some(window) = weak.upgrade() {
            let folder = PathBuf::from(window.get_output().to_string());
            if folder.is_dir() {
                let _ = Command::new("explorer.exe").arg(folder).spawn();
            }
        }
    });

    let weak = window.as_weak();
    window.on_pack(move || {
        let Some(window) = weak.upgrade() else { return };
        let fields = read(&window);
        save(&fields);
        window.set_busy(true);
        window.set_packed(false);
        window.set_result("Packing...".into());
        let request = request(&fields);
        let weak = weak.clone();
        std::thread::spawn(move || {
            let outcome = UpdaterSettings::load_validated()
                .map_err(|e| format!("updater settings: {e}"))
                .and_then(|settings| pack(&request, &settings));
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = weak.upgrade() else { return };
                window.set_busy(false);
                match outcome {
                    Ok(report) => {
                        window.set_packed(true);
                        window.set_result(report.summary().into());
                    }
                    Err(message) => window.set_result(format!("error: {message}").into()),
                }
            });
        });
    });

    window.run()?;
    save(&read(&window));
    Ok(())
}
