//! Проверка и автоматическое обновление Violet через GitHub Releases (Windows + macOS).
//!
//! Как работает синхронизированное обновление:
//! 1. В фоновом потоке делается HTTPS-запрос (WinHTTP на Windows / Security.framework TLS на macOS) к
//!    `https://api.github.com/repos/Kentakle/violet/releases/latest`.
//! 2. Тег релиза (`v0.5.0`) сравнивается с текущей версией `CARGO_PKG_VERSION`.
//! 3. Каждый GitHub Release содержит артефакты для обеих платформ и единый `SHA256SUMS.txt`:
//!    - Windows выбирает `violet.exe` (или Windows `.zip`).
//!    - macOS выбирает `Violet-macos-universal.zip` (внутри `Violet.app`).
//! 4. Артефакт скачивается потоково с прогрессом и проверкой SHA-256
//!    (из поля `digest` GitHub API или файла `SHA256SUMS.txt` в том же релизе).
//! 5. Самообновление без скриптов:
//!    - Windows: `violet.exe` → `violet.exe.old`, новый файл встаёт на его место, перезапуск с `--wait-pid`.
//!    - macOS: архив распаковывается через `ditto`, проверяется Mach-O, `Violet.app` → `Violet.app.old`,
//!      новый `Violet.app` встаёт на его место и перезапускается с `--wait-pid`.

use std::ffi::OsString;
#[cfg(target_os = "windows")]
use std::ffi::c_void;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use windows::Win32::Foundation::CloseHandle;
#[cfg(target_os = "windows")]
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
#[cfg(target_os = "windows")]
use windows_core::PCWSTR;

use crate::crypto;
#[cfg(target_os = "windows")]
use crate::ext_store;
use crate::i18n::Lang;
use crate::speed_dial::JsonVal;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_OWNER: &str = "Kentakle";
pub const GITHUB_REPO: &str = "violet";
pub const RELEASES_API_URL: &str = "https://api.github.com/repos/Kentakle/violet/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/Kentakle/violet/releases";

const MAX_API_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: usize = 256 * 1024;
const MAX_UPDATE_BYTES: usize = 250 * 1024 * 1024;
const MIN_EXE_BYTES: usize = 64 * 1024;
const PROGRESS_MIN_BYTES: u64 = 96 * 1024;
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(60);

/// Семантическая версия `major.minor.patch`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub fn current() -> Self {
        Self::parse(CURRENT_VERSION).unwrap_or(Self { major: 0, minor: 0, patch: 0 })
    }

    /// Разбирает версии вида `v0.4.0`, `0.4.0`, `V1.2`, `0.4.0+build`.
    /// Предрелизы вида `0.4.0-beta.1` не считаются стабильными (`None`), если у них есть `-...`.
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
        let core = s.split('+').next()?.trim();
        if core.contains('-') || core.is_empty() {
            return None;
        }
        let mut parts = core.split('.');
        let major: u32 = parts.next()?.parse().ok()?;
        let minor: u32 = parts.next()?.parse().ok()?;
        let patch: u32 = match parts.next() {
            Some(p) => p.parse().ok()?,
            None => 0,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self { major, minor, patch })
    }

    pub fn is_newer_than(self, other: Self) -> bool {
        self > other
    }

    pub fn is_newer_than_current(self) -> bool {
        self.is_newer_than(Self::current())
    }

    pub fn v_string(self) -> String {
        format!("v{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Информация о найденном релизе на GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: Version,
    pub tag: String,
    pub name: String,
    pub notes: String,
    pub html_url: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub sha256_url: Option<String>,
    pub expected_sha256: Option<String>,
}

impl ReleaseInfo {
    pub fn version_key(&self) -> String {
        self.version.to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CheckOrigin {
    Startup,
    Manual,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate,
    Available(ReleaseInfo),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading {
        downloaded: u64,
        total: u64,
    },
    Installing,
    Error(String),
}

/// Состояние подсистемы обновлений (передаётся в `SettingsUi` и `UpdateUi`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct UpdateState {
    pub phase: UpdatePhase,
    /// Найденная новая версия (сохраняется даже после «Пропустить это обновление» или ошибки загрузки)
    pub available: Option<ReleaseInfo>,
    /// Закрывал ли пользователь всплывающее окно в текущем сеансе
    pub popup_dismissed_session: bool,
}

impl UpdateState {
    pub fn is_checking(&self) -> bool {
        matches!(self.phase, UpdatePhase::Checking)
    }

    pub fn is_downloading(&self) -> bool {
        matches!(self.phase, UpdatePhase::Downloading { .. })
    }

    pub fn is_installing(&self) -> bool {
        matches!(self.phase, UpdatePhase::Installing)
    }

    pub fn is_busy(&self) -> bool {
        self.is_checking() || self.is_downloading() || self.is_installing()
    }

    pub fn has_available(&self) -> bool {
        self.available.is_some()
    }

    /// Должно ли автоматически показаться всплывающее окно для текущего `available`.
    pub fn should_show_popup(&self, popup_enabled: bool, skipped_version: &str) -> bool {
        if !popup_enabled || self.popup_dismissed_session {
            return false;
        }
        let Some(rel) = &self.available else {
            return false;
        };
        if !rel.version.is_newer_than_current() {
            return false;
        }
        skipped_version.trim() != rel.version_key()
    }
}

/// Асинхронные события от фоновых потоков проверки и загрузки обновлений.
#[derive(Clone, Debug)]
pub enum UpdateEvent {
    Checked {
        origin: CheckOrigin,
        outcome: CheckOutcome,
    },
    Progress {
        downloaded: u64,
        total: u64,
    },
    Staged {
        staged_exe: PathBuf,
        release: ReleaseInfo,
    },
    Cancelled,
    DownloadFailed(String),
}

/// Форматирует размер файла для отображения пользователю (`2.4 МБ` / `2.4 MB`).
pub fn format_bytes(bytes: u64, lang: Lang) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        let mb = bytes as f64 / MB;
        match lang {
            Lang::Ru => format!("{mb:.1} МБ"),
            Lang::En => format!("{mb:.1} MB"),
        }
    } else {
        let kb = (bytes as f64 / KB).max(1.0);
        match lang {
            Lang::Ru => format!("{kb:.0} КБ"),
            Lang::En => format!("{kb:.0} KB"),
        }
    }
}

// ─────────── Обработка аргументов после перезапуска и очистка `.old` ───────────

