use std::path::Path;

#[cfg(any(windows, test))]
fn edit_path(path: &str, folder: &str, add: bool, expand: impl Fn(&str) -> String) -> String {
    fn comparable(value: &str) -> String {
        value
            .trim()
            .trim_matches('"')
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }
    let target = comparable(folder);
    let same = |entry: &str| {
        comparable(entry) == target || (entry.contains('%') && comparable(&expand(entry)) == target)
    };
    if add {
        if path.split(';').any(same) {
            path.to_owned()
        } else if path.is_empty() {
            folder.to_owned()
        } else {
            format!("{path};{folder}")
        }
    } else {
        path.split(';')
            .filter(|part| !same(part))
            .collect::<Vec<_>>()
            .join(";")
    }
}

#[cfg(not(windows))]
pub fn change(_folder: &Path, _add: bool) -> Result<&'static str, String> {
    Err("-path is available on Windows".into())
}

#[cfg(windows)]
mod registry {
    use super::*;
    use std::{io, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA},
        System::{Environment::ExpandEnvironmentStringsW, Registry::*},
        UI::WindowsAndMessaging::{
            HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
        },
    };

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn check(code: u32) -> io::Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }

    fn open(name: &str) -> io::Result<Key> {
        let mut key = ptr::null_mut();
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(name).as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                ptr::null(),
                &mut key,
                ptr::null_mut(),
            )
        })?;
        Ok(Key(key))
    }

    fn read(key: &Key) -> io::Result<(String, u32)> {
        let name = wide("Path");
        let mut size = 0;
        let mut kind = 0;
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                ptr::null(),
                &mut kind,
                ptr::null_mut(),
                &mut size,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok((String::new(), REG_EXPAND_SZ));
        }
        check(status)?;
        loop {
            let mut raw = vec![0_u16; (size as usize).div_ceil(2) + 1];
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    name.as_ptr(),
                    ptr::null(),
                    &mut kind,
                    raw.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            if status == ERROR_MORE_DATA {
                continue;
            }
            check(status)?;
            if !matches!(kind, REG_SZ | REG_EXPAND_SZ) || size % 2 != 0 {
                return Err(io::Error::other("The user PATH is not a registry string"));
            }
            raw.truncate(size as usize / 2);
            if raw.last() == Some(&0) {
                raw.pop();
            }
            if raw.contains(&0) {
                return Err(io::Error::other("The user PATH contains an embedded zero"));
            }
            return String::from_utf16(&raw)
                .map(|text| (text, kind))
                .map_err(io::Error::other);
        }
    }

    fn write(key: &Key, value: &str, kind: u32) -> io::Result<()> {
        let raw = wide(value);
        let size = u32::try_from(raw.len() * 2).map_err(io::Error::other)?;
        check(unsafe {
            RegSetValueExW(
                key.0,
                wide("Path").as_ptr(),
                0,
                kind,
                raw.as_ptr().cast(),
                size,
            )
        })
    }

    fn expand(text: &str) -> String {
        let raw = wide(text);
        let count = unsafe { ExpandEnvironmentStringsW(raw.as_ptr(), ptr::null_mut(), 0) };
        if count == 0 {
            return text.into();
        }
        let mut expanded = vec![0; count as usize];
        let written =
            unsafe { ExpandEnvironmentStringsW(raw.as_ptr(), expanded.as_mut_ptr(), count) };
        if written == 0 || written > count {
            return text.into();
        }
        String::from_utf16(&expanded[..written as usize - 1]).unwrap_or_else(|_| text.into())
    }

    fn update(key: &Key, folder: &str, add: bool) -> io::Result<bool> {
        let (before, kind) = read(key)?;
        let after = edit_path(&before, folder, add, |entry| {
            if kind == REG_EXPAND_SZ {
                expand(entry)
            } else {
                entry.into()
            }
        });
        if before == after {
            return Ok(false);
        }
        write(key, &after, kind)?;
        Ok(true)
    }

    pub fn change(folder: &Path, add: bool) -> Result<&'static str, String> {
        let folder = folder
            .to_str()
            .filter(|folder| !folder.contains(';'))
            .ok_or("This folder cannot be written to PATH")?;
        let key = open("Environment").map_err(|e| e.to_string())?;
        let changed = update(&key, folder, add).map_err(|e| e.to_string())?;
        if changed {
            unsafe {
                SendMessageTimeoutW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    0,
                    wide("Environment").as_ptr() as isize,
                    SMTO_ABORTIFHUNG,
                    1000,
                    ptr::null_mut(),
                );
            }
        }
        Ok(match (add, changed) {
            (true, true) => "Added seek to your PATH. Open a new terminal to use it.",
            (true, false) => "The seek folder is already in your PATH.",
            (false, true) => "Removed seek from your PATH.",
            (false, false) => "The seek folder is already absent from your PATH.",
        })
    }

    #[cfg(test)]
    #[test]
    fn scratch_path_preserves_long_expandable_value() {
        let name = format!("Software\\MesaSeekTest-{}", std::process::id());
        struct Scratch(Vec<u16>);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let result = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, self.0.as_ptr()) };
                assert!(result == 0 || std::thread::panicking());
            }
        }
        let _scratch = Scratch(wide(&name));
        let key = open(&name).unwrap();
        let original = "%USERPROFILE%\\bin;".repeat(250);
        write(&key, &original, REG_EXPAND_SZ).unwrap();
        if let Ok(home) = std::env::var("USERPROFILE") {
            assert!(!update(&key, &format!("{home}\\bin"), true).unwrap());
        }
        assert!(update(&key, "C:\\Mesa\\bin", true).unwrap());
        assert!(!update(&key, "c:/mesa/bin/", true).unwrap());
        assert_eq!(
            read(&key).unwrap(),
            (format!("{original};C:\\Mesa\\bin"), REG_EXPAND_SZ)
        );
        assert!(update(&key, "c:\\mesa\\bin", false).unwrap());
        assert_eq!(read(&key).unwrap(), (original, REG_EXPAND_SZ));
    }
}

#[cfg(windows)]
pub use registry::change;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_leaves_other_entries_and_order_alone() {
        let edit = |path: &str, folder: &str, add| edit_path(path, folder, add, str::to_owned);
        let before = "%SYSTEMROOT%\\System32;;C:\\Other;";
        assert_eq!(
            edit(before, "C:\\Mesa\\bin", true),
            format!("{before};C:\\Mesa\\bin")
        );
        assert_eq!(edit(before, "C:\\Mesa\\bin", false), before);
        let with = format!("{before};\"C:/Mesa/bin/\";D:\\bin");
        assert_eq!(edit(&with, "c:\\mesa\\bin", true), with);
        assert_eq!(
            edit(&with, "c:\\mesa\\bin", false),
            format!("{before};D:\\bin")
        );
    }
}
