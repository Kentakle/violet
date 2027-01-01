//! Установка расширений из Chrome Web Store, Microsoft Edge Add-ons и `.crx`-файлов.
//!
//! WebView2 не предоставляет магазинам встроенный API `chrome.webstorePrivate` и не умеет
//! ставить `.crx` напрямую — только распакованные папки через `AddBrowserExtension`.
//! Поэтому этот модуль:
//! 1. Подставляет на доверенных страницах магазинов совместимую прослойку
//!    `chrome.webstorePrivate` + `chrome.management`, связанную с Violet через IPC.
//! 2. Скачивает `.crx` по ID расширения (через системный WinHTTP — с поддержкой TLS,
//!    прокси и редиректов) или принимает перехваченный `.crx`-файл.
//! 3. Разбирает заголовок CRX2/CRX3, извлекает публичный ключ, распаковывает ZIP
//!    (пропуская запрещённую для распакованных расширений папку `_metadata`),
//!    вписывает `"key"` в `manifest.json` для сохранения точного ID магазина и
//!    сохраняет расширение в `%LOCALAPPDATA%\Violet\Extensions\<id>`.

#[cfg(target_os = "windows")]
use std::ffi::c_void;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
#[cfg(target_os = "windows")]
use windows_core::PCWSTR;

use crate::extensions::{Extension, json_top_string};
use crate::i18n::Lang;

/// Поддерживаемые интернет-магазины расширений
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StoreKind {
    Chrome,
    Edge,
}

impl StoreKind {
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "chrome" => Some(Self::Chrome),
            "edge" => Some(Self::Edge),
            _ => None,
        }
    }
}

/// Максимальный размер скачиваемого `.crx` и распакованного расширения
const MAX_CRX_BYTES: usize = 150 * 1024 * 1024;
const MAX_UNPACKED_BYTES: usize = 300 * 1024 * 1024;
const MAX_ZIP_FILES: usize = 20_000;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

// ─────────── Распознавание URL магазинов и ID ───────────

/// ID расширения Chromium: ровно 32 строчные латинские буквы `a`..`p`.
pub fn is_valid_ext_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

fn split_host_and_path(url: &str) -> Option<(String, &str)> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let (authority, path_and_query) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = host_port.split(':').next().unwrap_or(host_port).to_ascii_lowercase();
    let path = path_and_query.split(['?', '#']).next().unwrap_or(path_and_query);
    Some((host, path))
}

/// Доверенный источник магазина расширений (только им разрешён IPC установки/удаления).
pub fn is_trusted_store_url(url: &str) -> bool {
    let Some((host, path)) = split_host_and_path(url) else {
        return false;
    };
    match host.as_str() {
        "chromewebstore.google.com" => true,
        "chrome.google.com" => path == "/webstore" || path.starts_with("/webstore/"),
        "microsoftedge.microsoft.com" => path == "/addons" || path.starts_with("/addons/"),
        _ => false,
    }
}

/// Извлекает `(магазин, 32-символьный ID)` со страницы конкретного расширения.
#[cfg(test)]
pub fn parse_store_url(url: &str) -> Option<(StoreKind, String)> {
    let (host, path) = split_host_and_path(url)?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    let (store, detail_pos) = match host.as_str() {
        "chromewebstore.google.com" => {
            let pos = segs.iter().position(|&s| s.eq_ignore_ascii_case("detail"))?;
            (StoreKind::Chrome, pos)
        }
        "chrome.google.com" => {
            let ws = segs.iter().position(|&s| s.eq_ignore_ascii_case("webstore"))?;
            let rel = segs[ws + 1..].iter().position(|&s| s.eq_ignore_ascii_case("detail"))?;
            (StoreKind::Chrome, ws + 1 + rel)
        }
        "microsoftedge.microsoft.com" => {
            let addons = segs.iter().position(|&s| s.eq_ignore_ascii_case("addons"))?;
            let rel = segs[addons + 1..].iter().position(|&s| s.eq_ignore_ascii_case("detail"))?;
            (StoreKind::Edge, addons + 1 + rel)
        }
        _ => return None,
    };

    // Форматы: /detail/<id> или /detail/<slug>/<id>(/reviews...)
    for offset in [1usize, 2] {
        if let Some(&seg) = segs.get(detail_pos + offset) {
            let lower = seg.to_ascii_lowercase();
            if is_valid_ext_id(&lower) {
                return Some((store, lower));
            }
        }
    }
    None
}

// ─────────── Управляемая папка расширений ───────────

/// Папка, куда Violet распаковывает расширения из магазинов и `.crx`:
/// `%LOCALAPPDATA%\Violet\Extensions`.
pub fn managed_root() -> Option<PathBuf> {
    crate::platform::data_dir().map(|p| p.join("Extensions"))
}

/// Папка для временных скачанных `.crx`-файлов.
pub fn downloads_dir() -> Option<PathBuf> {
    managed_root().map(|p| p.join("_downloads"))
}

/// Проверяет, находится ли папка внутри управляемого каталога Violet (безопасно удалять).
pub fn is_managed_folder(folder: &Path) -> bool {
    let Some(root) = managed_root() else {
        return false;
    };
    let root_norm = normalize_cmp_path(&root);
    let fold_norm = normalize_cmp_path(folder);
    fold_norm.starts_with(&root_norm) && fold_norm.len() > root_norm.len()
}

fn normalize_cmp_path(p: &Path) -> String {
    let mut s = p.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    while s.ends_with('\\') {
        s.pop();
    }
    s.push('\\');
    s
}

// ─────────── Скачивание и распаковка из магазина ───────────

/// Результат успешной загрузки и распаковки `.crx` в постоянную папку.
#[derive(Clone, Debug)]
pub struct UnpackedExt {
    /// Ожидаемый ID (из магазина или из заголовка CRX), если удалось определить
    pub expected_id: Option<String>,
    /// Постоянная папка с распакованным расширением (`manifest.json` внутри)
    pub folder: PathBuf,
    /// Исходное содержимое `manifest.json` до вставки `"key"` (для запасного повтора)
    pub original_manifest: Option<String>,
}

/// Скачивает `.crx` из магазина (Chrome Web Store / Edge Add-ons) и распаковывает в постоянную папку.
pub fn download_and_unpack_store(
    store: StoreKind,
    ext_id: &str,
    chrome_version: &str,
    lang: Lang,
) -> Result<UnpackedExt, String> {
    let id = ext_id.trim().to_ascii_lowercase();
    if !is_valid_ext_id(&id) {
        return Err(lang.pick("Некорректный ID расширения", "Invalid extension ID").into());
    }
    let root = managed_root()
        .ok_or_else(|| lang.pick("Не найдена папка профиля LOCALAPPDATA", "LOCALAPPDATA profile folder not found").to_string())?;
    let ver = sanitize_version(chrome_version);
    let crx = download_store_crx(store, &id, &ver, lang)?;
    unpack_crx_bytes(&crx, Some(&id), &root, lang)
}

/// Распаковывает локальный `.crx` (или `.zip`) файл в постоянную папку расширений.
pub fn unpack_crx_file(crx_path: &Path, expected_id: Option<&str>, lang: Lang) -> Result<UnpackedExt, String> {
    let root = managed_root()
        .ok_or_else(|| lang.pick("Не найдена папка профиля LOCALAPPDATA", "LOCALAPPDATA profile folder not found").to_string())?;
    let read_err = lang.pick("Не удалось прочитать файл расширения", "Failed to read extension file");
    let meta = fs::metadata(crx_path).map_err(|_| read_err.to_string())?;
    if meta.len() as usize > MAX_CRX_BYTES {
        return Err(lang.pick("Файл расширения слишком большой", "Extension file is too large").into());
    }
    let bytes = fs::read(crx_path).map_err(|_| read_err.to_string())?;
    unpack_crx_bytes(&bytes, expected_id, &root, lang)
}

fn sanitize_version(v: &str) -> String {
    let cleaned: String = v.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
    if cleaned.split('.').count() >= 2 && cleaned.len() >= 3 {
        cleaned
    } else {
        "134.0.0.0".to_string()
    }
}

