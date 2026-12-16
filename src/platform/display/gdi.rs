//! The display settings of GDI.

use crate::platform::display::{Display, FALLBACK, normalize_resolutions};

pub struct GdiDisplay;

impl Display for GdiDisplay {
    /// Returns the current mode of the primary display, or `FALLBACK` when Windows reports none.
    fn native_resolution(&self) -> (i32, i32) {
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

    /// The primary display's refresh rate in Hz, or 0 when Windows reports none.
    fn refresh_rate(&self) -> u32 {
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

    fn supported_resolutions(&self) -> Vec<(i32, i32)> {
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
}
