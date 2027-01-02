//! Сведения о подключении и разрешения сайтов (Chromium / WebView2).
//!
//! Работает напрямую через COM-интерфейсы WebView2 без блокировки главного потока:
//! - `ICoreWebView2::add_PermissionRequested` + `ICoreWebView2Deferral` — перехват запросов
//!   доступа сайта (микрофон, камера, уведомления, геолокация, буфер обмена и др.) с показом
//!   нативной карточки запроса под замком в адресной строке;
//! - `ICoreWebView2Profile4::SetPermissionState` / `GetNonDefaultPermissionSettings` —
//!   чтение и сохранение разрешений в профиле Chromium;
//! - `ICoreWebView2_8::SetIsMuted` — управление звуком для сайта и вкладки;
//! - `ICoreWebView2_14::add_ServerCertificateErrorDetected` — фиксация ошибок TLS-сертификата.
//!
//! Пользовательские разрешения и правила звука сохраняются в
//! `%LOCALAPPDATA%\Violet\site_permissions.ini`.

#[cfg(target_os = "windows")]
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

#[cfg(target_os = "windows")]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY,
    COREWEBVIEW2_PERMISSION_KIND_CAMERA, COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ,
    COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE, COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION,
    COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
    COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES,
    COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS,
    COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS, COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS,
    COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT, COREWEBVIEW2_PERMISSION_STATE,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
    COREWEBVIEW2_PERMISSION_STATE_DENY, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
    COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED,
    COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS, ICoreWebView2_8,
    ICoreWebView2_13, ICoreWebView2_14, ICoreWebView2Deferral,
    ICoreWebView2PermissionRequestedEventArgs, ICoreWebView2PermissionRequestedEventArgs2,
    ICoreWebView2PermissionRequestedEventArgs3, ICoreWebView2Profile4,
};
#[cfg(target_os = "windows")]
use webview2_com::{
    GetNonDefaultPermissionSettingsCompletedHandler, PermissionRequestedEventHandler,
    ServerCertificateErrorDetectedEventHandler, SetPermissionStateCompletedHandler, take_pwstr,
};
#[cfg(target_os = "windows")]
use windows_core::{HSTRING, Interface, PWSTR};
use wry::WebView;
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

use crate::i18n::Lang;

/// Тип разрешения сайта (покрывает все поддерживаемые разрешения WebView2 + звук вкладки/сайта).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum SitePermission {
    Notifications,
    Microphone,
    Camera,
    Geolocation,
    Sound,
    ClipboardRead,
    Autoplay,
    MultipleDownloads,
    FileReadWrite,
    Sensors,
    LocalFonts,
    Midi,
    WindowManagement,
}

impl SitePermission {
    /// Основные разрешения, которые всегда видны на главной карточке «Сведения о странице».
    pub const PRIMARY: [SitePermission; 5] = [
        SitePermission::Notifications,
        SitePermission::Microphone,
        SitePermission::Camera,
        SitePermission::Geolocation,
        SitePermission::Sound,
    ];

    /// Полный список всех поддерживаемых разрешений (для «Настройки сайтов»).
    pub const ALL: [SitePermission; 13] = [
        SitePermission::Notifications,
        SitePermission::Microphone,
        SitePermission::Camera,
        SitePermission::Geolocation,
        SitePermission::Sound,
        SitePermission::ClipboardRead,
        SitePermission::Autoplay,
        SitePermission::MultipleDownloads,
        SitePermission::FileReadWrite,
        SitePermission::Sensors,
        SitePermission::LocalFonts,
        SitePermission::Midi,
        SitePermission::WindowManagement,
    ];

    pub const fn is_primary(self) -> bool {
        matches!(
            self,
            SitePermission::Notifications
                | SitePermission::Microphone
                | SitePermission::Camera
                | SitePermission::Geolocation
                | SitePermission::Sound
        )
    }

    /// По умолчанию разрешено (включено), пока пользователь явно не запретит.
    pub const fn allowed_by_default(self) -> bool {
        matches!(self, SitePermission::Sound | SitePermission::Autoplay)
    }

    pub const fn key(self) -> &'static str {
        match self {
            SitePermission::Notifications => "notifications",
            SitePermission::Microphone => "microphone",
            SitePermission::Camera => "camera",
            SitePermission::Geolocation => "geolocation",
            SitePermission::Sound => "sound",
            SitePermission::ClipboardRead => "clipboard_read",
            SitePermission::Autoplay => "autoplay",
            SitePermission::MultipleDownloads => "multiple_downloads",
            SitePermission::FileReadWrite => "file_read_write",
            SitePermission::Sensors => "sensors",
            SitePermission::LocalFonts => "local_fonts",
            SitePermission::Midi => "midi",
            SitePermission::WindowManagement => "window_management",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        let k = s.trim();
        Self::ALL.into_iter().find(|p| p.key() == k)
    }

