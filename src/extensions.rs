//! Расширения браузера (Chromium / WebView2).
//!
//! Управляются через профиль WebView2 (`ICoreWebView2Profile7`):
//! - установка распакованных расширений из папки (с файлом `manifest.json`);
//! - список установленных расширений, включение/отключение и удаление.
//!
//! Пути добавленных папок дополнительно сохраняются в `%LOCALAPPDATA%\Violet\extensions.ini`,
//! чтобы показывать версию и описание из `manifest.json` (сам WebView2 отдаёт только id и имя).

use std::collections::{HashMap, HashSet};
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "windows")]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(target_os = "windows")]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_DOWNLOAD_STATE, COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
    COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, ICoreWebView2_2, ICoreWebView2_13,
    ICoreWebView2BrowserExtension, ICoreWebView2DownloadOperation,
    ICoreWebView2DownloadStartingEventArgs, ICoreWebView2Profile7,
};
#[cfg(target_os = "windows")]
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    ProfileAddBrowserExtensionCompletedHandler,
    ProfileGetBrowserExtensionsCompletedHandler, StateChangedEventHandler, take_pwstr,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
    SIGDN_FILESYSPATH,
};
#[cfg(target_os = "windows")]
use windows_core::{BOOL, Interface, PCWSTR, PWSTR};
use wry::WebView;
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

use crate::ext_store::{self, StoreKind, UnpackedExt};
#[cfg(target_os = "windows")]
use crate::i18n;
use crate::i18n::Lang;

#[cfg(target_os = "windows")]
static DL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Встроенные системные компоненты WebView2/Edge — скрываем из списка пользователя
const BUILTIN_IDS: &[&str] = &[
    "dgiklkfkllikcanfonkcabmbdfmgleag", // Microsoft Clipboard Extension
    "mhjfbmdgcfjbbpaeojofohoefgiehjai", // Microsoft Edge PDF Viewer
];

fn is_builtin(id: &str) -> bool {
    BUILTIN_IDS.contains(&id)
}

/// Минимальные данные, которые отдаёт сам WebView2
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawExtension {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

/// Расширение для отображения в меню
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub version: Option<String>,
    pub description: Option<String>,
    pub path: Option<PathBuf>,
}

impl Extension {
    /// Подпись под названием в списке расширений
    pub fn subtitle(&self) -> String {
        match (&self.version, &self.description) {
            (Some(v), Some(d)) => format!("v{v} · {d}"),
            (None, Some(d)) => d.clone(),
            (Some(v), None) => format!("v{v} · ID: {}", self.id),
            (None, None) => format!("ID: {}", self.id),
        }
    }
}

/// Состояние списка расширений (в памяти и в меню)
#[derive(Clone, Debug)]
pub struct ExtensionsState {
    pub items: Vec<Extension>,
    /// Первый запрос к WebView2 ещё не завершён
    pub loading: bool,
    /// Если WebView2 Runtime не поддерживает расширения (нужна 120+)
    pub unsupported: Option<String>,
    /// Идёт выбор папки в системном диалоге
    pub picking: bool,
    /// Короткое уведомление вверху меню: (текст, ошибка?)
    pub notice: Option<(String, bool)>,
    /// ID расширений, которые прямо сейчас скачиваются/устанавливаются из магазина
    pub installing: HashSet<String>,
    /// Известные пути папок расширений: id → папка (для чтения версии и описания)
    paths: HashMap<String, PathBuf>,
    /// Запасное соответствие store_id → webview2_id (если профиль выдал иной ID)
    aliases: HashMap<String, String>,
    /// Активный язык интерфейса (для выбора локали `_locales/*/messages.json`)
    lang: Lang,
    /// Расширения отключены, т.к. окно запущено в режиме инкогнито
    incognito: bool,
}

fn incognito_disabled_msg(lang: Lang) -> String {
    lang.pick(
        "Расширения отключены в режиме инкогнито ради вашей конфиденциальности",
        "Extensions are disabled in incognito mode to protect your privacy",
    )
    .to_string()
}

impl ExtensionsState {
    pub fn new(lang: Lang) -> Self {
        let (paths, aliases) = load_store_meta();
        Self {
            items: Vec::new(),
            loading: true,
            unsupported: None,
            picking: false,
            notice: None,
            installing: HashSet::new(),
            paths,
            aliases,
            lang,
            incognito: false,
        }
    }

    pub fn incognito(lang: Lang) -> Self {
        Self {
            items: Vec::new(),
            loading: false,
            unsupported: Some(incognito_disabled_msg(lang)),
            picking: false,
            notice: None,
            installing: HashSet::new(),
            paths: HashMap::new(),
            aliases: HashMap::new(),
            lang,
            incognito: true,
        }
    }

