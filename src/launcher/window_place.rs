//! Where the launcher window was last, kept as `window` in `settings.launcher.json`
//! and brought back inside a visible screen at the next start.

use crate::{
    platform::fsutil,
    settings::json::{WINDOW_KEY, pretty},
};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

/// The window's outer rectangle in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The work area of one screen (the screen without the taskbar), in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

const LIMIT: u64 = 256 * 1024;

/// The saved place, or `None` when there is none or it cannot be read.
pub fn load(path: &Path) -> Option<WindowPlace> {
    let bytes = fsutil::read_limited(path, LIMIT).ok()?;
    let mut file: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let place: WindowPlace = serde_json::from_value(file.get_mut(WINDOW_KEY)?.take()).ok()?;
    (place.width > 0 && place.height > 0).then_some(place)
}

/// Saves `place` and keeps every other key. Before the launcher may write to its data folder the
/// file does not exist, and nothing is written.
pub fn save(path: &Path, place: WindowPlace) -> io::Result<()> {
    let bytes = match fsutil::read_limited(path, LIMIT) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut file: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let object = file
        .as_object_mut()
        .ok_or_else(|| io::Error::other("settings.launcher.json is not an object"))?;
    object.insert(
        WINDOW_KEY.to_owned(),
        serde_json::to_value(place).map_err(io::Error::other)?,
    );
    fsutil::atomic_write(path, pretty(&file).as_bytes())
}

fn overlap(place: WindowPlace, area: Area) -> i64 {
    let span = |a: i32, a_len: u32, b: i32, b_len: u32| {
        let start = i64::from(a).max(i64::from(b));
        let end = (i64::from(a) + i64::from(a_len)).min(i64::from(b) + i64::from(b_len));
        (end - start).max(0)
    };
    span(place.x, place.width, area.x, area.width)
        * span(place.y, place.height, area.y, area.height)
}

/// Moves `at` by as little as takes so a window of `size` lies inside `area`, and to the area's
/// top left corner when the window is larger than the area.
fn clamp(at: (i32, i32), size: (u32, u32), area: Area) -> (i32, i32) {
    let axis = |at: i32, size: u32, origin: i32, length: u32| {
        let far = i64::from(origin) + i64::from(length) - i64::from(size);
        // Between `origin` and `at`, so it stays an i32.
        i64::from(at).min(far).max(i64::from(origin)) as i32
    };
    (
        axis(at.0, size.0, area.x, area.width),
        axis(at.1, size.1, area.y, area.height),
    )
}

/// Where the window opens: on the screen that shows most of the saved place and kept inside its
/// work area, or centred on the primary screen when no screen shows any of it.
pub fn restore(saved: WindowPlace, areas: &[Area], primary: Area) -> (i32, i32) {
    let size = (saved.width, saved.height);
    let best = areas
        .iter()
        .map(|area| (overlap(saved, *area), *area))
        .filter(|(shown, _)| *shown > 0)
        .max_by_key(|(shown, _)| *shown);
    match best {
        Some((_, area)) => clamp((saved.x, saved.y), size, area),
        None => {
            let centre = |origin: i32, length: u32, size: u32| {
                (i64::from(origin) + (i64::from(length) - i64::from(size)) / 2) as i32
            };
            clamp(
                (
                    centre(primary.x, primary.width, size.0),
                    centre(primary.y, primary.height, size.1),
                ),
                size,
                primary,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const LEFT: Area = Area {
        x: 0,
        y: 0,
        width: 1920,
        height: 1040,
    };
    const RIGHT: Area = Area {
        x: 1920,
        y: 0,
        width: 2560,
        height: 1400,
    };

    fn at(x: i32, y: i32) -> WindowPlace {
        WindowPlace {
            x,
            y,
            width: 1344,
            height: 840,
        }
    }

    #[test]
    fn a_place_inside_a_screen_is_kept() {
        assert_eq!(restore(at(100, 50), &[LEFT, RIGHT], LEFT), (100, 50));
        assert_eq!(restore(at(2200, 300), &[LEFT, RIGHT], LEFT), (2200, 300));
    }

    #[test]
    fn a_place_across_two_screens_goes_onto_the_one_showing_most_of_it() {
        // 1000 px on the right screen, 344 px on the left one.
        assert_eq!(restore(at(1576, 100), &[LEFT, RIGHT], LEFT), (1920, 100));
        // 1144 px on the left screen.
        assert_eq!(restore(at(776, 100), &[LEFT, RIGHT], LEFT), (576, 100));
    }

    #[test]
    fn a_place_under_the_taskbar_or_past_an_edge_is_pulled_back_in() {
        assert_eq!(restore(at(100, 600), &[LEFT], LEFT), (100, 200));
        assert_eq!(restore(at(-300, -20), &[LEFT], LEFT), (0, 0));
    }

    #[test]
    fn a_removed_screen_opens_the_window_centred_on_the_primary_screen() {
        assert_eq!(restore(at(2200, 300), &[LEFT], LEFT), (288, 100));
        assert_eq!(
            restore(at(-32000, -32000), &[LEFT, RIGHT], LEFT),
            (288, 100)
        );
    }

    #[test]
    fn a_window_larger_than_the_screen_opens_at_its_corner() {
        let small = Area {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        };
        assert_eq!(restore(at(50, 50), &[small], small), (0, 0));
        assert_eq!(restore(at(5000, 50), &[small], small), (0, 0));
    }

    #[test]
    fn the_place_round_trips_and_keeps_the_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.launcher.json");
        fs::write(
            &path,
            r#"{"ui":{"schema":1,"language":"English"},"auto_update":false}"#,
        )
        .unwrap();
        save(&path, at(10, 20)).unwrap();
        assert_eq!(load(&path), Some(at(10, 20)));
        let file: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(file["ui"]["language"], "English");
        assert_eq!(file["auto_update"], false);
    }

    #[test]
    fn a_settings_save_keeps_the_place_written_after_its_copy_was_read() {
        use crate::settings::json::LauncherSettingsFile;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.launcher.json");
        fs::write(&path, "{}").unwrap();
        let settings = LauncherSettingsFile::load_or_create(&path).unwrap();
        save(&path, at(10, 20)).unwrap();
        settings.save(&path).unwrap();
        assert_eq!(load(&path), Some(at(10, 20)));
    }

    #[test]
    fn nothing_is_written_before_the_settings_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.launcher.json");
        save(&path, at(10, 20)).unwrap();
        assert!(!path.exists());
        assert_eq!(load(&path), None);
    }

    #[test]
    fn a_damaged_or_empty_place_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.launcher.json");
        fs::write(&path, r#"{"window":{"x":"left"}}"#).unwrap();
        assert_eq!(load(&path), None);
        fs::write(&path, r#"{"window":{"x":1,"y":2,"width":0,"height":5}}"#).unwrap();
        assert_eq!(load(&path), None);
    }
}
