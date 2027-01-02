//! Хранилище и логика менеджера паролей Violet.
//!
//! - Локальное хранилище: `%LOCALAPPDATA%\Violet\vault.vlt` (контейнер `VLT1`:
//!   Argon2id + AES-256-GCM с аутентификацией заголовка и атомарной записью).
//! - Портативный экспорт и импорт с паролем: файлы `.vpm` (`ContainerPurpose::Export`).
//! - Импорт из других браузеров: RFC 4180 CSV-парсер с автоопределением колонок
//!   (Chrome, Edge, Firefox, Яндекс Браузер, Opera, Brave, Vivaldi, Safari, Bitwarden, KeePassXC).
//! - Строгое сопоставление доменов (защита от фишинга и public suffix вроде `github.io`/`co.uk`).
//! - Аудит безопасности: слабые пароли, повторно используемые пароли, небезопасный HTTP.
//! - Безопасное автозаполнение WebView2 только по явному действию пользователя +
//!   предложение сохранить новый/изменённый пароль с проверкой origin на стороне Rust.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::{
    FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST,
    FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, SIGDN_FILESYSPATH,
};
#[cfg(target_os = "windows")]
use windows_core::PCWSTR;

use crate::crypto::{
    self, Argon2Params, ContainerPurpose, GenOptions, SecretKey, SecretString, Strength, VaultAuth,
    assess_password, blake2b_256_keyed, clear_clipboard_if_matches, copy_secret_to_clipboard,
    create_with_win_hello, open_with_password, open_with_win_hello, peek_container_auth,
    random_array, seal_with_master_key, seal_with_password, seal_with_win_hello_key, zeroize_vec,
};
use crate::i18n::Lang;
use crate::win_hello::{self, HelloAvailability, VerifyOutcome};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
const MAX_VAULT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CSV_BYTES: u64 = 16 * 1024 * 1024;

// ─────────── Модель данных ───────────

#[derive(Clone, Debug)]
pub struct VaultEntry {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub username: String,
    pub password: SecretString,
    pub notes: String,
    pub created_at: u64,
    pub updated_at: u64,
}

impl VaultEntry {
    pub fn display_title(&self) -> &str {
        let t = self.title.trim();
        if !t.is_empty() {
            return t;
        }
        let u = self.url.trim();
        let u = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")).unwrap_or(u);
        let u = u.strip_prefix("www.").unwrap_or(u);
        u.split(['/', '?', '#']).next().filter(|s| !s.is_empty()).unwrap_or("Без названия")
    }