    /// Обновляет язык интерфейса и перечитывает локализованные описания из `manifest.json` / `_locales`.
    pub fn set_lang(&mut self, lang: Lang) {
        if self.lang == lang {
            return;
        }
        self.lang = lang;
        if self.incognito {
            self.unsupported = Some(incognito_disabled_msg(lang));
            return;
        }
        for item in &mut self.items {
            if let Some(folder) = item.path.as_deref() {
                let (version, description) = read_manifest_meta(folder, lang);
                item.version = version;
                item.description = description;
            }
        }
    }

    pub fn set_notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some((text.into(), error));
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    pub fn remember_path(&mut self, id: &str, path: PathBuf) {
        self.paths.insert(id.to_string(), path);
        save_store_meta(&self.paths, &self.aliases);
    }

    pub fn remember_alias(&mut self, store_id: &str, actual_id: &str) {
        if store_id != actual_id {
            self.aliases.insert(store_id.to_string(), actual_id.to_string());
            save_store_meta(&self.paths, &self.aliases);
        }
    }

    /// Забывает сохранённый путь расширения и возвращает его (чтобы можно было удалить управляемую папку).
    pub fn forget_path(&mut self, id: &str) -> Option<PathBuf> {
        let old = self.paths.remove(id);
        let before_aliases = self.aliases.len();
        self.aliases.retain(|k, v| k != id && v != id);
        if old.is_some() || self.aliases.len() != before_aliases {
            save_store_meta(&self.paths, &self.aliases);
        }
        old
    }

    /// Преобразует ID из магазина в фактический ID в профиле WebView2.
    pub fn resolve_id<'a>(&'a self, id: &'a str) -> &'a str {
        self.aliases.get(id).map(String::as_str).unwrap_or(id)
    }

    pub fn find_by_store_id(&self, store_id: &str) -> Option<&Extension> {
        let actual = self.resolve_id(store_id);
        self.items.iter().find(|e| e.id == actual || e.id == store_id)
    }

    pub fn is_installing(&self, store_id: &str) -> bool {
        self.installing.contains(store_id)
    }

    /// Мгновенно добавляет/обновляет расширение в списке (до ответа `GetBrowserExtensions`),
    /// чтобы страница магазина сразу видела новый статус без гонки.
    pub fn upsert_local(&mut self, raw: &RawExtension, folder: &Path) {
        let (version, description) = read_manifest_meta(folder, self.lang);
        let entry = Extension {
            id: raw.id.clone(),
            name: raw.name.clone(),
            enabled: raw.enabled,
            version,
            description,
            path: Some(folder.to_path_buf()),
        };
        if let Some(slot) = self.items.iter_mut().find(|e| e.id == raw.id) {
            *slot = entry;
        } else {
            self.items.push(entry);
            self.items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        }
    }

    pub fn remove_local(&mut self, id: &str) {
        self.items.retain(|e| e.id != id);
    }

    /// Список расширений для синхронизации с магазинами (включая запасные алиасы ID).
    pub fn store_view(&self) -> Vec<Extension> {
        let mut out = self.items.clone();
        for (store_id, actual_id) in &self.aliases {
            if out.iter().any(|e| e.id == *store_id) {
                continue;
            }
            if let Some(base) = self.items.iter().find(|e| e.id == *actual_id) {
                let mut aliased = base.clone();
                aliased.id = store_id.clone();
                out.push(aliased);
            }
        }
        out
    }

    /// Применяет свежий список из WebView2, дополняя метаданными из `manifest.json`
    pub fn apply_loaded(&mut self, raw: Vec<RawExtension>) {
        self.loading = false;
        self.unsupported = None;
        let lang = self.lang;
        let mut items: Vec<Extension> = raw
            .into_iter()
            .filter(|r| !is_builtin(&r.id))
            .map(|r| {
                let path = self.paths.get(&r.id).cloned();
                let (version, description) = path.as_deref().map(|p| read_manifest_meta(p, lang)).unwrap_or((None, None));
                Extension { id: r.id, name: r.name, enabled: r.enabled, version, description, path }
            })
            .collect();
        // Стабильный порядок по имени (без учёта регистра), затем по id
        items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        // Чистим пути и алиасы расширений, которых больше нет в профиле
        let before_p = self.paths.len();
        let before_a = self.aliases.len();
        self.paths.retain(|id, _| items.iter().any(|e| &e.id == id));
        self.aliases.retain(|_, actual| items.iter().any(|e| &e.id == actual));
        if self.paths.len() != before_p || self.aliases.len() != before_a {
            save_store_meta(&self.paths, &self.aliases);
        }
        self.items = items;
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let all = self.items.len();
        let enabled = self.items.iter().filter(|e| e.enabled).count();
        (all, enabled, all - enabled)
    }
}

/// Откуда инициирована установка расширения
#[derive(Clone, Debug)]
pub enum InstallSource {
    /// Локальная папка через меню `Ctrl + .`
    Folder,
    /// Страница магазина (кнопка «Установить» / «Получить» на самом сайте)
    Store { tab_id: u64, req_id: u64, store_id: String },
    /// Перехваченная загрузка `.crx`-файла с любого сайта
    CrxDownload,
}

