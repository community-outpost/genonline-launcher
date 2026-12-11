//! The Info.plist of a macOS program, read with Core Foundation: a bundle's own file, or the
//! `__TEXT,__info_plist` section of an unbundled program.

use crate::platform::exemeta::{ExeInfo, ExeMeta, numeric_release};
use objc2_core_foundation::{CFBundle, CFString, CFType, CFURL};
use std::{io, path::Path};

/// The release `YYYY.M.P` of the program.
const RELEASE_KEY: &str = "CFBundleShortVersionString";

pub struct BundleInfoExeMeta;

impl ExeMeta for BundleInfoExeMeta {
    fn read(&self, exe: &Path) -> io::Result<ExeInfo> {
        let url = CFURL::from_file_path(exe).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a file path", exe.display()),
            )
        })?;
        let info = CFBundle::info_dictionary_for_url(Some(&url)).ok_or_else(|| no_release(exe))?;
        // SAFETY: the keys of an Info.plist are strings, and the type of each value is checked
        // before it is read.
        let info = unsafe { info.cast_unchecked::<CFString, CFType>() };
        let string = |key: &str| {
            info.get(&CFString::from_str(key))
                .and_then(|value| value.downcast_ref::<CFString>().map(ToString::to_string))
        };
        let numeric = string(RELEASE_KEY)
            .as_deref()
            .and_then(numeric_release)
            .ok_or_else(|| no_release(exe))?;
        Ok(ExeInfo::from_strings(numeric, string))
    }
}

fn no_release(exe: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("{} carries no Info.plist with a release", exe.display()),
    )
}
