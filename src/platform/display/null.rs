//! The system reports no display.

use super::{Display, FALLBACK};

pub struct NullDisplay;

impl Display for NullDisplay {
    fn native_resolution(&self) -> (i32, i32) {
        FALLBACK
    }

    fn refresh_rate(&self) -> u32 {
        0
    }

    fn supported_resolutions(&self) -> Vec<(i32, i32)> {
        Vec::new()
    }
}
