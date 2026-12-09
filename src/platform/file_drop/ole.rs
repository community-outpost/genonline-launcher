//! Files dragged onto the window, through the launcher's own OLE drop target.
//!
//! winit 0.30's drop target declares the `POINTL` of `IDropTarget::DragEnter`, `DragOver` and
//! `Drop` as a pointer, while COM passes it by value. On 32-bit Windows (this launcher) the cursor's
//! Y position is then read as `pdwEffect` and written to, which crashed the launcher as soon as a
//! file entered the window. So winit's drag and drop is off (`window_ui::window_attributes`) and
//! this target is registered instead, with the by-value signature.

use crate::platform::{
    file_drop::{DropEvent, DropHandler, FileDrop},
    log,
};
use slint::winit_030::winit::{
    event::WindowEvent,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
};
use std::{
    cell::RefCell,
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    ptr,
};
use windows_sys::{
    Win32::{
        Foundation::{E_NOINTERFACE, E_POINTER, HWND, POINTL, S_FALSE, S_OK},
        System::{
            Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL},
            Ole::{
                CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_NONE, OleInitialize, OleUninitialize,
                RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
            },
        },
        UI::Shell::{DragQueryFileW, HDROP},
    },
    core::{GUID, HRESULT},
};

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const IID_IDROPTARGET: GUID = GUID::from_u128(0x00000122_0000_0000_c000_000000000046);

#[repr(C)]
struct DropTargetVtbl {
    query_interface:
        unsafe extern "system" fn(*mut Target, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut Target) -> u32,
    release: unsafe extern "system" fn(*mut Target) -> u32,
    drag_enter:
        unsafe extern "system" fn(*mut Target, *mut c_void, u32, POINTL, *mut u32) -> HRESULT,
    drag_over: unsafe extern "system" fn(*mut Target, u32, POINTL, *mut u32) -> HRESULT,
    drag_leave: unsafe extern "system" fn(*mut Target) -> HRESULT,
    drop: unsafe extern "system" fn(*mut Target, *mut c_void, u32, POINTL, *mut u32) -> HRESULT,
}

/// The first entries of `IDataObject`'s vtable, up to `GetData`.
#[repr(C)]
struct DataObjectVtbl {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
}

/// The COM object: the vtable pointer first, as COM expects.
#[repr(C)]
struct Target {
    vtbl: *const DropTargetVtbl,
    refs: u32,
    handler: DropHandler,
    /// The effect of the current drag, decided at `DragEnter`.
    effect: u32,
    /// `DragEnter` reported files, so a `DragLeave` reports them gone.
    hovered: bool,
}

static VTBL: DropTargetVtbl = DropTargetVtbl {
    query_interface,
    add_ref,
    release,
    drag_enter,
    drag_over,
    drag_leave,
    drop: on_drop,
};

/// A new target with one reference, the caller's.
fn new_target(handler: DropHandler) -> *mut Target {
    Box::into_raw(Box::new(Target {
        vtbl: &VTBL,
        refs: 1,
        handler,
        effect: DROPEFFECT_NONE,
        hovered: false,
    }))
}

/// Runs the handler, and a panic in it is logged instead of aborting the process (it runs inside a
/// COM call, which cannot unwind).
fn notify(target: &Target, event: DropEvent) -> bool {
    catch_unwind(AssertUnwindSafe(|| (target.handler)(event))).unwrap_or_else(|_| {
        log::warning("Window", "The file drop handler failed");
        false
    })
}

