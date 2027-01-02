//! Режим инкогнито Violet: разбор аргументов запуска, изолированный InPrivate-профиль
//! поверх общего окружения WebView2 (Windows) / `nonPersistentDataStore` (macOS),
//! фоновая подборка устаревших временных каталогов и мгновенная предрендеренная стартовая страница.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::i18n::{self, Lang};
use crate::passwords::json_quote;
use crate::settings::TrackingPrevention;

const INCOGNITO_HTML_TEMPLATE: &str = include_str!("incognito.html");
const TEMP_ROOT_NAME: &str = "violet-incognito";

/// Имя выделенного InPrivate-профиля внутри общего `UserDataFolder` WebView2 (Windows).
/// Даёт мгновенный старт (~15 мс, без запуска второго процесса Chromium и временных папок на диске)
/// при полной изоляции разрешений сайтов, расширений, уровня трекинга и автоматическом стирании
/// cookie/кэша/хранилища сразу после закрытия окон инкогнито.
#[allow(dead_code)]
pub const WEBVIEW2_PROFILE_NAME: &str = "VioletIncognito";

/// Режим запуска процесса Violet, разобранный из аргументов командной строки.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchMode {
    pub incognito: bool,
    pub initial_url: Option<String>,
}

impl LaunchMode {
    /// Разбирает аргументы текущего процесса (`std::env::args_os().skip(1)`).
    pub fn from_env() -> Self {
        Self::parse_args(std::env::args_os().skip(1))
    }

    /// Разбирает список аргументов командной строки (без имени исполняемого файла).
    pub fn parse_args<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut mode = Self::default();
        let mut it = args.into_iter();
        while let Some(raw) = it.next() {
            let s = raw.as_ref().to_string_lossy();
            match s.as_ref() {
                "--incognito" | "-i" | "--private" | "--inprivate" => {
                    mode.incognito = true;
                }
                // Флаги автообновления с одним значением — пропускаем, чтобы не принять за URL
                "--wait-pid" | "--cleanup-old" => {
                    let _ = it.next();
                }
                "--url" => {
                    if let Some(val) = it.next()
                        && let Some(clean) = sanitize_launch_url(&val.as_ref().to_string_lossy())
                    {
                        mode.initial_url = Some(clean);
                    }
                }
                other => {
                    if let Some(val) = other.strip_prefix("--url=") {
                        if let Some(clean) = sanitize_launch_url(val) {
                            mode.initial_url = Some(clean);
                        }
                    } else if !other.starts_with('-')
                        && mode.initial_url.is_none()
                        && let Some(clean) = sanitize_launch_url(other)
                    {
                        mode.initial_url = Some(clean);
                    }
                }
            }
        }
        mode
    }
}

/// Проверяет и нормализует URL, переданный при запуске окна (отсекает `javascript:`, `data:` и мусор).
pub fn sanitize_launch_url(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 4096 || s.chars().any(|c| c.is_control()) {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("file://")
        || lower.starts_with("view-source:https://")
        || lower.starts_with("view-source:http://")
        || lower.starts_with("view-source:file://")
    {
        Some(s.to_string())
    } else {
        None
    }
}

/// Запускает отдельный процесс Violet в режиме инкогнито (запасной CLI-механизм;
/// внутри запущенного браузера окна инкогнито открываются мгновенно в том же процессе).
#[allow(dead_code)]
pub fn spawn_incognito_window(url: Option<&str>) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--incognito");
    if let Some(u) = url.and_then(sanitize_launch_url) {
        cmd.arg("--url").arg(u);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// Корневая временная папка устаревших профилей инкогнито (`%TEMP%\violet-incognito`).
fn temp_root() -> PathBuf {
    std::env::temp_dir().join(TEMP_ROOT_NAME)
}

/// Разбирает PID владельца из имени временной папки инкогнито (`p<pid>_...`).
pub fn parse_temp_profile_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix('p')?;
    let pid_part = rest.split('_').next()?;
    pid_part.parse::<u32>().ok()
}

#[cfg(target_os = "windows")]
fn is_process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return false;
        };
        let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        let _ = CloseHandle(handle);
        alive
    }
}

#[cfg(not(target_os = "windows"))]
fn is_process_alive(_pid: u32) -> bool {
    false
}

