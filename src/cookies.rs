//! Управление файлами cookie и данными сайтов (Chromium / WebView2).
//!
//! Работает напрямую через COM-интерфейсы WebView2 без блокировки главного потока:
//! - `ICoreWebView2_2::CookieManager` — чтение, создание, редактирование и удаление cookie;
//! - `ICoreWebView2Profile2::ClearBrowsingData` / `ClearBrowsingDataInTimeRange` — очистка за период и очистка хранилища;
//! - `ICoreWebView2Profile3::SetPreferredTrackingPreventionLevel` — уровень защиты от трекинга.
//!
//! Правила доменов (`Защитить`, `При выходе`, `Блокировать`) сохраняются в
//! `%LOCALAPPDATA%\Violet\cookie_rules.ini`.

use std::collections::BTreeMap;
#[cfg(target_os = "windows")]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_DOM_STORAGE, COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE,
    COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES, COREWEBVIEW2_COOKIE_SAME_SITE_KIND,
    COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX, COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE,
    COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT, COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
    COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BASIC, COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE,
    COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT, ICoreWebView2_2, ICoreWebView2_13,
    ICoreWebView2Cookie, ICoreWebView2CookieManager, ICoreWebView2Profile2, ICoreWebView2Profile3,
};
#[cfg(target_os = "windows")]
use webview2_com::{ClearBrowsingDataCompletedHandler, GetCookiesCompletedHandler, take_pwstr};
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
use windows_core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};
use wry::WebView;
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

use crate::i18n::Lang;
use crate::settings::TrackingPrevention;

/// Политика SameSite у cookie.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SameSiteKind {
    None,
    #[default]
    Lax,
    Strict,
}

impl SameSiteKind {
    pub const ALL: [SameSiteKind; 3] = [SameSiteKind::Lax, SameSiteKind::Strict, SameSiteKind::None];

    pub const fn label(self) -> &'static str {
        match self {
            SameSiteKind::None => "None",
            SameSiteKind::Lax => "Lax",
            SameSiteKind::Strict => "Strict",
        }
    }

    pub const fn json_str(self) -> &'static str {
        match self {
            SameSiteKind::None => "no_restriction",
            SameSiteKind::Lax => "lax",
            SameSiteKind::Strict => "strict",
        }
    }

    pub fn from_json_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "no_restriction" => SameSiteKind::None,
            "strict" => SameSiteKind::Strict,
            _ => SameSiteKind::Lax,
        }
    }

    #[cfg(target_os = "windows")]
    fn from_webview2(v: COREWEBVIEW2_COOKIE_SAME_SITE_KIND) -> Self {
        if v == COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT {
            SameSiteKind::Strict
        } else if v == COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE {
            SameSiteKind::None
        } else {
            SameSiteKind::Lax
        }
    }

    #[cfg(target_os = "windows")]
    fn to_webview2(self) -> COREWEBVIEW2_COOKIE_SAME_SITE_KIND {
        match self {
            SameSiteKind::None => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE,
            SameSiteKind::Lax => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX,
            SameSiteKind::Strict => COREWEBVIEW2_COOKIE_SAME_SITE_KIND_STRICT,
        }
    }
}

/// Уникальный идентификатор cookie в хранилище (имя + домен + путь).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CookieKey {
    pub name: String,
    pub domain: String,
    pub path: String,
}

impl CookieKey {
    /// Стабильный 24-битный ключ для анимаций UI.
    pub fn anim_key(&self) -> u64 {
        fnv1a_24(&[self.name.as_bytes(), b"\0", self.domain.as_bytes(), b"\0", self.path.as_bytes()])
    }
}

/// Данные одного файла cookie.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CookieItem {
    pub name: String,
    pub value: String,
    /// Домен в точном виде из WebView2 (может начинаться с точки, напр. `.google.com`)
    pub domain: String,
    pub path: String,
    /// Время истечения (секунды Unix epoch). `None` — сеансовый cookie.
    pub expires: Option<i64>,
    pub is_secure: bool,
    pub is_http_only: bool,
    pub same_site: SameSiteKind,
}

impl CookieItem {
    pub fn key(&self) -> CookieKey {
        CookieKey {
            name: self.name.clone(),
            domain: self.domain.clone(),
            path: self.path.clone(),
        }
    }

    pub fn is_session(&self) -> bool {
        self.expires.is_none()
    }

    /// Нормализованный домен без ведущей точки в нижнем регистре.
    pub fn norm_domain(&self) -> String {
        normalize_domain(&self.domain)
    }

    /// Проверяет по RFC 6265, относится ли cookie к открытому хосту `host`.
    pub fn matches_host(&self, host: &str) -> bool {
        cookie_matches_host(&self.domain, host)
    }

    /// Человекочитаемый срок действия.
    pub fn format_expiry(&self, lang: Lang) -> String {
        match self.expires {
            None => lang.pick("Сессия", "Session").to_string(),
            Some(ts) => {
                let now = now_unix_secs();
                if ts <= now {
                    lang.pick("Истёк", "Expired").to_string()
                } else {
                    format_unix_date(ts, lang)
                }
            }
        }
    }
}

/// Правило обращения с cookie для конкретного домена.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CookiePolicy {
    /// Защищён: не удаляется при выходе и при очистке незащищённых cookie.
    Protect,
    /// Удалять cookie этого домена при закрытии браузера.
    ClearOnExit,
    /// Блокировать: удалять cookie этого домена сразу и при каждой загрузке страниц.
    Block,
}

impl CookiePolicy {
    pub const ALL: [CookiePolicy; 3] = [CookiePolicy::Protect, CookiePolicy::ClearOnExit, CookiePolicy::Block];

