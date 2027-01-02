//! Параметры браузера: хранятся в %LOCALAPPDATA%\Violet\settings.ini
//! (простой формат «ключ = значение», можно править руками).
//!
//! Как добавить параметр (подробные правила распределения — в `AGENTS.md`):
//! 1. поле в `Settings` (в смысловой блок раздела) + значение по умолчанию в `Default`;
//! 2. чтение с валидацией в `load` и запись в `save` (если хранится в INI, а не в реестре);
//! 3. вариант в `Field` / `Field::ALL` и строка в нужном подразделе `Group` (`settings_ui.rs`, `section_groups`);
//! 4. обработка в `main.rs` (`apply_ui` или `set_slider` + `settings_key`).

use std::path::PathBuf;

use crate::context_menu::{
    CONTEXT_MENU_RADIUS_MAX, CONTEXT_MENU_RADIUS_MIN, ContextMenuDensity, ContextMenuStyle,
    PageMenuItem, PageMenuMode, TabMenuItem, format_page_menu_items, format_tab_menu_items,
    parse_page_menu_items, parse_tab_menu_items,
};
use crate::hotkeys::{self, Action, HotkeyBindings};
use crate::i18n::Lang;
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Search {
    Google,
    Yandex,
    DuckDuckGo,
    Bing,
}

impl Search {
    pub const ALL: [Search; 4] = [Search::Google, Search::Yandex, Search::DuckDuckGo, Search::Bing];

    pub fn name(self, lang: Lang) -> &'static str {
        match self {
            Search::Google => "Google",
            Search::Yandex => lang.pick("Яндекс", "Yandex"),
            Search::DuckDuckGo => "DuckDuckGo",
            Search::Bing => "Bing",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Search::Google => "google",
            Search::Yandex => "yandex",
            Search::DuckDuckGo => "duckduckgo",
            Search::Bing => "bing",
        }
    }
    /// Адрес поиска; `q` уже закодирован
    pub fn url(self, q: &str) -> String {
        match self {
            Search::Google => format!("https://www.google.com/search?q={q}"),
            Search::Yandex => format!("https://yandex.ru/search/?text={q}"),
            Search::DuckDuckGo => format!("https://duckduckgo.com/?q={q}"),
            Search::Bing => format!("https://www.bing.com/search?q={q}"),
        }
    }
    pub fn placeholder(self, lang: Lang) -> String {
        match lang {
            Lang::Ru => format!("Поиск в {} или адрес сайта", self.name(lang)),
            Lang::En => format!("Search {} or type a URL", self.name(lang)),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AnimSpeed {
    Slow,
    Normal,
    Fast,
}

impl AnimSpeed {
    pub const ALL: [AnimSpeed; 3] = [AnimSpeed::Slow, AnimSpeed::Normal, AnimSpeed::Fast];

    pub fn name(self, lang: Lang) -> &'static str {
        match self {
            AnimSpeed::Slow => lang.pick("Плавнее", "Slower"),
            AnimSpeed::Normal => lang.pick("Обычно", "Normal"),
            AnimSpeed::Fast => lang.pick("Быстрее", "Faster"),
        }
    }
    fn key(self) -> &'static str {
        match self {
            AnimSpeed::Slow => "slow",
            AnimSpeed::Normal => "normal",
            AnimSpeed::Fast => "fast",
        }
    }
    /// Множитель скорости всех анимаций
    pub fn factor(self) -> f32 {
        match self {
            AnimSpeed::Slow => 0.6,
            AnimSpeed::Normal => 1.0,
            AnimSpeed::Fast => 1.6,
        }
    }
}

/// Готовые варианты вертикальной растянутости окон меню (Параметры, История, Расширения, Пароли, Cookie).
/// Процент задаёт увеличение относительно «маленького» (0% = базовая высота 540 px).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsHeight {
    Small,
    Medium,
    Large,
    ExtraLarge,
}

impl SettingsHeight {
    pub const ALL: [SettingsHeight; 4] = [
        SettingsHeight::Small,
        SettingsHeight::Medium,
        SettingsHeight::Large,
        SettingsHeight::ExtraLarge,
    ];

    pub const fn name(self, lang: Lang) -> &'static str {
        match self {
            SettingsHeight::Small => lang.pick("Маленькое", "Small"),
            SettingsHeight::Medium => lang.pick("Среднее", "Medium"),
            SettingsHeight::Large => lang.pick("Большое", "Large"),
            SettingsHeight::ExtraLarge => lang.pick("Сильно большое", "Extra large"),
        }
    }

    /// На сколько процентов выше «маленького» (0% = 540 px).
    pub const fn stretch_percent(self) -> u32 {
        match self {
            SettingsHeight::Small => 0,
            SettingsHeight::Medium => 25,
            SettingsHeight::Large => 60,
            SettingsHeight::ExtraLarge => 100,
        }
    }

    /// Индекс совпадающего пресета в `SettingsHeight::ALL`, если процент точно равен одному из них.
    pub fn index_for_stretch(percent: u32) -> Option<usize> {
        Self::ALL.iter().position(|p| p.stretch_percent() == percent)
    }
}

/// Максимальная высота модальных окон меню (логические px) при заданном проценте вытянутости сверх «маленького».
pub fn settings_panel_max_height(stretch_percent: u32) -> f32 {
    let pct = stretch_percent.min(SETTINGS_HEIGHT_STRETCH_MAX) as f32;
    crate::panel::BASE_HEIGHT * (1.0 + pct / 100.0)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrackingPrevention {
    Off,
    Basic,
    Balanced,
    Strict,
}

impl TrackingPrevention {
    pub const ALL: [TrackingPrevention; 4] = [
        TrackingPrevention::Off,
        TrackingPrevention::Basic,
        TrackingPrevention::Balanced,
        TrackingPrevention::Strict,
    ];

    pub fn name(self, lang: Lang) -> &'static str {
        match self {
            TrackingPrevention::Off => lang.pick("Выкл.", "Off"),
            TrackingPrevention::Basic => lang.pick("Базовая", "Basic"),
            TrackingPrevention::Balanced => lang.pick("Обычная", "Balanced"),
            TrackingPrevention::Strict => lang.pick("Строгая", "Strict"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            TrackingPrevention::Off => "off",
            TrackingPrevention::Basic => "basic",
            TrackingPrevention::Balanced => "balanced",
            TrackingPrevention::Strict => "strict",
        }
    }
}

/// Стиль отображения закреплённых плиток и папок на главной странице.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HomeTileStyle {
    Cards,
    Compact,
    Icons,
    Minimal,
}

impl HomeTileStyle {
    pub const ALL: [HomeTileStyle; 4] = [
        HomeTileStyle::Cards,
        HomeTileStyle::Compact,
        HomeTileStyle::Icons,
        HomeTileStyle::Minimal,
    ];

    pub const fn name(self, lang: Lang) -> &'static str {
        match self {
            HomeTileStyle::Cards => lang.pick("Карточки", "Cards"),
            HomeTileStyle::Compact => lang.pick("Компактно", "Compact"),
            HomeTileStyle::Icons => lang.pick("Иконки", "Tiles"),
            HomeTileStyle::Minimal => lang.pick("Значки", "Icons"),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            HomeTileStyle::Cards => "cards",
            HomeTileStyle::Compact => "compact",
            HomeTileStyle::Icons => "icons",
            HomeTileStyle::Minimal => "minimal",
        }
    }
}

/// Размер плиток и папок на главной странице.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HomeTileSize {
    Small,
    Medium,
    Large,
}

impl HomeTileSize {
    pub const ALL: [HomeTileSize; 3] = [HomeTileSize::Small, HomeTileSize::Medium, HomeTileSize::Large];

