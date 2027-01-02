//! Идентификация браузера Violet в веб-страницах (`User-Agent` и Client Hints `Sec-CH-UA`).
//!
//! - Windows (WebView2): убирает маркер `Edg/...` (и бренды `Microsoft Edge` /
//!   `Microsoft Edge WebView2` в `Sec-CH-UA` / `navigator.userAgentData`), сохраняя реальную
//!   версию движка Chromium и добавляя токен `Violet/<версия>`. Для магазина расширений
//!   Microsoft Edge Add-ons временно сохраняется совместимость с `Edg/`, чтобы оставалась
//!   доступной кнопка установки.
//! - macOS (WKWebView): добавляет `Safari/605.1.15 Violet/<версия>` через
//!   `WKWebViewConfiguration::setApplicationNameForUserAgent`.

pub const BROWSER_NAME: &str = "Violet";
pub const BROWSER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Токены User-Agent, которые нужно убрать из штатной строки WebView2 (Edge), чтобы сайты
/// не принимали Violet за Microsoft Edge.
#[cfg(any(target_os = "windows", test))]
const STRIP_UA_PREFIXES: &[&str] = &["edg/", "edga/", "edgios/", "edge/", "violet/"];

#[cfg(any(target_os = "windows", test))]
const FALLBACK_CHROME_VERSION: &str = "136.0.0.0";

/// Строка `applicationNameForUserAgent` для `WKWebViewConfiguration` на macOS.
#[cfg(any(target_os = "macos", test))]
pub fn mac_application_name() -> String {
    mac_application_name_for(BROWSER_VERSION)
}

#[cfg(any(target_os = "macos", test))]
pub fn mac_application_name_for(version: &str) -> String {
    format!("Safari/605.1.15 {BROWSER_NAME}/{version}")
}

/// Разбивает User-Agent на верхнеуровневые токены, сохраняя содержимое в скобках `(...)` целиком.
#[cfg(any(target_os = "windows", test))]
fn split_ua_tokens(ua: &str) -> Vec<&str> {
    let bytes = ua.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut depth: u32 = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'(' => depth = depth.saturating_add(1),
                b')' => depth = depth.saturating_sub(1),
                b if b.is_ascii_whitespace() && depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        out.push(&ua[start..i]);
    }
    out
}

#[cfg(any(target_os = "windows", test))]
fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Превращает системный User-Agent WebView2 в фирменный User-Agent Violet,
/// сохраняя реальную версию Chromium и убирая `Edg/...`.
#[cfg(any(target_os = "windows", test))]
pub fn brand_chromium_user_agent(default_ua: &str, version: &str) -> String {
    let tokens: Vec<&str> = split_ua_tokens(default_ua)
        .into_iter()
        .filter(|tok| {
            !tok.starts_with('(')
                && !STRIP_UA_PREFIXES
                    .iter()
                    .any(|prefix| starts_with_ignore_ascii_case(tok, prefix))
                || tok.starts_with('(')
        })
        .collect();

    if tokens.is_empty() {
        return format!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/{FALLBACK_CHROME_VERSION} Safari/537.36 {BROWSER_NAME}/{version}"
        );
    }

    let mut branded = tokens.join(" ");
    branded.push(' ');
    branded.push_str(BROWSER_NAME);
    branded.push('/');
    branded.push_str(version);
    branded
}

/// Извлекает версию движка из токена `Chrome/<ver>` (или `Chromium/<ver>`).
#[cfg(any(target_os = "windows", test))]
pub fn extract_chrome_version(ua: &str) -> Option<&str> {
    for tok in split_ua_tokens(ua) {
        if tok.starts_with('(') {
            continue;
        }
        for prefix in ["chrome/", "chromium/"] {
            if starts_with_ignore_ascii_case(tok, prefix) {
                let ver = &tok[prefix.len()..];
                if !ver.is_empty() && ver.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
                    return Some(ver);
                }
            }
        }
    }
    None
}

/// Возвращает старший числовой компонент версии (например, `"136"` из `"136.0.0.0"`).
#[cfg(any(target_os = "windows", test))]
pub fn major_version(ver: &str) -> &str {
    let first = ver.split('.').next().unwrap_or("");
    let digits_len = first.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len > 0 { &first[..digits_len] } else { "0" }
}

/// Проверяет, относится ли адрес к магазину расширений Microsoft Edge Add-ons,
/// которому требуется штатный маркер `Edg/` для отображения кнопки «Получить».
#[cfg(any(target_os = "windows", test))]
pub fn needs_edge_store_ua(url: &str) -> bool {
    let rest = if starts_with_ignore_ascii_case(url, "https://") {
        &url["https://".len()..]
    } else if starts_with_ignore_ascii_case(url, "http://") {
        &url["http://".len()..]
    } else {
        return false;
    };
    let (authority, path_and_query) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = host_port.split(':').next().unwrap_or(host_port);
    if !host.eq_ignore_ascii_case("microsoftedge.microsoft.com") {
        return false;
    }
    let path = path_and_query.split(['?', '#']).next().unwrap_or(path_and_query);
    path.eq_ignore_ascii_case("/addons") || starts_with_ignore_ascii_case(path, "/addons/")
}