/// Подметает оставшиеся временные каталоги инкогнито от прежних версий или аварийных завершений.
/// Вызывается один раз в фоновом потоке, чтобы никогда не задерживать запуск окна.
pub fn sweep_stale_temp_profiles(keep: Option<&Path>) {
    let root = temp_root();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let my_pid = std::process::id();
    for entry in entries.flatten() {
        let path = entry.path();
        if keep.is_some_and(|k| k == path) {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if let Some(pid) = parse_temp_profile_pid(&name_str) {
            if pid == my_pid || is_process_alive(pid) {
                continue;
            }
            let _ = std::fs::remove_dir_all(&path);
        }
    }
    let _ = std::fs::remove_dir(&root);
}

/// Эффективный уровень защиты от трекинга в окне инкогнито.
pub fn effective_tracking_level(base: TrackingPrevention, strict_in_incognito: bool) -> TrackingPrevention {
    if strict_in_incognito {
        TrackingPrevention::Strict
    } else {
        base
    }
}

struct IncognitoCopy {
    title: &'static str,
    heading: &'static str,
    lead: &'static str,
    wont_title: &'static str,
    wont_items: [&'static str; 4],
    visible_title: &'static str,
    visible_items: [&'static str; 3],
    tracking_pill: String,
    ext_pill: &'static str,
    iso_pill: &'static str,
}

fn incognito_copy(lang: Lang, tracking: TrackingPrevention) -> IncognitoCopy {
    let title = i18n::tab_incognito(lang);
    let heading = lang.pick("Режим инкогнито", "Incognito Mode");
    let lead = lang.pick(
        "Вы просматриваете страницы конфиденциально. После закрытия этого окна все данные сеанса будут автоматически удалены.",
        "You're browsing privately. When you close this window, all session data will be automatically erased.",
    );
    let wont_title = lang.pick("Violet не сохранит", "Violet won't save");
    let wont_items: [&str; 4] = match lang {
        Lang::Ru => [
            "Историю посещений и недавно закрытые вкладки",
            "Файлы cookie, кэш и локальные данные сайтов",
            "Разрешения сайтов и запросы на сохранение паролей",
            "Список открытых вкладок для восстановления сеанса",
        ],
        Lang::En => [
            "Browsing history and recently closed tabs",
            "Cookies, cache, and local site storage",
            "Site permissions and password save prompts",
            "Open tabs for session restore",
        ],
    };
    let visible_title = lang.pick("Может остаться доступным", "Still visible to");
    let visible_items: [&str; 3] = match lang {
        Lang::Ru => [
            "Посещаемым сайтам и сервисам, на которых вы авторизуетесь",
            "Вашему интернет-провайдеру, сети организации или работодателю",
            "Файлы, которые вы скачаете вручную, останутся на диске",
        ],
        Lang::En => [
            "Websites and services you visit or sign into",
            "Your internet service provider, school, or employer",
            "Files you download manually remain on your device",
        ],
    };
    let tracking_pill = match lang {
        Lang::Ru => format!("Защита от трекинга: {}", tracking.name(lang)),
        Lang::En => format!("Tracking prevention: {}", tracking.name(lang)),
    };
    let ext_pill = lang.pick("Расширения отключены", "Extensions disabled");
    let iso_pill = lang.pick("Изолированный сеанс", "Isolated session");
    IncognitoCopy {
        title,
        heading,
        lead,
        wont_title,
        wont_items,
        visible_title,
        visible_items,
        tracking_pill,
        ext_pill,
        iso_pill,
    }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Собирает JSON-состояние встроенной стартовой страницы инкогнито (для живых обновлений).
fn incognito_state_json(lang: Lang, tracking: TrackingPrevention) -> String {
    let c = incognito_copy(lang, tracking);

    let mut out = String::with_capacity(1024);
    out.push('{');
    out.push_str(&format!("\"lang\":{},", json_quote(lang.key())));
    out.push_str(&format!("\"title\":{},", json_quote(c.title)));
    out.push_str(&format!("\"heading\":{},", json_quote(c.heading)));
    out.push_str(&format!("\"lead\":{},", json_quote(c.lead)));
    out.push_str(&format!("\"wont_title\":{},", json_quote(c.wont_title)));
    out.push_str("\"wont_items\":[");
    for (i, item) in c.wont_items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_quote(item));
    }
    out.push_str("],");
    out.push_str(&format!("\"visible_title\":{},", json_quote(c.visible_title)));
    out.push_str("\"visible_items\":[");
    for (i, item) in c.visible_items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_quote(item));
    }
    out.push_str("],\"pills\":[");
    let pills = [
        (c.tracking_pill.as_str(), tracking != TrackingPrevention::Off, false),
        (c.ext_pill, false, true),
        (c.iso_pill, true, false),
    ];
    for (i, (label, active, accent)) in pills.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"label\":{},\"active\":{},\"accent\":{}}}",
            json_quote(label),
            if *active { "true" } else { "false" },
            if *accent { "true" } else { "false" }
        ));
    }
    out.push_str("]}");
    out
}