    pub const fn name(self, lang: Lang) -> &'static str {
        match self {
            HomeTileSize::Small => lang.pick("Мелкие", "Small"),
            HomeTileSize::Medium => lang.pick("Средние", "Medium"),
            HomeTileSize::Large => lang.pick("Крупные", "Large"),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            HomeTileSize::Small => "small",
            HomeTileSize::Medium => "medium",
            HomeTileSize::Large => "large",
        }
    }
}

/// Выравнивание сетки плиток на главной странице.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HomeGridAlign {
    Center,
    Left,
}

impl HomeGridAlign {
    pub const ALL: [HomeGridAlign; 2] = [HomeGridAlign::Center, HomeGridAlign::Left];

    pub const fn name(self, lang: Lang) -> &'static str {
        match self {
            HomeGridAlign::Center => lang.pick("По центру", "Center"),
            HomeGridAlign::Left => lang.pick("Слева", "Left"),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            HomeGridAlign::Center => "center",
            HomeGridAlign::Left => "left",
        }
    }
}

/// Какие подписи показывать на закреплённых плитках главной страницы.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HomeTileLabels {
    Title,
    WithUrl,
    Hidden,
}

impl HomeTileLabels {
    pub const ALL: [HomeTileLabels; 3] = [
        HomeTileLabels::Title,
        HomeTileLabels::WithUrl,
        HomeTileLabels::Hidden,
    ];

    pub const fn name(self, lang: Lang) -> &'static str {
        match self {
            HomeTileLabels::Title => lang.pick("Название", "Title"),
            HomeTileLabels::WithUrl => lang.pick("С доменом", "With URL"),
            HomeTileLabels::Hidden => lang.pick("Без текста", "Hidden"),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            HomeTileLabels::Title => "title",
            HomeTileLabels::WithUrl => "url",
            HomeTileLabels::Hidden => "hidden",
        }
    }
}

/// Режим отображения записей в окнах «История» и «Загрузки».
/// Записи на диске не удаляются: при выборе «Только сегодняшние» проверяется локальная дата каждой записи,
/// поэтому после закрытия и повторного открытия браузера сегодняшние записи сохраняются.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistoryDisplayScope {
    All,
    TodayOnly,
}

impl HistoryDisplayScope {
    pub const ALL: [HistoryDisplayScope; 2] = [
        HistoryDisplayScope::All,
        HistoryDisplayScope::TodayOnly,
    ];

    pub const fn name(self, lang: Lang) -> &'static str {
        match self {
            HistoryDisplayScope::All => lang.pick("Все", "All"),
            HistoryDisplayScope::TodayOnly => lang.pick("Только сегодняшние", "Today only"),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            HistoryDisplayScope::All => "all",
            HistoryDisplayScope::TodayOnly => "today",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        let s = s.trim();
        Self::ALL.into_iter().find(|v| v.key().eq_ignore_ascii_case(s))
    }
}

/// Ступеньки лимита отображения для истории посещений (`0` = без ограничения, все).
pub const HISTORY_DISPLAY_LIMIT_STEPS: &[u32] = &[0, 5, 10, 15, 20, 25, 30, 50, 100, 200, 500];
pub const HISTORY_DISPLAY_LIMIT_MAX: u32 = 500;
/// Ступеньки лимита отображения для списка загрузок (`0` = без ограничения, все).
pub const DOWNLOAD_DISPLAY_LIMIT_STEPS: &[u32] = &[0, 5, 10, 15, 20, 25, 30, 50, 100];
pub const DOWNLOAD_DISPLAY_LIMIT_MAX: u32 = 500;

/// Шаг по таблице ступенек лимита отображения (`delta < 0` — назад, `delta > 0` — вперёд).
pub fn step_display_limit(current: u32, delta: i32, steps: &[u32]) -> u32 {
    if steps.is_empty() {
        return current;
    }
    if delta > 0 {
        steps.iter().copied().find(|&v| v > current).unwrap_or(*steps.last().unwrap())
    } else if delta < 0 {
        steps.iter().rev().copied().find(|&v| v < current).unwrap_or(steps[0])
    } else {
        current
    }
}

/// Подпись для `Ctl::Step` лимита отображения истории / загрузок.
pub fn format_display_limit(limit: u32, lang: Lang) -> String {
    if limit == 0 {
        lang.pick("Все", "All").into()
    } else {
        match lang {
            Lang::Ru => format!("Посл. {limit}"),
            Lang::En => format!("Last {limit}"),
        }
    }
}

/// Кнопка на панели инструментов справа от адресной строки.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ToolbarButton {
    History,
    Downloads,
    Passwords,
    Cookies,
    Extensions,
    SitePermissions,
    Incognito,
    Home,
    Settings,
}

impl ToolbarButton {
    pub const COUNT: usize = 9;

    pub const ALL: [ToolbarButton; Self::COUNT] = [
        ToolbarButton::History,
        ToolbarButton::Downloads,
        ToolbarButton::Passwords,
        ToolbarButton::Cookies,
        ToolbarButton::Extensions,
        ToolbarButton::SitePermissions,
        ToolbarButton::Incognito,
        ToolbarButton::Home,
        ToolbarButton::Settings,
    ];

    pub const fn index(self) -> usize {
        match self {
            ToolbarButton::History => 0,
            ToolbarButton::Downloads => 1,
            ToolbarButton::Passwords => 2,
            ToolbarButton::Cookies => 3,
            ToolbarButton::Extensions => 4,
            ToolbarButton::SitePermissions => 5,
            ToolbarButton::Incognito => 6,
            ToolbarButton::Home => 7,
            ToolbarButton::Settings => 8,
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            ToolbarButton::History => "history",
            ToolbarButton::Downloads => "downloads",
            ToolbarButton::Passwords => "passwords",
            ToolbarButton::Cookies => "cookies",
            ToolbarButton::Extensions => "extensions",
            ToolbarButton::SitePermissions => "site_permissions",
            ToolbarButton::Incognito => "incognito",
            ToolbarButton::Home => "home",
            ToolbarButton::Settings => "settings",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        let s = s.trim();
        Self::ALL.into_iter().find(|b| b.key().eq_ignore_ascii_case(s))
    }

    pub const fn title(self, lang: Lang) -> &'static str {
        match self {
            ToolbarButton::History => lang.pick("История", "History"),
            ToolbarButton::Downloads => lang.pick("Загрузки", "Downloads"),
            ToolbarButton::Passwords => lang.pick("Пароли", "Passwords"),
            ToolbarButton::Cookies => lang.pick("Cookie", "Cookies"),
            ToolbarButton::Extensions => lang.pick("Расширения", "Extensions"),
            ToolbarButton::SitePermissions => lang.pick("Разрешения", "Permissions"),
            ToolbarButton::Incognito => lang.pick("Инкогнито", "Incognito"),
            ToolbarButton::Home => lang.pick("Главная", "Home"),
            ToolbarButton::Settings => lang.pick("Параметры", "Settings"),
        }
    }

    /// Глиф Segoe Fluent Icons / Segoe MDL2 Assets.
    pub const fn icon(self) -> &'static str {
        match self {
            ToolbarButton::History => "\u{E81C}",
            ToolbarButton::Downloads => "\u{E896}",
            ToolbarButton::Passwords => "\u{E8D7}",
            ToolbarButton::Cookies => "\u{EA18}",
            ToolbarButton::Extensions => "\u{EA86}",
            ToolbarButton::SitePermissions => "\u{E9E9}",
            ToolbarButton::Incognito => "\u{E727}",
            ToolbarButton::Home => "\u{E80F}",
            ToolbarButton::Settings => "\u{E713}",
        }
    }

    pub const fn icon_size(self) -> f32 {
        match self {
            ToolbarButton::Passwords => 14.0,
            _ => 13.5,
        }
    }
}

