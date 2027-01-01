//! Автозапуск браузера при входе в систему:
//! - Windows: реестр текущего пользователя `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//!   (значение `Violet`) + учёт `Explorer\StartupApproved\Run`.
//! - macOS: пользовательский LaunchAgent `~/Library/LaunchAgents/dev.violet.browser.plist`.

#[cfg(target_os = "windows")]
mod imp {
    use std::path::Path;

    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW,
        RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows_core::{PCWSTR, w};

    const RUN_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const APPROVED_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
    const VALUE_NAME: PCWSTR = w!("Violet");

    struct RegKey(HKEY);

    impl Drop for RegKey {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    fn open_key(subkey: PCWSTR, access: REG_SAM_FLAGS) -> Result<RegKey, WIN32_ERROR> {
        let mut hkey = HKEY::default();
        let err = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), access, &mut hkey) };
        if err == ERROR_SUCCESS { Ok(RegKey(hkey)) } else { Err(err) }
    }

    fn create_key(subkey: PCWSTR, access: REG_SAM_FLAGS) -> Result<RegKey, WIN32_ERROR> {
        let mut hkey = HKEY::default();
        let err = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey,
                Some(0),
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                None,
                &mut hkey,
                None,
            )
        };
        if err == ERROR_SUCCESS { Ok(RegKey(hkey)) } else { Err(err) }
    }

    fn query_value(key: &RegKey, name: PCWSTR) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
        let mut ty = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        let err = unsafe { RegQueryValueExW(key.0, name, None, Some(&mut ty), None, Some(&mut len)) };
        if err != ERROR_SUCCESS {
            return None;
        }
        for _ in 0..4 {
            let mut buf = vec![0u8; len as usize];
            let mut out_len = len;
            let ptr = (!buf.is_empty()).then_some(buf.as_mut_ptr());
            let err = unsafe { RegQueryValueExW(key.0, name, None, Some(&mut ty), ptr, Some(&mut out_len)) };
            if err == ERROR_SUCCESS {
                buf.truncate(out_len as usize);
                return Some((ty, buf));
            }
            if err == ERROR_MORE_DATA {
                len = out_len;
                continue;
            }
            return None;
        }
        None
    }

    fn delete_value(subkey: PCWSTR, name: PCWSTR) -> bool {
        let key = match open_key(subkey, KEY_SET_VALUE) {
            Ok(k) => k,
            Err(e) => return e == ERROR_FILE_NOT_FOUND,
        };
        let err = unsafe { RegDeleteValueW(key.0, name) };
        err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND
    }

    fn decode_reg_sz(bytes: &[u8]) -> String {
        let mut units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        String::from_utf16_lossy(&units)
    }

    fn encode_reg_sz(s: &str) -> Vec<u8> {
        s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
    }

    /// Убирает префикс verbatim-пути (`\\?\`) и берёт путь в кавычки на случай пробелов.
    fn format_command(exe: &Path) -> String {
        let raw = exe.to_string_lossy();
        let clean = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            stripped.to_string()
        } else {
            raw.into_owned()
        };
        format!("\"{clean}\"")
    }

    /// Достаёт путь к исполняемому файлу из командной строки реестра.
    fn parse_command_exe(cmd: &str) -> Option<&str> {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix('"') {
            let end = rest.find('"')?;
            let path = &rest[..end];
            (!path.is_empty()).then_some(path)
        } else {
            Some(trimmed)
        }
    }

    /// В `Explorer\StartupApproved\Run` чётный первый байт (`0x02`, `0x06`) — разрешено,
    /// нечётный (`0x03`, `0x05`, `0x07`) — отключено в Диспетчере задач / Параметрах Windows.
    fn is_approved_bytes(bytes: &[u8]) -> bool {
        bytes.first().is_none_or(|&b| b & 1 == 0)
    }

    fn read_run_command_in(run_subkey: PCWSTR, name: PCWSTR) -> Option<String> {
        let key = open_key(run_subkey, KEY_QUERY_VALUE).ok()?;
        let (ty, bytes) = query_value(&key, name)?;
        if ty != REG_SZ && ty != REG_EXPAND_SZ {
            return None;
        }
        let text = decode_reg_sz(&bytes);
        (!text.trim().is_empty()).then_some(text)
    }

    fn is_startup_approved_in(approved_subkey: PCWSTR, name: PCWSTR) -> bool {
        let Ok(key) = open_key(approved_subkey, KEY_QUERY_VALUE) else {
            return true;
        };
        let Some((ty, bytes)) = query_value(&key, name) else {
            return true;
        };
        if ty != REG_BINARY {
            return true;
        }
        is_approved_bytes(&bytes)
    }

    fn is_enabled_in(run_subkey: PCWSTR, approved_subkey: PCWSTR, name: PCWSTR) -> bool {
        read_run_command_in(run_subkey, name).is_some() && is_startup_approved_in(approved_subkey, name)
    }

    fn set_enabled_in(run_subkey: PCWSTR, approved_subkey: PCWSTR, name: PCWSTR, enabled: bool, exe: Option<&Path>) -> bool {
        if enabled {
            let Some(exe) = exe else { return false };
            let Ok(key) = create_key(run_subkey, KEY_SET_VALUE) else { return false };
            let data = encode_reg_sz(&format_command(exe));
            let err = unsafe { RegSetValueExW(key.0, name, Some(0), REG_SZ, Some(&data)) };
            if err != ERROR_SUCCESS {
                return false;
            }
            let _ = delete_value(approved_subkey, name);
            true
        } else {
            let removed = delete_value(run_subkey, name);
            let _ = delete_value(approved_subkey, name);
            removed
        }
    }

    fn sync_on_startup_in(run_subkey: PCWSTR, approved_subkey: PCWSTR, name: PCWSTR, exe: Option<&Path>) -> bool {
        let Some(cmd) = read_run_command_in(run_subkey, name) else {
            return false;
        };
        if !is_startup_approved_in(approved_subkey, name) {
            return false;
        }
        if let Some(old_exe) = parse_command_exe(&cmd)
            && !old_exe.contains('%')
            && !Path::new(old_exe).exists()
        {
            let _ = set_enabled_in(run_subkey, approved_subkey, name, true, exe);
        }
        is_enabled_in(run_subkey, approved_subkey, name)
    }

    pub fn is_enabled() -> bool {
        is_enabled_in(RUN_SUBKEY, APPROVED_SUBKEY, VALUE_NAME)
    }

    pub fn set_enabled(enabled: bool) -> bool {
        let exe = if enabled { std::env::current_exe().ok() } else { None };
        set_enabled_in(RUN_SUBKEY, APPROVED_SUBKEY, VALUE_NAME, enabled, exe.as_deref())
    }

    pub fn sync_on_startup() -> bool {
        let exe = std::env::current_exe().ok();
        sync_on_startup_in(RUN_SUBKEY, APPROVED_SUBKEY, VALUE_NAME, exe.as_deref())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW};

        fn to_wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }

        struct TempRegRoot(Vec<u16>);

        impl Drop for TempRegRoot {
            fn drop(&mut self) {
                let p = PCWSTR(self.0.as_ptr());
                unsafe {
                    let _ = RegDeleteTreeW(HKEY_CURRENT_USER, p);
                    let _ = RegDeleteKeyW(HKEY_CURRENT_USER, p);
                }
            }
        }

        #[test]
        fn format_and_parse_command_roundtrip() {
            let p = Path::new(r"E:\Мой браузер\target\release\violet.exe");
            let cmd = format_command(p);
            assert_eq!(cmd, r#""E:\Мой браузер\target\release\violet.exe""#);
            assert_eq!(parse_command_exe(&cmd), Some(r"E:\Мой браузер\target\release\violet.exe"));
        }

        #[test]
        fn format_strips_verbatim_prefixes() {
            assert_eq!(
                format_command(Path::new(r"\\?\C:\Apps\Violet\violet.exe")),
                r#""C:\Apps\Violet\violet.exe""#
            );
            assert_eq!(
                format_command(Path::new(r"\\?\UNC\server\share\violet.exe")),
                r#""\\server\share\violet.exe""#
            );
        }

        #[test]
        fn parse_handles_unquoted_and_empty() {
            assert_eq!(parse_command_exe(""), None);
            assert_eq!(parse_command_exe("   "), None);
            assert_eq!(parse_command_exe(r#""""#), None);
            assert_eq!(parse_command_exe(r"C:\Violet\violet.exe"), Some(r"C:\Violet\violet.exe"));
        }

        #[test]
        fn reg_sz_unicode_roundtrip() {
            let s = r#""E:\Мой браузер\violet.exe""#;
            let bytes = encode_reg_sz(s);
            assert!(bytes.ends_with(&[0, 0]));
            assert_eq!(decode_reg_sz(&bytes), s);
        }

        #[test]
        fn startup_approved_flags() {
            assert!(is_approved_bytes(&[]));
            assert!(is_approved_bytes(&[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
            assert!(is_approved_bytes(&[0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
            assert!(!is_approved_bytes(&[0x03, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]));
            assert!(!is_approved_bytes(&[0x07, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]));
        }

        #[test]
        fn registry_lifecycle_and_startup_approved_override() {
            let root_str = format!(r"Software\VioletAutostartTest_{}", std::process::id());
            let _guard = TempRegRoot(to_wide(&root_str));
            let run_w = to_wide(&format!(r"{root_str}\Run"));
            let app_w = to_wide(&format!(r"{root_str}\StartupApproved\Run"));
            let run = PCWSTR(run_w.as_ptr());
            let app = PCWSTR(app_w.as_ptr());
            let cur_exe = std::env::current_exe().unwrap();

            assert!(!is_enabled_in(run, app, VALUE_NAME));
            assert!(set_enabled_in(run, app, VALUE_NAME, false, None));

            let missing_exe = Path::new(r"Z:\Несуществующая папка\violet.exe");
            assert!(set_enabled_in(run, app, VALUE_NAME, true, Some(missing_exe)));
            assert!(is_enabled_in(run, app, VALUE_NAME));
            assert_eq!(read_run_command_in(run, VALUE_NAME), Some(format_command(missing_exe)));

            let app_key = create_key(app, KEY_SET_VALUE).unwrap();
            let disabled_blob = [0x03u8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
            let err = unsafe { RegSetValueExW(app_key.0, VALUE_NAME, Some(0), REG_BINARY, Some(&disabled_blob)) };
            assert_eq!(err, ERROR_SUCCESS);
            drop(app_key);

            assert!(!is_enabled_in(run, app, VALUE_NAME));
            assert!(!sync_on_startup_in(run, app, VALUE_NAME, Some(&cur_exe)));
            assert_eq!(read_run_command_in(run, VALUE_NAME), Some(format_command(missing_exe)));

            assert!(set_enabled_in(run, app, VALUE_NAME, true, Some(missing_exe)));
            assert!(is_enabled_in(run, app, VALUE_NAME));

            assert!(sync_on_startup_in(run, app, VALUE_NAME, Some(&cur_exe)));
            assert_eq!(read_run_command_in(run, VALUE_NAME), Some(format_command(&cur_exe)));

            assert!(set_enabled_in(run, app, VALUE_NAME, false, None));
            assert!(!is_enabled_in(run, app, VALUE_NAME));
            assert_eq!(read_run_command_in(run, VALUE_NAME), None);
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use std::fs;
    use std::path::{Path, PathBuf};

    const LABEL: &str = "dev.violet.browser";

    fn plist_path() -> Option<PathBuf> {
        std::env::var("HOME").ok().map(|h| {
            PathBuf::from(h)
                .join("Library")
                .join("LaunchAgents")
                .join(format!("{LABEL}.plist"))
        })
    }

    fn xml_escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                _ => out.push(ch),
            }
        }
        out
    }

    fn xml_unescape(s: &str) -> String {
        s.replace("&apos;", "'")
            .replace("&quot;", "\"")
            .replace("&gt;", ">")
            .replace("&lt;", "<")
            .replace("&amp;", "&")
    }

    fn format_plist(exe: &Path) -> String {
        let path_escaped = xml_escape(&exe.to_string_lossy());
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
             \t<key>Label</key>\n\
             \t<string>{LABEL}</string>\n\
             \t<key>ProgramArguments</key>\n\
             \t<array>\n\
             \t\t<string>{path_escaped}</string>\n\
             \t</array>\n\
             \t<key>RunAtLoad</key>\n\
             \t<true/>\n\
             \t<key>ProcessType</key>\n\
             \t<string>Interactive</string>\n\
             </dict>\n\
             </plist>\n"
        )
    }

    fn parse_plist_exe(xml: &str) -> Option<String> {
        let after_key = xml.split("<key>ProgramArguments</key>").nth(1)?;
        let after_str = after_key.split("<string>").nth(1)?;
        let raw = after_str.split("</string>").next()?.trim();
        (!raw.is_empty()).then(|| xml_unescape(raw))
    }

    fn is_enabled_at(path: &Path) -> bool {
        let Ok(xml) = fs::read_to_string(path) else {
            return false;
        };
        parse_plist_exe(&xml).is_some() && xml.contains("<key>RunAtLoad</key>") && xml.contains("<true/>")
    }

    fn set_enabled_at(path: &Path, enabled: bool, exe: Option<&Path>) -> bool {
        if enabled {
            let Some(exe) = exe else { return false };
            if let Some(dir) = path.parent()
                && fs::create_dir_all(dir).is_err()
            {
                return false;
            }
            fs::write(path, format_plist(exe)).is_ok()
        } else {
            match fs::remove_file(path) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(_) => false,
            }
        }
    }

    fn sync_on_startup_at(path: &Path, exe: Option<&Path>) -> bool {
        let Ok(xml) = fs::read_to_string(path) else {
            return false;
        };
        if !is_enabled_at(path) {
            return false;
        }
        if let Some(old) = parse_plist_exe(&xml)
            && !Path::new(&old).exists()
        {
            let _ = set_enabled_at(path, true, exe);
        }
        is_enabled_at(path)
    }

    pub fn is_enabled() -> bool {
        plist_path().is_some_and(|p| is_enabled_at(&p))
    }

    pub fn set_enabled(enabled: bool) -> bool {
        let Some(p) = plist_path() else { return false };
        let exe = if enabled { std::env::current_exe().ok() } else { None };
        set_enabled_at(&p, enabled, exe.as_deref())
    }

    pub fn sync_on_startup() -> bool {
        let Some(p) = plist_path() else { return false };
        let exe = std::env::current_exe().ok();
        sync_on_startup_at(&p, exe.as_deref())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn launch_agent_plist_roundtrip_and_sync() {
            let dir = std::env::temp_dir().join(format!("violet-launch-agent-test-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let plist = dir.join("dev.violet.browser.plist");
            let cur_exe = std::env::current_exe().unwrap();

            assert!(!is_enabled_at(&plist));
            assert!(set_enabled_at(&plist, false, None));

            let missing = Path::new("/Applications/Missing & Test/Violet.app/Contents/MacOS/violet");
            assert!(set_enabled_at(&plist, true, Some(missing)));
            assert!(is_enabled_at(&plist));
            let xml = fs::read_to_string(&plist).unwrap();
            assert_eq!(parse_plist_exe(&xml).as_deref(), Some("/Applications/Missing & Test/Violet.app/Contents/MacOS/violet"));

            // Если старый путь не существует, sync обновляет его на текущий exe
            assert!(sync_on_startup_at(&plist, Some(&cur_exe)));
            let xml2 = fs::read_to_string(&plist).unwrap();
            assert_eq!(parse_plist_exe(&xml2).as_deref(), cur_exe.to_str());

            assert!(set_enabled_at(&plist, false, None));
            assert!(!is_enabled_at(&plist));
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

/// Включён ли автозапуск Violet в системе прямо сейчас.
pub fn is_enabled() -> bool {
    imp::is_enabled()
}

/// Включает или выключает автозапуск Violet при входе в систему.
pub fn set_enabled(enabled: bool) -> bool {
    imp::set_enabled(enabled)
}

/// Проверяет состояние автозапуска при старте браузера и при перемещении бинарника обновляет путь.
pub fn sync_on_startup() -> bool {
    imp::sync_on_startup()
}
