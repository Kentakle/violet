//! Менеджер загрузок браузера Violet.
//!
//! Возможности:
//! - Перехват всех загрузок WebView2 (`ICoreWebView2_4::add_DownloadStarting`) с автоматической
//!   маршрутизацией `.crx` в установщик расширений и скрытием встроенного окна Edge (`SetHandled(true)`).
//! - Пауза, возобновление, отмена, живой прогресс, сглаженная скорость и оценка оставшегося времени (ETA).
//! - Прямое скачивание по URL прямо из окна «Загрузки» (WinHTTP, поддержка редиректов и паузы через HTTP `Range`).
//! - Сохранение истории загрузок в `%LOCALAPPDATA%\Violet\downloads.tsv` с точной меткой времени
//!   (Unix UTC), благодаря чему фильтр «Только сегодняшние» проверяет реальную локальную дату и не
//!   теряет сегодняшние загрузки после закрытия и повторного открытия браузера.
//! - Системные действия Windows: открыть файл, показать в Проводнике (`/select`), отправить в Корзину
//!   (`FOF_ALLOWUNDO`), вычислить контрольную сумму SHA-256 в фоне и отображать прогресс на иконке
//!   приложения в панели задач Windows (`ITaskbarList3`).

#[cfg(target_os = "windows")]
use std::cell::RefCell;
use std::collections::HashMap;
#[cfg(target_os = "windows")]
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_DOWNLOAD_PROCESS_CRASHED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_FAILED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_HASH_MISMATCH,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_SHORT,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TRANSIENT_ERROR,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_INVALID_REQUEST,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_BAD_CONTENT,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CERTIFICATE_PROBLEM,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CROSS_ORIGIN_REDIRECT,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FAILED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNEXPECTED_RESPONSE,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN,
    COREWEBVIEW2_DOWNLOAD_STATE,
    COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
    COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
    COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED,
    ICoreWebView2_4,
    ICoreWebView2_13,
    ICoreWebView2Deferral,
    ICoreWebView2DownloadOperation,
    ICoreWebView2DownloadStartingEventArgs,
};
#[cfg(target_os = "windows")]
use webview2_com::{
    BytesReceivedChangedEventHandler, DownloadStartingEventHandler, StateChangedEventHandler,
    take_pwstr,
};
#[cfg(target_os = "windows")]
use windows::Win32::Foundation::HWND;
#[cfg(target_os = "windows")]
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_CONTENT_DISPOSITION, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_CONTENT_TYPE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOLDERID_Downloads, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog,
    IShellItem, ITaskbarList3, KNOWN_FOLDER_FLAG, SHCreateItemFromParsingName, SHFILEOPSTRUCTW,
    SHFileOperationW, SHGetKnownFolderPath, SIGDN_FILESYSPATH, ShellExecuteW, TBPF_INDETERMINATE,
    TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED, TaskbarList,
};
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
#[cfg(target_os = "windows")]
use windows_core::{BOOL, Interface, PCWSTR, PWSTR};
use wry::WebView;
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

#[cfg(target_os = "windows")]
use crate::extensions;
use crate::extensions::ExtEvent;
#[cfg(test)]
use crate::history::unix_to_datetime_with_offset;
use crate::history::{now_unix_secs, site_key_for_url, unix_to_local_datetime};
#[cfg(target_os = "windows")]
use crate::i18n;
use crate::i18n::Lang;
use crate::panel::norm;
use crate::settings::{HistoryDisplayScope, Settings};
use crate::updater::{CURRENT_VERSION, Sha256, format_bytes};

/// Максимум записей в истории загрузок на диске.
pub const MAX_DOWNLOAD_ENTRIES: usize = 2_000;
/// Задержка автосохранения `downloads.tsv` после массовых обновлений.
pub const AUTO_SAVE_DEBOUNCE: Duration = Duration::from_secs(2);
const PROGRESS_REPORT_MIN_INTERVAL: Duration = Duration::from_millis(80);

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

/// Категория файла для фильтрации и цветной иконки (как в Opera + расширенные типы).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DownloadCategory {
    Documents,
    Images,
    Media,
    Archives,
    Programs,
    Other,
}

impl DownloadCategory {
    pub fn detect(file_name: &str, mime: &str) -> Self {
        let ext = Path::new(file_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "rtf"
            | "csv" | "odt" | "ods" | "odp" | "epub" | "djvu" | "fb2" | "json" | "xml"
            | "yaml" | "yml" | "toml" | "ini" | "log" | "html" | "htm" | "css" | "js"
            | "ts" | "rs" | "py" | "c" | "cpp" | "h" | "sql" => return Self::Documents,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "tif" | "tiff"
            | "avif" | "heic" | "heif" | "psd" | "raw" | "dng" | "jfif" => return Self::Images,
            "mp4" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "m4v" | "3gp" | "ts2"
            | "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "wma" | "mid" => {
                return Self::Media;
            }
            "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "iso"
            | "cab" | "lz4" | "dmg" => return Self::Archives,
            "exe" | "msi" | "msix" | "appx" | "bat" | "cmd" | "ps1" | "com" | "scr" | "apk"
            | "deb" | "rpm" | "appimage" | "dll" | "jar" | "vbs" => return Self::Programs,
            _ => {}
        }
        let m = mime.to_ascii_lowercase();
        if m.starts_with("image/") {
            Self::Images
        } else if m.starts_with("video/") || m.starts_with("audio/") {
            Self::Media
        } else if m.starts_with("text/")
            || m.contains("pdf")
            || m.contains("word")
            || m.contains("excel")
            || m.contains("spreadsheet")
            || m.contains("presentation")
            || m.contains("document")
            || m.contains("json")
            || m.contains("xml")
        {
            Self::Documents
        } else if m.contains("zip")
            || m.contains("rar")
            || m.contains("7z")
            || m.contains("tar")
            || m.contains("gzip")
            || m.contains("compressed")
        {
            Self::Archives
        } else if m.contains("msdownload")
            || m.contains("executable")
            || m.contains("msi")
            || m.contains("android.package-archive")
        {
            Self::Programs
        } else {
            Self::Other
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::Documents => "\u{E8A5}",
            Self::Images => "\u{EB9F}",
            Self::Media => "\u{E714}",
            Self::Archives => "\u{F012}",
            Self::Programs => "\u{E74C}",
            Self::Other => "\u{E7C3}",
        }
    }

    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Documents => lang.pick("Документ", "Document"),
            Self::Images => lang.pick("Изображение", "Image"),
            Self::Media => lang.pick("Медиа", "Media"),
            Self::Archives => lang.pick("Архив", "Archive"),
            Self::Programs => lang.pick("Программа", "Program"),
            Self::Other => lang.pick("Файл", "File"),
        }
    }
}

/// Статус загрузки.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DownloadState {
    InProgress,
    Paused,
    Completed,
    Cancelled,
    Failed(String),
}

impl DownloadState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::InProgress | Self::Paused)
    }

    fn tsv_code(&self) -> String {
        match self {
            Self::InProgress => "in_progress".into(),
            Self::Paused => "paused".into(),
            Self::Completed => "completed".into(),
            Self::Cancelled => "cancelled".into(),
            Self::Failed(msg) => format!("failed:{}", clean_field(msg)),
        }
    }

    fn from_tsv(code: &str, lang: Lang) -> Self {
        let c = code.trim();
        if c == "completed" {
            Self::Completed
        } else if c == "cancelled" {
            Self::Cancelled
        } else if let Some(msg) = c.strip_prefix("failed:") {
            let m = msg.trim();
            if m.is_empty() {
                Self::Failed(lang.pick("Загрузка прервана", "Download interrupted").into())
            } else {
                Self::Failed(m.to_string())
            }
        } else {
            // Загрузки, оставшиеся активными при внезапном закрытии браузера, при новом запуске считаются прерванными
            Self::Failed(lang.pick("Прервано при закрытии браузера", "Interrupted when browser closed").into())
        }
    }
}

/// Статус вычисления SHA-256 контрольной суммы для скачанного файла.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Sha256State {
    Computing,
    Ready(String),
    Error(String),
}

/// Источник/движок активной загрузки (WebView2 COM или прямой WinHTTP-поток).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DownloadBackend {
    WebView,
    Direct,
    Historical,
}

/// Одна запись в списке загрузок.
#[derive(Clone, Debug)]
pub struct DownloadEntry {
    pub id: u64,
    pub url: String,
    pub source_url: String,
    pub file_path: PathBuf,
    pub file_name: String,
    pub mime_type: String,
    pub total_bytes: Option<u64>,
    pub received_bytes: u64,
    /// Unix timestamp старта загрузки (секунды UTC).
    pub started_at: i64,
    /// Unix timestamp завершения/отмены загрузки (секунды UTC).
    pub finished_at: Option<i64>,
    pub state: DownloadState,
    pub can_resume: bool,
    pub backend: DownloadBackend,
    /// Сглаженная скорость (байт/сек).
    pub speed_bps: f64,
    /// Оценка оставшегося времени (секунды).
    pub eta_secs: Option<u64>,
    /// Существует ли файл на диске (для завершённых загрузок).
    pub file_exists: bool,
    /// Контрольная сумма SHA-256 (вычисляется по запросу пользователя).
    pub sha256: Option<Sha256State>,
    pub(crate) last_sample_at: Option<Instant>,
    pub(crate) last_sample_bytes: u64,
}

impl DownloadEntry {
    /// Время события для сортировки, группировки по дням и проверки «Только сегодняшние».
    pub fn timestamp(&self) -> i64 {
        self.finished_at.unwrap_or(self.started_at)
    }

    pub fn is_active(&self) -> bool {
        self.state.is_active()
    }

    pub fn category(&self) -> DownloadCategory {
        DownloadCategory::detect(&self.file_name, &self.mime_type)
    }

    pub fn domain(&self) -> String {
        let src = if !self.source_url.is_empty() { &self.source_url } else { &self.url };
        let k = site_key_for_url(src);
        if k.is_empty() {
            site_key_for_url(&self.url)
        } else {
            k
        }
    }

