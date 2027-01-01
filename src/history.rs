//! История посещений и недавно закрытые вкладки Violet.
//!
//! Хранится в `%LOCALAPPDATA%\Violet\history.tsv` в простом строчном формате
//! (`<unix_secs>\t<url>\t<title>`, свежие записи сверху).
//! При очистке за период или полной очистке также синхронно очищает встроенную
//! историю профиля WebView2 (`ICoreWebView2Profile2::ClearBrowsingData*`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use webview2_com::ClearBrowsingDataCompletedHandler;
#[cfg(target_os = "windows")]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY, ICoreWebView2_13, ICoreWebView2Profile2,
};
#[cfg(target_os = "windows")]
use windows_core::Interface;
use wry::WebView;
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

use crate::browser;
use crate::i18n::{self, Lang};
use crate::panel::norm;
use crate::settings::HistoryDisplayScope;

/// Максимум записей, сохраняемых в истории (хватает на месяцы, файл остаётся быстрым и компактным).
pub const MAX_HISTORY_ENTRIES: usize = 5_000;
/// Максимум недавно закрытых вкладок за сеанс (для раздела «Закрытые» и `Ctrl + Shift + T`).
pub const MAX_CLOSED_TABS: usize = 30;
/// Окно дедупликации повторного посещения того же URL подряд (секунды).
const DEDUP_WINDOW_SECS: i64 = 60;
/// Задержка автосохранения на диск после автоматической записи посещения / смены заголовка.
pub const AUTO_SAVE_DEBOUNCE: Duration = Duration::from_secs(2);

/// Запись об одном посещении страницы.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HistoryEntry {
    pub id: u64,
    pub url: String,
    pub title: String,
    /// Время посещения (Unix timestamp, секунды UTC).
    pub visited_at: i64,
}

impl HistoryEntry {
    /// Заголовок для отображения: если реального заголовка ещё нет — аккуратный адрес.
    pub fn display_title(&self) -> &str {
        let t = self.title.trim();
        if t.is_empty() {
            browser::display_url(&self.url)
        } else {
            t
        }
    }

    /// Короткий ключ сайта/домена (без `www.`, в нижнем регистре).
    pub fn site_key(&self) -> String {
        site_key_for_url(&self.url)
    }

    /// Стабильный 24-битный ключ для анимаций UI.
    pub fn anim_key(&self) -> u64 {
        self.id & 0xFF_FFFF
    }
}

/// Вкладка, закрытая пользователем в текущем сеансе.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClosedTab {
    pub id: u64,
    pub url: String,
    pub title: String,
    pub closed_at: i64,
    /// Исходный `Tab::id` закрытой вкладки для точного возврата между теми же вкладками
    /// через `Browser::tab_order` (0 — если позиция неизвестна).
    pub tab_id: u64,
    /// Индекс среди открытых вкладок в момент закрытия (запасная позиция, если след не найден).
    pub tab_index: Option<usize>,
}

impl ClosedTab {
    pub fn display_title(&self) -> &str {
        let t = self.title.trim();
        if t.is_empty() {
            browser::display_url(&self.url)
        } else {
            t
        }
    }

    pub fn anim_key(&self) -> u64 {
        self.id & 0xFF_FFFF
    }
}

/// Агрегированная группа посещений для одного сайта (раздел «По сайтам»).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SiteGroup {
    /// Нормализованный домен (`github.com`) или `"file"` для локальных файлов.
    pub domain: String,
    pub visit_count: usize,
    pub last_visited: i64,
    pub sample_title: String,
    pub sample_url: String,
}

impl SiteGroup {
    pub fn display_name(&self, lang: Lang) -> &str {
        if self.domain == "file" {
            lang.pick("Локальные файлы", "Local files")
        } else {
            &self.domain
        }
    }

    pub fn anim_key(&self) -> u64 {
        fnv1a_24(self.domain.as_bytes())
    }
}

/// Диапазон очистки истории.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClearRange {
    LastHour,
    Last24Hours,
    Last7Days,
    Last30Days,
    AllTime,
}

impl ClearRange {
    pub const fn secs(self) -> Option<i64> {
        match self {
            ClearRange::LastHour => Some(3_600),
            ClearRange::Last24Hours => Some(86_400),
            ClearRange::Last7Days => Some(7 * 86_400),
            ClearRange::Last30Days => Some(30 * 86_400),
            ClearRange::AllTime => None,
        }
    }

    pub const fn title(self, lang: Lang) -> &'static str {
        match self {
            ClearRange::LastHour => lang.pick("За последний час", "Last hour"),
            ClearRange::Last24Hours => lang.pick("За последние 24 часа", "Last 24 hours"),
            ClearRange::Last7Days => lang.pick("За последние 7 дней", "Last 7 days"),
            ClearRange::Last30Days => lang.pick("За последние 30 дней", "Last 30 days"),
            ClearRange::AllTime => lang.pick("Вся история", "All history"),
        }
    }

    pub const fn subtitle(self, lang: Lang) -> &'static str {
        match self {
            ClearRange::LastHour => lang.pick("Посещения за последние 60 минут", "Visits from the last 60 minutes"),
            ClearRange::Last24Hours => lang.pick("Посещения за прошедшие сутки", "Visits from the past day"),
            ClearRange::Last7Days => lang.pick("Посещения за последнюю неделю", "Visits from the past week"),
            ClearRange::Last30Days => lang.pick("Посещения за последний месяц", "Visits from the past month"),
            ClearRange::AllTime => {
                lang.pick("Удалить все записи, закрытые вкладки и историю движка", "Erase all visits, closed tabs, and engine history")
            }
        }
    }
}

/// Сводная статистика для карточки в разделе «Очистка».
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct HistoryStats {
    pub total_visits: usize,
    pub unique_sites: usize,
    pub today_visits: usize,
    pub oldest_ts: Option<i64>,
}

/// Дата и время в локальной временной зоне (для заголовков дней и меток `ЧЧ:ММ`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LocalDateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

impl LocalDateTime {
    pub const fn date_key(self) -> (i32, u32, u32) {
        (self.year, self.month, self.day)
    }

    pub fn days_since_epoch(self) -> i64 {
        days_from_civil(self.year as i64, self.month, self.day)
    }

    pub fn format_hm(self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }
}