    pub fn display_host(&self) -> String {
        if let Some((_, host, _)) = parse_url_origin(&normalize_entry_url(&self.url)) {
            host.strip_prefix("www.").unwrap_or(&host).to_string()
        } else {
            self.url.trim().to_string()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VaultStatus {
    /// Хранилище ещё не создано (нет `vault.vlt`)
    NotCreated,
    /// Хранилище есть на диске, но заблокировано
    Locked,
    /// Хранилище расшифровано в памяти
    Unlocked,
}

#[derive(Clone, Debug)]
pub struct PendingSave {
    pub tab_id: u64,
    pub url: String,
    pub host: String,
    pub username: String,
    pub password: SecretString,
    pub existing_id: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
}

#[derive(Clone, Debug, Default)]
pub struct AuditReport {
    pub weak_ids: Vec<u64>,
    pub reused_ids: Vec<u64>,
    pub insecure_http_ids: Vec<u64>,
    pub score: u32,
}

impl AuditReport {
    pub fn total_issues(&self) -> usize {
        self.weak_ids.len() + self.reused_ids.len() + self.insecure_http_ids.len()
    }
}

/// Назначение интерактивного запроса Windows Hello.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HelloPurpose {
    CreateVault,
    UnlockVault,
    SwitchToWinHello,
}

/// Асинхронные события от фонового криптопотока, Windows Hello и файловых диалогов.
pub enum VaultEvent {
    WinHelloAvailability(HelloAvailability),
    WinHelloVerified(HelloPurpose, VerifyOutcome),
    Created(Result<(SecretKey, [u8; 32], Argon2Params), String>),
    CreatedWinHello(Result<(SecretKey, [u8; 32], Vec<u8>), String>),
    Unlocked(Result<(Vec<VaultEntry>, SecretKey, [u8; 32], Argon2Params), String>),
    UnlockedWinHello(Result<(Vec<VaultEntry>, SecretKey, [u8; 32], Vec<u8>), String>),
    MasterChanged(Result<(SecretKey, [u8; 32], Argon2Params), String>),
    SwitchedToWinHello(Result<(SecretKey, [u8; 32], Vec<u8>), String>),
    RecoveredToPassword(Result<(Vec<VaultEntry>, SecretKey, [u8; 32], Argon2Params), String>),
    ExportFilePicked(Option<PathBuf>),
    ImportFilePicked(Option<PathBuf>),
    Exported(Result<(PathBuf, usize), String>),
    ImportedEncrypted(Result<(PathBuf, Vec<VaultEntry>), String>),
    ImportedCsv(Result<(PathBuf, Vec<VaultEntry>), String>),
}

/// Рабочее состояние менеджера паролей в памяти процесса.
pub struct PasswordStore {
    pub status: VaultStatus,
    /// Способ защиты текущего хранилища на диске (`vault.vlt`)
    pub vault_auth: VaultAuth,
    /// Доступен ли у текущего пользователя ПИН-код Windows (Windows Hello)
    pub win_hello: HelloAvailability,
    pub entries: Vec<VaultEntry>,
    master_key: Option<SecretKey>,
    kdf_salt: Option<[u8; 32]>,
    kdf_params: Argon2Params,
    /// DPAPI-обёрнутый ключ для повторного сохранения без повторного вызова DPAPI (только для `WindowsHello`)
    wrapped_key: Option<Vec<u8>>,
    next_id: u64,
    /// Фоновая криптооперация или файловый диалог в процессе
    pub busy: bool,
    pub busy_label: Option<String>,
    /// Плашка уведомления вверху панели: `(текст, ошибка?)`
    pub notice: Option<(String, bool)>,
    /// Прогрессивная задержка после неверных попыток ввода мастер-пароля
    pub failed_attempts: u32,
    pub blocked_until: Option<Instant>,
    /// Момент последней активности пользователя в хранилище (для автоблокировки)
    pub last_activity: Instant,
    /// Отпечаток секрета, момент копирования и таймер безопасной автоочистки буфера обмена
    pub clipboard_secret: Option<([u8; 32], Instant, Instant)>,
    /// Предложение сохранить/обновить пароль после отправки формы на сайте
    pub pending_save: Option<PendingSave>,
    /// Настройки и последнее значение генератора паролей
    pub gen_opts: GenOptions,
    pub generated: SecretString,
    /// Кэшированный аудит безопасности текущего набора записей
    pub audit: AuditReport,
    /// Проверено ли состояние `vault.vlt` на диске (для ленивого старта инкогнито)
    initialized: bool,
}

impl PasswordStore {
    pub fn new() -> Self {
        let mut s = Self::lazy();
        s.ensure_initialized();
        s
    }

    /// Мгновенное создание без обращений к диску и CSPRNG (для запуска окна инкогнито;
    /// реальное состояние хранилища читается только при открытии меню «Пароли»).
    pub fn lazy() -> Self {
        Self {
            status: VaultStatus::NotCreated,
            vault_auth: VaultAuth::MasterPassword,
            win_hello: HelloAvailability::Unknown,
            entries: Vec::new(),
            master_key: None,
            kdf_salt: None,
            kdf_params: Argon2Params::DEFAULT,
            wrapped_key: None,
            next_id: 1,
            busy: false,
            busy_label: None,
            notice: None,
            failed_attempts: 0,
            blocked_until: None,
            last_activity: Instant::now(),
            clipboard_secret: None,
            pending_save: None,
            gen_opts: GenOptions::default(),
            generated: SecretString::default(),
            audit: AuditReport { score: 100, ..Default::default() },
            initialized: false,
        }
    }

    /// Подгружает заголовок `vault.vlt` и начальный сгенерированный пароль при первом обращении.
    pub fn ensure_initialized(&mut self) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        let path = vault_path();
        let exists = path.as_ref().is_some_and(|p| p.is_file());
        self.status = if exists { VaultStatus::Locked } else { VaultStatus::NotCreated };
        self.vault_auth = if exists {
            path.as_deref().and_then(inspect_vault_auth).unwrap_or(VaultAuth::MasterPassword)
        } else {
            VaultAuth::MasterPassword
        };
        if self.generated.is_empty()
            && let Ok(pw) = crypto::generate_password(self.gen_opts)
        {
            self.generated = pw;
        }
    }

    pub fn is_unlocked(&self) -> bool {
        self.status == VaultStatus::Unlocked && self.master_key.is_some()
    }

    pub fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    pub fn set_notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some((text.into(), error));
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    pub fn regenerate_password(&mut self) {
        if let Ok(pw) = crypto::generate_password(self.gen_opts) {
            self.generated = pw;
        }
    }

    /// Немедленно блокирует хранилище и затирает ключ и все пароли из RAM.
    pub fn lock(&mut self) {
        if self.status == VaultStatus::NotCreated {
            return;
        }
        self.master_key = None; // SecretKey::drop затирает ключ
        self.kdf_salt = None;
        if let Some(mut wk) = self.wrapped_key.take() {
            zeroize_vec(&mut wk);
        }
        self.entries.clear(); // VaultEntry::password (SecretString::drop) затирает каждый пароль
        self.entries.shrink_to_fit();
        self.pending_save = None;
        self.audit = AuditReport::default();
        self.status = VaultStatus::Locked;
    }

    /// Проверяет автоблокировку хранилища; возвращает true, если хранилище было заблокировано.
    pub fn check_auto_lock(&mut self, lock_minutes: u32) -> bool {
        if lock_minutes == 0 || !self.is_unlocked() || self.busy {
            return false;
        }
        if self.last_activity.elapsed() >= Duration::from_secs(lock_minutes as u64 * 60) {
            self.lock();
            return true;
        }
        false
    }

    /// Следующий момент времени, когда нужно проснуться для автоблокировки или очистки буфера.
    pub fn next_timer(&self, lock_minutes: u32) -> Option<Instant> {
        let mut wake: Option<Instant> = None;
        if let Some((_, _, at)) = self.clipboard_secret {
            wake = Some(at);
        }
        if let Some(until) = self.blocked_until
            && until > Instant::now()
        {
            wake = Some(wake.map_or(until, |w| w.min(until)));
        }
        if lock_minutes > 0 && self.is_unlocked() && !self.busy {
            let lock_at = self.last_activity + Duration::from_secs(lock_minutes as u64 * 60);
            wake = Some(wake.map_or(lock_at, |w| w.min(lock_at)));
        }
        wake
    }

    /// Проверяет таймер автоочистки буфера обмена. Возвращает true, если буфер был очищен.
    pub fn check_clipboard_clear(&mut self) -> bool {
        if let Some((fp, _, at)) = self.clipboard_secret
            && Instant::now() >= at
        {
            self.clipboard_secret = None;
            return clear_clipboard_if_matches(&fp);
        }
        false
    }

    /// Немедленно пересчитывает активный таймер очистки буфера после смены настройки.
    pub fn reschedule_clipboard_clear(&mut self, clear_secs: u32) {
        if clear_secs == 0 {
            self.clipboard_secret = None;
        } else if let Some((fp, copied_at, _)) = self.clipboard_secret {
            self.clipboard_secret = Some((fp, copied_at, copied_at + Duration::from_secs(clear_secs as u64)));
        }
    }

    /// Копирует пароль через защищённый Win32-буфер (без истории Win+V и облака) и ставит таймер очистки.
    pub fn copy_secret(&mut self, secret: &str, clear_secs: u32, lang: Lang) -> bool {
        self.touch();
        match copy_secret_to_clipboard(secret) {
            Ok(fp) => {
                if clear_secs > 0 {
                    let now = Instant::now();
                    self.clipboard_secret = Some((fp, now, now + Duration::from_secs(clear_secs as u64)));
                    let msg = match lang {
                        Lang::Ru => format!("Пароль скопирован (скрыт из Win+V · очистка через {clear_secs} с)"),
                        Lang::En => format!("Password copied (hidden from Win+V · clears in {clear_secs}s)"),
                    };
                    self.set_notice(msg, false);
                } else {
                    self.clipboard_secret = None;
                    self.set_notice(
                        lang.pick("Пароль скопирован (скрыт из истории Win+V)", "Password copied (hidden from Win+V)"),
                        false,
                    );
                }
                true
            }
            Err(e) => {
                self.set_notice(e, true);
                false
            }
        }
    }

    /// Принудительно очищает буфер обмена при закрытии браузера, если там ещё наш секрет.
    pub fn clear_clipboard_now(&mut self) {
        if let Some((fp, _, _)) = self.clipboard_secret.take() {
            let _ = clear_clipboard_if_matches(&fp);
        }
    }

    pub fn apply_unlocked(
        &mut self,
        entries: Vec<VaultEntry>,
        key: SecretKey,
        salt: [u8; 32],
        params: Argon2Params,
    ) {
        self.next_id = entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        self.entries = entries;
        self.sort_entries();
        self.master_key = Some(key);
        self.kdf_salt = Some(salt);
        self.kdf_params = params;
        if let Some(mut wk) = self.wrapped_key.take() {
            zeroize_vec(&mut wk);
        }
        self.vault_auth = VaultAuth::MasterPassword;
        self.status = VaultStatus::Unlocked;
        self.failed_attempts = 0;
        self.blocked_until = None;
        self.touch();
        self.refresh_audit();
    }

    pub fn apply_unlocked_win_hello(
        &mut self,
        entries: Vec<VaultEntry>,
        key: SecretKey,
        salt: [u8; 32],
        wrapped_key: Vec<u8>,
    ) {
        self.next_id = entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        self.entries = entries;
        self.sort_entries();
        self.master_key = Some(key);
        self.kdf_salt = Some(salt);
        self.wrapped_key = Some(wrapped_key);
        self.vault_auth = VaultAuth::WindowsHello;
        self.status = VaultStatus::Unlocked;
        self.failed_attempts = 0;
        self.blocked_until = None;
        self.touch();
        self.refresh_audit();
    }

    pub fn apply_master_changed(&mut self, key: SecretKey, salt: [u8; 32], params: Argon2Params) {
        self.master_key = Some(key);
        self.kdf_salt = Some(salt);
        self.kdf_params = params;
        if let Some(mut wk) = self.wrapped_key.take() {
            zeroize_vec(&mut wk);
        }
        self.vault_auth = VaultAuth::MasterPassword;
        self.touch();
    }

    pub fn apply_switched_to_win_hello(&mut self, key: SecretKey, salt: [u8; 32], wrapped_key: Vec<u8>) {
        self.master_key = Some(key);
        self.kdf_salt = Some(salt);
        self.wrapped_key = Some(wrapped_key);
        self.vault_auth = VaultAuth::WindowsHello;
        self.touch();
    }

    pub fn record_unlock_failure(&mut self) -> u64 {
        self.failed_attempts = self.failed_attempts.saturating_add(1);
        let delay = match self.failed_attempts {
            0..=2 => 0,
            3 => 1,
            4 => 2,
            5 => 4,
            _ => 8,
        };
        if delay > 0 {
            self.blocked_until = Some(Instant::now() + Duration::from_secs(delay));
        }
        delay
    }

    pub fn blocked_remaining_secs(&self) -> u64 {
        self.blocked_until
            .and_then(|t| t.checked_duration_since(Instant::now()))
            .map_or(0, |d| d.as_secs() + u64::from(d.subsec_millis() > 0))
    }

    fn sort_entries(&mut self) {
        self.entries.sort_by(|a, b| {
            a.display_title()
                .to_lowercase()
                .cmp(&b.display_title().to_lowercase())
                .then_with(|| a.username.to_lowercase().cmp(&b.username.to_lowercase()))
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    pub fn refresh_audit(&mut self) {
        self.audit = audit_vault(&self.entries);
    }

    /// Сохраняет текущие записи в `%LOCALAPPDATA%\Violet\vault.vlt` со свежими `save_salt` и `nonce`.
    pub fn persist(&mut self) -> Result<(), String> {
        let (Some(key), Some(salt)) = (self.master_key.as_ref(), self.kdf_salt) else {
            return Err("Хранилище заблокировано".into());
        };
        let Some(path) = vault_path() else {
            return Err("Не определена папка LOCALAPPDATA".into());
        };
        let mut json = serialize_entries_json(&self.entries);
        let sealed = match self.vault_auth {
            VaultAuth::MasterPassword => {
                seal_with_master_key(key, salt, self.kdf_params, ContainerPurpose::Vault, &json)
            }
            VaultAuth::WindowsHello => match self.wrapped_key.as_deref() {
                Some(wk) => seal_with_win_hello_key(key, salt, wk, &json),
                None => Err("Ключ Windows Hello недоступен в памяти".into()),
            },
        };
        zeroize_vec(&mut json);
        let sealed = sealed?;
        atomic_write(&path, &sealed)?;
        self.touch();
        Ok(())
    }

    pub fn add_or_update(
        &mut self,
        edit_id: Option<u64>,
        title: String,
        url: String,
        username: String,
        password: SecretString,
        notes: String,
    ) -> Result<u64, String> {
        let now = unix_now();
        let url_clean = normalize_entry_url(url.trim());
        let title_clean = if title.trim().is_empty() {
            host_from_url(&url_clean).unwrap_or_else(|| url_clean.clone())
        } else {
            title.trim().to_string()
        };
        let id = if let Some(eid) = edit_id
            && let Some(slot) = self.entries.iter_mut().find(|e| e.id == eid)
        {
            slot.title = title_clean;
            slot.url = url_clean;
            slot.username = username.trim().to_string();
            slot.password = password;
            slot.notes = notes.trim().to_string();
            slot.updated_at = now;
            eid
        } else {
            let id = self.next_id;
            self.next_id += 1;
            self.entries.push(VaultEntry {
                id,
                title: title_clean,
                url: url_clean,
                username: username.trim().to_string(),
                password,
                notes: notes.trim().to_string(),
                created_at: now,
                updated_at: now,
            });
            id
        };
        self.sort_entries();
        self.refresh_audit();
        self.persist()?;
        Ok(id)
    }

    pub fn delete_entry(&mut self, id: u64) -> Result<bool, String> {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() == before {
            return Ok(false);
        }
        self.refresh_audit();
        self.persist()?;
        Ok(true)
    }

    pub fn merge_imported(&mut self, incoming: Vec<VaultEntry>) -> Result<ImportReport, String> {
        let report = merge_entries(&mut self.entries, &mut self.next_id, incoming);
        if report.added > 0 || report.updated > 0 {
            self.sort_entries();
            self.refresh_audit();
            self.persist()?;
        } else {
            self.touch();
        }
        Ok(report)
    }

    pub fn matching_for_url(&self, page_url: &str) -> Vec<&VaultEntry> {
        if !self.is_unlocked() {
            return Vec::new();
        }
        let mut exact = Vec::new();
        let mut site = Vec::new();
        for e in &self.entries {
            match match_entry_to_page(&e.url, page_url) {
                MatchKind::ExactHost => exact.push(e),
                MatchKind::SameSite => site.push(e),
                MatchKind::None => {}
            }
        }
        exact.extend(site);
        exact
    }

    /// Проверяет, нужно ли предложить сохранить/обновить пароль после отправки формы на странице.
    pub fn consider_captured_login(
        &mut self,
        tab_id: u64,
        verified_source_url: &str,
        username: String,
        password: SecretString,
    ) -> bool {
        if !self.is_unlocked() || password.is_empty() {
            return false;
        }
        let Some((is_secure, host, _)) = parse_url_origin(verified_source_url) else {
            return false;
        };
        if !is_secure {
            return false;
        }
        let user_trim = username.trim().to_string();
        let user_low = user_trim.to_lowercase();
        let mut existing_id = None;
        for e in &self.entries {
            if match_entry_to_page(&e.url, verified_source_url) != MatchKind::None {
                let same_user = e.username.trim().to_lowercase() == user_low;
                if same_user {
                    if e.password == password {
                        // Точно такая же пара логин+пароль уже сохранена
                        return false;
                    }
                    existing_id = Some(e.id);
                    break;
                }
            }
        }
        let display_host = host.strip_prefix("www.").unwrap_or(&host).to_string();
        self.pending_save = Some(PendingSave {
            tab_id,
            url: canonical_origin_url(verified_source_url).unwrap_or_else(|| format!("https://{host}")),
            host: display_host,
            username: user_trim,
            password,
            existing_id,
        });
        true
    }

    /// Принимает предложение сохранить/обновить пароль.
    pub fn accept_pending_save(&mut self) -> Result<bool, String> {
        let Some(p) = self.pending_save.take() else { return Ok(false) };
        let existing_notes = p
            .existing_id
            .and_then(|id| self.entries.iter().find(|e| e.id == id))
            .map(|e| e.notes.clone())
            .unwrap_or_default();
        let existing_title = p
            .existing_id
            .and_then(|id| self.entries.iter().find(|e| e.id == id))
            .map(|e| e.title.clone())
            .unwrap_or_else(|| p.host.clone());
        self.add_or_update(p.existing_id, existing_title, p.url, p.username, p.password, existing_notes)?;
        Ok(true)
    }
}

// ─────────── Фоновые операции (Argon2id + I/O вне UI-потока) ───────────

pub fn vault_path() -> Option<PathBuf> {
    crate::platform::data_file("vault.vlt")
}

/// Определяет способ защиты существующего `vault.vlt` по первым 8 байтам файла.
pub fn inspect_vault_auth(path: &Path) -> Option<VaultAuth> {
    use std::io::Read;
    let mut f = File::open(path).ok()?;
    let mut prefix = [0u8; 8];
    f.read_exact(&mut prefix).ok()?;
    peek_container_auth(&prefix)
}

pub fn spawn_create_vault_win_hello(emit: impl FnOnce(VaultEvent) + Send + 'static) {
    let _ = std::thread::Builder::new().name("pm-create-hello".into()).spawn(move || {
        let res = (|| {
            let Some(path) = vault_path() else {
                return Err("Не определена папка LOCALAPPDATA".into());
            };
            let mut json = serialize_entries_json(&[]);
            let sealed = create_with_win_hello(&json);
            zeroize_vec(&mut json);
            let (bytes, key, salt, wrapped_key) = sealed?;
            atomic_write(&path, &bytes)?;
            Ok((key, salt, wrapped_key))
        })();
        emit(VaultEvent::CreatedWinHello(res));
    });
}

pub fn spawn_unlock_vault_win_hello(emit: impl FnOnce(VaultEvent) + Send + 'static) {
    let _ = std::thread::Builder::new().name("pm-unlock-hello".into()).spawn(move || {
        let res = (|| {
            let Some(path) = vault_path() else {
                return Err("Не определена папка LOCALAPPDATA".into());
            };
            let meta = fs::metadata(&path).map_err(|_| "Файл хранилища не найден".to_string())?;
            if meta.len() > MAX_VAULT_BYTES {
                return Err("Файл хранилища превышает допустимый размер".into());
            }
            let data = fs::read(&path).map_err(|e| format!("Ошибка чтения хранилища: {e}"))?;
            let (mut plain, key, salt, wrapped_key) = open_with_win_hello(&data)?;
            let entries = parse_entries_json(&plain);
            zeroize_vec(&mut plain);
            let entries = entries?;
            Ok((entries, key, salt, wrapped_key))
        })();
        emit(VaultEvent::UnlockedWinHello(res));
    });
}

pub fn spawn_switch_to_win_hello(
    entries: Vec<VaultEntry>,
    emit: impl FnOnce(VaultEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("pm-rekey-hello".into()).spawn(move || {
        let res = (|| {
            let Some(path) = vault_path() else {
                return Err("Не определена папка LOCALAPPDATA".into());
            };
            let mut json = serialize_entries_json(&entries);
            let sealed = create_with_win_hello(&json);
            zeroize_vec(&mut json);
            let (bytes, key, salt, wrapped_key) = sealed?;
            atomic_write(&path, &bytes)?;
            Ok((key, salt, wrapped_key))
        })();
        drop(entries);
        emit(VaultEvent::SwitchedToWinHello(res));
    });
}

/// Восстановление хранилища Windows Hello, если пользователь позже отключил ПИН-код Windows:
/// перепроверяет, что Windows Hello действительно недоступен, расшифровывает DPAPI и сразу
/// перешифровывает хранилище новым мастер-паролем (Argon2id).
pub fn spawn_recover_win_hello_to_password(
    new_password: SecretString,
    emit: impl FnOnce(VaultEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("pm-recover-hello".into()).spawn(move || {
        let res = (|| {
            if win_hello::check_availability_blocking().is_available() {
                return Err("ПИН-код Windows доступен — войдите с помощью Windows Hello".into());
            }
            let Some(path) = vault_path() else {
                return Err("Не определена папка LOCALAPPDATA".into());
            };
            let meta = fs::metadata(&path).map_err(|_| "Файл хранилища не найден".to_string())?;
            if meta.len() > MAX_VAULT_BYTES {
                return Err("Файл хранилища превышает допустимый размер".into());
            }
            let data = fs::read(&path).map_err(|e| format!("Ошибка чтения хранилища: {e}"))?;
            let (mut plain, _old_key, _old_salt, mut old_wk) = open_with_win_hello(&data)?;
            zeroize_vec(&mut old_wk);
            let entries = parse_entries_json(&plain);
            let params = Argon2Params::DEFAULT;
            let sealed = seal_with_password(new_password.as_bytes(), params, ContainerPurpose::Vault, &plain);
            zeroize_vec(&mut plain);
            let entries = entries?;
            let (bytes, key, salt) = sealed?;
            atomic_write(&path, &bytes)?;
            Ok((entries, key, salt, params))
        })();
        drop(new_password);
        emit(VaultEvent::RecoveredToPassword(res));
    });
}

pub fn spawn_create_vault(password: SecretString, emit: impl FnOnce(VaultEvent) + Send + 'static) {
    let _ = std::thread::Builder::new().name("pm-create".into()).spawn(move || {
        let res = (|| {
            let Some(path) = vault_path() else {
                return Err("Не определена папка LOCALAPPDATA".into());
            };
            let params = Argon2Params::DEFAULT;
            let mut json = serialize_entries_json(&[]);
            let sealed = seal_with_password(password.as_bytes(), params, ContainerPurpose::Vault, &json);
            zeroize_vec(&mut json);
            let (bytes, key, salt) = sealed?;
            atomic_write(&path, &bytes)?;
            Ok((key, salt, params))
        })();
        drop(password);
        emit(VaultEvent::Created(res));
    });
}

pub fn spawn_unlock_vault(password: SecretString, emit: impl FnOnce(VaultEvent) + Send + 'static) {
    let _ = std::thread::Builder::new().name("pm-unlock".into()).spawn(move || {
        let res = (|| {
            let Some(path) = vault_path() else {
                return Err("Не определена папка LOCALAPPDATA".into());
            };
            let meta = fs::metadata(&path).map_err(|_| "Файл хранилища не найден".to_string())?;
            if meta.len() > MAX_VAULT_BYTES {
                return Err("Файл хранилища превышает допустимый размер".into());
            }
            let data = fs::read(&path).map_err(|e| format!("Ошибка чтения хранилища: {e}"))?;
            let (mut plain, key, hdr) =
                open_with_password(&data, password.as_bytes(), &[ContainerPurpose::Vault])?;
            let entries = parse_entries_json(&plain);
            zeroize_vec(&mut plain);
            let entries = entries?;
            Ok((entries, key, hdr.kdf_salt, hdr.params))
        })();
        drop(password);
        emit(VaultEvent::Unlocked(res));
    });
}

pub fn spawn_change_master_password(
    entries: Vec<VaultEntry>,
    new_password: SecretString,
    emit: impl FnOnce(VaultEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("pm-rekey".into()).spawn(move || {
        let res = (|| {
            let Some(path) = vault_path() else {
                return Err("Не определена папка LOCALAPPDATA".into());
            };
            let params = Argon2Params::DEFAULT;
            let mut json = serialize_entries_json(&entries);
            let sealed = seal_with_password(new_password.as_bytes(), params, ContainerPurpose::Vault, &json);
            zeroize_vec(&mut json);
            let (bytes, key, salt) = sealed?;
            atomic_write(&path, &bytes)?;
            Ok((key, salt, params))
        })();
        drop(entries);
        drop(new_password);
        emit(VaultEvent::MasterChanged(res));
    });
}

pub fn spawn_export_encrypted(
    path: PathBuf,
    entries: Vec<VaultEntry>,
    export_password: SecretString,
    emit: impl FnOnce(VaultEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("pm-export".into()).spawn(move || {
        let count = entries.len();
        let res = export_encrypted_vault(&path, &entries, &export_password, Argon2Params::DEFAULT)
            .map(|_| (path, count));
        drop(entries);
        drop(export_password);
        emit(VaultEvent::Exported(res));
    });
}

pub fn spawn_import_encrypted(
    path: PathBuf,
    import_password: SecretString,
    emit: impl FnOnce(VaultEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("pm-import-vpm".into()).spawn(move || {
        let res = import_encrypted_vault(&path, &import_password).map(|list| (path, list));
        drop(import_password);
        emit(VaultEvent::ImportedEncrypted(res));
    });
}

pub fn spawn_import_csv(path: PathBuf, emit: impl FnOnce(VaultEvent) + Send + 'static) {
    let _ = std::thread::Builder::new().name("pm-import-csv".into()).spawn(move || {
        let res = import_browser_csv_file(&path).map(|list| (path, list));
        emit(VaultEvent::ImportedCsv(res));
    });
}

// ─────────── Экспорт/импорт зашифрованного файла (.vpm) ───────────

pub fn export_encrypted_vault(
    path: &Path,
    entries: &[VaultEntry],
    password: &SecretString,
    params: Argon2Params,
) -> Result<usize, String> {
    let mut json = serialize_entries_json(entries);
    let sealed = seal_with_password(password.as_bytes(), params, ContainerPurpose::Export, &json);
    zeroize_vec(&mut json);
    let (bytes, _key, _salt) = sealed?;
    atomic_write(path, &bytes)?;
    Ok(entries.len())
}

pub fn import_encrypted_vault(path: &Path, password: &SecretString) -> Result<Vec<VaultEntry>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Не удалось открыть файл: {e}"))?;
    if meta.len() > MAX_VAULT_BYTES {
        return Err("Файл слишком большой (лимит 32 МБ)".into());
    }
    let data = fs::read(path).map_err(|e| format!("Ошибка чтения файла: {e}"))?;
    let (mut plain, _key, _hdr) = open_with_password(
        &data,
        password.as_bytes(),
        &[ContainerPurpose::Export, ContainerPurpose::Vault],
    )?;
    let entries = parse_entries_json(&plain);
    zeroize_vec(&mut plain);
    entries
}

/// Проверяет, начинается ли файл с сигнатуры зашифрованного контейнера `VLT1`.
pub fn is_encrypted_vault_file(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else { return false };
    let mut magic = [0u8; 4];
    use std::io::Read;
    f.read_exact(&mut magic).is_ok() && magic == crypto::CONTAINER_MAGIC
}

// ─────────── Импорт CSV из других браузеров (RFC 4180) ───────────

pub fn import_browser_csv_file(path: &Path) -> Result<Vec<VaultEntry>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Не удалось открыть CSV: {e}"))?;
    if meta.len() > MAX_CSV_BYTES {
        return Err("CSV-файл слишком большой (лимит 16 МБ)".into());
    }
    let mut raw = fs::read(path).map_err(|e| format!("Ошибка чтения CSV: {e}"))?;
    let text = String::from_utf8(raw.clone())
        .map_err(|_| "CSV-файл должен быть в кодировке UTF-8".to_string())?;
    zeroize_vec(&mut raw);
    let res = parse_browser_csv(&text);
    let mut text = text;
    crypto::zeroize_string(&mut text);
    res
}

fn detect_csv_delimiter(first_line: &str) -> char {
    let mut in_quotes = false;
    let (mut commas, mut semis) = (0usize, 0usize);
    for c in first_line.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => commas += 1,
            ';' if !in_quotes => semis += 1,
            _ => {}
        }
    }
    if semis > commas { ';' } else { ',' }
}

fn parse_csv_rows(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.is_empty() {
            in_quotes = true;
        } else if c == delim {
            row.push(std::mem::take(&mut field));
        } else if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            if row.iter().any(|s| !s.is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            if row.iter().any(|s| !s.is_empty()) {
                rows.push(std::mem::take(&mut row));
            } else {
                row.clear();
            }
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if row.iter().any(|s| !s.is_empty()) {
            rows.push(row);
        }
    }
    rows
}

/// Разбирает CSV-экспорт из Chrome, Edge, Firefox, Яндекс Браузера, Brave, Opera, Vivaldi, Safari,
/// Bitwarden, KeePassXC и 1Password.
pub fn parse_browser_csv(raw_text: &str) -> Result<Vec<VaultEntry>, String> {
    let text = raw_text.strip_prefix('\u{feff}').unwrap_or(raw_text);
    let first_line = text.lines().next().unwrap_or("");
    if first_line.trim().is_empty() {
        return Err("CSV-файл пуст".into());
    }
    let delim = detect_csv_delimiter(first_line);
    let rows = parse_csv_rows(text, delim);
    if rows.len() < 2 {
        return Err("В CSV-файле нет записей паролей".into());
    }

    let headers: Vec<String> = rows[0].iter().map(|h| h.trim().to_lowercase()).collect();
    let find_col = |names: &[&str]| -> Option<usize> {
        for &n in names {
            if let Some(i) = headers.iter().position(|h| h == n) {
                return Some(i);
            }
        }
        None
    };

    let col_url = find_col(&["url", "login_uri", "origin", "website", "web site", "address", "formactionorigin", "сайт", "адрес"]);
    let col_user = find_col(&["username", "login_username", "user", "login", "email", "e-mail", "логин", "имя пользователя"]);
    let col_pass = find_col(&["password", "login_password", "pass", "пароль"]);
    let col_title = find_col(&["name", "title", "service", "site", "название", "имя"]);
    let col_notes = find_col(&["note", "notes", "comment", "comments", "extra", "заметка", "заметки"]);
    let col_type = find_col(&["type"]);

    if col_pass.is_none() || (col_url.is_none() && col_user.is_none()) {
        return Err("Не распознаны колонки CSV (ожидаются url, username, password)".into());
    }

    let now = unix_now();
    let mut entries = Vec::new();
    for (idx, row) in rows.iter().skip(1).enumerate() {
        let get = |c: Option<usize>| -> &str {
            c.and_then(|i| row.get(i)).map(String::as_str).unwrap_or("").trim()
        };
        if let Some(ct) = col_type {
            let kind = row.get(ct).map(|s| s.trim().to_lowercase()).unwrap_or_default();
            if !kind.is_empty() && kind != "login" {
                continue;
            }
        }
        let raw_url = get(col_url);
        // Пропускаем служебные записи синхронизации Firefox
        if raw_url.starts_with("chrome://") || raw_url.starts_with("android://") && get(col_pass).is_empty() {
            continue;
        }
        let username = get(col_user).to_string();
        let password_str = get(col_pass);
        if raw_url.is_empty() && username.is_empty() && password_str.is_empty() {
            continue;
        }
        let url = normalize_entry_url(raw_url);
        let raw_title = get(col_title);
        let title = if !raw_title.is_empty() {
            raw_title.to_string()
        } else {
            host_from_url(&url).unwrap_or_else(|| url.clone())
        };
        let notes = get(col_notes).to_string();
        entries.push(VaultEntry {
            id: (idx + 1) as u64,
            title,
            url,
            username,
            password: SecretString::from(password_str),
            notes,
            created_at: now,
            updated_at: now,
        });
    }
    Ok(entries)
}

// ─────────── Умное слияние импортированных записей ───────────

fn merge_key(e: &VaultEntry) -> (String, String) {
    let url_k = match parse_url_origin(&normalize_entry_url(&e.url)) {
        Some((_, host, port)) => match port {
            Some(p) => format!("{host}:{p}"),
            None => host,
        },
        None => e.url.trim().to_lowercase(),
    };
    (url_k, e.username.trim().to_lowercase())
}

pub fn merge_entries(
    existing: &mut Vec<VaultEntry>,
    next_id: &mut u64,
    incoming: Vec<VaultEntry>,
) -> ImportReport {
    let mut report = ImportReport::default();
    let now = unix_now();

    for mut item in incoming {
        if item.url.trim().is_empty() && item.username.trim().is_empty() && item.password.is_empty() {
            report.skipped += 1;
            continue;
        }
        item.url = normalize_entry_url(item.url.trim());
        item.username = item.username.trim().to_string();
        if item.title.trim().is_empty() {
            item.title = host_from_url(&item.url).unwrap_or_else(|| item.url.clone());
        }

        let key = merge_key(&item);
        let can_match = !key.0.is_empty() || !key.1.is_empty();
        if can_match
            && let Some(slot) = existing.iter_mut().find(|e| merge_key(e) == key)
        {
            if slot.password == item.password && slot.notes == item.notes {
                report.skipped += 1;
            } else {
                slot.password = item.password;
                if !item.notes.is_empty() {
                    slot.notes = item.notes;
                }
                if !item.title.is_empty() && slot.title.is_empty() {
                    slot.title = item.title;
                }
                slot.updated_at = item.updated_at.max(now);
                report.updated += 1;
            }
        } else {
            item.id = *next_id;
            *next_id += 1;
            if item.created_at == 0 {
                item.created_at = now;
            }
            if item.updated_at == 0 {
                item.updated_at = now;
            }
            existing.push(item);
            report.added += 1;
        }
    }
    report
}

// ─────────── Строгое сопоставление доменов (Anti-Phishing) ───────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MatchKind {
    ExactHost,
    SameSite,
    None,
}

/// Популярные двухуровневые публичные суффиксы и хостинги, на которых соседние поддомены
/// принадлежат разным владельцам и НЕ должны делить пароли.
const PUBLIC_SECOND_LEVEL: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "com.au", "net.au", "org.au", "co.jp", "ne.jp", "or.jp",
    "com.br", "com.tr", "com.ua", "com.ru", "org.ru", "net.ru", "spb.ru", "msk.ru", "co.nz",
    "co.kr", "com.cn", "com.tw", "com.hk", "com.sg", "com.mx", "com.ar", "com.pl", "co.in",
    "co.za", "github.io", "gitlab.io", "pages.dev", "vercel.app", "netlify.app", "herokuapp.com",
    "appspot.com", "azurewebsites.net", "cloudfront.net", "amazonaws.com", "firebaseapp.com",
    "web.app", "workers.dev", "onrender.com", "fly.dev", "myshopify.com", "blogspot.com",
    "wordpress.com", "tumblr.com", "notion.site",
];

pub fn normalize_entry_url(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    if s.contains("://") {
        s.to_string()
    } else {
        format!("https://{s}")
    }
}

/// Разбирает origin: `(безопасная_схема?, host_lowercase, порт)`.
/// Принимает только `https://` и `http://`; для `http://` безопасны только `localhost` / loopback.
pub fn parse_url_origin(url: &str) -> Option<(bool, String, Option<u16>)> {
    let s = url.trim();
    let (is_https, rest) = if let Some(r) = s.strip_prefix("https://").or_else(|| s.strip_prefix("HTTPS://")) {
        (true, r)
    } else if let Some(r) = s.strip_prefix("http://").or_else(|| s.strip_prefix("HTTP://")) {
        (false, r)
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    // Защита от фишинга вида https://github.com@evil.com/
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let (host_raw, port) = if host_port.starts_with('[') {
        let end = host_port.find(']')?;
        let h = &host_port[..=end];
        let p = host_port[end + 1..].strip_prefix(':').and_then(|s| s.parse::<u16>().ok());
        (h, p)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        (h, p.parse::<u16>().ok())
    } else {
        (host_port, None)
    };
    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || !host.is_ascii() {
        return None;
    }
    let is_loopback = host == "localhost" || host == "127.0.0.1" || host == "[::1]";
    let secure = is_https || is_loopback;
    Some((secure, host, port))
}

pub fn host_from_url(url: &str) -> Option<String> {
    parse_url_origin(url).map(|(_, h, _)| h.strip_prefix("www.").unwrap_or(&h).to_string())
}

pub fn canonical_origin_url(url: &str) -> Option<String> {
    let (secure, host, port) = parse_url_origin(url)?;
    let scheme = if url.to_ascii_lowercase().starts_with("http://") && secure { "http" } else { "https" };
    Some(match port {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    })
}

fn is_ip_or_localhost(host: &str) -> bool {
    host == "localhost"
        || host.starts_with('[')
        || host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// Извлекает регистрируемый домен (eTLD+1) для безопасного сравнения поддоменов.
pub fn registrable_domain(host: &str) -> &str {
    if is_ip_or_localhost(host) {
        return host;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() <= 2 {
        return host;
    }
    let last2 = &host[host.len() - parts[parts.len() - 2].len() - parts[parts.len() - 1].len() - 1..];
    if PUBLIC_SECOND_LEVEL.contains(&last2) {
        // Для публичного суффикса нужно минимум 3 метки (e.g. `site.co.uk` или `user.github.io`)
        let len3 = parts[parts.len() - 3].len() + 1 + last2.len();
        &host[host.len() - len3..]
    } else {
        last2
    }
}

/// Строгая проверка соответствия записи открытой странице.
/// Никогда не разрешает автозаполнение на незашифрованном HTTP (кроме localhost).
pub fn match_entry_to_page(entry_url: &str, page_url: &str) -> MatchKind {
    let Some((page_secure, page_host, _)) = parse_url_origin(page_url) else {
        return MatchKind::None;
    };
    if !page_secure {
        return MatchKind::None;
    }
    let Some((_, entry_host, _)) = parse_url_origin(&normalize_entry_url(entry_url)) else {
        return MatchKind::None;
    };
    if entry_host == page_host {
        return MatchKind::ExactHost;
    }
    if is_ip_or_localhost(&entry_host) || is_ip_or_localhost(&page_host) {
        return MatchKind::None;
    }
    let ed = registrable_domain(&entry_host);
    let pd = registrable_domain(&page_host);
    if ed == pd && !PUBLIC_SECOND_LEVEL.contains(&ed) {
        MatchKind::SameSite
    } else {
        MatchKind::None
    }
}

// ─────────── Аудит безопасности хранилища ───────────

pub fn audit_vault(entries: &[VaultEntry]) -> AuditReport {
    if entries.is_empty() {
        return AuditReport { score: 100, ..Default::default() };
    }
    // Эфемерный случайный ключ на время аудита: пароли не попадают в HashMap в открытом виде
    let audit_key = random_array::<32>().unwrap_or([0xA5; 32]);
    let mut pw_groups: HashMap<[u8; 32], Vec<u64>> = HashMap::new();
    let mut weak_ids = Vec::new();
    let mut insecure_http_ids = Vec::new();

    for e in entries {
        let sc = assess_password(e.password.as_str());
        if matches!(sc.strength, Strength::Empty | Strength::Weak) {
            weak_ids.push(e.id);
        }
        if !e.password.is_empty() {
            let fp = blake2b_256_keyed(&audit_key, &[e.password.as_bytes()]);
            pw_groups.entry(fp).or_default().push(e.id);
        }
        if let Some((secure, _, _)) = parse_url_origin(&e.url)
            && !secure
        {
            insecure_http_ids.push(e.id);
        }
    }

    let mut reused_ids = Vec::new();
    for ids in pw_groups.values() {
        if ids.len() >= 2 {
            reused_ids.extend_from_slice(ids);
        }
    }
    reused_ids.sort_unstable();

    let n = entries.len() as f32;
    let penalty = (weak_ids.len() as f32 / n) * 55.0
        + (reused_ids.len() as f32 / n) * 35.0
        + (insecure_http_ids.len() as f32 / n) * 15.0;
    let score = (100.0 - penalty).clamp(0.0, 100.0).round() as u32;

    AuditReport { weak_ids, reused_ids, insecure_http_ids, score }
}

// ─────────── Взаимодействие с WebView2 (захват форм + безопасное автозаполнение) ───────────

/// Скрипт перехвата отправки форм входа. Передаёт в Rust только факт отправки формы;
/// Rust проверяет доверенный `args.Source()` (HTTPS) и показывает нативное окно подтверждения.
/// Страница НИКОГДА не может запросить пароли через этот IPC-канал.
pub const LOGIN_CAPTURE_INIT_SCRIPT: &str = r#"(function(){
if (window !== window.top || window.__violetPmHooked) return;
window.__violetPmHooked = true;
function isVis(el) {
  if (!el || el.disabled) return false;
  var r = el.getBoundingClientRect();
  return r.width > 0 && r.height > 0;
}
function findUsername(pw, scope) {
  var root = scope || document;
  var inputs = Array.prototype.slice.call(root.querySelectorAll('input'));
  var idx = inputs.indexOf(pw);
  if (idx < 0) idx = inputs.length;
  var best = '';
  for (var i = idx - 1; i >= 0; i--) {
    var el = inputs[i];
    if (!isVis(el)) continue;
    var t = (el.type || 'text').toLowerCase();
    if (t === 'email' || t === 'text' || t === 'tel' || t === 'username') {
      var v = (el.value || '').trim();
      if (v && v.length <= 256) { best = v; break; }
    }
  }
  return best;
}
var lastSig = '';
var lastAt = 0;
function tryCapture(scope) {
  try {
    if (!window.chrome || !window.chrome.webview || !window.chrome.webview.postMessage) return;
    var root = scope || document;
    var pws = root.querySelectorAll('input[type="password"]');
    var chosen = null;
    for (var i = 0; i < pws.length; i++) {
      if (pws[i].value && pws[i].value.length > 0 && isVis(pws[i])) { chosen = pws[i]; break; }
    }
    if (!chosen) return;
    var user = findUsername(chosen, chosen.form || root);
    var pw = chosen.value;
    if (pw.length > 1024) return;
    var now = Date.now();
    var sig = user + '\u0000' + pw.length;
    if (sig === lastSig && now - lastAt < 1500) return;
    lastSig = sig;
    lastAt = now;
    window.chrome.webview.postMessage(JSON.stringify({
      violet_pm: 'capture',
      username: user,
      password: pw
    }));
  } catch (_) {}
}
document.addEventListener('submit', function(e) {
  tryCapture(e.target && e.target.querySelectorAll ? e.target : document);
}, true);
document.addEventListener('click', function(e) {
  var t = e.target && e.target.closest ? e.target.closest('button,[type="submit"],[role="button"]') : null;
  if (t) tryCapture(t.form || document);
}, true);
document.addEventListener('keydown', function(e) {
  if (e.key === 'Enter' && e.target && e.target.tagName === 'INPUT') {
    tryCapture(e.target.form || document);
  }
}, true);
})();"#;

/// Разбирает IPC-сообщение захвата логина из WebView2.
pub fn parse_capture_ipc(body: &str) -> Option<(String, SecretString)> {
    let val = JsonVal::parse(body).ok()?;
    let obj = val.as_obj()?;
    if obj.get("violet_pm").and_then(JsonVal::as_str)? != "capture" {
        return None;
    }
    let username = obj.get("username").and_then(JsonVal::as_str).unwrap_or("").to_string();
    let password = obj.get("password").and_then(JsonVal::as_str)?;
    if password.is_empty() || password.len() > 1024 {
        return None;
    }
    Some((username, SecretString::from(password)))
}

/// Строит безопасный JS для автозаполнения формы логина/пароля в верхнем документе.
/// Вызывается ТОЛЬКО по явному клику пользователя после повторной проверки origin.
pub fn build_autofill_script(username: &str, password: &str) -> String {
    let u = json_quote(username);
    let p = json_quote(password);
    format!(
        r#"(function(){{
var u={u},p={p};
var setter=Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'value').set;
function fill(el,val){{
  if(!el||el.disabled||el.readOnly)return false;
  el.focus();
  setter.call(el,val);
  el.dispatchEvent(new Event('input',{{bubbles:true}}));
  el.dispatchEvent(new Event('change',{{bubbles:true}}));
  return true;
}}
function isVis(el){{
  if(!el||el.disabled||el.readOnly)return false;
  var r=el.getBoundingClientRect();
  return r.width>0&&r.height>0;
}}
var pws=Array.prototype.slice.call(document.querySelectorAll('input[type="password"]')).filter(isVis);
var pw=pws[0]||null;
var scope=(pw&&pw.form)||document;
var inputs=Array.prototype.slice.call(scope.querySelectorAll('input')).filter(isVis);
var userEl=null;
var limit=pw?inputs.indexOf(pw):inputs.length;
if(limit<0)limit=inputs.length;
for(var i=limit-1;i>=0;i--){{
  var t=(inputs[i].type||'text').toLowerCase();
  if(t==='email'||t==='text'||t==='tel'||t==='username'){{userEl=inputs[i];break;}}
}}
if(u&&userEl)fill(userEl,u);
if(p&&pw)fill(pw,p);
}})();"#
    )
}