/// Вызывается в самом начале `main()` до создания окна и открытия WebView-профиля:
/// ждёт завершения старого процесса (если передан `--wait-pid <pid>`) и удаляет `.old` копию.
pub fn handle_startup_post_update() {
    let mut args = std::env::args().skip(1);
    let mut wait_pid: Option<u32> = None;
    while let Some(arg) = args.next() {
        if arg == "--wait-pid"
            && let Some(val) = args.next()
            && let Ok(pid) = val.parse::<u32>()
            && pid != 0
            && pid != std::process::id()
        {
            wait_pid = Some(pid);
        }
    }

    if let Some(pid) = wait_pid {
        wait_for_process_exit(pid, 10_000);
    }

    if let Ok(exe) = std::env::current_exe() {
        let attempts = if wait_pid.is_some() { 15 } else { 1 };
        let old = append_ext(&exe, ".old");
        if old.exists() {
            for i in 0..attempts {
                if fs::remove_file(&old).is_ok() || !old.exists() {
                    break;
                }
                if i + 1 < attempts {
                    std::thread::sleep(Duration::from_millis(120));
                }
            }
        }
        let leftover_new = append_ext(&exe, ".new");
        if leftover_new.exists() {
            let _ = fs::remove_file(&leftover_new);
        }

        // На macOS дополнительно чистим старый бандл `Violet.app.old` / `Violet.app.new`
        if let Some(bundle) = app_bundle_root(&exe) {
            let old_bundle = append_ext(&bundle, ".old");
            if old_bundle.exists() {
                for i in 0..attempts {
                    if fs::remove_dir_all(&old_bundle).is_ok() || !old_bundle.exists() {
                        break;
                    }
                    if i + 1 < attempts {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                }
            }
            let new_bundle = append_ext(&bundle, ".new");
            if new_bundle.exists() {
                let _ = fs::remove_dir_all(&new_bundle);
            }
        }
    }
}

/// Если бинарник запущен из macOS-бандла `.../Violet.app/Contents/MacOS/<bin>`,
/// возвращает путь к корню `.../Violet.app`.
fn app_bundle_root(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    let name = app_dir.file_name().and_then(|n| n.to_str())?;
    name.ends_with(".app").then(|| app_dir.to_path_buf())
}

fn wait_for_process_exit(pid: u32, timeout_ms: u32) {
    #[cfg(target_os = "windows")]
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(handle, timeout_ms);
            let _ = CloseHandle(handle);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        while Instant::now() < deadline {
            let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
            if !alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn append_ext(path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

// ─────────── Фоновая проверка и загрузка ───────────

/// Запускает фоновую проверку последнего релиза на GitHub.
pub fn spawn_check(origin: CheckOrigin, lang: Lang, on_done: impl FnOnce(UpdateEvent) + Send + 'static) {
    std::thread::spawn(move || {
        let outcome = check_latest_release(lang);
        on_done(UpdateEvent::Checked { origin, outcome });
    });
}

/// Запускает фоновую загрузку, проверку SHA-256 и подготовку нового `violet.exe`.
/// Возвращает флаг отмены (`cancel.store(true, Ordering::Relaxed)`).
pub fn spawn_download(
    release: ReleaseInfo,
    lang: Lang,
    on_event: impl Fn(UpdateEvent) + Send + Sync + 'static,
) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = Arc::clone(&cancel);
    std::thread::spawn(move || {
        match download_and_stage(&release, lang, &cancel_worker, |downloaded, total| {
            on_event(UpdateEvent::Progress { downloaded, total });
        }) {
            Ok(staged_exe) => on_event(UpdateEvent::Staged { staged_exe, release }),
            Err(DownloadErr::Cancelled) => on_event(UpdateEvent::Cancelled),
            Err(DownloadErr::Message(msg)) => on_event(UpdateEvent::DownloadFailed(msg)),
        }
    });
    cancel
}

fn check_latest_release(lang: Lang) -> CheckOutcome {
    let body = match http_get_bytes(
        RELEASES_API_URL,
        &[
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
        MAX_API_JSON_BYTES,
        lang,
        HttpKind::GitHubApi,
    ) {
        Ok(b) => b,
        Err(e) => return CheckOutcome::Error(e),
    };
    let text = match String::from_utf8(body) {
        Ok(t) => t,
        Err(_) => {
            return CheckOutcome::Error(
                lang.pick("Некорректный ответ GitHub API (UTF-8)", "Invalid GitHub API response (UTF-8)")
                    .into(),
            );
        }
    };
    match parse_release_json(&text, Version::current(), lang) {
        Ok(Some(rel)) => CheckOutcome::Available(rel),
        Ok(None) => CheckOutcome::UpToDate,
        Err(e) => CheckOutcome::Error(e),
    }
}

enum DownloadErr {
    Cancelled,
    Message(String),
}

fn download_and_stage(
    release: &ReleaseInfo,
    lang: Lang,
    cancel: &AtomicBool,
    on_progress: impl Fn(u64, u64),
) -> Result<PathBuf, DownloadErr> {
    if !is_trusted_github_url(&release.asset_url) {
        return Err(DownloadErr::Message(
            lang.pick("Недоверенный адрес загрузки обновления", "Untrusted update download URL").into(),
        ));
    }
    let exe_path = std::env::current_exe().map_err(|_| {
        DownloadErr::Message(
            lang.pick("Не удалось определить путь к файлу браузера", "Could not locate browser executable")
                .into(),
        )
    })?;
    #[cfg(target_os = "macos")]
    let target_root = app_bundle_root(&exe_path).unwrap_or_else(|| exe_path.clone());
    #[cfg(not(target_os = "macos"))]
    let target_root = exe_path.clone();

    let work_dir = target_root.parent().ok_or_else(|| {
        DownloadErr::Message(
            lang.pick("Некорректный путь к папке браузера", "Invalid browser directory path").into(),
        )
    })?;

    // Сначала получаем ожидаемую SHA-256 (если не пришла в digest GitHub API, пробуем SHA256SUMS.txt)
    let expected_sha256 = if let Some(h) = &release.expected_sha256 {
        Some(h.clone())
    } else if let Some(sum_url) = &release.sha256_url
        && is_trusted_github_url(sum_url)
    {
        match http_get_bytes(sum_url, &[("Accept", "text/plain,*/*")], MAX_CHECKSUM_BYTES, lang, HttpKind::Asset) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                parse_sha256_for_asset(&text, &release.asset_name)
            }
            Err(_) => None,
        }
    } else {
        None
    };

    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadErr::Cancelled);
    }

    let is_zip = release.asset_name.to_ascii_lowercase().ends_with(".zip");
    let download_path = if is_zip {
        work_dir.join(format!(".violet-update-{}.zip.tmp", std::process::id()))
    } else {
        append_ext(&exe_path, ".new")
    };

    // Проверяем права на запись в папку браузера до начала скачивания
    let mut file = File::create(&download_path).map_err(|_| {
        DownloadErr::Message(
            lang.pick(
                "Нет прав на запись в папку браузера для установки обновления",
                "No write permission in the browser folder to install the update",
            )
            .into(),
        )
    })?;

    let mut hasher = Sha256::new();
    let dl_res = http_download_stream(
        &release.asset_url,
        release.asset_size,
        MAX_UPDATE_BYTES,
        lang,
        cancel,
        |chunk| {
            hasher.update(chunk);
            file.write_all(chunk).map_err(|_| {
                lang.pick("Ошибка записи файла обновления на диск", "Failed to write update file to disk")
                    .to_string()
            })
        },
        &on_progress,
    );
    drop(file);

    if let Err(e) = dl_res {
        let _ = fs::remove_file(&download_path);
        return Err(e);
    }

    let actual_hex = to_hex(&hasher.finalize());
    if let Some(expected) = expected_sha256 {
        let exp_lower = expected.to_ascii_lowercase();
        if !crypto::ct_eq(actual_hex.as_bytes(), exp_lower.as_bytes()) {
            let _ = fs::remove_file(&download_path);
            return Err(DownloadErr::Message(
                lang.pick(
                    "Контрольная сумма SHA-256 не совпала — загрузка отменена",
                    "SHA-256 checksum mismatch — update aborted",
                )
                .into(),
            ));
        }
    }

    #[cfg(target_os = "windows")]
    {
        let staged_exe = append_ext(&exe_path, ".new");
        if is_zip {
            let res = extract_exe_from_zip_file(&download_path, &staged_exe, work_dir, lang);
            let _ = fs::remove_file(&download_path);
            res.map_err(DownloadErr::Message)?;
        }

        if let Err(msg) = validate_pe_executable(&staged_exe, lang) {
            let _ = fs::remove_file(&staged_exe);
            return Err(DownloadErr::Message(msg));
        }

        Ok(staged_exe)
    }

    #[cfg(target_os = "macos")]
    {
        let res = stage_macos_update(&download_path, &exe_path, &target_root, work_dir, is_zip, lang);
        if is_zip {
            let _ = fs::remove_file(&download_path);
        }
        res.map_err(DownloadErr::Message)
    }
}

