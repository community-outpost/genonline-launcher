//! Display resolutions (`DisplayResolutionService`): the native resolution
//! (the fallback for `-xres`/`-yres` when nothing is saved) and the supported list of the
//! Options > Display resolution select.

mod null;

pub use null::NullDisplay;

pub const FALLBACK: (i32, i32) = (1920, 1080);

pub trait Display {
    /// Returns the current mode of the primary display, or `FALLBACK` when the system reports none.
    fn native_resolution(&self) -> (i32, i32);

    /// The primary display's refresh rate in Hz, or 0 when the system reports none.
    fn refresh_rate(&self) -> u32;

    /// The modes of the primary display, through [`normalize_resolutions`].
    fn supported_resolutions(&self) -> Vec<(i32, i32)>;
}

/// The smallest resolution the game offers in its options.
pub const MIN_RESOLUTION: (i32, i32) = (800, 600);

fn large_enough((width, height): (i32, i32)) -> bool {
    width >= MIN_RESOLUTION.0 && height >= MIN_RESOLUTION.1
}

/// Keeps the distinct modes of at least [`MIN_RESOLUTION`], sorted descending, so the list holds only modes the game offers.
pub fn normalize_resolutions(modes: impl IntoIterator<Item = (i32, i32)>) -> Vec<(i32, i32)> {
    let mut list: Vec<(i32, i32)> = modes
        .into_iter()
        .filter(|&mode| large_enough(mode))
        .collect();
    list.sort_unstable_by(|a, b| b.cmp(a));
    list.dedup();
    list
}

/// The resolution the game can start with: `wanted` when the display offers it, the closest offered mode for another size, and the desktop resolution when nothing usable is wanted.
///
/// The desktop resolution always counts as offered, and an empty `supported` list (the enumeration failed) accepts any size of at least [`MIN_RESOLUTION`].
pub fn usable_resolution(
    wanted: Option<(i32, i32)>,
    supported: &[(i32, i32)],
    native: (i32, i32),
) -> (i32, i32) {
    let offered = |mode: (i32, i32)| {
        large_enough(mode) && (mode == native || supported.is_empty() || supported.contains(&mode))
    };
    if let Some(mode) = wanted.filter(|&mode| offered(mode)) {
        return mode;
    }
    // Ties go to the larger mode because the list is sorted descending.
    let closest = wanted
        .filter(|&mode| large_enough(mode))
        .and_then(|(w, h)| {
            supported
                .iter()
                .copied()
                .filter(|&mode| large_enough(mode))
                .min_by_key(|&(sw, sh)| (sw - w).abs() + (sh - h).abs())
        });
    match closest {
        Some(mode) => mode,
        None if large_enough(native) => native,
        None => supported.first().copied().unwrap_or(MIN_RESOLUTION),
    }
}

#[cfg(test)]
mod tests {
    use super::Display;
    use crate::platform::profile::{Active, Profile};

    #[test]
    fn native_resolution_is_positive() {
        let (w, h) = Active::display().native_resolution();
        assert!(w > 0 && h > 0);
    }

    #[test]
    fn supported_list_is_filtered_distinct_and_sorted_descending() {
        let list = super::normalize_resolutions([
            (1280, 720),
            (800, 600),
            (1920, 1080),
            (639, 1000),
            (1280, 720),
            (1920, 1200),
            (1024, 479),
            (1280, 1024),
            (640, 480),
        ]);
        assert_eq!(
            list,
            [
                (1920, 1200),
                (1920, 1080),
                (1280, 1024),
                (1280, 720),
                (800, 600)
            ]
        );
    }

    #[test]
    fn the_wanted_resolution_is_kept_only_when_the_game_can_use_it() {
        let supported = [
            (2560, 1440),
            (1920, 1080),
            (1600, 900),
            (1280, 720),
            (800, 600),
        ];
        let native = (2560, 1440);
        let fit = |wanted| super::usable_resolution(wanted, &supported, native);
        assert_eq!(fit(Some((1600, 900))), (1600, 900), "an offered mode stays");
        assert_eq!(
            fit(Some((1366, 768))),
            (1280, 720),
            "another size takes the closest mode"
        );
        assert_eq!(fit(Some((5120, 2880))), (2560, 1440));
        assert_eq!(
            fit(Some((640, 480))),
            native,
            "below 800x600 takes the desktop"
        );
        assert_eq!(fit(Some((1024, 400))), native);
        assert_eq!(fit(None), native, "nothing saved takes the desktop");
        // The desktop counts as offered even when the enumeration missed it.
        assert_eq!(
            super::usable_resolution(Some((3840, 2160)), &[(1920, 1080)], (3840, 2160)),
            (3840, 2160)
        );
        // A failed enumeration keeps any size the game can open.
        assert_eq!(
            super::usable_resolution(Some((1366, 768)), &[], native),
            (1366, 768)
        );
        assert_eq!(
            super::usable_resolution(Some((640, 480)), &[], native),
            native
        );
        // A desktop below the minimum falls back to the largest offered mode.
        assert_eq!(
            super::usable_resolution(None, &supported, (640, 480)),
            (2560, 1440)
        );
        assert_eq!(super::usable_resolution(None, &[], (640, 480)), (800, 600));
    }

    #[test]
    fn enumerating_the_display_never_panics_and_is_well_formed() {
        let list = Active::display().supported_resolutions();
        assert!(list.windows(2).all(|pair| pair[0] > pair[1]));
        assert!(list.iter().all(|&(w, h)| w >= 800 && h >= 600));
    }
}