/// Преобразует номер сборки Windows в значение `Sec-CH-UA-Platform-Version` по схеме Chromium.
#[cfg(any(target_os = "windows", test))]
pub fn windows_platform_version_from_build(build: u32) -> &'static str {
    if build >= 26100 {
        "19.0.0"
    } else if build >= 22621 {
        "15.0.0"
    } else if build >= 22000 {
        "14.0.0"
    } else if build >= 19041 {
        "10.0.0"
    } else if build >= 10240 {
        "1.0.0"
    } else {
        "0.0.0"
    }
}

#[cfg(any(target_os = "windows", test))]
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Формирует JSON-параметры для CDP `Emulation.setUserAgentOverride`, чтобы `Sec-CH-UA-*`
/// и `navigator.userAgentData` сообщали бренд `Violet` вместо `Microsoft Edge WebView2`.
#[cfg(any(target_os = "windows", test))]
pub fn build_cdp_user_agent_override_json(
    violet_ua: &str,
    violet_ver: &str,
    platform_version: &str,
    arch: &str,
    bitness: &str,
) -> String {
    let chrome_full = extract_chrome_version(violet_ua).unwrap_or(FALLBACK_CHROME_VERSION);
    let chrome_major = major_version(chrome_full);
    let violet_major = major_version(violet_ver);

    format!(
        concat!(
            "{{\"userAgent\":{ua},\"userAgentMetadata\":{{",
            "\"brands\":[",
            "{{\"brand\":\"Chromium\",\"version\":{cm}}},",
            "{{\"brand\":{bn},\"version\":{vm}}},",
            "{{\"brand\":\"Not.A/Brand\",\"version\":\"99\"}}",
            "],",
            "\"fullVersionList\":[",
            "{{\"brand\":\"Chromium\",\"version\":{cf}}},",
            "{{\"brand\":{bn},\"version\":{vf}}},",
            "{{\"brand\":\"Not.A/Brand\",\"version\":\"99.0.0.0\"}}",
            "],",
            "\"fullVersion\":{vf},",
            "\"platform\":\"Windows\",",
            "\"platformVersion\":{pv},",
            "\"architecture\":{arch},",
            "\"model\":\"\",",
            "\"mobile\":false,",
            "\"bitness\":{bit},",
            "\"wow64\":false",
            "}}}}"
        ),
        ua = json_escape(violet_ua),
        bn = json_escape(BROWSER_NAME),
        cm = json_escape(chrome_major),
        cf = json_escape(chrome_full),
        vm = json_escape(violet_major),
        vf = json_escape(violet_ver),
        pv = json_escape(platform_version),
        arch = json_escape(arch),
        bit = json_escape(bitness),
    )
}

/// Строка `User-Agent` для встроенных фоновых HTTP-запросов (фавиконки, `view-source`).
pub fn http_client_user_agent() -> String {
    #[cfg(target_os = "windows")]
    {
        format!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
             {BROWSER_NAME}/{BROWSER_VERSION}"
        )
    }
    #[cfg(target_os = "macos")]
    {
        format!(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) \
             Safari/605.1.15 {BROWSER_NAME}/{BROWSER_VERSION}"
        )
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        format!("Mozilla/5.0 (X11; Linux x86_64) {BROWSER_NAME}/{BROWSER_VERSION}")
    }
}