#[cfg(target_os = "windows")]
fn extract_exe_from_zip_file(zip_path: &Path, staged_exe: &Path, work_dir: &Path, lang: Lang) -> Result<(), String> {
    let data = fs::read(zip_path).map_err(|_| {
        lang.pick("Не удалось прочитать скачанный архив обновления", "Failed to read downloaded update archive")
            .to_string()
    })?;
    let tmp_dir = work_dir.join(format!(".violet-update-unpack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).map_err(|_| {
        lang.pick("Не удалось создать временную папку распаковки", "Failed to create temporary unpack folder")
            .to_string()
    })?;
    let extract_res = ext_store::extract_zip(&data, &tmp_dir, lang);
    if let Err(e) = extract_res {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    let found = find_violet_exe(&tmp_dir);
    let Some(exe_in_zip) = found else {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(lang
            .pick("В архиве обновления не найден файл violet.exe", "violet.exe was not found in the update archive")
            .into());
    };
    let _ = fs::remove_file(staged_exe);
    let move_res = fs::rename(&exe_in_zip, staged_exe).or_else(|_| fs::copy(&exe_in_zip, staged_exe).map(|_| ()));
    let _ = fs::remove_dir_all(&tmp_dir);
    move_res.map_err(|_| {
        lang.pick("Не удалось извлечь violet.exe из архива", "Failed to extract violet.exe from archive")
            .to_string()
    })
}

#[cfg(target_os = "windows")]
fn find_violet_exe(dir: &Path) -> Option<PathBuf> {
    let mut fallback = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file()
                && let Some(name) = p.file_name().and_then(|n| n.to_str())
            {
                let low = name.to_ascii_lowercase();
                if low == "violet.exe" {
                    return Some(p);
                }
                if low.ends_with(".exe") && fallback.is_none() {
                    fallback = Some(p);
                }
            }
        }
    }
    fallback
}

#[cfg(target_os = "windows")]
fn validate_pe_executable(path: &Path, lang: Lang) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|_| {
        lang.pick("Файл обновления не найден", "Update file not found").to_string()
    })?;
    if (meta.len() as usize) < MIN_EXE_BYTES {
        return Err(lang
            .pick("Скачанный файл повреждён или слишком мал", "Downloaded file is corrupted or too small")
            .into());
    }
    let mut f = File::open(path).map_err(|_| {
        lang.pick("Не удалось открыть файл обновления", "Failed to open update file").to_string()
    })?;
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic).map_err(|_| {
        lang.pick("Не удалось проверить заголовок файла обновления", "Failed to inspect update executable header")
            .to_string()
    })?;
    if &magic != b"MZ" {
        return Err(lang
            .pick("Скачанный файл не является исполняемым файлом Windows", "Downloaded file is not a Windows executable")
            .into());
    }
    Ok(())
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
fn is_valid_macho_magic(magic: [u8; 4]) -> bool {
    matches!(
        magic,
        [0xCA, 0xFE, 0xBA, 0xBE] // Universal Fat (big-endian)
            | [0xBE, 0xBA, 0xFE, 0xCA] // Universal Fat (little-endian)
            | [0xCF, 0xFA, 0xED, 0xFE] // 64-bit Mach-O (little-endian, arm64/x86_64)
            | [0xFE, 0xED, 0xFA, 0xCF] // 64-bit Mach-O (big-endian)
    )
}

#[cfg(target_os = "macos")]
fn validate_macho_executable(path: &Path, lang: Lang) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|_| {
        lang.pick("Файл обновления не найден", "Update file not found").to_string()
    })?;
    if (meta.len() as usize) < MIN_EXE_BYTES {
        return Err(lang
            .pick("Скачанный файл повреждён или слишком мал", "Downloaded file is corrupted or too small")
            .into());
    }
    let mut f = File::open(path).map_err(|_| {
        lang.pick("Не удалось открыть файл обновления", "Failed to open update file").to_string()
    })?;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).map_err(|_| {
        lang.pick("Не удалось проверить заголовок файла обновления", "Failed to inspect update executable header")
            .to_string()
    })?;
    if !is_valid_macho_magic(magic) {
        return Err(lang
            .pick("Скачанный файл не является приложением macOS (Mach-O)", "Downloaded file is not a macOS executable (Mach-O)")
            .into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn find_violet_app(dir: &Path) -> Option<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else { return None };
    let mut fallback = None;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir()
            && let Some(name) = p.file_name().and_then(|n| n.to_str())
        {
            let low = name.to_ascii_lowercase();
            if low == "violet.app" {
                return Some(p);
            }
            if low.ends_with(".app") && fallback.is_none() {
                fallback = Some(p);
            }
        }
    }
    fallback
}

#[cfg(target_os = "macos")]
fn stage_macos_update(
    download_path: &Path,
    exe_path: &Path,
    target_root: &Path,
    work_dir: &Path,
    is_zip: bool,
    lang: Lang,
) -> Result<PathBuf, String> {
    if !is_zip {
        validate_macho_executable(download_path, lang)?;
        return Ok(download_path.to_path_buf());
    }
    let tmp_dir = work_dir.join(format!(".violet-update-unpack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).map_err(|_| {
        lang.pick("Не удалось создать временную папку распаковки", "Failed to create temporary unpack folder")
            .to_string()
    })?;

    let status = Command::new("/usr/bin/ditto")
        .arg("-xk")
        .arg(download_path)
        .arg(&tmp_dir)
        .status()
        .map_err(|_| {
            let _ = fs::remove_dir_all(&tmp_dir);
            lang.pick("Не удалось распаковать архив обновления (ditto)", "Failed to unpack update archive (ditto)")
                .to_string()
        })?;
    if !status.success() {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(lang
            .pick("Архив обновления повреждён (ошибка распаковки)", "Update archive is corrupted (extraction failed)")
            .into());
    }

    let Some(app_in_zip) = find_violet_app(&tmp_dir) else {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(lang
            .pick("В архиве обновления не найден пакет Violet.app", "Violet.app was not found in the update archive")
            .into());
    };
    let bin_in_app = app_in_zip.join("Contents").join("MacOS").join("violet");
    if let Err(msg) = validate_macho_executable(&bin_in_app, lang) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(msg);
    }

    if app_bundle_root(exe_path).is_some() {
        let staged_bundle = append_ext(target_root, ".new");
        let _ = fs::remove_dir_all(&staged_bundle);
        if let Err(e) = fs::rename(&app_in_zip, &staged_bundle) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(match lang {
                Lang::Ru => format!("Не удалось подготовить новый Violet.app: {e}"),
                Lang::En => format!("Failed to stage new Violet.app: {e}"),
            });
        }
        let _ = fs::remove_dir_all(&tmp_dir);
        Ok(staged_bundle)
    } else {
        let staged_exe = append_ext(exe_path, ".new");
        let _ = fs::remove_file(&staged_exe);
        let move_res = fs::rename(&bin_in_app, &staged_exe).or_else(|_| fs::copy(&bin_in_app, &staged_exe).map(|_| ()));
        let _ = fs::remove_dir_all(&tmp_dir);
        move_res.map_err(|_| {
            lang.pick("Не удалось извлечь исполняемый файл violet", "Failed to extract violet binary")
                .to_string()
        })?;
        Ok(staged_exe)
    }
}