/// Асинхронные события от WebView2, фоновой загрузки CRX и диалога выбора папки
pub enum ExtEvent {
    Loaded(Result<Vec<RawExtension>, String>),
    Unpacked {
        source: InstallSource,
        result: Result<UnpackedExt, String>,
    },
    Added {
        source: InstallSource,
        expected_id: Option<String>,
        folder: PathBuf,
        result: Result<RawExtension, String>,
        /// Исходный `manifest.json` до вставки `"key"` — для запасного повтора без `"key"`
        fallback_manifest: Option<String>,
    },
    Toggled {
        reply: Option<(u64, u64)>,
        result: Result<(), String>,
    },
    Removed {
        reply: Option<(u64, u64)>,
        result: Result<String, String>,
    },
    FolderPicked(Option<PathBuf>),
}

// ─────────── WebView2 COM (Windows) / статус WebKit (macOS) ───────────

#[cfg(target_os = "windows")]
mod backend {
    use super::*;

    fn profile7(webview: &WebView, lang: Lang) -> Result<ICoreWebView2Profile7, String> {
        let unsupported_msg =
            lang.pick("Расширения требуют WebView2 Runtime 120 или новее", "Extensions require WebView2 Runtime 120 or newer");
        let wv13: ICoreWebView2_13 = webview.webview().cast().map_err(|_| unsupported_msg.to_string())?;
        let profile = unsafe { wv13.Profile() }.map_err(|e| match lang {
            Lang::Ru => format!("Не удалось открыть профиль WebView2 ({:#x})", e.code().0 as u32),
            Lang::En => format!("Failed to open WebView2 profile ({:#x})", e.code().0 as u32),
        })?;
        profile.cast().map_err(|_| unsupported_msg.to_string())
    }

    unsafe fn read_ext(ext: &ICoreWebView2BrowserExtension) -> Option<RawExtension> {
        let mut id_pw = PWSTR::null();
        unsafe { ext.Id(&mut id_pw) }.ok()?;
        let id = take_pwstr(id_pw);
        let mut name_pw = PWSTR::null();
        unsafe { ext.Name(&mut name_pw) }.ok()?;
        let name = take_pwstr(name_pw);
        let mut enabled = BOOL::default();
        unsafe { ext.IsEnabled(&mut enabled) }.ok()?;
        let name = if name.trim().is_empty() { id.clone() } else { name };
        Some(RawExtension { id, name, enabled: enabled.as_bool() })
    }

    fn hr_error(action: &str, code: i32, lang: Lang) -> String {
        let u = code as u32;
        match (u, lang) {
            (0x8007_0057, Lang::Ru) => format!("{action}: неверная папка или повреждённый manifest.json"),
            (0x8007_0057, Lang::En) => format!("{action}: invalid folder or corrupted manifest.json"),
            (0x8007_0002 | 0x8007_0003, Lang::Ru) => format!("{action}: папка или manifest.json не найдены"),
            (0x8007_0002 | 0x8007_0003, Lang::En) => format!("{action}: folder or manifest.json not found"),
            (0x8007_0005, Lang::Ru) => format!("{action}: нет доступа к выбранной папке"),
            (0x8007_0005, Lang::En) => format!("{action}: access denied to the selected folder"),
            (0x8000_4001 | 0x8007_0032, Lang::Ru) => "Расширения не поддерживаются в этом профиле WebView2".into(),
            (0x8000_4001 | 0x8007_0032, Lang::En) => "Extensions are not supported in this WebView2 profile".into(),
            (_, Lang::Ru) => format!("{action} (код {u:#010x})"),
            (_, Lang::En) => format!("{action} (code {u:#010x})"),
        }
    }