    /// Прогресс 0.0..=1.0, если известен общий размер файла.
    pub fn progress(&self) -> Option<f32> {
        let total = self.total_bytes?;
        if total == 0 {
            return matches!(self.state, DownloadState::Completed).then_some(1.0);
        }
        Some((self.received_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }

    pub fn anim_key(&self) -> u64 {
        self.id & 0xFF_FFFF
    }

    pub fn can_open_file(&self) -> bool {
        self.state == DownloadState::Completed && self.file_exists && !self.file_path.as_os_str().is_empty()
    }

    pub fn can_retry(&self) -> bool {
        let u = self.url.trim();
        (u.starts_with("http://") || u.starts_with("https://"))
            && (!self.is_active())
            && (self.state != DownloadState::Completed || !self.file_exists)
    }

    /// Обновляет прогресс и вычисляет сглаженную скорость + ETA.
    pub fn update_progress(&mut self, received: u64, total: Option<u64>, now: Instant) {
        self.received_bytes = received;
        if let Some(t) = total
            && t > 0
        {
            self.total_bytes = Some(t);
        }
        match self.last_sample_at {
            Some(prev) => {
                let dt = now.duration_since(prev).as_secs_f64();
                if dt >= 0.2 {
                    let delta = received.saturating_sub(self.last_sample_bytes) as f64;
                    let inst_bps = delta / dt;
                    self.speed_bps = if self.speed_bps <= 1.0 {
                        inst_bps
                    } else {
                        self.speed_bps * 0.65 + inst_bps * 0.35
                    };
                    self.last_sample_at = Some(now);
                    self.last_sample_bytes = received;
                }
            }
            None => {
                self.last_sample_at = Some(now);
                self.last_sample_bytes = received;
            }
        }
        self.eta_secs = self.total_bytes.and_then(|tot| {
            if tot > self.received_bytes && self.speed_bps >= 64.0 {
                Some(((tot - self.received_bytes) as f64 / self.speed_bps).ceil() as u64)
            } else {
                None
            }
        });
    }
}

/// Сводка по текущему состоянию загрузок (для тулбара, окна загрузок и панели задач Windows).
#[derive(Clone, Debug, Default)]
pub struct DownloadSummary {
    pub active_count: usize,
    pub in_progress_count: usize,
    pub paused_count: usize,
    /// `Some(0.0..=1.0)` если известен размер хотя бы одной активной загрузки, `None` — неопределённый прогресс.
    pub progress: Option<f32>,
    pub received_active: u64,
    pub total_active: u64,
    pub total_speed_bps: f64,
    pub has_unseen_completed: bool,
    pub recent_completed_name: Option<String>,
}

/// Управляющие флаги для прямой загрузки WinHTTP.
struct DirectControl {
    pause_requested: Arc<AtomicBool>,
    cancel_requested: Arc<AtomicBool>,
}

/// Асинхронные события от WebView2, WinHTTP, системных диалогов и расчёта SHA-256.
pub enum DownloadEvent {
    /// WebView2 начал обычную (не .crx) загрузку.
    WebViewStarted {
        op_id: u64,
        tab_id: u64,
        url: String,
        file_path: PathBuf,
        mime_type: String,
        total_bytes: Option<u64>,
    },
    /// Обновление прогресса WebView2.
    WebViewProgress {
        op_id: u64,
        received: u64,
        total: Option<u64>,
    },
    /// Изменение состояния WebView2 (пауза, завершение, отмена, ошибка).
    WebViewState {
        op_id: u64,
        state: DownloadState,
        can_resume: bool,
        received: u64,
        total: Option<u64>,
        file_path: Option<PathBuf>,
    },
    /// Завершился диалог «Сохранить как…» для отложенной загрузки WebView2.
    AskSaveDone {
        req_id: u64,
        picked: Option<PathBuf>,
    },
    /// Обновление прогресса прямой загрузки по URL.
    DirectProgress {
        id: u64,
        received: u64,
        total: Option<u64>,
        file_path: Option<PathBuf>,
        mime_type: Option<String>,
    },
    /// Прямая загрузка перешла в паузу (сохранив `.part` на диске).
    DirectPaused {
        id: u64,
        received: u64,
        total: Option<u64>,
        can_resume: bool,
    },
    /// Прямая загрузка завершилась, отменена или упала с ошибкой.
    DirectFinished {
        id: u64,
        result: Result<(PathBuf, u64), DirectErr>,
    },
    /// Диалог выбора папки загрузок в «Параметры → Общие → Загрузки».
    DownloadDirPicked(Option<PathBuf>),
    /// Завершён диалог «Сохранить как…» для прямой загрузки по URL.
    DirectSavePicked {
        url: String,
        picked: Option<PathBuf>,
    },
    /// Завершён фоновый расчёт SHA-256 файла.
    Sha256Done {
        id: u64,
        result: Result<String, String>,
    },
}

#[derive(Clone, Debug)]
pub enum DirectErr {
    Cancelled,
    Failed(String),
}

/// Хранилище и менеджер загрузок Violet.
pub struct DownloadStore {
    /// Все загрузки, свежие сверху (`entries[0]` — самая новая).
    pub entries: Vec<DownloadEntry>,
    /// Есть ли недавно завершённая загрузка, которую пользователь ещё не просмотрел.
    pub unseen_completed: bool,
    /// Краткое уведомление в панели инструментов о только что завершённой загрузке `(имя, момент)`.
    pub recent_completed: Option<(String, Instant)>,
    /// Идёт ли сейчас выбор папки загрузок в системном диалоге.
    pub picking_dir: bool,
    /// Плашка уведомления `(текст, ошибка?)` вверху окна загрузок.
    pub notice: Option<(String, bool)>,
    /// Сопоставление `op_id` WebView2 → `entry.id`.
    webview_id_map: HashMap<u64, u64>,
    /// Управляющие ручки для прямых загрузок WinHTTP (`entry.id` → `DirectControl`).
    direct_ops: HashMap<u64, DirectControl>,
    /// Временные `.part`-пути для приостановленных прямых загрузок (`entry.id` → `part_path`).
    direct_parts: HashMap<u64, PathBuf>,
    next_id: u64,
    dirty_since: Option<Instant>,
    persist: bool,
}

impl DownloadStore {
    /// Пустое хранилище в памяти (без чтения и записи диска — удобно для автотестов).
    pub fn empty() -> Self {
        Self {
            entries: Vec::new(),
            unseen_completed: false,
            recent_completed: None,
            picking_dir: false,
            notice: None,
            webview_id_map: HashMap::new(),
            direct_ops: HashMap::new(),
            direct_parts: HashMap::new(),
            next_id: 1,
            dirty_since: None,
            persist: false,
        }
    }

    /// Загружает историю загрузок из `%LOCALAPPDATA%\Violet\downloads.tsv`.
    pub fn load(lang: Lang) -> Self {
        let mut store = match storage_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            Some(text) => Self::from_tsv(&text, lang),
            None => Self::empty(),
        };
        store.persist = true;
        store.refresh_file_existence();
        store
    }

    /// Восстанавливает хранилище из текста `downloads.tsv`.
    pub fn from_tsv(text: &str, lang: Lang) -> Self {
        let mut store = Self::empty();
        let mut parsed: Vec<DownloadEntry> = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.splitn(9, '\t').collect();
            if cols.len() < 7 {
                continue;
            }
            let Ok(started_at) = cols[0].trim().parse::<i64>() else { continue };
            let finished_at = cols[1].trim().parse::<i64>().ok().filter(|&v| v > 0);
            let state = DownloadState::from_tsv(cols[2], lang);
            let received_bytes = cols[3].trim().parse::<u64>().unwrap_or(0);
            let total_bytes = cols[4].trim().parse::<u64>().ok().filter(|&v| v > 0);
            let path_str = cols[5].trim();
            let url = cols[6].trim().to_string();
            let source_url = cols.get(7).map(|s| s.trim().to_string()).unwrap_or_default();
            let mime_type = cols.get(8).map(|s| s.trim().to_string()).unwrap_or_default();
            if path_str.is_empty() && url.is_empty() {
                continue;
            }
            let file_path = PathBuf::from(path_str);
            let file_name = file_name_from_path_or_url(&file_path, &url);
            let id = store.alloc_id();
            parsed.push(DownloadEntry {
                id,
                url,
                source_url,
                file_path,
                file_name,
                mime_type,
                total_bytes,
                received_bytes,
                started_at,
                finished_at,
                state,
                can_resume: false,
                backend: DownloadBackend::Historical,
                speed_bps: 0.0,
                eta_secs: None,
                file_exists: false,
                sha256: None,
                last_sample_at: None,
                last_sample_bytes: received_bytes,
            });
        }
        parsed.sort_by(|a, b| b.timestamp().cmp(&a.timestamp()));
        parsed.truncate(MAX_DOWNLOAD_ENTRIES);
        store.entries = parsed;
        store
    }

    /// Сериализует историю загрузок в `downloads.tsv`.
    pub fn to_tsv(&self) -> String {
        let mut out = String::with_capacity(self.entries.len() * 140 + 32);
        out.push_str("# Загрузки Violet v1\n");
        for e in &self.entries {
            out.push_str(&e.started_at.to_string());
            out.push('\t');
            out.push_str(&e.finished_at.unwrap_or(0).to_string());
            out.push('\t');
            out.push_str(&e.state.tsv_code());
            out.push('\t');
            out.push_str(&e.received_bytes.to_string());
            out.push('\t');
            out.push_str(&e.total_bytes.unwrap_or(0).to_string());
            out.push('\t');
            out.push_str(&clean_field(&e.file_path.to_string_lossy()));
            out.push('\t');
            out.push_str(&clean_field(&e.url));
            out.push('\t');
            out.push_str(&clean_field(&e.source_url));
            out.push('\t');
            out.push_str(&clean_field(&e.mime_type));
            out.push('\n');
        }
        out
    }

    pub fn save_now(&mut self) {
        self.dirty_since = None;
        if !self.persist {
            return;
        }
        let Some(p) = storage_path() else { return };
        let _ = write_file_atomic(&p, &self.to_tsv());
    }

    pub fn flush_if_dirty(&mut self) {
        if self.dirty_since.is_some() {
            self.save_now();
        }
    }

    pub fn check_auto_save(&mut self) {
        if let Some(since) = self.dirty_since
            && since.elapsed() >= AUTO_SAVE_DEBOUNCE
        {
            self.save_now();
        }
    }

    pub fn next_flush_time(&self) -> Option<Instant> {
        self.dirty_since.map(|t| t + AUTO_SAVE_DEBOUNCE)
    }