/// Атомарно заменяет текущий браузер (`violet.exe` на Windows или `Violet.app` на macOS)
/// на подготовленную версию и перезапускает обновлённый Violet (с откатом при сбое).
pub fn apply_staged_and_relaunch(staged_path: &Path, lang: Lang) -> Result<(), String> {
    let current_exe = std::env::current_exe().map_err(|_| {
        lang.pick("Не удалось определить путь к текущему исполняемому файлу Violet", "Could not locate current Violet executable")
            .to_string()
    })?;
    let pid = std::process::id().to_string();

    #[cfg(target_os = "macos")]
    if let Some(bundle) = app_bundle_root(&current_exe)
        && staged_path.is_dir()
    {
        replace_bundle_dir(&bundle, staged_path, lang)?;
        let relaunch_exe = bundle.join("Contents").join("MacOS").join("violet");
        let spawn_res = Command::new(&relaunch_exe).args(["--wait-pid", &pid]).spawn();
        if let Err(e) = spawn_res {
            let old_bundle = append_ext(&bundle, ".old");
            let _ = fs::remove_dir_all(&bundle);
            let _ = fs::rename(&old_bundle, &bundle);
            return Err(match lang {
                Lang::Ru => format!("Не удалось запустить обновлённый Violet: {e}"),
                Lang::En => format!("Failed to launch updated Violet: {e}"),
            });
        }
        return Ok(());
    }

    replace_executable_file(&current_exe, staged_path, lang)?;

    let spawn_res = Command::new(&current_exe).args(["--wait-pid", &pid]).spawn();
    if let Err(e) = spawn_res {
        // Откатываем замену, если новый бинарник не смог запуститься
        let old_exe = append_ext(&current_exe, ".old");
        let _ = fs::remove_file(&current_exe);
        let _ = fs::rename(&old_exe, &current_exe);
        return Err(match lang {
            Lang::Ru => format!("Не удалось запустить обновлённый Violet: {e}"),
            Lang::En => format!("Failed to launch updated Violet: {e}"),
        });
    }
    Ok(())
}

/// Подменяет `target_exe` на `staged_exe` через переименование в `<target_exe>.old` (с откатом при сбое).
fn replace_executable_file(target_exe: &Path, staged_exe: &Path, lang: Lang) -> Result<(), String> {
    if !staged_exe.is_file() {
        return Err(lang
            .pick("Подготовленный файл обновления отсутствует", "Staged update executable is missing")
            .into());
    }
    let old_exe = append_ext(target_exe, ".old");
    if old_exe.exists() {
        let _ = fs::remove_file(&old_exe);
    }
    fs::rename(target_exe, &old_exe).map_err(|e| match lang {
        Lang::Ru => format!("Не удалось переименовать текущий исполняемый файл Violet: {e}"),
        Lang::En => format!("Failed to rename current Violet executable: {e}"),
    })?;
    if let Err(e) = fs::rename(staged_exe, target_exe) {
        let _ = fs::rename(&old_exe, target_exe);
        return Err(match lang {
            Lang::Ru => format!("Не удалось установить новый файл Violet: {e}"),
            Lang::En => format!("Failed to move new Violet executable into place: {e}"),
        });
    }
    Ok(())
}

/// Подменяет директорию `.app`-бандла на новую версию через `<bundle>.old` (с откатом при сбое).
#[cfg_attr(target_os = "windows", allow(dead_code))]
fn replace_bundle_dir(target_bundle: &Path, staged_bundle: &Path, lang: Lang) -> Result<(), String> {
    if !staged_bundle.is_dir() {
        return Err(lang
            .pick("Подготовленный пакет Violet.app отсутствует", "Staged Violet.app bundle is missing")
            .into());
    }
    let old_bundle = append_ext(target_bundle, ".old");
    if old_bundle.exists() {
        let _ = fs::remove_dir_all(&old_bundle);
    }
    fs::rename(target_bundle, &old_bundle).map_err(|e| match lang {
        Lang::Ru => format!("Не удалось переименовать текущий Violet.app: {e}"),
        Lang::En => format!("Failed to rename current Violet.app: {e}"),
    })?;
    if let Err(e) = fs::rename(staged_bundle, target_bundle) {
        let _ = fs::rename(&old_bundle, target_bundle);
        return Err(match lang {
            Lang::Ru => format!("Не удалось установить новый Violet.app: {e}"),
            Lang::En => format!("Failed to move new Violet.app into place: {e}"),
        });
    }
    Ok(())
}

// ─────────── Разбор GitHub Releases JSON и SHA256SUMS ───────────

/// Разбирает ответ `/repos/{owner}/{repo}/releases/latest` для текущей ОС.
/// Возвращает `Ok(None)`, если версия актуальна (или не новее `current`).
pub fn parse_release_json(json_text: &str, current: Version, lang: Lang) -> Result<Option<ReleaseInfo>, String> {
    parse_release_json_for_os(json_text, current, lang, cfg!(target_os = "macos"))
}

/// Разбирает ответ GitHub Releases API для указанной целевой ОС (`is_macos = false` → Windows, `true` → macOS).
pub fn parse_release_json_for_os(
    json_text: &str,
    current: Version,
    lang: Lang,
    is_macos: bool,
) -> Result<Option<ReleaseInfo>, String> {
    let root = JsonVal::parse(json_text).map_err(|_| {
        lang.pick("Не удалось разобрать ответ GitHub API", "Failed to parse GitHub API response").to_string()
    })?;
    let obj = root.as_obj().ok_or_else(|| {
        lang.pick("Неожиданный формат ответа GitHub API", "Unexpected GitHub API response format").to_string()
    })?;

    if obj.get("draft").and_then(JsonVal::as_bool) == Some(true)
        || obj.get("prerelease").and_then(JsonVal::as_bool) == Some(true)
    {
        return Ok(None);
    }

    let tag = obj
        .get("tag_name")
        .and_then(JsonVal::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            lang.pick("В ответе GitHub отсутствует тег версии", "GitHub release is missing tag_name").to_string()
        })?
        .to_string();

    let Some(version) = Version::parse(&tag) else {
        return Err(match lang {
            Lang::Ru => format!("Некорректный формат версии релиза: {tag}"),
            Lang::En => format!("Invalid release version tag: {tag}"),
        });
    };

    if !version.is_newer_than(current) {
        return Ok(None);
    }

    let name = obj
        .get("name")
        .and_then(JsonVal::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&tag)
        .to_string();

    let notes = clean_release_notes(obj.get("body").and_then(JsonVal::as_str).unwrap_or(""));
    let html_url = obj
        .get("html_url")
        .and_then(JsonVal::as_str)
        .filter(|u| is_trusted_github_url(u))
        .unwrap_or(RELEASES_PAGE_URL)
        .to_string();

    let assets = obj.get("assets").and_then(JsonVal::as_arr).unwrap_or(&[]);

    struct AssetCand {
        priority: u8,
        name: String,
        url: String,
        size: u64,
        digest_sha256: Option<String>,
    }

    let mut best: Option<AssetCand> = None;
    let mut sha256_url: Option<String> = None;

    for a in assets {
        let Some(aobj) = a.as_obj() else { continue };
        let Some(aname) = aobj.get("name").and_then(JsonVal::as_str) else { continue };
        let Some(aurl) = aobj.get("browser_download_url").and_then(JsonVal::as_str) else { continue };
        if !is_trusted_github_url(aurl) {
            continue;
        }
        let low = aname.to_ascii_lowercase();
        if low.contains("sha256") || low.ends_with(".sha256") || low == "checksums.txt" {
            if sha256_url.is_none() || low.contains("sha256sums") {
                sha256_url = Some(aurl.to_string());
            }
            continue;
        }

        let priority = if is_macos {
            if !low.ends_with(".zip")
                || low.contains("windows")
                || low.contains("win64")
                || low.contains("win32")
            {
                0
            } else {
                let is_mac_named = low.contains("macos") || low.contains("darwin") || low.contains("osx");
                let is_arm = low.contains("arm64") || low.contains("aarch64");
                let is_x64 = low.contains("x86_64") || low.contains("x64") || low.contains("intel");
                let arch_ok = if cfg!(target_arch = "aarch64") {
                    !is_x64 || is_arm
                } else {
                    !is_arm || is_x64
                };
                if is_mac_named && low.contains("universal") {
                    4
                } else if is_mac_named && arch_ok && (is_arm || is_x64) {
                    3
                } else if is_mac_named && !is_arm && !is_x64 {
                    2
                } else if low.contains("violet") && !is_arm && !is_x64 {
                    1
                } else {
                    0
                }
            }
        } else {
            if low.contains("macos")
                || low.contains("darwin")
                || low.contains("osx")
                || low.contains("arm64")
                || low.contains("aarch64")
                || low.ends_with(".dmg")
            {
                0
            } else if low == "violet.exe" {
                4
            } else if low.ends_with(".exe") && low.contains("violet") {
                3
            } else if low.ends_with(".exe") {
                2
            } else if low.ends_with(".zip") && low.contains("violet") {
                1
            } else {
                0
            }
        };
        if priority == 0 {
            continue;
        }
        let size = aobj.get("size").and_then(JsonVal::as_u64).unwrap_or(0);
        let digest_sha256 = aobj
            .get("digest")
            .and_then(JsonVal::as_str)
            .and_then(parse_github_digest_sha256);

        if best.as_ref().is_none_or(|b| priority > b.priority) {
            best = Some(AssetCand {
                priority,
                name: aname.to_string(),
                url: aurl.to_string(),
                size,
                digest_sha256,
            });
        }
    }

    let Some(asset) = best else {
        return Err(if is_macos {
            match lang {
                Lang::Ru => format!("Вышла версия {tag}, но в релизе нет архива для macOS (.zip)"),
                Lang::En => format!("Version {tag} is out, but the release has no macOS (.zip) asset"),
            }
        } else {
            match lang {
                Lang::Ru => format!("Вышла версия {tag}, но в релизе нет файла violet.exe"),
                Lang::En => format!("Version {tag} is out, but the release has no violet.exe asset"),
            }
        });
    };

    Ok(Some(ReleaseInfo {
        version,
        tag,
        name,
        notes,
        html_url,
        asset_name: asset.name,
        asset_url: asset.url,
        asset_size: asset.size,
        sha256_url,
        expected_sha256: asset.digest_sha256,
    }))
}