    pub const fn key(self) -> &'static str {
        match self {
            CookiePolicy::Protect => "protect",
            CookiePolicy::ClearOnExit => "clear_on_exit",
            CookiePolicy::Block => "block",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s.trim() {
            "protect" => Some(CookiePolicy::Protect),
            "clear_on_exit" => Some(CookiePolicy::ClearOnExit),
            "block" => Some(CookiePolicy::Block),
            _ => None,
        }
    }

    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            CookiePolicy::Protect => lang.pick("Не удалять", "Keep"),
            CookiePolicy::ClearOnExit => lang.pick("Удалять при выходе", "Clear on exit"),
            CookiePolicy::Block => lang.pick("Блокировать", "Block"),
        }
    }

    pub const fn short_label(self, lang: Lang) -> &'static str {
        match self {
            CookiePolicy::Protect => lang.pick("Не удалять", "Keep"),
            CookiePolicy::ClearOnExit => lang.pick("При выходе", "On exit"),
            CookiePolicy::Block => lang.pick("Блокировать", "Block"),
        }
    }

    pub const fn badge(self, lang: Lang) -> &'static str {
        match self {
            CookiePolicy::Protect => lang.pick("Не удалять", "Keep"),
            CookiePolicy::ClearOnExit => lang.pick("При выходе", "On exit"),
            CookiePolicy::Block => lang.pick("Блокирован", "Blocked"),
        }
    }

    pub const fn description(self, lang: Lang) -> &'static str {
        match self {
            CookiePolicy::Protect => lang.pick(
                "Cookie сохраняются при очистке и закрытии браузера — вход не сбросится",
                "Cookies stay saved during cleanup and on exit — you stay signed in",
            ),
            CookiePolicy::ClearOnExit => lang.pick(
                "Cookie этого сайта автоматически стираются при закрытии Violet",
                "Cookies for this site are automatically erased when Violet closes",
            ),
            CookiePolicy::Block => lang.pick(
                "Cookie этого сайта удаляются сразу и после загрузок страниц",
                "Cookies for this site are deleted immediately and after page loads",
            ),
        }
    }

    pub const fn short_desc(self, lang: Lang) -> &'static str {
        match self {
            CookiePolicy::Protect => lang.pick("Не стирать при очистке и выходе", "Kept during cleanup and on exit"),
            CookiePolicy::ClearOnExit => lang.pick("Стирать при закрытии Violet", "Erased when closing Violet"),
            CookiePolicy::Block => lang.pick("Удалять cookie автоматически", "Cookies removed automatically"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DomainRule {
    pub domain: String,
    pub policy: CookiePolicy,
}

/// Хранилище правил доменов (`%LOCALAPPDATA%\Violet\cookie_rules.ini`).
#[derive(Clone, Debug)]
pub struct CookieRules {
    pub entries: Vec<DomainRule>,
    persist: bool,
}

impl Default for CookieRules {
    fn default() -> Self {
        Self { entries: Vec::new(), persist: false }
    }
}

fn rules_path() -> Option<PathBuf> {
    crate::platform::data_file("cookie_rules.ini")
}

impl CookieRules {
    pub fn load() -> Self {
        let mut rules = match rules_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            Some(text) => Self::parse(&text),
            None => Self::default(),
        };
        rules.persist = true;
        rules
    }

    /// Эфемерный набор правил в памяти (для режима инкогнито: ничего не читает и не пишет на диск).
    pub fn ephemeral() -> Self {
        Self { entries: Vec::new(), persist: false }
    }

    pub fn parse(text: &str) -> Self {
        let mut map: BTreeMap<String, CookiePolicy> = BTreeMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let dom = normalize_domain(k);
            if dom.is_empty() {
                continue;
            }
            if let Some(policy) = CookiePolicy::from_key(v) {
                map.insert(dom, policy);
            }
        }
        Self {
            entries: map.into_iter().map(|(domain, policy)| DomainRule { domain, policy }).collect(),
            persist: false,
        }
    }

    pub fn serialize(&self) -> String {
        let mut out = String::from("# Правила cookie Violet (domain = protect | clear_on_exit | block)\n");
        for r in &self.entries {
            out.push_str(&r.domain);
            out.push_str(" = ");
            out.push_str(r.policy.key());
            out.push('\n');
        }
        out
    }

    pub fn save(&self) {
        if !self.persist {
            return;
        }
        let Some(p) = rules_path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, self.serialize());
    }

    pub fn set(&mut self, raw_domain: &str, policy: CookiePolicy) -> Option<String> {
        let dom = normalize_domain(raw_domain);
        if dom.is_empty() || dom.contains(char::is_whitespace) {
            return None;
        }
        if let Some(slot) = self.entries.iter_mut().find(|r| r.domain == dom) {
            slot.policy = policy;
        } else {
            self.entries.push(DomainRule { domain: dom.clone(), policy });
            self.entries.sort_by(|a, b| a.domain.cmp(&b.domain));
        }
        self.save();
        Some(dom)
    }

    pub fn remove(&mut self, raw_domain: &str) -> bool {
        let dom = normalize_domain(raw_domain);
        let before = self.entries.len();
        self.entries.retain(|r| r.domain != dom);
        let removed = self.entries.len() != before;
        if removed {
            self.save();
        }
        removed
    }

    /// Точное правило для указанного домена (без наследования от родительского).
    pub fn exact_policy(&self, domain: &str) -> Option<CookiePolicy> {
        let d = normalize_domain(domain);
        self.entries.iter().find(|r| r.domain == d).map(|r| r.policy)
    }

    /// Действующая политика для домена (поддерживает наследование от родительского домена;
    /// побеждает наиболее специфичный домен).
    pub fn policy_for_domain(&self, domain: &str) -> Option<CookiePolicy> {
        let d = normalize_domain(domain);
        if d.is_empty() {
            return None;
        }
        let mut best: Option<(&DomainRule, usize)> = None;
        for r in &self.entries {
            let matches = d == r.domain
                || (d.len() > r.domain.len()
                    && d.ends_with(&r.domain)
                    && d.as_bytes()[d.len() - r.domain.len() - 1] == b'.');
            if matches && best.is_none_or(|(_, len)| r.domain.len() > len) {
                best = Some((r, r.domain.len()));
            }
        }
        best.map(|(r, _)| r.policy)
    }

    pub fn is_protected(&self, domain: &str) -> bool {
        self.policy_for_domain(domain) == Some(CookiePolicy::Protect)
    }

    pub fn is_blocked(&self, domain: &str) -> bool {
        self.policy_for_domain(domain) == Some(CookiePolicy::Block)
    }

    pub fn is_clear_on_exit(&self, domain: &str) -> bool {
        self.policy_for_domain(domain) == Some(CookiePolicy::ClearOnExit)
    }

    pub fn has_protected(&self) -> bool {
        self.entries.iter().any(|r| r.policy == CookiePolicy::Protect)
    }

    pub fn has_blocked(&self) -> bool {
        self.entries.iter().any(|r| r.policy == CookiePolicy::Block)
    }

    pub fn has_exit_cleanup(&self) -> bool {
        self.entries
            .iter()
            .any(|r| matches!(r.policy, CookiePolicy::ClearOnExit | CookiePolicy::Block))
    }
}

/// Агрегированная группа cookie по одному домену для раздела «Все сайты».
#[derive(Clone, Debug)]
pub struct DomainGroup {
    pub domain: String,
    pub total: usize,
    pub session_count: usize,
    pub persistent_count: usize,
    pub policy: Option<CookiePolicy>,
}

/// Статистика хранилища cookie.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct CookieStats {
    pub total_cookies: usize,
    pub total_sites: usize,
    pub session_cookies: usize,
    pub protected_cookies: usize,
}

/// Состояние менеджера cookie в памяти.
#[derive(Clone, Debug)]
pub struct CookieStore {
    pub items: Vec<CookieItem>,
    pub rules: CookieRules,
    pub loading: bool,
    pub busy: bool,
    pub busy_label: Option<String>,
    pub unsupported: Option<String>,
    pub notice: Option<(String, bool)>,
}

impl CookieStore {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            rules: CookieRules::load(),
            loading: false,
            busy: false,
            busy_label: None,
            unsupported: None,
            notice: None,
        }
    }

    /// Эфемерный менеджер cookie для режима инкогнито: работает с cookie текущего приватного
    /// сеанса, но не читает и не перезаписывает `cookie_rules.ini`.
    pub fn ephemeral() -> Self {
        Self {
            items: Vec::new(),
            rules: CookieRules::ephemeral(),
            loading: false,
            busy: false,
            busy_label: None,
            unsupported: None,
            notice: None,
        }
    }

    pub fn set_notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some((text.into(), error));
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    pub fn apply_loaded(&mut self, mut items: Vec<CookieItem>) {
        self.loading = false;
        self.unsupported = None;
        items.sort_by(|a, b| {
            a.norm_domain()
                .cmp(&b.norm_domain())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.path.cmp(&b.path))
        });
        self.items = items;
    }

    /// Cookie, действующие для URL активной вкладки (RFC 6265).
    pub fn for_url(&self, url: &str) -> Vec<&CookieItem> {
        let Some(host) = extract_host(url) else {
            return Vec::new();
        };
        self.items.iter().filter(|c| c.matches_host(&host)).collect()
    }

    /// Список всех доменов с группировкой и количеством cookie.
    pub fn domain_groups(&self) -> Vec<DomainGroup> {
        let mut by_dom: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for c in &self.items {
            let d = c.norm_domain();
            if d.is_empty() {
                continue;
            }
            let entry = by_dom.entry(d).or_insert((0, 0));
            entry.0 += 1;
            if c.is_session() {
                entry.1 += 1;
            }
        }
        let mut groups: Vec<DomainGroup> = by_dom
            .into_iter()
            .map(|(domain, (total, session_count))| {
                let policy = self.rules.policy_for_domain(&domain);
                DomainGroup {
                    domain,
                    total,
                    session_count,
                    persistent_count: total.saturating_sub(session_count),
                    policy,
                }
            })
            .collect();
        // Сортируем по убыванию числа cookie, затем по алфавиту
        groups.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.domain.cmp(&b.domain)));
        groups
    }

    pub fn stats(&self) -> CookieStats {
        let mut sites = std::collections::HashSet::new();
        let mut session_cookies = 0usize;
        let mut protected_cookies = 0usize;
        for c in &self.items {
            let d = c.norm_domain();
            if !d.is_empty() {
                sites.insert(d);
            }
            if c.is_session() {
                session_cookies += 1;
            }
            if self.rules.is_protected(&c.domain) {
                protected_cookies += 1;
            }
        }
        CookieStats {
            total_cookies: self.items.len(),
            total_sites: sites.len(),
            session_cookies,
            protected_cookies,
        }
    }
}