fn download_store_crx(store: StoreKind, id: &str, ver: &str, lang: Lang) -> Result<Vec<u8>, String> {
    let chrome_full = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&os=win&arch=x64&os_arch=x86_64&nacl_arch=x86-64&prod=chromecrx&prodchannel=unknown&prodversion={ver}&acceptformat=crx2,crx3&x=id%3D{id}%26installsource%3Dondemand%26uc"
    );
    let chrome_min = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion={ver}&acceptformat=crx2,crx3&x=id%3D{id}%26uc"
    );
    let edge_std = format!(
        "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=chromiumcrx&prodchannel=&x=id%3D{id}%26installsource%3Dondemand%26uc"
    );
    let edge_ver = format!(
        "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=edgecrx&prodchannel=&prodversion={ver}&acceptformat=crx2,crx3&x=id%3D{id}%26installsource%3Dondemand%26uc"
    );

    let candidates: [&str; 3] = match store {
        StoreKind::Chrome => [&chrome_full, &chrome_min, &edge_std],
        StoreKind::Edge => [&edge_std, &edge_ver, &chrome_min],
    };

    let ua = format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{ver} Safari/537.36"
    );
    let mut last_err =
        lang.pick("Не удалось скачать расширение из магазина", "Failed to download extension from store").to_string();
    for url in candidates {
        match http_get(url, &ua, lang) {
            Ok(data) if looks_like_crx_or_zip(&data) => return Ok(data),
            Ok(_) => {
                last_err = lang
                    .pick(
                        "Магазин вернул неподдерживаемый ответ вместо пакета расширения",
                        "Store returned an unsupported response instead of an extension package",
                    )
                    .into();
            }
            Err(e) => {
                last_err = e;
            }
        }
    }
    Err(last_err)
}

fn looks_like_crx_or_zip(data: &[u8]) -> bool {
    data.len() >= 16 && (data.starts_with(b"Cr24") || data.starts_with(b"PK\x03\x04"))
}

// ─────────── WinHTTP GET ───────────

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
fn split_http_url(url: &str) -> Option<(bool, &str, u16, &str)> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return None;
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (authority, if https { 443 } else { 80 }),
    };
    if host.is_empty() {
        return None;
    }
    Some((https, host, port, path))
}

#[cfg(target_os = "windows")]
fn http_get(url: &str, user_agent: &str, lang: Lang) -> Result<Vec<u8>, String> {
    let (https, host, port, path) = split_http_url(url)
        .ok_or_else(|| lang.pick("Некорректный адрес загрузки расширения", "Invalid extension download URL").to_string())?;
    let ua_w = to_wide(user_agent);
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
                .pick(
                    "Не удалось инициализировать сетевой клиент WinHTTP",
                    "Failed to initialize WinHTTP network client",
                )
                .into());
        }
        let session = HInternet(h_session);
        let _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 15_000, 60_000);

        let h_conn = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if h_conn.is_null() {
            return Err(lang
                .pick(
                    "Не удалось подключиться к серверу магазина расширений",
                    "Failed to connect to extension store server",
                )
                .into());
        }
        let conn = HInternet(h_conn);

        let flags = if https { WINHTTP_FLAG_SECURE } else { Default::default() };
        let h_req = WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if h_req.is_null() {
            return Err(lang
                .pick("Не удалось создать HTTP-запрос к магазину", "Failed to create HTTP request to store")
                .into());
        }
        let req = HInternet(h_req);

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        );
        let accept = to_wide("Accept: */*\r\n");
        let _ = WinHttpAddRequestHeaders(
            req.0,
            &accept[..accept.len() - 1],
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );

        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(|_| {
            lang.pick(
                "Не удалось отправить запрос к магазину расширений (проверьте сеть)",
                "Failed to send request to extension store (check your network)",
            )
            .to_string()
        })?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| {
            lang.pick("Магазин расширений не ответил", "Extension store did not respond").to_string()
        })?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|_| {
            lang.pick("Не удалось прочитать статус ответа магазина", "Failed to read store response status").to_string()
        })?;

        if status == 204 || status == 404 {
            return Err(lang
                .pick(
                    "Расширение недоступно для скачивания из этого магазина",
                    "Extension is not available for download from this store",
                )
                .into());
        }
        if status != 200 {
            return Err(match lang {
                Lang::Ru => format!("Магазин вернул ошибку HTTP {status}"),
                Lang::En => format!("Store returned HTTP error {status}"),
            });
        }

        let mut out = Vec::with_capacity(64 * 1024);
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(req.0, &mut avail).map_err(|_| {
                lang.pick("Обрыв соединения при скачивании расширения", "Connection lost while downloading extension")
                    .to_string()
            })?;
            if avail == 0 {
                break;
            }
            if out.len().saturating_add(avail as usize) > MAX_CRX_BYTES {
                return Err(lang
                    .pick(
                        "Пакет расширения превышает допустимый размер",
                        "Extension package exceeds the maximum allowed size",
                    )
                    .into());
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut c_void, avail, &mut read).map_err(|_| {
                lang.pick("Ошибка чтения данных расширения", "Error reading extension data").to_string()
            })?;
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        if out.is_empty() {
            return Err(lang
                .pick("Магазин вернул пустой файл расширения", "Store returned an empty extension file")
                .into());
        }
        Ok(out)
    }
}

#[cfg(target_os = "macos")]
fn http_get(url: &str, user_agent: &str, lang: Lang) -> Result<Vec<u8>, String> {
    let resp = crate::platform::mac::http_get(url, user_agent, &[("Accept", "*/*")], MAX_CRX_BYTES, 60_000, true)?;
    if resp.status == 204 || resp.status == 404 {
        return Err(lang
            .pick(
                "Расширение недоступно для скачивания из этого магазина",
                "Extension is not available for download from this store",
            )
            .into());
    }
    if resp.status != 200 {
        return Err(match lang {
            Lang::Ru => format!("Магазин вернул ошибку HTTP {}", resp.status),
            Lang::En => format!("Store returned HTTP error {}", resp.status),
        });
    }
    if resp.body.is_empty() {
        return Err(lang
            .pick("Магазин вернул пустой файл расширения", "Store returned an empty extension file")
            .into());
    }
    Ok(resp.body)
}

/// Лёгкий HTTP GET для фоновой загрузки небольших ресурсов (например, фавиконок сайтов).
#[cfg(target_os = "windows")]
pub(crate) fn http_get_bytes(url: &str, timeout_ms: i32, max_bytes: usize) -> Option<Vec<u8>> {
    let (https, host, port, path) = split_http_url(url)?;
    let ua_w = to_wide("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Violet/0.5");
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
            return None;
        }
        let session = HInternet(h_session);
        let _ = WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let h_conn = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if h_conn.is_null() {
            return None;
        }
        let conn = HInternet(h_conn);

        let flags = if https { WINHTTP_FLAG_SECURE } else { Default::default() };
        let h_req = WinHttpOpenRequest(
            conn.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if h_req.is_null() {
            return None;
        }
        let req = HInternet(h_req);

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        );
        let accept = to_wide("Accept: image/*,*/*;q=0.8\r\n");
        let _ = WinHttpAddRequestHeaders(
            req.0,
            &accept[..accept.len() - 1],
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );

        WinHttpSendRequest(req.0, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).ok()?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .ok()?;
        if status != 200 {
            return None;
        }

        let mut out = Vec::with_capacity(8 * 1024);
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(req.0, &mut avail).ok()?;
            if avail == 0 {
                break;
            }
            if out.len().saturating_add(avail as usize) > max_bytes {
                return None;
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut c_void, avail, &mut read).ok()?;
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn http_get_bytes(url: &str, timeout_ms: i32, max_bytes: usize) -> Option<Vec<u8>> {
    let resp = crate::platform::mac::http_get(
        url,
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Violet/0.5",
        &[("Accept", "image/*,*/*;q=0.8")],
        max_bytes,
        timeout_ms.max(1000) as u64,
        true,
    )
    .ok()?;
    (resp.status == 200 && !resp.body.is_empty()).then_some(resp.body)
}

