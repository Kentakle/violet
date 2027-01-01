//! Кроссплатформенный слой общих системных примитивов (Windows и macOS).
//!
//! - Каталоги данных профиля (`%LOCALAPPDATA%\Violet` на Windows,
//!   `~/Library/Application Support/Violet` на macOS) и стандартная папка загрузок.
//! - На macOS: HTTP/HTTPS-клиент поверх системного Security.framework (`ureq`),
//!   нативные файловые диалоги, открытие в Finder и удаление в Корзину.

use std::path::PathBuf;

/// Каталог хранения профиля, настроек, истории, паролей и кэша Violet.
pub fn data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var("LOCALAPPDATA").ok().map(|p| PathBuf::from(p).join("Violet"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var("HOME")
            .ok()
            .map(|p| PathBuf::from(p).join("Library").join("Application Support").join("Violet"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::env::var("XDG_DATA_HOME")
            .ok()
            .map(|p| PathBuf::from(p).join("violet"))
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .map(|p| PathBuf::from(p).join(".local").join("share").join("violet"))
            })
    }
}

/// Файл внутри каталога данных Violet (например, `settings.ini`, `vault.vlt`).
pub fn data_file(name: &str) -> Option<PathBuf> {
    data_dir().map(|d| d.join(name))
}

#[cfg(target_os = "macos")]
pub mod mac {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    pub fn default_downloads_dir() -> PathBuf {
        std::env::var("HOME")
            .ok()
            .map(|h| PathBuf::from(h).join("Downloads"))
            .unwrap_or_else(std::env::temp_dir)
    }

    pub fn open_path(path: &Path) -> bool {
        Command::new("open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }

    pub fn reveal_in_finder(path: &Path) -> bool {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }

    pub fn open_url(url: &str) -> bool {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return false;
        }
        Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }

    /// Перемещает файл в Корзину macOS через `NSFileManager::trashItemAtURL`.
    pub fn move_to_trash(path: &Path) -> Result<(), String> {
        use objc2_foundation::{NSFileManager, NSString, NSURL};

        let s = path.to_str().ok_or_else(|| "Invalid UTF-8 path".to_string())?;
        let ns_path = NSString::from_str(s);
        let url = NSURL::fileURLWithPath(&ns_path);
        let fm = NSFileManager::defaultManager();
        fm.trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|e| format!("Trash failed: {e}"))
    }

    /// Диалог выбора папки через системный диалог macOS (безопасен для вызова из фонового потока).
    pub fn pick_folder(prompt: &str, initial_dir: Option<&Path>) -> Option<PathBuf> {
        let script = r#"
on run argv
    set p to item 1 of argv
    set d to item 2 of argv
    if d is not "" then
        try
            set chosen to choose folder with prompt p default location (POSIX file d)
            return POSIX path of chosen
        end try
    end if
    set chosen to choose folder with prompt p
    return POSIX path of chosen
end run
"#;
        let init = initial_dir
            .filter(|d| d.is_dir())
            .and_then(|d| d.to_str())
            .unwrap_or("");
        run_osascript(script, &[prompt, init])
    }

    /// Диалог выбора файла для открытия (`extensions` — без точки, например `&["vpm", "csv"]`).
    pub fn pick_open_file(prompt: &str, extensions: &[&str]) -> Option<PathBuf> {
        let ext_csv = extensions.join(",");
        let script = r#"
on run argv
    set p to item 1 of argv
    set extsRaw to item 2 of argv
    if extsRaw is not "" then
        set oldDelim to AppleScript's text item delimiters
        set AppleScript's text item delimiters to ","
        set extList to text items of extsRaw
        set AppleScript's text item delimiters to oldDelim
        set chosen to choose file with prompt p of type extList
    else
        set chosen to choose file with prompt p
    end if
    return POSIX path of chosen
end run
"#;
        run_osascript(script, &[prompt, &ext_csv])
    }

    /// Диалог выбора пути сохранения файла.
    pub fn pick_save_file(
        prompt: &str,
        default_name: &str,
        initial_dir: Option<&Path>,
    ) -> Option<PathBuf> {
        let script = r#"
on run argv
    set p to item 1 of argv
    set n to item 2 of argv
    set d to item 3 of argv
    if d is not "" then
        try
            set chosen to choose file name with prompt p default name n default location (POSIX file d)
            return POSIX path of chosen
        end try
    end if
    set chosen to choose file name with prompt p default name n
    return POSIX path of chosen
end run
"#;
        let init = initial_dir
            .filter(|d| d.is_dir())
            .and_then(|d| d.to_str())
            .unwrap_or("");
        run_osascript(script, &[prompt, default_name, init])
    }

    fn run_osascript(script: &str, args: &[&str]) -> Option<PathBuf> {
        let mut cmd = Command::new("/usr/bin/osascript");
        cmd.arg("-e").arg(script).arg("--");
        for a in args {
            cmd.arg(a);
        }
        let out = cmd.stdin(Stdio::null()).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8(out.stdout).ok()?;
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }

    // ─────────── HTTP / HTTPS клиент поверх Security.framework (ureq) ───────────

    #[derive(Debug)]
    pub struct HttpResponse {
        pub status: u32,
        pub status_text: String,
        pub raw_headers: String,
        pub content_type: Option<String>,
        pub content_disposition: Option<String>,
        pub content_length: Option<u64>,
        pub body: Vec<u8>,
    }

    #[derive(Debug)]
    pub enum StreamErr {
        Cancelled,
        Message(String),
    }

    fn build_agent(timeout_ms: u64, allow_https_to_http: bool) -> ureq::Agent {
        let timeout = Duration::from_millis(timeout_ms.max(1_000));
        let mut builder = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(12))
            .timeout_read(timeout)
            .timeout_write(Duration::from_secs(15))
            .redirects(10);
        if !allow_https_to_http {
            // ureq не понижает HTTPS->HTTP, если мы сами проверяем итоговый URL после редиректа
            builder = builder.redirects(10);
        }
        builder.build()
    }

    fn send_request(
        url: &str,
        user_agent: &str,
        headers: &[(&str, &str)],
        timeout_ms: u64,
        allow_https_to_http: bool,
    ) -> Result<ureq::Response, String> {
        let started_https = url.starts_with("https://");
        let agent = build_agent(timeout_ms, allow_https_to_http);
        let mut req = agent.get(url).set("User-Agent", user_agent);
        for &(k, v) in headers {
            req = req.set(k, v);
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => r,
            Err(e) => return Err(format!("Network error: {e}")),
        };
        if started_https && !allow_https_to_http && !resp.get_url().starts_with("https://") {
            return Err("Blocked insecure HTTPS to HTTP redirect".into());
        }
        Ok(resp)
    }

    pub fn http_get(
        url: &str,
        user_agent: &str,
        headers: &[(&str, &str)],
        max_bytes: usize,
        timeout_ms: u64,
        allow_https_to_http: bool,
    ) -> Result<HttpResponse, String> {
        let resp = send_request(url, user_agent, headers, timeout_ms, allow_https_to_http)?;
        let status = resp.status() as u32;
        let status_text = resp.status_text().to_string();
        let content_type = resp.header("Content-Type").map(str::to_string);
        let content_disposition = resp.header("Content-Disposition").map(str::to_string);
        let content_length = resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok());

        let mut raw_headers = String::new();
        for name in resp.headers_names() {
            for val in resp.all(&name) {
                raw_headers.push_str(&name);
                raw_headers.push_str(": ");
                raw_headers.push_str(val);
                raw_headers.push_str("\r\n");
            }
        }

        let mut body = Vec::new();
        let mut reader = resp.into_reader();
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
            if n == 0 {
                break;
            }
            if body.len().saturating_add(n) > max_bytes {
                return Err("Response exceeds maximum allowed size".into());
            }
            body.extend_from_slice(&buf[..n]);
        }

        Ok(HttpResponse {
            status,
            status_text,
            raw_headers,
            content_type,
            content_disposition,
            content_length,
            body,
        })
    }

    pub struct StreamMeta {
        pub status: u32,
        pub content_length: Option<u64>,
        pub content_disposition: Option<String>,
        pub content_type: Option<String>,
    }

    pub fn http_download_stream<S>(
        url: &str,
        user_agent: &str,
        headers: &[(&str, &str)],
        max_bytes: usize,
        timeout_ms: u64,
        allow_https_to_http: bool,
        cancel: &AtomicBool,
        state: &mut S,
        on_meta: impl FnOnce(&mut S, &StreamMeta) -> Result<(), String>,
        mut on_chunk: impl FnMut(&mut S, &[u8]) -> Result<(), String>,
    ) -> Result<u64, StreamErr> {
        if cancel.load(Ordering::Relaxed) {
            return Err(StreamErr::Cancelled);
        }
        let resp = send_request(url, user_agent, headers, timeout_ms, allow_https_to_http)
            .map_err(StreamErr::Message)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(StreamErr::Cancelled);
        }

        let meta = StreamMeta {
            status: resp.status() as u32,
            content_length: resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok()),
            content_disposition: resp.header("Content-Disposition").map(str::to_string),
            content_type: resp.header("Content-Type").map(str::to_string),
        };
        on_meta(state, &meta).map_err(StreamErr::Message)?;

        let mut reader = resp.into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(StreamErr::Cancelled);
            }
            let n = reader.read(&mut buf).map_err(|e| StreamErr::Message(format!("Read error: {e}")))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total as usize > max_bytes {
                return Err(StreamErr::Message("Download exceeds maximum allowed size".into()));
            }
            on_chunk(state, &buf[..n]).map_err(StreamErr::Message)?;
        }
        Ok(total)
    }
}