/// Асинхронные события от WebView2 и файловых диалогов менеджера cookie.
pub enum CookieEvent {
    Loaded(Result<Vec<CookieItem>, String>),
    PurgedBlocked,
    Mutated { notice: Result<String, String>, refresh: bool },
    ExitCleanupDone,
    ExportFilePicked(Option<PathBuf>),
    ImportFilePicked(Option<PathBuf>),
}

// ─────────── Утилиты доменов, дат и хэшей ───────────

/// Извлекает нормализованный хост из http/https URL (без порта и в нижнем регистре).
pub fn extract_host(url: &str) -> Option<String> {
    let s = url.trim();
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    if host_port.is_empty() {
        return None;
    }
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let clean = host.trim().trim_matches('.').to_ascii_lowercase();
    (!clean.is_empty()).then_some(clean)
}

/// Нормализует введённый пользователем или полученный из WebView2 домен.
pub fn normalize_domain(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        return extract_host(s).unwrap_or_default();
    }
    let host_part = s.split(['/', '?', '#']).next().unwrap_or("");
    let host_only = if let Some(rest) = host_part.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_part.split(':').next().unwrap_or("")
    };
    host_only.trim().trim_matches('.').to_ascii_lowercase()
}

/// Домен для быстрого правила в «Этот сайт»: убирает ведущий `www.`, если остаётся полноценный домен,
/// чтобы правило для `www.youtube.com` защищало и родительские cookie `.youtube.com`.
pub fn site_rule_domain(host: &str) -> String {
    let h = normalize_domain(host);
    if let Some(rest) = h.strip_prefix("www.")
        && rest.contains('.')
    {
        return rest.to_string();
    }
    h
}