// ─────────── Разбор CRX2 / CRX3 и распаковка ZIP ───────────

struct ParsedCrx<'a> {
    zip_data: &'a [u8],
    public_key_der: Option<&'a [u8]>,
    crx_id: Option<String>,
}

fn parse_crx<'a>(data: &'a [u8], expected_id: Option<&str>, lang: Lang) -> Result<ParsedCrx<'a>, String> {
    if data.starts_with(b"PK\x03\x04") {
        return Ok(ParsedCrx { zip_data: data, public_key_der: None, crx_id: None });
    }
    if data.len() < 12 || &data[0..4] != b"Cr24" {
        return Err(lang
            .pick("Файл не является корректным пакетом CRX или ZIP", "File is not a valid CRX or ZIP package")
            .into());
    }
    let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
    match version {
        2 => {
            let hdr_err = lang.pick("Повреждённый заголовок CRX2", "Corrupted CRX2 header");
            if data.len() < 16 {
                return Err(hdr_err.into());
            }
            let pub_len = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
            let sig_len = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
            let zip_off = 16usize
                .checked_add(pub_len)
                .and_then(|v| v.checked_add(sig_len))
                .ok_or_else(|| hdr_err.to_string())?;
            if zip_off >= data.len() {
                return Err(lang.pick("Повреждённый пакет CRX2", "Corrupted CRX2 package").into());
            }
            let pub_key = (pub_len > 0).then_some(&data[16..16 + pub_len]);
            let crx_id = pub_key.map(extension_id_from_pubkey);
            Ok(ParsedCrx { zip_data: &data[zip_off..], public_key_der: pub_key, crx_id })
        }
        3 => {
            let hdr_len = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
            let zip_off = 12usize
                .checked_add(hdr_len)
                .ok_or_else(|| lang.pick("Повреждённый заголовок CRX3", "Corrupted CRX3 header").to_string())?;
            if zip_off >= data.len() {
                return Err(lang.pick("Повреждённый пакет CRX3", "Corrupted CRX3 package").into());
            }
            let header = &data[12..zip_off];
            let (pub_key, crx_id) = parse_crx3_header(header, expected_id);
            Ok(ParsedCrx { zip_data: &data[zip_off..], public_key_der: pub_key, crx_id })
        }
        other => Err(match lang {
            Lang::Ru => format!("Неподдерживаемая версия CRX: {other}"),
            Lang::En => format!("Unsupported CRX version: {other}"),
        }),
    }
}

/// Разбирает protobuf `CrxFileHeader` (CRX3):
/// - поле 2: repeated `AsymmetricKeyProof` (`sha256_with_rsa`), внутри поле 1 = `public_key` (DER)
/// - поле 10000: `signed_header_data` (`SignedData`), внутри поле 1 = `crx_id` (16 байт)
fn parse_crx3_header<'a>(header: &'a [u8], expected_id: Option<&str>) -> (Option<&'a [u8]>, Option<String>) {
    let mut rsa_keys: Vec<&'a [u8]> = Vec::new();
    let mut crx_id_raw: Option<&'a [u8]> = None;

    let mut pos = 0usize;
    while pos < header.len() {
        let Some(tag) = read_varint(header, &mut pos) else { break };
        let field = tag >> 3;
        let wire = tag & 7;
        match wire {
            0 => {
                if read_varint(header, &mut pos).is_none() {
                    break;
                }
            }
            1 => {
                if pos + 8 > header.len() {
                    break;
                }
                pos += 8;
            }
            2 => {
                let Some(len) = read_varint(header, &mut pos).and_then(|n| usize::try_from(n).ok()) else {
                    break;
                };
                let Some(slice) = header.get(pos..pos.saturating_add(len)) else { break };
                pos += len;
                if field == 2 {
                    if let Some(pk) = read_proto_bytes_field(slice, 1) {
                        rsa_keys.push(pk);
                    }
                } else if field == 10_000 {
                    if let Some(id_bytes) = read_proto_bytes_field(slice, 1)
                        && id_bytes.len() == 16
                    {
                        crx_id_raw = Some(id_bytes);
                    }
                }
            }
            5 => {
                if pos + 4 > header.len() {
                    break;
                }
                pos += 4;
            }
            _ => break,
        }
    }

    let crx_id_from_header = crx_id_raw.map(bytes16_to_ext_id);
    let target_id = crx_id_from_header.as_deref().or(expected_id);

    let matched_key = if let Some(tid) = target_id {
        rsa_keys.iter().copied().find(|k| extension_id_from_pubkey(k) == tid)
    } else {
        None
    }
    .or_else(|| rsa_keys.first().copied());

    let final_id = crx_id_from_header.or_else(|| matched_key.map(extension_id_from_pubkey));
    (matched_key, final_id)
}

