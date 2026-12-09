//! No files can be dropped on the window.

use super::FileDrop;
use slint::winit_030::winit::{event::WindowEvent, raw_window_handle::HasWindowHandle};

pub struct NullFileDrop;

impl FileDrop for NullFileDrop {
    fn window_event(&self, _window: &dyn HasWindowHandle, _event: &WindowEvent) {}
}