fn parse_github_digest_sha256(raw: &str) -> Option<String> {
    let hex = raw.trim().strip_prefix("sha256:")?.trim();
    if is_valid_sha256_hex(hex) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// Извлекает SHA-256 (64 hex-символа) для файла `asset_name` из `SHA256SUMS.txt` или `.sha256`.
pub fn parse_sha256_for_asset(text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim().to_ascii_lowercase();
    let mut single_hash: Option<String> = None;
    let mut hash_count = 0usize;

    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else { continue };
        if !is_valid_sha256_hex(first) {
            continue;
        }
        hash_count += 1;
        let hex = first.to_ascii_lowercase();
        if let Some(rest_name) = parts.next() {
            let cleaned = rest_name
                .trim_start_matches('*')
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(rest_name)
                .to_ascii_lowercase();
            if cleaned == target {
                return Some(hex);
            }
        } else {
            single_hash = Some(hex);
        }
    }
    if hash_count == 1 {
        single_hash
    } else {
        None
    }
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn clean_release_notes(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        // Пропускаем технические строки вроде ссылок Full Changelog и хэшей
        let low = t.to_ascii_lowercase();
        if low.starts_with("**full changelog**") || low.starts_with("full changelog:") {
            continue;
        }
        let t = t.trim_start_matches('#').trim();
        let t = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .map(|rest| format!("• {rest}"))
            .unwrap_or_else(|| t.to_string());
        let t = t.replace("**", "").replace('`', "");
        if !t.is_empty() {
            lines.push(t);
            if lines.len() >= 4 {
                break;
            }
        }
    }
    lines.join("\n")
}

/// Разрешаем загрузки только по HTTPS с официальных доменов GitHub.
pub fn is_trusted_github_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = authority.split(':').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        host.as_str(),
        "github.com"
            | "api.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

// ─────────── HTTPS клиент (WinHTTP на Windows / Security.framework TLS на macOS) ───────────

#[derive(Clone, Copy)]
enum HttpKind {
    GitHubApi,
    Asset,
}

fn user_agent() -> String {
    format!("Violet/{CURRENT_VERSION} (+https://github.com/{GITHUB_OWNER}/{GITHUB_REPO})")
}

fn http_status_error(status: u32, kind: HttpKind, lang: Lang) -> String {
    match (status, kind) {
        (404, HttpKind::GitHubApi) => lang
            .pick(
                "Релизы на GitHub не найдены (проверьте, что репозиторий публичный и опубликован релиз)",
                "No GitHub releases found (ensure the repository is public and has a published release)",
            )
            .into(),
        (403 | 429, HttpKind::GitHubApi) => lang
            .pick(
                "Превышен лимит запросов GitHub, попробуйте чуть позже",
                "GitHub API rate limit reached, please try again later",
            )
            .into(),
        _ => match lang {
            Lang::Ru => format!("GitHub вернул ошибку HTTP {status}"),
            Lang::En => format!("GitHub returned HTTP error {status}"),
        },
    }
}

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

#[cfg(target_os = "windows")]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn split_https_url(url: &str) -> Option<(&str, u16, &str)> {
    let rest = url.strip_prefix("https://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (authority, 443),
    };
    if host.is_empty() {
        return None;
    }
    Some((host, port, path))
}

#[cfg(target_os = "windows")]
fn open_winhttp_request(
    url: &str,
    headers: &[(&str, &str)],
    recv_timeout_ms: i32,
    lang: Lang,
) -> Result<(HInternet, HInternet, HInternet), String> {
    let (host, port, path) = split_https_url(url).ok_or_else(|| {
        lang.pick("Некорректный HTTPS-адрес обновления", "Invalid HTTPS update URL").to_string()
    })?;
    let ua_w = to_wide(&user_agent());
    let host_w = to_wide(host);
    let path_w = to_wide(path);
    let method_w = to_wide("GET");

    unsafe {
        let mut h_session = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if h_session.is_null() {
            h_session = WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
        }
        if h_session.is_null() {
            return Err(lang
                .pick("Не удалось инициализировать сетевой клиент Windows", "Failed to initialize Windows HTTP client")
                .into());
        }
        let session = HInternet(h_session);
        let _ = WinHttpSetTimeouts(session.0, 12_000, 12_000, 15_000, recv_timeout_ms);

        let h_conn = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if h_conn.is_null() {
            return Err(lang
                .pick("Не удалось подключиться к GitHub", "Could not connect to GitHub")
                .into());
        }
        let conn = HInternet(h_conn);

        let h_req = WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_req.is_null() {
            return Err(lang
                .pick("Не удалось создать запрос к GitHub", "Failed to create GitHub request")
                .into());
        }
        let req = HInternet(h_req);

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        );

        for &(k, v) in headers {
            let line = format!("{k}: {v}\r\n");
            let w = to_wide(&line);
            let _ = WinHttpAddRequestHeaders(
                req.0,
                &w[..w.len() - 1],
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            );
        }

        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(|_| {
            lang.pick(
                "Не удалось связаться с GitHub (проверьте интернет)",
                "Failed to reach GitHub (check your internet connection)",
            )
            .to_string()
        })?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| {
            lang.pick("GitHub не ответил на запрос", "GitHub did not respond").to_string()
        })?;

        Ok((session, conn, req))
    }
}