fn read_proto_bytes_field<'a>(msg: &'a [u8], wanted_field: u64) -> Option<&'a [u8]> {
    let mut pos = 0usize;
    while pos < msg.len() {
        let tag = read_varint(msg, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 7;
        match wire {
            0 => {
                read_varint(msg, &mut pos)?;
            }
            1 => {
                pos = pos.checked_add(8)?;
                if pos > msg.len() {
                    return None;
                }
            }
            2 => {
                let len = usize::try_from(read_varint(msg, &mut pos)?).ok()?;
                let slice = msg.get(pos..pos.checked_add(len)?)?;
                pos += len;
                if field == wanted_field {
                    return Some(slice);
                }
            }
            5 => {
                pos = pos.checked_add(4)?;
                if pos > msg.len() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    None
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() && shift < 64 {
        let b = buf[*pos];
        *pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

/// Распаковывает CRX/ZIP-байты в постоянную папку внутри `root`, удаляя `_metadata`
/// и при необходимости добавляя `"key"` в `manifest.json`.
pub fn unpack_crx_bytes(
    bytes: &[u8],
    expected_id: Option<&str>,
    root: &Path,
    lang: Lang,
) -> Result<UnpackedExt, String> {
    let parsed = parse_crx(bytes, expected_id, lang)?;
    let folder_id = expected_id
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| is_valid_ext_id(s))
        .or_else(|| parsed.crx_id.clone())
        .unwrap_or_else(|| {
            let h = sha256(parsed.zip_data);
            bytes16_to_ext_id(&h[..16])
        });

    fs::create_dir_all(root).map_err(|_| {
        lang.pick("Не удалось создать папку расширений", "Failed to create extensions folder").to_string()
    })?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let tmp_dir = root.join(format!(".tmp-{folder_id}-{ts}-{seq}"));
    if tmp_dir.exists() {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    fs::create_dir_all(&tmp_dir).map_err(|_| {
        lang.pick("Не удалось создать временную папку", "Failed to create temporary folder").to_string()
    })?;

    let extract_res = extract_zip(parsed.zip_data, &tmp_dir, lang);
    if let Err(e) = extract_res {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    let manifest_path = tmp_dir.join("manifest.json");
    if !manifest_path.is_file() {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(lang
            .pick("В пакете расширения отсутствует файл manifest.json", "Extension package is missing manifest.json")
            .into());
    }

    // Вставляем `"key"` из CRX-заголовка, чтобы WebView2 назначил точный ID из магазина
    let mut original_manifest = None;
    if let Some(pk) = parsed.public_key_der
        && let Ok(raw) = fs::read_to_string(&manifest_path)
    {
        if let Some(patched) = inject_manifest_key(&raw, &base64_encode(pk)) {
            if fs::write(&manifest_path, patched).is_ok() {
                original_manifest = Some(raw);
            }
        }
    }

    // Перемещаем из временной папки в постоянную; если старая папка занята WebView2 — берём уникальное имя
    let primary = root.join(&folder_id);
    let final_dir = if primary.exists() {
        if fs::remove_dir_all(&primary).is_ok() {
            primary
        } else {
            root.join(format!("{folder_id}-{ts}"))
        }
    } else {
        primary
    };

    if fs::rename(&tmp_dir, &final_dir).is_err() {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(lang
            .pick("Не удалось сохранить распакованное расширение", "Failed to save unpacked extension")
            .into());
    }

    let final_expected = parsed.crx_id.or_else(|| {
        expected_id.map(|s| s.to_ascii_lowercase()).filter(|s| is_valid_ext_id(s))
    });
    Ok(UnpackedExt { expected_id: final_expected, folder: final_dir, original_manifest })
}

/// Вписывает `"key":"<b64>",` в корень JSON-объекта `manifest.json`, если поля `"key"` там ещё нет.
pub fn inject_manifest_key(manifest_raw: &str, key_b64: &str) -> Option<String> {
    let text = manifest_raw.strip_prefix('\u{feff}').unwrap_or(manifest_raw);
    if json_top_string(text, "key").is_some() {
        return None;
    }
    let open = text.find('{')?;
    let after = &text[open + 1..];
    let has_fields = after.trim_start().as_bytes().first().is_some_and(|&b| b != b'}');
    let mut out = String::with_capacity(text.len() + key_b64.len() + 16);
    out.push_str(&text[..open + 1]);
    out.push_str("\"key\":\"");
    out.push_str(key_b64);
    out.push('"');
    if has_fields {
        out.push(',');
    }
    out.push_str(after);
    Some(out)
}

// ─────────── Распаковка ZIP (по Central Directory + yazi Deflate) ───────────

fn le_u16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}
fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}
fn le_u64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

fn find_eocd(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let min_pos = data.len().saturating_sub(22 + 65_535);
    let mut pos = data.len() - 22;
    loop {
        if le_u32(data, pos) == Some(0x0605_4b50) {
            let comment_len = le_u16(data, pos + 20)? as usize;
            if pos + 22 + comment_len == data.len() {
                return Some(pos);
            }
        }
        if pos == min_pos {
            return None;
        }
        pos -= 1;
    }
}

pub(crate) fn extract_zip(data: &[u8], dest: &Path, lang: Lang) -> Result<(), String> {
    let bad_zip = lang.pick("Повреждённый ZIP", "Corrupted ZIP");
    let bad_zip64 = lang.pick("Повреждённый ZIP64", "Corrupted ZIP64");
    let eocd = find_eocd(data).ok_or_else(|| {
        lang.pick("Повреждённый ZIP-архив расширения", "Corrupted extension ZIP archive").to_string()
    })?;
    let mut entries = le_u16(data, eocd + 10).ok_or(bad_zip)? as u64;
    let mut cd_size = le_u32(data, eocd + 12).ok_or(bad_zip)? as u64;
    let mut cd_offset = le_u32(data, eocd + 16).ok_or(bad_zip)? as u64;

    // ZIP64 EOCD Locator (если поля переполнены)
    if (entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF)
        && eocd >= 20
        && le_u32(data, eocd - 20) == Some(0x0706_4b50)
    {
        let z64_off = le_u64(data, eocd - 12).ok_or(bad_zip64)? as usize;
        if le_u32(data, z64_off) == Some(0x0606_4b50) {
            entries = le_u64(data, z64_off + 32).ok_or(bad_zip64)?;
            cd_size = le_u64(data, z64_off + 40).ok_or(bad_zip64)?;
            cd_offset = le_u64(data, z64_off + 48).ok_or(bad_zip64)?;
        }
    }

    if entries as usize > MAX_ZIP_FILES {
        return Err(lang
            .pick("В архиве расширения слишком много файлов", "Extension archive contains too many files")
            .into());
    }
    let cd_start = usize::try_from(cd_offset).map_err(|_| bad_zip)?;
    let cd_end = cd_start
        .checked_add(usize::try_from(cd_size).map_err(|_| bad_zip)?)
        .filter(|&e| e <= data.len())
        .ok_or(bad_zip)?;

    let mut pos = cd_start;
    let mut total_written = 0usize;

    for _ in 0..entries {
        if pos + 46 > cd_end || le_u32(data, pos) != Some(0x0201_4b50) {
            return Err(lang.pick("Повреждённый каталог ZIP-архива", "Corrupted ZIP archive directory").into());
        }
        let method = le_u16(data, pos + 10).ok_or(bad_zip)?;
        let mut comp_size = le_u32(data, pos + 20).ok_or(bad_zip)? as u64;
        let mut uncomp_size = le_u32(data, pos + 24).ok_or(bad_zip)? as u64;
        let name_len = le_u16(data, pos + 28).ok_or(bad_zip)? as usize;
        let extra_len = le_u16(data, pos + 30).ok_or(bad_zip)? as usize;
        let comment_len = le_u16(data, pos + 32).ok_or(bad_zip)? as usize;
        let mut local_off = le_u32(data, pos + 42).ok_or(bad_zip)? as u64;

        let name_start = pos + 46;
        let name_end = name_start + name_len;
        let extra_end = name_end + extra_len;
        let next_pos = extra_end + comment_len;
        if next_pos > cd_end {
            return Err(lang.pick("Повреждённая запись ZIP-архива", "Corrupted ZIP archive entry").into());
        }

        if uncomp_size == 0xFFFF_FFFF || comp_size == 0xFFFF_FFFF || local_off == 0xFFFF_FFFF {
            parse_zip64_extra(&data[name_end..extra_end], &mut uncomp_size, &mut comp_size, &mut local_off);
        }

        let raw_name = String::from_utf8_lossy(&data[name_start..name_end]);
        pos = next_pos;

        // Папки и служебные каталоги магазина (_metadata / __MACOSX) пропускаем
        if raw_name.ends_with('/') || raw_name.ends_with('\\') {
            continue;
        }
        let Some(rel_path) = sanitize_zip_rel_path(&raw_name, lang)? else {
            continue;
        };

        let lfh = usize::try_from(local_off).map_err(|_| bad_zip)?;
        if lfh + 30 > data.len() || le_u32(data, lfh) != Some(0x0403_4b50) {
            return Err(lang.pick("Повреждённый локальный заголовок ZIP", "Corrupted ZIP local header").into());
        }
        let lfh_name_len = le_u16(data, lfh + 26).ok_or(bad_zip)? as usize;
        let lfh_extra_len = le_u16(data, lfh + 28).ok_or(bad_zip)? as usize;
        let data_start = lfh
            .checked_add(30)
            .and_then(|v| v.checked_add(lfh_name_len))
            .and_then(|v| v.checked_add(lfh_extra_len))
            .ok_or(bad_zip)?;
        let comp_len = usize::try_from(comp_size).map_err(|_| bad_zip)?;
        let comp_slice = data
            .get(data_start..data_start.saturating_add(comp_len))
            .ok_or_else(|| lang.pick("Выход за границы ZIP-архива", "ZIP archive out of bounds"))?;

        let content = match method {
            0 => comp_slice.to_vec(),
            8 if uncomp_size == 0 && comp_slice.is_empty() => Vec::new(),
            8 => {
                let (buf, _) = yazi::decompress(comp_slice, yazi::Format::Raw).map_err(|_| {
                    lang.pick(
                        "Не удалось распаковать файл в архиве расширения",
                        "Failed to decompress file in extension archive",
                    )
                    .to_string()
                })?;
                buf
            }
            m => {
                return Err(match lang {
                    Lang::Ru => format!("Неподдерживаемый метод сжатия ZIP ({m})"),
                    Lang::En => format!("Unsupported ZIP compression method ({m})"),
                });
            }
        };

        total_written = total_written.saturating_add(content.len());
        if total_written > MAX_UNPACKED_BYTES {
            return Err(lang
                .pick("Распакованное расширение слишком большое", "Unpacked extension is too large")
                .into());
        }

        let target = dest.join(&rel_path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|_| {
                lang.pick("Не удалось создать подпапку расширения", "Failed to create extension subfolder").to_string()
            })?;
        }
        fs::write(&target, &content).map_err(|_| {
            lang.pick("Не удалось записать файл расширения", "Failed to write extension file").to_string()
        })?;
    }

    Ok(())
}

fn parse_zip64_extra(extra: &[u8], uncomp: &mut u64, comp: &mut u64, local_off: &mut u64) {
    let mut i = 0usize;
    while i + 4 <= extra.len() {
        let Some(tag) = le_u16(extra, i) else { break };
        let Some(sz) = le_u16(extra, i + 2).map(|v| v as usize) else { break };
        i += 4;
        if i + sz > extra.len() {
            break;
        }
        if tag == 0x0001 {
            let mut p = i;
            if *uncomp == 0xFFFF_FFFF && p + 8 <= i + sz {
                if let Some(v) = le_u64(extra, p) {
                    *uncomp = v;
                }
                p += 8;
            }
            if *comp == 0xFFFF_FFFF && p + 8 <= i + sz {
                if let Some(v) = le_u64(extra, p) {
                    *comp = v;
                }
                p += 8;
            }
            if *local_off == 0xFFFF_FFFF && p + 8 <= i + sz {
                if let Some(v) = le_u64(extra, p) {
                    *local_off = v;
                }
            }
            return;
        }
        i += sz;
    }
}

/// Защита от Zip Slip + фильтрация запрещённых для распакованных расширений папок `_metadata` и `__MACOSX`.
/// Возвращает `Ok(None)`, если файл нужно пропустить.
fn sanitize_zip_rel_path(raw: &str, lang: Lang) -> Result<Option<PathBuf>, String> {
    if raw.contains('\0') {
        return Err(lang.pick("Недопустимое имя файла в архиве", "Invalid filename in archive").into());
    }
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('/') {
        return Err(lang
            .pick("Недопустимый абсолютный путь в архиве", "Invalid absolute path in archive")
            .into());
    }
    let mut out = PathBuf::new();
    let mut first = true;
    for part in trimmed.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return Err(lang
                .pick("Недопустимый относительный путь в архиве", "Invalid relative path in archive")
                .into());
        }
        if first {
            first = false;
            if part.eq_ignore_ascii_case("_metadata") || part.eq_ignore_ascii_case("__macosx") {
                return Ok(None);
            }
        }
        out.push(part);
    }
    if out.as_os_str().is_empty()
        || out.components().any(|c| !matches!(c, Component::Normal(_)))
    {
        return Ok(None);
    }
    Ok(Some(out))
}

// ─────────── SHA-256 и Base64 (без лишних зависимостей) ───────────

pub fn extension_id_from_pubkey(der: &[u8]) -> String {
    let hash = sha256(der);
    bytes16_to_ext_id(&hash[..16])
}

fn bytes16_to_ext_id(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(32);
    for &b in bytes.iter().take(16) {
        out.push((b'a' + (b >> 4)) as char);
        out.push((b'a' + (b & 0x0F)) as char);
    }
    out
}

fn sha256(input: &[u8]) -> [u8; 32] {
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
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(input.len() + 72);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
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
            h[i] = h[i].wrapping_add(vals[i]);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub(crate) fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub(crate) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0])? as u32;
        let b = val(chunk[1])? as u32;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if c_pad && !d_pad {
            return None;
        }
        let c = if c_pad { 0 } else { val(chunk[2])? as u32 };
        let d = if d_pad { 0 } else { val(chunk[3])? as u32 };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xFF) as u8);
        if !c_pad {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if !d_pad {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}

// ─────────── IPC-команды от страниц магазинов ───────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreCmd {
    Sync,
    Install { req_id: u64, store: StoreKind, id: String, version: String },
    Uninstall { req_id: u64, id: String },
    SetEnabled { req_id: u64, id: String, enabled: bool },
}