/// Состояние истории браузера в памяти + синхронизация с `history.tsv` и `history_exclusions.ini`.
pub struct HistoryStore {
    /// Записи посещений, отсортированы от самых свежих к старым (`entries[0]` — последняя).
    pub entries: Vec<HistoryEntry>,
    /// Недавно закрытые вкладки текущего сеанса (`closed_tabs[0]` — последняя закрытая).
    pub closed_tabs: Vec<ClosedTab>,
    /// Домены, для которых история и закрытые вкладки не сохраняются (включая поддомены).
    pub exclusions: Vec<String>,
    /// Последняя записанная пара `(entry_id, url)` для каждой открытой вкладки (для склейки и обновления заголовка).
    tab_last_visit: HashMap<u64, (u64, String)>,
    next_id: u64,
    next_closed_id: u64,
    dirty_since: Option<Instant>,
    /// Писать ли изменения на диск (`false` в изолированных тестах `HistoryStore::empty()`).
    persist: bool,
    /// Временная плашка уведомления `(текст, ошибка?)` в окне истории.
    pub notice: Option<(String, bool)>,
}

impl HistoryStore {
    /// Создаёт пустое хранилище без чтения и записи диска (удобно для тестов).
    pub fn empty() -> Self {
        Self {
            entries: Vec::new(),
            closed_tabs: Vec::new(),
            exclusions: Vec::new(),
            tab_last_visit: HashMap::new(),
            next_id: 1,
            next_closed_id: 1,
            dirty_since: None,
            persist: false,
            notice: None,
        }
    }