// ─────────── Системные диалоги Windows (Экспорт .vpm / Импорт .vpm + .csv) ───────────

#[cfg(target_os = "windows")]
fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pick_export_file(lang: Lang, done: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    let _ = std::thread::Builder::new().name("pm-export-dialog".into()).spawn(move || {
        done(pick_export_file_blocking(lang));
    });
}

#[cfg(target_os = "windows")]
fn pick_export_file_blocking(lang: Lang) -> Option<PathBuf> {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let res = (|| -> windows_core::Result<PathBuf> {
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dialog.GetOptions()?;
            dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_OVERWRITEPROMPT)?;
            let title = wide_z(lang.pick(
                "Экспорт зашифрованного хранилища Violet",
                "Export encrypted Violet password vault",
            ));
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            let f_name = wide_z(lang.pick("Зашифрованное хранилище Violet (*.vpm)", "Violet Encrypted Vault (*.vpm)"));
            let f_spec = wide_z("*.vpm");
            let filters = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(f_name.as_ptr()),
                pszSpec: PCWSTR(f_spec.as_ptr()),
            }];
            let _ = dialog.SetFileTypes(&filters);
            let ext = wide_z("vpm");
            let _ = dialog.SetDefaultExtension(PCWSTR(ext.as_ptr()));
            let def_name = wide_z("violet-passwords.vpm");
            let _ = dialog.SetFileName(PCWSTR(def_name.as_ptr()));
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
fn pick_export_file_blocking(lang: Lang) -> Option<PathBuf> {
    crate::platform::mac::pick_save_file(
        lang.pick(
            "Экспорт зашифрованного хранилища Violet",
            "Export encrypted Violet password vault",
        ),
        "violet-passwords.vpm",
        None,
    )
}