    pub const fn title(self, lang: Lang) -> &'static str {
        match self {
            SitePermission::Notifications => lang.pick("Уведомления", "Notifications"),
            SitePermission::Microphone => lang.pick("Микрофон", "Microphone"),
            SitePermission::Camera => lang.pick("Камера", "Camera"),
            SitePermission::Geolocation => lang.pick("Местоположение", "Location"),
            SitePermission::Sound => lang.pick("Звук", "Sound"),
            SitePermission::ClipboardRead => lang.pick("Буфер обмена", "Clipboard"),
            SitePermission::Autoplay => lang.pick("Автовоспроизведение", "Autoplay"),
            SitePermission::MultipleDownloads => lang.pick("Автозагрузки", "Auto downloads"),
            SitePermission::FileReadWrite => lang.pick("Доступ к файлам", "File access"),
            SitePermission::Sensors => lang.pick("Датчики", "Motion sensors"),
            SitePermission::LocalFonts => lang.pick("Локальные шрифты", "Local fonts"),
            SitePermission::Midi => lang.pick("MIDI-устройства", "MIDI devices"),
            SitePermission::WindowManagement => lang.pick("Управление окнами", "Window management"),
        }
    }

    /// Текст запроса в карточке разрешения («Сайт хочет: …»).
    pub const fn request_verb(self, lang: Lang) -> &'static str {
        match self {
            SitePermission::Notifications => lang.pick("Показывать уведомления", "Show notifications"),
            SitePermission::Microphone => lang.pick("Использовать микрофон", "Use your microphone"),
            SitePermission::Camera => lang.pick("Использовать камеру", "Use your camera"),
            SitePermission::Geolocation => lang.pick("Определять ваше местоположение", "Know your location"),
            SitePermission::Sound => lang.pick("Воспроизводить звук", "Play sound"),
            SitePermission::ClipboardRead => lang.pick("Читать буфер обмена", "Read your clipboard"),
            SitePermission::Autoplay => lang.pick("Автоматически запускать медиа", "Autoplay media"),
            SitePermission::MultipleDownloads => {
                lang.pick("Скачивать несколько файлов", "Download multiple files")
            }
            SitePermission::FileReadWrite => {
                lang.pick("Читать и изменять файлы", "Read and edit files")
            }
            SitePermission::Sensors => lang.pick("Использовать датчики устройства", "Use device sensors"),
            SitePermission::LocalFonts => {
                lang.pick("Просматривать шрифты системы", "View installed fonts")
            }
            SitePermission::Midi => {
                lang.pick("Подключаться к MIDI-устройствам", "Access MIDI devices")
            }
            SitePermission::WindowManagement => {
                lang.pick("Управлять окнами на экранах", "Manage windows across displays")
            }
        }
    }

    /// Иконка Segoe Fluent Icons / Segoe MDL2 Assets.
    pub const fn icon(self, state: PermState) -> &'static str {
        match self {
            SitePermission::Notifications => "\u{EA8F}",
            SitePermission::Microphone => "\u{E720}",
            SitePermission::Camera => "\u{E722}",
            SitePermission::Geolocation => "\u{E707}",
            SitePermission::Sound => {
                if matches!(state, PermState::Deny) {
                    "\u{E74F}"
                } else {
                    "\u{E767}"
                }
            }
            SitePermission::ClipboardRead => "\u{E77F}",
            SitePermission::Autoplay => "\u{E768}",
            SitePermission::MultipleDownloads => "\u{E896}",
            SitePermission::FileReadWrite => "\u{E8B7}",
            SitePermission::Sensors => "\u{E950}",
            SitePermission::LocalFonts => "\u{E8D2}",
            SitePermission::Midi => "\u{E8D6}",
            SitePermission::WindowManagement => "\u{E737}",
        }
    }

    /// Поддерживается ли синхронизация этого разрешения с профилем движка.
    pub const fn is_engine_permission(self) -> bool {
        !matches!(self, SitePermission::Sound)
    }

    #[cfg(target_os = "windows")]
    pub fn to_webview2(self) -> Option<COREWEBVIEW2_PERMISSION_KIND> {
        match self {
            SitePermission::Notifications => Some(COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS),
            SitePermission::Microphone => Some(COREWEBVIEW2_PERMISSION_KIND_MICROPHONE),
            SitePermission::Camera => Some(COREWEBVIEW2_PERMISSION_KIND_CAMERA),
            SitePermission::Geolocation => Some(COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION),
            SitePermission::Sound => None,
            SitePermission::ClipboardRead => Some(COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ),
            SitePermission::Autoplay => Some(COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY),
            SitePermission::MultipleDownloads => {
                Some(COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS)
            }
            SitePermission::FileReadWrite => Some(COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE),
            SitePermission::Sensors => Some(COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS),
            SitePermission::LocalFonts => Some(COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS),
            SitePermission::Midi => Some(COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES),
            SitePermission::WindowManagement => Some(COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT),
        }
    }

    #[cfg(target_os = "windows")]
    pub fn from_webview2(kind: COREWEBVIEW2_PERMISSION_KIND) -> Option<Self> {
        if kind == COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS {
            Some(SitePermission::Notifications)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE {
            Some(SitePermission::Microphone)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_CAMERA {
            Some(SitePermission::Camera)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION {
            Some(SitePermission::Geolocation)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ {
            Some(SitePermission::ClipboardRead)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY {
            Some(SitePermission::Autoplay)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS {
            Some(SitePermission::MultipleDownloads)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE {
            Some(SitePermission::FileReadWrite)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS {
            Some(SitePermission::Sensors)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS {
            Some(SitePermission::LocalFonts)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES {
            Some(SitePermission::Midi)
        } else if kind == COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT {
            Some(SitePermission::WindowManagement)
        } else {
            None
        }
    }
}

/// Состояние разрешения для конкретного origin.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PermState {
    #[default]
    Default,
    Allow,
    Deny,
}

impl PermState {
    pub const ALL: [PermState; 3] = [PermState::Default, PermState::Allow, PermState::Deny];

    pub const fn key(self) -> &'static str {
        match self {
            PermState::Default => "default",
            PermState::Allow => "allow",
            PermState::Deny => "deny",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s.trim() {
            "allow" => Some(PermState::Allow),
            "deny" => Some(PermState::Deny),
            "default" => Some(PermState::Default),
            _ => None,
        }
    }

    /// Положение переключателя (вкл/выкл) на главной карточке.
    pub const fn is_toggle_on(self, perm: SitePermission) -> bool {
        match self {
            PermState::Allow => true,
            PermState::Deny => false,
            PermState::Default => perm.allowed_by_default(),
        }
    }

    /// Следующее состояние при клике по переключателю на главной карточке.
    pub const fn toggled(self, perm: SitePermission) -> Self {
        if self.is_toggle_on(perm) {
            PermState::Deny
        } else {
            PermState::Allow
        }
    }

    /// Пояснение под названием разрешения на главной карточке.
    pub const fn subtitle(self, perm: SitePermission, lang: Lang) -> &'static str {
        match (self, perm) {
            (PermState::Default, SitePermission::Sound | SitePermission::Autoplay) => {
                lang.pick("Автоматически (по умолчанию)", "Automatic (default)")
            }
            (PermState::Default, _) => lang.pick("Спрашивать (по умолчанию)", "Ask (default)"),
            (PermState::Allow, _) => lang.pick("Разрешено", "Allowed"),
            (PermState::Deny, SitePermission::Sound) => lang.pick("Звук отключён", "Muted"),
            (PermState::Deny, _) => lang.pick("Заблокировано", "Blocked"),
        }
    }

    /// Короткая подпись для 3-позиционного выбора в «Настройки сайтов».
    pub const fn short_label(self, lang: Lang) -> &'static str {
        match self {
            PermState::Default => lang.pick("Авто", "Auto"),
            PermState::Allow => lang.pick("Разр.", "Allow"),
            PermState::Deny => lang.pick("Блок.", "Block"),
        }
    }

    #[cfg(target_os = "windows")]
    pub fn to_webview2(self) -> COREWEBVIEW2_PERMISSION_STATE {
        match self {
            PermState::Default => COREWEBVIEW2_PERMISSION_STATE_DEFAULT,
            PermState::Allow => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
            PermState::Deny => COREWEBVIEW2_PERMISSION_STATE_DENY,
        }
    }

    #[cfg(target_os = "windows")]
    pub fn from_webview2(state: COREWEBVIEW2_PERMISSION_STATE) -> Self {
        if state == COREWEBVIEW2_PERMISSION_STATE_ALLOW {
            PermState::Allow
        } else if state == COREWEBVIEW2_PERMISSION_STATE_DENY {
            PermState::Deny
        } else {
            PermState::Default
        }
    }
}

/// Подробности ошибки TLS-сертификата на вкладке.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CertErrorInfo {
    pub host: String,
    pub status: String,
    pub subject: Option<String>,
    pub issuer: Option<String>,
}

/// Состояние безопасности подключения активной вкладки.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConnectionSecurity {
    Internal,
    LocalFile,
    Secure,
    InsecureHttp,
    CertError(CertErrorInfo),
}

impl ConnectionSecurity {
    pub fn classify(url: &str, cert_error: Option<&CertErrorInfo>) -> Self {
        let s = url.trim();
        if s.is_empty() || s.starts_with("about:") || s.starts_with("data:") {
            return ConnectionSecurity::Internal;
        }
        if s.starts_with("file://") {
            return ConnectionSecurity::LocalFile;
        }
        if let Some(err) = cert_error
            && let Some(host) = extract_host(s)
            && host == err.host
        {
            return ConnectionSecurity::CertError(err.clone());
        }
        if s.starts_with("https://") {
            ConnectionSecurity::Secure
        } else if s.starts_with("http://") {
            ConnectionSecurity::InsecureHttp
        } else {
            ConnectionSecurity::Internal
        }
    }

    pub fn title(&self, lang: Lang) -> &'static str {
        match self {
            ConnectionSecurity::Secure => lang.pick("Подключение защищено", "Connection is secure"),
            ConnectionSecurity::InsecureHttp => {
                lang.pick("Подключение не защищено", "Connection is not secure")
            }
            ConnectionSecurity::CertError(_) => {
                lang.pick("Ошибка сертификата", "Certificate error")
            }
            ConnectionSecurity::LocalFile => lang.pick("Локальный файл", "Local file"),
            ConnectionSecurity::Internal => {
                lang.pick("Внутренняя страница Violet", "Internal Violet page")
            }
        }
    }

    pub fn description(&self, lang: Lang) -> &'static str {
        match self {
            ConnectionSecurity::Secure => lang.pick(
                "Данные (пароли, cookie, формы) передаются по зашифрованному соединению HTTPS.",
                "Your data (passwords, cookies, forms) is private over an encrypted HTTPS connection.",
            ),
            ConnectionSecurity::InsecureHttp => lang.pick(
                "Соединение не зашифровано. Не вводите пароли и платёжные данные на этой странице.",
                "This connection is not encrypted. Avoid entering passwords or payment details here.",
            ),
            ConnectionSecurity::CertError(_) => lang.pick(
                "Сертификат сервера не прошёл проверку подлинности. Соединение может быть небезопасным.",
                "The server certificate could not be verified. This connection may not be secure.",
            ),
            ConnectionSecurity::LocalFile => lang.pick(
                "Страница открыта напрямую с локального диска этого компьютера.",
                "This page is loaded directly from a local file on your device.",
            ),
            ConnectionSecurity::Internal => lang.pick(
                "Встроенная страница браузера Violet. Сетевое подключение не используется.",
                "Built-in Violet browser page. No external network connection is used.",
            ),
        }
    }

    pub fn protocol_label(&self, lang: Lang) -> &'static str {
        match self {
            ConnectionSecurity::Secure => "HTTPS (TLS)",
            ConnectionSecurity::InsecureHttp => lang.pick("HTTP (без шифрования)", "HTTP (unencrypted)"),
            ConnectionSecurity::CertError(_) => lang.pick("HTTPS (ошибка TLS)", "HTTPS (TLS error)"),
            ConnectionSecurity::LocalFile => "FILE",
            ConnectionSecurity::Internal => "Violet",
        }
    }
}

/// Запрос разрешения от сайта, ожидающий ответа пользователя.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PendingPermissionRequest {
    pub id: u64,
    pub tab_id: u64,
    pub origin: String,
    pub site_name: String,
    pub kind: SitePermission,
    pub is_user_initiated: bool,
}