pub fn parse_toolbar_buttons(v: &str) -> Vec<ToolbarButton> {
    let trimmed = v.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for part in trimmed.split([',', ';']) {
        if let Some(btn) = ToolbarButton::from_key(part)
            && !out.contains(&btn)
        {
            out.push(btn);
        }
    }
    out
}

pub fn format_toolbar_buttons(buttons: &[ToolbarButton]) -> String {
    if buttons.is_empty() {
        return "none".to_string();
    }
    buttons.iter().map(|b| b.key()).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, Debug)]
pub struct Settings {
    // ── Общие ──
    pub search: Search,
    /// При запуске открывать вкладки прошлого сеанса
    pub restore_tabs: bool,
    /// Запускать браузер при входе в Windows (хранится в реестре HKCU\...\Run)
    pub autostart: bool,
    /// Язык интерфейса браузера
    pub lang: Lang,
    /// Сколько минут после закрытия меню открывать тот же раздел (0 — всегда первый)
    pub remember_minutes: u32,
    /// Усилитель звука: независимый ползунок громкости (0–600%) для каждой вкладки
    pub sound_booster: bool,
    /// Пользовательская папка загрузок (пусто — стандартная папка «Загрузки» Windows)
    pub download_dir: String,
    /// Всегда спрашивать, куда сохранить файл перед загрузкой
    pub download_ask_path: bool,
    /// Какие записи показывать в окне «Загрузки» (все или только сегодняшние по локальной дате)
    pub download_display_scope: HistoryDisplayScope,
    /// Максимум отображаемых записей в окне «Загрузки» (0 — все)
    pub download_display_limit: u32,

    // ── Внешний вид ──
    /// Размытие браузера за окнами параметров и расширений, 0–100 %
    pub backdrop_blur: u32,
    /// Вертикальная вытянутость окон меню сверх «маленького», 0–300 % (0 — 540 px)
    pub settings_height_stretch: u32,
    pub anim_speed: AnimSpeed,
    /// Последовательное угасание подсветки недавно посещённых вкладок
    pub tab_traces: bool,
    /// Максимальное количество угасающих вкладок (1–20)
    pub tab_trace_limit: u32,
    /// Цвет верхней линии угасающих вкладок (`0xRRGGBB`)
    pub tab_trace_color: u32,
    /// Кнопки справа от адресной строки в порядке отображения (по умолчанию — пусто)
    pub toolbar_buttons: Vec<ToolbarButton>,
    /// Максимум закреплённых плиток по горизонтали на главной странице (2–10)
    pub home_max_cols: u32,
    /// Отступ между плитками на главной странице, px (4–48)
    pub home_tile_gap: u32,
    /// Масштаб плиток и папок на главной странице
    pub home_tile_size: HomeTileSize,
    /// Выравнивание сетки плиток на главной странице
    pub home_grid_align: HomeGridAlign,
    /// Стиль отображения плиток на главной странице
    pub home_tile_style: HomeTileStyle,
    /// Подписи на плитках главной страницы
    pub home_tile_labels: HomeTileLabels,
    /// Радиус скругления углов плиток на главной странице, px (0–28)
    pub home_tile_radius: u32,
    /// Автоматически подбирать цвет акцента закреплённых плиток и папок по иконке сайта
    pub home_auto_accent: bool,
    /// Уровень размытия (блюра) для защищённых PIN-кодом плиток и папок, 0–100 %
    pub home_pin_blur: u32,

    // ── Производительность ──
    /// Скрытые вкладки отдают память системе
    pub save_memory: bool,

    // ── Приватность ──
    /// Уровень защиты от трекеров и сторонних cookie (WebView2 Tracking Prevention)
    pub tracking_prevention: TrackingPrevention,
    /// Принудительно использовать строгую защиту от трекинга в окнах инкогнито
    pub incognito_strict_tracking: bool,
    /// Удалять незащищённые cookie при закрытии браузера
    pub clear_cookies_on_exit: bool,
    /// Сохранять историю посещённых страниц
    pub save_history: bool,
    /// Удалять историю посещений при закрытии браузера
    pub clear_history_on_exit: bool,
    /// Какие записи показывать в окне «История» (все или только сегодняшние по локальной дате)
    pub history_display_scope: HistoryDisplayScope,
    /// Максимум отображаемых записей в окне «История» (0 — все)
    pub history_display_limit: u32,
    /// Автоблокировка хранилища паролей через N минут простоя (0 — не блокировать)
    pub vault_lock_minutes: u32,
    /// Автоочистка скопированного пароля из буфера обмена через N секунд (0 — не очищать)
    pub clipboard_clear_secs: u32,
    /// Предлагать сохранить новый или обновлённый пароль после входа на сайт
    pub offer_save_passwords: bool,

    // ── Контекстное меню (ПКМ) ──
    /// Режим контекстного меню внутри веб-страницы (Violet / системное WebView2)
    pub page_menu_mode: PageMenuMode,
    /// Активные пункты контекстного меню страницы в порядке отображения
    pub page_menu_items: Vec<PageMenuItem>,
    /// Визуальные настройки контекстного меню страницы
    pub page_menu_style: ContextMenuStyle,
    /// Показывать контекстное меню по ПКМ на верхних вкладках
    pub tab_menu_enabled: bool,
    /// Активные пункты контекстного меню вкладок в порядке отображения
    pub tab_menu_items: Vec<TabMenuItem>,
    /// Визуальные настройки контекстного меню верхних вкладок
    pub tab_menu_style: ContextMenuStyle,

    // ── Горячие клавиши ──
    /// Пользовательские сочетания клавиш (в `settings.ini` пишутся только отличия от умолчаний)
    pub hotkeys: HotkeyBindings,

    // ── О браузере ──
    /// Проверять наличие обновлений на GitHub при запуске браузера
    pub check_updates_on_startup: bool,
    /// Показывать всплывающее окно при обнаружении новой версии (если выключено — только в параметрах)
    pub update_popup: bool,
    /// Версия обновления, для которой пользователь нажал «Пропустить это обновление» (например, "0.4.0")
    pub skipped_update_version: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            search: Search::Google,
            restore_tabs: true,
            autostart: false,
            lang: Lang::Ru,
            remember_minutes: 5,
            sound_booster: true,
            download_dir: String::new(),
            download_ask_path: false,
            download_display_scope: HistoryDisplayScope::All,
            download_display_limit: 0,
            backdrop_blur: 100,
            settings_height_stretch: 0,
            anim_speed: AnimSpeed::Normal,
            tab_traces: true,
            tab_trace_limit: TAB_TRACE_DEFAULT_LIMIT,
            tab_trace_color: TAB_TRACE_DEFAULT_COLOR,
            toolbar_buttons: Vec::new(),
            home_max_cols: HOME_MAX_COLS_DEFAULT,
            home_tile_gap: HOME_TILE_GAP_DEFAULT,
            home_tile_size: HomeTileSize::Medium,
            home_grid_align: HomeGridAlign::Center,
            home_tile_style: HomeTileStyle::Cards,
            home_tile_labels: HomeTileLabels::WithUrl,
            home_tile_radius: HOME_TILE_RADIUS_DEFAULT,
            home_auto_accent: true,
            home_pin_blur: HOME_PIN_BLUR_DEFAULT,
            save_memory: true,
            tracking_prevention: TrackingPrevention::Balanced,
            incognito_strict_tracking: true,
            clear_cookies_on_exit: false,
            save_history: true,
            clear_history_on_exit: false,
            history_display_scope: HistoryDisplayScope::All,
            history_display_limit: 0,
            vault_lock_minutes: 15,
            clipboard_clear_secs: 30,
            offer_save_passwords: true,
            page_menu_mode: PageMenuMode::Violet,
            page_menu_items: PageMenuItem::DEFAULTS.to_vec(),
            page_menu_style: ContextMenuStyle::default(),
            tab_menu_enabled: true,
            tab_menu_items: TabMenuItem::DEFAULTS.to_vec(),
            tab_menu_style: ContextMenuStyle::default(),
            hotkeys: HotkeyBindings::defaults(),
            check_updates_on_startup: true,
            update_popup: true,
            skipped_update_version: String::new(),
        }
    }
}