pub fn pick_import_file(lang: Lang, done: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    let _ = std::thread::Builder::new().name("pm-import-dialog".into()).spawn(move || {
        done(pick_import_file_blocking(lang));
    });
}

#[cfg(target_os = "windows")]
fn pick_import_file_blocking(lang: Lang) -> Option<PathBuf> {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let res = (|| -> windows_core::Result<PathBuf> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dialog.GetOptions()?;
            dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST)?;
            let title = wide_z(lang.pick(
                "Импорт паролей (.vpm с паролем или .csv из браузера)",
                "Import passwords (encrypted .vpm or browser .csv)",
            ));
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));

            let n1 = wide_z(lang.pick(
                "Все поддерживаемые (*.vpm; *.csv; *.vlt)",
                "All supported (*.vpm; *.csv; *.vlt)",
            ));
            let s1 = wide_z("*.vpm;*.csv;*.vlt");
            let n2 = wide_z(lang.pick("Зашифрованный файл Violet (*.vpm; *.vlt)", "Violet Encrypted Vault (*.vpm; *.vlt)"));
            let s2 = wide_z("*.vpm;*.vlt");
            let n3 = wide_z(lang.pick("Пароли из других браузеров (*.csv)", "Browser Password Export (*.csv)"));
            let s3 = wide_z("*.csv");
            let filters = [
                COMDLG_FILTERSPEC { pszName: PCWSTR(n1.as_ptr()), pszSpec: PCWSTR(s1.as_ptr()) },
                COMDLG_FILTERSPEC { pszName: PCWSTR(n2.as_ptr()), pszSpec: PCWSTR(s2.as_ptr()) },
                COMDLG_FILTERSPEC { pszName: PCWSTR(n3.as_ptr()), pszSpec: PCWSTR(s3.as_ptr()) },
            ];
            let _ = dialog.SetFileTypes(&filters);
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
fn pick_import_file_blocking(lang: Lang) -> Option<PathBuf> {
    crate::platform::mac::pick_open_file(
        lang.pick(
            "Импорт паролей (.vpm с паролем или .csv из браузера)",
            "Import passwords (encrypted .vpm or browser .csv)",
        ),
        &["vpm", "csv", "vlt"],
    )
}