    /// Загружает историю и список исключений из `%LOCALAPPDATA%\Violet\`.
    pub fn load() -> Self {
        let mut store = match storage_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            Some(text) => Self::from_tsv(&text),
            None => Self::empty(),
        };
        store.persist = true;
        if let Some(text) = exclusions_path().and_then(|p| std::fs::read_to_string(p).ok()) {
            store.exclusions = parse_exclusions(&text);
        }
        store
    }

    /// Восстанавливает хранилище из текста формата `history.tsv`.
    pub fn from_tsv(text: &str) -> Self {
        let mut store = Self::empty();
        let mut parsed: Vec<(i64, String, String)> = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut parts = line.splitn(3, '\t');
            let Some(ts_s) = parts.next() else { continue };
            let Some(url_s) = parts.next() else { continue };
            let title_s = parts.next().unwrap_or("");
            let Ok(ts) = ts_s.trim().parse::<i64>() else { continue };
            let url = url_s.trim();
            if !is_recordable_url(url) {
                continue;
            }
            parsed.push((ts, url.to_string(), clean_field(title_s)));
        }
        // Новые сверху; при равной секунде сохраняем порядок из файла
        parsed.sort_by(|a, b| b.0.cmp(&a.0));
        parsed.truncate(MAX_HISTORY_ENTRIES);
        store.entries = parsed
            .into_iter()
            .map(|(visited_at, url, title)| {
                let id = store.alloc_id();
                HistoryEntry { id, url, title, visited_at }
            })
            .collect();
        store
    }

    /// Сериализует историю в текст формата `history.tsv`.
    pub fn to_tsv(&self) -> String {
        let mut out = String::with_capacity(self.entries.len() * 80 + 32);
        out.push_str("# История Violet v1\n");
        for e in &self.entries {
            out.push_str(&e.visited_at.to_string());
            out.push('\t');
            out.push_str(&clean_field(&e.url));
            out.push('\t');
            out.push_str(&clean_field(&e.title));
            out.push('\n');
        }
        out
    }

    /// Сохраняет историю на диск немедленно.
    pub fn save_now(&mut self) {
        self.dirty_since = None;
        if !self.persist {
            return;
        }
        let Some(p) = storage_path() else { return };
        let _ = write_file_atomic(&p, &self.to_tsv());
    }

    /// Если есть несохранённые изменения — немедленно записывает на диск.
    pub fn flush_if_dirty(&mut self) {
        if self.dirty_since.is_some() {
            self.save_now();
        }
    }

    /// Вызывается из цикла событий: сбрасывает отложенную запись после паузы дебаунса.
    pub fn check_auto_save(&mut self) {
        if let Some(since) = self.dirty_since
            && since.elapsed() >= AUTO_SAVE_DEBOUNCE
        {
            self.save_now();
        }
    }

    /// Ближайший момент, когда нужно проснуться ради отложенного сохранения.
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

    fn alloc_closed_id(&mut self) -> u64 {
        let id = self.next_closed_id;
        self.next_closed_id = self.next_closed_id.wrapping_add(1).max(1);
        id
    }

    pub fn set_notice(&mut self, msg: impl Into<String>, is_err: bool) {
        self.notice = Some((msg.into(), is_err));
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// Записывает посещение страницы во вкладке `tab_id` (используя текущее время).
    /// Возвращает `true`, если создана новая запись, и `false`, если запись проигнорирована или склеена.
    pub fn record_visit(&mut self, tab_id: u64, url: &str, title: Option<&str>) -> bool {
        self.record_visit_at(tab_id, url, title, now_unix_secs())
    }

    /// Детерминированный вариант `record_visit` с явной временной меткой (удобно для тестов).
    pub fn record_visit_at(&mut self, tab_id: u64, url: &str, title: Option<&str>, now: i64) -> bool {
        let url = url.trim();
        if !is_recordable_url(url) {
            return false;
        }
        if self.is_url_excluded(url) {
            self.tab_last_visit.remove(&tab_id);
            return false;
        }
        let clean_title = title.map(clean_field).filter(|t| !is_placeholder_title(t)).unwrap_or_default();

        // Переход по обычному якорю `#section` внутри той же страницы не плодит дубль
        if let Some((last_id, last_url)) = self.tab_last_visit.get(&tab_id).cloned() {
            if last_url == url {
                if let Some(pos) = self.entries.iter().position(|e| e.id == last_id) {
                    let is_recent = pos == 0 || (now - self.entries[pos].visited_at).abs() <= DEDUP_WINDOW_SECS;
                    if is_recent {
                        let mut changed = false;
                        if !clean_title.is_empty() && self.entries[pos].title != clean_title {
                            self.entries[pos].title = clean_title;
                            changed = true;
                        }
                        if now > self.entries[pos].visited_at {
                            self.entries[pos].visited_at = now;
                            changed = true;
                        }
                        if pos != 0 {
                            let item = self.entries.remove(pos);
                            self.entries.insert(0, item);
                            changed = true;
                        }
                        if changed {
                            self.mark_dirty();
                        }
                        return false;
                    }
                }
            } else if is_same_document_hash_change(&last_url, url) {
                return false;
            }
        }

        // Защита от быстрого дубля того же URL подряд (например, при редиректе или повторном открытии)
        if let Some(top) = self.entries.first_mut()
            && top.url == url
            && (now - top.visited_at).abs() <= DEDUP_WINDOW_SECS
        {
            let mut changed = false;
            if !clean_title.is_empty() && top.title != clean_title {
                top.title = clean_title;
                changed = true;
            }
            if now > top.visited_at {
                top.visited_at = now;
                changed = true;
            }
            let top_id = top.id;
            self.tab_last_visit.insert(tab_id, (top_id, url.to_string()));
            if changed {
                self.mark_dirty();
            }
            return false;
        }

        let id = self.alloc_id();
        self.entries.insert(0, HistoryEntry { id, url: url.to_string(), title: clean_title, visited_at: now });
        if self.entries.len() > MAX_HISTORY_ENTRIES {
            self.entries.truncate(MAX_HISTORY_ENTRIES);
        }
        self.tab_last_visit.insert(tab_id, (id, url.to_string()));
        self.mark_dirty();
        true
    }

    /// Обновляет заголовок последнего посещения во вкладке `tab_id`, когда приходит `document.title`.
    pub fn update_tab_title(&mut self, tab_id: u64, current_url: &str, title: &str) -> bool {
        let clean = clean_field(title);
        if is_placeholder_title(&clean) || !is_recordable_url(current_url) || self.is_url_excluded(current_url) {
            return false;
        }
        let Some((last_id, last_url)) = self.tab_last_visit.get(&tab_id) else {
            return false;
        };
        if last_url != current_url && !is_same_document_hash_change(last_url, current_url) {
            return false;
        }
        let target_id = *last_id;
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == target_id)
            && entry.title != clean
        {
            entry.title = clean;
            self.mark_dirty();
            return true;
        }
        false
    }

    /// Забывает привязку вкладки при её закрытии или переходе на «Главную».
    pub fn forget_tab(&mut self, tab_id: u64) {
        self.tab_last_visit.remove(&tab_id);
    }

    /// Добавляет закрытую вкладку в список «Недавно закрытые» (для UI и `Ctrl + Shift + T`).
    /// Сохраняет исходный `tab_id` и индекс `tab_index`, чтобы вернуть вкладку между теми же вкладками.
    /// Возвращает `true`, если вкладка добавлена в список.
    pub fn record_closed_tab(&mut self, url: &str, title: &str, tab_id: u64, tab_index: usize) -> bool {
        self.record_closed_tab_with_pos_at(url, title, tab_id, Some(tab_index), now_unix_secs())
    }

    #[cfg(test)]
    pub fn record_closed_tab_at(&mut self, url: &str, title: &str, now: i64) -> bool {
        self.record_closed_tab_with_pos_at(url, title, 0, None, now)
    }

    pub fn record_closed_tab_with_pos_at(
        &mut self,
        url: &str,
        title: &str,
        tab_id: u64,
        tab_index: Option<usize>,
        now: i64,
    ) -> bool {
        let url = url.trim();
        if !is_recordable_url(url) || self.is_url_excluded(url) {
            return false;
        }
        let clean_title = {
            let t = clean_field(title);
            if is_placeholder_title(&t) { String::new() } else { t }
        };
        let id = self.alloc_closed_id();
        self.closed_tabs.insert(
            0,
            ClosedTab {
                id,
                url: url.to_string(),
                title: clean_title,
                closed_at: now,
                tab_id,
                tab_index,
            },
        );
        if self.closed_tabs.len() > MAX_CLOSED_TABS {
            self.closed_tabs.truncate(MAX_CLOSED_TABS);
        }
        true
    }

    /// Извлекает последнюю закрытую вкладку (`Ctrl + Shift + T`).
    pub fn pop_closed_tab(&mut self) -> Option<ClosedTab> {
        if self.closed_tabs.is_empty() {
            None
        } else {
            Some(self.closed_tabs.remove(0))
        }
    }

    /// Извлекает конкретную закрытую вкладку по её `id`.
    pub fn take_closed_tab(&mut self, id: u64) -> Option<ClosedTab> {
        let pos = self.closed_tabs.iter().position(|c| c.id == id)?;
        Some(self.closed_tabs.remove(pos))
    }

    pub fn clear_closed_tabs(&mut self) -> usize {
        let n = self.closed_tabs.len();
        self.closed_tabs.clear();
        n
    }

    /// Удаляет одну запись истории по `id`. Возвращает `true`, если запись существовала.
    pub fn delete_entry(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() != before {
            self.tab_last_visit.retain(|_, (eid, _)| *eid != id);
            self.save_now();
            true
        } else {
            false
        }
    }

    /// Удаляет все записи истории для указанного сайта (`SiteGroup::domain`).
    pub fn delete_domain(&mut self, domain: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| e.site_key() != domain);
        let removed = before - self.entries.len();
        if removed > 0 {
            self.tab_last_visit.retain(|_, (_, url)| site_key_for_url(url) != domain);
            self.save_now();
        }
        removed
    }

    /// Очищает историю за выбранный период. Возвращает количество удалённых записей.
    pub fn clear_range(&mut self, range: ClearRange) -> usize {
        self.clear_range_at(range, now_unix_secs())
    }

    pub fn clear_range_at(&mut self, range: ClearRange, now: i64) -> usize {
        let removed = match range.secs() {
            None => {
                let n = self.entries.len();
                self.entries.clear();
                self.closed_tabs.clear();
                self.tab_last_visit.clear();
                n
            }
            Some(secs) => {
                let cutoff = now.saturating_sub(secs);
                let before = self.entries.len();
                self.entries.retain(|e| e.visited_at < cutoff);
                self.closed_tabs.retain(|c| c.closed_at < cutoff);
                let alive: HashSet<u64> = self.entries.iter().map(|e| e.id).collect();
                self.tab_last_visit.retain(|_, (eid, _)| alive.contains(eid));
                before - self.entries.len()
            }
        };
        if removed > 0 || range == ClearRange::AllTime {
            if self.entries.is_empty() {
                self.remove_storage_file();
            } else {
                self.save_now();
            }
        }
        removed
    }

    /// Полная очистка истории (включая файл на диске, например при выходе).
    pub fn clear_all(&mut self) -> usize {
        let n = self.entries.len();
        self.entries.clear();
        self.closed_tabs.clear();
        self.tab_last_visit.clear();
        self.remove_storage_file();
        n
    }

    fn remove_storage_file(&mut self) {
        self.dirty_since = None;
        if !self.persist {
            return;
        }
        if let Some(p) = storage_path() {
            let _ = std::fs::remove_file(p);
        }
    }

    /// Проверяет, попадает ли URL под правило исключения (точное совпадение или поддомен).
    pub fn is_url_excluded(&self, url: &str) -> bool {
        if self.exclusions.is_empty() {
            return false;
        }
        let key = site_key_for_url(url);
        if key.is_empty() || key == "file" {
            return false;
        }
        self.is_domain_excluded(&key)
    }

    /// Проверяет, исключён ли домен (напрямую или через родительский домен).
    pub fn is_domain_excluded(&self, domain: &str) -> bool {
        let dom = domain.trim().trim_start_matches('.').to_ascii_lowercase();
        let dom = dom.strip_prefix("www.").unwrap_or(&dom);
        if dom.is_empty() || dom == "file" {
            return false;
        }
        self.exclusions.iter().any(|rule| domain_matches_rule(dom, rule))
    }

    /// Возвращает правило-исключение, покрывающее `domain` (точное или родительский домен).
    pub fn matching_exclusion(&self, domain: &str) -> Option<&str> {
        let dom = domain.trim().trim_start_matches('.').to_ascii_lowercase();
        let dom = dom.strip_prefix("www.").unwrap_or(&dom);
        self.exclusions.iter().find(|r| domain_matches_rule(dom, r)).map(String::as_str)
    }

    /// Сколько уже сохранённых записей истории относится к домену `rule` (включая поддомены).
    pub fn count_entries_matching_rule(&self, rule: &str) -> usize {
        self.entries
            .iter()
            .filter(|e| domain_matches_rule(&e.site_key(), rule))
            .count()
    }

    /// Добавляет сайт в список исключений (с необязательной очисткой уже существующих записей).
    /// Возвращает `Ok((домен, добавлен_впервые?, удалено_старых_записей))` или `Err(())`, если домен некорректен.
    pub fn add_exclusion(&mut self, input: &str, purge_existing: bool) -> Result<(String, bool, usize), ()> {
        let dom = normalize_exclusion_domain(input).ok_or(())?;
        let added = if self.exclusions.iter().any(|r| r == &dom) {
            false
        } else {
            self.exclusions.push(dom.clone());
            self.exclusions.sort();
            self.save_exclusions();
            true
        };
        self.tab_last_visit.retain(|_, (_, url)| !domain_matches_rule(&site_key_for_url(url), &dom));
        let removed = if purge_existing {
            self.purge_matching_rule(&dom)
        } else {
            0
        };
        Ok((dom, added, removed))
    }

    /// Удаляет домен из списка исключений. Возвращает `true`, если правило было в списке.
    pub fn remove_exclusion(&mut self, domain: &str) -> bool {
        let before = self.exclusions.len();
        self.exclusions.retain(|r| r != domain);
        if self.exclusions.len() != before {
            self.save_exclusions();
            true
        } else {
            false
        }
    }

    /// Удаляет все существующие записи истории и закрытые вкладки, попадающие под правило `rule` (включая поддомены).
    pub fn purge_matching_rule(&mut self, rule: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| !domain_matches_rule(&e.site_key(), rule));
        self.closed_tabs.retain(|c| !domain_matches_rule(&site_key_for_url(&c.url), rule));
        self.tab_last_visit.retain(|_, (_, url)| !domain_matches_rule(&site_key_for_url(url), rule));
        let removed = before - self.entries.len();
        if removed > 0 {
            if self.entries.is_empty() {
                self.remove_storage_file();
            } else {
                self.save_now();
            }
        }
        removed
    }

    fn save_exclusions(&self) {
        if !self.persist {
            return;
        }
        let Some(p) = exclusions_path() else { return };
        if self.exclusions.is_empty() {
            let _ = std::fs::remove_file(p);
            return;
        }
        let _ = write_file_atomic(&p, &format_exclusions(&self.exclusions));
    }

    /// Возвращает сайты, сгруппированные по нормализованному домену, отсортированные по последнему визиту.
    pub fn site_groups(&self) -> Vec<SiteGroup> {
        let mut by_dom: HashMap<String, SiteGroup> = HashMap::new();
        for e in &self.entries {
            let dom = e.site_key();
            by_dom
                .entry(dom.clone())
                .and_modify(|g| {
                    g.visit_count += 1;
                    if e.visited_at > g.last_visited {
                        g.last_visited = e.visited_at;
                        g.sample_title = e.display_title().to_string();
                        g.sample_url = e.url.clone();
                    }
                })
                .or_insert_with(|| SiteGroup {
                    domain: dom,
                    visit_count: 1,
                    last_visited: e.visited_at,
                    sample_title: e.display_title().to_string(),
                    sample_url: e.url.clone(),
                });
        }
        let mut list: Vec<SiteGroup> = by_dom.into_values().collect();
        list.sort_by(|a, b| {
            b.last_visited
                .cmp(&a.last_visited)
                .then_with(|| b.visit_count.cmp(&a.visit_count))
                .then_with(|| a.domain.cmp(&b.domain))
        });
        list
    }

    /// Индексы записей для ленты «Вся история» с учётом настроек отображения:
    /// «Все / Только сегодняшние» (проверяет реальную локальную дату каждой записи по `visited_at`,
    /// чтобы после закрытия и повторного открытия браузера сегодняшняя история не слетала)
    /// и лимита количества последних записей (`0` = без ограничения).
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
                HistoryDisplayScope::TodayOnly => is_today(e.visited_at),
            })
            .map(|(i, _)| i)
            .collect();
        if limit > 0 {
            out.truncate(limit as usize);
        }
        out
    }

    /// Индексы записей для конкретного сайта (`SiteGroup::domain`).
    pub fn entries_for_domain(&self, domain: &str) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.site_key() == domain)
            .map(|(i, _)| i)
            .collect()
    }

    /// Живой поиск по заголовку, адресу и домену (без регистра, `ё = е`, все слова должны совпасть).
    pub fn search_indices(&self, query: &str) -> Vec<usize> {
        let words: Vec<String> = norm(query).split_whitespace().map(String::from).collect();
        if words.is_empty() {
            return (0..self.entries.len()).collect();
        }
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let hay = norm(&format!("{} {} {}", e.title, e.url, e.site_key()));
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Статистика для раздела «Очистка».
    pub fn stats(&self, now: i64) -> HistoryStats {
        let today = unix_to_local_datetime(now).date_key();
        let mut sites: HashSet<String> = HashSet::new();
        let mut today_visits = 0usize;
        let mut oldest_ts: Option<i64> = None;
        for e in &self.entries {
            sites.insert(e.site_key());
            if unix_to_local_datetime(e.visited_at).date_key() == today {
                today_visits += 1;
            }
            oldest_ts = Some(oldest_ts.map_or(e.visited_at, |o| o.min(e.visited_at)));
        }
        HistoryStats {
            total_visits: self.entries.len(),
            unique_sites: sites.len(),
            today_visits,
            oldest_ts,
        }
    }
}