/// События системы разрешений, приходящие в цикл `main.rs`.
#[derive(Clone, Debug)]
pub enum SitePermEvent {
    /// Загружены нестандартные разрешения из профиля WebView2.
    ProfileLoaded(Vec<(String, SitePermission, PermState)>),
    /// Сайт запросил разрешение с состоянием Default — нужен ответ пользователя.
    Requested(PendingPermissionRequest),
    /// Сайт обратился к разрешению (уже было разрешено или запрещено правилом).
    Observed { origin: String, kind: SitePermission },
    /// Завершилось сохранение состояния разрешения в профиле WebView2.
    ProfileUpdated,
    /// WebView2 сообщил об ошибке сертификата сервера.
    CertError { tab_id: u64, info: CertErrorInfo },
}

/// Хранилище разрешений сайтов (в памяти + синхронизация с `site_permissions.ini` и кэшем обработчиков).
#[derive(Clone, Debug)]
pub struct SitePermissions {
    /// Нестандартные разрешения (`Allow` / `Deny`) по каноническому origin (`https://www.youtube.com`).
    rules: BTreeMap<String, BTreeMap<SitePermission, PermState>>,
    /// Разрешения, которые сайт запрашивал в текущем сеансе (чтобы дополнительные виды
    /// вроде «Буфер обмена» или «Файлы» автоматически показывались в карточке сайта).
    requested: BTreeMap<String, BTreeSet<SitePermission>>,
    /// Очередь активных запросов разрешений, ожидающих ответа пользователя.
    pub pending: Vec<PendingPermissionRequest>,
    /// Писать ли изменения в `site_permissions.ini` (`false` в режиме инкогнито и тестах).
    persist: bool,
    /// Потокобезопасный кэш правил этого окна (изолирован между обычными и приватными окнами).
    rule_cache: RuleCache,
}