pub const REMEMBER_MAX: u32 = 60;
pub const SETTINGS_HEIGHT_STRETCH_MAX: u32 = 300;
pub const VAULT_LOCK_MAX: u32 = 60;
pub const CLIPBOARD_CLEAR_MAX: u32 = 120;
pub const TAB_TRACE_MIN: u32 = 1;
pub const TAB_TRACE_MAX: u32 = 20;
pub const TAB_TRACE_DEFAULT_LIMIT: u32 = 5;
pub const TAB_TRACE_DEFAULT_COLOR: u32 = theme::ACCENT_RGB;
pub const HOME_MAX_COLS_MIN: u32 = 2;
pub const HOME_MAX_COLS_MAX: u32 = 10;
pub const HOME_MAX_COLS_DEFAULT: u32 = 5;
pub const HOME_TILE_GAP_MIN: u32 = 4;
pub const HOME_TILE_GAP_MAX: u32 = 48;
pub const HOME_TILE_GAP_DEFAULT: u32 = 16;
pub const HOME_TILE_RADIUS_MIN: u32 = 0;
pub const HOME_TILE_RADIUS_MAX: u32 = 28;
pub const HOME_TILE_RADIUS_DEFAULT: u32 = 14;
pub const HOME_PIN_BLUR_MAX: u32 = 100;
pub const HOME_PIN_BLUR_DEFAULT: u32 = 70;
/// Готовые оттенки для подсветки угасающих вкладок
pub const TAB_TRACE_PRESETS: [u32; 8] = [
    theme::ACCENT_RGB, // Фиолетовый (акцент Violet)
    0x5CA8FF,          // Синий
    0x4CD8E8,          // Бирюзовый
    0x4ED68A,          // Зелёный
    0xF4BE4F,          // Янтарный
    0xF2825A,          // Коралловый
    0xEC689A,          // Розовый
    0xE7E3F0,          // Белый
];

fn path() -> Option<PathBuf> {
    crate::platform::data_file("settings.ini")
}