    pub fn fetch_list(webview: &WebView, lang: Lang, emit: impl Fn(ExtEvent) + Clone + 'static) {
        let p7 = match profile7(webview, lang) {
            Ok(p) => p,
            Err(msg) => {
                emit(ExtEvent::Loaded(Err(msg)));
                return;
            }
        };
        let load_err = lang.pick("Не удалось загрузить список расширений", "Failed to load extensions");
        let emit_cb = emit.clone();
        let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
            let res = if let Err(e) = hr {
                Err(hr_error(load_err, e.code().0, lang))
            } else if let Some(list) = list {
                let mut out = Vec::new();
                let mut count = 0u32;
                if unsafe { list.Count(&mut count) }.is_ok() {
                    for i in 0..count {
                        if let Ok(ext) = unsafe { list.GetValueAtIndex(i) }
                            && let Some(item) = unsafe { read_ext(&ext) }
                        {
                            if is_builtin(&item.id) {
                                if !item.enabled {
                                    let noop = BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())));
                                    let _ = unsafe { ext.Enable(true, &noop) };
                                }
                                continue;
                            }
                            out.push(item);
                        }
                    }
                }
                Ok(out)
            } else {
                Ok(Vec::new())
            };
            emit_cb(ExtEvent::Loaded(res));
            Ok(())
        }));
        if let Err(e) = unsafe { p7.GetBrowserExtensions(&handler) } {
            emit(ExtEvent::Loaded(Err(hr_error(load_err, e.code().0, lang))));
        }
    }

    pub fn browser_version(webview: &WebView) -> String {
        if let Ok(wv2) = webview.webview().cast::<ICoreWebView2_2>()
            && let Ok(env) = unsafe { wv2.Environment() }
        {
            let mut pw = PWSTR::null();
            if unsafe { env.BrowserVersionString(&mut pw) }.is_ok() {
                let s = take_pwstr(pw);
                let ver = s.split_whitespace().next().unwrap_or("");
                if !ver.is_empty() {
                    return ver.to_string();
                }
            }
        }
        "134.0.0.0".to_string()
    }

    pub unsafe fn handle_crx_download(
        args: &ICoreWebView2DownloadStartingEventArgs,
        op: &ICoreWebView2DownloadOperation,
        emit: &(impl Fn(ExtEvent) + Clone + Send + 'static),
    ) {
        unsafe {
            let Some(dl_dir) = ext_store::downloads_dir() else { return };
            if std::fs::create_dir_all(&dl_dir).is_err() {
                return;
            }
            let seq = DL_SEQ.fetch_add(1, Ordering::Relaxed);
            let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
            let tmp_path = dl_dir.join(format!("dl-{ts}-{seq}.crx"));
            let wide: Vec<u16> = tmp_path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            if args.SetResultFilePath(PCWSTR(wide.as_ptr())).is_err() {
                return;
            }
            let _ = args.SetHandled(true);

            let emit_state = emit.clone();
            let path_for_cb = tmp_path.clone();
            let mut fired = false;
            let state_handler = StateChangedEventHandler::create(Box::new(move |op_opt, _| {
                if fired {
                    return Ok(());
                }
                let Some(op) = op_opt else { return Ok(()) };
                let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
                if op.State(&mut state).is_err() {
                    return Ok(());
                }
                if state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                    fired = true;
                    install_from_crx_file(
                        path_for_cb.clone(),
                        InstallSource::CrxDownload,
                        i18n::current(),
                        emit_state.clone(),
                    );
                } else if state == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                    fired = true;
                    let _ = std::fs::remove_file(&path_for_cb);
                    let lang = i18n::current();
                    emit_state(ExtEvent::Unpacked {
                        source: InstallSource::CrxDownload,
                        result: Err(lang
                            .pick(
                                "Загрузка файла расширения .crx была прервана",
                                "Extension .crx download was interrupted",
                            )
                            .into()),
                    });
                }
                Ok(())
            }));
            let mut st_token = 0i64;
            let _ = op.add_StateChanged(&state_handler, &mut st_token);
        }
    }

    pub fn add_unpacked_with_source(
        webview: &WebView,
        folder: PathBuf,
        source: InstallSource,
        expected_id: Option<String>,
        fallback_manifest: Option<String>,
        lang: Lang,
        emit: impl Fn(ExtEvent) + Clone + 'static,
    ) {
        if !folder.is_dir() {
            emit(ExtEvent::Added {
                source,
                expected_id,
                folder,
                result: Err(lang.pick("Выбранная папка не существует", "Selected folder does not exist").into()),
                fallback_manifest: None,
            });
            return;
        }
        if !folder.join("manifest.json").is_file() {
            emit(ExtEvent::Added {
                source,
                expected_id,
                folder,
                result: Err(lang
                    .pick(
                        "В выбранной папке нет файла manifest.json",
                        "Selected folder does not contain manifest.json",
                    )
                    .into()),
                fallback_manifest: None,
            });
            return;
        }
        let p7 = match profile7(webview, lang) {
            Ok(p) => p,
            Err(msg) => {
                emit(ExtEvent::Added {
                    source,
                    expected_id,
                    folder,
                    result: Err(msg),
                    fallback_manifest: None,
                });
                return;
            }
        };
        let add_err = lang.pick("Не удалось добавить расширение", "Failed to add extension");
        let read_err = lang.pick(
            "Расширение добавлено, но не удалось прочитать его данные",
            "Extension added, but failed to read its info",
        );
        let wide: Vec<u16> = folder.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let emit_cb = emit.clone();
        let mut folder_slot = Some(folder.clone());
        let mut source_slot = Some(source.clone());
        let mut exp_slot = expected_id.clone();
        let mut fb_slot = fallback_manifest;
        let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
            let source = source_slot.take().unwrap_or(InstallSource::Folder);
            let expected_id = exp_slot.take();
            let folder = folder_slot.take().unwrap_or_default();
            let fb_raw = fb_slot.take();
            let (res, fallback_manifest) = if let Err(e) = hr {
                (Err(hr_error(add_err, e.code().0, lang)), fb_raw)
            } else if let Some(ext) = ext {
                match unsafe { read_ext(&ext) } {
                    Some(raw) => (Ok(raw), None),
                    None => (Err(read_err.into()), None),
                }
            } else {
                (Err(add_err.into()), None)
            };
            emit_cb(ExtEvent::Added { source, expected_id, folder, result: res, fallback_manifest });
            Ok(())
        }));
        if let Err(e) = unsafe { p7.AddBrowserExtension(PCWSTR(wide.as_ptr()), &handler) } {
            emit(ExtEvent::Added {
                source,
                expected_id,
                folder,
                result: Err(hr_error(add_err, e.code().0, lang)),
                fallback_manifest: None,
            });
        }
    }

    pub fn set_enabled(
        webview: &WebView,
        id: String,
        enabled: bool,
        reply: Option<(u64, u64)>,
        lang: Lang,
        emit: impl Fn(ExtEvent) + Clone + 'static,
    ) {
        let p7 = match profile7(webview, lang) {
            Ok(p) => p,
            Err(msg) => {
                emit(ExtEvent::Toggled { reply, result: Err(msg) });
                return;
            }
        };
        let state_err = lang.pick("Не удалось изменить состояние", "Failed to change extension state");
        let not_found_err = lang.pick("Расширение не найдено", "Extension not found");
        let read_list_err = lang.pick("Не удалось прочитать список расширений", "Failed to read extensions list");
        let toggle_err = lang.pick("Не удалось переключить расширение", "Failed to toggle extension");
        let emit_cb = emit.clone();
        let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
            if let Err(e) = hr {
                emit_cb(ExtEvent::Toggled {
                    reply,
                    result: Err(hr_error(state_err, e.code().0, lang)),
                });
                return Ok(());
            }
            let Some(list) = list else {
                emit_cb(ExtEvent::Toggled { reply, result: Err(not_found_err.into()) });
                return Ok(());
            };
            let mut count = 0u32;
            if unsafe { list.Count(&mut count) }.is_err() {
                emit_cb(ExtEvent::Toggled { reply, result: Err(read_list_err.into()) });
                return Ok(());
            }
            for i in 0..count {
                if let Ok(ext) = unsafe { list.GetValueAtIndex(i) } {
                    let mut id_pw = PWSTR::null();
                    if unsafe { ext.Id(&mut id_pw) }.is_ok() && take_pwstr(id_pw) == id {
                        let emit_done = emit_cb.clone();
                        let eh = BrowserExtensionEnableCompletedHandler::create(Box::new(move |hr| {
                            let res = hr.map_err(|e| hr_error(toggle_err, e.code().0, lang));
                            emit_done(ExtEvent::Toggled { reply, result: res });
                            Ok(())
                        }));
                        if let Err(e) = unsafe { ext.Enable(enabled, &eh) } {
                            emit_cb(ExtEvent::Toggled {
                                reply,
                                result: Err(hr_error(toggle_err, e.code().0, lang)),
                            });
                        }
                        return Ok(());
                    }
                }
            }
            emit_cb(ExtEvent::Toggled { reply, result: Err(not_found_err.into()) });
            Ok(())
        }));
        if let Err(e) = unsafe { p7.GetBrowserExtensions(&handler) } {
            emit(ExtEvent::Toggled {
                reply,
                result: Err(hr_error(state_err, e.code().0, lang)),
            });
        }
    }

    pub fn remove(
        webview: &WebView,
        id: String,
        reply: Option<(u64, u64)>,
        lang: Lang,
        emit: impl Fn(ExtEvent) + Clone + 'static,
    ) {
        let p7 = match profile7(webview, lang) {
            Ok(p) => p,
            Err(msg) => {
                emit(ExtEvent::Removed { reply, result: Err(msg) });
                return;
            }
        };
        let remove_err = lang.pick("Не удалось удалить расширение", "Failed to remove extension");
        let not_found_err = lang.pick("Расширение не найдено", "Extension not found");
        let read_list_err = lang.pick("Не удалось прочитать список расширений", "Failed to read extensions list");
        let emit_cb = emit.clone();
        let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
            if let Err(e) = hr {
                emit_cb(ExtEvent::Removed {
                    reply,
                    result: Err(hr_error(remove_err, e.code().0, lang)),
                });
                return Ok(());
            }
            let Some(list) = list else {
                emit_cb(ExtEvent::Removed { reply, result: Err(not_found_err.into()) });
                return Ok(());
            };
            let mut count = 0u32;
            if unsafe { list.Count(&mut count) }.is_err() {
                emit_cb(ExtEvent::Removed { reply, result: Err(read_list_err.into()) });
                return Ok(());
            }
            for i in 0..count {
                if let Ok(ext) = unsafe { list.GetValueAtIndex(i) } {
                    let mut id_pw = PWSTR::null();
                    if unsafe { ext.Id(&mut id_pw) }.is_ok() && take_pwstr(id_pw) == id {
                        let id_done = id.clone();
                        let emit_done = emit_cb.clone();
                        let rh = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |hr| {
                            let res = hr
                                .map(|_| id_done.clone())
                                .map_err(|e| hr_error(remove_err, e.code().0, lang));
                            emit_done(ExtEvent::Removed { reply, result: res });
                            Ok(())
                        }));
                        if let Err(e) = unsafe { ext.Remove(&rh) } {
                            emit_cb(ExtEvent::Removed {
                                reply,
                                result: Err(hr_error(remove_err, e.code().0, lang)),
                            });
                        }
                        return Ok(());
                    }
                }
            }
            emit_cb(ExtEvent::Removed { reply, result: Err(not_found_err.into()) });
            Ok(())
        }));
        if let Err(e) = unsafe { p7.GetBrowserExtensions(&handler) } {
            emit(ExtEvent::Removed {
                reply,
                result: Err(hr_error(remove_err, e.code().0, lang)),
            });
        }
    }

    pub fn pick_folder_blocking(lang: Lang) -> Option<PathBuf> {
        unsafe {
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
            let res = (|| -> windows_core::Result<PathBuf> {
                let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                let opts = dialog.GetOptions()?;
                dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
                let title_str = lang.pick(
                    "Выберите папку с расширением (manifest.json)\0",
                    "Select extension folder (manifest.json)\0",
                );
                let title: Vec<u16> = title_str.encode_utf16().collect();
                let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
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
}

#[cfg(not(target_os = "windows"))]
mod backend {
    use super::*;

    fn unsupported_msg(lang: Lang) -> String {
        lang.pick(
            "Расширения Chrome/Edge (.crx) доступны в версии для Windows (на macOS используется системный движок WebKit)",
            "Chrome/Edge extensions (.crx) are available on Windows (macOS uses the native WebKit engine)",
        )
        .to_string()
    }

    pub fn fetch_list(_webview: &WebView, lang: Lang, emit: impl Fn(ExtEvent) + Clone + 'static) {
        emit(ExtEvent::Loaded(Err(unsupported_msg(lang))));
    }

    pub fn browser_version(_webview: &WebView) -> String {
        "134.0.0.0".to_string()
    }

    pub fn add_unpacked_with_source(
        _webview: &WebView,
        folder: PathBuf,
        source: InstallSource,
        expected_id: Option<String>,
        _fallback_manifest: Option<String>,
        lang: Lang,
        emit: impl Fn(ExtEvent) + Clone + 'static,
    ) {
        emit(ExtEvent::Added {
            source,
            expected_id,
            folder,
            result: Err(unsupported_msg(lang)),
            fallback_manifest: None,
        });
    }

    pub fn set_enabled(
        _webview: &WebView,
        _id: String,
        _enabled: bool,
        reply: Option<(u64, u64)>,
        lang: Lang,
        emit: impl Fn(ExtEvent) + Clone + 'static,
    ) {
        emit(ExtEvent::Toggled { reply, result: Err(unsupported_msg(lang)) });
    }

    pub fn remove(
        _webview: &WebView,
        _id: String,
        reply: Option<(u64, u64)>,
        lang: Lang,
        emit: impl Fn(ExtEvent) + Clone + 'static,
    ) {
        emit(ExtEvent::Removed { reply, result: Err(unsupported_msg(lang)) });
    }

    pub fn pick_folder_blocking(lang: Lang) -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            crate::platform::mac::pick_folder(
                lang.pick("Выберите папку с расширением (manifest.json)", "Select extension folder (manifest.json)"),
                None,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = lang;
            None
        }
    }
}

pub use backend::{add_unpacked_with_source, browser_version, fetch_list, remove, set_enabled};
#[cfg(target_os = "windows")]
pub use backend::handle_crx_download;

pub fn install_from_store(
    store: StoreKind,
    ext_id: String,
    chrome_version: String,
    source: InstallSource,
    lang: Lang,
    emit: impl Fn(ExtEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("ext-store-install".into()).spawn(move || {
        let result = ext_store::download_and_unpack_store(store, &ext_id, &chrome_version, lang);
        emit(ExtEvent::Unpacked { source, result });
    });
}

pub fn install_from_crx_file(
    crx_path: PathBuf,
    source: InstallSource,
    lang: Lang,
    emit: impl Fn(ExtEvent) + Send + 'static,
) {
    let _ = std::thread::Builder::new().name("ext-crx-unpack".into()).spawn(move || {
        let result = ext_store::unpack_crx_file(&crx_path, None, lang);
        let _ = std::fs::remove_file(&crx_path);
        emit(ExtEvent::Unpacked { source, result });
    });
}

pub fn is_crx_download(mime: &str, uri: &str, result_path: &str) -> bool {
    let uri_path = uri.split(['?', '#']).next().unwrap_or("");
    mime.eq_ignore_ascii_case("application/x-chrome-extension")
        || result_path.to_ascii_lowercase().ends_with(".crx")
        || uri_path.to_ascii_lowercase().ends_with(".crx")
}

pub fn add_unpacked(webview: &WebView, folder: PathBuf, lang: Lang, emit: impl Fn(ExtEvent) + Clone + 'static) {
    add_unpacked_with_source(webview, folder, InstallSource::Folder, None, None, lang, emit);
}

pub fn pick_folder(lang: Lang, done: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    let _ = std::thread::Builder::new().name("ext-folder-picker".into()).spawn(move || {
        let picked = backend::pick_folder_blocking(lang);
        done(picked);
    });
}

// ─────────── Хранение путей и чтение manifest.json ───────────

fn paths_file() -> Option<PathBuf> {
    crate::platform::data_file("extensions.ini")
}

fn load_store_meta() -> (HashMap<String, PathBuf>, HashMap<String, String>) {
    let mut paths = HashMap::new();
    let mut aliases = HashMap::new();
    let Some(text) = paths_file().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return (paths, aliases);
    };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "ext" => {
                if let Some((id, path)) = v.split_once('\t') {
                    let (id, path) = (id.trim(), path.trim());
                    if !id.is_empty() && !path.is_empty() {
                        paths.insert(id.to_string(), PathBuf::from(path));
                    }
                }
            }
            "alias" => {
                if let Some((store_id, actual_id)) = v.split_once('\t') {
                    let (store_id, actual_id) = (store_id.trim(), actual_id.trim());
                    if !store_id.is_empty() && !actual_id.is_empty() {
                        aliases.insert(store_id.to_string(), actual_id.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    (paths, aliases)
}

fn save_store_meta(paths: &HashMap<String, PathBuf>, aliases: &HashMap<String, String>) {
    let Some(p) = paths_file() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut entries: Vec<(&String, &PathBuf)> = paths.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut text = String::from("# Папки расширений Violet\n");
    for (id, path) in entries {
        let clean = path.to_string_lossy().replace(['\t', '\r', '\n'], " ");
        text.push_str(&format!("ext = {id}\t{clean}\n"));
    }
    let mut alias_entries: Vec<(&String, &String)> = aliases.iter().collect();
    alias_entries.sort_by(|a, b| a.0.cmp(b.0));
    for (store_id, actual_id) in alias_entries {
        text.push_str(&format!("alias = {store_id}\t{actual_id}\n"));
    }
    let _ = std::fs::write(p, text);
}

/// Читает `version` и `description` из `manifest.json` (с учётом `_locales`, если указано `__MSG_...__`)
fn read_manifest_meta(folder: &Path, lang: Lang) -> (Option<String>, Option<String>) {
    let Ok(raw) = std::fs::read_to_string(folder.join("manifest.json")) else {
        return (None, None);
    };
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let version = json_top_string(text, "version").filter(|s| !s.trim().is_empty());
    let mut desc = json_top_string(text, "description").filter(|s| !s.trim().is_empty());
    if let Some(d) = &desc
        && let Some(msg_key) = d.strip_prefix("__MSG_").and_then(|s| s.strip_suffix("__"))
    {
        desc = resolve_locale_msg(folder, msg_key, lang);
    }
    let desc = desc.map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|s| !s.is_empty());
    (version, desc)
}

fn resolve_locale_msg(folder: &Path, key: &str, lang: Lang) -> Option<String> {
    let locales = folder.join("_locales");
    let candidates = match lang {
        Lang::Ru => ["ru", "ru_RU", "en", "en_US", "en_GB"],
        Lang::En => ["en", "en_US", "en_GB", "ru", "ru_RU"],
    };
    for loc in candidates {
        let p = locales.join(loc).join("messages.json");
        if let Ok(raw) = std::fs::read_to_string(&p) {
            let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
            if let Some(msg) = json_locale_message(text, key) {
                return Some(msg);
            }
        }
    }
    None
}

/// Извлекает строковое значение поля `key` на верхнем уровне JSON-объекта (без внешних крейтов).
pub(crate) fn json_top_string(src: &str, key: &str) -> Option<String> {
    let b = src.as_bytes();
    let mut i = skip_ws(b, 0);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        match b.get(i) {
            Some(&b'}') | None => return None,
            Some(&b',') => {
                i += 1;
                continue;
            }
            Some(&b'"') => {}
            _ => return None,
        }
        let (k, next) = parse_json_str(src, i)?;
        i = skip_ws(b, next);
        if b.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(b, i + 1);
        if k == key && b.get(i) == Some(&b'"') {
            let (val, _) = parse_json_str(src, i)?;
            return Some(val);
        }
        i = skip_json_value(src, i)?;
    }
}

/// В Chrome `_locales/*/messages.json` формат: `{ "key": { "message": "..." } }` (ключи без учёта регистра)
fn json_locale_message(src: &str, key: &str) -> Option<String> {
    let b = src.as_bytes();
    let mut i = skip_ws(b, 0);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(b, i);
        match b.get(i) {
            Some(&b'}') | None => return None,
            Some(&b',') => {
                i += 1;
                continue;
            }
            Some(&b'"') => {}
            _ => return None,
        }
        let (k, next) = parse_json_str(src, i)?;
        i = skip_ws(b, next);
        if b.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(b, i + 1);
        let end = skip_json_value(src, i)?;
        if k.eq_ignore_ascii_case(key) && b.get(i) == Some(&b'{') {
            return json_top_string(&src[i..end], "message");
        }
        i = end;
    }
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while matches!(b.get(i), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        i += 1;
    }
    i
}

fn parse_json_str(src: &str, start: usize) -> Option<(String, usize)> {
    let b = src.as_bytes();
    if b.get(start) != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                i += 1;
                let esc = *b.get(i)?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = src.get(i + 1..i + 5)?;
                        let code = u16::from_str_radix(hex, 16).ok()?;
                        i += 4;
                        if (0xD800..=0xDBFF).contains(&code)
                            && src.get(i + 1..i + 3) == Some("\\u")
                            && let Some(hex2) = src.get(i + 3..i + 7)
                            && let Ok(low) = u16::from_str_radix(hex2, 16)
                            && (0xDC00..=0xDFFF).contains(&low)
                        {
                            let cp = 0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            if let Some(ch) = char::from_u32(cp) {
                                out.push(ch);
                            }
                            i += 6;
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        }
                    }
                    _ => return None,
                }
                i += 1;
            }
            _ => {
                let ch = src[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

fn skip_json_value(src: &str, start: usize) -> Option<usize> {
    let b = src.as_bytes();
    let mut i = skip_ws(b, start);
    match *b.get(i)? {
        b'"' => {
            let (_, next) = parse_json_str(src, i)?;
            Some(next)
        }
        b'{' | b'[' => {
            let mut depth = 0usize;
            while i < b.len() {
                match b[i] {
                    b'"' => {
                        let (_, next) = parse_json_str(src, i)?;
                        i = next;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        _ => {
            while i < b.len() && !matches!(b[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                i += 1;
            }
            Some(i)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_fields_and_escapes() {
        let json = r#"{
            "manifest_version": 3,
            "nested": { "version": "9.9.9", "description": "wrong" },
            "name": "Test",
            "version": "1.2.3",
            "description": "Блокировщик \"рекламы\" \u0438 трекеров"
        }"#;
        assert_eq!(json_top_string(json, "version").as_deref(), Some("1.2.3"));
        assert_eq!(json_top_string(json, "description").as_deref(), Some("Блокировщик \"рекламы\" и трекеров"));
    }

    #[test]
    fn parses_locale_messages() {
        let json = r#"{ "extDesc": { "message": "Быстрый переводчик" } }"#;
        assert_eq!(json_locale_message(json, "EXTDESC").as_deref(), Some("Быстрый переводчик"));
    }

    #[test]
    fn sorts_and_counts_extensions() {
        let mut st = ExtensionsState {
            items: Vec::new(),
            loading: true,
            unsupported: None,
            picking: false,
            notice: None,
            installing: HashSet::new(),
            paths: HashMap::new(),
            aliases: HashMap::new(),
            lang: Lang::Ru,
            incognito: false,
        };
        st.apply_loaded(vec![
            RawExtension { id: "mhjfbmdgcfjbbpaeojofohoefgiehjai".into(), name: "Microsoft Edge PDF Viewer".into(), enabled: true },
            RawExtension { id: "dgiklkfkllikcanfonkcabmbdfmgleag".into(), name: "Microsoft Clipboard Extension".into(), enabled: true },
            RawExtension { id: "b".into(), name: "Zeta".into(), enabled: false },
            RawExtension { id: "a".into(), name: "alpha".into(), enabled: true },
            RawExtension { id: "c".into(), name: "Beta".into(), enabled: true },
        ]);
        assert!(!st.loading);
        assert_eq!(st.counts(), (3, 2, 1));
        let names: Vec<&str> = st.items.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "Beta", "Zeta"]);
    }

    #[test]
    fn resolves_extension_description_for_active_language() {
        let root = std::env::temp_dir().join(format!("violet-ext-locale-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("_locales").join("ru")).unwrap();
        std::fs::create_dir_all(root.join("_locales").join("en")).unwrap();
        std::fs::write(
            root.join("manifest.json"),
            r#"{"manifest_version":3,"name":"Demo","version":"2.0","description":"__MSG_extDesc__"}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("_locales").join("ru").join("messages.json"),
            r#"{"extDesc":{"message":"Русское описание"}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("_locales").join("en").join("messages.json"),
            r#"{"extDesc":{"message":"English description"}}"#,
        )
        .unwrap();

        let mut st = ExtensionsState {
            items: Vec::new(),
            loading: false,
            unsupported: None,
            picking: false,
            notice: None,
            installing: HashSet::new(),
            paths: HashMap::new(),
            aliases: HashMap::new(),
            lang: Lang::Ru,
            incognito: false,
        };
        st.upsert_local(&RawExtension { id: "demo".into(), name: "Demo".into(), enabled: true }, &root);
        assert_eq!(st.items[0].description.as_deref(), Some("Русское описание"));

        st.set_lang(Lang::En);
        assert_eq!(st.items[0].description.as_deref(), Some("English description"));

        st.set_lang(Lang::Ru);
        assert_eq!(st.items[0].description.as_deref(), Some("Русское описание"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