    fn mark_dirty(&mut self) {
        self.dirty_since.get_or_insert_with(Instant::now);
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    pub fn set_notice(&mut self, msg: impl Into<String>, is_err: bool) {
        self.notice = Some((msg.into(), is_err));
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    pub fn mark_seen(&mut self) {
        self.unseen_completed = false;
    }

    /// Проверяет, пора ли скрыть временную плашку «Скачано: …» в панели инструментов.
    pub fn expire_recent_completed(&mut self) -> bool {
        if let Some((_, at)) = &self.recent_completed
            && at.elapsed() >= Duration::from_secs(6)
        {
            self.recent_completed = None;
            return true;
        }
        false
    }

    pub fn next_banner_deadline(&self) -> Option<Instant> {
        self.recent_completed.as_ref().map(|(_, at)| *at + Duration::from_secs(6))
    }

    /// Обновляет флаг существования файлов на диске для завершённых загрузок.
    pub fn refresh_file_existence(&mut self) {
        for e in &mut self.entries {
            if e.state == DownloadState::Completed {
                e.file_exists = !e.file_path.as_os_str().is_empty() && e.file_path.is_file();
            } else {
                e.file_exists = false;
            }
        }
    }

    pub fn find(&self, id: u64) -> Option<&DownloadEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn find_mut(&mut self, id: u64) -> Option<&mut DownloadEntry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    /// Регистрирует новую запись (используется WebView2, прямой загрузкой и тестами).
    pub fn insert_entry(&mut self, mut entry: DownloadEntry) -> u64 {
        let id = self.alloc_id();
        entry.id = id;
        self.entries.insert(0, entry);
        if self.entries.len() > MAX_DOWNLOAD_ENTRIES {
            // Удаляем самые старые неактивные записи
            while self.entries.len() > MAX_DOWNLOAD_ENTRIES {
                if let Some(pos) = self.entries.iter().rposition(|e| !e.is_active()) {
                    self.entries.remove(pos);
                } else {
                    break;
                }
            }
        }
        self.save_now();
        id
    }

    /// Добавляет новую загрузку WebView2.
    pub fn on_webview_started(
        &mut self,
        op_id: u64,
        url: String,
        source_url: String,
        file_path: PathBuf,
        mime_type: String,
        total_bytes: Option<u64>,
    ) -> u64 {
        let now = now_unix_secs();
        let file_name = file_name_from_path_or_url(&file_path, &url);
        let id = self.insert_entry(DownloadEntry {
            id: 0,
            url,
            source_url,
            file_path,
            file_name,
            mime_type,
            total_bytes: total_bytes.filter(|&b| b > 0),
            received_bytes: 0,
            started_at: now,
            finished_at: None,
            state: DownloadState::InProgress,
            can_resume: true,
            backend: DownloadBackend::WebView,
            speed_bps: 0.0,
            eta_secs: None,
            file_exists: false,
            sha256: None,
            last_sample_at: Some(Instant::now()),
            last_sample_bytes: 0,
        });
        self.webview_id_map.insert(op_id, id);
        id
    }

    pub fn on_webview_progress(&mut self, op_id: u64, received: u64, total: Option<u64>) {
        let Some(&id) = self.webview_id_map.get(&op_id) else { return };
        if let Some(e) = self.find_mut(id) {
            e.update_progress(received, total, Instant::now());
        }
    }

    pub fn on_webview_state(
        &mut self,
        op_id: u64,
        state: DownloadState,
        can_resume: bool,
        received: u64,
        total: Option<u64>,
        file_path: Option<PathBuf>,
        overlay_open: bool,
    ) {
        let Some(&id) = self.webview_id_map.get(&op_id) else { return };
        let mut completed_name = None;
        let mut should_drop_op = false;
        if let Some(e) = self.find_mut(id) {
            e.received_bytes = received.max(e.received_bytes);
            if let Some(t) = total
                && t > 0
            {
                e.total_bytes = Some(t);
            }
            if let Some(fp) = file_path
                && !fp.as_os_str().is_empty()
            {
                e.file_name = file_name_from_path_or_url(&fp, &e.url);
                e.file_path = fp;
            }
            e.can_resume = can_resume;
            match &state {
                DownloadState::InProgress => {
                    e.last_sample_at = Some(Instant::now());
                    e.last_sample_bytes = e.received_bytes;
                }
                DownloadState::Paused => {
                    e.speed_bps = 0.0;
                    e.eta_secs = None;
                }
                DownloadState::Completed => {
                    e.speed_bps = 0.0;
                    e.eta_secs = None;
                    e.finished_at = Some(now_unix_secs());
                    if let Ok(meta) = std::fs::metadata(&e.file_path) {
                        e.received_bytes = meta.len();
                        e.total_bytes = Some(meta.len());
                        e.file_exists = meta.is_file();
                    } else {
                        e.file_exists = e.file_path.is_file();
                    }
                    e.can_resume = false;
                    completed_name = Some(e.file_name.clone());
                    should_drop_op = true;
                }
                DownloadState::Cancelled => {
                    e.speed_bps = 0.0;
                    e.eta_secs = None;
                    e.finished_at = Some(now_unix_secs());
                    e.can_resume = false;
                    e.file_exists = false;
                    should_drop_op = true;
                }
                DownloadState::Failed(_) => {
                    e.speed_bps = 0.0;
                    e.eta_secs = None;
                    e.finished_at = Some(now_unix_secs());
                    e.file_exists = false;
                    if !can_resume {
                        should_drop_op = true;
                    }
                }
            }
            e.state = state;
        }
        if should_drop_op {
            self.webview_id_map.remove(&op_id);
            drop_webview_op(op_id);
        }
        if let Some(name) = completed_name {
            if !overlay_open {
                self.unseen_completed = true;
                self.recent_completed = Some((name, Instant::now()));
            }
        }
        self.save_now();
    }

    /// Ставит загрузку на паузу (WebView2 или Direct).
    pub fn pause(&mut self, id: u64) -> bool {
        let Some(backend) = self.find(id).filter(|e| e.state == DownloadState::InProgress).map(|e| e.backend) else {
            return false;
        };
        match backend {
            DownloadBackend::WebView => {
                if let Some((&op_id, _)) = self.webview_id_map.iter().find(|&(_, &eid)| eid == id) {
                    return pause_webview_op(op_id);
                }
                false
            }
            DownloadBackend::Direct => {
                if let Some(ctl) = self.direct_ops.get(&id) {
                    ctl.pause_requested.store(true, Ordering::Relaxed);
                    return true;
                }
                false
            }
            DownloadBackend::Historical => false,
        }
    }

    /// Возобновляет приостановленную загрузку.
    pub fn resume(
        &mut self,
        id: u64,
        lang: Lang,
        emit: impl Fn(DownloadEvent) + Send + Sync + 'static,
    ) -> bool {
        let Some((backend, can_resume, state)) =
            self.find(id).map(|e| (e.backend, e.can_resume, e.state.clone()))
        else {
            return false;
        };
        if !can_resume || !matches!(state, DownloadState::Paused | DownloadState::Failed(_)) {
            return false;
        }
        match backend {
            DownloadBackend::WebView => {
                if let Some((&op_id, _)) = self.webview_id_map.iter().find(|&(_, &eid)| eid == id) {
                    return resume_webview_op(op_id);
                }
                false
            }
            DownloadBackend::Direct => {
                let Some((url, target_path)) = self.find(id).map(|e| (e.url.clone(), e.file_path.clone())) else {
                    return false;
                };
                let part_path = self
                    .direct_parts
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| make_part_path(&target_path));
                let resume_from = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
                if let Some(entry) = self.find_mut(id) {
                    entry.state = DownloadState::InProgress;
                    entry.last_sample_at = Some(Instant::now());
                    entry.last_sample_bytes = resume_from;
                }
                self.spawn_direct_worker(id, url, target_path, part_path, resume_from, lang, emit);
                true
            }
            DownloadBackend::Historical => false,
        }
    }

    /// Отменяет активную загрузку (WebView2 или Direct).
    pub fn cancel(&mut self, id: u64) -> bool {
        let Some(entry) = self.find(id) else { return false };
        if !entry.is_active() {
            return false;
        }
        let backend = entry.backend;
        let state = entry.state.clone();
        match backend {
            DownloadBackend::WebView => {
                if let Some((&op_id, _)) = self.webview_id_map.iter().find(|&(_, &eid)| eid == id) {
                    return cancel_webview_op(op_id);
                }
                false
            }
            DownloadBackend::Direct => {
                if let Some(ctl) = self.direct_ops.get(&id) {
                    ctl.cancel_requested.store(true, Ordering::Relaxed);
                    return true;
                }
                // Если прямая загрузка на паузе (поток уже завершён) — отменяем сразу и чистим .part
                if state == DownloadState::Paused {
                    if let Some(part) = self.direct_parts.remove(&id) {
                        let _ = std::fs::remove_file(part);
                    }
                    if let Some(e) = self.find_mut(id) {
                        e.state = DownloadState::Cancelled;
                        e.can_resume = false;
                        e.speed_bps = 0.0;
                        e.eta_secs = None;
                        e.finished_at = Some(now_unix_secs());
                    }
                    self.save_now();
                    return true;
                }
                false
            }
            DownloadBackend::Historical => false,
        }
    }

    /// Ставит на паузу все текущие загрузки.
    pub fn pause_all(&mut self) -> usize {
        let ids: Vec<u64> = self
            .entries
            .iter()
            .filter(|e| e.state == DownloadState::InProgress)
            .map(|e| e.id)
            .collect();
        let mut count = 0;
        for id in ids {
            if self.pause(id) {
                count += 1;
            }
        }
        count
    }

    /// Возобновляет все приостановленные загрузки.
    pub fn resume_all(&mut self, lang: Lang, emit: impl Fn(DownloadEvent) + Clone + Send + Sync + 'static) -> usize {
        let ids: Vec<u64> = self
            .entries
            .iter()
            .filter(|e| e.state == DownloadState::Paused && e.can_resume)
            .map(|e| e.id)
            .collect();
        let mut count = 0;
        for id in ids {
            if self.resume(id, lang, emit.clone()) {
                count += 1;
            }
        }
        count
    }

    /// Запускает прямую загрузку по HTTP/HTTPS URL (для кнопки «+ По ссылке» и «Повторить»).
    pub fn start_direct_download(
        &mut self,
        url: String,
        target_path: PathBuf,
        source_url: String,
        lang: Lang,
        emit: impl Fn(DownloadEvent) + Send + Sync + 'static,
    ) -> u64 {
        let now = now_unix_secs();
        let file_name = file_name_from_path_or_url(&target_path, &url);
        let part_path = make_part_path(&target_path);
        let id = self.insert_entry(DownloadEntry {
            id: 0,
            url: url.clone(),
            source_url,
            file_path: target_path.clone(),
            file_name,
            mime_type: String::new(),
            total_bytes: None,
            received_bytes: 0,
            started_at: now,
            finished_at: None,
            state: DownloadState::InProgress,
            can_resume: true,
            backend: DownloadBackend::Direct,
            speed_bps: 0.0,
            eta_secs: None,
            file_exists: false,
            sha256: None,
            last_sample_at: Some(Instant::now()),
            last_sample_bytes: 0,
        });
        self.direct_parts.insert(id, part_path.clone());
        self.spawn_direct_worker(id, url, target_path, part_path, 0, lang, emit);
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_direct_worker(
        &mut self,
        id: u64,
        url: String,
        target_path: PathBuf,
        part_path: PathBuf,
        resume_from: u64,
        lang: Lang,
        emit: impl Fn(DownloadEvent) + Send + Sync + 'static,
    ) {
        let pause_flag = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        self.direct_ops.insert(
            id,
            DirectControl {
                pause_requested: Arc::clone(&pause_flag),
                cancel_requested: Arc::clone(&cancel_flag),
            },
        );
        let _ = std::thread::Builder::new().name("violet-download".into()).spawn(move || {
            run_direct_download(
                id,
                &url,
                target_path,
                part_path,
                resume_from,
                &pause_flag,
                &cancel_flag,
                lang,
                &emit,
            );
        });
    }

    pub fn on_direct_progress(
        &mut self,
        id: u64,
        received: u64,
        total: Option<u64>,
        file_path: Option<PathBuf>,
        mime_type: Option<String>,
    ) {
        let mut dirty = false;
        if let Some(e) = self.find_mut(id) {
            if let Some(fp) = file_path
                && !fp.as_os_str().is_empty()
                && fp != e.file_path
            {
                e.file_name = file_name_from_path_or_url(&fp, &e.url);
                e.file_path = fp;
                dirty = true;
            }
            if let Some(m) = mime_type
                && !m.is_empty()
            {
                e.mime_type = m;
            }
            e.update_progress(received, total, Instant::now());
        }
        if dirty {
            self.mark_dirty();
        }
    }

    pub fn on_direct_paused(&mut self, id: u64, received: u64, total: Option<u64>, can_resume: bool) {
        self.direct_ops.remove(&id);
        if let Some(e) = self.find_mut(id) {
            e.received_bytes = received;
            if let Some(t) = total
                && t > 0
            {
                e.total_bytes = Some(t);
            }
            e.state = DownloadState::Paused;
            e.can_resume = can_resume;
            e.speed_bps = 0.0;
            e.eta_secs = None;
        }
        self.mark_dirty();
    }

    pub fn on_direct_finished(
        &mut self,
        id: u64,
        result: Result<(PathBuf, u64), DirectErr>,
        overlay_open: bool,
    ) {
        self.direct_ops.remove(&id);
        self.direct_parts.remove(&id);
        let mut completed_name = None;
        if let Some(e) = self.find_mut(id) {
            e.speed_bps = 0.0;
            e.eta_secs = None;
            e.finished_at = Some(now_unix_secs());
            e.can_resume = false;
            match result {
                Ok((final_path, size)) => {
                    e.file_name = file_name_from_path_or_url(&final_path, &e.url);
                    e.file_path = final_path;
                    e.received_bytes = size;
                    e.total_bytes = Some(size);
                    e.file_exists = e.file_path.is_file();
                    e.state = DownloadState::Completed;
                    completed_name = Some(e.file_name.clone());
                }
                Err(DirectErr::Cancelled) => {
                    e.file_exists = false;
                    e.state = DownloadState::Cancelled;
                }
                Err(DirectErr::Failed(msg)) => {
                    e.file_exists = false;
                    e.state = DownloadState::Failed(msg);
                }
            }
        }
        if let Some(name) = completed_name
            && !overlay_open
        {
            self.unseen_completed = true;
            self.recent_completed = Some((name, Instant::now()));
        }
        self.save_now();
    }

    /// Отменяет только загрузки и отложенные диалоги конкретного окна (не трогая другие открытые окна).
    pub fn cancel_window_on_exit(&mut self, window_key: u64) {
        for ctl in self.direct_ops.values() {
            ctl.cancel_requested.store(true, Ordering::Relaxed);
        }
        self.direct_ops.clear();
        for part in self.direct_parts.values() {
            let _ = std::fs::remove_file(part);
        }
        self.direct_parts.clear();
        for (op_id, _) in self.webview_id_map.drain() {
            cancel_webview_op(op_id);
            drop_webview_op(op_id);
        }
        cancel_pending_deferrals_for_window(window_key);
    }

    /// Отменяет все активные прямые загрузки при выходе из браузера.
    #[allow(dead_code)]
    pub fn cancel_all_on_exit(&mut self) {
        for ctl in self.direct_ops.values() {
            ctl.cancel_requested.store(true, Ordering::Relaxed);
        }
        self.direct_ops.clear();
        for part in self.direct_parts.values() {
            let _ = std::fs::remove_file(part);
        }
        self.direct_parts.clear();
        cancel_all_pending_deferrals();
        drop_all_webview_ops();
    }

    /// Удаляет одну запись из списка (не удаляя файл с диска). Активную предварительно отменяет.
    pub fn remove_entry(&mut self, id: u64) -> bool {
        if self.find(id).is_some_and(DownloadEntry::is_active) {
            self.cancel(id);
        }
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() != before {
            self.save_now();
            true
        } else {
            false
        }
    }

    /// Очищает все завершённые, отменённые и ошибочные записи (активные не трогает).
    pub fn clear_finished(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(DownloadEntry::is_active);
        let removed = before - self.entries.len();
        if removed > 0 {
            self.save_now();
        }
        removed
    }

    /// Удаляет из списка записи, файлы которых уже удалены/перемещены с диска.
    pub fn remove_missing_files(&mut self) -> usize {
        self.refresh_file_existence();
        let before = self.entries.len();
        self.entries
            .retain(|e| e.is_active() || e.state != DownloadState::Completed || e.file_exists);
        let removed = before - self.entries.len();
        if removed > 0 {
            self.save_now();
        }
        removed
    }

    pub fn missing_files_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.state == DownloadState::Completed && !e.file_exists)
            .count()
    }