/// RFC 6265: cookie для `.example.com` / `example.com` применяется к `example.com` и `sub.example.com`.
pub fn cookie_matches_host(cookie_domain: &str, host: &str) -> bool {
    let cd = normalize_domain(cookie_domain);
    let h = normalize_domain(host);
    if cd.is_empty() || h.is_empty() {
        return false;
    }
    h == cd || (h.len() > cd.len() && h.ends_with(&cd) && h.as_bytes()[h.len() - cd.len() - 1] == b'.')
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Преобразует Unix timestamp (секунды UTC) в дату `DD.MM.YYYY` (RU) или `YYYY-MM-DD` (EN).
pub fn format_unix_date(ts: i64, lang: Lang) -> String {
    let days = ts.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    match lang {
        Lang::Ru => format!("{d:02}.{m:02}.{y:04}"),
        Lang::En => format!("{y:04}-{m:02}-{d:02}"),
    }
}

/// Алгоритм Ховарда Хиннанта: дни с 1970-01-01 → (год, месяц 1..12, день 1..31).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

pub fn fnv1a_24(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &b in *part {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    (h ^ (h >> 24) ^ (h >> 48)) & 0xFF_FFFF
}

// ─────────── WebView2 COM (Windows) / WKHTTPCookieStore via wry (macOS) ───────────

#[cfg(target_os = "windows")]
mod backend {
    use super::*;

    fn cookie_manager(webview: &WebView, lang: Lang) -> Result<ICoreWebView2CookieManager, String> {
        let err_msg = lang.pick(
            "Менеджер cookie недоступен в этой версии WebView2",
            "Cookie manager is unavailable in this WebView2 runtime",
        );
        let wv2: ICoreWebView2_2 = webview.webview().cast().map_err(|_| err_msg.to_string())?;
        unsafe { wv2.CookieManager() }.map_err(|e| match lang {
            Lang::Ru => format!("Не удалось открыть менеджер cookie ({:#x})", e.code().0 as u32),
            Lang::En => format!("Failed to open cookie manager ({:#x})", e.code().0 as u32),
        })
    }

    fn profile2(webview: &WebView, lang: Lang) -> Result<ICoreWebView2Profile2, String> {
        let err_msg = lang.pick(
            "Очистка данных профиля требует более новой версии WebView2",
            "Profile browsing data cleanup requires a newer WebView2 runtime",
        );
        let wv13: ICoreWebView2_13 = webview.webview().cast().map_err(|_| err_msg.to_string())?;
        let profile = unsafe { wv13.Profile() }.map_err(|_| err_msg.to_string())?;
        profile.cast().map_err(|_| err_msg.to_string())
    }

    pub fn apply_tracking_prevention(webview: &WebView, level: TrackingPrevention) {
        let Ok(wv13) = webview.webview().cast::<ICoreWebView2_13>() else { return };
        let Ok(profile) = (unsafe { wv13.Profile() }) else { return };
        let Ok(p3) = profile.cast::<ICoreWebView2Profile3>() else { return };
        let native = match level {
            TrackingPrevention::Off => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE,
            TrackingPrevention::Basic => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BASIC,
            TrackingPrevention::Balanced => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
            TrackingPrevention::Strict => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT,
        };
        unsafe {
            let _ = p3.SetPreferredTrackingPreventionLevel(native);
        }
    }

    unsafe fn read_cookie(c: &ICoreWebView2Cookie) -> Option<CookieItem> {
        let mut name_pw = PWSTR::null();
        unsafe { c.Name(&mut name_pw) }.ok()?;
        let name = take_pwstr(name_pw);

        let mut val_pw = PWSTR::null();
        unsafe { c.Value(&mut val_pw) }.ok()?;
        let value = take_pwstr(val_pw);

        let mut dom_pw = PWSTR::null();
        unsafe { c.Domain(&mut dom_pw) }.ok()?;
        let domain = take_pwstr(dom_pw);

        let mut path_pw = PWSTR::null();
        unsafe { c.Path(&mut path_pw) }.ok()?;
        let path = take_pwstr(path_pw);

        let mut is_session = BOOL::default();
        let _ = unsafe { c.IsSession(&mut is_session) };
        let mut exp = -1.0f64;
        let _ = unsafe { c.Expires(&mut exp) };
        let expires = if is_session.as_bool() || exp < 0.0 || !exp.is_finite() {
            None
        } else {
            Some(exp.round() as i64)
        };

        let mut secure = BOOL::default();
        let _ = unsafe { c.IsSecure(&mut secure) };
        let mut http_only = BOOL::default();
        let _ = unsafe { c.IsHttpOnly(&mut http_only) };
        let mut same_site = COREWEBVIEW2_COOKIE_SAME_SITE_KIND_LAX;
        let _ = unsafe { c.SameSite(&mut same_site) };

        Some(CookieItem {
            name,
            value,
            domain,
            path: if path.is_empty() { "/".to_string() } else { path },
            expires,
            is_secure: secure.as_bool(),
            is_http_only: http_only.as_bool(),
            same_site: SameSiteKind::from_webview2(same_site),
        })
    }

    unsafe fn write_cookie(cm: &ICoreWebView2CookieManager, item: &CookieItem) -> windows_core::Result<()> {
        let path = if item.path.trim().is_empty() { "/" } else { item.path.trim() };
        let name = HSTRING::from(item.name.trim());
        let value = HSTRING::from(item.value.as_str());
        let domain = HSTRING::from(item.domain.trim());
        let path_h = HSTRING::from(path);
        let cookie = unsafe { cm.CreateCookie(&name, &value, &domain, &path_h) }?;
        if let Some(exp) = item.expires {
            unsafe { cookie.SetExpires(exp as f64) }?;
        } else {
            let _ = unsafe { cookie.SetExpires(-1.0) };
        }
        let secure = item.is_secure || item.same_site == SameSiteKind::None;
        unsafe { cookie.SetIsSecure(secure) }?;
        unsafe { cookie.SetIsHttpOnly(item.is_http_only) }?;
        unsafe { cookie.SetSameSite(item.same_site.to_webview2()) }?;
        unsafe { cm.AddOrUpdateCookie(&cookie) }
    }

    pub fn fetch_all(webview: &WebView, lang: Lang, emit: impl Fn(CookieEvent) + Clone + 'static) {
        let cm = match cookie_manager(webview, lang) {
            Ok(c) => c,
            Err(msg) => {
                emit(CookieEvent::Loaded(Err(msg)));
                return;
            }
        };
        let err_prefix = lang.pick("Не удалось загрузить cookie", "Failed to load cookies");
        let emit_cb = emit.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
            let res = if let Err(e) = hr {
                Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32))
            } else if let Some(list) = list {
                let mut count = 0u32;
                let mut out = Vec::new();
                if unsafe { list.Count(&mut count) }.is_ok() {
                    out.reserve(count as usize);
                    for i in 0..count {
                        if let Ok(raw) = unsafe { list.GetValueAtIndex(i) }
                            && let Some(item) = unsafe { read_cookie(&raw) }
                        {
                            out.push(item);
                        }
                    }
                }
                Ok(out)
            } else {
                Ok(Vec::new())
            };
            emit_cb(CookieEvent::Loaded(res));
            Ok(())
        }));
        if let Err(e) = unsafe { cm.GetCookies(PCWSTR::null(), &handler) } {
            emit(CookieEvent::Loaded(Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32))));
        }
    }

    pub fn save_cookie(
        webview: &WebView,
        old_key: Option<CookieKey>,
        item: CookieItem,
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let cm = match cookie_manager(webview, lang) {
            Ok(c) => c,
            Err(msg) => {
                emit(CookieEvent::Mutated { notice: Err(msg), refresh: false });
                return;
            }
        };
        let ok_msg = if old_key.is_some() {
            lang.pick("Cookie обновлён", "Cookie updated").to_string()
        } else {
            lang.pick("Cookie добавлен", "Cookie added").to_string()
        };
        let err_prefix = lang.pick("Не удалось сохранить cookie", "Failed to save cookie");

        let need_remove_old = old_key.as_ref().is_some_and(|old| *old != item.key());
        if !need_remove_old {
            let notice = match unsafe { write_cookie(&cm, &item) } {
                Ok(()) => Ok(ok_msg),
                Err(e) => Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
            };
            emit(CookieEvent::Mutated { notice, refresh: true });
            return;
        }

        let old = old_key.unwrap();
        let cm_cb = cm.clone();
        let emit_cb = emit.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(move |_, list| {
            if let Some(list) = list {
                let mut count = 0u32;
                if unsafe { list.Count(&mut count) }.is_ok() {
                    for i in 0..count {
                        if let Ok(raw) = unsafe { list.GetValueAtIndex(i) }
                            && let Some(parsed) = unsafe { read_cookie(&raw) }
                            && cookie_matches_key(&parsed, &old)
                        {
                            let _ = unsafe { cm_cb.DeleteCookie(&raw) };
                        }
                    }
                }
            }
            let notice = match unsafe { write_cookie(&cm_cb, &item) } {
                Ok(()) => Ok(ok_msg.clone()),
                Err(e) => Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
            };
            emit_cb(CookieEvent::Mutated { notice, refresh: true });
            Ok(())
        }));
        if let Err(e) = unsafe { cm.GetCookies(PCWSTR::null(), &handler) } {
            emit(CookieEvent::Mutated {
                notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                refresh: false,
            });
        }
    }

    pub fn delete_cookie(webview: &WebView, key: CookieKey, lang: Lang, emit: impl Fn(CookieEvent) + Clone + 'static) {
        let cm = match cookie_manager(webview, lang) {
            Ok(c) => c,
            Err(msg) => {
                emit(CookieEvent::Mutated { notice: Err(msg), refresh: false });
                return;
            }
        };
        let cm_cb = cm.clone();
        let emit_cb = emit.clone();
        let err_prefix = lang.pick("Не удалось удалить cookie", "Failed to delete cookie");
        let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
            if let Err(e) = hr {
                emit_cb(CookieEvent::Mutated {
                    notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                    refresh: false,
                });
                return Ok(());
            }
            let mut deleted = 0usize;
            if let Some(list) = list {
                let mut count = 0u32;
                if unsafe { list.Count(&mut count) }.is_ok() {
                    for i in 0..count {
                        if let Ok(raw) = unsafe { list.GetValueAtIndex(i) }
                            && let Some(parsed) = unsafe { read_cookie(&raw) }
                            && cookie_matches_key(&parsed, &key)
                            && unsafe { cm_cb.DeleteCookie(&raw) }.is_ok()
                        {
                            deleted += 1;
                        }
                    }
                }
            }
            let msg = if deleted > 0 {
                match lang {
                    Lang::Ru => format!("Cookie «{}» удалён", key.name),
                    Lang::En => format!("Deleted cookie \"{}\"", key.name),
                }
            } else {
                lang.pick("Cookie уже был удалён", "Cookie was already removed").to_string()
            };
            emit_cb(CookieEvent::Mutated { notice: Ok(msg), refresh: true });
            Ok(())
        }));
        if let Err(e) = unsafe { cm.GetCookies(PCWSTR::null(), &handler) } {
            emit(CookieEvent::Mutated {
                notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                refresh: false,
            });
        }
    }

    pub fn delete_domain_cookies(
        webview: &WebView,
        target_host: String,
        include_parents: bool,
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let cm = match cookie_manager(webview, lang) {
            Ok(c) => c,
            Err(msg) => {
                emit(CookieEvent::Mutated { notice: Err(msg), refresh: false });
                return;
            }
        };
        let host = normalize_domain(&target_host);
        let cm_cb = cm.clone();
        let emit_cb = emit.clone();
        let err_prefix = lang.pick("Не удалось очистить cookie сайта", "Failed to clear site cookies");
        let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
            if let Err(e) = hr {
                emit_cb(CookieEvent::Mutated {
                    notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                    refresh: false,
                });
                return Ok(());
            }
            let mut deleted = 0usize;
            if let Some(list) = list {
                let mut count = 0u32;
                if unsafe { list.Count(&mut count) }.is_ok() {
                    for i in 0..count {
                        if let Ok(raw) = unsafe { list.GetValueAtIndex(i) }
                            && let Some(parsed) = unsafe { read_cookie(&raw) }
                        {
                            let matches = if include_parents {
                                parsed.matches_host(&host)
                            } else {
                                parsed.norm_domain() == host
                            };
                            if matches && unsafe { cm_cb.DeleteCookie(&raw) }.is_ok() {
                                deleted += 1;
                            }
                        }
                    }
                }
            }
            let msg = match lang {
                Lang::Ru => format!("Удалено {deleted} cookie для {host}"),
                Lang::En => format!("Deleted {deleted} cookies for {host}"),
            };
            emit_cb(CookieEvent::Mutated { notice: Ok(msg), refresh: true });
            Ok(())
        }));
        if let Err(e) = unsafe { cm.GetCookies(PCWSTR::null(), &handler) } {
            emit(CookieEvent::Mutated {
                notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                refresh: false,
            });
        }
    }

    pub fn delete_unprotected_cookies(
        webview: &WebView,
        rules: CookieRules,
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let cm = match cookie_manager(webview, lang) {
            Ok(c) => c,
            Err(msg) => {
                emit(CookieEvent::Mutated { notice: Err(msg), refresh: false });
                return;
            }
        };
        let cm_cb = cm.clone();
        let emit_cb = emit.clone();
        let err_prefix = lang.pick("Не удалось очистить cookie", "Failed to clear cookies");
        let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
            if let Err(e) = hr {
                emit_cb(CookieEvent::Mutated {
                    notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                    refresh: false,
                });
                return Ok(());
            }
            let mut deleted = 0usize;
            let mut kept = 0usize;
            if let Some(list) = list {
                let mut count = 0u32;
                if unsafe { list.Count(&mut count) }.is_ok() {
                    for i in 0..count {
                        if let Ok(raw) = unsafe { list.GetValueAtIndex(i) }
                            && let Some(parsed) = unsafe { read_cookie(&raw) }
                        {
                            if rules.is_protected(&parsed.domain) {
                                kept += 1;
                            } else if unsafe { cm_cb.DeleteCookie(&raw) }.is_ok() {
                                deleted += 1;
                            }
                        }
                    }
                }
            }
            let msg = match lang {
                Lang::Ru if kept > 0 => format!("Удалено {deleted} cookie (сохранено по правилам: {kept})"),
                Lang::Ru => format!("Удалено {deleted} cookie"),
                Lang::En if kept > 0 => format!("Deleted {deleted} cookies ({kept} kept by rules)"),
                Lang::En => format!("Deleted {deleted} cookies"),
            };
            emit_cb(CookieEvent::Mutated { notice: Ok(msg), refresh: true });
            Ok(())
        }));
        if let Err(e) = unsafe { cm.GetCookies(PCWSTR::null(), &handler) } {
            emit(CookieEvent::Mutated {
                notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                refresh: false,
            });
        }
    }

    pub fn delete_all_cookies(webview: &WebView, lang: Lang, emit: impl Fn(CookieEvent) + Clone + 'static) {
        let cm = match cookie_manager(webview, lang) {
            Ok(c) => c,
            Err(msg) => {
                emit(CookieEvent::Mutated { notice: Err(msg), refresh: false });
                return;
            }
        };
        let notice = match unsafe { cm.DeleteAllCookies() } {
            Ok(()) => Ok(lang.pick("Все cookie удалены", "All cookies deleted").to_string()),
            Err(e) => Err(match lang {
                Lang::Ru => format!("Не удалось удалить все cookie ({:#010x})", e.code().0 as u32),
                Lang::En => format!("Failed to delete all cookies ({:#010x})", e.code().0 as u32),
            }),
        };
        emit(CookieEvent::Mutated { notice, refresh: true });
    }

    pub fn clear_cookies_in_time_range(
        webview: &WebView,
        secs_back: u64,
        ok_msg: String,
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let p2 = match profile2(webview, lang) {
            Ok(p) => p,
            Err(msg) => {
                emit(CookieEvent::Mutated { notice: Err(msg), refresh: false });
                return;
            }
        };
        let now = now_unix_secs() as f64;
        let start = (now - secs_back as f64).max(0.0);
        let end = now + 60.0;
        let err_prefix = lang.pick("Не удалось очистить cookie за период", "Failed to clear cookies for period");
        let emit_cb = emit.clone();
        let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |hr| {
            let notice = match hr {
                Ok(()) => Ok(ok_msg.clone()),
                Err(e) => Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
            };
            emit_cb(CookieEvent::Mutated { notice, refresh: true });
            Ok(())
        }));
        if let Err(e) = unsafe {
            p2.ClearBrowsingDataInTimeRange(COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES, start, end, &handler)
        } {
            emit(CookieEvent::Mutated {
                notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                refresh: false,
            });
        }
    }

    pub fn clear_cookies_and_storage(webview: &WebView, lang: Lang, emit: impl Fn(CookieEvent) + Clone + 'static) {
        let p2 = match profile2(webview, lang) {
            Ok(p) => p,
            Err(msg) => {
                emit(CookieEvent::Mutated { notice: Err(msg), refresh: false });
                return;
            }
        };
        let kinds = COREWEBVIEW2_BROWSING_DATA_KINDS_COOKIES
            | COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_DOM_STORAGE
            | COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE;
        let ok_msg = lang
            .pick("Cookie и хранилище сайтов очищены", "Cookies and site storage cleared")
            .to_string();
        let err_prefix = lang.pick("Не удалось очистить данные сайтов", "Failed to clear site data");
        let emit_cb = emit.clone();
        let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |hr| {
            let notice = match hr {
                Ok(()) => Ok(ok_msg.clone()),
                Err(e) => Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
            };
            emit_cb(CookieEvent::Mutated { notice, refresh: true });
            Ok(())
        }));
        if let Err(e) = unsafe { p2.ClearBrowsingData(kinds, &handler) } {
            emit(CookieEvent::Mutated {
                notice: Err(format!("{err_prefix} ({:#010x})", e.code().0 as u32)),
                refresh: false,
            });
        }
    }

    pub fn purge_blocked_cookies(
        webview: &WebView,
        rules: CookieRules,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        if !rules.has_blocked() {
            return;
        }
        let Ok(cm) = cookie_manager(webview, Lang::Ru) else { return };
        let cm_cb = cm.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(move |_, list| {
            let mut deleted = 0usize;
            if let Some(list) = list {
                let mut count = 0u32;
                if unsafe { list.Count(&mut count) }.is_ok() {
                    for i in 0..count {
                        if let Ok(raw) = unsafe { list.GetValueAtIndex(i) }
                            && let Some(parsed) = unsafe { read_cookie(&raw) }
                            && rules.is_blocked(&parsed.domain)
                            && unsafe { cm_cb.DeleteCookie(&raw) }.is_ok()
                        {
                            deleted += 1;
                        }
                    }
                }
            }
            if deleted > 0 {
                emit(CookieEvent::PurgedBlocked);
            }
            Ok(())
        }));
        let _ = unsafe { cm.GetCookies(PCWSTR::null(), &handler) };
    }

    pub fn cleanup_on_exit(
        webview: &WebView,
        clear_all_unprotected: bool,
        rules: CookieRules,
        done: impl Fn() + 'static,
    ) -> bool {
        if !clear_all_unprotected && !rules.has_exit_cleanup() {
            return false;
        }
        let Ok(cm) = cookie_manager(webview, Lang::Ru) else {
            return false;
        };
        if clear_all_unprotected && !rules.has_protected() {
            let _ = unsafe { cm.DeleteAllCookies() };
            return false;
        }
        let cm_cb = cm.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(move |_, list| {
            if let Some(list) = list {
                let mut count = 0u32;
                if unsafe { list.Count(&mut count) }.is_ok() {
                    for i in 0..count {
                        if let Ok(raw) = unsafe { list.GetValueAtIndex(i) }
                            && let Some(parsed) = unsafe { read_cookie(&raw) }
                        {
                            let drop_it = (clear_all_unprotected && !rules.is_protected(&parsed.domain))
                                || rules.is_clear_on_exit(&parsed.domain)
                                || rules.is_blocked(&parsed.domain);
                            if drop_it {
                                let _ = unsafe { cm_cb.DeleteCookie(&raw) };
                            }
                        }
                    }
                }
            }
            done();
            Ok(())
        }));
        unsafe { cm.GetCookies(PCWSTR::null(), &handler) }.is_ok()
    }

    pub fn delete_all_cookies_sync_if_unrestricted(
        webview: &WebView,
        clear_all_unprotected: bool,
        rules: &CookieRules,
    ) {
        if clear_all_unprotected
            && !rules.has_protected()
            && let Ok(cm) = cookie_manager(webview, Lang::Ru)
        {
            let _ = unsafe { cm.DeleteAllCookies() };
        }
    }

    pub fn import_cookies_batch(
        webview: &WebView,
        incoming: &[CookieItem],
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let cm = match cookie_manager(webview, lang) {
            Ok(c) => c,
            Err(msg) => {
                emit(CookieEvent::Mutated { notice: Err(msg), refresh: false });
                return;
            }
        };
        let mut added = 0usize;
        let mut skipped = 0usize;
        for item in incoming {
            if item.name.trim().is_empty() || normalize_domain(&item.domain).is_empty() {
                skipped += 1;
                continue;
            }
            if unsafe { write_cookie(&cm, item) }.is_ok() {
                added += 1;
            } else {
                skipped += 1;
            }
        }
        let msg = match lang {
            Lang::Ru if skipped > 0 => format!("Импортировано cookie: {added} (пропущено: {skipped})"),
            Lang::Ru => format!("Импортировано cookie: {added}"),
            Lang::En if skipped > 0 => format!("Imported {added} cookies ({skipped} skipped)"),
            Lang::En => format!("Imported {added} cookies"),
        };
        emit(CookieEvent::Mutated { notice: Ok(msg), refresh: true });
    }
}