/// Разбирает IPC-сообщение от прослойки магазина.
/// Формат: простой строковый JSON `{ "violetExt": "...", ... }`.
pub fn parse_ipc(body: &str) -> Option<StoreCmd> {
    let cmd = json_top_string(body, "violetExt")?;
    match cmd.as_str() {
        "sync" => Some(StoreCmd::Sync),
        "install" => {
            let req_id = json_top_string(body, "reqId")?.parse::<u64>().ok()?;
            let store = StoreKind::from_str(&json_top_string(body, "store")?)?;
            let id = json_top_string(body, "id")?.to_ascii_lowercase();
            if !is_valid_ext_id(&id) {
                return None;
            }
            let version = json_top_string(body, "version").unwrap_or_default();
            Some(StoreCmd::Install { req_id, store, id, version })
        }
        "uninstall" => {
            let req_id = json_top_string(body, "reqId")?.parse::<u64>().ok()?;
            let id = json_top_string(body, "id")?.to_ascii_lowercase();
            if !is_valid_ext_id(&id) {
                return None;
            }
            Some(StoreCmd::Uninstall { req_id, id })
        }
        "setEnabled" => {
            let req_id = json_top_string(body, "reqId")?.parse::<u64>().ok()?;
            let id = json_top_string(body, "id")?.to_ascii_lowercase();
            if !is_valid_ext_id(&id) {
                return None;
            }
            let enabled = json_top_string(body, "enabled")? == "1";
            Some(StoreCmd::SetEnabled { req_id, id, enabled })
        }
        _ => None,
    }
}