// ─────────── Атомарная запись и JSON-сериализация хранилища ───────────

fn atomic_write(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Не удалось создать папку: {e}"))?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("vault");
    let tmp = path.with_file_name(format!(".{name}.tmp.{pid}.{seq}"));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Ошибка записи файла: {e}"));
    }
    // Атомарная замена на NTFS
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Ошибка сохранения файла: {e}"));
    }
    Ok(())
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            // Дополнительно экранируем <, >, /, U+2028, U+2029 для безопасного встраивания в JS
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn serialize_entries_json(entries: &[VaultEntry]) -> Vec<u8> {
    let mut s = String::with_capacity(64 + entries.len() * 192);
    s.push_str("{\"version\":1,\"entries\":[");
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str("{\"id\":");
        s.push_str(&e.id.to_string());
        s.push_str(",\"title\":");
        s.push_str(&json_quote(&e.title));
        s.push_str(",\"url\":");
        s.push_str(&json_quote(&e.url));
        s.push_str(",\"username\":");
        s.push_str(&json_quote(&e.username));
        s.push_str(",\"password\":");
        s.push_str(&json_quote(e.password.as_str()));
        s.push_str(",\"notes\":");
        s.push_str(&json_quote(&e.notes));
        s.push_str(",\"created_at\":");
        s.push_str(&e.created_at.to_string());
        s.push_str(",\"updated_at\":");
        s.push_str(&e.updated_at.to_string());
        s.push('}');
    }
    s.push_str("]}");
    s.into_bytes()
}