/// Синхронный потокобезопасный кэш правил одного окна для мгновенного чтения из `PermissionRequested`.
pub type RuleCache = Arc<RwLock<BTreeMap<(String, SitePermission), PermState>>>;

pub fn lookup_cached_state(cache: &RuleCache, origin: &str, kind: SitePermission) -> PermState {
    cache
        .read()
        .ok()
        .and_then(|map| map.get(&(origin.to_string(), kind)).copied())
        .unwrap_or(PermState::Default)
}

fn store_path() -> Option<PathBuf> {
    crate::platform::data_file("site_permissions.ini")
}

impl SitePermissions {
    pub fn load() -> Self {
        let mut store = match store_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            Some(text) => Self::parse(&text),
            None => Self::empty(),
        };
        store.persist = true;
        store.sync_cache();
        store
    }

    /// Эфемерное хранилище для режима инкогнито: чистое на старте, не читает и не пишет диск,
    /// и держит собственный изолированный `RuleCache` (не затирает правила обычного окна).
    pub fn ephemeral() -> Self {
        Self::empty()
    }

    pub fn empty() -> Self {
        Self {
            rules: BTreeMap::new(),
            requested: BTreeMap::new(),
            pending: Vec::new(),
            persist: false,
            rule_cache: Arc::new(RwLock::new(BTreeMap::new())),
        }
    }

    pub fn rule_cache(&self) -> RuleCache {
        Arc::clone(&self.rule_cache)
    }

    pub fn parse(text: &str) -> Self {
        let mut store = Self::empty();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((lhs, rhs)) = line.split_once('=') else { continue };
            let Some((raw_origin, raw_perm)) = lhs.rsplit_once('|') else { continue };
            let Some(origin) = extract_origin(raw_origin) else { continue };
            let Some(perm) = SitePermission::from_key(raw_perm) else { continue };
            let Some(state) = PermState::from_key(rhs) else { continue };
            if state != PermState::Default {
                store.rules.entry(origin).or_default().insert(perm, state);
            }
        }
        store
    }

    pub fn serialize(&self) -> String {
        let mut out =
            String::from("# Разрешения сайтов Violet (origin | permission = allow | deny)\n");
        for (origin, perms) in &self.rules {
            for (&perm, &state) in perms {
                if state != PermState::Default {
                    out.push_str(origin);
                    out.push_str(" | ");
                    out.push_str(perm.key());
                    out.push_str(" = ");
                    out.push_str(state.key());
                    out.push('\n');
                }
            }
        }
        out
    }

    pub fn save(&self) {
        if !self.persist {
            return;
        }
        let Some(p) = store_path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, self.serialize());
    }

    pub fn sync_cache(&self) {
        if let Ok(mut guard) = self.rule_cache.write() {
            guard.clear();
            for (origin, perms) in &self.rules {
                for (&perm, &state) in perms {
                    if state != PermState::Default {
                        guard.insert((origin.clone(), perm), state);
                    }
                }
            }
        }
    }

    pub fn get(&self, origin: &str, perm: SitePermission) -> PermState {
        self.rules
            .get(origin)
            .and_then(|m| m.get(&perm))
            .copied()
            .unwrap_or(PermState::Default)
    }

    pub fn set(&mut self, origin: &str, perm: SitePermission, state: PermState) -> bool {
        let Some(origin) = extract_origin(origin) else { return false };
        let prev = self.get(&origin, perm);
        if prev == state {
            return false;
        }
        if state == PermState::Default {
            if let Some(m) = self.rules.get_mut(&origin) {
                m.remove(&perm);
                if m.is_empty() {
                    self.rules.remove(&origin);
                }
            }
        } else {
            self.rules.entry(origin).or_default().insert(perm, state);
        }
        self.sync_cache();
        self.save();
        true
    }

    #[cfg(test)]
    pub fn set_in_memory(&mut self, origin: &str, perm: SitePermission, state: PermState) {
        let Some(origin) = extract_origin(origin) else { return };
        if state == PermState::Default {
            if let Some(m) = self.rules.get_mut(&origin) {
                m.remove(&perm);
                if m.is_empty() {
                    self.rules.remove(&origin);
                }
            }
        } else {
            self.rules.entry(origin).or_default().insert(perm, state);
        }
    }

    /// Сбрасывает все разрешения указанного origin в Default. Возвращает список сброшенных разрешений.
    pub fn reset_origin(&mut self, origin: &str) -> Vec<SitePermission> {
        let Some(origin) = extract_origin(origin) else { return Vec::new() };
        let removed: Vec<SitePermission> = self
            .rules
            .remove(&origin)
            .map(|m| m.into_keys().collect())
            .unwrap_or_default();
        if !removed.is_empty() {
            self.sync_cache();
            self.save();
        }
        removed
    }

    pub fn has_custom(&self, origin: &str) -> bool {
        self.rules.get(origin).is_some_and(|m| !m.is_empty())
    }

    pub fn is_muted(&self, url: &str) -> bool {
        extract_origin(url).is_some_and(|o| self.get(&o, SitePermission::Sound) == PermState::Deny)
    }

    pub fn note_requested(&mut self, origin: &str, perm: SitePermission) {
        if let Some(origin) = extract_origin(origin) {
            self.requested.entry(origin).or_default().insert(perm);
        }
    }

    /// Разрешения, которые показываем на главной карточке для указанного origin:
    /// 5 основных + любые дополнительные, у которых есть правило или которые сайт запрашивал.
    pub fn visible_for_origin(&self, origin: &str) -> Vec<SitePermission> {
        let mut out: Vec<SitePermission> = SitePermission::PRIMARY.to_vec();
        for perm in SitePermission::ALL {
            if perm.is_primary() {
                continue;
            }
            let has_rule = self.get(origin, perm) != PermState::Default;
            let was_req = self.requested.get(origin).is_some_and(|s| s.contains(&perm));
            let is_pending = self.pending.iter().any(|r| r.origin == origin && r.kind == perm);
            if has_rule || was_req || is_pending {
                out.push(perm);
            }
        }
        out
    }

    /// Все сайты (origin + количество изменённых разрешений), отсортированные по имени сайта.
    pub fn customized_sites(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = self
            .rules
            .iter()
            .filter(|(_, m)| !m.is_empty())
            .map(|(o, m)| (o.clone(), m.len()))
            .collect();
        out.sort_by(|a, b| display_site_name(&a.0, Lang::En).cmp(&display_site_name(&b.0, Lang::En)));
        out
    }

    /// Подливает нестандартные разрешения, пришедшие из профиля WebView2 (не перезатирая Sound).
    /// Возвращает список правил, которые были в `site_permissions.ini`, но отсутствовали в WebView2.
    pub fn merge_from_profile(
        &mut self,
        profile_items: Vec<(String, SitePermission, PermState)>,
    ) -> Vec<(String, SitePermission, PermState)> {
        let mut seen = BTreeSet::new();
        let mut changed = false;
        for (raw_origin, perm, state) in profile_items {
            if !perm.is_engine_permission() || state == PermState::Default {
                continue;
            }
            let Some(origin) = extract_origin(&raw_origin) else { continue };
            seen.insert((origin.clone(), perm));
            if self.get(&origin, perm) == PermState::Default {
                self.rules.entry(origin).or_default().insert(perm, state);
                changed = true;
            }
        }
        if changed {
            self.sync_cache();
            self.save();
        }
        let mut missing_in_profile = Vec::new();
        for (origin, perms) in &self.rules {
            for (&perm, &state) in perms {
                if perm.is_engine_permission()
                    && state != PermState::Default
                    && !seen.contains(&(origin.clone(), perm))
                {
                    missing_in_profile.push((origin.clone(), perm, state));
                }
            }
        }
        missing_in_profile
    }

    pub fn push_pending(&mut self, req: PendingPermissionRequest) {
        self.note_requested(&req.origin, req.kind);
        self.pending.push(req);
    }

    pub fn pending_for_tab(&self, tab_id: u64) -> Option<&PendingPermissionRequest> {
        self.pending.iter().find(|r| r.tab_id == tab_id)
    }

    pub fn pending_count_for_tab(&self, tab_id: u64) -> usize {
        self.pending.iter().filter(|r| r.tab_id == tab_id).count()
    }

    pub fn take_pending(&mut self, id: u64) -> Option<PendingPermissionRequest> {
        let idx = self.pending.iter().position(|r| r.id == id)?;
        Some(self.pending.remove(idx))
    }

    pub fn take_pending_for_tab(&mut self, tab_id: u64) -> Vec<PendingPermissionRequest> {
        let mut taken = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].tab_id == tab_id {
                taken.push(self.pending.remove(i));
            } else {
                i += 1;
            }
        }
        taken
    }

    pub fn take_all_pending(&mut self) -> Vec<PendingPermissionRequest> {
        std::mem::take(&mut self.pending)
    }

    pub fn take_pending_mismatched_origin(
        &mut self,
        tab_id: u64,
        current_url: &str,
    ) -> Vec<PendingPermissionRequest> {
        let cur = extract_origin(current_url);
        let mut taken = Vec::new();
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].tab_id == tab_id && cur.as_deref() != Some(self.pending[i].origin.as_str()) {
                taken.push(self.pending.remove(i));
            } else {
                i += 1;
            }
        }
        taken
    }
}

