//! Режим инкогнито Violet: разбор аргументов запуска, спавн отдельного приватного окна,
//! временный изолированный каталог WebView2 (Windows) с автоочисткой и встроенная стартовая страница.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_os = "windows")]
use std::time::{SystemTime, UNIX_EPOCH};

use crate::i18n::{self, Lang};
use crate::passwords::json_quote;
use crate::settings::TrackingPrevention;

const INCOGNITO_HTML_TEMPLATE: &str = include_str!("incognito.html");
const TEMP_ROOT_NAME: &str = "violet-incognito";
#[cfg(target_os = "windows")]
static PROFILE_NONCE: AtomicU64 = AtomicU64::new(1);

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

/// Запускает отдельное окно Violet в режиме инкогнито (при желании — сразу с открытием `url`).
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

/// Корневая временная папка эфемерных профилей инкогнито (`%TEMP%\violet-incognito`).
fn temp_root() -> PathBuf {
    std::env::temp_dir().join(TEMP_ROOT_NAME)
}

/// Создаёт уникальный временный каталог `UserDataFolder` для текущего окна инкогнито (Windows WebView2).
/// На macOS не используется — там `WKWebView` работает поверх чисто оперативного `nonPersistentDataStore`.
#[cfg(target_os = "windows")]
pub fn create_temp_profile_dir() -> Option<PathBuf> {
    let root = temp_root();
    let _ = std::fs::create_dir_all(&root);
    let pid = std::process::id();
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let seq = PROFILE_NONCE.fetch_add(1, Ordering::Relaxed);
    let dir = root.join(format!("p{pid}_{ts:x}_{seq}"));
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

#[cfg(not(target_os = "windows"))]
#[allow(dead_code)]
pub fn create_temp_profile_dir() -> Option<PathBuf> {
    None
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

/// Удаляет временный каталог инкогнито при закрытии окна (с парой коротких повторов,
/// пока дочерний процесс WebView2 освобождает файловые дескрипторы).
pub fn cleanup_temp_profile_dir(dir: &Path) {
    for attempt in 0..4 {
        if !dir.exists() || std::fs::remove_dir_all(dir).is_ok() {
            break;
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
    }
    // Если корневой каталог опустел — аккуратно удаляем и его
    if let Some(parent) = dir.parent()
        && parent.file_name().is_some_and(|n| n == TEMP_ROOT_NAME)
    {
        let _ = std::fs::remove_dir(parent);
    }
}

/// Подметает оставшиеся временные каталоги инкогнито от уже завершившихся процессов
/// (например, после аварийного выключения ПК или принудительного завершения задачи).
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

/// Собирает JSON-состояние встроенной стартовой страницы инкогнито.
fn incognito_state_json(lang: Lang, tracking: TrackingPrevention) -> String {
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

    let mut out = String::with_capacity(1024);
    out.push('{');
    out.push_str(&format!("\"lang\":{},", json_quote(lang.key())));
    out.push_str(&format!("\"title\":{},", json_quote(title)));
    out.push_str(&format!("\"heading\":{},", json_quote(heading)));
    out.push_str(&format!("\"lead\":{},", json_quote(lead)));
    out.push_str(&format!("\"wont_title\":{},", json_quote(wont_title)));
    out.push_str("\"wont_items\":[");
    for (i, item) in wont_items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_quote(item));
    }
    out.push_str("],");
    out.push_str(&format!("\"visible_title\":{},", json_quote(visible_title)));
    out.push_str("\"visible_items\":[");
    for (i, item) in visible_items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_quote(item));
    }
    out.push_str("],\"pills\":[");
    let pills = [
        (tracking_pill.as_str(), tracking != TrackingPrevention::Off, false),
        (ext_pill, false, true),
        (iso_pill, true, false),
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

/// Полный HTML встроенной стартовой страницы окна инкогнито.
pub fn render_incognito_html(lang: Lang, tracking: TrackingPrevention) -> String {
    let state_json = incognito_state_json(lang, tracking);
    INCOGNITO_HTML_TEMPLATE
        .replace("{{LANG}}", lang.key())
        .replace("{{TITLE}}", i18n::tab_incognito(lang))
        .replace("{{INITIAL_STATE}}", &state_json)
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
        }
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