#[cfg(not(target_os = "windows"))]
mod backend {
    use super::*;

    fn from_wry(c: &cookie::Cookie<'_>) -> CookieItem {
        let same_site = match c.same_site() {
            Some(cookie::SameSite::Strict) => SameSiteKind::Strict,
            Some(cookie::SameSite::None) => SameSiteKind::None,
            _ => SameSiteKind::Lax,
        };
        let expires = c.expires_datetime().map(|dt| dt.unix_timestamp());
        CookieItem {
            name: c.name().to_string(),
            value: c.value().to_string(),
            domain: c.domain().unwrap_or("").to_string(),
            path: c.path().filter(|p| !p.is_empty()).unwrap_or("/").to_string(),
            expires,
            is_secure: c.secure().unwrap_or(false),
            is_http_only: c.http_only().unwrap_or(false),
            same_site,
        }
    }

    fn to_wry(item: &CookieItem) -> cookie::Cookie<'static> {
        let path = if item.path.trim().is_empty() { "/" } else { item.path.trim() };
        let secure = item.is_secure || item.same_site == SameSiteKind::None;
        let ss = match item.same_site {
            SameSiteKind::None => cookie::SameSite::None,
            SameSiteKind::Lax => cookie::SameSite::Lax,
            SameSiteKind::Strict => cookie::SameSite::Strict,
        };
        let mut b = cookie::Cookie::build((item.name.trim().to_string(), item.value.clone()))
            .domain(item.domain.trim().to_string())
            .path(path.to_string())
            .secure(secure)
            .http_only(item.is_http_only)
            .same_site(ss);
        if let Some(exp) = item.expires
            && let Ok(dt) = cookie::time::OffsetDateTime::from_unix_timestamp(exp)
        {
            b = b.expires(dt);
        }
        b.build()
    }

    pub fn apply_tracking_prevention(_webview: &WebView, _level: TrackingPrevention) {
        // WKWebView применяет встроенную защиту Intelligent Tracking Prevention (ITP).
    }

    pub fn fetch_all(webview: &WebView, lang: Lang, emit: impl Fn(CookieEvent) + Clone + 'static) {
        let res = webview
            .cookies()
            .map(|list| list.iter().map(from_wry).collect())
            .map_err(|e| format!("{}: {e}", lang.pick("Не удалось загрузить cookie", "Failed to load cookies")));
        emit(CookieEvent::Loaded(res));
    }

    pub fn save_cookie(
        webview: &WebView,
        old_key: Option<CookieKey>,
        item: CookieItem,
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let ok_msg = if old_key.is_some() {
            lang.pick("Cookie обновлён", "Cookie updated").to_string()
        } else {
            lang.pick("Cookie добавлен", "Cookie added").to_string()
        };
        if let Some(old) = old_key
            && old != item.key()
            && let Ok(list) = webview.cookies()
        {
            for raw in list {
                let parsed = from_wry(&raw);
                if cookie_matches_key(&parsed, &old) {
                    let _ = webview.delete_cookie(&raw);
                }
            }
        }
        let c = to_wry(&item);
        let notice = match webview.set_cookie(&c) {
            Ok(()) => Ok(ok_msg),
            Err(e) => Err(format!("{}: {e}", lang.pick("Не удалось сохранить cookie", "Failed to save cookie"))),
        };
        emit(CookieEvent::Mutated { notice, refresh: true });
    }

    pub fn delete_cookie(webview: &WebView, key: CookieKey, lang: Lang, emit: impl Fn(CookieEvent) + Clone + 'static) {
        let mut deleted = 0usize;
        if let Ok(list) = webview.cookies() {
            for raw in list {
                let parsed = from_wry(&raw);
                if cookie_matches_key(&parsed, &key) && webview.delete_cookie(&raw).is_ok() {
                    deleted += 1;
                }
            }
        }
        let msg = if deleted > 0 {
            match lang {
                Lang::Ru => format!("Cookie «{}» удалён", key.name),
                Lang::En => format!("Deleted cookie \"{}\"", key.name),
            }
        } else {
            lang.pick("Cookie уже был удалён", "Cookie was already removed").to_string()
        };
        emit(CookieEvent::Mutated { notice: Ok(msg), refresh: true });
    }

    pub fn delete_domain_cookies(
        webview: &WebView,
        target_host: String,
        include_parents: bool,
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let host = normalize_domain(&target_host);
        let mut deleted = 0usize;
        if let Ok(list) = webview.cookies() {
            for raw in list {
                let parsed = from_wry(&raw);
                let matches = if include_parents {
                    parsed.matches_host(&host)
                } else {
                    parsed.norm_domain() == host
                };
                if matches && webview.delete_cookie(&raw).is_ok() {
                    deleted += 1;
                }
            }
        }
        let msg = match lang {
            Lang::Ru => format!("Удалено {deleted} cookie для {host}"),
            Lang::En => format!("Deleted {deleted} cookies for {host}"),
        };
        emit(CookieEvent::Mutated { notice: Ok(msg), refresh: true });
    }

    pub fn delete_unprotected_cookies(
        webview: &WebView,
        rules: CookieRules,
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let mut deleted = 0usize;
        let mut kept = 0usize;
        if let Ok(list) = webview.cookies() {
            for raw in list {
                let parsed = from_wry(&raw);
                if rules.is_protected(&parsed.domain) {
                    kept += 1;
                } else if webview.delete_cookie(&raw).is_ok() {
                    deleted += 1;
                }
            }
        }
        let msg = match lang {
            Lang::Ru if kept > 0 => format!("Удалено {deleted} cookie (сохранено по правилам: {kept})"),
            Lang::Ru => format!("Удалено {deleted} cookie"),
            Lang::En if kept > 0 => format!("Deleted {deleted} cookies ({kept} kept by rules)"),
            Lang::En => format!("Deleted {deleted} cookies"),
        };
        emit(CookieEvent::Mutated { notice: Ok(msg), refresh: true });
    }

    pub fn delete_all_cookies(webview: &WebView, lang: Lang, emit: impl Fn(CookieEvent) + Clone + 'static) {
        if let Ok(list) = webview.cookies() {
            for raw in list {
                let _ = webview.delete_cookie(&raw);
            }
        }
        emit(CookieEvent::Mutated {
            notice: Ok(lang.pick("Все cookie удалены", "All cookies deleted").to_string()),
            refresh: true,
        });
    }

    pub fn clear_cookies_in_time_range(
        webview: &WebView,
        _secs_back: u64,
        ok_msg: String,
        _lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        if let Ok(list) = webview.cookies() {
            for raw in list {
                let _ = webview.delete_cookie(&raw);
            }
        }
        emit(CookieEvent::Mutated { notice: Ok(ok_msg), refresh: true });
    }

    pub fn clear_cookies_and_storage(webview: &WebView, lang: Lang, emit: impl Fn(CookieEvent) + Clone + 'static) {
        let notice = match webview.clear_all_browsing_data() {
            Ok(()) => Ok(lang.pick("Cookie и хранилище сайтов очищены", "Cookies and site storage cleared").to_string()),
            Err(e) => Err(format!("{}: {e}", lang.pick("Не удалось очистить данные сайтов", "Failed to clear site data"))),
        };
        emit(CookieEvent::Mutated { notice, refresh: true });
    }

    pub fn purge_blocked_cookies(
        webview: &WebView,
        rules: CookieRules,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        if !rules.has_blocked() {
            return;
        }
        let mut deleted = 0usize;
        if let Ok(list) = webview.cookies() {
            for raw in list {
                let parsed = from_wry(&raw);
                if rules.is_blocked(&parsed.domain) && webview.delete_cookie(&raw).is_ok() {
                    deleted += 1;
                }
            }
        }
        if deleted > 0 {
            emit(CookieEvent::PurgedBlocked);
        }
    }

    pub fn cleanup_on_exit(
        webview: &WebView,
        clear_all_unprotected: bool,
        rules: CookieRules,
        _done: impl Fn() + 'static,
    ) -> bool {
        if !clear_all_unprotected && !rules.has_exit_cleanup() {
            return false;
        }
        if let Ok(list) = webview.cookies() {
            for raw in list {
                let parsed = from_wry(&raw);
                let drop_it = (clear_all_unprotected && !rules.is_protected(&parsed.domain))
                    || rules.is_clear_on_exit(&parsed.domain)
                    || rules.is_blocked(&parsed.domain);
                if drop_it {
                    let _ = webview.delete_cookie(&raw);
                }
            }
        }
        false
    }

    pub fn delete_all_cookies_sync_if_unrestricted(
        webview: &WebView,
        clear_all_unprotected: bool,
        rules: &CookieRules,
    ) {
        if clear_all_unprotected && !rules.has_protected() {
            if let Ok(list) = webview.cookies() {
                for raw in list {
                    let _ = webview.delete_cookie(&raw);
                }
            }
        }
    }

    pub fn import_cookies_batch(
        webview: &WebView,
        incoming: &[CookieItem],
        lang: Lang,
        emit: impl Fn(CookieEvent) + Clone + 'static,
    ) {
        let mut added = 0usize;
        let mut skipped = 0usize;
        for item in incoming {
            if item.name.trim().is_empty() || normalize_domain(&item.domain).is_empty() {
                skipped += 1;
                continue;
            }
            let c = to_wry(item);
            if webview.set_cookie(&c).is_ok() {
                added += 1;
            } else {
                skipped += 1;
            }
        }
        let msg = match lang {
            Lang::Ru if skipped > 0 => format!("Импортировано cookie: {added} (пропущено: {skipped})"),
            Lang::Ru => format!("Импортировано cookie: {added}"),
            Lang::En if skipped > 0 => format!("Imported {added} cookies ({skipped} skipped)"),
            Lang::En => format!("Imported {added} cookies"),
        };
        emit(CookieEvent::Mutated { notice: Ok(msg), refresh: true });
    }
}