#[cfg(target_os = "windows")]
fn query_status_code(req: *mut c_void, lang: Lang) -> Result<u32, String> {
    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(|_| {
            lang.pick("Не удалось прочитать статус ответа GitHub", "Failed to read GitHub status code")
                .to_string()
        })?;
    }
    Ok(status)
}

#[cfg(target_os = "windows")]
fn query_content_length(req: *mut c_void) -> Option<u64> {
    let mut content_len: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut content_len as *mut u32 as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
        .ok()
        .map(|_| content_len as u64)
        .filter(|&n| n > 0)
    }
}

#[cfg(target_os = "windows")]
fn http_get_bytes(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: usize,
    lang: Lang,
    kind: HttpKind,
) -> Result<Vec<u8>, String> {
    let (_session, _conn, req) = open_winhttp_request(url, headers, 20_000, lang)?;
    let status = query_status_code(req.0, lang)?;
    if status != 200 {
        return Err(http_status_error(status, kind, lang));
    }

    let mut out = Vec::with_capacity(16 * 1024);
    unsafe {
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(req.0, &mut avail).map_err(|_| {
                lang.pick("Обрыв соединения при получении данных", "Connection lost while reading data")
                    .to_string()
            })?;
            if avail == 0 {
                break;
            }
            if out.len().saturating_add(avail as usize) > max_bytes {
                return Err(lang.pick("Ответ сервера превышает допустимый размер", "Server response is too large").into());
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut c_void, avail, &mut read).map_err(|_| {
                lang.pick("Ошибка чтения ответа GitHub", "Failed to read GitHub response").to_string()
            })?;
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
    }
    Ok(out)
}

#[cfg(target_os = "windows")]
fn http_download_stream(
    url: &str,
    hint_total: u64,
    max_bytes: usize,
    lang: Lang,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(&[u8]) -> Result<(), String>,
    on_progress: impl Fn(u64, u64),
) -> Result<u64, DownloadErr> {
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadErr::Cancelled);
    }
    let (_session, _conn, req) = open_winhttp_request(url, &[("Accept", "application/octet-stream,*/*")], 60_000, lang)
        .map_err(DownloadErr::Message)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadErr::Cancelled);
    }
    let status = query_status_code(req.0, lang).map_err(DownloadErr::Message)?;
    if status != 200 {
        return Err(DownloadErr::Message(http_status_error(status, HttpKind::Asset, lang)));
    }

    let total = query_content_length(req.0).unwrap_or(hint_total);
    if total as usize > max_bytes {
        return Err(DownloadErr::Message(
            lang.pick("Файл обновления превышает допустимый размер", "Update file exceeds maximum allowed size")
                .into(),
        ));
    }

    let mut buf = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_report_bytes: u64 = 0;
    let mut last_report_at = Instant::now();
    on_progress(0, total);

    unsafe {
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(DownloadErr::Cancelled);
            }
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(req.0, &mut avail).map_err(|_| {
                DownloadErr::Message(
                    lang.pick("Обрыв соединения при скачивании обновления", "Connection lost while downloading update")
                        .into(),
                )
            })?;
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len()) as u32;
            let mut read: u32 = 0;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, to_read, &mut read).map_err(|_| {
                DownloadErr::Message(
                    lang.pick("Ошибка чтения данных обновления", "Error reading update data").into(),
                )
            })?;
            if read == 0 {
                break;
            }
            downloaded = downloaded.saturating_add(read as u64);
            if downloaded as usize > max_bytes {
                return Err(DownloadErr::Message(
                    lang.pick("Файл обновления превышает допустимый размер", "Update file exceeds maximum allowed size")
                        .into(),
                ));
            }
            on_chunk(&buf[..read as usize]).map_err(DownloadErr::Message)?;

            let now = Instant::now();
            if downloaded.saturating_sub(last_report_bytes) >= PROGRESS_MIN_BYTES
                && now.duration_since(last_report_at) >= PROGRESS_MIN_INTERVAL
            {
                last_report_bytes = downloaded;
                last_report_at = now;
                on_progress(downloaded, total.max(downloaded));
            }
        }
    }

    on_progress(downloaded, total.max(downloaded));
    Ok(downloaded)
}

#[cfg(target_os = "macos")]
fn http_get_bytes(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: usize,
    lang: Lang,
    kind: HttpKind,
) -> Result<Vec<u8>, String> {
    if !is_trusted_github_url(url) {
        return Err(lang.pick("Некорректный HTTPS-адрес обновления", "Invalid HTTPS update URL").into());
    }
    let ua = user_agent();
    let resp = crate::platform::mac::http_get(url, &ua, headers, max_bytes, 20_000, false).map_err(|_| {
        lang.pick(
            "Не удалось связаться с GitHub (проверьте интернет)",
            "Failed to reach GitHub (check your internet connection)",
        )
        .to_string()
    })?;
    if resp.status != 200 {
        return Err(http_status_error(resp.status, kind, lang));
    }
    Ok(resp.body)
}

#[cfg(target_os = "macos")]
fn http_download_stream(
    url: &str,
    hint_total: u64,
    max_bytes: usize,
    lang: Lang,
    cancel: &AtomicBool,
    mut on_chunk: impl FnMut(&[u8]) -> Result<(), String>,
    on_progress: impl Fn(u64, u64),
) -> Result<u64, DownloadErr> {
    if cancel.load(Ordering::Relaxed) {
        return Err(DownloadErr::Cancelled);
    }
    if !is_trusted_github_url(url) {
        return Err(DownloadErr::Message(
            lang.pick("Некорректный HTTPS-адрес обновления", "Invalid HTTPS update URL").into(),
        ));
    }
    let ua = user_agent();
    let headers = [("Accept", "application/octet-stream,*/*")];
    let mut total = hint_total;
    let mut downloaded: u64 = 0;
    let mut last_report_bytes: u64 = 0;
    let mut last_report_at = Instant::now();

    let res = crate::platform::mac::http_download_stream(
        url,
        &ua,
        &headers,
        max_bytes,
        60_000,
        false,
        cancel,
        &mut total,
        |total, meta| {
            if meta.status != 200 {
                return Err(http_status_error(meta.status, HttpKind::Asset, lang));
            }
            if let Some(cl) = meta.content_length
                && cl > 0
            {
                *total = cl;
            }
            if *total as usize > max_bytes {
                return Err(lang
                    .pick("Файл обновления превышает допустимый размер", "Update file exceeds maximum allowed size")
                    .into());
            }
            on_progress(0, *total);
            Ok(())
        },
        |total, chunk| {
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded as usize > max_bytes {
                return Err(lang
                    .pick("Файл обновления превышает допустимый размер", "Update file exceeds maximum allowed size")
                    .into());
            }
            on_chunk(chunk)?;
            let now = Instant::now();
            if downloaded.saturating_sub(last_report_bytes) >= PROGRESS_MIN_BYTES
                && now.duration_since(last_report_at) >= PROGRESS_MIN_INTERVAL
            {
                last_report_bytes = downloaded;
                last_report_at = now;
                on_progress(downloaded, (*total).max(downloaded));
            }
            Ok(())
        },
    );
    match res {
        Ok(n) => {
            on_progress(n, total.max(n));
            Ok(n)
        }
        Err(crate::platform::mac::StreamErr::Cancelled) => Err(DownloadErr::Cancelled),
        Err(crate::platform::mac::StreamErr::Message(msg)) => Err(DownloadErr::Message(msg)),
    }
}