fn parse_entries_json(bytes: &[u8]) -> Result<Vec<VaultEntry>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "Хранилище не является корректным UTF-8".to_string())?;
    let root = JsonVal::parse(text)?;
    let obj = root.as_obj().ok_or_else(|| "Некорректная структура хранилища".to_string())?;
    let list = obj
        .get("entries")
        .and_then(JsonVal::as_arr)
        .ok_or_else(|| "В хранилище отсутствует список записей".to_string())?;

    let mut out = Vec::with_capacity(list.len());
    for (idx, item) in list.iter().enumerate() {
        let Some(m) = item.as_obj() else { continue };
        let id = m.get("id").and_then(JsonVal::as_u64).unwrap_or((idx + 1) as u64);
        let title = m.get("title").and_then(JsonVal::as_str).unwrap_or("").to_string();
        let url = m.get("url").and_then(JsonVal::as_str).unwrap_or("").to_string();
        let username = m.get("username").and_then(JsonVal::as_str).unwrap_or("").to_string();
        let password = SecretString::from(m.get("password").and_then(JsonVal::as_str).unwrap_or(""));
        let notes = m.get("notes").and_then(JsonVal::as_str).unwrap_or("").to_string();
        let created_at = m.get("created_at").and_then(JsonVal::as_u64).unwrap_or(0);
        let updated_at = m.get("updated_at").and_then(JsonVal::as_u64).unwrap_or(created_at);
        out.push(VaultEntry { id, title, url, username, password, notes, created_at, updated_at });
    }
    Ok(out)
}