    pub fn finished_count(&self) -> usize {
        self.entries.iter().filter(|e| !e.is_active()).count()
    }

    /// Фильтрует список загрузок по настройкам «Все / Только сегодняшние» и «Последние N»
    /// с проверкой локального календарного дня по временной метке `entry.timestamp()`.
    ///
    /// Записи в `self.entries` и в `downloads.tsv` при этом не удаляются: после перезапуска
    /// браузера в тот же день сегодняшние загрузки по-прежнему совпадают по дате и отображаются.
    pub fn visible_indices(&self, scope: HistoryDisplayScope, limit: u32, now: i64) -> Vec<usize> {
        let today = unix_to_local_datetime(now).date_key();
        self.filter_indices_by_date(scope, limit, |ts| unix_to_local_datetime(ts).date_key() == today)
    }

    /// Детерминированный вариант `visible_indices` с явным смещением часового пояса (для тестов).
    #[cfg(test)]
    pub fn visible_indices_with_offset(
        &self,
        scope: HistoryDisplayScope,
        limit: u32,
        now: i64,
        offset_secs: i64,
    ) -> Vec<usize> {
        let today = unix_to_datetime_with_offset(now, offset_secs).date_key();
        self.filter_indices_by_date(scope, limit, |ts| {
            unix_to_datetime_with_offset(ts, offset_secs).date_key() == today
        })
    }

    fn filter_indices_by_date(
        &self,
        scope: HistoryDisplayScope,
        limit: u32,
        is_today: impl Fn(i64) -> bool,
    ) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| match scope {
                HistoryDisplayScope::All => true,
                HistoryDisplayScope::TodayOnly => e.is_active() || is_today(e.timestamp()),
            })
            .map(|(i, _)| i)
            .collect();
        if limit > 0 {
            let cap = limit as usize;
            if out.len() > cap {
                // Активные загрузки всегда остаются в видимых, даже если их больше лимита
                let mut kept = Vec::with_capacity(out.len().min(cap + 4));
                for &idx in &out {
                    if self.entries[idx].is_active() || kept.len() < cap {
                        kept.push(idx);
                    }
                }
                out = kept;
            }
        }
        out
    }

    /// Поиск по всем загрузкам (имя, домен, URL, путь, категория).
    pub fn search_indices(&self, query: &str, lang: Lang) -> Vec<usize> {
        let words: Vec<String> = norm(query).split_whitespace().map(String::from).collect();
        if words.is_empty() {
            return (0..self.entries.len()).collect();
        }
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let hay = norm(&format!(
                    "{} {} {} {} {}",
                    e.file_name,
                    e.url,
                    e.source_url,
                    e.file_path.to_string_lossy(),
                    e.category().label(lang)
                ));
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Сводка по текущим активным загрузкам.
    pub fn summary(&self) -> DownloadSummary {
        let mut sum = DownloadSummary {
            has_unseen_completed: self.unseen_completed,
            recent_completed_name: self.recent_completed.as_ref().map(|(n, _)| n.clone()),
            ..DownloadSummary::default()
        };
        let mut known_total = 0u64;
        let mut known_received = 0u64;
        let mut has_known_total = false;
        for e in &self.entries {
            match e.state {
                DownloadState::InProgress => {
                    sum.active_count += 1;
                    sum.in_progress_count += 1;
                    sum.total_speed_bps += e.speed_bps;
                }
                DownloadState::Paused => {
                    sum.active_count += 1;
                    sum.paused_count += 1;
                }
                _ => continue,
            }
            sum.received_active = sum.received_active.saturating_add(e.received_bytes);
            if let Some(tot) = e.total_bytes
                && tot > 0
            {
                has_known_total = true;
                known_total = known_total.saturating_add(tot);
                known_received = known_received.saturating_add(e.received_bytes.min(tot));
            }
        }
        sum.total_active = known_total;
        if has_known_total && known_total > 0 {
            sum.progress = Some((known_received as f64 / known_total as f64).clamp(0.0, 1.0) as f32);
        }
        sum
    }
}

// ─────────── Конфигурация хука WebView2 и реестр активных COM-операций ───────────

#[derive(Clone, Default)]
struct HookConfig {
    download_dir: String,
    ask_path: bool,
}

static HOOK_CFG: RwLock<Option<HookConfig>> = RwLock::new(None);

/// Синхронизирует настройки папки загрузок и запроса места сохранения с обработчиками WebView2.
pub fn sync_hook_config(s: &Settings) {
    if let Ok(mut g) = HOOK_CFG.write() {
        *g = Some(HookConfig {
            download_dir: s.download_dir.clone(),
            ask_path: s.download_ask_path,
        });
    }
}

fn current_hook_config() -> HookConfig {
    HOOK_CFG
        .read()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default()
}

#[cfg(not(target_os = "windows"))]
pub fn current_download_dir() -> PathBuf {
    let cfg = current_hook_config();
    effective_downloads_dir(&cfg.download_dir)
}

#[cfg(not(target_os = "windows"))]
pub fn next_op_id() -> u64 {
    NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed)
}

#[cfg(target_os = "windows")]
mod win_webview {
    use super::*;

    struct PendingAskDownload {
        window_key: u64,
        args: ICoreWebView2DownloadStartingEventArgs,
        op: ICoreWebView2DownloadOperation,
        deferral: ICoreWebView2Deferral,
        tab_id: u64,
        url: String,
        mime_type: String,
        total_bytes: Option<u64>,
    }

    thread_local! {
        static LIVE_WEBVIEW_OPS: RefCell<HashMap<u64, ICoreWebView2DownloadOperation>> =
            RefCell::new(HashMap::new());
        static PENDING_ASK_DOWNLOADS: RefCell<HashMap<u64, PendingAskDownload>> =
            RefCell::new(HashMap::new());
    }

    pub fn apply_default_download_folder(webview: &WebView, custom_dir: &str) {
        let dir = effective_downloads_dir(custom_dir);
        let _ = std::fs::create_dir_all(&dir);
        let Ok(wv13) = webview.webview().cast::<ICoreWebView2_13>() else { return };
        let Ok(profile) = (unsafe { wv13.Profile() }) else { return };
        let wide = wide_z(&dir.to_string_lossy());
        unsafe {
            let _ = profile.SetDefaultDownloadFolderPath(PCWSTR(wide.as_ptr()));
        }
    }

