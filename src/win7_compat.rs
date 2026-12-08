//! Windows 7 support for the `i686-win7-windows-msvc` release build (also correct for x86_64).
//!
//! Three dependencies import functions that Windows 7 lacks: `windows-core` (through accesskit and
//! fontique) imports `CoTaskMemFree` and `CoCreateFreeThreadedMarshaler` from `combase.dll`,
//! `windows-result` imports `RoOriginateErrorW` from `api-ms-win-core-winrt-error-l1-1-0.dll`, and
//! Slint's winit backend imports `SystemParametersInfoForDpi` from `user32.dll`. A static import
//! of any of them stops Windows 7 from loading the executable at all.
//!
//! build.rs delay-loads those three DLLs for the win7 target, and [`failure_hook`] (installed as
//! the delay-load helper's `__pfnDliFailureHook2`) answers only when a DLL or function is missing,
//! which on Windows 8 and later never happens:
//!
//! 1. `combase.dll` is missing: `ole32.dll` exports both functions on Windows 7.
//! 2. `RoOriginateErrorW` is missing: a stub that originates nothing, which only attaches
//!    debugging information to an error and leaves the error itself unchanged.
//! 3. `SystemParametersInfoForDpi` is missing: `SystemParametersInfoW` answers in the system DPI,
//!    because per-monitor DPI does not exist on Windows 7. For `SPI_GETNONCLIENTMETRICS` the font
//!    heights are then rescaled to the DPI the caller asked for.
//!
//! Any other missing function keeps the helper's default behaviour (an exception).

use std::ffi::{CStr, c_char, c_void};
use windows_sys::Win32::{
    Foundation::{FALSE, HMODULE},
    Graphics::Gdi::{GetDC, GetDeviceCaps, LOGPIXELSY, ReleaseDC},
    System::LibraryLoader::{GetModuleHandleW, LoadLibraryW},
    UI::WindowsAndMessaging::{NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SystemParametersInfoW},
};

/// `dliFailLoadLib`: `LoadLibrary` failed, and the hook may return a module to use instead.
const DLI_FAIL_LOAD_LIBRARY: u32 = 3;
/// `dliFailGetProc`: `GetProcAddress` failed, and the hook may return the function to use instead.
const DLI_FAIL_GET_PROC: u32 = 4;

/// `DelayLoadProc` (delayimp.h): the union of a name and an ordinal is pointer-sized.
#[repr(C)]
pub struct DelayLoadProc {
    import_by_name: i32,
    name_or_ordinal: *const c_char,
}

/// `DelayLoadInfo` (delayimp.h).
#[repr(C)]
pub struct DelayLoadInfo {
    cb: u32,
    pidd: *const c_void,
    ppfn: *mut *mut c_void,
    dll: *const c_char,
    dlp: DelayLoadProc,
    hmod_cur: HMODULE,
    pfn_cur: *mut c_void,
    last_error: u32,
}

#[cfg(target_vendor = "win7")]
type DliHook = unsafe extern "system" fn(u32, *const DelayLoadInfo) -> *mut c_void;

/// Read by the delay-load helper (delayimp.lib), and this definition replaces its default (none).
#[cfg(target_vendor = "win7")]
#[unsafe(no_mangle)]
#[used]
static __pfnDliFailureHook2: Option<DliHook> = Some(failure_hook);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Delay-load failure hook: see the module documentation.
///
/// # Safety
/// `info` must point to a valid `DelayLoadInfo`, as the delay-load helper passes it.
pub unsafe extern "system" fn failure_hook(notify: u32, info: *const DelayLoadInfo) -> *mut c_void {
    let Some(info) = (unsafe { info.as_ref() }) else {
        return std::ptr::null_mut();
    };
    if info.dll.is_null() {
        return std::ptr::null_mut();
    }
    let dll = unsafe { CStr::from_ptr(info.dll) }.to_bytes();
    match notify {
        DLI_FAIL_LOAD_LIBRARY if dll.eq_ignore_ascii_case(b"combase.dll") => unsafe {
            LoadLibraryW(wide("ole32.dll").as_ptr())
        },
        // Any loaded module will do: its GetProcAddress fails, and DLI_FAIL_GET_PROC below
        // supplies the stub.
        DLI_FAIL_LOAD_LIBRARY
            if dll.eq_ignore_ascii_case(b"api-ms-win-core-winrt-error-l1-1-0.dll") =>
        unsafe { GetModuleHandleW(wide("kernel32.dll").as_ptr()) },
        DLI_FAIL_GET_PROC
            if info.dlp.import_by_name != 0 && !info.dlp.name_or_ordinal.is_null() =>
        {
            match unsafe { CStr::from_ptr(info.dlp.name_or_ordinal) }.to_bytes() {
                b"RoOriginateErrorW" => ro_originate_error_w as *mut c_void,
                b"SystemParametersInfoForDpi" => system_parameters_info_for_dpi as *mut c_void,
                _ => std::ptr::null_mut(),
            }
        }
        _ => std::ptr::null_mut(),
    }
}