// ─────────── Минималистичный строгий JSON-парсер (без сторонних зависимостей) ───────────

enum JsonVal {
    Null,
    Bool,
    Num(u64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(HashMap<String, JsonVal>),
}

impl Drop for JsonVal {
    fn drop(&mut self) {
        if let JsonVal::Str(s) = self {
            crypto::zeroize_string(s);
        }
    }
}

impl JsonVal {
    fn parse(s: &str) -> Result<Self, String> {
        let mut p = JsonParser { bytes: s.as_bytes(), pos: 0, depth: 0 };
        let v = p.value()?;
        p.ws();
        if p.pos != p.bytes.len() {
            return Err("Лишние данные в JSON".into());
        }
        Ok(v)
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_u64(&self) -> Option<u64> {
        match self {
            JsonVal::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(v) => Some(v),
            _ => None,
        }
    }
    fn as_obj(&self) -> Option<&HashMap<String, JsonVal>> {
        match self {
            JsonVal::Obj(m) => Some(m),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn ws(&mut self) {
        while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn value(&mut self) -> Result<JsonVal, String> {
        self.ws();
        if self.depth > 32 {
            return Err("Слишком глубокая вложенность JSON".into());
        }
        self.depth += 1;
        let res = match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(JsonVal::Str),
            Some(b't') if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonVal::Bool)
            }
            Some(b'f') if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonVal::Bool)
            }
            Some(b'n') if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonVal::Null)
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err("Ожидалось значение JSON".into()),
        };
        self.depth -= 1;
        res
    }

    fn object(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '{'
        let mut map = HashMap::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Obj(map));
        }
        loop {
            self.ws();
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err("Ожидалось ':' в JSON".into());
            }
            self.pos += 1;
            let val = self.value()?;
            map.insert(key, val);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => return Err("Ожидалось ',' или '}' в JSON".into()),
            }
        }
    }

    fn array(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '['
        let mut arr = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Arr(arr));
        }
        loop {
            arr.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(arr));
                }
                _ => return Err("Ожидалось ',' или ']' в JSON".into()),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("Ожидалась строка JSON".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or("Обрыв escape в JSON")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if !self.bytes[self.pos..].starts_with(b"\\u") {
                                return Err("Некорректная суррогатная пара в JSON".into());
                            }
                            self.pos += 2;
                            let lo = self.hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&lo) {
                                return Err("Некорректная суррогатная пара в JSON".into());
                            }
                            let cp = 0x10000 + (((code as u32 - 0xD800) << 10) | (lo as u32 - 0xDC00));
                            out.push(char::from_u32(cp).ok_or("Некорректный Unicode")?);
                        } else {
                            out.push(char::from_u32(code as u32).ok_or("Некорректный Unicode")?);
                        }
                    }
                    _ => return Err("Неизвестный escape в JSON".into()),
                }
            } else if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let s = std::str::from_utf8(&self.bytes[self.pos..]).map_err(|_| "Некорректный UTF-8")?;
                let ch = s.chars().next().ok_or("Некорректный UTF-8")?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Незакрытая строка JSON".into())
    }

    fn hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("Неполный \\uXXXX в JSON".into());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).map_err(|_| "Некорректный hex")?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| "Некорректный hex в \\uXXXX".into())
    }

    fn number(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
        {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "Число JSON")?;
        let n = s.parse::<u64>().unwrap_or(0);
        Ok(JsonVal::Num(n))
    }
}

