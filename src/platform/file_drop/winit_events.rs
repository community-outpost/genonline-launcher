//! winit's own drag and drop events. winit sends `HoveredFile` and `DroppedFile` once per file, one
//! right after another, so the paths of a drag are gathered: each `HoveredFile` reports every path
//! so far, and the drop is reported once, after the event loop is through with its files. A drop of
//! files that were not welcome reports `Cancelled`.

use crate::platform::file_drop::{DropEvent, DropHandler, FileDrop};
use slint::winit_030::winit::{event::WindowEvent, raw_window_handle::HasWindowHandle};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

/// Runs a callback once the event loop is through with the events it delivers now.
type Later = fn(Box<dyn FnOnce()>);

/// The drag that is on now.
#[derive(Default)]
struct Drag {
    hovered: Vec<PathBuf>,
    welcome: bool,
    dropped: Vec<PathBuf>,
}

pub struct WinitFileDrop {
    handler: Rc<DropHandler>,
    later: Later,
    drag: Rc<RefCell<Drag>>,
}

impl WinitFileDrop {
    pub fn new(handler: DropHandler) -> Self {
        Self::with_later(handler, |callback| {
            slint::Timer::single_shot(Duration::ZERO, callback)
        })
    }

    fn with_later(handler: DropHandler, later: Later) -> Self {
        Self {
            handler: Rc::new(handler),
            later,
            drag: Rc::new(RefCell::new(Drag::default())),
        }
    }

    fn hover(&self, path: &Path) {
        let paths = {
            let mut drag = self.drag.borrow_mut();
            drag.hovered.push(path.to_path_buf());
            drag.hovered.clone()
        };
        let welcome = (self.handler)(DropEvent::Hovered(paths));
        self.drag.borrow_mut().welcome = welcome;
    }

    fn cancel(&self) {
        {
            let mut drag = self.drag.borrow_mut();
            if !drag.dropped.is_empty() {
                return;
            }
            drag.hovered.clear();
            drag.welcome = false;
        }
        (self.handler)(DropEvent::Cancelled);
    }

    fn drop_file(&self, path: &Path) {
        let first = {
            let mut drag = self.drag.borrow_mut();
            drag.dropped.push(path.to_path_buf());
            drag.dropped.len() == 1
        };
        if !first {
            return;
        }
        let (handler, drag) = (self.handler.clone(), self.drag.clone());
        (self.later)(Box::new(move || {
            let Drag {
                welcome, dropped, ..
            } = std::mem::take(&mut *drag.borrow_mut());
            let event = if welcome {
                DropEvent::Dropped(dropped)
            } else {
                DropEvent::Cancelled
            };
            handler(event);
        }));
    }
}

impl FileDrop for WinitFileDrop {
    fn window_event(&self, _window: &dyn HasWindowHandle, event: &WindowEvent) {
        match event {
            WindowEvent::HoveredFile(path) => self.hover(path),
            WindowEvent::HoveredFileCancelled => self.cancel(),
            WindowEvent::DroppedFile(path) => self.drop_file(path),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::winit_030::winit::raw_window_handle::{HandleError, WindowHandle};

    thread_local! {
        static DEFERRED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
    }

    fn defer(callback: Box<dyn FnOnce()>) {
        DEFERRED.with(|deferred| deferred.borrow_mut().push(callback));
    }

    fn run_deferred() {
        let callbacks = DEFERRED.with(|deferred| std::mem::take(&mut *deferred.borrow_mut()));
        for callback in callbacks {
            callback();
        }
    }

    struct NoWindow;

    impl HasWindowHandle for NoWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            Err(HandleError::Unavailable)
        }
    }

    fn recording(welcome: bool) -> (WinitFileDrop, Rc<RefCell<Vec<DropEvent>>>) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        let target = WinitFileDrop::with_later(
            Box::new(move |event| {
                log.borrow_mut().push(event);
                welcome
            }),
            defer,
        );
        (target, seen)
    }

    fn send(target: &WinitFileDrop, event: WindowEvent) {
        target.window_event(&NoWindow, &event);
    }

    #[test]
    fn a_welcome_drag_reports_every_path_and_drops_them_once() {
        let (target, seen) = recording(true);
        let (map, replay) = (
            PathBuf::from("/maps/Arabia.map"),
            PathBuf::from("/replays/Last Replay.rep"),
        );
        send(&target, WindowEvent::HoveredFile(map.clone()));
        send(&target, WindowEvent::HoveredFile(replay.clone()));
        send(&target, WindowEvent::DroppedFile(map.clone()));
        send(&target, WindowEvent::DroppedFile(replay.clone()));
        assert_eq!(seen.borrow().len(), 2, "the drop waits for the last file");
        run_deferred();
        assert_eq!(
            *seen.borrow(),
            [
                DropEvent::Hovered(vec![map.clone()]),
                DropEvent::Hovered(vec![map.clone(), replay.clone()]),
                DropEvent::Dropped(vec![map, replay]),
            ]
        );
    }

    #[test]
    fn a_drop_of_files_that_are_not_welcome_is_cancelled() {
        let (target, seen) = recording(false);
        let notes = PathBuf::from("/notes.txt");
        send(&target, WindowEvent::HoveredFile(notes.clone()));
        send(&target, WindowEvent::DroppedFile(notes.clone()));
        run_deferred();
        assert_eq!(
            *seen.borrow(),
            [DropEvent::Hovered(vec![notes]), DropEvent::Cancelled]
        );
    }

    #[test]
    fn leaving_reports_the_files_gone_and_the_next_drag_starts_afresh() {
        let (target, seen) = recording(true);
        let (first, second) = (PathBuf::from("/a.map"), PathBuf::from("/b.map"));
        send(&target, WindowEvent::HoveredFile(first.clone()));
        send(&target, WindowEvent::HoveredFileCancelled);
        send(&target, WindowEvent::HoveredFile(second.clone()));
        assert_eq!(
            *seen.borrow(),
            [
                DropEvent::Hovered(vec![first]),
                DropEvent::Cancelled,
                DropEvent::Hovered(vec![second]),
            ]
        );
    }

    #[test]
    fn a_drag_after_a_drop_starts_afresh() {
        let (target, seen) = recording(true);
        let (first, second) = (PathBuf::from("/a.map"), PathBuf::from("/b.map"));
        send(&target, WindowEvent::HoveredFile(first.clone()));
        send(&target, WindowEvent::DroppedFile(first.clone()));
        run_deferred();
        send(&target, WindowEvent::HoveredFile(second.clone()));
        assert_eq!(
            seen.borrow().last(),
            Some(&DropEvent::Hovered(vec![second]))
        );
    }
}
