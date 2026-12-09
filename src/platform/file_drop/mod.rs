//! Files dragged onto the launcher window. The platform profile ([`crate::platform::profile`])
//! picks the adapter, which reports each drag to the handler.

mod null;

pub use null::NullFileDrop;

use slint::winit_030::winit::{event::WindowEvent, raw_window_handle::HasWindowHandle};
use std::path::PathBuf;

/// What a drag reports. `Hovered` and `Dropped` carry every path of the drag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropEvent {
    Hovered(Vec<PathBuf>),
    Cancelled,
    Dropped(Vec<PathBuf>),
}

/// Handles the events of a drag, and for `Hovered` it answers whether the files are welcome. Files
/// that are not welcome are never dropped: their drop reports `Cancelled`. For the other events
/// the answer is not used.
pub type DropHandler = Box<dyn Fn(DropEvent) -> bool>;

pub trait FileDrop {
    /// Called with every event of the window, once its native window exists. An adapter calls the
    /// handler with none of its own state borrowed, so the handler may run anything, a nested event
    /// loop included.
    fn window_event(&self, window: &dyn HasWindowHandle, event: &WindowEvent);
}