unsafe extern "system" fn query_interface(
    this: *mut Target,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { &*iid };
    let known = |known: &GUID| {
        iid.data1 == known.data1
            && iid.data2 == known.data2
            && iid.data3 == known.data3
            && iid.data4 == known.data4
    };
    if known(&IID_IUNKNOWN) || known(&IID_IDROPTARGET) {
        unsafe {
            add_ref(this);
            *out = this.cast();
        }
        S_OK
    } else {
        unsafe { *out = ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn add_ref(this: *mut Target) -> u32 {
    let target = unsafe { &mut *this };
    target.refs += 1;
    target.refs
}

unsafe extern "system" fn release(this: *mut Target) -> u32 {
    let target = unsafe { &mut *this };
    target.refs -= 1;
    let refs = target.refs;
    if refs == 0 {
        drop(unsafe { Box::from_raw(this) });
    }
    refs
}

unsafe extern "system" fn drag_enter(
    this: *mut Target,
    data: *mut c_void,
    _keys: u32,
    _point: POINTL,
    effect: *mut u32,
) -> HRESULT {
    let target = unsafe { &mut *this };
    let paths = unsafe { dropped_paths(data) };
    target.hovered = !paths.is_empty();
    let welcome = target.hovered && notify(target, DropEvent::Hovered(paths));
    target.effect = if welcome {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT_NONE
    };
    if !effect.is_null() {
        unsafe { *effect = target.effect };
    }
    S_OK
}

unsafe extern "system" fn drag_over(
    this: *mut Target,
    _keys: u32,
    _point: POINTL,
    effect: *mut u32,
) -> HRESULT {
    if !effect.is_null() {
        unsafe { *effect = (*this).effect };
    }
    S_OK
}

unsafe extern "system" fn drag_leave(this: *mut Target) -> HRESULT {
    let target = unsafe { &mut *this };
    if std::mem::take(&mut target.hovered) {
        notify(target, DropEvent::Cancelled);
    }
    S_OK
}

unsafe extern "system" fn on_drop(
    this: *mut Target,
    data: *mut c_void,
    _keys: u32,
    _point: POINTL,
    effect: *mut u32,
) -> HRESULT {
    let target = unsafe { &mut *this };
    target.hovered = false;
    let accepted = target.effect == DROPEFFECT_COPY;
    let paths = if accepted {
        unsafe { dropped_paths(data) }
    } else {
        Vec::new()
    };
    if paths.is_empty() {
        notify(target, DropEvent::Cancelled);
    } else {
        notify(target, DropEvent::Dropped(paths));
    }
    if !effect.is_null() {
        unsafe {
            *effect = if accepted {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            }
        };
    }
    target.effect = DROPEFFECT_NONE;
    S_OK
}

/// The file paths of a drag (`CF_HDROP`), or none when it carries no files.
unsafe fn dropped_paths(data: *mut c_void) -> Vec<PathBuf> {
    if data.is_null() {
        return Vec::new();
    }
    let format = FORMATETC {
        cfFormat: CF_HDROP,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT,
        lindex: -1,
        tymed: TYMED_HGLOBAL as u32,
    };
    // SAFETY: an `IDataObject` from OLE starts with its vtable pointer.
    let get_data = unsafe { (**data.cast::<*const DataObjectVtbl>()).get_data };
    let mut medium: STGMEDIUM = unsafe { std::mem::zeroed() };
    if unsafe { get_data(data, &format, &mut medium) } < 0 {
        return Vec::new();
    }
    let mut paths = Vec::new();
    if medium.tymed == TYMED_HGLOBAL as u32 {
        let drop: HDROP = unsafe { medium.u.hGlobal };
        let count = unsafe { DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0) };
        for index in 0..count {
            let length = unsafe { DragQueryFileW(drop, index, ptr::null_mut(), 0) } as usize;
            let mut buffer = vec![0u16; length + 1];
            let written =
                unsafe { DragQueryFileW(drop, index, buffer.as_mut_ptr(), buffer.len() as u32) }
                    as usize;
            paths.push(OsString::from_wide(&buffer[..written.min(length)]).into());
        }
    }
    // The medium is owned here now and is released, which winit never did on `DragEnter`.
    unsafe { ReleaseStgMedium(&mut medium) };
    paths
}

/// The drop target of the window. It registers at the first event of the window, when its native
/// window is sure to exist, and the registration ends when this is dropped.
pub struct OleFileDrop {
    pending: RefCell<Option<DropHandler>>,
    registration: RefCell<Option<Registration>>,
}

impl OleFileDrop {
    pub fn new(handler: DropHandler) -> Self {
        Self {
            pending: RefCell::new(Some(handler)),
            registration: RefCell::new(None),
        }
    }
}

impl FileDrop for OleFileDrop {
    fn window_event(&self, window: &dyn HasWindowHandle, _event: &WindowEvent) {
        let Some(handler) = self.pending.borrow_mut().take() else {
            return;
        };
        let native = match window.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get() as HWND,
            _ => {
                log::warning(
                    "Window",
                    "Files cannot be dropped on the window: no native window",
                );
                return;
            }
        };
        let registration = register(native, handler);
        if registration.is_some() {
            log::info("Window", "Files can be dropped on the window");
        }
        *self.registration.borrow_mut() = registration;
    }
}

/// A registered drop target. Dropping it revokes the registration, releases the reference and
/// undoes the `OleInitialize`.
struct Registration {
    window: HWND,
    target: *mut Target,
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            // Already revoked when winit destroyed the window (its `WM_DESTROY` revokes any target).
            RevokeDragDrop(self.window);
            release(self.target);
            OleUninitialize();
        }
    }
}

