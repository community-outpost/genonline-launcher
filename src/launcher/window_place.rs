//! Where the launcher window was last, kept as `window` in `settings.launcher.json`
//! and brought back inside a visible screen at the next start.

use crate::{
    platform::fsutil,
    settings::json::{VIEWS_KEY, WINDOW_KEY, pretty},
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

/// Saves `place` and keeps every other key.
pub fn save(path: &Path, place: WindowPlace) -> io::Result<()> {
    save_key(path, WINDOW_KEY, place)
}

/// Each page's list or thumbnail view, kept as `views` beside the window place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Views {
    pub replays_grid: bool,
    pub maps_grid: bool,
    pub catalog_grid: bool,
    pub installed_grid: bool,
}

impl Default for Views {
    fn default() -> Self {
        Self {
            replays_grid: false,
            maps_grid: true,
            catalog_grid: true,
            installed_grid: false,
        }
    }
}

/// The saved views, or the defaults when there are none or they cannot be read.
pub fn load_views(path: &Path) -> Views {
    fsutil::read_limited(path, LIMIT)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|mut file| serde_json::from_value(file.get_mut(VIEWS_KEY)?.take()).ok())
        .unwrap_or_default()
}

pub fn save_views(path: &Path, views: Views) -> io::Result<()> {
    save_key(path, VIEWS_KEY, views)
}

/// Writes `value` as `key` and keeps every other key. Before the launcher may write to its data
/// folder the file does not exist, and nothing is written.
fn save_key(path: &Path, key: &str, value: impl Serialize) -> io::Result<()> {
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
        key.to_owned(),
        serde_json::to_value(value).map_err(io::Error::other)?,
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

/// The size the window opens at, in physical pixels: the saved size, or the first time two
/// thirds of the work area's width (at most three quarters of its height) at 16:9, and at most
/// 1600 x 900 at the drawing scale, since a wide screen would otherwise open a window the software
/// renderer has to fill. Never under `min` (the design size at the drawing scale) and never larger
/// than the work area. A saved size no larger than `min` is the fixed size of the launchers before
/// the window resized, so it opens at the first-time size instead.
pub fn start_size(saved: Option<WindowPlace>, area: Area, min: (u32, u32)) -> (u32, u32) {
    let (width, height) = match saved {
        Some(saved) if saved.width > min.0 || saved.height > min.1 => (saved.width, saved.height),
        _ => {
            let width = (area.width * 2 / 3)
                .min(area.height * 3 / 4 * 16 / 9)
                .min(min.0 * 25 / 16);
            (width, width * 9 / 16)
        }
    };
    (
        width.min(area.width).max(min.0),
        height.min(area.height).max(min.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// The first start opens at two thirds of the screen's width at 16:9; a saved size comes back;
    /// both stay between the design size and the work area.
    #[test]
    fn the_window_opens_at_two_thirds_of_the_screen_or_its_saved_size() {
        let full_hd = Area {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        };
        let min = (1024, 576);
        assert_eq!(start_size(None, full_hd, min), (1280, 720));
        let laptop = Area {
            width: 1366,
            height: 728,
            ..full_hd
        };
        assert_eq!(
            start_size(None, laptop, min),
            (1024, 576),
            "the design size"
        );
        let saved = |width, height| {
            Some(WindowPlace {
                x: 10,
                y: 10,
                width,
                height,
            })
        };
        assert_eq!(start_size(saved(1600, 900), full_hd, min), (1600, 900));
        // An ultrawide 5120 x 2160 screen and a 4K one at 150%, whose design size is 1536 x 864.
        let ultrawide = Area {
            width: 5120,
            height: 2120,
            ..full_hd
        };
        assert_eq!(start_size(None, ultrawide, min), (1600, 900));
        let uhd = Area {
            width: 3840,
            height: 2100,
            ..full_hd
        };
        assert_eq!(start_size(None, uhd, (1536, 864)), (2400, 1350));
        assert_eq!(
            start_size(saved(1024, 576), full_hd, min),
            (1280, 720),
            "the fixed size of older launchers"
        );
        assert_eq!(start_size(saved(800, 400), full_hd, min), (1280, 720));
        assert_eq!(start_size(saved(1100, 500), full_hd, min), (1100, 576));
        assert_eq!(start_size(saved(2560, 1400), full_hd, min), (1920, 1040));
    }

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
    fn the_views_round_trip_and_survive_a_settings_save() {
        use crate::settings::json::LauncherSettingsFile;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.launcher.json");
        fs::write(&path, r#"{"views":{"maps_grid":false}}"#).unwrap();
        let older = load_views(&path);
        assert!(
            !older.maps_grid && older.catalog_grid,
            "missing views keep their default"
        );
        let settings = LauncherSettingsFile::load_or_create(&path).unwrap();
        let views = Views {
            replays_grid: true,
            ..Views::default()
        };
        save_views(&path, views).unwrap();
        save(&path, at(10, 20)).unwrap();
        settings.save(&path).unwrap();
        assert_eq!(load_views(&path), views);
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