#[cfg(target_os = "windows")]
mod win {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};

    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2Settings2};
    use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, take_pwstr};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegOpenKeyExW, RegQueryValueExW,
    };
    use windows_core::{HSTRING, Interface, PWSTR, w};
    use wry::WebViewExtWindows;

    use super::{
        BROWSER_VERSION, brand_chromium_user_agent, build_cdp_user_agent_override_json,
        needs_edge_store_ua, windows_platform_version_from_build,
    };

    const CDP_METHOD_SET_UA: &str = "Emulation.setUserAgentOverride";
    const CDP_CLEAR_UA_JSON: &str = r#"{"userAgent":""}"#;

    struct CachedWinUa {
        default_ua: String,
        violet_ua: String,
        cdp_violet_json: String,
    }

    static CACHED_UA: OnceLock<CachedWinUa> = OnceLock::new();

    fn read_windows_build_number() -> u32 {
        let mut hkey = HKEY::default();
        let err = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
                Some(0),
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if err != ERROR_SUCCESS {
            return 22621;
        }
        let mut ty = REG_VALUE_TYPE::default();
        let mut buf = [0u8; 64];
        let mut len = buf.len() as u32;
        let qerr = unsafe {
            RegQueryValueExW(
                hkey,
                w!("CurrentBuildNumber"),
                None,
                Some(&mut ty),
                Some(buf.as_mut_ptr()),
                Some(&mut len),
            )
        };
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if qerr != ERROR_SUCCESS || ty != REG_SZ {
            return 22621;
        }
        let mut units: Vec<u16> = buf[..(len as usize).min(buf.len())]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        String::from_utf16_lossy(&units).trim().parse::<u32>().unwrap_or(22621)
    }

    fn read_default_ua(wv: &ICoreWebView2) -> String {
        unsafe {
            if let Ok(settings) = wv.Settings()
                && let Ok(s2) = settings.cast::<ICoreWebView2Settings2>()
            {
                let mut pw = PWSTR::null();
                if s2.UserAgent(&mut pw).is_ok() {
                    let s = take_pwstr(pw);
                    if !s.trim().is_empty() {
                        return s;
                    }
                }
            }
        }
        String::new()
    }

    fn cached_ua(wv: &ICoreWebView2) -> &'static CachedWinUa {
        CACHED_UA.get_or_init(|| {
            let default_ua = read_default_ua(wv);
            let violet_ua = brand_chromium_user_agent(&default_ua, BROWSER_VERSION);
            let platform_ver = windows_platform_version_from_build(read_windows_build_number());
            let arch = if cfg!(target_arch = "aarch64") { "arm" } else { "x86" };
            let bitness = if cfg!(target_pointer_width = "64") { "64" } else { "32" };
            let cdp_violet_json =
                build_cdp_user_agent_override_json(&violet_ua, BROWSER_VERSION, platform_ver, arch, bitness);
            CachedWinUa { default_ua, violet_ua, cdp_violet_json }
        })
    }

    fn set_settings_ua(wv: &ICoreWebView2, ua: &str) {
        if ua.is_empty() {
            return;
        }
        let ua_h = HSTRING::from(ua);
        unsafe {
            if let Ok(settings) = wv.Settings()
                && let Ok(s2) = settings.cast::<ICoreWebView2Settings2>()
            {
                let _ = s2.SetUserAgent(&ua_h);
            }
        }
    }

    fn apply_cdp_ua(wv: &ICoreWebView2, params_json: &str) {
        let method = HSTRING::from(CDP_METHOD_SET_UA);
        let params = HSTRING::from(params_json);
        let noop = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        unsafe {
            let _ = wv.CallDevToolsProtocolMethod(&method, &params, &noop);
        }
    }

    /// Настраивает User-Agent и Client Hints (`Sec-CH-UA` / `navigator.userAgentData`) для новой вкладки.
    /// Возвращает флаг, находится ли вкладка в режиме совместимости Edge Add-ons.
    pub fn configure_webview(webview: &wry::WebView, initial_url: Option<&str>) -> Arc<AtomicBool> {
        let wv = webview.webview();
        let cached = cached_ua(&wv);
        let edge_store = initial_url.is_some_and(needs_edge_store_ua);
        if !edge_store {
            set_settings_ua(&wv, &cached.violet_ua);
            apply_cdp_ua(&wv, &cached.cdp_violet_json);
        }
        Arc::new(AtomicBool::new(edge_store))
    }

    /// Поддерживает нужный User-Agent и Client Hints при переходах (`NavigationStarting`),
    /// сохраняя совместимость с магазином Microsoft Edge Add-ons и бренд `Violet` на всех остальных сайтах.
    pub fn sync_for_navigation(wv: &ICoreWebView2, url: &str, edge_mode: &AtomicBool) {
        if !(super::starts_with_ignore_ascii_case(url, "https://")
            || super::starts_with_ignore_ascii_case(url, "http://"))
        {
            return;
        }
        let cached = cached_ua(wv);
        let want_edge = needs_edge_store_ua(url);
        let was_edge = edge_mode.swap(want_edge, Ordering::Relaxed);
        if want_edge {
            if !was_edge {
                set_settings_ua(wv, &cached.default_ua);
                apply_cdp_ua(wv, CDP_CLEAR_UA_JSON);
            }
        } else {
            if was_edge {
                set_settings_ua(wv, &cached.violet_ua);
            }
            apply_cdp_ua(wv, &cached.cdp_violet_json);
        }
    }
}