// ─────────── Потоковый SHA-256 (FIPS 180-4) ───────────

pub(crate) struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    pub(crate) fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub(crate) fn update(&mut self, mut input: &[u8]) {
        self.total_len = self.total_len.wrapping_add(input.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(input.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&input[..take]);
            self.buf_len += take;
            input = &input[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while input.len() >= 64 {
            let block: [u8; 64] = input[..64].try_into().unwrap();
            self.compress(&block);
            input = &input[64..];
        }
        if !input.is_empty() {
            self.buf[..input.len()].copy_from_slice(input);
            self.buf_len = input.len();
        }
    }

    pub(crate) fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(Self::K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        let vals = [a, b, c, d, e, f, g, hh];
        for i in 0..8 {
            self.h[i] = self.h[i].wrapping_add(vals[i]);
        }
    }
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_and_ordering() {
        let v030 = Version::parse("v0.3.0").unwrap();
        let v040 = Version::parse("0.4.0").unwrap();
        let v100 = Version::parse("V1.0").unwrap();
        assert_eq!(v030, Version { major: 0, minor: 3, patch: 0 });
        assert_eq!(v040.to_string(), "0.4.0");
        assert_eq!(v040.v_string(), "v0.4.0");
        assert_eq!(v100, Version { major: 1, minor: 0, patch: 0 });
        assert!(v040.is_newer_than(v030));
        assert!(!v030.is_newer_than(v030));
        assert!(!v030.is_newer_than(v040));
        assert!(v100.is_newer_than(v040));

        // Предрелизы и мусор отклоняются
        assert_eq!(Version::parse("v0.4.0-beta.1"), None);
        assert_eq!(Version::parse("latest"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::parse(""), None);
    }

    #[test]
    fn github_release_json_parsing_selects_violet_exe_and_checks_version() {
        let current = Version { major: 0, minor: 3, patch: 0 };
        let sample = r###"{
            "tag_name": "v0.4.0",
            "name": "Violet v0.4.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/Kentakle/violet/releases/tag/v0.4.0",
            "body": "## Что нового\n- Автообновление через GitHub\n- Исправления\n**Full Changelog**: https://github.com/Kentakle/violet/compare/v0.3.0...v0.4.0",
            "assets": [
                {
                    "name": "SHA256SUMS.txt",
                    "size": 128,
                    "browser_download_url": "https://github.com/Kentakle/violet/releases/download/v0.4.0/SHA256SUMS.txt"
                },
                {
                    "name": "violet-windows-x64.zip",
                    "size": 4500000,
                    "browser_download_url": "https://github.com/Kentakle/violet/releases/download/v0.4.0/violet-windows-x64.zip"
                },
                {
                    "name": "violet.exe",
                    "size": 5242880,
                    "digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "browser_download_url": "https://github.com/Kentakle/violet/releases/download/v0.4.0/violet.exe"
                }
            ]
        }"###;

        let rel = parse_release_json_for_os(sample, current, Lang::Ru, false)
            .unwrap()
            .expect("should detect newer release");
        assert_eq!(rel.version, Version { major: 0, minor: 4, patch: 0 });
        assert_eq!(rel.asset_name, "violet.exe");
        assert_eq!(rel.asset_size, 5242880);
        assert_eq!(
            rel.expected_sha256.as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert!(rel.sha256_url.as_deref().unwrap().ends_with("SHA256SUMS.txt"));
        assert!(rel.notes.contains("• Автообновление через GitHub"));
        assert!(!rel.notes.contains("Full Changelog"));

        // Та же или более старая версия считается актуальной
        assert!(parse_release_json_for_os(sample, Version { major: 0, minor: 4, patch: 0 }, Lang::Ru, false).unwrap().is_none());
        assert!(parse_release_json_for_os(sample, Version { major: 0, minor: 5, patch: 0 }, Lang::Ru, false).unwrap().is_none());

        // Недоверенный домен ассета игнорируется
        let untrusted = sample.replace("https://github.com/Kentakle/violet/releases/download", "https://evil.example/dl");
        assert!(parse_release_json_for_os(&untrusted, current, Lang::Ru, false).is_err());
    }

    #[test]
    fn github_release_json_dual_platform_selects_matching_os_asset() {
        let current = Version { major: 0, minor: 4, patch: 0 };
        let dual = r###"{
            "tag_name": "v0.5.0",
            "name": "Violet v0.5.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/Kentakle/violet/releases/tag/v0.5.0",
            "body": "- Поддержка macOS Universal и Windows",
            "assets": [
                {
                    "name": "SHA256SUMS.txt",
                    "size": 256,
                    "browser_download_url": "https://github.com/Kentakle/violet/releases/download/v0.5.0/SHA256SUMS.txt"
                },
                {
                    "name": "Violet-macos-universal.dmg",
                    "size": 12000000,
                    "browser_download_url": "https://github.com/Kentakle/violet/releases/download/v0.5.0/Violet-macos-universal.dmg"
                },
                {
                    "name": "Violet-macos-universal.zip",
                    "size": 11500000,
                    "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "browser_download_url": "https://github.com/Kentakle/violet/releases/download/v0.5.0/Violet-macos-universal.zip"
                },
                {
                    "name": "violet.exe",
                    "size": 5400000,
                    "digest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "browser_download_url": "https://github.com/Kentakle/violet/releases/download/v0.5.0/violet.exe"
                }
            ]
        }"###;

        let win = parse_release_json_for_os(dual, current, Lang::Ru, false)
            .unwrap()
            .expect("Windows should find violet.exe");
        assert_eq!(win.asset_name, "violet.exe");
        assert_eq!(
            win.expected_sha256.as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );

        let mac = parse_release_json_for_os(dual, current, Lang::Ru, true)
            .unwrap()
            .expect("macOS should find Violet-macos-universal.zip");
        assert_eq!(mac.asset_name, "Violet-macos-universal.zip");
        assert_eq!(
            mac.expected_sha256.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
    }

    #[test]
    fn macos_bundle_root_and_atomic_swap_work() {
        assert_eq!(
            app_bundle_root(Path::new("/Applications/Violet.app/Contents/MacOS/violet")),
            Some(PathBuf::from("/Applications/Violet.app"))
        );
        assert_eq!(app_bundle_root(Path::new("/usr/local/bin/violet")), None);
        assert!(is_valid_macho_magic([0xCA, 0xFE, 0xBA, 0xBE]));
        assert!(is_valid_macho_magic([0xCF, 0xFA, 0xED, 0xFE]));
        assert!(!is_valid_macho_magic([b'M', b'Z', 0x90, 0x00]));

        let dir = std::env::temp_dir().join(format!("violet-bundle-swap-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cur = dir.join("Violet.app");
        let staged = dir.join("Violet.app.new");
        let old = dir.join("Violet.app.old");
        fs::create_dir_all(cur.join("Contents/MacOS")).unwrap();
        fs::create_dir_all(staged.join("Contents/MacOS")).unwrap();
        fs::write(cur.join("Contents/MacOS/violet"), b"OLD_APP").unwrap();
        fs::write(staged.join("Contents/MacOS/violet"), b"NEW_APP").unwrap();

        replace_bundle_dir(&cur, &staged, Lang::Ru).unwrap();
        assert_eq!(fs::read(cur.join("Contents/MacOS/violet")).unwrap(), b"NEW_APP");
        assert_eq!(fs::read(old.join("Contents/MacOS/violet")).unwrap(), b"OLD_APP");
        assert!(!staged.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_streaming_and_checksums_parser() {
        let mut h = Sha256::new();
        h.update(b"");
        assert_eq!(
            to_hex(&h.finalize()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut h = Sha256::new();
        h.update(b"a");
        h.update(b"bc");
        assert_eq!(
            to_hex(&h.finalize()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let sums = "\
# Checksums
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  other.zip
BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB *target/release/violet.exe
";
        assert_eq!(
            parse_sha256_for_asset(sums, "violet.exe").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(parse_sha256_for_asset(sums, "missing.exe"), None);

        // Одиночный файл `.sha256` без имени
        let single = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
        assert_eq!(
            parse_sha256_for_asset(single, "violet.exe").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
    }

    #[test]
    fn trusted_github_urls_reject_spoofing_and_http() {
        assert!(is_trusted_github_url("https://github.com/Kentakle/violet/releases/download/v0.4.0/violet.exe"));
        assert!(is_trusted_github_url("https://objects.githubusercontent.com/github-production-release-asset/123"));
        assert!(is_trusted_github_url("https://api.github.com/repos/Kentakle/violet/releases/latest"));
        assert!(!is_trusted_github_url("http://github.com/Kentakle/violet"));
        assert!(!is_trusted_github_url("https://github.com.evil.test/violet.exe"));
        assert!(!is_trusted_github_url("https://github.com@evil.test/violet.exe"));
    }

    #[test]
    fn popup_suppression_respects_toggle_and_skipped_version() {
        let rel = ReleaseInfo {
            version: Version { major: 99, minor: 0, patch: 0 },
            tag: "v99.0.0".into(),
            name: "Violet v99.0.0".into(),
            notes: String::new(),
            html_url: RELEASES_PAGE_URL.into(),
            asset_name: "violet.exe".into(),
            asset_url: "https://github.com/Kentakle/violet/releases/download/v99.0.0/violet.exe".into(),
            asset_size: 1024,
            sha256_url: None,
            expected_sha256: None,
        };
        let mut st = UpdateState { phase: UpdatePhase::Available, available: Some(rel), popup_dismissed_session: false };

        assert!(st.should_show_popup(true, ""));
        // Выключенный переключатель всплывающего окна подавляет окно, но обновление остаётся в available
        assert!(!st.should_show_popup(false, ""));
        assert!(st.has_available());
        // Пропущенная именно эта версия не открывает окно снова, но более новая откроет
        assert!(!st.should_show_popup(true, "99.0.0"));
        assert!(st.should_show_popup(true, "98.0.0"));
        // Закрытие в этом сеансе не показывает окно повторно
        st.popup_dismissed_session = true;
        assert!(!st.should_show_popup(true, ""));
    }

    #[test]
    fn atomic_replace_executable_swaps_and_creates_old_backup() {
        let dir = std::env::temp_dir().join(format!("violet-updater-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let target = dir.join("violet.exe");
        let staged = dir.join("violet.exe.new");
        let old = dir.join("violet.exe.old");
        fs::write(&target, b"OLD_BINARY").unwrap();
        fs::write(&staged, b"NEW_BINARY").unwrap();

        replace_executable_file(&target, &staged, Lang::Ru).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"NEW_BINARY");
        assert_eq!(fs::read(&old).unwrap(), b"OLD_BINARY");
        assert!(!staged.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires network and a public GitHub repository with a published release"]
    fn live_github_releases_check() {
        // 1. Проверяем обычный запрос для текущей версии
        let outcome = check_latest_release(Lang::Ru);
        println!("1. Live check_latest_release(current={CURRENT_VERSION}): {outcome:?}");
        assert!(
            matches!(outcome, CheckOutcome::UpToDate | CheckOutcome::Available(_)),
            "expected UpToDate or Available from public GitHub repo, got: {outcome:?}"
        );

        // 2. Симулируем устаревшую версию v0.2.0 и проверяем полный цикл:
        //    API JSON -> разбор релиза -> скачивание violet.exe через WinHTTP (с 302 редиректом) ->
        //    прогресс -> проверка SHA-256 -> проверка PE-заголовка -> атомарная подмена во временной папке
        let body = http_get_bytes(
            RELEASES_API_URL,
            &[
                ("Accept", "application/vnd.github+json"),
                ("X-GitHub-Api-Version", "2022-11-28"),
            ],
            MAX_API_JSON_BYTES,
            Lang::Ru,
            HttpKind::GitHubApi,
        )
        .expect("GitHub API fetch failed");
        let text = String::from_utf8(body).expect("UTF-8 JSON");
        let rel = parse_release_json(&text, Version { major: 0, minor: 2, patch: 0 }, Lang::Ru)
            .expect("parse_release_json failed")
            .expect("expected release newer than v0.2.0");
        println!(
            "2. Parsed live release: tag={}, asset={}, size={}, digest={:?}",
            rel.tag, rel.asset_name, rel.asset_size, rel.expected_sha256
        );
        assert!(rel.asset_size > MIN_EXE_BYTES as u64);
        assert!(is_trusted_github_url(&rel.asset_url));

        let tmp = std::env::temp_dir().join(format!("violet-live-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let target_exe = tmp.join("violet.exe");
        let staged_exe = tmp.join("violet.exe.new");
        fs::write(&target_exe, b"DUMMY_OLD_VIOLET").unwrap();

        let cancel = AtomicBool::new(false);
        let progress_ticks = std::sync::atomic::AtomicUsize::new(0);
        let last_dl = std::sync::atomic::AtomicU64::new(0);
        let mut file = File::create(&staged_exe).unwrap();
        let mut hasher = Sha256::new();
        let dl_bytes = match http_download_stream(
            &rel.asset_url,
            rel.asset_size,
            MAX_UPDATE_BYTES,
            Lang::Ru,
            &cancel,
            |chunk| {
                hasher.update(chunk);
                file.write_all(chunk).map_err(|e| e.to_string())
            },
            |downloaded, total| {
                progress_ticks.fetch_add(1, Ordering::Relaxed);
                last_dl.store(downloaded, Ordering::Relaxed);
                assert!(total >= downloaded);
            },
        ) {
            Ok(n) => n,
            Err(DownloadErr::Cancelled) => panic!("unexpected cancel"),
            Err(DownloadErr::Message(m)) => panic!("live download failed: {m}"),
        };
        drop(file);

        let actual_sha = to_hex(&hasher.finalize());
        let ticks = progress_ticks.load(Ordering::Relaxed);
        let final_dl = last_dl.load(Ordering::Relaxed);
        println!(
            "3. Downloaded {dl_bytes} bytes ({ticks} progress updates), sha256={actual_sha}"
        );
        assert_eq!(dl_bytes, rel.asset_size);
        assert_eq!(final_dl, dl_bytes);
        assert!(ticks >= 2, "expected multiple progress updates");
        if let Some(expected) = &rel.expected_sha256 {
            assert_eq!(actual_sha, expected.to_ascii_lowercase(), "SHA-256 mismatch!");
        }
        #[cfg(target_os = "windows")]
        validate_pe_executable(&staged_exe, Lang::Ru).expect("PE validation failed");

        replace_executable_file(&target_exe, &staged_exe, Lang::Ru).expect("atomic replace failed");
        assert_eq!(fs::metadata(&target_exe).unwrap().len(), rel.asset_size);
        assert_eq!(fs::read(tmp.join("violet.exe.old")).unwrap(), b"DUMMY_OLD_VIOLET");
        assert!(!staged_exe.exists());
        let _ = fs::remove_dir_all(&tmp);
        println!("4. Full live end-to-end update pipeline verified successfully!");
    }
}