/// `RoOriginateErrorW` stand-in: reports that nothing was originated.
unsafe extern "system" fn ro_originate_error_w(
    _error: i32,
    _length: u32,
    _message: *const u16,
) -> i32 {
    FALSE
}

/// `SystemParametersInfoForDpi` stand-in: the system-DPI query.
unsafe extern "system" fn system_parameters_info_for_dpi(
    action: u32,
    param: u32,
    value: *mut c_void,
    win_ini: u32,
    dpi: u32,
) -> i32 {
    let ok = unsafe { SystemParametersInfoW(action, param, value, win_ini) };
    // The font heights come in the system DPI, so they are rescaled to the `dpi` the caller asked
    // for (Slint asks for 96). Only SPI_GETNONCLIENTMETRICS is rescaled, as it is the only query
    // Slint makes.
    if ok != 0 && action == SPI_GETNONCLIENTMETRICS && !value.is_null() && dpi != 0 {
        let system_dpi = unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dpi = GetDeviceCaps(screen, LOGPIXELSY as i32);
            ReleaseDC(std::ptr::null_mut(), screen);
            dpi
        };
        if system_dpi > 0 && system_dpi as u32 != dpi {
            let metrics = unsafe { &mut *value.cast::<NONCLIENTMETRICSW>() };
            for font in [
                &mut metrics.lfCaptionFont,
                &mut metrics.lfSmCaptionFont,
                &mut metrics.lfMenuFont,
                &mut metrics.lfStatusFont,
                &mut metrics.lfMessageFont,
            ] {
                font.lfHeight = scale(font.lfHeight, dpi, system_dpi as u32);
            }
        }
    }
    ok
}