impl Settings {
    pub fn load() -> Self {
        let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else {
            return Self::default();
        };
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        let mut hotkey_overrides: [Option<Vec<hotkeys::KeyCombo>>; Action::COUNT] = std::array::from_fn(|_| None);
        let mut has_hotkey_overrides = false;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            if let Some(action_key) = k.strip_prefix("hotkey.") {
                if let Some(action) = Action::from_ini_key(action_key)
                    && let Some(combos) = hotkeys::parse_ini_combos(v)
                {
                    hotkey_overrides[action.index()] = Some(combos);
                    has_hotkey_overrides = true;
                }
                continue;
            }
            match k {
                "search" => {
                    if let Some(e) = Search::ALL.into_iter().find(|e| e.key() == v) {
                        s.search = e;
                    }
                }
                "language" => {
                    if let Some(l) = Lang::from_key(v) {
                        s.lang = l;
                    }
                }
                "remember_minutes" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.remember_minutes = n.min(REMEMBER_MAX);
                    }
                }
                "sound_booster" => s.sound_booster = v != "false",
                "download_dir" => s.download_dir = v.trim().to_string(),
                "download_ask_path" => s.download_ask_path = v == "true",
                "download_display_scope" => {
                    if let Some(sc) = HistoryDisplayScope::from_key(v) {
                        s.download_display_scope = sc;
                    }
                }
                "download_display_limit" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.download_display_limit = n.min(DOWNLOAD_DISPLAY_LIMIT_MAX);
                    }
                }
                "save_memory" => s.save_memory = v != "false",
                "restore_tabs" => s.restore_tabs = v != "false",
                "anim_speed" => {
                    if let Some(e) = AnimSpeed::ALL.into_iter().find(|e| e.key() == v) {
                        s.anim_speed = e;
                    }
                }
                "backdrop_blur" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.backdrop_blur = n.min(100);
                    }
                }
                "settings_height_stretch" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.settings_height_stretch = n.min(SETTINGS_HEIGHT_STRETCH_MAX);
                    }
                }
                "tab_traces" => s.tab_traces = v != "false",
                "tab_trace_limit" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.tab_trace_limit = n.clamp(TAB_TRACE_MIN, TAB_TRACE_MAX);
                    }
                }
                "tab_trace_color" => {
                    if let Some(c) = theme::parse_hex(v) {
                        s.tab_trace_color = c;
                    }
                }
                "toolbar_buttons" => s.toolbar_buttons = parse_toolbar_buttons(v),
                "home_max_cols" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.home_max_cols = n.clamp(HOME_MAX_COLS_MIN, HOME_MAX_COLS_MAX);
                    }
                }
                "home_tile_gap" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.home_tile_gap = n.clamp(HOME_TILE_GAP_MIN, HOME_TILE_GAP_MAX);
                    }
                }
                "home_tile_size" => {
                    if let Some(e) = HomeTileSize::ALL.into_iter().find(|e| e.key() == v) {
                        s.home_tile_size = e;
                    }
                }
                "home_grid_align" => {
                    if let Some(e) = HomeGridAlign::ALL.into_iter().find(|e| e.key() == v) {
                        s.home_grid_align = e;
                    }
                }
                "home_tile_style" => {
                    if let Some(e) = HomeTileStyle::ALL.into_iter().find(|e| e.key() == v) {
                        s.home_tile_style = e;
                    }
                }
                "home_tile_labels" => {
                    if let Some(e) = HomeTileLabels::ALL.into_iter().find(|e| e.key() == v) {
                        s.home_tile_labels = e;
                    }
                }
                "home_tile_radius" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.home_tile_radius = n.clamp(HOME_TILE_RADIUS_MIN, HOME_TILE_RADIUS_MAX);
                    }
                }
                "home_auto_accent" => s.home_auto_accent = v != "false",
                "home_pin_blur" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.home_pin_blur = n.min(HOME_PIN_BLUR_MAX);
                    }
                }
                "vault_lock_minutes" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.vault_lock_minutes = n.min(VAULT_LOCK_MAX);
                    }
                }
                "clipboard_clear_secs" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.clipboard_clear_secs = n.min(CLIPBOARD_CLEAR_MAX);
                    }
                }
                "offer_save_passwords" => s.offer_save_passwords = v != "false",
                "tracking_prevention" => {
                    if let Some(e) = TrackingPrevention::ALL.into_iter().find(|e| e.key() == v) {
                        s.tracking_prevention = e;
                    }
                }
                "incognito_strict_tracking" => s.incognito_strict_tracking = v != "false",
                "clear_cookies_on_exit" => s.clear_cookies_on_exit = v == "true",
                "save_history" => s.save_history = v != "false",
                "clear_history_on_exit" => s.clear_history_on_exit = v == "true",
                "history_display_scope" => {
                    if let Some(sc) = HistoryDisplayScope::from_key(v) {
                        s.history_display_scope = sc;
                    }
                }
                "history_display_limit" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.history_display_limit = n.min(HISTORY_DISPLAY_LIMIT_MAX);
                    }
                }
                "page_menu_mode" => {
                    if let Some(m) = PageMenuMode::from_key(v) {
                        s.page_menu_mode = m;
                    }
                }
                "page_menu_items" => s.page_menu_items = parse_page_menu_items(v),
                "page_menu_density" => {
                    if let Some(d) = ContextMenuDensity::from_key(v) {
                        s.page_menu_style.density = d;
                    }
                }
                "page_menu_radius" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.page_menu_style.corner_radius =
                            n.clamp(CONTEXT_MENU_RADIUS_MIN, CONTEXT_MENU_RADIUS_MAX);
                    }
                }
                "page_menu_icons" => s.page_menu_style.show_icons = v != "false",
                "page_menu_shortcuts" => s.page_menu_style.show_shortcuts = v != "false",
                "page_menu_dividers" => s.page_menu_style.show_dividers = v != "false",
                "tab_menu_enabled" => s.tab_menu_enabled = v != "false",
                "tab_menu_items" => s.tab_menu_items = parse_tab_menu_items(v),
                "tab_menu_density" => {
                    if let Some(d) = ContextMenuDensity::from_key(v) {
                        s.tab_menu_style.density = d;
                    }
                }
                "tab_menu_radius" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.tab_menu_style.corner_radius =
                            n.clamp(CONTEXT_MENU_RADIUS_MIN, CONTEXT_MENU_RADIUS_MAX);
                    }
                }
                "tab_menu_icons" => s.tab_menu_style.show_icons = v != "false",
                "tab_menu_shortcuts" => s.tab_menu_style.show_shortcuts = v != "false",
                "tab_menu_dividers" => s.tab_menu_style.show_dividers = v != "false",
                "check_updates_on_startup" => s.check_updates_on_startup = v != "false",
                "update_popup" => s.update_popup = v != "false",
                "skipped_update_version" => s.skipped_update_version = v.trim().to_string(),
                _ => {}
            }
        }
        if has_hotkey_overrides {
            s.hotkeys = HotkeyBindings::from_overrides(hotkey_overrides);
        }
        s
    }

    pub fn serialize(&self) -> String {
        let mut out = format!(
            "# Параметры Violet\n\
             search = {}\n\
             language = {}\n\
             remember_minutes = {}\n\
             sound_booster = {}\n\
             download_ask_path = {}\n\
             download_display_scope = {}\n\
             download_display_limit = {}\n\
             save_memory = {}\n\
             anim_speed = {}\n\
             backdrop_blur = {}\n\
             settings_height_stretch = {}\n\
             tab_traces = {}\n\
             tab_trace_limit = {}\n\
             tab_trace_color = {}\n\
             toolbar_buttons = {}\n\
             home_max_cols = {}\n\
             home_tile_gap = {}\n\
             home_tile_size = {}\n\
             home_grid_align = {}\n\
             home_tile_style = {}\n\
             home_tile_labels = {}\n\
             home_tile_radius = {}\n\
             home_auto_accent = {}\n\
             home_pin_blur = {}\n\
             restore_tabs = {}\n\
             vault_lock_minutes = {}\n\
             clipboard_clear_secs = {}\n\
             offer_save_passwords = {}\n\
             tracking_prevention = {}\n\
             incognito_strict_tracking = {}\n\
             clear_cookies_on_exit = {}\n\
             save_history = {}\n\
             clear_history_on_exit = {}\n\
             history_display_scope = {}\n\
             history_display_limit = {}\n\
             page_menu_mode = {}\n\
             page_menu_items = {}\n\
             page_menu_density = {}\n\
             page_menu_radius = {}\n\
             page_menu_icons = {}\n\
             page_menu_shortcuts = {}\n\
             page_menu_dividers = {}\n\
             tab_menu_enabled = {}\n\
             tab_menu_items = {}\n\
             tab_menu_density = {}\n\
             tab_menu_radius = {}\n\
             tab_menu_icons = {}\n\
             tab_menu_shortcuts = {}\n\
             tab_menu_dividers = {}\n\
             check_updates_on_startup = {}\n\
             update_popup = {}\n",
            self.search.key(),
            self.lang.key(),
            self.remember_minutes,
            self.sound_booster,
            self.download_ask_path,
            self.download_display_scope.key(),
            self.download_display_limit,
            self.save_memory,
            self.anim_speed.key(),
            self.backdrop_blur,
            self.settings_height_stretch,
            self.tab_traces,
            self.tab_trace_limit,
            theme::format_hex(self.tab_trace_color),
            format_toolbar_buttons(&self.toolbar_buttons),
            self.home_max_cols,
            self.home_tile_gap,
            self.home_tile_size.key(),
            self.home_grid_align.key(),
            self.home_tile_style.key(),
            self.home_tile_labels.key(),
            self.home_tile_radius,
            self.home_auto_accent,
            self.home_pin_blur,
            self.restore_tabs,
            self.vault_lock_minutes,
            self.clipboard_clear_secs,
            self.offer_save_passwords,
            self.tracking_prevention.key(),
            self.incognito_strict_tracking,
            self.clear_cookies_on_exit,
            self.save_history,
            self.clear_history_on_exit,
            self.history_display_scope.key(),
            self.history_display_limit,
            self.page_menu_mode.key(),
            format_page_menu_items(&self.page_menu_items),
            self.page_menu_style.density.key(),
            self.page_menu_style.corner_radius,
            self.page_menu_style.show_icons,
            self.page_menu_style.show_shortcuts,
            self.page_menu_style.show_dividers,
            self.tab_menu_enabled,
            format_tab_menu_items(&self.tab_menu_items),
            self.tab_menu_style.density.key(),
            self.tab_menu_style.corner_radius,
            self.tab_menu_style.show_icons,
            self.tab_menu_style.show_shortcuts,
            self.tab_menu_style.show_dividers,
            self.check_updates_on_startup,
            self.update_popup,
        );
        if !self.download_dir.trim().is_empty() {
            out.push_str("download_dir = ");
            out.push_str(self.download_dir.trim());
            out.push('\n');
        }
        if !self.skipped_update_version.trim().is_empty() {
            out.push_str("skipped_update_version = ");
            out.push_str(self.skipped_update_version.trim());
            out.push('\n');
        }
        for (action_key, value) in self.hotkeys.serialize_overrides() {
            out.push_str("hotkey.");
            out.push_str(action_key);
            out.push_str(" = ");
            out.push_str(&value);
            out.push('\n');
        }
        out
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, self.serialize());
    }

    /// Добавляет кнопку в конец панели справа от адресной строки или убирает её, если она уже есть.
    /// Возвращает `true`, если кнопка теперь показана.
    pub fn toggle_toolbar_button(&mut self, btn: ToolbarButton) -> bool {
        if let Some(pos) = self.toolbar_buttons.iter().position(|&b| b == btn) {
            self.toolbar_buttons.remove(pos);
            false
        } else {
            self.toolbar_buttons.push(btn);
            true
        }
    }

    /// Сдвигает активную кнопку панели влево (`delta < 0`) или вправо (`delta > 0`).
    pub fn move_toolbar_button(&mut self, btn: ToolbarButton, delta: i32) -> bool {
        let Some(pos) = self.toolbar_buttons.iter().position(|&b| b == btn) else {
            return false;
        };
        let next = pos as isize + delta.signum() as isize;
        if next < 0 || next as usize >= self.toolbar_buttons.len() || next as usize == pos {
            return false;
        }
        self.toolbar_buttons.swap(pos, next as usize);
        true
    }

    /// Убирает все кнопки справа от адресной строки (значение по умолчанию).
    pub fn clear_toolbar_buttons(&mut self) -> bool {
        if self.toolbar_buttons.is_empty() {
            return false;
        }
        self.toolbar_buttons.clear();
        true
    }

    // ── Редактирование пунктов контекстного меню страницы ──

    pub fn toggle_page_menu_item(&mut self, item: PageMenuItem) -> bool {
        if let Some(pos) = self.page_menu_items.iter().position(|&x| x == item) {
            self.page_menu_items.remove(pos);
            false
        } else {
            self.page_menu_items.push(item);
            true
        }
    }

    pub fn move_page_menu_item(&mut self, item: PageMenuItem, delta: i32) -> bool {
        let Some(pos) = self.page_menu_items.iter().position(|&x| x == item) else {
            return false;
        };
        let next = pos as isize + delta.signum() as isize;
        if next < 0 || next as usize >= self.page_menu_items.len() || next as usize == pos {
            return false;
        }
        self.page_menu_items.swap(pos, next as usize);
        true
    }

    pub fn enable_all_page_menu_items(&mut self) -> bool {
        let mut changed = false;
        for item in PageMenuItem::ALL {
            if !self.page_menu_items.contains(&item) {
                self.page_menu_items.push(item);
                changed = true;
            }
        }
        changed
    }

    pub fn clear_page_menu_items(&mut self) -> bool {
        if self.page_menu_items.is_empty() {
            return false;
        }
        self.page_menu_items.clear();
        true
    }

    pub fn reset_page_menu_items(&mut self) -> bool {
        if self.page_menu_items == PageMenuItem::DEFAULTS {
            return false;
        }
        self.page_menu_items = PageMenuItem::DEFAULTS.to_vec();
        true
    }

    pub fn is_page_menu_default(&self) -> bool {
        self.page_menu_items == PageMenuItem::DEFAULTS
    }

    // ── Редактирование пунктов контекстного меню верхних вкладок ──

    pub fn toggle_tab_menu_item(&mut self, item: TabMenuItem) -> bool {
        if let Some(pos) = self.tab_menu_items.iter().position(|&x| x == item) {
            self.tab_menu_items.remove(pos);
            false
        } else {
            self.tab_menu_items.push(item);
            true
        }
    }

    pub fn move_tab_menu_item(&mut self, item: TabMenuItem, delta: i32) -> bool {
        let Some(pos) = self.tab_menu_items.iter().position(|&x| x == item) else {
            return false;
        };
        let next = pos as isize + delta.signum() as isize;
        if next < 0 || next as usize >= self.tab_menu_items.len() || next as usize == pos {
            return false;
        }
        self.tab_menu_items.swap(pos, next as usize);
        true
    }

    pub fn enable_all_tab_menu_items(&mut self) -> bool {
        let mut changed = false;
        for item in TabMenuItem::ALL {
            if !self.tab_menu_items.contains(&item) {
                self.tab_menu_items.push(item);
                changed = true;
            }
        }
        changed
    }

    pub fn clear_tab_menu_items(&mut self) -> bool {
        if self.tab_menu_items.is_empty() {
            return false;
        }
        self.tab_menu_items.clear();
        true
    }

    pub fn reset_tab_menu_items(&mut self) -> bool {
        if self.tab_menu_items == TabMenuItem::DEFAULTS {
            return false;
        }
        self.tab_menu_items = TabMenuItem::DEFAULTS.to_vec();
        true
    }

    pub fn is_tab_menu_default(&self) -> bool {
        self.tab_menu_items == TabMenuItem::DEFAULTS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_ini_roundtrips_language_and_preserves_defaults() {
        let mut s = Settings::default();
        assert_eq!(s.lang, Lang::Ru);

        s.lang = Lang::En;
        s.search = Search::Yandex;
        s.remember_minutes = 15;
        s.vault_lock_minutes = 30;
        s.clipboard_clear_secs = 45;
        s.offer_save_passwords = false;
        s.tracking_prevention = TrackingPrevention::Strict;
        s.clear_cookies_on_exit = true;
        s.save_history = false;
        s.clear_history_on_exit = true;
        s.tab_traces = false;
        s.tab_trace_limit = 9;
        s.tab_trace_color = 0x4CD8E8;
        s.settings_height_stretch = 170;
        let ini = s.serialize();
        let loaded = Settings::parse(&ini);
        assert_eq!(loaded.lang, Lang::En);
        assert_eq!(loaded.search, Search::Yandex);
        assert_eq!(loaded.remember_minutes, 15);
        assert_eq!(loaded.vault_lock_minutes, 30);
        assert_eq!(loaded.clipboard_clear_secs, 45);
        assert!(!loaded.offer_save_passwords);
        assert_eq!(loaded.tracking_prevention, TrackingPrevention::Strict);
        assert!(loaded.clear_cookies_on_exit);
        assert!(!loaded.save_history);
        assert!(loaded.clear_history_on_exit);
        assert!(!loaded.tab_traces);
        assert_eq!(loaded.tab_trace_limit, 9);
        assert_eq!(loaded.tab_trace_color, 0x4CD8E8);
        assert_eq!(loaded.settings_height_stretch, 170);

        // Старый settings.ini без новых полей безопасно использует значения по умолчанию
        let legacy = Settings::parse("search = bing\n");
        assert_eq!(legacy.lang, Lang::Ru);
        assert_eq!(legacy.settings_height_stretch, 0);
        assert_eq!(legacy.vault_lock_minutes, 15);
        assert_eq!(legacy.clipboard_clear_secs, 30);
        assert!(legacy.offer_save_passwords);
        assert_eq!(legacy.tracking_prevention, TrackingPrevention::Balanced);
        assert!(!legacy.clear_cookies_on_exit);
        assert!(legacy.save_history);
        assert!(!legacy.clear_history_on_exit);
        assert!(legacy.tab_traces);
        assert_eq!(legacy.tab_trace_limit, 5);
        assert_eq!(legacy.tab_trace_color, theme::ACCENT_RGB);
        assert!(legacy.hotkeys.is_all_default());
        assert_eq!(Settings::parse("language = unknown\n").lang, Lang::Ru);
        assert_eq!(Settings::parse("tab_trace_limit = 0\n").tab_trace_limit, TAB_TRACE_MIN);
        assert_eq!(Settings::parse("tab_trace_limit = 999\n").tab_trace_limit, TAB_TRACE_MAX);
        assert_eq!(Settings::parse("tab_trace_color = invalid\n").tab_trace_color, TAB_TRACE_DEFAULT_COLOR);
        assert_eq!(
            Settings::parse("settings_height_stretch = 9999\n").settings_height_stretch,
            SETTINGS_HEIGHT_STRETCH_MAX
        );
        assert_eq!(Settings::parse("settings_height_stretch = invalid\n").settings_height_stretch, 0);
        assert_eq!(SettingsHeight::index_for_stretch(0), Some(0));
        assert_eq!(SettingsHeight::index_for_stretch(25), Some(1));
        assert_eq!(SettingsHeight::index_for_stretch(60), Some(2));
        assert_eq!(SettingsHeight::index_for_stretch(100), Some(3));
        assert_eq!(SettingsHeight::index_for_stretch(20), None);
        assert_eq!(SettingsHeight::index_for_stretch(170), None);
        assert!((settings_panel_max_height(0) - 540.0).abs() < 0.01);
        assert!((settings_panel_max_height(20) - 648.0).abs() < 0.01);
        assert!((settings_panel_max_height(170) - 1458.0).abs() < 0.01);
    }

    #[test]
    fn settings_ini_roundtrips_custom_and_unbound_hotkeys() {
        use winit::keyboard::KeyCode;

        let mut s = Settings::default();
        // При умолчаниях в INI не пишутся лишние строки hotkey.*
        assert!(!s.serialize().contains("hotkey."));

        let alt_n = hotkeys::KeyCombo::new(false, false, true, KeyCode::KeyN);
        let f6 = hotkeys::KeyCombo::new(false, false, false, KeyCode::F6);
        s.hotkeys.assign(Action::NewTab, Some(0), alt_n);
        s.hotkeys.assign(Action::NewTab, None, f6);
        s.hotkeys.remove(Action::Cookies, 0);

        let ini = s.serialize();
        assert!(ini.contains("hotkey.new_tab = Alt+N; F6"));
        assert!(ini.contains("hotkey.cookies = none"));

        let loaded = Settings::parse(&ini);
        assert_eq!(loaded.hotkeys.combos(Action::NewTab), &[alt_n, f6]);
        assert!(loaded.hotkeys.combos(Action::Cookies).is_empty());
        assert!(loaded.hotkeys.is_default(Action::CloseTab));
    }

    #[test]
    fn toolbar_buttons_default_empty_roundtrip_and_edit_operations() {
        let mut s = Settings::default();
        assert!(s.toolbar_buttons.is_empty());
        assert!(s.serialize().contains("toolbar_buttons = none"));
        assert!(Settings::parse("search = google\n").toolbar_buttons.is_empty());
        assert!(Settings::parse("toolbar_buttons = none\n").toolbar_buttons.is_empty());

        // Добавление, перестановка, удаление и дедупликация
        assert!(s.toggle_toolbar_button(ToolbarButton::Cookies));
        assert!(s.toggle_toolbar_button(ToolbarButton::Passwords));
        assert!(s.toggle_toolbar_button(ToolbarButton::Extensions));
        assert_eq!(
            s.toolbar_buttons,
            vec![ToolbarButton::Cookies, ToolbarButton::Passwords, ToolbarButton::Extensions]
        );

        assert!(!s.move_toolbar_button(ToolbarButton::Cookies, -1));
        assert!(s.move_toolbar_button(ToolbarButton::Extensions, -1));
        assert_eq!(
            s.toolbar_buttons,
            vec![ToolbarButton::Cookies, ToolbarButton::Extensions, ToolbarButton::Passwords]
        );
        assert!(s.move_toolbar_button(ToolbarButton::Cookies, 1));
        assert_eq!(
            s.toolbar_buttons,
            vec![ToolbarButton::Extensions, ToolbarButton::Cookies, ToolbarButton::Passwords]
        );

        let ini = s.serialize();
        assert!(ini.contains("toolbar_buttons = extensions, cookies, passwords"));
        let loaded = Settings::parse(&ini);
        assert_eq!(loaded.toolbar_buttons, s.toolbar_buttons);

        // Неизвестные значения и дубли безопасно игнорируются
        let parsed = parse_toolbar_buttons("cookies, unknown, passwords, cookies; settings");
        assert_eq!(parsed, vec![ToolbarButton::Cookies, ToolbarButton::Passwords, ToolbarButton::Settings]);

        assert!(!s.toggle_toolbar_button(ToolbarButton::Cookies));
        assert_eq!(s.toolbar_buttons, vec![ToolbarButton::Extensions, ToolbarButton::Passwords]);
        assert!(s.clear_toolbar_buttons());
        assert!(s.toolbar_buttons.is_empty());
        assert!(!s.clear_toolbar_buttons());
    }

    #[test]
    fn home_speed_dial_settings_roundtrip_and_clamp() {
        let mut s = Settings::default();
        assert_eq!(s.home_max_cols, HOME_MAX_COLS_DEFAULT);
        assert_eq!(s.home_tile_gap, HOME_TILE_GAP_DEFAULT);
        assert_eq!(s.home_tile_size, HomeTileSize::Medium);
        assert_eq!(s.home_grid_align, HomeGridAlign::Center);
        assert_eq!(s.home_tile_style, HomeTileStyle::Cards);
        assert_eq!(s.home_tile_labels, HomeTileLabels::WithUrl);
        assert_eq!(s.home_tile_radius, HOME_TILE_RADIUS_DEFAULT);
        assert!(s.home_auto_accent);
        assert_eq!(s.home_pin_blur, HOME_PIN_BLUR_DEFAULT);

        s.home_max_cols = 8;
        s.home_tile_gap = 28;
        s.home_tile_size = HomeTileSize::Large;
        s.home_grid_align = HomeGridAlign::Left;
        s.home_tile_style = HomeTileStyle::Compact;
        s.home_tile_labels = HomeTileLabels::Hidden;
        s.home_tile_radius = 22;
        s.home_auto_accent = false;
        s.home_pin_blur = 35;

        let ini = s.serialize();
        let loaded = Settings::parse(&ini);
        assert_eq!(loaded.home_max_cols, 8);
        assert_eq!(loaded.home_tile_gap, 28);
        assert_eq!(loaded.home_tile_size, HomeTileSize::Large);
        assert_eq!(loaded.home_grid_align, HomeGridAlign::Left);
        assert_eq!(loaded.home_tile_style, HomeTileStyle::Compact);
        assert_eq!(loaded.home_tile_labels, HomeTileLabels::Hidden);
        assert_eq!(loaded.home_tile_radius, 22);
        assert!(!loaded.home_auto_accent);
        assert_eq!(loaded.home_pin_blur, 35);

        let clamped = Settings::parse(
            "home_max_cols = 99\n\
             home_tile_gap = 1\n\
             home_tile_radius = 500\n\
             home_pin_blur = 250\n\
             home_tile_style = unknown\n",
        );
        assert_eq!(clamped.home_max_cols, HOME_MAX_COLS_MAX);
        assert_eq!(clamped.home_tile_gap, HOME_TILE_GAP_MIN);
        assert_eq!(clamped.home_tile_radius, HOME_TILE_RADIUS_MAX);
        assert!(clamped.home_auto_accent);
        assert_eq!(clamped.home_pin_blur, HOME_PIN_BLUR_MAX);
        assert_eq!(clamped.home_tile_style, HomeTileStyle::Cards);
    }

    #[test]
    fn context_menu_settings_roundtrip_clamp_and_edit_operations() {
        let mut s = Settings::default();
        assert_eq!(s.page_menu_mode, PageMenuMode::Violet);
        assert!(s.is_page_menu_default());
        assert!(s.tab_menu_enabled);
        assert!(s.is_tab_menu_default());

        // Независимая кастомизация страницы и вкладок
        s.page_menu_mode = PageMenuMode::System;
        s.page_menu_style.density = ContextMenuDensity::Compact;
        s.page_menu_style.corner_radius = 4;
        s.page_menu_style.show_icons = false;
        s.page_menu_style.show_shortcuts = false;
        s.page_menu_style.show_dividers = false;
        s.page_menu_items = vec![PageMenuItem::Inspect, PageMenuItem::Copy];

        s.tab_menu_enabled = false;
        s.tab_menu_style.density = ContextMenuDensity::Comfortable;
        s.tab_menu_style.corner_radius = 18;
        s.tab_menu_style.show_icons = true;
        s.tab_menu_style.show_shortcuts = false;
        s.tab_menu_style.show_dividers = true;
        s.tab_menu_items = vec![TabMenuItem::Duplicate, TabMenuItem::CloseTab];

        let ini = s.serialize();
        let loaded = Settings::parse(&ini);
        assert_eq!(loaded.page_menu_mode, PageMenuMode::System);
        assert_eq!(loaded.page_menu_style, s.page_menu_style);
        assert_eq!(loaded.page_menu_items, vec![PageMenuItem::Inspect, PageMenuItem::Copy]);
        assert!(!loaded.tab_menu_enabled);
        assert_eq!(loaded.tab_menu_style, s.tab_menu_style);
        assert_eq!(loaded.tab_menu_items, vec![TabMenuItem::Duplicate, TabMenuItem::CloseTab]);

        // Операции редактирования и перестановки
        assert!(s.move_page_menu_item(PageMenuItem::Copy, -1));
        assert_eq!(s.page_menu_items, vec![PageMenuItem::Copy, PageMenuItem::Inspect]);
        assert!(!s.move_page_menu_item(PageMenuItem::Copy, -1));
        assert!(s.enable_all_page_menu_items());
        assert_eq!(s.page_menu_items.len(), PageMenuItem::COUNT);
        assert!(s.clear_page_menu_items());
        assert!(s.page_menu_items.is_empty());
        assert!(s.reset_page_menu_items());
        assert!(s.is_page_menu_default());

        assert!(s.move_tab_menu_item(TabMenuItem::CloseTab, -1));
        assert_eq!(s.tab_menu_items, vec![TabMenuItem::CloseTab, TabMenuItem::Duplicate]);
        assert!(s.enable_all_tab_menu_items());
        assert_eq!(s.tab_menu_items.len(), TabMenuItem::COUNT);
        assert!(s.clear_tab_menu_items());
        assert!(s.tab_menu_items.is_empty());
        assert!(s.reset_tab_menu_items());
        assert!(s.is_tab_menu_default());

        // Валидация диапазонов и legacy INI
        let clamped = Settings::parse(
            "page_menu_radius = 999\n\
             tab_menu_radius = 999\n\
             page_menu_mode = invalid\n\
             page_menu_density = bogus\n\
             tab_menu_items = none\n",
        );
        assert_eq!(clamped.page_menu_style.corner_radius, CONTEXT_MENU_RADIUS_MAX);
        assert_eq!(clamped.tab_menu_style.corner_radius, CONTEXT_MENU_RADIUS_MAX);
        assert_eq!(clamped.page_menu_mode, PageMenuMode::Violet);
        assert_eq!(clamped.page_menu_style.density, ContextMenuDensity::Normal);
        assert!(clamped.tab_menu_items.is_empty());
    }

    #[test]
    fn update_settings_roundtrip_and_preserve_legacy_defaults() {
        let mut s = Settings::default();
        assert!(s.check_updates_on_startup);
        assert!(s.update_popup);
        assert!(s.skipped_update_version.is_empty());
        assert!(!s.serialize().contains("skipped_update_version"));

        s.check_updates_on_startup = false;
        s.update_popup = false;
        s.skipped_update_version = "0.4.0".into();
        let ini = s.serialize();
        let loaded = Settings::parse(&ini);
        assert!(!loaded.check_updates_on_startup);
        assert!(!loaded.update_popup);
        assert_eq!(loaded.skipped_update_version, "0.4.0");

        let legacy = Settings::parse("search = google\n");
        assert!(legacy.check_updates_on_startup);
        assert!(legacy.update_popup);
        assert!(legacy.skipped_update_version.is_empty());
    }

    #[test]
    fn downloads_and_history_display_settings_roundtrip_and_step() {
        let mut s = Settings::default();
        assert!(s.download_dir.is_empty());
        assert!(!s.download_ask_path);
        assert_eq!(s.download_display_scope, HistoryDisplayScope::All);
        assert_eq!(s.download_display_limit, 0);
        assert_eq!(s.history_display_scope, HistoryDisplayScope::All);
        assert_eq!(s.history_display_limit, 0);
        assert!(!s.serialize().contains("download_dir"));

        s.download_dir = r"D:\MyDownloads".into();
        s.download_ask_path = true;
        s.download_display_scope = HistoryDisplayScope::TodayOnly;
        s.download_display_limit = 10;
        s.history_display_scope = HistoryDisplayScope::TodayOnly;
        s.history_display_limit = 25;
        s.toggle_toolbar_button(ToolbarButton::Downloads);

        let ini = s.serialize();
        let loaded = Settings::parse(&ini);
        assert_eq!(loaded.download_dir, r"D:\MyDownloads");
        assert!(loaded.download_ask_path);
        assert_eq!(loaded.download_display_scope, HistoryDisplayScope::TodayOnly);
        assert_eq!(loaded.download_display_limit, 10);
        assert_eq!(loaded.history_display_scope, HistoryDisplayScope::TodayOnly);
        assert_eq!(loaded.history_display_limit, 25);
        assert_eq!(loaded.toolbar_buttons, vec![ToolbarButton::Downloads]);

        // Валидация крайних значений и legacy INI
        let clamped = Settings::parse(
            "download_display_scope = invalid\n\
             download_display_limit = 9999\n\
             history_display_scope = bogus\n\
             history_display_limit = 9999\n",
        );
        assert_eq!(clamped.download_display_scope, HistoryDisplayScope::All);
        assert_eq!(clamped.download_display_limit, DOWNLOAD_DISPLAY_LIMIT_MAX);
        assert_eq!(clamped.history_display_scope, HistoryDisplayScope::All);
        assert_eq!(clamped.history_display_limit, HISTORY_DISPLAY_LIMIT_MAX);

        assert_eq!(step_display_limit(0, 1, HISTORY_DISPLAY_LIMIT_STEPS), 5);
        assert_eq!(step_display_limit(5, 1, HISTORY_DISPLAY_LIMIT_STEPS), 10);
        assert_eq!(step_display_limit(10, -1, HISTORY_DISPLAY_LIMIT_STEPS), 5);
        assert_eq!(step_display_limit(5, -1, HISTORY_DISPLAY_LIMIT_STEPS), 0);
        assert_eq!(step_display_limit(0, -1, HISTORY_DISPLAY_LIMIT_STEPS), 0);
        assert_eq!(step_display_limit(12, 1, DOWNLOAD_DISPLAY_LIMIT_STEPS), 15);
        assert_eq!(step_display_limit(12, -1, DOWNLOAD_DISPLAY_LIMIT_STEPS), 10);
    }

    #[test]
    fn incognito_settings_and_toolbar_button_roundtrip() {
        let mut s = Settings::default();
        assert!(s.incognito_strict_tracking);
        s.incognito_strict_tracking = false;
        assert!(s.toggle_toolbar_button(ToolbarButton::Incognito));

        let ini = s.serialize();
        assert!(ini.contains("incognito_strict_tracking = false"));
        assert!(ini.contains("toolbar_buttons = incognito"));

        let loaded = Settings::parse(&ini);
        assert!(!loaded.incognito_strict_tracking);
        assert_eq!(loaded.toolbar_buttons, vec![ToolbarButton::Incognito]);

        // Legacy settings.ini без incognito_strict_tracking по умолчанию включает строгую защиту
        assert!(Settings::parse("search = google\n").incognito_strict_tracking);
    }

    #[test]
    fn sound_booster_setting_defaults_enabled_and_roundtrips() {
        let mut s = Settings::default();
        assert!(s.sound_booster);
        assert!(s.serialize().contains("sound_booster = true"));

        s.sound_booster = false;
        let ini = s.serialize();
        assert!(ini.contains("sound_booster = false"));
        assert!(!Settings::parse(&ini).sound_booster);

        // Legacy settings.ini без ключа sound_booster оставляет усилитель звука включённым
        assert!(Settings::parse("search = google\n").sound_booster);
    }
}