    pub fn hook_downloads(
        webview: &WebView,
        tab_id: u64,
        window_key: u64,
        incognito: bool,
        emit_dl: impl Fn(DownloadEvent) + Clone + Send + 'static,
        emit_ext: impl Fn(ExtEvent) + Clone + Send + 'static,
    ) {
        let Ok(wv4) = webview.webview().cast::<ICoreWebView2_4>() else { return };
        let handler = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            unsafe {
                let Ok(op) = args.DownloadOperation() else { return Ok(()) };
                let mut mime_pw = PWSTR::null();
                let mime = if op.MimeType(&mut mime_pw).is_ok() { take_pwstr(mime_pw) } else { String::new() };
                let mut uri_pw = PWSTR::null();
                let uri = if op.Uri(&mut uri_pw).is_ok() { take_pwstr(uri_pw) } else { String::new() };
                let mut path_pw = PWSTR::null();
                let default_path =
                    if args.ResultFilePath(&mut path_pw).is_ok() { take_pwstr(path_pw) } else { String::new() };

                let cfg = current_hook_config();
                if !incognito && extensions::is_crx_download(&mime, &uri, &default_path) {
                    extensions::handle_crx_download(&args, &op, &emit_ext);
                    return Ok(());
                }

                let mut total_raw = 0i64;
                let total_bytes = if op.TotalBytesToReceive(&mut total_raw).is_ok() && total_raw > 0 {
                    Some(total_raw as u64)
                } else {
                    None
                };
                let mut cd_pw = PWSTR::null();
                let content_disp =
                    if op.ContentDisposition(&mut cd_pw).is_ok() { take_pwstr(cd_pw) } else { String::new() };

                let suggested_name = choose_suggested_filename(&default_path, &content_disp, &uri);
                let base_dir = effective_downloads_dir(&cfg.download_dir);
                let _ = std::fs::create_dir_all(&base_dir);

                let _ = args.SetHandled(true);

                if cfg.ask_path {
                    if let Ok(deferral) = args.GetDeferral() {
                        let req_id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
                        PENDING_ASK_DOWNLOADS.with(|map| {
                            map.borrow_mut().insert(
                                req_id,
                                PendingAskDownload {
                                    window_key,
                                    args,
                                    op,
                                    deferral,
                                    tab_id,
                                    url: uri,
                                    mime_type: mime,
                                    total_bytes,
                                },
                            );
                        });
                        let emit_done = emit_dl.clone();
                        let lang = i18n::current();
                        pick_save_path_async(base_dir, suggested_name, lang, move |picked| {
                            emit_done(DownloadEvent::AskSaveDone { req_id, picked });
                        });
                        return Ok(());
                    }
                }

                let target = unique_download_path(&base_dir, &suggested_name);
                let wide = wide_z(&target.to_string_lossy());
                let _ = args.SetResultFilePath(PCWSTR(wide.as_ptr()));
                attach_webview_download(op, tab_id, uri, target, mime, total_bytes, emit_dl.clone());
            }
            Ok(())
        }));
        let mut token = 0i64;
        unsafe {
            let _ = wv4.add_DownloadStarting(&handler, &mut token);
        }
    }

    pub fn complete_ask_save(
        req_id: u64,
        picked: Option<PathBuf>,
        emit_dl: impl Fn(DownloadEvent) + Clone + Send + 'static,
    ) {
        let pending = PENDING_ASK_DOWNLOADS.with(|map| map.borrow_mut().remove(&req_id));
        let Some(p) = pending else { return };
        unsafe {
            match picked {
                Some(path) => {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let wide = wide_z(&path.to_string_lossy());
                    let _ = p.args.SetResultFilePath(PCWSTR(wide.as_ptr()));
                    attach_webview_download(p.op, p.tab_id, p.url, path, p.mime_type, p.total_bytes, emit_dl);
                }
                None => {
                    let _ = p.args.SetCancel(true);
                }
            }
            let _ = p.deferral.Complete();
        }
    }

    unsafe fn attach_webview_download(
        op: ICoreWebView2DownloadOperation,
        tab_id: u64,
        url: String,
        file_path: PathBuf,
        mime_type: String,
        total_bytes: Option<u64>,
        emit_dl: impl Fn(DownloadEvent) + Clone + Send + 'static,
    ) {
        let op_id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
        LIVE_WEBVIEW_OPS.with(|map| {
            map.borrow_mut().insert(op_id, op.clone());
        });
        emit_dl(DownloadEvent::WebViewStarted {
            op_id,
            tab_id,
            url,
            file_path,
            mime_type,
            total_bytes,
        });

        let emit_prog = emit_dl.clone();
        let mut last_report = Instant::now() - PROGRESS_REPORT_MIN_INTERVAL;
        let bytes_handler = BytesReceivedChangedEventHandler::create(Box::new(move |op_opt, _| {
            let Some(op) = op_opt else { return Ok(()) };
            let now = Instant::now();
            if now.duration_since(last_report) < PROGRESS_REPORT_MIN_INTERVAL {
                return Ok(());
            }
            last_report = now;
            unsafe {
                let mut rec = 0i64;
                let mut tot = 0i64;
                let received = if op.BytesReceived(&mut rec).is_ok() && rec > 0 { rec as u64 } else { 0 };
                let total = if op.TotalBytesToReceive(&mut tot).is_ok() && tot > 0 { Some(tot as u64) } else { None };
                emit_prog(DownloadEvent::WebViewProgress { op_id, received, total });
            }
            Ok(())
        }));

        let emit_st = emit_dl;
        let state_handler = StateChangedEventHandler::create(Box::new(move |op_opt, _| {
            let Some(op) = op_opt else { return Ok(()) };
            unsafe {
                let mut st = COREWEBVIEW2_DOWNLOAD_STATE::default();
                if op.State(&mut st).is_err() {
                    return Ok(());
                }
                let mut rec = 0i64;
                let mut tot = 0i64;
                let received = if op.BytesReceived(&mut rec).is_ok() && rec > 0 { rec as u64 } else { 0 };
                let total = if op.TotalBytesToReceive(&mut tot).is_ok() && tot > 0 { Some(tot as u64) } else { None };
                let mut can_res = BOOL::default();
                let can_resume = op.CanResume(&mut can_res).is_ok() && can_res.as_bool();
                let mut path_pw = PWSTR::null();
                let fp = if op.ResultFilePath(&mut path_pw).is_ok() {
                    let s = take_pwstr(path_pw);
                    (!s.is_empty()).then(|| PathBuf::from(s))
                } else {
                    None
                };

                let mapped = if st == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
                    DownloadState::InProgress
                } else if st == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                    DownloadState::Completed
                } else if st == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
                    let _ = op.InterruptReason(&mut reason);
                    if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED {
                        DownloadState::Paused
                    } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED {
                        DownloadState::Cancelled
                    } else {
                        DownloadState::Failed(interrupt_reason_text(reason, i18n::current()).into())
                    }
                } else {
                    return Ok(());
                };
                emit_st(DownloadEvent::WebViewState {
                    op_id,
                    state: mapped,
                    can_resume,
                    received,
                    total,
                    file_path: fp,
                });
            }
            Ok(())
        }));

        unsafe {
            let mut t1 = 0i64;
            let mut t2 = 0i64;
            let _ = op.add_BytesReceivedChanged(&bytes_handler, &mut t1);
            let _ = op.add_StateChanged(&state_handler, &mut t2);
        }
    }

    pub fn pause_webview_op(op_id: u64) -> bool {
        LIVE_WEBVIEW_OPS.with(|map| map.borrow().get(&op_id).is_some_and(|op| unsafe { op.Pause() }.is_ok()))
    }

    pub fn resume_webview_op(op_id: u64) -> bool {
        LIVE_WEBVIEW_OPS.with(|map| map.borrow().get(&op_id).is_some_and(|op| unsafe { op.Resume() }.is_ok()))
    }

    pub fn cancel_webview_op(op_id: u64) -> bool {
        LIVE_WEBVIEW_OPS.with(|map| map.borrow().get(&op_id).is_some_and(|op| unsafe { op.Cancel() }.is_ok()))
    }

    pub fn drop_webview_op(op_id: u64) {
        LIVE_WEBVIEW_OPS.with(|map| {
            map.borrow_mut().remove(&op_id);
        });
    }

    pub fn drop_all_webview_ops() {
        LIVE_WEBVIEW_OPS.with(|map| {
            map.borrow_mut().clear();
        });
    }

    pub fn cancel_pending_deferrals_for_window(window_key: u64) {
        PENDING_ASK_DOWNLOADS.with(|map| {
            let mut m = map.borrow_mut();
            let keys: Vec<u64> = m
                .iter()
                .filter_map(|(&k, v)| (v.window_key == window_key).then_some(k))
                .collect();
            for k in keys {
                if let Some(p) = m.remove(&k) {
                    unsafe {
                        let _ = p.args.SetCancel(true);
                        let _ = p.deferral.Complete();
                    }
                }
            }
        });
    }

    pub fn cancel_all_pending_deferrals() {
        PENDING_ASK_DOWNLOADS.with(|map| {
            let drained: Vec<PendingAskDownload> = map.borrow_mut().drain().map(|(_, v)| v).collect();
            for p in drained {
                unsafe {
                    let _ = p.args.SetCancel(true);
                    let _ = p.deferral.Complete();
                }
            }
        });
    }

    fn interrupt_reason_text(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON, lang: Lang) -> &'static str {
        if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE {
            lang.pick("Недостаточно места на диске", "Not enough disk space")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED {
            lang.pick("Нет доступа к папке сохранения", "Access denied to destination folder")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NAME_TOO_LONG {
            lang.pick("Слишком длинное имя файла", "File name is too long")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_LARGE {
            lang.pick("Файл слишком велик для файловой системы", "File is too large for filesystem")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_MALICIOUS
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_SECURITY_CHECK_FAILED
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY
        {
            lang.pick("Заблокировано проверкой безопасности", "Blocked by security check")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED {
            lang.pick("Нет подключения к сети", "Network disconnected")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT {
            lang.pick("Превышено время ожидания сети", "Network timed out")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN {
            lang.pick("Сервер недоступен", "Server unreachable")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_INVALID_REQUEST
        {
            lang.pick("Ошибка сети", "Network error")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FORBIDDEN {
            lang.pick("Доступ запрещён сервером (403)", "Forbidden by server (403)")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNAUTHORIZED {
            lang.pick("Требуется авторизация на сайте (401)", "Authorization required (401)")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_BAD_CONTENT {
            lang.pick("Файл не найден на сервере", "File not found on server")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CERTIFICATE_PROBLEM {
            lang.pick("Ошибка сертификата сервера", "Server certificate error")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_FAILED
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_UNEXPECTED_RESPONSE
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CROSS_ORIGIN_REDIRECT
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE
        {
            lang.pick("Ошибка ответа сервера", "Server error")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_FAILED
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TRANSIENT_ERROR
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_TOO_SHORT
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_HASH_MISMATCH
        {
            lang.pick("Ошибка записи файла", "File write error")
        } else if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_DOWNLOAD_PROCESS_CRASHED
            || reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_SHUTDOWN
        {
            lang.pick("Загрузка прервана", "Download interrupted")
        } else {
            lang.pick("Загрузка не удалась", "Download failed")
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod win_webview {
    use super::*;

    pub fn apply_default_download_folder(_webview: &WebView, custom_dir: &str) {
        let dir = effective_downloads_dir(custom_dir);
        let _ = std::fs::create_dir_all(&dir);
    }

    pub fn hook_downloads(
        _webview: &WebView,
        _tab_id: u64,
        _window_key: u64,
        _incognito: bool,
        _emit_dl: impl Fn(DownloadEvent) + Clone + Send + 'static,
        _emit_ext: impl Fn(ExtEvent) + Clone + Send + 'static,
    ) {
    }

    pub fn complete_ask_save(
        _req_id: u64,
        _picked: Option<PathBuf>,
        _emit_dl: impl Fn(DownloadEvent) + Clone + Send + 'static,
    ) {
    }

    pub fn pause_webview_op(_op_id: u64) -> bool {
        false
    }
    pub fn resume_webview_op(_op_id: u64) -> bool {
        false
    }
    pub fn cancel_webview_op(_op_id: u64) -> bool {
        false
    }
    pub fn drop_webview_op(_op_id: u64) {}
    pub fn drop_all_webview_ops() {}
    pub fn cancel_pending_deferrals_for_window(_window_key: u64) {}
    pub fn cancel_all_pending_deferrals() {}
}

#[cfg(target_os = "windows")]
pub use win_webview::hook_downloads;
pub use win_webview::{apply_default_download_folder, cancel_all_pending_deferrals, complete_ask_save};
use win_webview::{
    cancel_pending_deferrals_for_window, cancel_webview_op, drop_all_webview_ops, drop_webview_op,
    pause_webview_op, resume_webview_op,
};

// ─────────── Прямая загрузка по URL (WinHTTP на Windows / Security.framework на macOS) ───────────

#[cfg(target_os = "windows")]
struct HInternet(*mut c_void);

#[cfg(target_os = "windows")]
impl Drop for HInternet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn parse_http_url(url: &str) -> Option<(bool, &str, u16, &str)> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return None;
    };
    let rest = rest.split('#').next().unwrap_or(rest);
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if https { 443 } else { 80 };
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let h = &authority[1..end];
        let after = &authority[end + 1..];
        let p = after
            .strip_prefix(':')
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(default_port);
        (h, p)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().ok()?),
            None => (authority, default_port),
        }
    };
    if host.is_empty() {
        return None;
    }
    Some((https, host, port, path))
}

/// Нормализует введённую пользователем ссылку для прямой загрузки (`example.com/a.zip` → `https://example.com/a.zip`).
pub fn normalize_download_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.contains("://") {
        return None;
    } else if trimmed.contains('.') {
        format!("https://{trimmed}")
    } else {
        return None;
    };
    parse_http_url(&candidate)?;
    Some(candidate)
}

#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
fn run_direct_download(
    id: u64,
    url: &str,
    mut target_path: PathBuf,
    part_path: PathBuf,
    mut resume_from: u64,
    pause_flag: &AtomicBool,
    cancel_flag: &AtomicBool,
    lang: Lang,
    emit: &(impl Fn(DownloadEvent) + Send + Sync),
) {
    let Some((https, host, port, path)) = parse_http_url(url) else {
        emit(DownloadEvent::DirectFinished {
            id,
            result: Err(DirectErr::Failed(
                lang.pick("Некорректный адрес HTTP/HTTPS", "Invalid HTTP/HTTPS URL").into(),
            )),
        });
        return;
    };

    if let Some(parent) = target_path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        emit(DownloadEvent::DirectFinished {
            id,
            result: Err(DirectErr::Failed(
                lang.pick("Не удалось создать папку сохранения", "Could not create destination folder").into(),
            )),
        });
        return;
    }

    let ua = wide_z(&format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Violet/{CURRENT_VERSION}"));
    let host_w = wide_z(host);
    let path_w = wide_z(path);
    let method_w = wide_z("GET");

    let (session, _conn, req) = unsafe {
        let mut hs = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if hs.is_null() {
            hs = WinHttpOpen(
                PCWSTR(ua.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
        }
        if hs.is_null() {
            emit(DownloadEvent::DirectFinished {
                id,
                result: Err(DirectErr::Failed(
                    lang.pick("Не удалось открыть сетевой клиент", "Failed to initialize HTTP client").into(),
                )),
            });
            return;
        }
        let session = HInternet(hs);
        let _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 20_000, 45_000);
        let hc = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if hc.is_null() {
            emit(DownloadEvent::DirectFinished {
                id,
                result: Err(DirectErr::Failed(
                    lang.pick("Не удалось подключиться к серверу", "Failed to connect to server").into(),
                )),
            });
            return;
        }
        let conn = HInternet(hc);
        let flags = if https { WINHTTP_FLAG_SECURE } else { windows::Win32::Networking::WinHttp::WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let hr = WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if hr.is_null() {
            emit(DownloadEvent::DirectFinished {
                id,
                result: Err(DirectErr::Failed(
                    lang.pick("Не удалось создать запрос загрузки", "Failed to create download request").into(),
                )),
            });
            return;
        }
        let req = HInternet(hr);
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        );
        if resume_from > 0 {
            let hdr = wide_z(&format!("Range: bytes={resume_from}-\r\n"));
            let _ = WinHttpAddRequestHeaders(
                req.0,
                &hdr[..hdr.len() - 1],
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }
        if WinHttpSendRequest(req.0, None, None, 0, 0, 0).is_err()
            || WinHttpReceiveResponse(req.0, std::ptr::null_mut()).is_err()
        {
            emit(DownloadEvent::DirectFinished {
                id,
                result: Err(DirectErr::Failed(
                    lang.pick("Сервер не ответил на запрос", "No response from server").into(),
                )),
            });
            return;
        }
        (session, conn, req)
    };
    let _keep_session = session;

    let mut status = 0u32;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    unsafe {
        let _ = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        );
    }

    if status == 416 && resume_from > 0 {
        // Сервер отклонил Range — начинаем заново без диапазона
        let _ = std::fs::remove_file(&part_path);
        run_direct_download(id, url, target_path, part_path, 0, pause_flag, cancel_flag, lang, emit);
        return;
    }

    if !(200..300).contains(&status) {
        let msg = match (status, lang) {
            (401, Lang::Ru) => "Требуется авторизация на сайте (401)".into(),
            (401, Lang::En) => "Authorization required (401)".into(),
            (403, Lang::Ru) => "Доступ запрещён сервером (403)".into(),
            (403, Lang::En) => "Forbidden by server (403)".into(),
            (404, Lang::Ru) => "Файл не найден на сервере (404)".into(),
            (404, Lang::En) => "File not found on server (404)".into(),
            (_, Lang::Ru) => format!("Сервер вернул ошибку HTTP {status}"),
            (_, Lang::En) => format!("Server returned HTTP error {status}"),
        };
        emit(DownloadEvent::DirectFinished { id, result: Err(DirectErr::Failed(msg)) });
        return;
    }

    // Если сервер прислал 200 вместо 206, он не поддерживает Range — переписываем файл с нуля
    if status != 206 {
        resume_from = 0;
    }

    let content_len = query_header_string(req.0, WINHTTP_QUERY_CONTENT_LENGTH)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&n| n > 0);
    let total_bytes = content_len.map(|c| c.saturating_add(resume_from));
    let mime = query_header_string(req.0, WINHTTP_QUERY_CONTENT_TYPE)
        .map(|s| s.split(';').next().unwrap_or("").trim().to_string())
        .unwrap_or_default();

    // Если имя по умолчанию было общим («download»), уточняем из Content-Disposition
    if resume_from == 0
        && let Some(cd) = query_header_string(req.0, WINHTTP_QUERY_CONTENT_DISPOSITION)
        && let Some(cd_name) = parse_content_disposition_filename(&cd)
        && let Some(parent) = target_path.parent()
    {
        let sanitized = sanitize_filename(&cd_name);
        if !sanitized.is_empty() {
            target_path = unique_download_path(parent, &sanitized);
        }
    }

    emit(DownloadEvent::DirectProgress {
        id,
        received: resume_from,
        total: total_bytes,
        file_path: Some(target_path.clone()),
        mime_type: (!mime.is_empty()).then_some(mime),
    });

    let file = if resume_from > 0 {
        OpenOptions::new().create(true).append(true).open(&part_path)
    } else {
        File::create(&part_path)
    };
    let mut file = match file {
        Ok(f) => f,
        Err(_) => {
            emit(DownloadEvent::DirectFinished {
                id,
                result: Err(DirectErr::Failed(
                    lang.pick("Не удалось открыть файл для записи", "Failed to open file for writing").into(),
                )),
            });
            return;
        }
    };

    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded = resume_from;
    let mut last_report = Instant::now();

    loop {
        if cancel_flag.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&part_path);
            emit(DownloadEvent::DirectFinished { id, result: Err(DirectErr::Cancelled) });
            return;
        }
        if pause_flag.load(Ordering::Relaxed) {
            let _ = file.flush();
            drop(file);
            emit(DownloadEvent::DirectPaused {
                id,
                received: downloaded,
                total: total_bytes,
                can_resume: true,
            });
            return;
        }

        let mut read = 0u32;
        let ok = unsafe {
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read)
        };
        if ok.is_err() {
            drop(file);
            let _ = std::fs::remove_file(&part_path);
            emit(DownloadEvent::DirectFinished {
                id,
                result: Err(DirectErr::Failed(
                    lang.pick("Соединение прервано при скачивании", "Connection lost while downloading").into(),
                )),
            });
            return;
        }
        if read == 0 {
            break;
        }
        if file.write_all(&buf[..read as usize]).is_err() {
            drop(file);
            let _ = std::fs::remove_file(&part_path);
            emit(DownloadEvent::DirectFinished {
                id,
                result: Err(DirectErr::Failed(
                    lang.pick("Ошибка записи на диск (проверьте свободное место)", "Disk write error (check free space)")
                        .into(),
                )),
            });
            return;
        }
        downloaded = downloaded.saturating_add(read as u64);
        if last_report.elapsed() >= PROGRESS_REPORT_MIN_INTERVAL {
            last_report = Instant::now();
            emit(DownloadEvent::DirectProgress {
                id,
                received: downloaded,
                total: total_bytes.map(|t| t.max(downloaded)),
                file_path: None,
                mime_type: None,
            });
        }
    }

    let _ = file.flush();
    drop(file);

    // Финальное перемещение из `.part` в уникальный целевой путь
    let final_path = if target_path.exists() {
        let dir = target_path.parent().unwrap_or_else(|| Path::new("."));
        let name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download");
        unique_download_path(dir, name)
    } else {
        target_path
    };
    if std::fs::rename(&part_path, &final_path).is_err() {
        if std::fs::copy(&part_path, &final_path).is_ok() {
            let _ = std::fs::remove_file(&part_path);
        } else {
            let _ = std::fs::remove_file(&part_path);
            emit(DownloadEvent::DirectFinished {
                id,
                result: Err(DirectErr::Failed(
                    lang.pick("Не удалось сохранить скачанный файл", "Failed to save downloaded file").into(),
                )),
            });
            return;
        }
    }
    emit(DownloadEvent::DirectFinished { id, result: Ok((final_path, downloaded)) });
}

#[cfg(target_os = "windows")]
fn query_header_string(req: *mut c_void, query: u32) -> Option<String> {
    let mut len = 0u32;
    unsafe {
        let _ = WinHttpQueryHeaders(req, query, PCWSTR::null(), None, &mut len, std::ptr::null_mut());
    }
    if len < 2 || len > 16_384 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2)];
    let ok = unsafe {
        WinHttpQueryHeaders(
            req,
            query,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if ok.is_err() {
        return None;
    }
    let chars = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..chars]);
    let trimmed = s.trim_matches('\0').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn run_direct_download(
    id: u64,
    url: &str,
    target_path: PathBuf,
    part_path: PathBuf,
    resume_from: u64,
    pause_flag: &AtomicBool,
    cancel_flag: &AtomicBool,
    lang: Lang,
    emit: &(impl Fn(DownloadEvent) + Send + Sync),
) {
    if parse_http_url(url).is_none() {
        emit(DownloadEvent::DirectFinished {
            id,
            result: Err(DirectErr::Failed(
                lang.pick("Некорректный адрес HTTP/HTTPS", "Invalid HTTP/HTTPS URL").into(),
            )),
        });
        return;
    }
    if let Some(parent) = target_path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        emit(DownloadEvent::DirectFinished {
            id,
            result: Err(DirectErr::Failed(
                lang.pick("Не удалось создать папку сохранения", "Could not create destination folder").into(),
            )),
        });
        return;
    }

    let ua = format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Violet/{CURRENT_VERSION}");
    let range_hdr = (resume_from > 0).then(|| format!("bytes={resume_from}-"));
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(ref rh) = range_hdr {
        headers.push(("Range", rh.as_str()));
    }

    struct DlStreamState {
        resume_from: u64,
        target_path: PathBuf,
        total_bytes: Option<u64>,
        file_opt: Option<File>,
        downloaded: u64,
        last_report: Instant,
        paused_hit: bool,
        retry_from_zero: bool,
    }
    let mut st = DlStreamState {
        resume_from,
        target_path,
        total_bytes: None,
        file_opt: None,
        downloaded: resume_from,
        last_report: Instant::now(),
        paused_hit: false,
        retry_from_zero: false,
    };

    let stream_res = crate::platform::mac::http_download_stream(
        url,
        &ua,
        &headers,
        usize::MAX,
        45_000,
        true,
        cancel_flag,
        &mut st,
        |st, meta| {
            if meta.status == 416 && st.resume_from > 0 {
                st.retry_from_zero = true;
                return Err("__RETRY_ZERO__".into());
            }
            if !(200..300).contains(&meta.status) {
                return Err(match (meta.status, lang) {
                    (401, Lang::Ru) => "Требуется авторизация на сайте (401)".into(),
                    (401, Lang::En) => "Authorization required (401)".into(),
                    (403, Lang::Ru) => "Доступ запрещён сервером (403)".into(),
                    (403, Lang::En) => "Forbidden by server (403)".into(),
                    (404, Lang::Ru) => "Файл не найден на сервере (404)".into(),
                    (404, Lang::En) => "File not found on server (404)".into(),
                    (_, Lang::Ru) => format!("Сервер вернул ошибку HTTP {}", meta.status),
                    (_, Lang::En) => format!("Server returned HTTP error {}", meta.status),
                });
            }
            if meta.status != 206 {
                st.resume_from = 0;
                st.downloaded = 0;
            }
            st.total_bytes = meta.content_length.filter(|&n| n > 0).map(|c| c.saturating_add(st.resume_from));
            let mime = meta
                .content_type
                .as_deref()
                .map(|s| s.split(';').next().unwrap_or("").trim().to_string())
                .unwrap_or_default();
            if st.resume_from == 0
                && let Some(cd) = meta.content_disposition.as_deref()
                && let Some(cd_name) = parse_content_disposition_filename(cd)
                && let Some(parent) = st.target_path.parent()
            {
                let sanitized = sanitize_filename(&cd_name);
                if !sanitized.is_empty() {
                    st.target_path = unique_download_path(parent, &sanitized);
                }
            }
            emit(DownloadEvent::DirectProgress {
                id,
                received: st.resume_from,
                total: st.total_bytes,
                file_path: Some(st.target_path.clone()),
                mime_type: (!mime.is_empty()).then_some(mime),
            });
            let f = if st.resume_from > 0 {
                OpenOptions::new().create(true).append(true).open(&part_path)
            } else {
                File::create(&part_path)
            };
            match f {
                Ok(file) => {
                    st.file_opt = Some(file);
                    Ok(())
                }
                Err(_) => Err(lang
                    .pick("Не удалось открыть файл для записи", "Failed to open file for writing")
                    .into()),
            }
        },
        |st, chunk| {
            if pause_flag.load(Ordering::Relaxed) {
                st.paused_hit = true;
                return Err("__PAUSED__".into());
            }
            let Some(file) = st.file_opt.as_mut() else {
                return Err("File handle missing".into());
            };
            file.write_all(chunk).map_err(|_| {
                lang.pick("Ошибка записи на диск (проверьте свободное место)", "Disk write error (check free space)")
                    .to_string()
            })?;
            st.downloaded = st.downloaded.saturating_add(chunk.len() as u64);
            if st.last_report.elapsed() >= PROGRESS_REPORT_MIN_INTERVAL {
                st.last_report = Instant::now();
                emit(DownloadEvent::DirectProgress {
                    id,
                    received: st.downloaded,
                    total: st.total_bytes.map(|t| t.max(st.downloaded)),
                    file_path: None,
                    mime_type: None,
                });
            }
            Ok(())
        },
    );

    let DlStreamState {
        target_path,
        total_bytes,
        file_opt,
        downloaded,
        paused_hit,
        retry_from_zero,
        ..
    } = st;

    if retry_from_zero {
        drop(file_opt);
        let _ = std::fs::remove_file(&part_path);
        run_direct_download(id, url, target_path, part_path, 0, pause_flag, cancel_flag, lang, emit);
        return;
    }

    if paused_hit {
        if let Some(mut f) = file_opt {
            let _ = f.flush();
        }
        emit(DownloadEvent::DirectPaused {
            id,
            received: downloaded,
            total: total_bytes,
            can_resume: true,
        });
        return;
    }

    match stream_res {
        Ok(_) => {
            if let Some(mut f) = file_opt {
                let _ = f.flush();
            }
            let final_path = if target_path.exists() {
                let dir = target_path.parent().unwrap_or_else(|| Path::new("."));
                let name = target_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("download");
                unique_download_path(dir, name)
            } else {
                target_path
            };
            if std::fs::rename(&part_path, &final_path).is_err() {
                if std::fs::copy(&part_path, &final_path).is_ok() {
                    let _ = std::fs::remove_file(&part_path);
                } else {
                    let _ = std::fs::remove_file(&part_path);
                    emit(DownloadEvent::DirectFinished {
                        id,
                        result: Err(DirectErr::Failed(
                            lang.pick("Не удалось сохранить скачанный файл", "Failed to save downloaded file").into(),
                        )),
                    });
                    return;
                }
            }
            emit(DownloadEvent::DirectFinished { id, result: Ok((final_path, downloaded)) });
        }
        Err(crate::platform::mac::StreamErr::Cancelled) => {
            drop(file_opt);
            let _ = std::fs::remove_file(&part_path);
            emit(DownloadEvent::DirectFinished { id, result: Err(DirectErr::Cancelled) });
        }
        Err(crate::platform::mac::StreamErr::Message(msg)) => {
            drop(file_opt);
            let _ = std::fs::remove_file(&part_path);
            emit(DownloadEvent::DirectFinished { id, result: Err(DirectErr::Failed(msg)) });
        }
    }
}

// ─────────── Прогресс на иконке (панель задач Windows / Dock badge macOS) ───────────

#[cfg(target_os = "windows")]
pub struct TaskbarProgress {
    list: ITaskbarList3,
    last_state: u8, // 0 = none, 1 = normal, 2 = indeterminate, 3 = paused
    last_permille: u64,
}

#[cfg(target_os = "windows")]
impl TaskbarProgress {
    pub fn new() -> Option<Self> {
        unsafe {
            let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok()?;
            list.HrInit().ok()?;
            Some(Self { list, last_state: 0, last_permille: u64::MAX })
        }
    }

    pub fn update(&mut self, hwnd: HWND, summary: &DownloadSummary) {
        if summary.active_count == 0 {
            if self.last_state != 0 {
                unsafe {
                    let _ = self.list.SetProgressState(hwnd, TBPF_NOPROGRESS);
                }
                self.last_state = 0;
                self.last_permille = u64::MAX;
            }
            return;
        }
        if summary.in_progress_count == 0 {
            let permille = summary.progress.map_or(1000, |p| (p * 1000.0).round() as u64);
            if self.last_state != 3 || self.last_permille != permille {
                unsafe {
                    let _ = self.list.SetProgressState(hwnd, TBPF_PAUSED);
                    let _ = self.list.SetProgressValue(hwnd, permille.max(1), 1000);
                }
                self.last_state = 3;
                self.last_permille = permille;
            }
            return;
        }
        match summary.progress {
            Some(p) => {
                let permille = (p * 1000.0).round() as u64;
                if self.last_state != 1 {
                    unsafe {
                        let _ = self.list.SetProgressState(hwnd, TBPF_NORMAL);
                    }
                    self.last_state = 1;
                }
                if self.last_permille != permille {
                    unsafe {
                        let _ = self.list.SetProgressValue(hwnd, permille, 1000);
                    }
                    self.last_permille = permille;
                }
            }
            None => {
                if self.last_state != 2 {
                    unsafe {
                        let _ = self.list.SetProgressState(hwnd, TBPF_INDETERMINATE);
                    }
                    self.last_state = 2;
                    self.last_permille = u64::MAX;
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub struct TaskbarProgress {
    last_label: String,
}

#[cfg(target_os = "macos")]
impl TaskbarProgress {
    pub fn new() -> Option<Self> {
        Some(Self { last_label: String::new() })
    }

    pub fn update_dock(&mut self, summary: &DownloadSummary) {
        let label = if summary.active_count == 0 {
            String::new()
        } else if let Some(p) = summary.progress {
            format!("{}%", (p * 100.0).round().clamp(0.0, 100.0) as u32)
        } else {
            summary.active_count.to_string()
        };
        if label == self.last_label {
            return;
        }
        self.last_label = label.clone();
        if let Some(mtm) = objc2_foundation::MainThreadMarker::new() {
            let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
            let tile = app.dockTile();
            if label.is_empty() {
                tile.setBadgeLabel(None);
            } else {
                let ns = objc2_foundation::NSString::from_str(&label);
                tile.setBadgeLabel(Some(&ns));
            }
        }
    }
}

// ─────────── Системные действия ОС (Проводник/Finder, Корзина, Диалоги, SHA-256) ───────────

/// Системная папка «Загрузки» (Windows `FOLDERID_Downloads` / macOS `~/Downloads`).
pub fn default_downloads_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        unsafe {
            if let Ok(pw) = SHGetKnownFolderPath(&FOLDERID_Downloads, KNOWN_FOLDER_FLAG(0), None) {
                let s = pw.to_string().ok();
                CoTaskMemFree(Some(pw.0 as *const _));
                if let Some(path) = s
                    && !path.trim().is_empty()
                {
                    return PathBuf::from(path);
                }
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile).join("Downloads");
        }
        std::env::temp_dir()
    }
    #[cfg(target_os = "macos")]
    {
        crate::platform::mac::default_downloads_dir()
    }
}

/// Фактическая папка загрузок с учётом настройки пользователя.
pub fn effective_downloads_dir(custom_dir: &str) -> PathBuf {
    let trimmed = custom_dir.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_absolute() {
            return p;
        }
    }
    default_downloads_dir()
}

/// Краткая подпись текущей папки загрузок для окна параметров.
pub fn download_dir_subtitle(custom_dir: &str, lang: Lang) -> String {
    let trimmed = custom_dir.trim();
    if trimmed.is_empty() {
        let def = default_downloads_dir();
        let tail = def.file_name().and_then(|n| n.to_str()).unwrap_or("Downloads");
        match lang {
            Lang::Ru => format!("По умолчанию ({tail})"),
            Lang::En => format!("Default ({tail})"),
        }
    } else {
        compact_path(trimmed, 44)
    }
}

pub fn compact_path(path: &str, max_chars: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_chars || max_chars < 10 {
        return path.to_string();
    }
    let head = max_chars / 3;
    let tail = max_chars - head - 1;
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}…{end}")
}

/// Открывает файл в системной программе по умолчанию.
pub fn open_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        let op = wide_z("open");
        let file = wide_z(&path.to_string_lossy());
        let h = unsafe { ShellExecuteW(None, PCWSTR(op.as_ptr()), PCWSTR(file.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        (h.0 as isize) > 32
    }
    #[cfg(target_os = "macos")]
    {
        crate::platform::mac::open_path(path)
    }
}

/// Открывает папку в файловом менеджере (Проводник / Finder).
pub fn open_folder(dir: &Path) -> bool {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    {
        let op = wide_z("open");
        let target = wide_z(&dir.to_string_lossy());
        let h = unsafe { ShellExecuteW(None, PCWSTR(op.as_ptr()), PCWSTR(target.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        (h.0 as isize) > 32
    }
    #[cfg(target_os = "macos")]
    {
        crate::platform::mac::open_path(dir)
    }
}

/// Показывает и выделяет файл в Проводнике / Finder.
pub fn show_in_folder(path: &Path) -> bool {
    if path.exists() {
        #[cfg(target_os = "windows")]
        {
            let exe = wide_z("explorer.exe");
            let params = wide_z(&format!("/select,\"{}\"", path.to_string_lossy()));
            let op = wide_z("open");
            let h = unsafe {
                ShellExecuteW(None, PCWSTR(op.as_ptr()), PCWSTR(exe.as_ptr()), PCWSTR(params.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL)
            };
            return (h.0 as isize) > 32;
        }
        #[cfg(target_os = "macos")]
        {
            return crate::platform::mac::reveal_in_finder(path);
        }
    }
    if let Some(parent) = path.parent()
        && parent.is_dir()
    {
        return open_folder(parent);
    }
    false
}

/// Безопасно перемещает файл в системную Корзину.
pub fn move_file_to_trash(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
        from.push(0);
        from.push(0);
        let mut op = SHFILEOPSTRUCTW {
            hwnd: HWND::default(),
            wFunc: FO_DELETE,
            pFrom: PCWSTR(from.as_ptr()),
            pTo: PCWSTR::null(),
            fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0 | FOF_SILENT.0) as u16,
            fAnyOperationsAborted: BOOL(0),
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: PCWSTR::null(),
        };
        let rc = unsafe { SHFileOperationW(&mut op) };
        rc == 0 && !op.fAnyOperationsAborted.as_bool() && !path.exists()
    }
    #[cfg(target_os = "macos")]
    {
        crate::platform::mac::move_to_trash(path).is_ok() && !path.exists()
    }
}

/// Открывает диалог выбора папки загрузок в отдельном потоке.
pub fn pick_download_folder_async(
    initial_dir: PathBuf,
    lang: Lang,
    done: impl FnOnce(Option<PathBuf>) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("dl-folder-picker".into()).spawn(move || {
        done(pick_folder_blocking(&initial_dir, lang));
    });
}

#[cfg(target_os = "windows")]
fn pick_folder_blocking(initial_dir: &Path, lang: Lang) -> Option<PathBuf> {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let res = (|| -> windows_core::Result<PathBuf> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dialog.GetOptions()?;
            dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            let title = wide_z(lang.pick("Выберите папку для загрузок", "Choose download folder"));
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            if initial_dir.is_dir() {
                let iw = wide_z(&initial_dir.to_string_lossy());
                if let Ok(folder_item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(iw.as_ptr()), None) {
                    let _ = dialog.SetFolder(&folder_item);
                }
            }
            dialog.Show(None)?;
            let item = dialog.GetResult()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = pw.to_string()?;
            CoTaskMemFree(Some(pw.0 as *const _));
            Ok(PathBuf::from(text))
        })();
        if com_ok {
            CoUninitialize();
        }
        res.ok()
    }
}

#[cfg(target_os = "macos")]
fn pick_folder_blocking(initial_dir: &Path, lang: Lang) -> Option<PathBuf> {
    crate::platform::mac::pick_folder(
        lang.pick("Выберите папку для загрузок", "Choose download folder"),
        Some(initial_dir),
    )
}

/// Открывает диалог «Сохранить как…» в отдельном потоке (для режима «Спрашивать место сохранения»).
pub fn pick_save_path_async(
    initial_dir: PathBuf,
    suggested_name: String,
    lang: Lang,
    done: impl FnOnce(Option<PathBuf>) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("dl-save-picker".into()).spawn(move || {
        done(pick_save_path_blocking(&initial_dir, &suggested_name, lang));
    });
}

#[cfg(target_os = "windows")]
fn pick_save_path_blocking(initial_dir: &Path, suggested_name: &str, lang: Lang) -> Option<PathBuf> {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let res = (|| -> windows_core::Result<PathBuf> {
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dialog.GetOptions()?;
            dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_OVERWRITEPROMPT)?;
            let title = wide_z(lang.pick("Сохранить файл как…", "Save file as…"));
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            let all_name = wide_z(lang.pick("Все файлы (*.*)", "All files (*.*)"));
            let all_spec = wide_z("*.*");
            let filters = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(all_name.as_ptr()),
                pszSpec: PCWSTR(all_spec.as_ptr()),
            }];
            let _ = dialog.SetFileTypes(&filters);
            if initial_dir.is_dir() {
                let iw = wide_z(&initial_dir.to_string_lossy());
                if let Ok(folder_item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(iw.as_ptr()), None) {
                    let _ = dialog.SetFolder(&folder_item);
                }
            }
            let name_w = wide_z(suggested_name);
            let _ = dialog.SetFileName(PCWSTR(name_w.as_ptr()));
            dialog.Show(None)?;
            let item = dialog.GetResult()?;
            let pw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = pw.to_string()?;
            CoTaskMemFree(Some(pw.0 as *const _));
            Ok(PathBuf::from(text))
        })();
        if com_ok {
            CoUninitialize();
        }
        res.ok()
    }
}

#[cfg(target_os = "macos")]
fn pick_save_path_blocking(initial_dir: &Path, suggested_name: &str, lang: Lang) -> Option<PathBuf> {
    crate::platform::mac::pick_save_file(
        lang.pick("Сохранить файл как…", "Save file as…"),
        suggested_name,
        Some(initial_dir),
    )
}

/// Вычисляет SHA-256 контрольную сумму скачанного файла в фоновом потоке.
pub fn spawn_compute_sha256(
    id: u64,
    path: PathBuf,
    lang: Lang,
    done: impl FnOnce(DownloadEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("violet-sha256".into()).spawn(move || {
        let result = compute_file_sha256(&path, lang);
        done(DownloadEvent::Sha256Done { id, result });
    });
}

pub fn compute_file_sha256(path: &Path, lang: Lang) -> Result<String, String> {
    let mut file = File::open(path).map_err(|_| {
        lang.pick("Файл не найден или недоступен", "File not found or unreadable").to_string()
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|_| {
            lang.pick("Ошибка чтения файла", "Error reading file").to_string()
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

// ─────────── Утилиты имён, путей и форматирования ───────────

pub fn choose_suggested_filename(default_path: &str, content_disposition: &str, url: &str) -> String {
    if let Some(cd) = parse_content_disposition_filename(content_disposition) {
        let clean = sanitize_filename(&cd);
        if !clean.is_empty() {
            return clean;
        }
    }
    if !default_path.trim().is_empty()
        && let Some(name) = Path::new(default_path).file_name().and_then(|n| n.to_str())
    {
        let clean = sanitize_filename(name);
        if !clean.is_empty() {
            return clean;
        }
    }
    filename_from_url(url)
}

pub fn filename_from_url(url: &str) -> String {
    let without_q = url.split(['?', '#']).next().unwrap_or(url);
    let last = without_q.rsplit('/').next().unwrap_or("");
    let decoded = percent_decode(last);
    let clean = sanitize_filename(&decoded);
    if clean.is_empty() {
        "download".to_string()
    } else {
        clean
    }
}

pub fn parse_content_disposition_filename(header: &str) -> Option<String> {
    // Сначала ищем RFC 5987 `filename*=UTF-8''...`
    for part in header.split(';') {
        let p = part.trim();
        let low = p.to_ascii_lowercase();
        if let Some(rest) = low.strip_prefix("filename*=") {
            let orig = &p[p.len() - rest.len()..];
            let val = orig.trim().trim_matches('"');
            let encoded = val.splitn(3, '\'').nth(2).unwrap_or(val);
            let decoded = percent_decode(encoded);
            if !decoded.trim().is_empty() {
                return Some(decoded);
            }
        }
    }
    for part in header.split(';') {
        let p = part.trim();
        let low = p.to_ascii_lowercase();
        if let Some(rest) = low.strip_prefix("filename=") {
            let orig = &p[p.len() - rest.len()..];
            let val = orig.trim().trim_matches('"').trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut out: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    while out.ends_with(['.', ' ']) {
        out.pop();
    }
    let out = out.trim().to_string();
    if out.is_empty() || out == "." || out == ".." {
        return String::new();
    }
    // Ограничиваем длину имени файла для NTFS
    out.chars().take(180).collect()
}

/// Возвращает уникальный путь в `dir`, добавляя ` (1)`, ` (2)` при конфликте имён (как в Opera/Chrome).
pub fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let safe = sanitize_filename(filename);
    let safe = if safe.is_empty() { "download".to_string() } else { safe };
    let candidate = dir.join(&safe);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = split_name_ext(&safe);
    for n in 1..=9_999u32 {
        let name = if ext.is_empty() {
            format!("{stem} ({n})")
        } else {
            format!("{stem} ({n}).{ext}")
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}_{}", now_unix_secs()))
}

fn split_name_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

fn make_part_path(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(".violetdownload");
    PathBuf::from(os)
}

fn file_name_from_path_or_url(path: &Path, url: &str) -> String {
    if let Some(n) = path.file_name().and_then(|s| s.to_str()) {
        let base = n.rsplit(['/', '\\']).next().unwrap_or(n).trim();
        if !base.is_empty() {
            return base.to_string();
        }
    }
    filename_from_url(url)
}

pub fn format_speed(bps: f64, lang: Lang) -> String {
    if bps < 1.0 {
        return String::new();
    }
    let b = format_bytes(bps.round() as u64, lang);
    match lang {
        Lang::Ru => format!("{b}/с"),
        Lang::En => format!("{b}/s"),
    }
}

pub fn format_eta(secs: u64, lang: Lang) -> String {
    if secs < 60 {
        match lang {
            Lang::Ru => format!("~{secs} с"),
            Lang::En => format!("~{secs}s"),
        }
    } else if secs < 3_600 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            match lang {
                Lang::Ru => format!("~{m} мин"),
                Lang::En => format!("~{m}m"),
            }
        } else {
            match lang {
                Lang::Ru => format!("~{m} мин {s} с"),
                Lang::En => format!("~{m}m {s}s"),
            }
        }
    } else {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        match lang {
            Lang::Ru => format!("~{h} ч {m} мин"),
            Lang::En => format!("~{h}h {m}m"),
        }
    }
}

pub fn format_files_count(n: usize, lang: Lang) -> String {
    match lang {
        Lang::Ru => {
            let m10 = n % 10;
            let m100 = n % 100;
            let word = if m10 == 1 && m100 != 11 {
                "файл"
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                "файла"
            } else {
                "файлов"
            };
            format!("{n} {word}")
        }
        Lang::En => {
            if n == 1 {
                "1 file".into()
            } else {
                format!("{n} files")
            }
        }
    }
}

fn clean_field(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() || c == '\t' { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(target_os = "windows")]
fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn storage_path() -> Option<PathBuf> {
    crate::platform::data_file("downloads.tsv")
}

fn write_file_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tsv.tmp");
    if std::fs::write(&tmp, content).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(path, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(name: &str, url: &str, ts: i64, state: DownloadState) -> DownloadEntry {
        DownloadEntry {
            id: 0,
            url: url.into(),
            source_url: String::new(),
            file_path: PathBuf::from(format!(r"C:\Downloads\{name}")),
            file_name: name.into(),
            mime_type: String::new(),
            total_bytes: Some(1024),
            received_bytes: 1024,
            started_at: ts,
            finished_at: Some(ts),
            state,
            can_resume: false,
            backend: DownloadBackend::Historical,
            speed_bps: 0.0,
            eta_secs: None,
            file_exists: true,
            sha256: None,
            last_sample_at: None,
            last_sample_bytes: 1024,
        }
    }

    #[test]
    fn tsv_roundtrip_preserves_timestamps_and_restarts_safely() {
        let mut store = DownloadStore::empty();
        // 2026-12-31 10:00:00 UTC
        let ts1 = 1_798_711_200i64;
        let ts2 = ts1 - 3600;
        let ts_old = ts1 - 86_400;
        store.insert_entry(make_entry("archive.zip", "https://example.com/archive.zip", ts_old, DownloadState::Completed));
        store.insert_entry(make_entry("setup.exe", "https://example.com/setup.exe", ts2, DownloadState::Cancelled));
        store.insert_entry(make_entry("report.pdf", "https://example.com/report.pdf", ts1, DownloadState::Completed));

        let tsv = store.to_tsv();
        // Имитация закрытия и повторного открытия браузера: загружаем из TSV
        let loaded = DownloadStore::from_tsv(&tsv, Lang::Ru);
        assert_eq!(loaded.entries.len(), 3);
        assert_eq!(loaded.entries[0].file_name, "report.pdf");
        assert_eq!(loaded.entries[0].timestamp(), ts1);
        assert_eq!(loaded.entries[1].file_name, "setup.exe");
        assert_eq!(loaded.entries[1].state, DownloadState::Cancelled);
        assert_eq!(loaded.entries[2].file_name, "archive.zip");
        assert_eq!(loaded.entries[2].timestamp(), ts_old);

        // В режиме «Только сегодняшние» после перезапуска браузера в тот же день (UTC+5)
        // обе сегодняшние записи остаются, а вчерашняя скрывается (но не удаляется из хранилища!)
        let offset = 5 * 3_600;
        let now_same_day = ts1 + 1800; // 15:30 локального времени того же дня
        let today_vis = loaded.visible_indices_with_offset(HistoryDisplayScope::TodayOnly, 0, now_same_day, offset);
        assert_eq!(today_vis, vec![0, 1]);
        assert_eq!(loaded.entries.len(), 3);

        // На следующий день (после полуночи по локальному времени) вчерашние скрываются
        let now_next_day = ts1 + 24 * 3_600;
        let next_day_vis = loaded.visible_indices_with_offset(HistoryDisplayScope::TodayOnly, 0, now_next_day, offset);
        assert!(next_day_vis.is_empty());

        // При переключении обратно на «Все» все 3 записи на месте
        let all_vis = loaded.visible_indices_with_offset(HistoryDisplayScope::All, 0, now_next_day, offset);
        assert_eq!(all_vis, vec![0, 1, 2]);
    }

    #[test]
    fn display_limit_and_active_preservation() {
        let mut store = DownloadStore::empty();
        let now = 1_798_711_200i64;
        for i in 0..15 {
            store.insert_entry(make_entry(
                &format!("file_{i}.txt"),
                "https://example.com/f",
                now - (15 - i) * 60,
                DownloadState::Completed,
            ));
        }
        // Лимит «последние 10» возвращает ровно 10 самых свежих
        let lim10 = store.visible_indices_with_offset(HistoryDisplayScope::All, 10, now, 0);
        assert_eq!(lim10.len(), 10);
        assert_eq!(store.entries[lim10[0]].file_name, "file_14.txt");
        assert_eq!(store.entries[lim10[9]].file_name, "file_5.txt");

        // Активные загрузки всегда видны в режиме «Только сегодняшние» и при лимите
        let mut active = make_entry("big.iso", "https://example.com/big.iso", now - 2 * 86_400, DownloadState::InProgress);
        active.finished_at = None;
        store.insert_entry(active);
        let vis = store.visible_indices_with_offset(HistoryDisplayScope::TodayOnly, 5, now, 0);
        assert_eq!(vis.len(), 5);
        assert_eq!(store.entries[vis[0]].file_name, "big.iso");
    }

    #[test]
    fn categories_filename_parsing_and_search() {
        assert_eq!(DownloadCategory::detect("photo.PNG", ""), DownloadCategory::Images);
        assert_eq!(DownloadCategory::detect("movie.mkv", ""), DownloadCategory::Media);
        assert_eq!(DownloadCategory::detect("doc.pdf", ""), DownloadCategory::Documents);
        assert_eq!(DownloadCategory::detect("bundle.7z", ""), DownloadCategory::Archives);
        assert_eq!(DownloadCategory::detect("installer.exe", ""), DownloadCategory::Programs);
        assert_eq!(DownloadCategory::detect("blob", "image/webp"), DownloadCategory::Images);

        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"test report.pdf\""),
            Some("test report.pdf".into())
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename*=UTF-8''%D0%BF%D1%80%D0%B8%D0%B2%D0%B5%D1%82.txt"),
            Some("привет.txt".into())
        );
        assert_eq!(filename_from_url("https://example.com/files/hello%20world.zip?token=1"), "hello world.zip");
        assert_eq!(sanitize_filename("a/b:c*d?.txt"), "b_c_d_.txt");

        assert_eq!(normalize_download_url("example.com/file.zip"), Some("https://example.com/file.zip".into()));
        assert_eq!(normalize_download_url("ftp://example.com/file.zip"), None);
        assert_eq!(normalize_download_url("not a url"), None);

        let mut store = DownloadStore::empty();
        store.insert_entry(make_entry("Ёлка_фото.jpg", "https://cdn.example.com/a.jpg", 1000, DownloadState::Completed));
        let found = store.search_indices("елка фото", Lang::Ru);
        assert_eq!(found, vec![0]);
    }

    #[test]
    fn unique_path_and_sha256_work_on_temp_file() {
        let dir = std::env::temp_dir().join(format!("violet_dl_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p0 = dir.join("sample.txt");
        let p1 = dir.join("sample (1).txt");
        let _ = std::fs::remove_file(&p0);
        let _ = std::fs::remove_file(&p1);

        assert_eq!(unique_download_path(&dir, "sample.txt"), p0);
        std::fs::write(&p0, b"hello violet").unwrap();
        assert_eq!(unique_download_path(&dir, "sample.txt"), p1);

        let sha = compute_file_sha256(&p0, Lang::En).unwrap();
        assert_eq!(sha.len(), 64);
        assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));

        let _ = std::fs::remove_file(&p0);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn summary_computes_combined_progress_and_speed() {
        let mut store = DownloadStore::empty();
        let mut a = make_entry("a.bin", "https://a/a.bin", 100, DownloadState::InProgress);
        a.received_bytes = 250;
        a.total_bytes = Some(1000);
        a.speed_bps = 100_000.0;
        let mut b = make_entry("b.bin", "https://b/b.bin", 101, DownloadState::Paused);
        b.received_bytes = 750;
        b.total_bytes = Some(1000);
        store.insert_entry(a);
        store.insert_entry(b);

        let sum = store.summary();
        assert_eq!(sum.active_count, 2);
        assert_eq!(sum.in_progress_count, 1);
        assert_eq!(sum.paused_count, 1);
        assert!((sum.progress.unwrap() - 0.5).abs() < 0.001);
        assert!((sum.total_speed_bps - 100_000.0).abs() < 1.0);
    }
}