// ─────────── Утилиты URL и origin ───────────

/// Извлекает канонический origin (`https://www.youtube.com` или `http://localhost:3000`)
/// для `http://` и `https://` URL. Стандартные порты (`:443` / `:80`) опускаются.
pub fn extract_origin(url: &str) -> Option<String> {
    let s = url.trim();
    let (scheme, rest, default_port) = if let Some(r) = s.strip_prefix("https://") {
        ("https", r, "443")
    } else if let Some(r) = s.strip_prefix("http://") {
        ("http", r, "80")
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("").trim();
    if host_port.is_empty() {
        return None;
    }
    let (host, port) = if let Some(after_lbr) = host_port.strip_prefix('[') {
        let (h, tail) = after_lbr.split_once(']')?;
        let p = tail.strip_prefix(':').unwrap_or("");
        (format!("[{}]", h.to_ascii_lowercase()), p)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
            (h.trim().trim_matches('.').to_ascii_lowercase(), p)
        } else {
            (host_port.trim().trim_matches('.').to_ascii_lowercase(), "")
        }
    } else {
        (host_port.trim().trim_matches('.').to_ascii_lowercase(), "")
    };
    if host.is_empty() || host == "[]" {
        return None;
    }
    if port.is_empty() || port == default_port {
        Some(format!("{scheme}://{host}"))
    } else {
        Some(format!("{scheme}://{host}:{port}"))
    }
}

/// Хост без схемы и порта в нижнем регистре.
pub fn extract_host(url: &str) -> Option<String> {
    crate::cookies::extract_host(url)
}

