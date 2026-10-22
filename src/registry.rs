//! Thin registry wrapper (HKCU/HKLM, 32/64-bit views). Everything outside this module reaches
//! the registry through the traits in `detect` and `paths`, so tests never touch the machine.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

/// `RegistryView`: `Default` is the process's own view (what `Registry.CurrentUser` uses).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum View {
    Default,
    Registry32,
    Registry64,
}

/// Reads a `REG_SZ` / `REG_EXPAND_SZ` value; any failure (missing key, wrong type, view not
/// present) is `None`, matching the best-effort registry discovery of the C# code.
#[cfg(windows)]
pub fn read_string(hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
    use winreg::{RegKey, enums::*};
    let root = RegKey::predef(match hive {
        Hive::CurrentUser => HKEY_CURRENT_USER,
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
    });
    let flags = KEY_READ
        | match view {
            View::Default => 0,
            View::Registry32 => KEY_WOW64_32KEY,
            View::Registry64 => KEY_WOW64_64KEY,
        };
    root.open_subkey_with_flags(key, flags)
        .ok()?
        .get_value::<String, _>(value)
        .ok()
}

#[cfg(not(windows))]
pub fn read_string(_hive: Hive, _view: View, _key: &str, _value: &str) -> Option<String> {
    None
}

/// Writes a `REG_SZ` value under HKCU, creating the key.
#[cfg(windows)]
pub fn write_current_user_string(key: &str, value: &str, data: &str) -> std::io::Result<()> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let (subkey, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(key)?;
    subkey.set_value(value, &data)
}

#[cfg(not(windows))]
pub fn write_current_user_string(_key: &str, _value: &str, _data: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "The registry is only available on Windows",
    ))
}

/// Reads a `REG_DWORD` value (`None` for any failure or another type).
#[cfg(windows)]
pub fn read_u32(hive: Hive, view: View, key: &str, value: &str) -> Option<u32> {
    use winreg::{RegKey, enums::*};
    let root = RegKey::predef(match hive {
        Hive::CurrentUser => HKEY_CURRENT_USER,
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
    });
    let flags = KEY_READ
        | match view {
            View::Default => 0,
            View::Registry32 => KEY_WOW64_32KEY,
            View::Registry64 => KEY_WOW64_64KEY,
        };
    root.open_subkey_with_flags(key, flags)
        .ok()?
        .get_value::<u32, _>(value)
        .ok()
}

#[cfg(not(windows))]
pub fn read_u32(_hive: Hive, _view: View, _key: &str, _value: &str) -> Option<u32> {
    None
}

/// Names of the direct subkeys of `key` (empty for any failure).
#[cfg(windows)]
pub fn subkey_names(hive: Hive, view: View, key: &str) -> Vec<String> {
    use winreg::{RegKey, enums::*};
    let root = RegKey::predef(match hive {
        Hive::CurrentUser => HKEY_CURRENT_USER,
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
    });
    let flags = KEY_READ
        | match view {
            View::Default => 0,
            View::Registry32 => KEY_WOW64_32KEY,
            View::Registry64 => KEY_WOW64_64KEY,
        };
    root.open_subkey_with_flags(key, flags)
        .map(|k| k.enum_keys().filter_map(Result::ok).collect())
        .unwrap_or_default()
}

#[cfg(not(windows))]
pub fn subkey_names(_hive: Hive, _view: View, _key: &str) -> Vec<String> {
    Vec::new()
}