// ─────────── URL, очистка строк и время ───────────

/// Пригоден ли URL для сохранения в историю (только веб-страницы и локальные файлы).
pub fn is_recordable_url(url: &str) -> bool {
    let u = url.trim();
    if u.is_empty() || browser::is_home(u) {
        return false;
    }
    let lower = u.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("file://")
}

/// Является ли заголовок служебной заглушкой (не затираем им адрес и не записываем как реальный заголовок).
fn is_placeholder_title(title: &str) -> bool {
    let t = title.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    Lang::ALL.iter().any(|&l| t == i18n::tab_loading(l) || t == i18n::tab_home(l))
}

/// Проверяет, отличаются ли два URL только обычным якорем `#anchor` (не SPA-маршрутом `#/...` / `#!...`).
fn is_same_document_hash_change(prev: &str, next: &str) -> bool {
    let (p_base, p_frag) = prev.split_once('#').unwrap_or((prev, ""));
    let (n_base, n_frag) = next.split_once('#').unwrap_or((next, ""));
    if p_base != n_base {
        return false;
    }
    let spa_frag = |f: &str| f.starts_with('/') || f.starts_with('!');
    !spa_frag(p_frag) && !spa_frag(n_frag)
}

/// Нормализует ввод пользователя (домен или полный URL) для списка исключений истории.
/// Возвращает `None` для пустой, локальной (`file://`, `about:`) или некорректной строки.
pub fn normalize_exclusion_domain(input: &str) -> Option<String> {
    let raw = input.trim();
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        return None;
    }
    let lower_raw = raw.to_ascii_lowercase();
    if lower_raw.starts_with("file:") || lower_raw.starts_with("about:") || lower_raw.starts_with("data:") {
        return None;
    }
    let rest = raw.split_once("://").map(|(_, r)| r).unwrap_or(raw);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(after) = host_port.strip_prefix('[') {
        after.split(']').next().unwrap_or(after)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let low = host.trim().trim_matches('.').to_ascii_lowercase();
    let dom = low.strip_prefix("www.").unwrap_or(&low);
    if dom.is_empty() || dom.contains("..") || dom.starts_with('-') || dom.ends_with('-') {
        return None;
    }
    if !dom.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return None;
    }
    if !dom.contains('.') && dom != "localhost" {
        return None;
    }
    Some(dom.to_string())
}

