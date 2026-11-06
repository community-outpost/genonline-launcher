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

/// Whether `key` exists and can be opened for reading.
#[cfg(windows)]
pub fn key_exists(hive: Hive, view: View, key: &str) -> bool {
    use winreg::{RegKey, enums::*};
    RegKey::predef(match hive {
        Hive::CurrentUser => HKEY_CURRENT_USER,
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
    })
    .open_subkey_with_flags(key, KEY_READ | view_flag(view))
    .is_ok()
}

#[cfg(not(windows))]
pub fn key_exists(_hive: Hive, _view: View, _key: &str) -> bool {
    false
}

/// Deletes `key` and all its subkeys and values in that view (`RegDeleteTree` on its parent).
/// A missing key is not an error.
#[cfg(windows)]
pub fn delete_tree(hive: Hive, view: View, key: &str) -> std::io::Result<()> {
    use winreg::{RegKey, enums::*};
    // An empty name would make `RegDeleteTree` clear the whole parent: refuse it, and a key
    // directly under the hive.
    let (parent, name) = key
        .rsplit_once('\\')
        .filter(|(parent, name)| !parent.is_empty() && !name.is_empty())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("Refusing to delete the registry key {key:?}"),
            )
        })?;
    let root = RegKey::predef(match hive {
        Hive::CurrentUser => HKEY_CURRENT_USER,
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
    });
    let parent = root.open_subkey_with_flags(parent, KEY_ALL_ACCESS | view_flag(view))?;
    match parent.delete_subkey_all(name) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(not(windows))]
pub fn delete_tree(_hive: Hive, _view: View, _key: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "The registry is only available on Windows",
    ))
}

#[cfg(windows)]
fn view_flag(view: View) -> u32 {
    use winreg::enums::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    match view {
        View::Default => 0,
        View::Registry32 => KEY_WOW64_32KEY,
        View::Registry64 => KEY_WOW64_64KEY,
    }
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Uses a throwaway HKCU key of its own, never one the launcher or the game owns.
    #[test]
    fn delete_tree_removes_a_key_with_its_subkeys_in_each_view() {
        let parent = r"Software\GeneralsOnline.LauncherTests";
        let unique = format!(
            r"{parent}\delete-tree-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        for view in [View::Registry32, View::Registry64] {
            write_current_user_string(&format!(r"{unique}\child"), "Value", "data").unwrap();
            assert!(key_exists(Hive::CurrentUser, view, &unique));

            delete_tree(Hive::CurrentUser, view, &unique).unwrap();

            assert!(!key_exists(Hive::CurrentUser, view, &unique));
            // Already gone is not an error.
            delete_tree(Hive::CurrentUser, view, &unique).unwrap();
        }
        let _ = delete_tree(Hive::CurrentUser, View::Default, parent);
    }

    #[test]
    fn delete_tree_refuses_an_empty_name_or_a_key_directly_under_the_hive() {
        for key in [
            r"Software\GeneralsOnline.LauncherTests\",
            "Software",
            "",
            r"\Software",
        ] {
            let error = delete_tree(Hive::CurrentUser, View::Default, key).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{key:?}");
        }
    }
}