// ─────────── Тесты ───────────

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entry(id: u64, title: &str, url: &str, user: &str, pw: &str, notes: &str) -> VaultEntry {
        VaultEntry {
            id,
            title: title.into(),
            url: url.into(),
            username: user.into(),
            password: SecretString::from(pw),
            notes: notes.into(),
            created_at: 1000,
            updated_at: 1000,
        }
    }

    #[test]
    fn json_roundtrips_unicode_escapes_and_special_passwords() {
        let items = vec![
            test_entry(1, "GitHub", "https://github.com/login", "dev@example.com", "P@ss\"w\\rd\n\t🔑!", "строка 1\nстрока 2"),
            test_entry(2, "Почта", "https://mail.yandex.ru", "user", "Пароль🔐<>'\"/", ""),
        ];
        let raw = serialize_entries_json(&items);
        let parsed = parse_entries_json(&raw).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].password.as_str(), "P@ss\"w\\rd\n\t🔑!");
        assert_eq!(parsed[0].notes, "строка 1\nстрока 2");
        assert_eq!(parsed[1].password.as_str(), "Пароль🔐<>'\"/");
    }

    #[test]
    fn encrypted_export_and_import_roundtrip_with_password() {
        let dir = std::env::temp_dir().join(format!("violet-pm-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("backup.vpm");
        let entries = vec![
            test_entry(1, "GitHub", "https://github.com", "alice", "K9#mP2!xQ8vL4@zW", "work"),
            test_entry(2, "Bank", "https://bank.example.com", "alice@bank", "T7$nR5&cY1bH9*qJ", "2FA"),
        ];
        let export_pw = SecretString::from("ExportPass!2026");
        let fast = Argon2Params { m_cost: 64, t_cost: 2, p_cost: 1 };

        export_encrypted_vault(&file, &entries, &export_pw, fast).unwrap();
        assert!(is_encrypted_vault_file(&file));

        // Проверка, что файл на диске НЕ содержит пароли в открытом виде
        let raw_disk = fs::read(&file).unwrap();
        assert!(!raw_disk.windows(6).any(|w| w == b"github" || w == b"K9#mP2"));

        // Неверный пароль → ошибка
        assert!(import_encrypted_vault(&file, &SecretString::from("WrongPass")).is_err());

        // Верный пароль → точное восстановление
        let loaded = import_encrypted_vault(&file, &export_pw).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].username, "alice");
        assert_eq!(loaded[0].password.as_str(), "K9#mP2!xQ8vL4@zW");
        assert_eq!(loaded[1].notes, "2FA");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn browser_csv_parses_chrome_firefox_bitwarden_and_semicolon() {
        // Chrome / Edge / Opera / Brave
        let chrome_csv = "\u{feff}name,url,username,password,note\r\n\
                          GitHub,https://github.com/login,alice,\"P@ss, \"\"quoted\"\"!\",\"line1\nline2\"\r\n\
                          Yandex,https://passport.yandex.ru,bob,Secret#99,\r\n";
        let list = parse_browser_csv(chrome_csv).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].title, "GitHub");
        assert_eq!(list[0].password.as_str(), "P@ss, \"quoted\"!");
        assert_eq!(list[0].notes, "line1\nline2");

        // Firefox (с фильтрацией служебного chrome://FirefoxAccounts)
        let ff_csv = "\"url\",\"username\",\"password\",\"httpRealm\",\"formActionOrigin\",\"guid\"\n\
                      \"chrome://FirefoxAccounts\",\"\",\"tok\",\"\",\"\",\"1\"\n\
                      \"https://example.org\",\"carol\",\"FfPass!23\",\"\",\"https://example.org\",\"2\"\n";
        let ff = parse_browser_csv(ff_csv).unwrap();
        assert_eq!(ff.len(), 1);
        assert_eq!(ff[0].title, "example.org");
        assert_eq!(ff[0].username, "carol");
        assert_eq!(ff[0].password.as_str(), "FfPass!23");

        // Bitwarden (пропускает secure note, оставляет login)
        let bw_csv = "folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\n\
                      ,,note,WiFi,secret note,,,,,,\n\
                      ,,login,Mail,my mail,,,https://mail.example.com,me@ex.com,BwP@ssword123,\n";
        let bw = parse_browser_csv(bw_csv).unwrap();
        assert_eq!(bw.len(), 1);
        assert_eq!(bw[0].title, "Mail");
        assert_eq!(bw[0].password.as_str(), "BwP@ssword123");

        // Разделитель ';'
        let semi_csv = "url;username;password;name\nhttps://site.ru;ivan;Pass123!;Мой сайт\n";
        let semi = parse_browser_csv(semi_csv).unwrap();
        assert_eq!(semi.len(), 1);
        assert_eq!(semi[0].title, "Мой сайт");
    }

    #[test]
    fn origin_matching_blocks_phishing_http_and_shared_suffixes() {
        // Точное совпадение и законный поддомен
        assert_eq!(match_entry_to_page("https://github.com/login", "https://github.com/session"), MatchKind::ExactHost);
        assert_eq!(match_entry_to_page("https://github.com", "https://gist.github.com"), MatchKind::SameSite);

        // Защита от фишинга: поддомен-подделка, userinfo@, путь
        assert_eq!(match_entry_to_page("https://github.com", "https://evil-github.com"), MatchKind::None);
        assert_eq!(match_entry_to_page("https://github.com", "https://github.com.evil.com"), MatchKind::None);
        assert_eq!(match_entry_to_page("https://github.com", "https://github.com@evil.com/login"), MatchKind::None);

        // Защита от небезопасного HTTP (но localhost разрешён)
        assert_eq!(match_entry_to_page("https://github.com", "http://github.com/login"), MatchKind::None);
        assert_eq!(match_entry_to_page("http://localhost:3000", "http://localhost:3000/login"), MatchKind::ExactHost);

        // Public suffixes: разные владельцы на github.io и co.uk НЕ пересекаются
        assert_eq!(match_entry_to_page("https://alice.github.io", "https://bob.github.io"), MatchKind::None);
        assert_eq!(match_entry_to_page("https://alice.github.io", "https://alice.github.io/app"), MatchKind::ExactHost);
        assert_eq!(match_entry_to_page("https://bank.co.uk", "https://evil.co.uk"), MatchKind::None);
    }

    #[test]
    fn merge_deduplicates_and_audit_detects_weak_reused_and_http() {
        let mut list = vec![
            test_entry(1, "A", "https://a.com", "u", "123456", ""),
            test_entry(2, "B", "http://b.com", "u", "123456", ""),
        ];
        let mut next_id = 3;
        let incoming = vec![
            test_entry(10, "A", "https://a.com", "u", "123456", ""), // дубль → skipped
            test_entry(11, "B", "http://b.com", "u", "NewStrong!88#Kq", ""), // обновлён
            test_entry(12, "C", "https://c.com", "u", "123456", ""), // новый
        ];
        let rep = merge_entries(&mut list, &mut next_id, incoming);
        assert_eq!(rep, ImportReport { added: 1, updated: 1, skipped: 1 });

        let audit = audit_vault(&list);
        assert_eq!(audit.weak_ids, vec![1, 3]);
        assert_eq!(audit.reused_ids, vec![1, 3]);
        assert_eq!(audit.insecure_http_ids, vec![2]);
        assert!(audit.score < 80);
    }

    #[test]
    fn ipc_capture_and_autofill_script_escape_hostile_characters() {
        let ipc = r#"{"violet_pm":"capture","username":"a\"b","password":"p'</script>\\n"}"#;
        let (u, p) = parse_capture_ipc(ipc).unwrap();
        assert_eq!(u, "a\"b");
        assert_eq!(p.as_str(), "p'</script>\\n");
        assert!(parse_capture_ipc(r#"{"violet_pm":"other","password":"x"}"#).is_none());
        assert!(parse_capture_ipc(r#"{"violet_pm":"capture","password":""}"#).is_none());

        let js = build_autofill_script("user\"'</script>", "pass\\\n\"</script>");
        assert!(!js.contains("</script>"));
        assert!(js.contains("\\u003c/script\\u003e"));
    }

    #[test]
    fn reschedule_clipboard_clear_updates_or_cancels_active_timer() {
        let mut store = PasswordStore::new();
        let copied = Instant::now();
        store.clipboard_secret = Some(([7u8; 32], copied, copied + Duration::from_secs(30)));

        store.reschedule_clipboard_clear(15);
        let (_, c1, at1) = store.clipboard_secret.expect("timer still scheduled");
        assert_eq!(c1, copied);
        assert_eq!(at1, copied + Duration::from_secs(15));

        store.reschedule_clipboard_clear(0);
        assert!(store.clipboard_secret.is_none());
    }

    #[test]
    fn lazy_store_defers_generation_until_initialized() {
        let mut store = PasswordStore::lazy();
        assert!(!store.initialized);
        assert!(store.generated.is_empty());
        assert!(!store.is_unlocked());

        store.ensure_initialized();
        assert!(store.initialized);
        assert!(!store.generated.is_empty());
        let first_gen = store.generated.as_str().to_string();
        store.ensure_initialized();
        assert_eq!(store.generated.as_str(), first_gen);
    }
}
