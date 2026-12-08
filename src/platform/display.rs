//! Display resolutions (`DisplayResolutionService`): the native resolution
//! (the fallback for `-xres`/`-yres` when nothing is saved) and the supported list of the
//! Options > Display resolution select.

pub const FALLBACK: (i32, i32) = (1920, 1080);

/// Returns the current mode of the primary display, or `FALLBACK` when Windows reports none.
#[cfg(windows)]
pub fn native_resolution() -> (i32, i32) {
    use windows_sys::Win32::Graphics::Gdi::{DEVMODEA, EnumDisplaySettingsA};
    const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
    // SAFETY: `mode` is zero-initialised plain data with `dmSize` set as the API requires, and
    // a null device name selects the primary display.
    unsafe {
        let mut mode: DEVMODEA = std::mem::zeroed();
        mode.dmSize = std::mem::size_of::<DEVMODEA>() as u16;
        if EnumDisplaySettingsA(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) != 0
            && mode.dmPelsWidth > 0
            && mode.dmPelsHeight > 0
        {
            return (mode.dmPelsWidth as i32, mode.dmPelsHeight as i32);
        }
    }
    FALLBACK
}

#[cfg(not(windows))]
pub fn native_resolution() -> (i32, i32) {
    FALLBACK
}

/// The primary display's refresh rate in Hz, or 0 when Windows reports none.
#[cfg(windows)]
pub fn refresh_rate() -> u32 {
    use windows_sys::Win32::Graphics::Gdi::{DEVMODEA, EnumDisplaySettingsA};
    const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
    // SAFETY: `mode` is zero-initialised plain data with `dmSize` set as the API requires, and
    // a null device name selects the primary display.
    unsafe {
        let mut mode: DEVMODEA = std::mem::zeroed();
        mode.dmSize = std::mem::size_of::<DEVMODEA>() as u16;
        if EnumDisplaySettingsA(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) != 0 {
            return mode.dmDisplayFrequency;
        }
    }
    0
}

#[cfg(not(windows))]
pub fn refresh_rate() -> u32 {
    0
}

/// Keeps the distinct modes of at least 640x480, sorted descending, to match `GetSupportedResolutions`.
pub fn normalize_resolutions(modes: impl IntoIterator<Item = (i32, i32)>) -> Vec<(i32, i32)> {
    let mut list: Vec<(i32, i32)> = modes
        .into_iter()
        .filter(|&(w, h)| w >= 640 && h >= 480)
        .collect();
    list.sort_unstable_by(|a, b| b.cmp(a));
    list.dedup();
    list
}

#[cfg(windows)]
pub fn supported_resolutions() -> Vec<(i32, i32)> {
    use windows_sys::Win32::Graphics::Gdi::{DEVMODEA, EnumDisplaySettingsA};
    let mut modes = Vec::new();
    // SAFETY: `mode` is zero-initialised plain data with `dmSize` set as the API requires, and
    // a null device name selects the primary display.
    unsafe {
        let mut mode: DEVMODEA = std::mem::zeroed();
        mode.dmSize = std::mem::size_of::<DEVMODEA>() as u16;
        let mut index = 0;
        while EnumDisplaySettingsA(std::ptr::null(), index, &mut mode) != 0 {
            modes.push((mode.dmPelsWidth as i32, mode.dmPelsHeight as i32));
            index += 1;
        }
    }
    normalize_resolutions(modes)
}

#[cfg(not(windows))]
pub fn supported_resolutions() -> Vec<(i32, i32)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_resolution_is_positive() {
        let (w, h) = super::native_resolution();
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
                (800, 600),
                (640, 480)
            ]
        );
    }

    #[test]
    fn enumerating_the_display_never_panics_and_is_well_formed() {
        let list = super::supported_resolutions();
        assert!(list.windows(2).all(|pair| pair[0] > pair[1]));
        assert!(list.iter().all(|&(w, h)| w >= 640 && h >= 480));
    }
}
