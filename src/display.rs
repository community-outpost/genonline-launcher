//! Native display resolution (`DisplayResolutionService.GetNativeResolution`), the fallback for
//! the `-xres`/`-yres` launch arguments when nothing is saved.

pub const FALLBACK: (i32, i32) = (1920, 1080);

/// `EnumDisplaySettings(NULL, ENUM_CURRENT_SETTINGS)`; falls back to 1920x1080.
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

#[cfg(test)]
mod tests {
    #[test]
    fn native_resolution_is_positive() {
        let (w, h) = super::native_resolution();
        assert!(w > 0 && h > 0);
    }
}