/// Makes `window` a drop target on this (the UI) thread. `None`, logged, when OLE cannot start
/// here (another library made the thread multithreaded) or the registration fails.
fn register(window: HWND, handler: DropHandler) -> Option<Registration> {
    let initialized = unsafe { OleInitialize(ptr::null()) };
    if initialized != S_OK && initialized != S_FALSE {
        log::warning(
            "Window",
            &format!("Files cannot be dropped on the window: OleInitialize {initialized:#x}"),
        );
        return None;
    }
    let target = new_target(handler);
    let registered = unsafe { RegisterDragDrop(window, target.cast()) };
    if registered != S_OK {
        log::warning(
            "Window",
            &format!("Files cannot be dropped on the window: RegisterDragDrop {registered:#x}"),
        );
        unsafe {
            release(target);
            OleUninitialize();
        }
        return None;
    }
    Some(Registration { window, target })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    use windows_sys::Win32::{
        Foundation::POINT,
        System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock},
        UI::Shell::DROPFILES,
    };

    /// A data object whose `GetData` hands out a fresh `CF_HDROP` of `files` (or fails).
    #[repr(C)]
    struct FakeData {
        vtbl: *const DataObjectVtbl,
        files: Option<Vec<&'static str>>,
    }

    unsafe extern "system" fn fake_get_data(
        this: *mut c_void,
        format: *const FORMATETC,
        medium: *mut STGMEDIUM,
    ) -> HRESULT {
        let fake = unsafe { &*this.cast::<FakeData>() };
        let Some(files) = &fake.files else {
            return windows_sys::Win32::Foundation::DV_E_FORMATETC;
        };
        assert_eq!(unsafe { (*format).cfFormat }, CF_HDROP);
        // DROPFILES, then the wide paths, each ending in 0, and a final 0.
        let mut wide: Vec<u16> = Vec::new();
        for file in files {
            wide.extend(file.encode_utf16());
            wide.push(0);
        }
        wide.push(0);
        let header = std::mem::size_of::<DROPFILES>();
        let global = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, header + wide.len() * 2) };
        unsafe {
            let memory = GlobalLock(global).cast::<u8>();
            memory.cast::<DROPFILES>().write(DROPFILES {
                pFiles: header as u32,
                pt: POINT { x: 0, y: 0 },
                fNC: 0,
                fWide: 1,
            });
            ptr::copy_nonoverlapping(
                wide.as_ptr().cast::<u8>(),
                memory.add(header),
                wide.len() * 2,
            );
            GlobalUnlock(global);
            (*medium).tymed = TYMED_HGLOBAL as u32;
            (*medium).u.hGlobal = global;
            (*medium).pUnkForRelease = ptr::null_mut();
        }
        S_OK
    }

    static FAKE_VTBL: DataObjectVtbl = DataObjectVtbl {
        query_interface: 0,
        add_ref: 0,
        release: 0,
        get_data: fake_get_data,
    };

    fn recording(welcome: bool) -> (DropHandler, Rc<RefCell<Vec<DropEvent>>>) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        let handler: DropHandler = Box::new(move |event| {
            log.borrow_mut().push(event);
            welcome
        });
        (handler, seen)
    }

    /// The cursor far down the screen, where winit's pointer signature wrote to address 970.
    const POINT_LOW: POINTL = POINTL { x: 1200, y: 970 };

    /// `IDropTarget::DragEnter` and `Drop` as COM declares them (`POINTL` by value), declared
    /// apart from the launcher's vtable, so a wrong declaration there cannot also pass here.
    type ComDragEnterOrDrop =
        unsafe extern "system" fn(*mut c_void, *mut c_void, u32, POINTL, *mut u32) -> HRESULT;

    /// Calls entry `slot` of the target's vtable (3 = `DragEnter`, 6 = `Drop`) the way OLE does.
    unsafe fn com_call(
        target: *mut Target,
        slot: usize,
        data: *mut c_void,
        effect: &mut u32,
    ) -> HRESULT {
        unsafe {
            let entries = (*target).vtbl.cast::<usize>();
            let call: ComDragEnterOrDrop = std::mem::transmute(*entries.add(slot));
            call(target.cast(), data, 0, POINT_LOW, effect)
        }
    }

    #[test]
    fn a_welcome_drag_shows_copy_and_drops_every_path() {
        let (handler, seen) = recording(true);
        let target = new_target(handler);
        let mut data = FakeData {
            vtbl: &FAKE_VTBL,
            files: Some(vec![r"C:\maps\Arabia.map", r"C:\replays\Last Replay.rep"]),
        };
        let data_ptr = ptr::addr_of_mut!(data).cast::<c_void>();
        let mut effect = 0xdead;
        unsafe {
            let vtbl = &*(*target).vtbl;
            assert_eq!(com_call(target, 3, data_ptr, &mut effect), S_OK);
            assert_eq!(effect, DROPEFFECT_COPY);
            effect = 0xdead;
            assert_eq!((vtbl.drag_over)(target, 0, POINT_LOW, &mut effect), S_OK);
            assert_eq!(effect, DROPEFFECT_COPY);
            effect = 0xdead;
            assert_eq!(com_call(target, 6, data_ptr, &mut effect), S_OK);
            assert_eq!(effect, DROPEFFECT_COPY);
            assert_eq!(release(target), 0);
        }
        let paths = vec![
            PathBuf::from(r"C:\maps\Arabia.map"),
            PathBuf::from(r"C:\replays\Last Replay.rep"),
        ];
        assert_eq!(
            *seen.borrow(),
            [DropEvent::Hovered(paths.clone()), DropEvent::Dropped(paths)]
        );
    }

    #[test]
    fn an_unwelcome_drag_shows_no_and_drops_nothing() {
        let (handler, seen) = recording(false);
        let target = new_target(handler);
        let mut data = FakeData {
            vtbl: &FAKE_VTBL,
            files: Some(vec![r"C:\notes.txt"]),
        };
        let data_ptr = ptr::addr_of_mut!(data).cast::<c_void>();
        let mut effect = 0xdead;
        unsafe {
            let vtbl = &*(*target).vtbl;
            (vtbl.drag_enter)(target, data_ptr, 0, POINT_LOW, &mut effect);
            assert_eq!(effect, DROPEFFECT_NONE);
            (vtbl.drop)(target, data_ptr, 0, POINT_LOW, &mut effect);
            assert_eq!(effect, DROPEFFECT_NONE);
            release(target);
        }
        assert_eq!(
            *seen.borrow(),
            [
                DropEvent::Hovered(vec![PathBuf::from(r"C:\notes.txt")]),
                DropEvent::Cancelled
            ]
        );
    }

    #[test]
    fn a_drag_without_files_is_never_welcome_and_leaving_reports_nothing() {
        let (handler, seen) = recording(true);
        let target = new_target(handler);
        let mut data = FakeData {
            vtbl: &FAKE_VTBL,
            files: None,
        };
        let mut effect = 0xdead;
        unsafe {
            let vtbl = &*(*target).vtbl;
            let data_ptr = ptr::addr_of_mut!(data).cast::<c_void>();
            (vtbl.drag_enter)(target, data_ptr, 0, POINT_LOW, &mut effect);
            assert_eq!(effect, DROPEFFECT_NONE);
            (vtbl.drag_leave)(target);
            release(target);
        }
        assert!(seen.borrow().is_empty());
    }

    #[test]
    fn leaving_after_files_reports_them_gone() {
        let (handler, seen) = recording(true);
        let target = new_target(handler);
        let mut data = FakeData {
            vtbl: &FAKE_VTBL,
            files: Some(vec![r"C:\a.map"]),
        };
        let mut effect = 0;
        unsafe {
            let vtbl = &*(*target).vtbl;
            (vtbl.drag_enter)(
                target,
                ptr::addr_of_mut!(data).cast(),
                0,
                POINT_LOW,
                &mut effect,
            );
            (vtbl.drag_leave)(target);
            release(target);
        }
        assert_eq!(seen.borrow().last(), Some(&DropEvent::Cancelled));
    }

    /// COM identity: `IUnknown` and `IDropTarget` are served with a reference each, anything
    /// else is refused, and the last release frees the object (and its handler).
    #[test]
    fn the_object_counts_its_references() {
        let dropped = Rc::new(());
        let witness = dropped.clone();
        let target = new_target(Box::new(move |_| {
            let _ = &witness;
            true
        }));
        let mut out = ptr::null_mut();
        unsafe {
            assert_eq!(query_interface(target, &IID_IDROPTARGET, &mut out), S_OK);
            assert_eq!(out, target.cast());
            assert_eq!(query_interface(target, &IID_IUNKNOWN, &mut out), S_OK);
            let other = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
            assert_eq!(query_interface(target, &other, &mut out), E_NOINTERFACE);
            assert!(out.is_null());
            assert_eq!(release(target), 2);
            assert_eq!(release(target), 1);
            assert_eq!(Rc::strong_count(&dropped), 2);
            assert_eq!(release(target), 0);
        }
        assert_eq!(Rc::strong_count(&dropped), 1, "the handler was freed");
    }

    /// A handler that panics is contained: the drag gets No, the process lives on.
    #[test]
    fn a_failing_handler_refuses_the_drag() {
        let target = new_target(Box::new(|_| panic!("handler")));
        let mut data = FakeData {
            vtbl: &FAKE_VTBL,
            files: Some(vec![r"C:\a.map"]),
        };
        let mut effect = 0xdead;
        unsafe {
            let vtbl = &*(*target).vtbl;
            (vtbl.drag_enter)(
                target,
                ptr::addr_of_mut!(data).cast(),
                0,
                POINT_LOW,
                &mut effect,
            );
            release(target);
        }
        assert_eq!(effect, DROPEFFECT_NONE);
    }
}