/// Читаемое имя сайта для заголовка карточки (например, `youtube.com` или `localhost:3000`).
pub fn display_site_name(url: &str, lang: Lang) -> String {
    let s = url.trim();
    if s.is_empty() || s.starts_with("about:") || s.starts_with("data:") {
        return "Violet".to_string();
    }
    if s.starts_with("file://") {
        return lang.pick("Локальный файл", "Local file").to_string();
    }
    if let Some(origin) = extract_origin(s) {
        let rest = origin
            .strip_prefix("https://")
            .or_else(|| origin.strip_prefix("http://"))
            .unwrap_or(&origin);
        if let Some(stripped) = rest.strip_prefix("www.")
            && stripped.split(':').next().is_some_and(|h| h.contains('.'))
        {
            return stripped.to_string();
        }
        return rest.to_string();
    }
    s.to_string()
}

// ─────────── Интеграция с движком (WebView2 COM / WKWebView) ───────────

#[cfg(target_os = "windows")]
mod backend {
    use super::*;

    struct PendingDeferral {
        id: u64,
        args: ICoreWebView2PermissionRequestedEventArgs,
        deferral: ICoreWebView2Deferral,
    }

    static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

    thread_local! {
        static PENDING_DEFERRALS: RefCell<Vec<PendingDeferral>> = const { RefCell::new(Vec::new()) };
    }