pub use backend::{
    apply_tracking_prevention, cleanup_on_exit, clear_cookies_and_storage,
    clear_cookies_in_time_range, delete_all_cookies, delete_all_cookies_sync_if_unrestricted,
    delete_cookie, delete_domain_cookies, delete_unprotected_cookies, fetch_all,
    import_cookies_batch, purge_blocked_cookies, save_cookie,
};

fn cookie_matches_key(c: &CookieItem, key: &CookieKey) -> bool {
    c.name == key.name
        && c.path == key.path
        && (c.domain == key.domain || normalize_domain(&c.domain) == normalize_domain(&key.domain))
}

// ─────────── Экспорт и импорт JSON ───────────

/// Сериализует cookie в стандартный JSON-массив, совместимый с Cookie-Editor / EditThisCookie.
pub fn export_cookies_json(cookies: &[CookieItem]) -> String {
    let mut out = String::from("[\n");
    for (i, c) in cookies.iter().enumerate() {
        out.push_str("  {\n");
        out.push_str("    \"name\": ");
        push_json_str(&mut out, &c.name);
        out.push_str(",\n    \"value\": ");
        push_json_str(&mut out, &c.value);
        out.push_str(",\n    \"domain\": ");
        push_json_str(&mut out, &c.domain);
        out.push_str(",\n    \"path\": ");
        push_json_str(&mut out, &c.path);
        out.push_str(",\n    \"session\": ");
        out.push_str(if c.is_session() { "true" } else { "false" });
        if let Some(exp) = c.expires {
            out.push_str(",\n    \"expirationDate\": ");
            out.push_str(&exp.to_string());
        }
        out.push_str(",\n    \"secure\": ");
        out.push_str(if c.is_secure { "true" } else { "false" });
        out.push_str(",\n    \"httpOnly\": ");
        out.push_str(if c.is_http_only { "true" } else { "false" });
        out.push_str(",\n    \"sameSite\": ");
        push_json_str(&mut out, c.same_site.json_str());
        out.push_str("\n  }");
        if i + 1 < cookies.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("]\n");
    out
}

/// Парсит JSON-файл cookie (поддерживает массив `[...]` и объект `{"cookies": [...]}`).
pub fn import_cookies_json(text: &str, lang: Lang) -> Result<Vec<CookieItem>, String> {
    let clean = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut p = JsonParser::new(clean);
    let root = p.parse_value().ok_or_else(|| {
        lang.pick("Неверный формат JSON-файла cookie", "Invalid cookie JSON file format").to_string()
    })?;
    let arr = match root {
        JsonVal::Array(a) => a,
        JsonVal::Object(map) => match map.into_iter().find(|(k, _)| k == "cookies").map(|(_, v)| v) {
            Some(JsonVal::Array(a)) => a,
            _ => {
                return Err(lang
                    .pick("JSON должен содержать массив cookie", "JSON must contain an array of cookies")
                    .to_string());
            }
        },
        _ => {
            return Err(lang
                .pick("JSON должен содержать массив cookie", "JSON must contain an array of cookies")
                .to_string());
        }
    };

    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let JsonVal::Object(fields) = entry else { continue };
        let mut name = String::new();
        let mut value = String::new();
        let mut domain = String::new();
        let mut path = String::from("/");
        let mut expires: Option<i64> = None;
        let mut explicit_session: Option<bool> = None;
        let mut is_secure = false;
        let mut is_http_only = false;
        let mut same_site = SameSiteKind::Lax;

        for (k, v) in fields {
            match k.as_str() {
                "name" => {
                    if let JsonVal::Str(s) = v {
                        name = s;
                    }
                }
                "value" => {
                    if let JsonVal::Str(s) = v {
                        value = s;
                    }
                }
                "domain" => {
                    if let JsonVal::Str(s) = v {
                        domain = s;
                    }
                }
                "path" => {
                    if let JsonVal::Str(s) = v
                        && !s.is_empty()
                    {
                        path = s;
                    }
                }
                "expirationDate" | "expires" => match v {
                    JsonVal::Num(n) if n.is_finite() && n >= 0.0 => expires = Some(n.round() as i64),
                    JsonVal::Null => expires = None,
                    _ => {}
                },
                "session" => {
                    if let JsonVal::Bool(b) = v {
                        explicit_session = Some(b);
                    }
                }
                "secure" | "is_secure" => {
                    if let JsonVal::Bool(b) = v {
                        is_secure = b;
                    }
                }
                "httpOnly" | "http_only" | "is_http_only" => {
                    if let JsonVal::Bool(b) = v {
                        is_http_only = b;
                    }
                }
                "sameSite" | "same_site" => {
                    if let JsonVal::Str(s) = v {
                        same_site = SameSiteKind::from_json_str(&s);
                    }
                }
                _ => {}
            }
        }
        if explicit_session == Some(true) {
            expires = None;
        }
        if name.trim().is_empty() || normalize_domain(&domain).is_empty() {
            continue;
        }
        if same_site == SameSiteKind::None {
            is_secure = true;
        }
        out.push(CookieItem {
            name,
            value,
            domain,
            path,
            expires,
            is_secure,
            is_http_only,
            same_site,
        });
    }
    Ok(out)
}