/// Экранирует строку для безопасной вставки в JS-литерал `"..."`.
pub fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003C"),
            '>' => out.push_str("\\u003E"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Формирует JS-вызов синхронизации установленных расширений на странице магазина.
pub fn sync_script(items: &[Extension]) -> String {
    let mut js = String::from("window.__violetExtSync&&window.__violetExtSync([");
    for (i, e) in items.iter().enumerate() {
        if i > 0 {
            js.push(',');
        }
        js.push_str("{\"id\":");
        js.push_str(&js_string(&e.id));
        js.push_str(",\"name\":");
        js.push_str(&js_string(&e.name));
        js.push_str(",\"enabled\":");
        js.push_str(if e.enabled { "true" } else { "false" });
        js.push_str(",\"version\":");
        js.push_str(&js_string(e.version.as_deref().unwrap_or("1.0.0")));
        js.push_str(",\"description\":");
        js.push_str(&js_string(e.description.as_deref().unwrap_or("")));
        js.push('}');
    }
    js.push_str("]);");
    js
}

/// Формирует JS-ответ на асинхронный IPC-запрос магазина.
pub fn reply_script(req_id: u64, ok: bool, message: &str) -> String {
    format!(
        "window.__violetExtReply&&window.__violetExtReply({req_id},{},{});",
        if ok { "true" } else { "false" },
        js_string(message)
    )
}

// ─────────── Прослойка chrome.webstorePrivate + chrome.management ───────────

/// Выполняется до скриптов страницы. Активируется ТОЛЬКО на официальных доменах
/// Chrome Web Store и Microsoft Edge Add-ons; на всех остальных сайтах мгновенно выходит.
///
/// WebView2 при включённых расширениях сам создаёт урезанные `chrome.webstorePrivate` и
/// `chrome.management` на страницах Chrome Web Store (где `beginInstallWithManifest3`
/// завершается ошибкой), а на Edge Add-ons не создаёт их вовсе. Поэтому мы всегда
/// переопределяем оба объекта поверх встроенных и связываем их с установщиком Violet.
pub const STORE_INIT_SCRIPT: &str = r#"(function () {
  var host = (location.hostname || '').toLowerCase();
  var path = location.pathname || '';
  var store =
    host === 'chromewebstore.google.com' ||
    (host === 'chrome.google.com' && (path === '/webstore' || path.indexOf('/webstore/') === 0))
      ? 'chrome'
      : host === 'microsoftedge.microsoft.com' && (path === '/addons' || path.indexOf('/addons/') === 0)
        ? 'edge'
        : null;
  if (!store) return;

  var uaMatch = (navigator.userAgent || '').match(/Chrome\/([\d.]+)/);
  var chromeVersion = uaMatch ? uaMatch[1] : '134.0.0.0';
  var installed = new Map();
  var synced = false;
  var waitSync = [];
  var nextReq = 1;
  var pendingReq = new Map();
  var pendingInstall = new Map();
  var currentLastError;

  function makeEvent() {
    var list = [];
    return {
      addListener: function (fn) { if (typeof fn === 'function' && list.indexOf(fn) === -1) list.push(fn); },
      removeListener: function (fn) { var i = list.indexOf(fn); if (i !== -1) list.splice(i, 1); },
      hasListener: function (fn) { return list.indexOf(fn) !== -1; },
      hasListeners: function () { return list.length > 0; },
      _fire: function () {
        var args = Array.prototype.slice.call(arguments);
        list.slice().forEach(function (fn) { try { fn.apply(null, args); } catch (_) {} });
      }
    };
  }

  function toExtInfo(e) {
    return {
      id: e.id,
      name: e.name || e.id,
      shortName: e.name || e.id,
      description: e.description || '',
      version: e.version || '1.0.0',
      mayDisable: true,
      mayEnable: true,
      enabled: !!e.enabled,
      isApp: false,
      type: 'extension',
      offlineEnabled: false,
      optionsUrl: '',
      permissions: [],
      hostPermissions: [],
      installType: 'normal'
    };
  }

  function post(obj) {
    var msg = JSON.stringify(obj);
    try {
      if (window.chrome && window.chrome.webview && typeof window.chrome.webview.postMessage === 'function') {
        window.chrome.webview.postMessage(msg);
        return true;
      }
      if (window.ipc && typeof window.ipc.postMessage === 'function') {
        window.ipc.postMessage(msg);
        return true;
      }
    } catch (_) {}
    return false;
  }

  function callHost(payload) {
    return new Promise(function (resolve, reject) {
      var id = nextReq++;
      payload.reqId = String(id);
      pendingReq.set(id, { resolve: resolve, reject: reject });
      if (!post(payload)) {
        pendingReq.delete(id);
        reject(new Error('IPC unavailable'));
      }
    });
  }

  function whenSynced() {
    if (synced) return Promise.resolve();
    return new Promise(function (resolve) { waitSync.push(resolve); });
  }

  function finishAsync(cb, promise) {
    if (typeof cb === 'function') {
      promise.then(
        function (val) {
          currentLastError = undefined;
          try {
            if (typeof val === 'undefined') cb();
            else cb(val);
          } finally {
            currentLastError = undefined;
          }
        },
        function (err) {
          currentLastError = { message: (err && err.message) ? String(err.message) : String(err || 'unknown_error') };
          try { cb(); } finally { currentLastError = undefined; }
        }
      );
      return;
    }
    return promise;
  }

  var onInstalled = makeEvent();
  var onUninstalled = makeEvent();
  var onEnabled = makeEvent();
  var onDisabled = makeEvent();

  window.__violetExtSync = function (list) {
    var prev = installed;
    var next = new Map();
    if (Array.isArray(list)) {
      for (var i = 0; i < list.length; i++) {
        var info = toExtInfo(list[i]);
        next.set(info.id, info);
      }
    }
    installed = next;
    if (synced) {
      next.forEach(function (info, id) {
        var old = prev.get(id);
        if (!old) {
          onInstalled._fire(info);
        } else if (old.enabled !== info.enabled) {
          if (info.enabled) onEnabled._fire(info);
          else onDisabled._fire(info);
        }
      });
      prev.forEach(function (_, id) {
        if (!next.has(id)) onUninstalled._fire(id);
      });
    } else {
      synced = true;
      var q = waitSync.splice(0, waitSync.length);
      for (var j = 0; j < q.length; j++) {
        try { q[j](); } catch (_) {}
      }
    }
  };

  window.__violetExtReply = function (reqId, ok, msg) {
    var p = pendingReq.get(reqId);
    if (!p) return;
    pendingReq.delete(reqId);
    if (ok) p.resolve(msg || '');
    else p.reject(new Error(msg || 'unknown_error'));
  };

  function startInstall(extId) {
    if (pendingInstall.has(extId)) return pendingInstall.get(extId);
    var p = callHost({
      violetExt: 'install',
      store: store,
      id: extId,
      version: chromeVersion
    });
    pendingInstall.set(extId, p);
    p.then(
      function () { setTimeout(function () { if (pendingInstall.get(extId) === p) pendingInstall.delete(extId); }, 1000); },
      function () { setTimeout(function () { if (pendingInstall.get(extId) === p) pendingInstall.delete(extId); }, 1000); }
    );
    return p;
  }

  function finishInstall(extId, cb) {
    var normId = String(extId || '').toLowerCase();
    if (!/^[a-p]{32}$/.test(normId)) {
      return finishAsync(cb, Promise.reject(new Error('invalid_id')));
    }
    var p = pendingInstall.get(normId);
    if (!p && installed.has(normId)) {
      return finishAsync(cb, Promise.resolve(undefined));
    }
    if (!p) {
      p = startInstall(normId);
    }
    var done = p.then(
      function () {
        if (pendingInstall.get(normId) === p) pendingInstall.delete(normId);
        return undefined;
      },
      function (err) {
        if (pendingInstall.get(normId) === p) pendingInstall.delete(normId);
        throw err;
      }
    );
    return finishAsync(cb, done);
  }

  function attachLastError(obj) {
    var target = obj || {};
    try {
      Object.defineProperty(target, 'lastError', {
        configurable: true,
        enumerable: true,
        get: function () { return currentLastError; }
      });
      return target;
    } catch (_) {
      var wrapped = Object.create(target);
      Object.defineProperty(wrapped, 'lastError', {
        configurable: true,
        enumerable: true,
        get: function () { return currentLastError; }
      });
      return wrapped;
    }
  }

  var chromeObj = window.chrome || {};
  try {
    window.chrome = chromeObj;
  } catch (_) {}

  var origWp = chromeObj.webstorePrivate;
  var origMgmt = chromeObj.management;
  var origGetVersion = origWp && typeof origWp.getFullChromeVersion === 'function'
    ? origWp.getFullChromeVersion.bind(origWp)
    : null;

  var runtimeObj = attachLastError(chromeObj.runtime);
  var extObj = attachLastError(chromeObj.extension);
  try {
    Object.defineProperty(chromeObj, 'runtime', { value: runtimeObj, configurable: true, writable: true, enumerable: true });
    Object.defineProperty(chromeObj, 'extension', { value: extObj, configurable: true, writable: true, enumerable: true });
  } catch (_) {
    chromeObj.runtime = runtimeObj;
    chromeObj.extension = extObj;
  }

  var mgmt = {
    ExtensionDisabledReason: {
      UNKNOWN: 'unknown',
      PERMISSIONS_INCREASE: 'permissions_increase'
    },
    ExtensionInstallType: {
      ADMIN: 'admin',
      DEVELOPMENT: 'development',
      NORMAL: 'normal',
      SIDELOAD: 'sideload',
      OTHER: 'other'
    },
    ExtensionType: {
      EXTENSION: 'extension',
      HOSTED_APP: 'hosted_app',
      PACKAGED_APP: 'packaged_app',
      LEGACY_PACKAGED_APP: 'legacy_packaged_app',
      THEME: 'theme',
      LOGIN_SCREEN_EXTENSION: 'login_screen_extension'
    },
    LaunchType: {
      OPEN_AS_REGULAR_TAB: 'OPEN_AS_REGULAR_TAB',
      OPEN_AS_PINNED_TAB: 'OPEN_AS_PINNED_TAB',
      OPEN_AS_WINDOW: 'OPEN_AS_WINDOW',
      OPEN_FULL_SCREEN: 'OPEN_FULL_SCREEN'
    },
    getAll: function (cb) {
      return finishAsync(cb, whenSynced().then(function () {
        return Array.from(installed.values());
      }));
    },
    get: function (id, cb) {
      return finishAsync(cb, whenSynced().then(function () {
        var item = installed.get(String(id || '').toLowerCase());
        if (!item) throw new Error('Failed to find extension with id ' + id);
        return item;
      }));
    },
    setEnabled: function (id, enabled, cb) {
      var normId = String(id || '').toLowerCase();
      return finishAsync(cb, callHost({
        violetExt: 'setEnabled',
        id: normId,
        enabled: enabled ? '1' : '0'
      }).then(function () { return undefined; }));
    },
    uninstall: function (id, optsOrCb, maybeCb) {
      var cb = typeof optsOrCb === 'function' ? optsOrCb : maybeCb;
      var normId = String(id || '').toLowerCase();
      return finishAsync(cb, callHost({
        violetExt: 'uninstall',
        id: normId
      }).then(function () { return undefined; }));
    },
    getPermissionWarningsById: function (_id, cb) {
      return finishAsync(cb, Promise.resolve([]));
    },
    launchApp: function (_id, cb) {
      return finishAsync(cb, Promise.resolve(undefined));
    },
    setLaunchType: function (_id, _type, cb) {
      return finishAsync(cb, Promise.resolve(undefined));
    },
    createAppShortcut: function (_id, cb) {
      return finishAsync(cb, Promise.resolve(undefined));
    },
    onInstalled: onInstalled,
    onUninstalled: onUninstalled,
    onEnabled: onEnabled,
    onDisabled: onDisabled
  };
  if (origMgmt) {
    Object.keys(origMgmt).forEach(function (k) {
      if (!(k in mgmt)) {
        try { mgmt[k] = origMgmt[k]; } catch (_) {}
      }
    });
  }

  var wp = {
    Result: {
      EMPTY_STRING: '',
      SUCCESS: 'success',
      USER_GESTURE_REQUIRED: 'user_gesture_required',
      UNKNOWN_ERROR: 'unknown_error',
      FEATURE_DISABLED: 'feature_disabled',
      UNSUPPORTED_EXTENSION_TYPE: 'unsupported_extension_type',
      MISSING_DEPENDENCIES: 'missing_dependencies',
      INSTALL_ERROR: 'install_error',
      USER_CANCELLED: 'user_cancelled',
      INVALID_ID: 'invalid_id',
      BLACKLISTED: 'blacklisted',
      BLOCKED_BY_POLICY: 'blocked_by_policy',
      INSTALL_IN_PROGRESS: 'install_in_progress',
      LAUNCH_IN_PROGRESS: 'launch_in_progress',
      MANIFEST_ERROR: 'manifest_error',
      ICON_ERROR: 'icon_error',
      INVALID_ICON_URL: 'invalid_icon_url',
      ALREADY_INSTALLED: 'already_installed',
      BLOCKED_FOR_CHILD_ACCOUNT: 'blocked_for_child_account'
    },
    ExtensionInstallStatus: {
      CAN_REQUEST: 'can_request',
      REQUEST_PENDING: 'request_pending',
      BLOCKED_BY_POLICY: 'blocked_by_policy',
      INSTALLABLE: 'installable',
      ENABLED: 'enabled',
      DISABLED: 'disabled',
      TERMINATED: 'terminated',
      BLACKLISTED: 'blacklisted',
      CUSTODIAN_APPROVAL_REQUIRED: 'custodian_approval_required',
      FORCE_INSTALLED: 'force_installed',
      DEPRECATED_MANIFEST_VERSION: 'deprecated_manifest_version'
    },
    MV2DeprecationStatus: {
      INACTIVE: 'inactive',
      WARNING: 'warning',
      SOFT_DISABLE: 'soft_disable'
    },
    PromotionType: {
      PROMOTION_TYPE_UNSPECIFIED: 'PROMOTION_TYPE_UNSPECIFIED'
    },
    WebGlStatus: {
      WEBGL_ALLOWED: 'webgl_allowed',
      WEBGL_BLOCKED: 'webgl_blocked'
    },
    getExtensionStatus: function (id, manifestOrCb, maybeCb) {
      var cb = typeof manifestOrCb === 'function' ? manifestOrCb : maybeCb;
      var normId = String(id || '').toLowerCase();
      return finishAsync(cb, whenSynced().then(function () {
        var item = installed.get(normId);
        if (!item) return 'installable';
        return item.enabled ? 'enabled' : 'disabled';
      }));
    },
    beginInstallWithManifest3: function (details, cb) {
      var normId = String((details && details.id) || '').toLowerCase();
      if (!/^[a-p]{32}$/.test(normId)) {
        return finishAsync(cb, Promise.resolve('invalid_id'));
      }
      startInstall(normId).catch(function () {});
      return finishAsync(cb, Promise.resolve(''));
    },
    completeInstall: function (expectedId, cb) {
      return finishInstall(expectedId, cb);
    },
    completeInstallWithCV: function (expectedId, cvOrCb, maybeCb) {
      var cb = typeof cvOrCb === 'function' ? cvOrCb : maybeCb;
      return finishInstall(expectedId, cb);
    },
    install: function (expectedId, cb) {
      return finishInstall(expectedId, cb);
    },
    getFullChromeVersion: function (cb) {
      if (origGetVersion) {
        return finishAsync(cb, new Promise(function (resolve) {
          try {
            origGetVersion(function (v) { resolve(v || { version_number: chromeVersion }); });
          } catch (_) {
            resolve({ version_number: chromeVersion });
          }
        }));
      }
      return finishAsync(cb, Promise.resolve({ version_number: chromeVersion }));
    },
    getBrowserLogin: function (cb) {
      return finishAsync(cb, Promise.resolve({ login: '' }));
    },
    getStoreLogin: function (cb) {
      return finishAsync(cb, Promise.resolve(''));
    },
    setStoreLogin: function (_login, cb) {
      return finishAsync(cb, Promise.resolve(undefined));
    },
    isInIncognitoMode: function (cb) {
      return finishAsync(cb, Promise.resolve(false));
    },
    getIsLauncherEnabled: function (cb) {
      return finishAsync(cb, Promise.resolve(false));
    },
    isPendingCustodianApproval: function (_id, cb) {
      return finishAsync(cb, Promise.resolve(false));
    },
    getReferrerChain: function (cb) {
      return finishAsync(cb, Promise.resolve(''));
    },
    getMV2DeprecationStatus: function (cb) {
      return finishAsync(cb, Promise.resolve('inactive'));
    },
    getWebGLStatus: function (cb) {
      return finishAsync(cb, Promise.resolve('webgl_allowed'));
    },
    shouldShowEnterprisePromotionBanner: function (cb) {
      return finishAsync(cb, Promise.resolve('PROMOTION_TYPE_UNSPECIFIED'));
    },
    getPreferences: function (cb) {
      return finishAsync(cb, Promise.resolve({}));
    },
    getAuthTokenForExtensionsLab: function (cb) {
      return finishAsync(cb, Promise.resolve(''));
    },
    enableAppLauncher: function (cb) {
      return finishAsync(cb, Promise.resolve(undefined));
    },
    logEnterprisePromoShown: function () {},
    onEnterprisePromoClick: function () {},
    showFeedbackDialog: function () {},
    recordWebstoreExtensionInstallAttempt: function () {},
    requestExtension: function (_id, cb) {
      return finishAsync(cb, Promise.resolve('user_cancelled'));
    }
  };
  if (origWp) {
    Object.keys(origWp).forEach(function (k) {
      if (!(k in wp)) {
        try { wp[k] = origWp[k]; } catch (_) {}
      }
    });
  }

  try {
    Object.defineProperty(chromeObj, 'management', { value: mgmt, configurable: true, writable: true, enumerable: true });
    Object.defineProperty(chromeObj, 'webstorePrivate', { value: wp, configurable: true, writable: true, enumerable: true });
  } catch (_) {
    chromeObj.management = mgmt;
    chromeObj.webstorePrivate = wp;
  }

  post({ violetExt: 'sync' });
  setTimeout(function () {
    if (!synced) {
      synced = true;
      var q = waitSync.splice(0, waitSync.length);
      for (var i = 0; i < q.length; i++) {
        try { q[i](); } catch (_) {}
      }
    }
  }, 1200);
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_store_urls_and_validates_origins() {
        assert_eq!(
            parse_store_url("https://chromewebstore.google.com/detail/ublock-origin/cjpalhdlnbpafiamejdnhcphjbkeiagm?hl=ru"),
            Some((StoreKind::Chrome, "cjpalhdlnbpafiamejdnhcphjbkeiagm".into()))
        );
        assert_eq!(
            parse_store_url("https://chromewebstore.google.com/detail/cjpalhdlnbpafiamejdnhcphjbkeiagm"),
            Some((StoreKind::Chrome, "cjpalhdlnbpafiamejdnhcphjbkeiagm".into()))
        );
        assert_eq!(
            parse_store_url("https://chrome.google.com/webstore/detail/dark-reader/eimadpbcbfnmbkopoojfekhnkhdbieeh"),
            Some((StoreKind::Chrome, "eimadpbcbfnmbkopoojfekhnkhdbieeh".into()))
        );
        assert_eq!(
            parse_store_url("https://microsoftedge.microsoft.com/addons/detail/ublock-origin/odfafepnkmbhccpbejgmiehpchacaeak"),
            Some((StoreKind::Edge, "odfafepnkmbhccpbejgmiehpchacaeak".into()))
        );
        assert_eq!(parse_store_url("https://chromewebstore.google.com/category/extensions"), None);
        assert_eq!(parse_store_url("https://evil.com/detail/x/cjpalhdlnbpafiamejdnhcphjbkeiagm"), None);

        assert!(is_trusted_store_url("https://chromewebstore.google.com/"));
        assert!(is_trusted_store_url("https://chrome.google.com/webstore/category/extensions"));
        assert!(is_trusted_store_url("https://microsoftedge.microsoft.com/addons/Extensions_Edge_Store"));
        assert!(!is_trusted_store_url("https://chrome.google.com/other"));
        assert!(!is_trusted_store_url("https://chromewebstore.google.com.evil.example/"));
    }

    #[test]
    fn sha256_and_base64_match_vectors() {
        let h = sha256(b"abc");
        let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(base64_encode(b"hello world"), "aGVsbG8gd29ybGQ=");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_decode("aGVsbG8gd29ybGQ=").as_deref(), Some(&b"hello world"[..]));
        assert_eq!(base64_decode("YQ==").as_deref(), Some(&b"a"[..]));
        assert_eq!(base64_decode("YWI=").as_deref(), Some(&b"ab"[..]));
        assert!(base64_decode("invalid!").is_none());
    }

    fn make_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, content, deflate) in entries {
            let local_off = out.len() as u32;
            let (method, body) = if deflate {
                let c = yazi::compress(content, yazi::Format::Raw, yazi::CompressionLevel::Default).unwrap();
                (8u16, c)
            } else {
                (0u16, content.to_vec())
            };
            // Local file header
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(content.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&body);

            // Central directory header
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(body.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(content.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        let cd_sz = cd.len() as u32;
        out.extend_from_slice(&cd);
        // EOCD
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_sz.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn write_varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    #[test]
    fn unpacks_crx3_skips_metadata_and_injects_key() {
        let pub_key = b"fake-rsa-der-public-key-for-unit-test";
        let expected_id = extension_id_from_pubkey(pub_key);
        let crx_id_bytes = &sha256(pub_key)[..16];

        // Protobuf CrxFileHeader: field 2 (AsymmetricKeyProof { field 1: pub_key }), field 10000 (SignedData { field 1: crx_id })
        let mut proof = Vec::new();
        write_varint(&mut proof, (1 << 3) | 2);
        write_varint(&mut proof, pub_key.len() as u64);
        proof.extend_from_slice(pub_key);

        let mut signed_data = Vec::new();
        write_varint(&mut signed_data, (1 << 3) | 2);
        write_varint(&mut signed_data, 16);
        signed_data.extend_from_slice(crx_id_bytes);

        let mut header = Vec::new();
        write_varint(&mut header, (2 << 3) | 2);
        write_varint(&mut header, proof.len() as u64);
        header.extend_from_slice(&proof);
        write_varint(&mut header, (10_000 << 3) | 2);
        write_varint(&mut header, signed_data.len() as u64);
        header.extend_from_slice(&signed_data);

        let manifest = br#"{"manifest_version":3,"name":"Demo","version":"1.0"}"#;
        let zip = make_zip(&[
            ("manifest.json", manifest, true),
            ("_metadata/verified_contents.json", b"{}", false),
            ("_locales/en/messages.json", b"{}", true),
            ("bg.js", b"console.log('ok');", true),
        ]);

        let mut crx = Vec::new();
        crx.extend_from_slice(b"Cr24");
        crx.extend_from_slice(&3u32.to_le_bytes());
        crx.extend_from_slice(&(header.len() as u32).to_le_bytes());
        crx.extend_from_slice(&header);
        crx.extend_from_slice(&zip);

        let root = std::env::temp_dir().join(format!("violet-crx-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let unpacked = unpack_crx_bytes(&crx, Some(&expected_id), &root, Lang::Ru).expect("unpack");
        assert_eq!(unpacked.expected_id.as_deref(), Some(expected_id.as_str()));
        assert!(!unpacked.folder.join("_metadata").exists());
        assert!(unpacked.folder.join("_locales/en/messages.json").is_file());
        assert_eq!(fs::read(unpacked.folder.join("bg.js")).unwrap(), b"console.log('ok');");

        let patched = fs::read_to_string(unpacked.folder.join("manifest.json")).unwrap();
        assert_eq!(json_top_string(&patched, "key").as_deref(), Some(base64_encode(pub_key).as_str()));
        assert_eq!(json_top_string(&patched, "version").as_deref(), Some("1.0"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_zip_slip_entries() {
        let zip = make_zip(&[
            ("manifest.json", b"{}", false),
            ("../escape.txt", b"bad", false),
        ]);
        let root = std::env::temp_dir().join(format!("violet-zipslip-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let err_ru = unpack_crx_bytes(&zip, None, &root, Lang::Ru).unwrap_err();
        let err_en = unpack_crx_bytes(&zip, None, &root, Lang::En).unwrap_err();
        assert_ne!(err_ru, err_en);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_ipc_messages() {
        assert_eq!(parse_ipc(r#"{"violetExt":"sync"}"#), Some(StoreCmd::Sync));
        assert_eq!(
            parse_ipc(r#"{"violetExt":"install","reqId":"7","store":"chrome","id":"cjpalhdlnbpafiamejdnhcphjbkeiagm","version":"134.0.0.0"}"#),
            Some(StoreCmd::Install {
                req_id: 7,
                store: StoreKind::Chrome,
                id: "cjpalhdlnbpafiamejdnhcphjbkeiagm".into(),
                version: "134.0.0.0".into(),
            })
        );
        assert_eq!(parse_ipc(r#"{"violetExt":"install","reqId":"7","store":"chrome","id":"bad"}"#), None);
    }

    #[test]
    #[ignore]
    fn live_downloads_and_unpacks_from_stores() {
        let root = std::env::temp_dir().join(format!("violet-live-store-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        // Chrome Web Store: Dark Reader
        let chrome_id = "eimadpbcbfnmbkopoojfekhnkhdbieeh";
        let chrome_crx = download_store_crx(StoreKind::Chrome, chrome_id, "134.0.0.0", Lang::Ru)
            .expect("Chrome Web Store download");
        let chrome_unpacked = unpack_crx_bytes(&chrome_crx, Some(chrome_id), &root, Lang::Ru)
            .expect("Chrome CRX unpack");
        assert!(chrome_unpacked.folder.join("manifest.json").is_file());
        assert!(!chrome_unpacked.folder.join("_metadata").exists());
        let manifest = fs::read_to_string(chrome_unpacked.folder.join("manifest.json")).unwrap();
        assert!(json_top_string(&manifest, "key").is_some(), "key must be injected");
        assert_eq!(chrome_unpacked.expected_id.as_deref(), Some(chrome_id));

        // Microsoft Edge Add-ons: uBlock Origin
        let edge_id = "odfafepnkmbhccpbejgmiehpchacaeak";
        let edge_crx = download_store_crx(StoreKind::Edge, edge_id, "134.0.0.0", Lang::Ru)
            .expect("Edge Add-ons download");
        let edge_unpacked = unpack_crx_bytes(&edge_crx, Some(edge_id), &root, Lang::Ru)
            .expect("Edge CRX unpack");
        assert!(edge_unpacked.folder.join("manifest.json").is_file());
        assert!(!edge_unpacked.folder.join("_metadata").exists());
        let edge_manifest = fs::read_to_string(edge_unpacked.folder.join("manifest.json")).unwrap();
        assert!(json_top_string(&edge_manifest, "key").is_some(), "key must be injected");
        assert_eq!(edge_unpacked.expected_id.as_deref(), Some(edge_id));

        let _ = fs::remove_dir_all(&root);
    }
}