    pub fn resolve_pending_request(req_id: u64, state: PermState, save_in_profile: bool) {
        let item = PENDING_DEFERRALS.with(|cell| {
            let mut list = cell.borrow_mut();
            let idx = list.iter().position(|d| d.id == req_id)?;
            Some(list.remove(idx))
        });
        let Some(item) = item else { return };
        unsafe {
            if let Ok(a3) = item.args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                let _ = a3.SetSavesInProfile(save_in_profile);
            }
            if let Ok(a2) = item.args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                let _ = a2.SetHandled(true);
            }
            let _ = item.args.SetState(state.to_webview2());
            let _ = item.deferral.Complete();
        }
    }

    pub fn cancel_all_pending_deferrals() {
        let items: Vec<PendingDeferral> = PENDING_DEFERRALS.with(|cell| cell.borrow_mut().drain(..).collect());
        for item in items {
            unsafe {
                if let Ok(a3) = item.args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                    let _ = a3.SetSavesInProfile(false);
                }
                if let Ok(a2) = item.args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                    let _ = a2.SetHandled(true);
                }
                let _ = item.args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                let _ = item.deferral.Complete();
            }
        }
    }

    pub fn hook_permission_requested<F>(webview: &WebView, tab_id: u64, rule_cache: RuleCache, on_event: F)
    where
        F: Fn(SitePermEvent) + 'static,
    {
        let handler = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            unsafe {
                let mut raw_kind = COREWEBVIEW2_PERMISSION_KIND::default();
                if args.PermissionKind(&mut raw_kind).is_err() {
                    return Ok(());
                }
                let Some(kind) = SitePermission::from_webview2(raw_kind) else {
                    return Ok(());
                };
                let mut uri_pw = PWSTR::null();
                if args.Uri(&mut uri_pw).is_err() {
                    return Ok(());
                }
                let uri = take_pwstr(uri_pw);
                let Some(origin) = extract_origin(&uri) else {
                    return Ok(());
                };
                let mut user_init = windows_core::BOOL(0);
                let _ = args.IsUserInitiated(&mut user_init);

                let cached = lookup_cached_state(&rule_cache, &origin, kind);
                if cached != PermState::Default {
                    if let Ok(a3) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                        let _ = a3.SetSavesInProfile(true);
                    }
                    if let Ok(a2) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                        let _ = a2.SetHandled(true);
                    }
                    let _ = args.SetState(cached.to_webview2());
                    on_event(SitePermEvent::Observed { origin, kind });
                    return Ok(());
                }

                if kind == SitePermission::Autoplay {
                    on_event(SitePermEvent::Observed { origin, kind });
                    return Ok(());
                }

                if let Ok(deferral) = args.GetDeferral() {
                    if let Ok(a2) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>() {
                        let _ = a2.SetHandled(true);
                    }
                    let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
                    PENDING_DEFERRALS.with(|cell| {
                        cell.borrow_mut().push(PendingDeferral {
                            id,
                            args: args.clone(),
                            deferral,
                        });
                    });
                    let site_name = display_site_name(&origin, Lang::En);
                    on_event(SitePermEvent::Requested(PendingPermissionRequest {
                        id,
                        tab_id,
                        origin,
                        site_name,
                        kind,
                        is_user_initiated: user_init.as_bool(),
                    }));
                }
            }
            Ok(())
        }));

        let mut token = 0i64;
        unsafe {
            let _ = webview.webview().add_PermissionRequested(&handler, &mut token);
        }
    }

    pub fn hook_server_cert_errors<F>(webview: &WebView, tab_id: u64, on_event: F)
    where
        F: Fn(SitePermEvent) + 'static,
    {
        let Ok(wv14) = webview.webview().cast::<ICoreWebView2_14>() else {
            return;
        };
        let handler = ServerCertificateErrorDetectedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            unsafe {
                let mut uri_pw = PWSTR::null();
                if args.RequestUri(&mut uri_pw).is_err() {
                    return Ok(());
                }
                let uri = take_pwstr(uri_pw);
                let Some(host) = extract_host(&uri) else {
                    return Ok(());
                };
                let mut err_status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                let _ = args.ErrorStatus(&mut err_status);
                let (mut subject, mut issuer) = (None, None);
                if let Ok(cert) = args.ServerCertificate() {
                    let mut pw = PWSTR::null();
                    if cert.Subject(&mut pw).is_ok() {
                        let s = take_pwstr(pw);
                        if !s.is_empty() {
                            subject = Some(s);
                        }
                    }
                    let mut pw = PWSTR::null();
                    if cert.Issuer(&mut pw).is_ok() {
                        let s = take_pwstr(pw);
                        if !s.is_empty() {
                            issuer = Some(s);
                        }
                    }
                }
                on_event(SitePermEvent::CertError {
                    tab_id,
                    info: CertErrorInfo {
                        host,
                        status: cert_error_code_label(err_status).to_string(),
                        subject,
                        issuer,
                    },
                });
            }
            Ok(())
        }));
        let mut token = 0i64;
        unsafe {
            let _ = wv14.add_ServerCertificateErrorDetected(&handler, &mut token);
        }
    }

    fn cert_error_code_label(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> &'static str {
        if status == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED {
            "CERT_EXPIRED"
        } else if status == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT {
            "CERT_NAME_MISMATCH"
        } else if status == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED {
            "CERT_REVOKED"
        } else if status == COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID {
            "CERT_INVALID"
        } else if status == COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS {
            "CLIENT_CERT_ERROR"
        } else {
            "TLS_ERROR"
        }
    }

    pub fn fetch_profile_permissions<F>(webview: &WebView, on_done: F)
    where
        F: FnOnce(SitePermEvent) + 'static,
    {
        let Some(profile4) = profile4_of(webview) else {
            return;
        };
        let mut cb = Some(on_done);
        let handler = GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(move |hr, list| {
            let mut items = Vec::new();
            if hr.is_ok()
                && let Some(list) = list
            {
                unsafe {
                    let mut count = 0u32;
                    if list.Count(&mut count).is_ok() {
                        for i in 0..count {
                            let Ok(entry) = list.GetValueAtIndex(i) else { continue };
                            let mut raw_kind = COREWEBVIEW2_PERMISSION_KIND::default();
                            let mut raw_state = COREWEBVIEW2_PERMISSION_STATE::default();
                            let mut orig_pw = PWSTR::null();
                            if entry.PermissionKind(&mut raw_kind).is_ok()
                                && entry.PermissionState(&mut raw_state).is_ok()
                                && entry.PermissionOrigin(&mut orig_pw).is_ok()
                            {
                                let origin = take_pwstr(orig_pw);
                                if let Some(kind) = SitePermission::from_webview2(raw_kind) {
                                    let state = PermState::from_webview2(raw_state);
                                    if state != PermState::Default {
                                        items.push((origin, kind, state));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(cb) = cb.take() {
                cb(SitePermEvent::ProfileLoaded(items));
            }
            Ok(())
        }));
        unsafe {
            let _ = profile4.GetNonDefaultPermissionSettings(&handler);
        }
    }

    pub fn set_profile_permission<F>(
        webview: &WebView,
        origin: &str,
        kind: SitePermission,
        state: PermState,
        on_done: F,
    ) where
        F: FnOnce(SitePermEvent) + 'static,
    {
        let Some(wv_kind) = kind.to_webview2() else {
            return;
        };
        let Some(profile4) = profile4_of(webview) else {
            return;
        };
        let origin_h = HSTRING::from(origin);
        let mut cb = Some(on_done);
        let handler = SetPermissionStateCompletedHandler::create(Box::new(move |_hr| {
            if let Some(cb) = cb.take() {
                cb(SitePermEvent::ProfileUpdated);
            }
            Ok(())
        }));
        unsafe {
            let _ = profile4.SetPermissionState(wv_kind, &origin_h, state.to_webview2(), &handler);
        }
    }

    pub fn set_tab_muted(webview: &WebView, muted: bool) {
        if let Ok(wv8) = webview.webview().cast::<ICoreWebView2_8>() {
            unsafe {
                let _ = wv8.SetIsMuted(muted);
            }
        }
    }

    fn profile4_of(webview: &WebView) -> Option<ICoreWebView2Profile4> {
        let wv13 = webview.webview().cast::<ICoreWebView2_13>().ok()?;
        let profile = unsafe { wv13.Profile().ok()? };
        profile.cast::<ICoreWebView2Profile4>().ok()
    }
}

#[cfg(not(target_os = "windows"))]
mod backend {
    use super::*;

    pub fn resolve_pending_request(_req_id: u64, _state: PermState, _save_in_profile: bool) {}
    pub fn cancel_all_pending_deferrals() {}

    pub fn hook_permission_requested<F>(_webview: &WebView, _tab_id: u64, _rule_cache: RuleCache, _on_event: F)
    where
        F: Fn(SitePermEvent) + 'static,
    {
    }

    pub fn hook_server_cert_errors<F>(_webview: &WebView, _tab_id: u64, _on_event: F)
    where
        F: Fn(SitePermEvent) + 'static,
    {
    }

    pub fn fetch_profile_permissions<F>(_webview: &WebView, on_done: F)
    where
        F: FnOnce(SitePermEvent) + 'static,
    {
        on_done(SitePermEvent::ProfileLoaded(Vec::new()));
    }

    pub fn set_profile_permission<F>(
        _webview: &WebView,
        _origin: &str,
        _kind: SitePermission,
        _state: PermState,
        on_done: F,
    ) where
        F: FnOnce(SitePermEvent) + 'static,
    {
        on_done(SitePermEvent::ProfileUpdated);
    }

    pub fn set_tab_muted(webview: &WebView, muted: bool) {
        let js = if muted {
            "(function(){window.__violetMuted=true;const apply=()=>document.querySelectorAll('audio,video').forEach(el=>{if(!el.muted){el.dataset.__vm='1';el.muted=true;}});apply();if(!window.__violetMuteObs){window.__violetMuteObs=new MutationObserver(()=>{if(window.__violetMuted)apply();});window.__violetMuteObs.observe(document.documentElement,{childList:true,subtree:true});}})();"
        } else {
            "(function(){window.__violetMuted=false;document.querySelectorAll('audio,video').forEach(el=>{if(el.dataset.__vm==='1'){el.muted=false;delete el.dataset.__vm;}});})();"
        };
        let _ = webview.evaluate_script(js);
    }
}

#[cfg(target_os = "windows")]
pub use backend::{hook_permission_requested, hook_server_cert_errors};
pub use backend::{
    cancel_all_pending_deferrals, fetch_profile_permissions, resolve_pending_request,
    set_profile_permission, set_tab_muted,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_extraction_and_site_display_names() {
        assert_eq!(
            extract_origin("https://www.youtube.com/watch?v=abc"),
            Some("https://www.youtube.com".into())
        );
        assert_eq!(
            extract_origin("https://Example.COM:443/path"),
            Some("https://example.com".into())
        );
        assert_eq!(
            extract_origin("http://localhost:3000/app"),
            Some("http://localhost:3000".into())
        );
        assert_eq!(
            extract_origin("http://example.com:80/"),
            Some("http://example.com".into())
        );
        assert_eq!(extract_origin("about:blank"), None);
        assert_eq!(extract_origin("data:text/html,hi"), None);
        assert_eq!(extract_origin("file:///C:/test.html"), None);

        assert_eq!(display_site_name("https://www.youtube.com/watch?v=1", Lang::Ru), "youtube.com");
        assert_eq!(display_site_name("http://localhost:8080/page", Lang::En), "localhost:8080");
        assert_eq!(display_site_name("about:blank", Lang::Ru), "Violet");
        assert_eq!(display_site_name("file:///C:/a.html", Lang::Ru), "Локальный файл");
        assert_eq!(display_site_name("file:///C:/a.html", Lang::En), "Local file");
    }

    #[test]
    fn toggle_semantics_and_persistence_roundtrip() {
        // Обычные разрешения: по умолчанию выкл → клик разрешает → клик блокирует → клик разрешает
        assert!(!PermState::Default.is_toggle_on(SitePermission::Microphone));
        assert_eq!(PermState::Default.toggled(SitePermission::Microphone), PermState::Allow);
        assert_eq!(PermState::Allow.toggled(SitePermission::Microphone), PermState::Deny);
        assert_eq!(PermState::Deny.toggled(SitePermission::Microphone), PermState::Allow);

        // Звук: по умолчанию вкл → клик отключает → клик включает
        assert!(PermState::Default.is_toggle_on(SitePermission::Sound));
        assert_eq!(PermState::Default.toggled(SitePermission::Sound), PermState::Deny);
        assert_eq!(PermState::Deny.toggled(SitePermission::Sound), PermState::Allow);
        assert_eq!(PermState::Allow.toggled(SitePermission::Sound), PermState::Deny);

        let mut store = SitePermissions::empty();
        store.rules.entry("https://www.youtube.com".into()).or_default().insert(
            SitePermission::Notifications,
            PermState::Allow,
        );
        store.rules.entry("https://www.youtube.com".into()).or_default().insert(
            SitePermission::Sound,
            PermState::Deny,
        );
        let ini = store.serialize();
        let parsed = SitePermissions::parse(&ini);
        assert_eq!(
            parsed.get("https://www.youtube.com", SitePermission::Notifications),
            PermState::Allow
        );
        assert_eq!(
            parsed.get("https://www.youtube.com", SitePermission::Sound),
            PermState::Deny
        );
        assert!(parsed.is_muted("https://www.youtube.com/watch?v=123"));
        assert!(!parsed.is_muted("https://example.com/"));
    }

    #[test]
    fn visible_permissions_include_primary_and_requested_extras() {
        let mut store = SitePermissions::empty();
        let origin = "https://meet.example.com";
        assert_eq!(store.visible_for_origin(origin), SitePermission::PRIMARY.to_vec());

        store.note_requested(origin, SitePermission::ClipboardRead);
        let vis = store.visible_for_origin(origin);
        assert!(vis.contains(&SitePermission::ClipboardRead));
        assert!(!vis.contains(&SitePermission::Midi));
    }

    #[test]
    fn connection_security_classifies_schemes_and_cert_errors() {
        assert_eq!(ConnectionSecurity::classify("", None), ConnectionSecurity::Internal);
        assert_eq!(ConnectionSecurity::classify("about:blank", None), ConnectionSecurity::Internal);
        assert_eq!(ConnectionSecurity::classify("file:///C:/x.html", None), ConnectionSecurity::LocalFile);
        assert_eq!(ConnectionSecurity::classify("https://youtube.com", None), ConnectionSecurity::Secure);
        assert_eq!(ConnectionSecurity::classify("http://example.com", None), ConnectionSecurity::InsecureHttp);

        let err = CertErrorInfo {
            host: "bad.example.com".into(),
            status: "CERT_EXPIRED".into(),
            subject: Some("CN=bad.example.com".into()),
            issuer: Some("CN=Test CA".into()),
        };
        assert_eq!(
            ConnectionSecurity::classify("https://bad.example.com/page", Some(&err)),
            ConnectionSecurity::CertError(err.clone())
        );
        // Ошибка от другого хоста не отравляет новый безопасный сайт
        assert_eq!(
            ConnectionSecurity::classify("https://good.example.com/", Some(&err)),
            ConnectionSecurity::Secure
        );
    }

    #[test]
    fn all_permission_keys_and_webview2_mappings_are_unique() {
        let mut keys = BTreeSet::new();
        for perm in SitePermission::ALL {
            assert!(keys.insert(perm.key()), "duplicate key {}", perm.key());
            assert_eq!(SitePermission::from_key(perm.key()), Some(perm));
            #[cfg(target_os = "windows")]
            if let Some(wv) = perm.to_webview2() {
                assert_eq!(SitePermission::from_webview2(wv), Some(perm));
            }
        }
    }

    #[test]
    fn ephemeral_store_rule_cache_is_isolated_from_regular_window() {
        let mut normal = SitePermissions::empty();
        normal.set("https://example.com", SitePermission::Camera, PermState::Allow);
        let normal_cache = normal.rule_cache();

        let mut incog = SitePermissions::ephemeral();
        let incog_cache = incog.rule_cache();

        // Создание эфемерного окна инкогнито не стирает правила обычного окна и не наследует их
        assert_eq!(
            lookup_cached_state(&normal_cache, "https://example.com", SitePermission::Camera),
            PermState::Allow
        );
        assert_eq!(
            lookup_cached_state(&incog_cache, "https://example.com", SitePermission::Camera),
            PermState::Default
        );

        // Изменения внутри инкогнито не протекают в обычное окно
        incog.set("https://example.com", SitePermission::Camera, PermState::Deny);
        assert_eq!(
            lookup_cached_state(&incog_cache, "https://example.com", SitePermission::Camera),
            PermState::Deny
        );
        assert_eq!(
            lookup_cached_state(&normal_cache, "https://example.com", SitePermission::Camera),
            PermState::Allow
        );
    }
}