#[cfg(target_os = "windows")]
pub use win::{configure_webview, sync_for_navigation};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brands_standard_webview2_user_agent_and_strips_edge() {
        let edge_ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36 Edg/136.0.3240.76";
        let out = brand_chromium_user_agent(edge_ua, "0.7.2");
        assert_eq!(
            out,
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36 Violet/0.7.2"
        );
        assert!(!out.contains("Edg/"));
        assert!(!out.to_ascii_lowercase().contains("edge"));
        assert!(out.contains("Chrome/136.0.0.0"));
        assert!(out.ends_with("Violet/0.7.2"));
    }

    #[test]
    fn branding_is_idempotent_and_handles_edge_variants() {
        let ua_with_variants = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Edge/18.0 EdgA/135.0 Safari/537.36 Violet/0.1.0";
        let once = brand_chromium_user_agent(ua_with_variants, "0.7.2");
        let twice = brand_chromium_user_agent(&once, "0.7.2");
        assert_eq!(
            once,
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36 Violet/0.7.2"
        );
        assert_eq!(once, twice);
    }

    #[test]
    fn fallback_when_default_ua_empty() {
        let out = brand_chromium_user_agent("   ", "0.7.2");
        assert!(out.starts_with("Mozilla/5.0 (Windows NT 10.0; Win64; x64)"));
        assert!(out.contains("Chrome/"));
        assert!(out.ends_with("Violet/0.7.2"));
        assert!(!out.contains("Edg/"));
    }

    #[test]
    fn extracts_chrome_and_major_versions() {
        let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.7103.93 Safari/537.36 Violet/0.7.2";
        assert_eq!(extract_chrome_version(ua), Some("136.0.7103.93"));
        assert_eq!(major_version("136.0.7103.93"), "136");
        assert_eq!(major_version("0.7.2"), "0");
        assert_eq!(major_version("1.2.3-beta"), "1");
        assert_eq!(major_version(""), "0");
    }

    #[test]
    fn cdp_override_json_contains_violet_brand_and_no_edge() {
        let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36 Violet/0.7.2";
        let json = build_cdp_user_agent_override_json(ua, "0.7.2", "15.0.0", "x86", "64");
        assert!(json.contains("\"userAgent\":\"Mozilla/5.0"));
        assert!(json.contains("Violet/0.7.2\""));
        assert!(json.contains("{\"brand\":\"Chromium\",\"version\":\"136\"}"));
        assert!(json.contains("{\"brand\":\"Violet\",\"version\":\"0\"}"));
        assert!(json.contains("{\"brand\":\"Violet\",\"version\":\"0.7.2\"}"));
        assert!(json.contains("{\"brand\":\"Chromium\",\"version\":\"136.0.0.0\"}"));
        assert!(json.contains("\"platform\":\"Windows\""));
        assert!(json.contains("\"platformVersion\":\"15.0.0\""));
        assert!(json.contains("\"architecture\":\"x86\""));
        assert!(json.contains("\"bitness\":\"64\""));
        assert!(!json.to_ascii_lowercase().contains("edge"));
        assert!(!json.to_ascii_lowercase().contains("webview2"));
    }

    #[test]
    fn edge_store_url_detection_is_strict() {
        assert!(needs_edge_store_ua("https://microsoftedge.microsoft.com/addons"));
        assert!(needs_edge_store_ua(
            "https://microsoftedge.microsoft.com/addons/detail/ublock-origin/odfafepnkmbhccpbejgmiehpchacaeak"
        ));
        assert!(needs_edge_store_ua("https://MICROSOFTEDGE.MICROSOFT.COM/Addons/Extensions"));
        assert!(!needs_edge_store_ua("https://web.telegram.org/k/"));
        assert!(!needs_edge_store_ua("https://chromewebstore.google.com/"));
        assert!(!needs_edge_store_ua("https://microsoftedge.microsoft.com/other"));
        assert!(!needs_edge_store_ua("https://microsoftedge.microsoft.com.evil.example/addons"));
    }

    #[test]
    fn windows_build_to_platform_version_mapping() {
        assert_eq!(windows_platform_version_from_build(26100), "19.0.0");
        assert_eq!(windows_platform_version_from_build(22631), "15.0.0");
        assert_eq!(windows_platform_version_from_build(22000), "14.0.0");
        assert_eq!(windows_platform_version_from_build(19045), "10.0.0");
        assert_eq!(windows_platform_version_from_build(17763), "1.0.0");
        assert_eq!(windows_platform_version_from_build(9600), "0.0.0");
    }

    #[test]
    fn mac_application_name_includes_safari_and_violet() {
        assert_eq!(mac_application_name_for("0.7.2"), "Safari/605.1.15 Violet/0.7.2");
        assert_eq!(
            mac_application_name(),
            format!("Safari/605.1.15 {BROWSER_NAME}/{BROWSER_VERSION}")
        );
    }

    #[test]
    fn http_client_ua_uses_current_version() {
        let ua = http_client_user_agent();
        assert!(ua.contains(&format!("Violet/{BROWSER_VERSION}")));
    }
}
