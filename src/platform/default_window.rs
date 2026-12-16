//! The size of a windowed game while the player has chosen none.

/// The smallest window of the client.
const MIN_SIZE: (i32, i32) = (800, 600);
/// The height a window may take beside its title bar and the bars of the system.
const USABLE_HEIGHT: f64 = 0.9;

/// How much of the display the default window takes on this system.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DefaultWindow {
    /// The native resolution, as in full screen. Any resolution is kept in a window.
    WholeDisplay,
    /// This share of the display on each side. A resolution that does not fit beside the bars of
    /// the system gives way to it in a window.
    DisplayShare(f64),
}

impl DefaultWindow {
    /// The size of the game with no resolution saved, in a window or in full screen.
    pub fn default_resolution(self, windowed: bool, native: (i32, i32)) -> (i32, i32) {
        if windowed {
            return self.size(native);
        }
        native
    }

    /// The resolution that replaces `selected` after the player turns the window mode on or off.
    /// `None` keeps it.
    pub fn replacement(
        self,
        windowed: bool,
        selected: (i32, i32),
        native: (i32, i32),
    ) -> Option<(i32, i32)> {
        let keeps_selected = if windowed {
            self.fits(selected, native)
        } else {
            selected != self.size(native)
        };
        (!keeps_selected).then(|| self.default_resolution(windowed, native))
    }

    fn size(self, native: (i32, i32)) -> (i32, i32) {
        match self {
            Self::WholeDisplay => native,
            Self::DisplayShare(share) => (
                part(native.0, share).max(MIN_SIZE.0),
                part(native.1, share).max(MIN_SIZE.1),
            ),
        }
    }

    fn fits(self, resolution: (i32, i32), native: (i32, i32)) -> bool {
        match self {
            Self::WholeDisplay => true,
            Self::DisplayShare(_) => {
                resolution.0 <= native.0 && resolution.1 <= part(native.1, USABLE_HEIGHT)
            }
        }
    }
}

fn part(length: i32, share: f64) -> i32 {
    (f64::from(length) * share).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHARE: DefaultWindow = DefaultWindow::DisplayShare(0.8);

    #[test]
    fn the_whole_display_is_the_default_in_a_window_and_in_full_screen() {
        for windowed in [true, false] {
            let size = DefaultWindow::WholeDisplay.default_resolution(windowed, (1920, 1080));
            assert_eq!(size, (1920, 1080));
        }
    }

    #[test]
    fn the_whole_display_never_changes_the_selected_resolution() {
        for windowed in [true, false] {
            for selected in [(3840, 2160), (1920, 1080), (1280, 720)] {
                let replacement =
                    DefaultWindow::WholeDisplay.replacement(windowed, selected, (1920, 1080));
                assert_eq!(replacement.unwrap_or(selected), selected);
            }
        }
    }

    #[test]
    fn a_share_leaves_room_around_the_window_and_full_screen_takes_the_display() {
        assert_eq!(SHARE.default_resolution(true, (1496, 967)), (1197, 774));
        assert_eq!(SHARE.default_resolution(false, (1496, 967)), (1496, 967));
    }

    #[test]
    fn a_window_is_never_smaller_than_the_client_allows() {
        assert_eq!(SHARE.default_resolution(true, (960, 600)), (800, 600));
    }

    #[test]
    fn a_resolution_that_does_not_fit_gives_way_to_the_default_window() {
        let native = (1496, 967);

        for selected in [(1496, 967), (1496, 935), (2992, 800)] {
            assert_eq!(SHARE.replacement(true, selected, native), Some((1197, 774)));
        }
        assert_eq!(SHARE.replacement(true, (1280, 800), native), None);
    }

    #[test]
    fn full_screen_gives_the_display_back_only_after_the_default_window() {
        let native = (1496, 967);

        assert_eq!(SHARE.replacement(false, (1197, 774), native), Some(native));
        assert_eq!(SHARE.replacement(false, (1280, 800), native), None);
    }
}