pub fn write_export_file(path: &Path, cookies: &[CookieItem], lang: Lang) -> Result<usize, String> {
    let json = export_cookies_json(cookies);
    std::fs::write(path, json).map_err(|e| match lang {
        Lang::Ru => format!("Ошибка записи файла: {e}"),
        Lang::En => format!("Failed to write file: {e}"),
    })?;
    Ok(cookies.len())
}

pub fn read_import_file(path: &Path, lang: Lang) -> Result<Vec<CookieItem>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| match lang {
        Lang::Ru => format!("Не удалось прочитать файл: {e}"),
        Lang::En => format!("Failed to read file: {e}"),
    })?;
    import_cookies_json(&text, lang)
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Array(Vec<JsonVal>),
    Object(Vec<(String, JsonVal)>),
}

struct JsonParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self { b: s.as_bytes(), i: 0 }
    }

    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.b.get(self.i).copied()
    }

    fn parse_value(&mut self) -> Option<JsonVal> {
        match self.peek()? {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(JsonVal::Str),
            b't' => self.expect(b"true").then_some(JsonVal::Bool(true)),
            b'f' => self.expect(b"false").then_some(JsonVal::Bool(false)),
            b'n' => self.expect(b"null").then_some(JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_number().map(JsonVal::Num),
            _ => None,
        }
    }

    fn expect(&mut self, lit: &[u8]) -> bool {
        if self.b[self.i..].starts_with(lit) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_object(&mut self) -> Option<JsonVal> {
        self.i += 1; // '{'
        let mut out = Vec::new();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Some(JsonVal::Object(out));
        }
        loop {
            if self.peek() != Some(b'"') {
                return None;
            }
            let k = self.parse_string()?;
            if self.peek() != Some(b':') {
                return None;
            }
            self.i += 1;
            let v = self.parse_value()?;
            out.push((k, v));
            match self.peek()? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(JsonVal::Object(out));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self) -> Option<JsonVal> {
        self.i += 1; // '['
        let mut out = Vec::new();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Some(JsonVal::Array(out));
        }
        loop {
            let v = self.parse_value()?;
            out.push(v);
            match self.peek()? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(JsonVal::Array(out));
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.b.get(self.i) != Some(&b'"') {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c == b'"' {
                self.i += 1;
                return Some(out);
            }
            if c == b'\\' {
                self.i += 1;
                let esc = *self.b.get(self.i)?;
                self.i += 1;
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
                        let u1 = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1)
                            && self.b[self.i..].starts_with(b"\\u")
                        {
                            self.i += 2;
                            let u2 = self.parse_hex4()?;
                            if (0xDC00..=0xDFFF).contains(&u2) {
                                let cp = 0x10000 + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                                if let Some(ch) = char::from_u32(cp) {
                                    out.push(ch);
                                }
                            }
                        } else if let Some(ch) = char::from_u32(u1 as u32) {
                            out.push(ch);
                        }
                    }
                    _ => return None,
                }
            } else {
                let start = self.i;
                while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                    self.i += 1;
                }
                let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
                out.push_str(s);
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.b.get(self.i..self.i + 4)?;
        let s = std::str::from_utf8(slice).ok()?;
        let v = u16::from_str_radix(s, 16).ok()?;
        self.i += 4;
        Some(v)
    }

    fn parse_number(&mut self) -> Option<f64> {
        let start = self.i;
        if self.b.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        while self.i < self.b.len() && matches!(self.b[self.i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        s.parse::<f64>().ok()
    }
}

// ─────────── Системные диалоги (Windows / macOS) ───────────

#[cfg(target_os = "windows")]
fn wide_z(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn pick_export_file(lang: Lang, default_name: String, done: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    let _ = std::thread::Builder::new().name("cookie-export-dialog".into()).spawn(move || {
        done(pick_export_file_blocking(lang, &default_name));
    });
}

#[cfg(target_os = "windows")]
fn pick_export_file_blocking(lang: Lang, default_name: &str) -> Option<PathBuf> {
    unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_ok();
        let res = (|| -> windows_core::Result<PathBuf> {
            let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dialog.GetOptions()?;
            dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_OVERWRITEPROMPT)?;
            let title = wide_z(lang.pick("Экспорт cookie в JSON", "Export cookies to JSON"));
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            let f_name = wide_z(lang.pick("Файлы JSON (*.json)", "JSON Files (*.json)"));
            let f_spec = wide_z("*.json");
            let filters = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(f_name.as_ptr()),
                pszSpec: PCWSTR(f_spec.as_ptr()),
            }];
            let _ = dialog.SetFileTypes(&filters);
            let ext = wide_z("json");
            let _ = dialog.SetDefaultExtension(PCWSTR(ext.as_ptr()));
            let def = wide_z(default_name);
            let _ = dialog.SetFileName(PCWSTR(def.as_ptr()));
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
fn pick_export_file_blocking(lang: Lang, default_name: &str) -> Option<PathBuf> {
    crate::platform::mac::pick_save_file(
        lang.pick("Экспорт cookie в JSON", "Export cookies to JSON"),
        default_name,
        None,
    )
}

pub fn pick_import_file(lang: Lang, done: impl FnOnce(Option<PathBuf>) + Send + 'static) {
    let _ = std::thread::Builder::new().name("cookie-import-dialog".into()).spawn(move || {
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
            let title = wide_z(lang.pick("Импорт cookie из JSON", "Import cookies from JSON"));
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            let f_name = wide_z(lang.pick("Файлы JSON (*.json)", "JSON Files (*.json)"));
            let f_spec = wide_z("*.json");
            let filters = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(f_name.as_ptr()),
                pszSpec: PCWSTR(f_spec.as_ptr()),
            }];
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
        lang.pick("Импорт cookie из JSON", "Import cookies from JSON"),
        &["json"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_extraction_and_rfc6265_matching() {
        assert_eq!(extract_host("https://www.GitHub.com/org/repo?tab=1"), Some("www.github.com".into()));
        assert_eq!(extract_host("http://localhost:8080/api"), Some("localhost".into()));
        assert_eq!(extract_host("about:blank"), None);
        assert_eq!(extract_host("data:text/html,hi"), None);

        assert_eq!(normalize_domain("  .Example.COM. "), "example.com");
        assert_eq!(normalize_domain("https://sub.example.com:443/path"), "sub.example.com");
        assert_eq!(site_rule_domain("www.youtube.com"), "youtube.com");
        assert_eq!(site_rule_domain("www.localhost"), "www.localhost");
        assert_eq!(site_rule_domain("mail.google.com"), "mail.google.com");

        assert!(cookie_matches_host(".github.com", "github.com"));
        assert!(cookie_matches_host(".github.com", "gist.github.com"));
        assert!(cookie_matches_host("github.com", "github.com"));
        assert!(!cookie_matches_host("notgithub.com", "github.com"));
        assert!(!cookie_matches_host("github.com", "notgithub.com"));
        assert!(!cookie_matches_host("sub.github.com", "github.com"));
    }

    #[test]
    fn rules_parse_roundtrip_and_specificity() {
        let ini = "\
            # comment\n\
            .Example.com = protect\n\
            ads.example.com = block\n\
            tracker.net = clear_on_exit\n\
            invalid = nope\n";
        let rules = CookieRules::parse(ini);
        assert_eq!(rules.entries.len(), 3);
        assert_eq!(rules.policy_for_domain("example.com"), Some(CookiePolicy::Protect));
        assert_eq!(rules.policy_for_domain("www.example.com"), Some(CookiePolicy::Protect));
        // Более специфичный поддомен перекрывает правило родителя
        assert_eq!(rules.policy_for_domain("ads.example.com"), Some(CookiePolicy::Block));
        assert_eq!(rules.policy_for_domain("sub.ads.example.com"), Some(CookiePolicy::Block));
        assert_eq!(rules.policy_for_domain("tracker.net"), Some(CookiePolicy::ClearOnExit));
        assert_eq!(rules.policy_for_domain("otherexample.com"), None);

        let rt = CookieRules::parse(&rules.serialize());
        assert_eq!(rt.entries, rules.entries);
    }

    #[test]
    fn json_export_and_import_roundtrip_and_extension_compat() {
        let items = vec![
            CookieItem {
                name: "sid".into(),
                value: "a\"b\\c\n😀".into(),
                domain: ".example.com".into(),
                path: "/".into(),
                expires: Some(1_893_456_000),
                is_secure: true,
                is_http_only: true,
                same_site: SameSiteKind::Strict,
            },
            CookieItem {
                name: "theme".into(),
                value: "dark".into(),
                domain: "violet.app".into(),
                path: "/ui".into(),
                expires: None,
                is_secure: false,
                is_http_only: false,
                same_site: SameSiteKind::Lax,
            },
        ];
        let json = export_cookies_json(&items);
        let parsed = import_cookies_json(&json, Lang::Ru).expect("roundtrip");
        assert_eq!(parsed, items);

        // Совместимость с форматом Cookie-Editor / EditThisCookie и объектной обёрткой
        let ext_json = r#"{
            "cookies": [
                {
                    "name": "token",
                    "value": "xyz",
                    "domain": ".site.org",
                    "path": "/",
                    "expirationDate": 1800000000.75,
                    "httpOnly": true,
                    "secure": false,
                    "sameSite": "no_restriction"
                }
            ]
        }"#;
        let ext = import_cookies_json(ext_json, Lang::En).expect("ext parse");
        assert_eq!(ext.len(), 1);
        assert_eq!(ext[0].expires, Some(1_800_000_001));
        assert_eq!(ext[0].same_site, SameSiteKind::None);
        // SameSite=None автоматически включает Secure
        assert!(ext[0].is_secure);
    }

    #[test]
    fn format_date_and_stats_work() {
        assert_eq!(format_unix_date(1_767_225_600, Lang::En), "2026-01-01");
        assert_eq!(format_unix_date(1_767_225_600, Lang::Ru), "01.01.2026");

        let mut store = CookieStore {
            items: Vec::new(),
            rules: CookieRules::parse("github.com = protect\n"),
            loading: false,
            busy: false,
            busy_label: None,
            unsupported: None,
            notice: None,
        };
        store.apply_loaded(vec![
            CookieItem {
                name: "a".into(),
                value: "1".into(),
                domain: ".github.com".into(),
                path: "/".into(),
                expires: None,
                is_secure: true,
                is_http_only: false,
                same_site: SameSiteKind::Lax,
            },
            CookieItem {
                name: "b".into(),
                value: "2".into(),
                domain: "example.com".into(),
                path: "/".into(),
                expires: Some(2_000_000_000),
                is_secure: false,
                is_http_only: false,
                same_site: SameSiteKind::Lax,
            },
        ]);
        let st = store.stats();
        assert_eq!(st.total_cookies, 2);
        assert_eq!(st.total_sites, 2);
        assert_eq!(st.session_cookies, 1);
        assert_eq!(st.protected_cookies, 1);
        assert_eq!(store.for_url("https://gist.github.com/test").len(), 1);
    }
}