/// `value * to / from`, rounded to the nearest integer (MulDiv).
fn scale(value: i32, to: u32, from: u32) -> i32 {
    let scaled = (i64::from(value) * i64::from(to) * 2
        + i64::from(from) * i64::from(value.signum()))
        / (2 * i64::from(from));
    scaled as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;

    fn info(dll: &CStr, function: Option<&CStr>) -> DelayLoadInfo {
        DelayLoadInfo {
            cb: size_of::<DelayLoadInfo>() as u32,
            pidd: std::ptr::null(),
            ppfn: std::ptr::null_mut(),
            dll: dll.as_ptr(),
            dlp: DelayLoadProc {
                import_by_name: i32::from(function.is_some()),
                name_or_ordinal: function.map_or(std::ptr::null(), CStr::as_ptr),
            },
            hmod_cur: std::ptr::null_mut(),
            pfn_cur: std::ptr::null_mut(),
            last_error: 0,
        }
    }

    #[test]
    fn the_structures_match_delayimp_h() {
        // (DelayLoadProc size, DelayLoadInfo size, dlp, hmodCur, dwLastError) per pointer width.
        let expected = if cfg!(target_pointer_width = "64") {
            (16, 72, 32, 48, 64)
        } else {
            (8, 36, 16, 24, 32)
        };
        assert_eq!(
            (
                size_of::<DelayLoadProc>(),
                size_of::<DelayLoadInfo>(),
                std::mem::offset_of!(DelayLoadInfo, dlp),
                std::mem::offset_of!(DelayLoadInfo, hmod_cur),
                std::mem::offset_of!(DelayLoadInfo, last_error),
            ),
            expected
        );
    }

    #[test]
    fn a_missing_combase_is_replaced_by_ole32_which_has_both_functions() {
        let module = unsafe { failure_hook(DLI_FAIL_LOAD_LIBRARY, &info(c"COMBASE.dll", None)) };
        assert!(!module.is_null());
        assert_eq!(module, unsafe {
            GetModuleHandleW(wide("ole32.dll").as_ptr())
        });
        for function in [c"CoTaskMemFree", c"CoCreateFreeThreadedMarshaler"] {
            assert!(
                unsafe { GetProcAddress(module, function.as_ptr().cast()) }.is_some(),
                "{function:?}"
            );
        }
    }

    #[test]
    fn a_missing_winrt_error_set_gets_a_module_without_the_function_then_the_stub() {
        let set = c"api-ms-win-core-winrt-error-l1-1-0.dll";
        let module = unsafe { failure_hook(DLI_FAIL_LOAD_LIBRARY, &info(set, None)) };
        assert!(!module.is_null());
        assert!(unsafe { GetProcAddress(module, c"RoOriginateErrorW".as_ptr().cast()) }.is_none());
        let stub =
            unsafe { failure_hook(DLI_FAIL_GET_PROC, &info(set, Some(c"RoOriginateErrorW"))) };
        assert_eq!(stub, ro_originate_error_w as *mut c_void);
        assert_eq!(
            unsafe { ro_originate_error_w(-1, 0, std::ptr::null()) },
            FALSE
        );
    }

    #[test]
    fn a_missing_system_parameters_info_for_dpi_answers_like_the_real_one() {
        let replacement = unsafe {
            failure_hook(
                DLI_FAIL_GET_PROC,
                &info(c"user32.dll", Some(c"SystemParametersInfoForDpi")),
            )
        };
        assert_eq!(replacement, system_parameters_info_for_dpi as *mut c_void);
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        let ok = unsafe {
            system_parameters_info_for_dpi(
                SPI_GETNONCLIENTMETRICS,
                metrics.cbSize,
                (&raw mut metrics).cast(),
                0,
                96,
            )
        };
        assert_ne!(ok, 0);
        assert_ne!(metrics.lfMessageFont.lfHeight, 0);

        // Same font heights as the real function (present here) at the system DPI and at twice it.
        type Real = unsafe extern "system" fn(u32, u32, *mut c_void, u32, u32) -> i32;
        let user32 = unsafe { LoadLibraryW(wide("user32.dll").as_ptr()) };
        let real: Real = unsafe {
            std::mem::transmute(
                GetProcAddress(user32, c"SystemParametersInfoForDpi".as_ptr().cast())
                    .expect("Windows 10 1607+ test machine"),
            )
        };
        let system_dpi = unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dpi = GetDeviceCaps(screen, LOGPIXELSY as i32);
            ReleaseDC(std::ptr::null_mut(), screen);
            dpi as u32
        };
        for dpi in [system_dpi, system_dpi * 2] {
            let query = |function: Real| {
                let mut metrics = NONCLIENTMETRICSW {
                    cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
                    ..unsafe { std::mem::zeroed() }
                };
                let size = metrics.cbSize;
                assert_ne!(
                    unsafe {
                        function(
                            SPI_GETNONCLIENTMETRICS,
                            size,
                            (&raw mut metrics).cast(),
                            0,
                            dpi,
                        )
                    },
                    0
                );
                [
                    metrics.lfCaptionFont.lfHeight,
                    metrics.lfMenuFont.lfHeight,
                    metrics.lfMessageFont.lfHeight,
                ]
            };
            let (expected, fallback) = (query(real), query(system_parameters_info_for_dpi));
            for (e, f) in expected.iter().zip(fallback) {
                assert!(
                    (e - f).abs() <= 1,
                    "dpi {dpi}: real {expected:?}, fallback {fallback:?}"
                );
            }
        }
    }

    #[test]
    fn scaling_rounds_to_the_nearest_like_muldiv() {
        assert_eq!(scale(-12, 192, 96), -24);
        assert_eq!(scale(-12, 120, 96), -15);
        assert_eq!(scale(-11, 120, 96), -14); // -13.75
        assert_eq!(scale(11, 120, 96), 14);
        assert_eq!(scale(0, 144, 96), 0);
        assert_eq!(scale(-15, 96, 144), -10);
    }

    #[test]
    fn anything_else_keeps_the_default_failure() {
        for (notify, dll, function) in [
            (DLI_FAIL_LOAD_LIBRARY, c"d3d12.dll", None),
            (DLI_FAIL_GET_PROC, c"user32.dll", Some(c"GetDpiForWindow")),
            (DLI_FAIL_GET_PROC, c"combase.dll", None),
            (1, c"combase.dll", None),
        ] {
            assert!(
                unsafe { failure_hook(notify, &info(dll, function)) }.is_null(),
                "{dll:?} {function:?}"
            );
        }
        assert!(unsafe { failure_hook(DLI_FAIL_GET_PROC, std::ptr::null()) }.is_null());
    }
}
