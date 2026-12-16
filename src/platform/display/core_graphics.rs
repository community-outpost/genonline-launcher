//! The display modes of Core Graphics. Their sizes are in points, as the client's resolution is on
//! macOS: a Retina display has more pixels.

use crate::platform::display::{Display, FALLBACK, normalize_resolutions};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode, CGDisplayMode,
    CGMainDisplayID, kCGDisplayShowDuplicateLowResolutionModes,
};

pub struct CoreGraphicsDisplay;

impl Display for CoreGraphicsDisplay {
    fn native_resolution(&self) -> (i32, i32) {
        current_mode()
            .and_then(|mode| size(&mode))
            .filter(|&(width, height)| width > 0 && height > 0)
            .unwrap_or(FALLBACK)
    }

    fn refresh_rate(&self) -> u32 {
        current_mode().map_or(0, |mode| {
            CGDisplayMode::refresh_rate(Some(&mode)).round() as u32
        })
    }

    fn supported_resolutions(&self) -> Vec<(i32, i32)> {
        let Some(modes) = modes_with_scaled(CGMainDisplayID()) else {
            return Vec::new();
        };
        normalize_resolutions(modes.iter().filter_map(|mode| size(&mode)))
    }
}

fn current_mode() -> Option<CFRetained<CGDisplayMode>> {
    CGDisplayCopyDisplayMode(CGMainDisplayID())
}

/// Every mode of `display`. Without the option the system leaves out the scaled modes, which a
/// Retina display runs in.
fn modes_with_scaled(display: CGDirectDisplayID) -> Option<CFRetained<CFArray<CGDisplayMode>>> {
    // SAFETY: the key is a constant of Core Graphics.
    let key = unsafe { kCGDisplayShowDuplicateLowResolutionModes };
    let options = CFDictionary::from_slices(&[key], &[CFBoolean::new(true)]);
    // SAFETY: the option is a string key with a boolean value, and the array holds only display
    // modes.
    unsafe {
        let modes = CGDisplayCopyAllDisplayModes(display, Some(options.as_opaque()))?;
        Some(CFRetained::cast_unchecked(modes))
    }
}

fn size(mode: &CGDisplayMode) -> Option<(i32, i32)> {
    let width = i32::try_from(CGDisplayMode::width(Some(mode))).ok()?;
    let height = i32::try_from(CGDisplayMode::height(Some(mode))).ok()?;
    Some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_native_resolution_is_one_of_the_modes() {
        let supported = CoreGraphicsDisplay.supported_resolutions();
        if supported.is_empty() {
            return;
        }

        assert!(supported.contains(&CoreGraphicsDisplay.native_resolution()));
    }
}