/// Проверяет, подпадает ли хост `host` под правило-исключение `rule` (точное совпадение или поддомен).
pub fn domain_matches_rule(host: &str, rule: &str) -> bool {
    if host.is_empty() || rule.is_empty() {
        return false;
    }
    if host == rule {
        return true;
    }
    host.len() > rule.len()
        && host.ends_with(rule)
        && host.as_bytes()[host.len() - rule.len() - 1] == b'.'
}

pub fn parse_exclusions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(dom) = normalize_exclusion_domain(trimmed)
            && !out.contains(&dom)
        {
            out.push(dom);
        }
    }
    out.sort();
    out
}

pub fn format_exclusions(exclusions: &[String]) -> String {
    let mut out = String::from("# Исключения истории Violet (история и закрытые вкладки не сохраняются)\n");
    for d in exclusions {
        out.push_str(d);
        out.push('\n');
    }
    out
}

/// Ключ сайта для группировки: хост в нижнем регистре без `www.`, либо `"file"` для `file://`.
pub fn site_key_for_url(url: &str) -> String {
    let u = url.trim();
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("file://") {
        return "file".to_string();
    }
    let rest = u
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(u);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(after) = host_port.strip_prefix('[') {
        after.split(']').next().unwrap_or(after)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let low = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let stripped = low.strip_prefix("www.").unwrap_or(&low);
    if stripped.is_empty() {
        low
    } else {
        stripped.to_string()
    }
}

fn clean_field(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() || c == '\t' { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn storage_path() -> Option<PathBuf> {
    crate::platform::data_file("history.tsv")
}

fn exclusions_path() -> Option<PathBuf> {
    crate::platform::data_file("history_exclusions.ini")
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

fn fnv1a_24(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    (h ^ (h >> 24) ^ (h >> 48)) & 0xFF_FFFF
}

// ─────────── Локальная дата и форматирование ───────────

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[cfg(windows)]
unsafe extern "system" {
    fn SystemTimeToTzSpecificLocalTime(
        time_zone: *const std::ffi::c_void,
        universal_time: *const WinSystemTime,
        local_time: *mut WinSystemTime,
    ) -> i32;
}

/// Переводит Unix-время (секунды UTC) в локальную дату и время с учётом системного часового пояса.
pub fn unix_to_local_datetime(unix_secs: i64) -> LocalDateTime {
    let utc = unix_to_datetime_with_offset(unix_secs, 0);
    #[cfg(windows)]
    {
        if (1601..=9999).contains(&utc.year) {
            let st_utc = WinSystemTime {
                year: utc.year as u16,
                month: utc.month as u16,
                day_of_week: 0,
                day: utc.day as u16,
                hour: utc.hour as u16,
                minute: utc.minute as u16,
                second: (unix_secs.rem_euclid(60)) as u16,
                milliseconds: 0,
            };
            let mut st_local = WinSystemTime::default();
            let ok = unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &st_utc, &mut st_local) };
            if ok != 0 && st_local.month >= 1 && st_local.month <= 12 && st_local.day >= 1 && st_local.day <= 31 {
                return LocalDateTime {
                    year: st_local.year as i32,
                    month: st_local.month as u32,
                    day: st_local.day as u32,
                    hour: st_local.hour as u32,
                    minute: st_local.minute as u32,
                };
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let t = unix_secs as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if !unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            let month = (tm.tm_mon + 1) as u32;
            let day = tm.tm_mday as u32;
            if (1..=12).contains(&month) && (1..=31).contains(&day) {
                return LocalDateTime {
                    year: tm.tm_year + 1900,
                    month,
                    day,
                    hour: tm.tm_hour.clamp(0, 23) as u32,
                    minute: tm.tm_min.clamp(0, 59) as u32,
                };
            }
        }
    }
    utc
}

/// Переводит Unix-время в дату и время с явным смещением `offset_secs` (для детерминированных тестов).
pub fn unix_to_datetime_with_offset(unix_secs: i64, offset_secs: i64) -> LocalDateTime {
    let shifted = unix_secs.saturating_add(offset_secs);
    let days = shifted.div_euclid(86_400);
    let sec_of_day = shifted.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    LocalDateTime {
        year: year as i32,
        month,
        day,
        hour: sec_of_day / 3_600,
        minute: (sec_of_day % 3_600) / 60,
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

/// Обратный алгоритм Ховарда Хиннанта: (год, месяц 1..12, день 1..31) → дни с 1970-01-01.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Форматирует заголовок дня относительно сегодняшней даты («Сегодня», «Вчера», «14 декабря» / «Dec 14»).
pub fn format_day_heading(dt: LocalDateTime, today: LocalDateTime, lang: Lang) -> String {
    let diff = today.days_since_epoch() - dt.days_since_epoch();
    if diff == 0 {
        return lang.pick("Сегодня", "Today").to_string();
    }
    if diff == 1 {
        return lang.pick("Вчера", "Yesterday").to_string();
    }
    let same_year = dt.year == today.year;
    match lang {
        Lang::Ru => {
            const MONTHS_RU: [&str; 12] = [
                "января", "февраля", "марта", "апреля", "мая", "июня",
                "июля", "августа", "сентября", "октября", "ноября", "декабря",
            ];
            let m = MONTHS_RU.get(dt.month.saturating_sub(1) as usize).copied().unwrap_or("");
            if same_year {
                format!("{} {m}", dt.day)
            } else {
                format!("{} {m} {}", dt.day, dt.year)
            }
        }
        Lang::En => {
            const MONTHS_EN: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun",
                "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            let m = MONTHS_EN.get(dt.month.saturating_sub(1) as usize).copied().unwrap_or("");
            if same_year {
                format!("{m} {}", dt.day)
            } else {
                format!("{m} {}, {}", dt.day, dt.year)
            }
        }
    }
}

/// Короткая подпись времени посещения (например, «Сегодня, 15:40» или «14 дек, 11:20»).
pub fn format_short_when(dt: LocalDateTime, today: LocalDateTime, lang: Lang) -> String {
    let diff = today.days_since_epoch() - dt.days_since_epoch();
    let hm = dt.format_hm();
    if diff == 0 {
        return match lang {
            Lang::Ru => format!("Сегодня, {hm}"),
            Lang::En => format!("Today, {hm}"),
        };
    }
    if diff == 1 {
        return match lang {
            Lang::Ru => format!("Вчера, {hm}"),
            Lang::En => format!("Yesterday, {hm}"),
        };
    }
    let day_str = format_day_heading(dt, today, lang);
    format!("{day_str}, {hm}")
}

/// Склонение количества посещений / страниц.
pub fn format_visits_count(n: usize, lang: Lang) -> String {
    match lang {
        Lang::Ru => {
            let m10 = n % 10;
            let m100 = n % 100;
            let word = if m10 == 1 && m100 != 11 {
                "посещение"
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                "посещения"
            } else {
                "посещений"
            };
            format!("{n} {word}")
        }
        Lang::En => {
            if n == 1 {
                "1 visit".to_string()
            } else {
                format!("{n} visits")
            }
        }
    }
}

pub fn format_pages_count(n: usize, lang: Lang) -> String {
    match lang {
        Lang::Ru => {
            let m10 = n % 10;
            let m100 = n % 100;
            let word = if m10 == 1 && m100 != 11 {
                "страница"
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                "страницы"
            } else {
                "страниц"
            };
            format!("{n} {word}")
        }
        Lang::En => {
            if n == 1 {
                "1 page".to_string()
            } else {
                format!("{n} pages")
            }
        }
    }
}

// ─────────── Синхронизация очистки с WebView2 Profile ───────────

/// Асинхронно очищает встроенную историю переходов движка за выбранный период.
#[cfg(target_os = "windows")]
pub fn clear_webview_history(webview: &WebView, range: ClearRange) {
    let Ok(wv13) = webview.webview().cast::<ICoreWebView2_13>() else { return };
    let Ok(profile) = (unsafe { wv13.Profile() }) else { return };
    let Ok(p2) = profile.cast::<ICoreWebView2Profile2>() else { return };
    let noop = ClearBrowsingDataCompletedHandler::create(Box::new(|_| Ok(())));
    unsafe {
        match range.secs() {
            None => {
                let _ = p2.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY, &noop);
            }
            Some(secs) => {
                let now = now_unix_secs() as f64;
                let start = (now - secs as f64).max(0.0);
                let end = now + 60.0;
                let _ = p2.ClearBrowsingDataInTimeRange(
                    COREWEBVIEW2_BROWSING_DATA_KINDS_BROWSING_HISTORY,
                    start,
                    end,
                    &noop,
                );
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn clear_webview_history(webview: &WebView, range: ClearRange) {
    if matches!(range, ClearRange::AllTime) {
        let _ = webview.clear_all_browsing_data();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsv_roundtrip_and_sorting() {
        let mut store = HistoryStore::empty();
        store.record_visit_at(1, "https://example.com/a", Some("Page\tOne\nLine"), 1_700_000_100);
        store.record_visit_at(1, "https://www.rust-lang.org/", Some("Rust"), 1_700_000_500);
        store.record_visit_at(1, "about:blank", Some("Blank"), 1_700_000_600);
        store.record_visit_at(1, "data:text/html,hi", Some("Data"), 1_700_000_700);
        assert_eq!(store.entries.len(), 2);

        let tsv = store.to_tsv();
        let loaded = HistoryStore::from_tsv(&tsv);
        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(loaded.entries[0].url, "https://www.rust-lang.org/");
        assert_eq!(loaded.entries[0].title, "Rust");
        assert_eq!(loaded.entries[1].url, "https://example.com/a");
        assert_eq!(loaded.entries[1].title, "Page One Line");
        assert_eq!(loaded.entries[1].visited_at, 1_700_000_100);
    }

    #[test]
    fn dedup_hash_ignore_and_title_update() {
        let mut store = HistoryStore::empty();
        // Начальная запись без заголовка
        assert!(store.record_visit_at(7, "https://docs.rs/wgpu", None, 1_000));
        assert_eq!(store.entries.len(), 1);
        assert_eq!(store.entries[0].display_title(), "docs.rs/wgpu");

        // Приходит document.title — обновляет текущую запись
        assert!(store.update_tab_title(7, "https://docs.rs/wgpu", "wgpu - Rust"));
        assert_eq!(store.entries[0].title, "wgpu - Rust");
        // Заглушка «Загрузка…» игнорируется
        assert!(!store.update_tab_title(7, "https://docs.rs/wgpu", "Загрузка…"));
        assert_eq!(store.entries[0].title, "wgpu - Rust");

        // Повторный Load того же URL склеивается
        assert!(!store.record_visit_at(7, "https://docs.rs/wgpu", Some("wgpu - Rust"), 1_010));
        assert_eq!(store.entries.len(), 1);

        // Переход по обычному якорю `#structs` на той же странице не создаёт дубль
        assert!(!store.record_visit_at(7, "https://docs.rs/wgpu#structs", None, 1_015));
        assert_eq!(store.entries.len(), 1);

        // SPA hash-маршрут `#/settings` считается новой страницей
        assert!(store.record_visit_at(7, "https://docs.rs/wgpu#/settings", Some("Settings"), 1_020));
        assert_eq!(store.entries.len(), 2);

        // После перехода на другой URL старый возврат спустя > 60 с создаёт новую запись
        assert!(store.record_visit_at(7, "https://docs.rs/wgpu", Some("wgpu - Rust"), 1_200));
        assert_eq!(store.entries.len(), 3);
    }

    #[test]
    fn site_grouping_search_and_range_cleanup() {
        let mut store = HistoryStore::empty();
        let now = 1_750_000_000i64;
        store.record_visit_at(1, "https://www.github.com/org/repo", Some("GitHub Repo"), now - 300);
        store.record_visit_at(2, "https://github.com/issues", Some("Issues"), now - 7_200);
        store.record_visit_at(3, "https://news.ycombinator.com/", Some("Ёлка Новости"), now - 10 * 86_400);
        store.record_closed_tab_at("https://example.org/tab", "Closed Tab", now - 200);

        let groups = store.site_groups();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].domain, "github.com");
        assert_eq!(groups[0].visit_count, 2);
        assert_eq!(groups[1].domain, "news.ycombinator.com");

        // Поиск без учёта регистра и ё/е
        let found = store.search_indices("елка новости");
        assert_eq!(found.len(), 1);
        assert_eq!(store.entries[found[0]].url, "https://news.ycombinator.com/");

        // Очистка за последний час удаляет только свежий визит и свежую закрытую вкладку
        let removed_1h = store.clear_range_at(ClearRange::LastHour, now);
        assert_eq!(removed_1h, 1);
        assert_eq!(store.entries.len(), 2);
        assert!(store.closed_tabs.is_empty());

        // Удаление сайта целиком
        let removed_dom = store.delete_domain("github.com");
        assert_eq!(removed_dom, 1);
        assert_eq!(store.entries.len(), 1);

        // Полная очистка
        let removed_all = store.clear_range_at(ClearRange::AllTime, now);
        assert_eq!(removed_all, 1);
        assert!(store.entries.is_empty());
    }

    #[test]
    fn closed_tabs_stack_and_date_formatting() {
        let mut store = HistoryStore::empty();
        assert!(store.record_closed_tab_with_pos_at("https://a.com", "A", 10, Some(1), 100));
        assert!(store.record_closed_tab_with_pos_at("https://b.com", "B", 20, Some(2), 200));
        // Две подряд закрытые вкладки с одинаковым URL сохраняют обе свои позиции в стеке
        assert!(store.record_closed_tab_with_pos_at("https://b.com", "B2", 30, Some(4), 300));
        assert!(!store.record_closed_tab_with_pos_at("about:blank", "Главная", 40, Some(0), 400));

        let c3 = store.pop_closed_tab().unwrap();
        assert_eq!((c3.url.as_str(), c3.tab_id, c3.tab_index), ("https://b.com", 30, Some(4)));
        let c2 = store.pop_closed_tab().unwrap();
        assert_eq!((c2.url.as_str(), c2.tab_id, c2.tab_index), ("https://b.com", 20, Some(2)));
        let c1 = store.pop_closed_tab().unwrap();
        assert_eq!((c1.url.as_str(), c1.tab_id, c1.tab_index), ("https://a.com", 10, Some(1)));
        assert!(store.pop_closed_tab().is_none());

        // Проверка форматирования дней и UTC+5 смещения
        // 2026-12-26 11:00:00 UTC = 2026-12-26 16:00:00 UTC+5
        let ts_today = days_from_civil(2026, 12, 26) * 86_400 + 11 * 3_600;
        let today = unix_to_datetime_with_offset(ts_today, 5 * 3_600);
        assert_eq!((today.year, today.month, today.day, today.hour, today.minute), (2026, 12, 26, 16, 0));

        let yesterday = unix_to_datetime_with_offset(ts_today - 86_400, 5 * 3_600);
        let older_same_year = unix_to_datetime_with_offset(ts_today - 12 * 86_400, 5 * 3_600);
        let prev_year = unix_to_datetime_with_offset(days_from_civil(2025, 5, 9) * 86_400 + 3_600, 5 * 3_600);

        assert_eq!(format_day_heading(today, today, Lang::Ru), "Сегодня");
        assert_eq!(format_day_heading(today, today, Lang::En), "Today");
        assert_eq!(format_day_heading(yesterday, today, Lang::Ru), "Вчера");
        assert_eq!(format_day_heading(yesterday, today, Lang::En), "Yesterday");
        assert_eq!(format_day_heading(older_same_year, today, Lang::Ru), "14 декабря");
        assert_eq!(format_day_heading(older_same_year, today, Lang::En), "Dec 14");
        assert_eq!(format_day_heading(prev_year, today, Lang::Ru), "9 мая 2025");
        assert_eq!(format_day_heading(prev_year, today, Lang::En), "May 9, 2025");
    }

    #[test]
    fn exclusions_normalize_match_subdomains_block_recording_and_roundtrip() {
        assert_eq!(normalize_exclusion_domain("https://www.Example.COM/path?a=1"), Some("example.com".into()));
        assert_eq!(normalize_exclusion_domain(".sub.example.org:8443"), Some("sub.example.org".into()));
        assert_eq!(normalize_exclusion_domain("localhost:3000"), Some("localhost".into()));
        assert_eq!(normalize_exclusion_domain("not a domain"), None);
        assert_eq!(normalize_exclusion_domain("nodot"), None);
        assert_eq!(normalize_exclusion_domain("file:///C:/test.html"), None);

        let mut store = HistoryStore::empty();
        // Существующие записи до добавления исключения
        assert!(store.record_visit_at(1, "https://example.com/old", Some("Old"), 1_000));
        assert!(store.record_visit_at(2, "https://mail.example.com/inbox", Some("Mail"), 1_100));
        assert!(store.record_visit_at(3, "https://notexample.com/home", Some("Other"), 1_200));

        // Добавляем исключение без удаления прошлых записей
        let (dom, added, removed) = store.add_exclusion("https://www.example.com/foo", false).unwrap();
        assert_eq!(dom, "example.com");
        assert!(added);
        assert_eq!(removed, 0);
        assert_eq!(store.count_entries_matching_rule("example.com"), 2);
        assert!(store.is_url_excluded("https://example.com/new"));
        assert!(store.is_url_excluded("https://www.example.com/new"));
        assert!(store.is_url_excluded("https://sub.mail.example.com/"));
        assert!(!store.is_url_excluded("https://notexample.com/"));

        // Новые посещения, обновления заголовков и закрытые вкладки исключённого сайта не записываются
        assert!(!store.record_visit_at(4, "https://example.com/secret", Some("Secret"), 1_300));
        assert!(!store.record_visit_at(5, "https://sub.example.com/page", Some("Sub"), 1_400));
        assert!(!store.update_tab_title(1, "https://example.com/old", "Changed"));
        store.record_closed_tab_at("https://mail.example.com/inbox", "Mail", 1_500);
        assert!(store.closed_tabs.is_empty());

        // Обычный сайт продолжает записываться
        assert!(store.record_visit_at(6, "https://notexample.com/next", Some("Next"), 1_600));

        // Удаление старых записей по правилу убирает example.com и его поддомены, не трогая notexample.com
        let purged = store.purge_matching_rule("example.com");
        assert_eq!(purged, 2);
        assert_eq!(store.entries.len(), 2);
        assert!(store.entries.iter().all(|e| e.site_key() == "notexample.com"));

        // Очистка всей истории НЕ удаляет список исключений
        store.clear_range_at(ClearRange::AllTime, 2_000);
        assert!(store.entries.is_empty());
        assert_eq!(store.exclusions, vec!["example.com".to_string()]);

        // Круговой разбор файла исключений
        let serialized = format_exclusions(&store.exclusions);
        assert_eq!(parse_exclusions(&serialized), vec!["example.com".to_string()]);

        // После удаления исключения запись снова работает
        assert!(store.remove_exclusion("example.com"));
        assert!(store.record_visit_at(7, "https://example.com/again", Some("Again"), 2_100));
    }

    #[test]
    fn today_only_and_limit_persist_across_restart_and_roll_over_at_midnight() {
        let mut store = HistoryStore::empty();
        // 2026-12-31 12:00 UTC = 17:00 UTC+5
        let offset = 5 * 3_600;
        let now = days_from_civil(2026, 12, 31) * 86_400 + 12 * 3_600;
        // 12 визитов сегодня и 3 визита вчера
        for i in 0..3 {
            store.record_visit_at(1, &format!("https://old{i}.example/"), Some("Old"), now - 86_400 - i * 60);
        }
        for i in 0..12 {
            store.record_visit_at(2, &format!("https://today{i}.example/"), Some("Today"), now - (12 - i) * 60);
        }

        // Закрытие и повторное открытие браузера в тот же день (20:00 UTC+5)
        let tsv = store.to_tsv();
        let reopened = HistoryStore::from_tsv(&tsv);
        assert_eq!(reopened.entries.len(), 15);
        let later_same_day = now + 3 * 3_600;

        // Режим «Только сегодняшние» без лимита сохраняет все 12 сегодняшних визитов после перезапуска
        let today_all =
            reopened.visible_indices_with_offset(HistoryDisplayScope::TodayOnly, 0, later_same_day, offset);
        assert_eq!(today_all.len(), 12);

        // Режим «Только сегодняшние» + последние 10
        let today_10 =
            reopened.visible_indices_with_offset(HistoryDisplayScope::TodayOnly, 10, later_same_day, offset);
        assert_eq!(today_10.len(), 10);
        assert_eq!(reopened.entries[today_10[0]].url, "https://today11.example/");
        assert_eq!(reopened.entries[today_10[9]].url, "https://today2.example/");

        // Режим «Все» + последние 10
        let all_10 = reopened.visible_indices_with_offset(HistoryDisplayScope::All, 10, later_same_day, offset);
        assert_eq!(all_10.len(), 10);

        // На следующий день (после локальной полуночи, 2027-01-01 00:30 UTC+5)
        let next_day = days_from_civil(2027, 1, 1) * 86_400 - offset + 1_800;
        let next_day_today =
            reopened.visible_indices_with_offset(HistoryDisplayScope::TodayOnly, 10, next_day, offset);
        assert!(next_day_today.is_empty());
        // При возврате на «Все» вся история на диске сохранена
        assert_eq!(
            reopened.visible_indices_with_offset(HistoryDisplayScope::All, 0, next_day, offset).len(),
            15
        );
    }
}
