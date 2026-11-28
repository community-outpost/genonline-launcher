//! Thin registry wrapper (HKCU/HKLM, 32/64-bit views). Everything outside this module reaches
//! the registry through the traits in `detect` and `paths`, so tests never touch the machine.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

/// `Default` is the process's own view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum View {
    Default,
    Registry32,
    Registry64,
}

#[cfg(windows)]
fn root(hive: Hive) -> winreg::RegKey {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    winreg::RegKey::predef(match hive {
        Hive::CurrentUser => HKEY_CURRENT_USER,
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
    })
}

/// Opens `key` for reading in `view`.
#[cfg(windows)]
fn open_read(hive: Hive, view: View, key: &str) -> std::io::Result<winreg::RegKey> {
    root(hive).open_subkey_with_flags(key, winreg::enums::KEY_READ | view_flag(view))
}

#[cfg(not(windows))]
fn unsupported() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "The registry is only available on Windows",
    )
}

/// Reads a `REG_SZ` / `REG_EXPAND_SZ` value; any failure (missing key, wrong type, view not
/// present) is `None`.
#[cfg(windows)]
pub fn read_string(hive: Hive, view: View, key: &str, value: &str) -> Option<String> {
    open_read(hive, view, key)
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
    Err(unsupported())
}

/// A registry value of a type the launcher writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    /// `REG_SZ`.
    String(String),
    /// `REG_DWORD`.
    Dword(u32),
}