/// Полный предрендеренный HTML встроенной стартовой страницы окна инкогнито:
/// отрисовывается за первый проход HTML-парсера без первичной перестройки DOM из JS.
pub fn render_incognito_html(lang: Lang, tracking: TrackingPrevention) -> String {
    let c = incognito_copy(lang, tracking);
    let mut wont_html = String::with_capacity(256);
    for item in c.wont_items {
        wont_html.push_str("<li>");
        wont_html.push_str(&escape_html(item));
        wont_html.push_str("</li>");
    }
    let mut visible_html = String::with_capacity(256);
    for item in c.visible_items {
        visible_html.push_str("<li>");
        visible_html.push_str(&escape_html(item));
        visible_html.push_str("</li>");
    }
    let pills = [
        (c.tracking_pill.as_str(), tracking != TrackingPrevention::Off, false),
        (c.ext_pill, false, true),
        (c.iso_pill, true, false),
    ];
    let mut pills_html = String::with_capacity(320);
    for (label, active, accent) in pills {
        pills_html.push_str(if active {
            r#"<span class="pill active"><span class="pill-dot"#
        } else {
            r#"<span class="pill"><span class="pill-dot"#
        });
        if accent {
            pills_html.push_str(" accent");
        }
        pills_html.push_str(r#""></span>"#);
        pills_html.push_str(&escape_html(label));
        pills_html.push_str("</span>");
    }
    INCOGNITO_HTML_TEMPLATE
        .replace("{{LANG}}", lang.key())
        .replace("{{TITLE}}", &escape_html(c.title))
        .replace("{{HEADING}}", &escape_html(c.heading))
        .replace("{{LEAD}}", &escape_html(c.lead))
        .replace("{{WONT_TITLE}}", &escape_html(c.wont_title))
        .replace("{{WONT_ITEMS}}", &wont_html)
        .replace("{{VISIBLE_TITLE}}", &escape_html(c.visible_title))
        .replace("{{VISIBLE_ITEMS}}", &visible_html)
        .replace("{{PILLS}}", &pills_html)
}

/// JS-скрипт живого обновления открытой стартовой страницы инкогнито (при смене языка/защиты).
pub fn state_update_script(lang: Lang, tracking: TrackingPrevention) -> String {
    let state_json = incognito_state_json(lang, tracking);
    format!("window.__violetIncognitoUpdate&&window.__violetIncognitoUpdate({state_json});")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_launch_args_handles_incognito_urls_and_updater_flags() {
        assert_eq!(LaunchMode::parse_args::<[&str; 0], _>([]), LaunchMode { incognito: false, initial_url: None });

        assert_eq!(
            LaunchMode::parse_args(["--incognito"]),
            LaunchMode { incognito: true, initial_url: None }
        );
        assert_eq!(
            LaunchMode::parse_args(["--incognito", "--url", "https://example.com/path?a=1"]),
            LaunchMode { incognito: true, initial_url: Some("https://example.com/path?a=1".into()) }
        );
        assert_eq!(
            LaunchMode::parse_args(["--private", "https://rust-lang.org"]),
            LaunchMode { incognito: true, initial_url: Some("https://rust-lang.org".into()) }
        );
        // Опасные схемы и флаги автообновления не проходят в initial_url
        assert_eq!(
            LaunchMode::parse_args(["--wait-pid", "12345", "--cleanup-old", "violet.exe.old", "--incognito", "--url=javascript:alert(1)"]),
            LaunchMode { incognito: true, initial_url: None }
        );
        assert_eq!(
            LaunchMode::parse_args(["-i", "--url=view-source:https://example.com"]),
            LaunchMode { incognito: true, initial_url: Some("view-source:https://example.com".into()) }
        );
    }

    #[test]
    fn parse_temp_profile_pid_extracts_valid_pids_only() {
        assert_eq!(parse_temp_profile_pid("p4210_18f4a2_1"), Some(4210));
        assert_eq!(parse_temp_profile_pid("p99_abc"), Some(99));
        assert_eq!(parse_temp_profile_pid("other_123"), None);
        assert_eq!(parse_temp_profile_pid("p_123"), None);
    }

    #[test]
    fn incognito_html_renders_both_languages_without_placeholders() {
        for lang in Lang::ALL {
            let html = render_incognito_html(lang, TrackingPrevention::Strict);
            assert!(!html.contains("{{"));
            assert!(html.contains(&format!(r#"<html lang="{}">"#, lang.key())));
            assert!(html.contains(&format!("<title>{}</title>", i18n::tab_incognito(lang))));
            assert!(html.contains(TrackingPrevention::Strict.name(lang)));
            // Стартовая страница предрендерена прямо в HTML без первичной сборки DOM из JS
            assert!(html.contains("<li>"));
            assert!(html.contains("window.__violetIncognitoUpdate = render;"));
        }
    }

    #[test]
    fn webview2_profile_name_satisfies_microsoft_constraints() {
        let name = WEBVIEW2_PROFILE_NAME;
        assert!(!name.is_empty() && name.len() <= 64);
        assert!(!name.ends_with('.') && !name.ends_with(' '));
        assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.~#@$()+ ".contains(&b)));
    }

    #[test]
    fn effective_tracking_upgrades_to_strict_when_enabled() {
        assert_eq!(
            effective_tracking_level(TrackingPrevention::Off, true),
            TrackingPrevention::Strict
        );
        assert_eq!(
            effective_tracking_level(TrackingPrevention::Balanced, true),
            TrackingPrevention::Strict
        );
        assert_eq!(
            effective_tracking_level(TrackingPrevention::Basic, false),
            TrackingPrevention::Basic
        );
    }
}