/// Every `REG_SZ`, `REG_EXPAND_SZ` and `REG_DWORD` value of the HKCU key `key`, in the order
/// Windows lists them; other types are skipped. `None` when the key does not exist.
#[cfg(windows)]
pub fn read_current_user_values(key: &str) -> std::io::Result<Option<Vec<(String, Value)>>> {
    use winreg::{RegKey, enums::*};
    let subkey = match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(key, KEY_READ) {
        Ok(subkey) => subkey,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut values = Vec::new();
    for entry in subkey.enum_values() {
        let (name, raw) = entry?;
        let value = match raw.vtype {
            REG_SZ | REG_EXPAND_SZ => subkey.get_value::<String, _>(&name).map(Value::String),
            REG_DWORD => subkey.get_value::<u32, _>(&name).map(Value::Dword),
            _ => continue,
        }?;
        values.push((name, value));
    }
    Ok(Some(values))
}

#[cfg(not(windows))]
pub fn read_current_user_values(_key: &str) -> std::io::Result<Option<Vec<(String, Value)>>> {
    Ok(None)
}

/// Replaces the HKCU key `key` with exactly `values`: the key and everything below it is deleted
/// first ([`delete_tree`]), then created again with the values.
#[cfg(windows)]
pub fn replace_current_user_values(key: &str, values: &[(String, Value)]) -> std::io::Result<()> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    delete_tree(Hive::CurrentUser, View::Default, key)?;
    let (subkey, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(key)?;
    for (name, value) in values {
        match value {
            Value::String(data) => subkey.set_value(name, data)?,
            Value::Dword(data) => subkey.set_value(name, data)?,
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn replace_current_user_values(_key: &str, _values: &[(String, Value)]) -> std::io::Result<()> {
    Err(unsupported())
}

/// Reads a `REG_DWORD` value (`None` for any failure or another type).
#[cfg(windows)]
pub fn read_u32(hive: Hive, view: View, key: &str, value: &str) -> Option<u32> {
    open_read(hive, view, key)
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
    open_read(hive, view, key).is_ok()
}

#[cfg(not(windows))]
pub fn key_exists(_hive: Hive, _view: View, _key: &str) -> bool {
    false
}

/// Deletes `key` and all its subkeys and values in that view (`RegDeleteTree` on its parent).
/// A missing key is not an error.
#[cfg(windows)]
pub fn delete_tree(hive: Hive, view: View, key: &str) -> std::io::Result<()> {
    use winreg::enums::KEY_ALL_ACCESS;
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
    // A missing parent means the key is missing too, as with the Uninstall key in Wine prefixes.
    let parent = match root(hive).open_subkey_with_flags(parent, KEY_ALL_ACCESS | view_flag(view)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    match parent.delete_subkey_all(name) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(not(windows))]
pub fn delete_tree(_hive: Hive, _view: View, _key: &str) -> std::io::Result<()> {
    Err(unsupported())
}

/// Every `REG_SZ` value of `key` as name and data (empty for a missing key). Other types are
/// skipped.
#[cfg(windows)]
pub fn string_values(hive: Hive, view: View, key: &str) -> std::io::Result<Vec<(String, String)>> {
    use winreg::enums::REG_SZ;
    let subkey = match open_read(hive, view, key) {
        Ok(subkey) => subkey,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut values = Vec::new();
    for entry in subkey.enum_values() {
        let (name, raw) = entry?;
        if raw.vtype == REG_SZ {
            values.push((name.clone(), subkey.get_value::<String, _>(&name)?));
        }
    }
    Ok(values)
}

#[cfg(not(windows))]
pub fn string_values(
    _hive: Hive,
    _view: View,
    _key: &str,
) -> std::io::Result<Vec<(String, String)>> {
    Ok(Vec::new())
}

/// Opens an existing `key` for changing its values in `view`.
#[cfg(windows)]
fn open_write(hive: Hive, view: View, key: &str) -> std::io::Result<winreg::RegKey> {
    root(hive).open_subkey_with_flags(key, winreg::enums::KEY_SET_VALUE | view_flag(view))
}

/// Writes a `REG_SZ` value of the existing `key`.
#[cfg(windows)]
pub fn write_string(
    hive: Hive,
    view: View,
    key: &str,
    value: &str,
    data: &str,
) -> std::io::Result<()> {
    open_write(hive, view, key)?.set_value(value, &data)
}

#[cfg(not(windows))]
pub fn write_string(
    _hive: Hive,
    _view: View,
    _key: &str,
    _value: &str,
    _data: &str,
) -> std::io::Result<()> {
    Err(unsupported())
}

/// Deletes one value of `key`. A missing key or value is not an error.
#[cfg(windows)]
pub fn delete_value(hive: Hive, view: View, key: &str, value: &str) -> std::io::Result<()> {
    match open_write(hive, view, key)?.delete_value(value) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(not(windows))]
pub fn delete_value(_hive: Hive, _view: View, _key: &str, _value: &str) -> std::io::Result<()> {
    Err(unsupported())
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
    open_read(hive, view, key)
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

    const TEST_PARENT: &str = r"Software\GeneralsOnline.LauncherTests";
    /// Held by every test that writes below `TEST_PARENT`, which removes it again at its end.
    static TEST_KEYS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn hold_test_keys() -> std::sync::MutexGuard<'static, ()> {
        TEST_KEYS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A throwaway HKCU key of its own, never one the launcher or the game owns.
    fn unique_key(prefix: &str) -> String {
        format!(
            r"{TEST_PARENT}\{prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    #[test]
    fn delete_tree_removes_a_key_with_its_subkeys_in_each_view() {
        let _keys = hold_test_keys();
        let unique = unique_key("delete-tree");
        for view in [View::Registry32, View::Registry64] {
            write_current_user_string(&format!(r"{unique}\child"), "Value", "data").unwrap();
            assert!(key_exists(Hive::CurrentUser, view, &unique));

            delete_tree(Hive::CurrentUser, view, &unique).unwrap();

            assert!(!key_exists(Hive::CurrentUser, view, &unique));
            // Already gone is not an error.
            delete_tree(Hive::CurrentUser, view, &unique).unwrap();
        }
        remove_test_parent_if_empty();
    }

    #[test]
    fn values_are_replaced_below_a_parent_key_that_does_not_exist() {
        // Wine prefixes have no Software\Microsoft\Windows\CurrentVersion\Uninstall key.
        let _keys = hold_test_keys();
        let parent = unique_key("missing-parent");
        let key = format!(r"{parent}\GeneralsOnline");
        assert!(!key_exists(Hive::CurrentUser, View::Default, &parent));
        let values = vec![(
            "DisplayName".to_owned(),
            Value::String("Generals Online".to_owned()),
        )];

        delete_tree(Hive::CurrentUser, View::Default, &key).unwrap();
        replace_current_user_values(&key, &values).unwrap();

        assert_eq!(read_current_user_values(&key).unwrap(), Some(values));
        delete_tree(Hive::CurrentUser, View::Default, &parent).unwrap();
        remove_test_parent_if_empty();
    }

    /// Removes the parent of the test keys when it is empty (a plain delete fails while it has
    /// subkeys), so a test run leaves nothing in the registry.
    fn remove_test_parent_if_empty() {
        let _ = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).delete_subkey(TEST_PARENT);
    }

    #[test]
    fn replaced_values_read_back_and_replace_every_earlier_value() {
        let _keys = hold_test_keys();
        let key = unique_key("values");
        assert_eq!(read_current_user_values(&key).unwrap(), None);
        write_current_user_string(&key, "Stale", "left over").unwrap();
        let values = vec![
            (
                "DisplayName".to_owned(),
                Value::String("Generals Online".into()),
            ),
            ("NoModify".to_owned(), Value::Dword(1)),
        ];
        replace_current_user_values(&key, &values).unwrap();
        assert_eq!(read_current_user_values(&key).unwrap(), Some(values));
        delete_tree(Hive::CurrentUser, View::Default, &key).unwrap();
        assert_eq!(read_current_user_values(&key).unwrap(), None);
        remove_test_parent_if_empty();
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

    #[test]
    fn string_values_are_listed_written_and_deleted_in_one_key() {
        let _keys = hold_test_keys();
        let key = unique_key("string-values");
        write_current_user_string(&key, "A", "one").unwrap();
        write_current_user_string(&key, "B", "two").unwrap();
        let view = View::Registry64;

        write_string(Hive::CurrentUser, view, &key, "A", "changed").unwrap();
        delete_value(Hive::CurrentUser, view, &key, "B").unwrap();
        delete_value(Hive::CurrentUser, view, &key, "B").unwrap();

        let values = string_values(Hive::CurrentUser, view, &key).unwrap();
        assert_eq!(values, [("A".to_owned(), "changed".to_owned())]);
        delete_tree(Hive::CurrentUser, View::Default, &key).unwrap();
        assert!(
            string_values(Hive::CurrentUser, view, &key)
                .unwrap()
                .is_empty()
        );
        remove_test_parent_if_empty();
    }
}
