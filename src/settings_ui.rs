//! Окно параметров: прямоугольная панель по центру поверх размытого браузера.
//!
//! Структура двухуровневая:
//! - слева — разделы (`Section`: Общие, Внешний вид, Производительность, Горячие клавиши);
//! - справа — подразделы (`Group`), оформленные заголовком и сгруппированной карточкой.
//!
//! Параметр всегда принадлежит конкретному подразделу `Group` внутри `Section` (см. правила
//! в `AGENTS.md`). Поиск находит параметры автоматически по названию, подписи, разделу,
//! подразделу и вариантам, а результаты группирует по «Раздел · Подраздел».

use std::time::Duration;

use glyphon::FontSystem;

use crate::anim::{FAST, NORMAL};
use crate::browser::{TAB_TRACE_WIDTH_FRAC, tab_trace_alpha};
use crate::context_menu::{
    CONTEXT_MENU_RADIUS_MAX, CONTEXT_MENU_RADIUS_MIN, ContextMenuDensity, ContextMenuScope,
    ContextMenuStyle, PageMenuItem, PageMenuMode, TabMenuItem,
};
use crate::downloads::download_dir_subtitle;
use crate::gfx::{Quad, Text};
use crate::hotkeys::{Action, ActionGroup, KeyCombo, MAX_BINDINGS_PER_ACTION};
use crate::i18n::{self, Lang};
use crate::panel::{
    ChromeCfg, Font, ICON_CLEAR, Lay, ListGeom, MenuKind, Panel, Place, Q, R, SIDE, TL, anim_id, norm, vcut,
};
use crate::settings::{
    AnimSpeed, CLIPBOARD_CLEAR_MAX, DOWNLOAD_DISPLAY_LIMIT_STEPS, HISTORY_DISPLAY_LIMIT_STEPS,
    HOME_MAX_COLS_MAX, HOME_MAX_COLS_MIN, HOME_PIN_BLUR_MAX, HOME_TILE_GAP_MAX, HOME_TILE_GAP_MIN,
    HOME_TILE_RADIUS_MAX, HOME_TILE_RADIUS_MIN, HistoryDisplayScope, HomeGridAlign, HomeTileLabels,
    HomeTileSize, HomeTileStyle, REMEMBER_MAX, SETTINGS_HEIGHT_STRETCH_MAX, Search, Settings,
    SettingsHeight, TAB_TRACE_MAX, TAB_TRACE_MIN, TAB_TRACE_PRESETS, ToolbarButton,
    TrackingPrevention, VAULT_LOCK_MAX, format_display_limit, settings_panel_max_height,
};
use crate::theme::{self, Rgba, mix, with_alpha};
use crate::updater::{CURRENT_VERSION, UpdatePhase, UpdateState, format_bytes};

const ICON_ADD: &str = "\u{E710}";
const ICON_RESET: &str = "\u{E7A7}";
const ICON_TRASH: &str = "\u{E74D}";
const ICON_CHECK: &str = "\u{E73E}";
const ICON_LEFT: &str = "\u{E76B}";
const ICON_RIGHT: &str = "\u{E76C}";
const ICON_UP: &str = "\u{E70E}";
const ICON_DOWN: &str = "\u{E70D}";
const ICON_BACK: &str = "\u{E72B}";
const ICON_FWD: &str = "\u{E72A}";
const ICON_RELOAD: &str = "\u{E72C}";
const ICON_LOCK: &str = "\u{E72E}";
const ICON_DOWNLOAD: &str = "\u{E896}";
const ICON_WARN: &str = "\u{E7BA}";

const GOOD_GREEN: Rgba = [0.40, 0.84, 0.58, 1.0];
const ERR_RED: Rgba = [0.96, 0.42, 0.48, 1.0];

/// Разделы бокового меню параметров (порядок зафиксирован в правилах `AGENTS.md`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    General,
    Appearance,
    Performance,
    Privacy,
    ContextMenu,
    Hotkeys,
    About,
}

impl Section {
    pub const ALL: [Section; 7] = [
        Section::General,
        Section::Appearance,
        Section::Performance,
        Section::Privacy,
        Section::ContextMenu,
        Section::Hotkeys,
        Section::About,
    ];

    pub const fn title(self, lang: Lang) -> &'static str {
        match self {
            Section::General => lang.pick("Общие", "General"),
            Section::Appearance => lang.pick("Внешний вид", "Appearance"),
            Section::Performance => lang.pick("Производительность", "Performance"),
            Section::Privacy => lang.pick("Приватность", "Privacy"),
            Section::ContextMenu => lang.pick("Контекстное меню", "Context menu"),
            Section::Hotkeys => lang.pick("Горячие клавиши", "Shortcuts"),
            Section::About => lang.pick("О браузере", "About"),
        }
    }

    pub const fn titles(lang: Lang) -> [&'static str; 7] {
        [
            Section::General.title(lang),
            Section::Appearance.title(lang),
            Section::Performance.title(lang),
            Section::Privacy.title(lang),
            Section::ContextMenu.title(lang),
            Section::Hotkeys.title(lang),
            Section::About.title(lang),
        ]
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Section::General)
    }
}

const GROUP_GAP: f32 = 16.0;
const GROUP_HEAD_H: f32 = 24.0;
const CARD_PAD: f32 = 12.0;
const CARD_RADIUS: f32 = 10.0;
const LIST_BOTTOM_PAD: f32 = 12.0;
const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.028];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.06];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.05];

/// Какой параметр меняет элемент управления.
/// Каждый вариант обязан быть в `Field::ALL` и ровно один раз встречаться в `section_groups`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    // Общие
    Search,
    RestoreTabs,
    Autostart,
    Language,
    Remember,
    SoundBooster,
    DownloadDir,
    DownloadAskPath,
    DownloadDisplayScope,
    DownloadDisplayLimit,
    ManageDownloads,
    // Внешний вид
    BackdropBlur,
    SettingsHeight,
    SettingsHeightStretch,
    AnimSpeed,
    TabTraces,
    TabTraceLimit,
    TabTraceColor,
    ToolbarButtons,
    HomeMaxCols,
    HomeTileGap,
    HomeTileSize,
    HomeGridAlign,
    HomeTileStyle,
    HomeTileLabels,
    HomeTileRadius,
    HomeAutoAccent,
    HomePinBlur,
    // Производительность
    SaveMemory,
    // Приватность
    TrackingPrevention,
    OpenIncognito,
    IncognitoStrictTracking,
    ClearCookiesOnExit,
    ManageCookies,
    SitePermissions,
    SaveHistory,
    ClearHistoryOnExit,
    HistoryDisplayScope,
    HistoryDisplayLimit,
    ManageHistory,
    VaultLock,
    ClipboardClear,
    OfferSavePasswords,
    ManagePasswords,
    // Контекстное меню (ПКМ): отдельно для страницы и отдельно для верхних вкладок
    PageMenuMode,
    PageMenuItems,
    PageMenuDensity,
    PageMenuRadius,
    PageMenuIcons,
    PageMenuShortcuts,
    PageMenuDividers,
    TabMenuEnabled,
    TabMenuItems,
    TabMenuDensity,
    TabMenuRadius,
    TabMenuIcons,
    TabMenuShortcuts,
    TabMenuDividers,
    // О браузере
    CheckUpdates,
    CheckUpdatesOnStartup,
    UpdatePopup,
}

impl Field {
    #[cfg(test)]
    const ALL: [Field; 61] = [
        Field::Search,
        Field::RestoreTabs,
        Field::Autostart,
        Field::Language,
        Field::Remember,
        Field::SoundBooster,
        Field::DownloadDir,
        Field::DownloadAskPath,
        Field::DownloadDisplayScope,
        Field::DownloadDisplayLimit,
        Field::ManageDownloads,
        Field::BackdropBlur,
        Field::SettingsHeight,
        Field::SettingsHeightStretch,
        Field::AnimSpeed,
        Field::TabTraces,
        Field::TabTraceLimit,
        Field::TabTraceColor,
        Field::ToolbarButtons,
        Field::HomeMaxCols,
        Field::HomeTileGap,
        Field::HomeTileSize,
        Field::HomeGridAlign,
        Field::HomeTileStyle,
        Field::HomeTileLabels,
        Field::HomeTileRadius,
        Field::HomeAutoAccent,
        Field::HomePinBlur,
        Field::SaveMemory,
        Field::TrackingPrevention,
        Field::OpenIncognito,
        Field::IncognitoStrictTracking,
        Field::ClearCookiesOnExit,
        Field::ManageCookies,
        Field::SitePermissions,
        Field::SaveHistory,
        Field::ClearHistoryOnExit,
        Field::HistoryDisplayScope,
        Field::HistoryDisplayLimit,
        Field::ManageHistory,
        Field::VaultLock,
        Field::ClipboardClear,
        Field::OfferSavePasswords,
        Field::ManagePasswords,
        Field::PageMenuMode,
        Field::PageMenuItems,
        Field::PageMenuDensity,
        Field::PageMenuRadius,
        Field::PageMenuIcons,
        Field::PageMenuShortcuts,
        Field::PageMenuDividers,
        Field::TabMenuEnabled,
        Field::TabMenuItems,
        Field::TabMenuDensity,
        Field::TabMenuRadius,
        Field::TabMenuIcons,
        Field::TabMenuShortcuts,
        Field::TabMenuDividers,
        Field::CheckUpdates,
        Field::CheckUpdatesOnStartup,
        Field::UpdatePopup,
    ];
}

/// Какой ползунок сейчас перетаскивает пользователь
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DragTarget {
    Slider(Field),
    /// Ползунок канала HSV (0 = оттенок, 1 = насыщенность, 2 = яркость)
    ColorChannel(Field, u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UiHit {
    None,
    /// Мимо панели — закрыть
    Outside,
    /// По панели, но не по элементу
    Panel,
    Section(usize),
    SwitchMenu(MenuKind),
    Choice(Field, usize),
    Toggle(Field),
    Step(Field, i32),
    Slider(Field),
    /// Поле ручного ввода числа (например, процент вытянутости окна параметров)
    NumberInput(Field),
    /// Выбор готового цвета из палитры пресетов
    ColorPreset(Field, usize),
    /// Раскрыть или скрыть встроенный подбор произвольного цвета (HSV)
    ColorCustom(Field),
    /// Ползунок канала HSV (0 = оттенок, 1 = насыщенность, 2 = яркость)
    ColorSlider(Field, u8),
    /// Добавить или убрать кнопку справа от адресной строки
    ToolbarButtonToggle(ToolbarButton),
    /// Переместить активную кнопку панели влево (-1) или вправо (+1)
    ToolbarButtonMove(ToolbarButton, i32),
    /// Убрать все кнопки справа от адресной строки
    ToolbarButtonsClear,
    /// Раскрыть или свернуть встроенный редактор пунктов контекстного меню
    ContextMenuExpand(ContextMenuScope),
    /// Включить или скрыть пункт контекстного меню (индекс в `PageMenuItem::ALL` / `TabMenuItem::ALL`)
    ContextMenuItemToggle(ContextMenuScope, usize),
    /// Переместить активный пункт контекстного меню вверх (-1) или вниз (+1)
    ContextMenuItemMove(ContextMenuScope, usize, i32),
    /// Включить все пункты контекстного меню
    ContextMenuEnableAll(ContextMenuScope),
    /// Скрыть все пункты контекстного меню
    ContextMenuClear(ContextMenuScope),
    /// Сбросить состав и порядок пунктов к умолчанию
    ContextMenuReset(ContextMenuScope),
    Button(Field),
    /// Сбросить папку загрузок к системной папке «Загрузки» по умолчанию
    ResetDownloadDir,
    /// Запустить загрузку и установку доступного обновления
    UpdateInstall,
    /// Отменить активную загрузку обновления
    UpdateCancel,
    /// Клик по сочетанию клавиш (или по «Не назначено» при slot = None) — начать запись
    HotkeySlot(Action, Option<usize>),
    /// Кнопка «+» — добавить второе сочетание для действия
    HotkeyAdd(Action),
    /// Удалить редактируемое сочетание
    HotkeyClear(Action, usize),
    /// Отменить запись сочетания
    HotkeyCancel,
    /// Сбросить сочетания конкретного действия к умолчанию
    HotkeyReset(Action),
    /// Сбросить все сочетания к умолчанию (кнопка в шапке раздела)
    HotkeyResetAll,
    /// Закрыть плашку уведомления
    CloseNotice,
    /// Поле поиска
    SearchBox,
    /// Крестик «очистить поиск»
    ClearSearch,
}

impl UiHit {
    pub fn clickable(self) -> bool {
        !matches!(self, UiHit::None | UiHit::Outside | UiHit::Panel)
    }
}

// ─────────── Содержимое разделов и подразделов ───────────

enum Ctl {
    /// Варианты и выбранный индекс (`None`, если задано произвольное значение вне пресетов)
    Choice(Field, Vec<&'static str>, Option<usize>),
    Toggle(Field, bool),
    /// Значение, можно уменьшить, можно увеличить
    Step(Field, String, bool, bool),
    /// Ползунок: положение 0..1 и подпись значения
    Slider(Field, f32, String),
    /// Ползунок + поле ручного ввода числа (например, «+20%» или «+170%»)
    SliderInput {
        field: Field,
        norm: f32,
        value: u32,
        prefix: &'static str,
        suffix: &'static str,
    },
    /// Выбор цвета: текущее значение (`0xRRGGBB`), палитра пресетов и число вкладок для предпросмотра
    Color { field: Field, rgb: u32, presets: &'static [u32], preview_count: u32 },
    /// Редактор кнопок справа от адресной строки (живой предпросмотр + выбор и порядок)
    ToolbarButtons { field: Field, active: Vec<ToolbarButton> },
    /// Раскрываемый редактор состава и порядка пунктов контекстного меню (страницы или вкладок)
    ContextMenuItems { field: Field, scope: ContextMenuScope },
    /// Кнопка действия (например, открыть менеджер cookie)
    Button(Field, &'static str),
    /// Выбор папки с опциональной кнопкой сброса на путь по умолчанию
    FolderButton { field: Field, label: &'static str, has_custom: bool },
    /// Статус версии и кнопки проверки / установки обновлений из GitHub Releases
    UpdateControl(Field),
    /// Редактируемые сочетания клавиш действия
    Keys { action: Action, bindings: Vec<KeyCombo>, is_default: bool },
}

impl Ctl {
    #[cfg(test)]
    fn field(&self) -> Option<Field> {
        match self {
            Ctl::Choice(f, _, _)
            | Ctl::Toggle(f, _)
            | Ctl::Step(f, _, _, _)
            | Ctl::Slider(f, _, _)
            | Ctl::SliderInput { field: f, .. }
            | Ctl::Color { field: f, .. }
            | Ctl::ToolbarButtons { field: f, .. }
            | Ctl::ContextMenuItems { field: f, .. }
            | Ctl::Button(f, _)
            | Ctl::FolderButton { field: f, .. }
            | Ctl::UpdateControl(f) => Some(*f),
            Ctl::Keys { .. } => None,
        }
    }
}

fn format_tab_count(n: u32, lang: Lang) -> String {
    match lang {
        Lang::Ru => {
            let mod10 = n % 10;
            let mod100 = n % 100;
            let word = if mod10 == 1 && mod100 != 11 {
                "вкладка"
            } else if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
                "вкладки"
            } else {
                "вкладок"
            };
            format!("{n} {word}")
        }
        Lang::En => {
            if n == 1 {
                "1 tab".into()
            } else {
                format!("{n} tabs")
            }
        }
    }
}

fn format_tile_count(n: u32, lang: Lang) -> String {
    match lang {
        Lang::Ru => {
            let mod10 = n % 10;
            let mod100 = n % 100;
            let word = if mod10 == 1 && mod100 != 11 {
                "плитка"
            } else if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
                "плитки"
            } else {
                "плиток"
            };
            format!("{n} {word}")
        }
        Lang::En => {
            if n == 1 {
                "1 tile".into()
            } else {
                format!("{n} tiles")
            }
        }
    }
}

struct Row {
    title: &'static str,
    sub: Option<String>,
    /// Невидимые ключевые слова для поиска (например, двуязычный поиск настройки языка)
    keywords: &'static str,
    ctl: Ctl,
}

impl Row {
    fn new(title: &'static str, sub: Option<String>, ctl: Ctl) -> Self {
        Self { title, sub, keywords: "", ctl }
    }

    fn with_keywords(mut self, keywords: &'static str) -> Self {
        self.keywords = keywords;
        self
    }
}

/// Подраздел внутри раздела параметров: заголовок и список строк в общей карточке
#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupPreview {
    HomeGrid,
    HomeStyle,
    PageContextMenu,
    TabContextMenu,
}

struct Group {
    title: String,
    rows: Vec<Row>,
    preview: Option<GroupPreview>,
}

impl Group {
    fn new(title: impl Into<String>, rows: Vec<Row>) -> Self {
        Self { title: title.into(), rows, preview: None }
    }

    fn with_preview(mut self, preview: GroupPreview) -> Self {
        self.preview = Some(preview);
        self
    }
}

fn section_groups(section: Section, s: &Settings) -> Vec<Group> {
    let lang = s.lang;
    match section {
        Section::General => vec![
            Group::new(
                lang.pick("Поиск", "Search"),
                vec![Row::new(
                    lang.pick("Поисковая система", "Search engine"),
                    Some(
                        lang.pick(
                            "Куда отправлять запросы из адресной строки",
                            "Where address bar queries are sent",
                        )
                        .into(),
                    ),
                    Ctl::Choice(
                        Field::Search,
                        Search::ALL.iter().map(|e| e.name(lang)).collect(),
                        Some(Search::ALL.iter().position(|&e| e == s.search).unwrap_or(0)),
                    ),
                )],
            ),
            Group::new(
                lang.pick("Запуск и сеанс", "Startup & session"),
                vec![
                    Row::new(
                        lang.pick("Запоминать вкладки", "Remember tabs"),
                        Some(
                            lang.pick(
                                "При запуске открывать вкладки, оставшиеся с прошлого раза",
                                "Reopen tabs from your previous session on startup",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::RestoreTabs, s.restore_tabs),
                    ),
                    Row::new(
                        #[cfg(target_os = "macos")]
                        lang.pick("Запускать вместе с macOS", "Launch with macOS"),
                        #[cfg(not(target_os = "macos"))]
                        lang.pick("Запускать вместе с Windows", "Launch with Windows"),
                        Some(
                            lang.pick(
                                "Автозапуск браузера при входе в систему",
                                "Start the browser automatically on sign-in",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::Autostart, s.autostart),
                    )
                    .with_keywords("автозапуск запуск старт система windows macos startup autostart login"),
                ],
            ),
            Group::new(
                lang.pick("Язык", "Language"),
                vec![Row::new(
                    lang.pick("Язык интерфейса", "Interface language"),
                    Some(
                        lang.pick(
                            "Меню, вкладки, главная страница и уведомления",
                            "Menus, tabs, home page, and notifications",
                        )
                        .into(),
                    ),
                    Ctl::Choice(
                        Field::Language,
                        Lang::ALL.iter().map(|l| l.name()).collect(),
                        Some(Lang::ALL.iter().position(|&l| l == s.lang).unwrap_or(0)),
                    ),
                )
                .with_keywords("language язык русский английский russian english")],
            ),
            Group::new(
                lang.pick("Меню", "Menus"),
                vec![Row::new(
                    lang.pick("Запоминать раздел меню", "Remember menu section"),
                    Some(
                        lang.pick(
                            "Сколько помнить последний открытый раздел",
                            "How long to remember the last opened section",
                        )
                        .into(),
                    ),
                    Ctl::Step(
                        Field::Remember,
                        if s.remember_minutes == 0 {
                            lang.pick("Не запоминать", "Don't remember").into()
                        } else {
                            match lang {
                                Lang::Ru => format!("{} мин", s.remember_minutes),
                                Lang::En => format!("{} min", s.remember_minutes),
                            }
                        },
                        s.remember_minutes > 0,
                        s.remember_minutes < REMEMBER_MAX,
                    ),
                )],
            ),
            Group::new(
                lang.pick("Звук", "Sound"),
                vec![Row::new(
                    lang.pick("Усилитель звука", "Sound booster"),
                    Some(
                        lang.pick(
                            "Ползунок громкости (0–600%) в меню ПКМ по вкладке",
                            "Per-tab volume slider (0–600%) in tab right-click menu",
                        )
                        .into(),
                    ),
                    Ctl::Toggle(Field::SoundBooster, s.sound_booster),
                )
                .with_keywords(
                    "звук громкость усилитель аудио вкладка пкм меню ползунок бустер микшер тише громче 600 sound volume booster amplifier audio tab context menu slider mixer",
                )],
            ),
            Group::new(
                lang.pick("Загрузки", "Downloads"),
                vec![
                    Row::new(
                        lang.pick("Папка загрузок", "Download folder"),
                        Some(download_dir_subtitle(&s.download_dir, lang)),
                        Ctl::FolderButton {
                            field: Field::DownloadDir,
                            label: lang.pick("Выбрать", "Choose"),
                            has_custom: !s.download_dir.trim().is_empty(),
                        },
                    )
                    .with_keywords("загрузки папка путь сохранение каталог download folder path directory save"),
                    Row::new(
                        lang.pick("Спрашивать место сохранения", "Ask where to save"),
                        Some(
                            lang.pick(
                                "Выбирать папку перед каждой загрузкой",
                                "Choose location before each download",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::DownloadAskPath, s.download_ask_path),
                    )
                    .with_keywords("загрузки спрашивать диалог куда сохранить файл downloads ask save path dialog"),
                    Row::new(
                        lang.pick("Показывать загрузки", "Show downloads"),
                        Some(
                            lang.pick(
                                "Все записи или только за сегодня",
                                "All records or today only",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::DownloadDisplayScope,
                            HistoryDisplayScope::ALL.iter().map(|v| v.name(lang)).collect(),
                            Some(
                                HistoryDisplayScope::ALL
                                    .iter()
                                    .position(|&v| v == s.download_display_scope)
                                    .unwrap_or(0),
                            ),
                        ),
                    )
                    .with_keywords(
                        "загрузки история показывать все только сегодняшние сегодня дата время downloads history show all today only date time",
                    ),
                    Row::new(
                        lang.pick("Загрузок в списке", "Downloads limit"),
                        Some(
                            lang.pick(
                                "Сколько последних загрузок показывать",
                                "How many recent downloads to display",
                            )
                            .into(),
                        ),
                        Ctl::Step(
                            Field::DownloadDisplayLimit,
                            format_display_limit(s.download_display_limit, lang),
                            s.download_display_limit > 0,
                            s.download_display_limit < *DOWNLOAD_DISPLAY_LIMIT_STEPS.last().unwrap(),
                        ),
                    )
                    .with_keywords(
                        "загрузки история количество лимит последние 10 число отображение downloads history limit count recent 10",
                    ),
                    Row::new(
                        lang.pick("Менеджер загрузок", "Download manager"),
                        Some(
                            lang.pick(
                                "Активные, поиск, пауза и проверка SHA-256",
                                "Active, search, pause, and SHA-256 check",
                            )
                            .into(),
                        ),
                        Ctl::Button(Field::ManageDownloads, lang.pick("Открыть", "Open")),
                    )
                    .with_keywords("загрузки менеджер файлы скачать пауза sha256 downloads manager files"),
                ],
            ),
        ],
        Section::Appearance => vec![
            Group::new(
                lang.pick("Оформление", "Style"),
                vec![
                    Row::new(
                        lang.pick("Размытие фона меню", "Menu background blur"),
                        Some(
                            lang.pick(
                                "Эффект за окнами параметров и расширений",
                                "Blur effect behind Settings and Extensions",
                            )
                            .into(),
                        ),
                        Ctl::Slider(
                            Field::BackdropBlur,
                            s.backdrop_blur as f32 / 100.0,
                            format!("{}%", s.backdrop_blur),
                        ),
                    ),
                    Row::new(
                        lang.pick("Высота окон меню", "Menu window height"),
                        Some(
                            lang.pick("Растяжение по вертикали", "Vertical window stretch").into(),
                        ),
                        Ctl::Choice(
                            Field::SettingsHeight,
                            SettingsHeight::ALL.iter().map(|h| h.name(lang)).collect(),
                            SettingsHeight::index_for_stretch(s.settings_height_stretch),
                        ),
                    )
                    .with_keywords(
                        "высота размер окно окна меню вкладки растянутость растяжение вытянутость вертикаль по вертикали параметры история расширения пароли cookie куки маленькое среднее большое сильно большое height size window menu tabs vertical stretch tall settings history extensions passwords cookies",
                    ),
                    Row::new(
                        lang.pick("Вытянутость вручную", "Custom stretch"),
                        Some(
                            lang.pick(
                                "Больше маленького на 0–300%",
                                "Taller than Small by 0–300%",
                            )
                            .into(),
                        ),
                        Ctl::SliderInput {
                            field: Field::SettingsHeightStretch,
                            norm: (s.settings_height_stretch.min(SETTINGS_HEIGHT_STRETCH_MAX) as f32)
                                / SETTINGS_HEIGHT_STRETCH_MAX as f32,
                            value: s.settings_height_stretch.min(SETTINGS_HEIGHT_STRETCH_MAX),
                            prefix: "+",
                            suffix: "%",
                        },
                    )
                    .with_keywords(
                        "высота растянутость растяжение вытянутость вручную процент проценты вертикаль окна меню вкладки параметры история расширения пароли cookie куки маленькое custom stretch percent height vertical manual menu tabs",
                    ),
                ],
            ),
            Group::new(
                lang.pick("Анимации", "Animations"),
                vec![Row::new(
                    lang.pick("Скорость анимаций", "Animation speed"),
                    Some(lang.pick("Вкладки, кнопки, меню", "Tabs, buttons, menus").into()),
                    Ctl::Choice(
                        Field::AnimSpeed,
                        AnimSpeed::ALL.iter().map(|e| e.name(lang)).collect(),
                        Some(AnimSpeed::ALL.iter().position(|&e| e == s.anim_speed).unwrap_or(1)),
                    ),
                )],
            ),
            Group::new(
                lang.pick("Панель и вкладки", "Tabs & bar"),
                vec![
                    Row::new(
                        lang.pick("Угасание вкладок", "Tab traces"),
                        Some(
                            lang.pick(
                                "Подсветка недавно открытых вкладок",
                                "Highlight recently visited tabs",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::TabTraces, s.tab_traces),
                    )
                    .with_keywords("opera опера след подсветка вкладки угасание угосание недавние trace fade recent tabs"),
                    Row::new(
                        lang.pick("Максимум вкладок", "Fading tab limit"),
                        Some(
                            lang.pick(
                                "Сколько недавних вкладок подсвечивать",
                                "How many recent tabs stay highlighted",
                            )
                            .into(),
                        ),
                        Ctl::Step(
                            Field::TabTraceLimit,
                            format_tab_count(s.tab_trace_limit, lang),
                            s.tab_trace_limit > TAB_TRACE_MIN,
                            s.tab_trace_limit < TAB_TRACE_MAX,
                        ),
                    )
                    .with_keywords("угасание угосание след вкладки количество лимит число trace limit count fade tabs"),
                    Row::new(
                        lang.pick("Цвет подсветки", "Highlight color"),
                        Some(
                            lang.pick(
                                "Оттенок линии вверху вкладок",
                                "Top line shade for fading tabs",
                            )
                            .into(),
                        ),
                        Ctl::Color {
                            field: Field::TabTraceColor,
                            rgb: s.tab_trace_color,
                            presets: &TAB_TRACE_PRESETS,
                            preview_count: s.tab_trace_limit,
                        },
                    )
                    .with_keywords("цвет оттенок палитра hex rgb hsv подсветка линия вкладки color palette trace"),
                    Row::new(
                        lang.pick("Кнопки панели", "Toolbar buttons"),
                        Some(
                            lang.pick(
                                "Кнопки справа от адресной строки",
                                "Buttons to the right of the address bar",
                            )
                            .into(),
                        ),
                        Ctl::ToolbarButtons {
                            field: Field::ToolbarButtons,
                            active: s.toolbar_buttons.clone(),
                        },
                    )
                    .with_keywords(
                        "кнопки панель адресная строка поиск справа история загрузки скачать куки cookie пароли расширения разрешения инкогнито приватный главная параметры toolbar buttons bar right history downloads cookies passwords extensions permissions incognito private home settings",
                    ),
                ],
            ),
            Group::new(
                lang.pick("Сетка главной", "Home grid"),
                vec![
                    Row::new(
                        lang.pick("Плиток в ряд", "Tiles per row"),
                        Some(
                            lang.pick(
                                "Максимум плиток по горизонтали",
                                "Max tiles in a horizontal row",
                            )
                            .into(),
                        ),
                        Ctl::Step(
                            Field::HomeMaxCols,
                            format_tile_count(s.home_max_cols, lang),
                            s.home_max_cols > HOME_MAX_COLS_MIN,
                            s.home_max_cols < HOME_MAX_COLS_MAX,
                        ),
                    )
                    .with_keywords(
                        "главная плитки папки закреплённые горизонталь колонки столбцы максимум ряд спиддиал home speed dial tiles folders pinned columns max row horizontal",
                    ),
                    Row::new(
                        lang.pick("Отступы плиток", "Tile spacing"),
                        Some(
                            lang.pick(
                                "Расстояние между плитками и папками",
                                "Gap between tiles and folders",
                            )
                            .into(),
                        ),
                        Ctl::Slider(
                            Field::HomeTileGap,
                            (s.home_tile_gap.clamp(HOME_TILE_GAP_MIN, HOME_TILE_GAP_MAX) - HOME_TILE_GAP_MIN) as f32
                                / (HOME_TILE_GAP_MAX - HOME_TILE_GAP_MIN) as f32,
                            format!("{} px", s.home_tile_gap),
                        ),
                    )
                    .with_keywords(
                        "главная плитки папки отступы промежутки зазор расстояние сетка home tiles folders gap spacing margin padding",
                    ),
                    Row::new(
                        lang.pick("Размер плиток", "Tile size"),
                        Some(
                            lang.pick(
                                "Масштаб карточек на главной странице",
                                "Scale of tiles on the home page",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::HomeTileSize,
                            HomeTileSize::ALL.iter().map(|e| e.name(lang)).collect(),
                            Some(HomeTileSize::ALL.iter().position(|&e| e == s.home_tile_size).unwrap_or(1)),
                        ),
                    )
                    .with_keywords(
                        "главная плитки папки размер масштаб мелкие средние крупные home tiles folders size scale small medium large",
                    ),
                    Row::new(
                        lang.pick("Выравнивание сетки", "Grid alignment"),
                        Some(
                            lang.pick(
                                "Расположение рядов плиток на странице",
                                "Alignment of tile rows on the page",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::HomeGridAlign,
                            HomeGridAlign::ALL.iter().map(|e| e.name(lang)).collect(),
                            Some(HomeGridAlign::ALL.iter().position(|&e| e == s.home_grid_align).unwrap_or(0)),
                        ),
                    )
                    .with_keywords(
                        "главная сетка плитки выравнивание центр слева home grid tiles align center left",
                    ),
                ],
            )
            .with_preview(GroupPreview::HomeGrid),
            Group::new(
                lang.pick("Оформление плиток", "Tile style"),
                vec![
                    Row::new(
                        lang.pick("Вид плиток", "Tile layout"),
                        Some(
                            lang.pick(
                                "Стиль карточек на главной",
                                "Visual style of pinned tiles",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::HomeTileStyle,
                            HomeTileStyle::ALL.iter().map(|e| e.name(lang)).collect(),
                            Some(HomeTileStyle::ALL.iter().position(|&e| e == s.home_tile_style).unwrap_or(0)),
                        ),
                    )
                    .with_keywords(
                        "главная плитки папки вид стиль отображение карточки компактно иконки значки home tiles folders style layout cards compact icons",
                    ),
                    Row::new(
                        lang.pick("Текст на плитках", "Tile labels"),
                        Some(
                            lang.pick(
                                "Что показывать в подписи плитки",
                                "Text shown on pinned tiles",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::HomeTileLabels,
                            HomeTileLabels::ALL.iter().map(|e| e.name(lang)).collect(),
                            Some(HomeTileLabels::ALL.iter().position(|&e| e == s.home_tile_labels).unwrap_or(1)),
                        ),
                    )
                    .with_keywords(
                        "главная плитки текст подписи название домен адрес скрыть home tiles labels title url domain hidden",
                    ),
                    Row::new(
                        lang.pick("Скругление плиток", "Tile corners"),
                        Some(
                            lang.pick(
                                "Радиус углов карточек и папок",
                                "Corner radius of tiles and folders",
                            )
                            .into(),
                        ),
                        Ctl::Slider(
                            Field::HomeTileRadius,
                            (s.home_tile_radius.clamp(HOME_TILE_RADIUS_MIN, HOME_TILE_RADIUS_MAX)
                                - HOME_TILE_RADIUS_MIN) as f32
                                / (HOME_TILE_RADIUS_MAX - HOME_TILE_RADIUS_MIN) as f32,
                            format!("{} px", s.home_tile_radius),
                        ),
                    )
                    .with_keywords(
                        "главная плитки папки скругление радиус углы форма home tiles folders radius rounded corners",
                    ),
                    Row::new(
                        lang.pick("Автоцвет акцента", "Auto accent color"),
                        Some(
                            lang.pick(
                                "Подбирать оттенок плиток по иконке сайта",
                                "Match tile accent to each site icon",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::HomeAutoAccent, s.home_auto_accent),
                    )
                    .with_keywords(
                        "главная плитки папки закреплённые цвет акцент авто автоматический подбор иконка фавикон палитра home tiles folders pinned color accent auto automatic icon favicon",
                    ),
                    Row::new(
                        lang.pick("Размытие под PIN", "PIN lock blur"),
                        Some(
                            lang.pick(
                                "Сила блюра заблокированных плиток",
                                "Blur for PIN-locked tiles and folders",
                            )
                            .into(),
                        ),
                        Ctl::Slider(
                            Field::HomePinBlur,
                            s.home_pin_blur.min(HOME_PIN_BLUR_MAX) as f32 / HOME_PIN_BLUR_MAX as f32,
                            format!("{}%", s.home_pin_blur),
                        ),
                    )
                    .with_keywords(
                        "пин pin код замок заблокированные вкладки папки блюр размытие скрыть приватность главная плитки lock blur pin protected hidden tiles folders",
                    ),
                ],
            )
            .with_preview(GroupPreview::HomeStyle),
        ],
        Section::Performance => vec![Group::new(
            lang.pick("Память", "Memory"),
            vec![Row::new(
                lang.pick("Экономия памяти", "Memory saver"),
                Some(
                    lang.pick(
                        "Фоновые вкладки отдают память системе",
                        "Background tabs release memory to the system",
                    )
                    .into(),
                ),
                Ctl::Toggle(Field::SaveMemory, s.save_memory),
            )],
        )],
        Section::Privacy => vec![
            Group::new(
                lang.pick("Защита", "Protection"),
                vec![Row::new(
                    lang.pick("Защита от трекинга", "Tracking prevention"),
                    Some(
                        lang.pick(
                            "Трекеры и сторонние cookie",
                            "Trackers and third-party cookies",
                        )
                        .into(),
                    ),
                    Ctl::Choice(
                        Field::TrackingPrevention,
                        TrackingPrevention::ALL.iter().map(|e| e.name(lang)).collect(),
                        Some(
                            TrackingPrevention::ALL
                                .iter()
                                .position(|&e| e == s.tracking_prevention)
                                .unwrap_or(2),
                        ),
                    ),
                )
                .with_keywords("куки cookie сторонние трекеры отслеживание tracking third-party")],
            ),
            Group::new(
                lang.pick("Инкогнито", "Incognito"),
                vec![
                    Row::new(
                        lang.pick("Приватное окно", "Private window"),
                        Some(
                            lang.pick(
                                "Отдельное окно без истории и cookie",
                                "Separate window without history or cookies",
                            )
                            .into(),
                        ),
                        Ctl::Button(Field::OpenIncognito, lang.pick("Открыть", "Open")),
                    )
                    .with_keywords(
                        "инкогнито приватный режим приватное окно анонимно скрытый incognito private browsing window",
                    ),
                    Row::new(
                        lang.pick("Строгая защита от трекеров", "Strict tracking protection"),
                        Some(
                            lang.pick(
                                "Максимум блокировки в окнах инкогнито",
                                "Maximum tracker blocking in incognito",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::IncognitoStrictTracking, s.incognito_strict_tracking),
                    )
                    .with_keywords(
                        "инкогнито приватный трекеры защита строгая отслеживание cookie incognito private strict tracking protection",
                    ),
                ],
            ),
            Group::new(
                lang.pick("Данные сайтов", "Site data"),
                vec![
                    Row::new(
                        lang.pick("Очищать cookie при выходе", "Clear cookies on exit"),
                        Some(
                            lang.pick(
                                "Удалять cookie при закрытии (кроме «Не удалять»)",
                                "Delete cookies on close (except Keep rules)",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::ClearCookiesOnExit, s.clear_cookies_on_exit),
                    )
                    .with_keywords("куки cookie очистка выход сеанс clear exit session"),
                    Row::new(
                        lang.pick("Файлы cookie", "Manage cookies"),
                        Some(
                            lang.pick(
                                "Просмотр, редактирование, правила доменов и удаление",
                                "Inspect, edit, domain rules, and cleanup",
                            )
                            .into(),
                        ),
                        Ctl::Button(Field::ManageCookies, lang.pick("Открыть", "Open")),
                    )
                    .with_keywords("куки cookie сайты домены правила экспорт импорт manage sites rules"),
                    Row::new(
                        lang.pick("Разрешения сайтов", "Site permissions"),
                        Some(
                            lang.pick(
                                "Камера, микрофон, уведомления и звук",
                                "Camera, microphone, notifications, and sound",
                            )
                            .into(),
                        ),
                        Ctl::Button(Field::SitePermissions, lang.pick("Открыть", "Open")),
                    )
                    .with_keywords(
                        "микрофон камера уведомления геолокация звук буфер права разрешения сайтов microphone camera notifications location sound clipboard permissions",
                    ),
                ],
            ),
            Group::new(
                lang.pick("История", "History"),
                vec![
                    Row::new(
                        lang.pick("Сохранять историю", "Save history"),
                        Some(
                            lang.pick(
                                "Запоминать посещённые страницы",
                                "Record visited web pages",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::SaveHistory, s.save_history),
                    )
                    .with_keywords("история посещения журнал приватность history visits browsing log"),
                    Row::new(
                        lang.pick("Очищать при выходе", "Clear on exit"),
                        Some(
                            lang.pick(
                                "Удалять историю посещений при закрытии Violet",
                                "Erase browsing history when Violet closes",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::ClearHistoryOnExit, s.clear_history_on_exit),
                    )
                    .with_keywords("история очистка выход сеанс history clear exit session"),
                    Row::new(
                        lang.pick("Показывать историю", "Show history"),
                        Some(
                            lang.pick(
                                "Все посещения или только за сегодня",
                                "All visits or today only",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::HistoryDisplayScope,
                            HistoryDisplayScope::ALL.iter().map(|v| v.name(lang)).collect(),
                            Some(
                                HistoryDisplayScope::ALL
                                    .iter()
                                    .position(|&v| v == s.history_display_scope)
                                    .unwrap_or(0),
                            ),
                        ),
                    )
                    .with_keywords(
                        "история показывать все только сегодняшние сегодня дата время перезапуск history show all today only date time",
                    ),
                    Row::new(
                        lang.pick("Записей в истории", "History limit"),
                        Some(
                            lang.pick(
                                "Сколько последних посещений показывать",
                                "How many recent visits to display",
                            )
                            .into(),
                        ),
                        Ctl::Step(
                            Field::HistoryDisplayLimit,
                            format_display_limit(s.history_display_limit, lang),
                            s.history_display_limit > 0,
                            s.history_display_limit < *HISTORY_DISPLAY_LIMIT_STEPS.last().unwrap(),
                        ),
                    )
                    .with_keywords(
                        "история количество лимит последние 10 число отображение history limit count recent 10",
                    ),
                    Row::new(
                        lang.pick("История посещений", "Browsing history"),
                        Some(
                            lang.pick(
                                "Просмотр, поиск по сайтам, закрытые вкладки и очистка",
                                "Browse, search sites, closed tabs, and cleanup",
                            )
                            .into(),
                        ),
                        Ctl::Button(Field::ManageHistory, lang.pick("Открыть", "Open")),
                    )
                    .with_keywords(
                        "история журнал сайты исключения не сохранять закрытые вкладки очистка history sites exclusions ignore closed tabs cleanup",
                    ),
                ],
            ),
            Group::new(
                lang.pick("Пароли", "Passwords"),
            vec![
                Row::new(
                    lang.pick("Автоблокировка", "Vault auto-lock"),
                    Some(
                        lang.pick(
                            "Блокировать хранилище после простоя",
                            "Lock password vault after inactivity",
                        )
                        .into(),
                    ),
                    Ctl::Step(
                        Field::VaultLock,
                        if s.vault_lock_minutes == 0 {
                            lang.pick("Выкл.", "Off").into()
                        } else {
                            match lang {
                                Lang::Ru => format!("{} мин", s.vault_lock_minutes),
                                Lang::En => format!("{} min", s.vault_lock_minutes),
                            }
                        },
                        s.vault_lock_minutes > 0,
                        s.vault_lock_minutes < VAULT_LOCK_MAX,
                    ),
                )
                .with_keywords("пароли хранилище блокировка password vault lock"),
                Row::new(
                    lang.pick("Очистка буфера", "Clear clipboard"),
                    Some(
                        lang.pick(
                            "Удалять скопированный пароль по таймеру",
                            "Clear copied password automatically",
                        )
                        .into(),
                    ),
                    Ctl::Step(
                        Field::ClipboardClear,
                        if s.clipboard_clear_secs == 0 {
                            lang.pick("Выкл.", "Off").into()
                        } else {
                            match lang {
                                Lang::Ru => format!("{} с", s.clipboard_clear_secs),
                                Lang::En => format!("{} s", s.clipboard_clear_secs),
                            }
                        },
                        s.clipboard_clear_secs > 0,
                        s.clipboard_clear_secs < CLIPBOARD_CLEAR_MAX,
                    ),
                )
                .with_keywords("буфер обмена пароль clipboard clear"),
                Row::new(
                    lang.pick("Предлагать сохранение", "Offer to save"),
                    Some(
                        lang.pick(
                            "Кнопка сохранения пароля после входа",
                            "Offer to save credentials after sign-in",
                        )
                        .into(),
                    ),
                    Ctl::Toggle(Field::OfferSavePasswords, s.offer_save_passwords),
                )
                .with_keywords("пароли автозаполнение сохранять autofill save"),
                Row::new(
                    lang.pick("Сохранённые пароли", "Saved passwords"),
                    Some(
                        lang.pick(
                            "Просмотр, автозаполнение, генератор и импорт",
                            "View, autofill, generator, and import",
                        )
                        .into(),
                    ),
                    Ctl::Button(Field::ManagePasswords, lang.pick("Открыть", "Open")),
                )
                .with_keywords("пароли менеджер хранилище генератор экспорт импорт passwords manager vault generator"),
            ],
        )],
        Section::ContextMenu => vec![
            Group::new(
                lang.pick("Меню страницы", "Page menu"),
                vec![
                    Row::new(
                        lang.pick("Режим меню страницы", "Page menu style"),
                        Some(
                            #[cfg(target_os = "macos")]
                            lang.pick(
                                "Фирменное меню Violet или системное WebKit",
                                "Custom Violet menu or native WebKit menu",
                            )
                            .into(),
                            #[cfg(not(target_os = "macos"))]
                            lang.pick(
                                "Фирменное меню Violet или системное WebView2",
                                "Custom Violet menu or native WebView2 menu",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::PageMenuMode,
                            PageMenuMode::ALL.iter().map(|m| m.name(lang)).collect(),
                            Some(PageMenuMode::ALL.iter().position(|&m| m == s.page_menu_mode).unwrap_or(0)),
                        ),
                    )
                    .with_keywords(
                        "пкм контекстное меню страница сайт режим стиль violet системное webview2 right click context menu page mode system",
                    ),
                    Row::new(
                        lang.pick("Пункты меню страницы", "Page menu items"),
                        Some(
                            lang.pick(
                                "Состав и порядок пунктов по ПКМ внутри страницы",
                                "Visible items and order on page right-click",
                            )
                            .into(),
                        ),
                        Ctl::ContextMenuItems {
                            field: Field::PageMenuItems,
                            scope: ContextMenuScope::Page,
                        },
                    )
                    .with_keywords(
                        "пкм контекстное меню страница пункты состав порядок кастомизация скрыть показать right click page context menu items customize order",
                    ),
                ],
            )
            .with_preview(GroupPreview::PageContextMenu),
            Group::new(
                lang.pick("Вид меню страницы", "Page menu style"),
                vec![
                    Row::new(
                        lang.pick("Плотность меню страницы", "Page menu density"),
                        Some(
                            lang.pick(
                                "Высота строк и отступы внутри страницы",
                                "Row height and spacing inside pages",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::PageMenuDensity,
                            ContextMenuDensity::ALL.iter().map(|d| d.name(lang)).collect(),
                            Some(
                                ContextMenuDensity::ALL
                                    .iter()
                                    .position(|&d| d == s.page_menu_style.density)
                                    .unwrap_or(1),
                            ),
                        ),
                    )
                    .with_keywords(
                        "пкм меню страницы плотность размер компактно обычно просторно высота строк page context menu density compact spacious",
                    ),
                    Row::new(
                        lang.pick("Скругление меню страницы", "Page menu corners"),
                        Some(
                            lang.pick(
                                "Радиус углов карточки ПКМ на странице",
                                "Corner radius of the page context menu",
                            )
                            .into(),
                        ),
                        Ctl::Slider(
                            Field::PageMenuRadius,
                            (s.page_menu_style
                                .corner_radius
                                .clamp(CONTEXT_MENU_RADIUS_MIN, CONTEXT_MENU_RADIUS_MAX)
                                - CONTEXT_MENU_RADIUS_MIN) as f32
                                / (CONTEXT_MENU_RADIUS_MAX - CONTEXT_MENU_RADIUS_MIN) as f32,
                            format!("{} px", s.page_menu_style.corner_radius),
                        ),
                    )
                    .with_keywords(
                        "пкм меню страницы скругление радиус углы форма page context menu radius rounded corners",
                    ),
                    Row::new(
                        lang.pick("Иконки в меню страницы", "Page menu icons"),
                        Some(
                            lang.pick(
                                "Значки слева от пунктов внутри страницы",
                                "Icons beside page context menu items",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::PageMenuIcons, s.page_menu_style.show_icons),
                    )
                    .with_keywords("пкм меню страницы иконки значки page context menu icons"),
                    Row::new(
                        lang.pick("Клавиши в меню страницы", "Page menu shortcuts"),
                        Some(
                            lang.pick(
                                "Подсказки сочетаний справа в меню страницы",
                                "Shortcut hints on the right of page menu items",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::PageMenuShortcuts, s.page_menu_style.show_shortcuts),
                    )
                    .with_keywords(
                        "пкм меню страницы горячие клавиши подсказки сочетания page context menu shortcuts hotkeys",
                    ),
                    Row::new(
                        lang.pick("Разделители в меню страницы", "Page menu dividers"),
                        Some(
                            lang.pick(
                                "Линии между группами пунктов на странице",
                                "Lines separating groups in the page menu",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::PageMenuDividers, s.page_menu_style.show_dividers),
                    )
                    .with_keywords("пкм меню страницы разделители линии группы page context menu dividers separators"),
                ],
            ),
            Group::new(
                lang.pick("Меню вкладок", "Tab menu"),
                vec![
                    Row::new(
                        lang.pick("Меню по ПКМ на вкладках", "Tab right-click menu"),
                        Some(
                            lang.pick(
                                "Показывать контекстное меню для верхних вкладок",
                                "Show context menu when right-clicking top tabs",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::TabMenuEnabled, s.tab_menu_enabled),
                    )
                    .with_keywords(
                        "пкм контекстное меню верхние вкладки включить выключить tab strip right click context menu enable",
                    ),
                    Row::new(
                        lang.pick("Пункты меню вкладок", "Tab menu items"),
                        Some(
                            lang.pick(
                                "Состав и порядок пунктов по ПКМ на вкладке",
                                "Visible items and order on tab right-click",
                            )
                            .into(),
                        ),
                        Ctl::ContextMenuItems {
                            field: Field::TabMenuItems,
                            scope: ContextMenuScope::Tab,
                        },
                    )
                    .with_keywords(
                        "пкм контекстное меню верхние вкладки пункты состав порядок кастомизация скрыть показать right click tab context menu items customize order",
                    ),
                ],
            )
            .with_preview(GroupPreview::TabContextMenu),
            Group::new(
                lang.pick("Вид меню вкладок", "Tab menu style"),
                vec![
                    Row::new(
                        lang.pick("Плотность меню вкладок", "Tab menu density"),
                        Some(
                            lang.pick(
                                "Высота строк и отступы меню верхних вкладок",
                                "Row height and spacing for the tab menu",
                            )
                            .into(),
                        ),
                        Ctl::Choice(
                            Field::TabMenuDensity,
                            ContextMenuDensity::ALL.iter().map(|d| d.name(lang)).collect(),
                            Some(
                                ContextMenuDensity::ALL
                                    .iter()
                                    .position(|&d| d == s.tab_menu_style.density)
                                    .unwrap_or(1),
                            ),
                        ),
                    )
                    .with_keywords(
                        "пкм меню вкладок плотность размер компактно обычно просторно высота строк tab context menu density compact spacious",
                    ),
                    Row::new(
                        lang.pick("Скругление меню вкладок", "Tab menu corners"),
                        Some(
                            lang.pick(
                                "Радиус углов карточки ПКМ по вкладкам",
                                "Corner radius of the tab context menu",
                            )
                            .into(),
                        ),
                        Ctl::Slider(
                            Field::TabMenuRadius,
                            (s.tab_menu_style
                                .corner_radius
                                .clamp(CONTEXT_MENU_RADIUS_MIN, CONTEXT_MENU_RADIUS_MAX)
                                - CONTEXT_MENU_RADIUS_MIN) as f32
                                / (CONTEXT_MENU_RADIUS_MAX - CONTEXT_MENU_RADIUS_MIN) as f32,
                            format!("{} px", s.tab_menu_style.corner_radius),
                        ),
                    )
                    .with_keywords(
                        "пкм меню вкладок скругление радиус углы форма tab context menu radius rounded corners",
                    ),
                    Row::new(
                        lang.pick("Иконки в меню вкладок", "Tab menu icons"),
                        Some(
                            lang.pick(
                                "Значки слева от пунктов меню вкладок",
                                "Icons beside tab context menu items",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::TabMenuIcons, s.tab_menu_style.show_icons),
                    )
                    .with_keywords("пкм меню вкладок иконки значки tab context menu icons"),
                    Row::new(
                        lang.pick("Клавиши в меню вкладок", "Tab menu shortcuts"),
                        Some(
                            lang.pick(
                                "Подсказки сочетаний справа в меню вкладок",
                                "Shortcut hints on the right of tab menu items",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::TabMenuShortcuts, s.tab_menu_style.show_shortcuts),
                    )
                    .with_keywords(
                        "пкм меню вкладок горячие клавиши подсказки сочетания tab context menu shortcuts hotkeys",
                    ),
                    Row::new(
                        lang.pick("Разделители в меню вкладок", "Tab menu dividers"),
                        Some(
                            lang.pick(
                                "Линии между группами пунктов вкладок",
                                "Lines separating groups in the tab menu",
                            )
                            .into(),
                        ),
                        Ctl::Toggle(Field::TabMenuDividers, s.tab_menu_style.show_dividers),
                    )
                    .with_keywords("пкм меню вкладок разделители линии группы tab context menu dividers separators"),
                ],
            ),
        ],
        Section::Hotkeys => ActionGroup::ALL
            .into_iter()
            .filter_map(|g| {
                let rows: Vec<Row> = Action::ALL
                    .iter()
                    .copied()
                    .filter(|a| a.group() == g)
                    .map(|a| {
                        Row::new(
                            a.title(lang),
                            None,
                            Ctl::Keys {
                                action: a,
                                bindings: s.hotkeys.combos(a).to_vec(),
                                is_default: s.hotkeys.is_default(a),
                            },
                        )
                    })
                    .collect();
                (!rows.is_empty()).then(|| Group::new(g.title(lang), rows))
            })
            .collect(),
        Section::About => vec![Group::new(
            lang.pick("Обновления", "Updates"),
            vec![
                Row::new(
                    lang.pick("Версия Violet", "Violet version"),
                    Some(format!("v{CURRENT_VERSION} · GitHub Releases")),
                    Ctl::UpdateControl(Field::CheckUpdates),
                )
                .with_keywords(
                    "обновление обновления версия гит гитхаб проверить загрузить установить релиз update updates version git github release check download install about",
                ),
                Row::new(
                    lang.pick("Проверять при запуске", "Check on startup"),
                    Some(
                        lang.pick(
                            "Автоматически искать новые релизы на GitHub при старте",
                            "Automatically check GitHub Releases when Violet starts",
                        )
                        .into(),
                    ),
                    Ctl::Toggle(Field::CheckUpdatesOnStartup, s.check_updates_on_startup),
                )
                .with_keywords("обновление автопроверка запуск старт гит github update startup auto check"),
                Row::new(
                    lang.pick("Всплывающее окно обновлений", "Update popup window"),
                    Some(
                        lang.pick(
                            "Показывать окно о новой версии (иначе только в параметрах)",
                            "Show prompt on new version (otherwise only in Settings)",
                        )
                        .into(),
                    ),
                    Ctl::Toggle(Field::UpdatePopup, s.update_popup),
                )
                .with_keywords(
                    "всплывающее контекстное окно уведомление обновление пропустить popup prompt notification dialog update",
                ),
            ],
        )],
    }
}

fn row_matches(section: Section, group: &str, row: &Row, lang: Lang, words: &[String]) -> bool {
    let mut hay = format!(
        "{} {} {} {} {}",
        row.title,
        row.sub.as_deref().unwrap_or(""),
        section.title(lang),
        group,
        row.keywords,
    );
    match &row.ctl {
        Ctl::Choice(_, opts, _) => opts.iter().for_each(|o| {
            hay.push(' ');
            hay.push_str(o);
        }),
        Ctl::Keys { bindings, .. } => bindings.iter().for_each(|k| {
            hay.push(' ');
            hay.push_str(&k.format());
            hay.push(' ');
            hay.push_str(&k.format_compact());
        }),
        Ctl::ToolbarButtons { .. } => {
            for btn in ToolbarButton::ALL {
                hay.push(' ');
                hay.push_str(btn.title(lang));
            }
        }
        Ctl::ContextMenuItems { scope, .. } => match scope {
            ContextMenuScope::Page => {
                for it in PageMenuItem::ALL {
                    hay.push(' ');
                    hay.push_str(it.title(lang));
                    hay.push(' ');
                    hay.push_str(it.keywords());
                }
            }
            ContextMenuScope::Tab => {
                for it in TabMenuItem::ALL {
                    hay.push(' ');
                    hay.push_str(it.title(lang));
                    hay.push(' ');
                    hay.push_str(it.keywords());
                }
            }
        },
        _ => {}
    }
    let hay = norm(&hay);
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// Подходящие строки из всех разделов, сгруппированные по «Раздел · Подраздел»
fn search_groups(query: &str, s: &Settings) -> Vec<Group> {
    let lang = s.lang;
    let words: Vec<String> = norm(query).split_whitespace().map(String::from).collect();
    let mut out = Vec::new();
    for sec in Section::ALL {
        for group in section_groups(sec, s) {
            let rows: Vec<Row> =
                group.rows.into_iter().filter(|row| row_matches(sec, &group.title, row, lang, &words)).collect();
            if !rows.is_empty() {
                out.push(Group::new(format!("{} · {}", sec.title(lang), group.title), rows));
            }
        }
    }
    out
}

const COLOR_PICKER_EXTRA_H: f32 = 144.0;
const TB_PREVIEW_H: f32 = 34.0;
const TB_TILE_H: f32 = 34.0;
const TB_TILE_GAP: f32 = 6.0;
const HOME_GRID_PREVIEW_H: f32 = 132.0;
const HOME_STYLE_PREVIEW_H: f32 = 122.0;
const CM_PREVIEW_H: f32 = 158.0;
const CM_TOOLBAR_H: f32 = 34.0;
const CM_ROW_H: f32 = 32.0;
const CM_ROW_GAP: f32 = 4.0;

fn group_preview_h(preview: Option<GroupPreview>) -> f32 {
    match preview {
        Some(GroupPreview::HomeGrid) => HOME_GRID_PREVIEW_H,
        Some(GroupPreview::HomeStyle) => HOME_STYLE_PREVIEW_H,
        Some(GroupPreview::PageContextMenu | GroupPreview::TabContextMenu) => CM_PREVIEW_H,
        None => 0.0,
    }
}

fn context_menu_editor_box_h(scope: ContextMenuScope) -> f32 {
    let count = match scope {
        ContextMenuScope::Page => PageMenuItem::COUNT,
        ContextMenuScope::Tab => TabMenuItem::COUNT,
    };
    let rows_h = count as f32 * CM_ROW_H + count.saturating_sub(1) as f32 * CM_ROW_GAP;
    10.0 + CM_TOOLBAR_H + 8.0 + rows_h + 10.0
}

fn context_menu_editor_extra_h(scope: ContextMenuScope) -> f32 {
    context_menu_editor_box_h(scope) + 10.0
}

fn toolbar_editor_cols(inner_w: f32) -> usize {
    let pw = (inner_w - 20.0).max(80.0);
    if pw >= 340.0 { 2 } else { 1 }
}

fn toolbar_editor_box_h(inner_w: f32) -> f32 {
    let cols = toolbar_editor_cols(inner_w);
    let rows = ToolbarButton::COUNT.div_ceil(cols);
    let grid_h = rows as f32 * TB_TILE_H + rows.saturating_sub(1) as f32 * TB_TILE_GAP;
    10.0 + TB_PREVIEW_H + 10.0 + grid_h + 10.0
}

fn toolbar_editor_extra_h(inner_w: f32) -> f32 {
    toolbar_editor_box_h(inner_w) + 10.0
}

fn row_head_h(row: &Row) -> f32 {
    if row.sub.is_some() { 64.0 } else { 42.0 }
}

fn row_h(
    row: &Row,
    color_picker: Option<Field>,
    expanded_menus: (bool, bool),
    update_extra_h: f32,
    inner_w: f32,
) -> f32 {
    let base = row_head_h(row);
    match &row.ctl {
        Ctl::Color { field, .. } if color_picker == Some(*field) => base + COLOR_PICKER_EXTRA_H,
        Ctl::ToolbarButtons { .. } => base + toolbar_editor_extra_h(inner_w),
        Ctl::ContextMenuItems { scope, .. } => {
            let expanded = match scope {
                ContextMenuScope::Page => expanded_menus.0,
                ContextMenuScope::Tab => expanded_menus.1,
            };
            if expanded {
                base + context_menu_editor_extra_h(*scope)
            } else {
                base
            }
        }
        Ctl::UpdateControl(_) => base + update_extra_h,
        _ => base,
    }
}

fn update_control_extra_h(state: &UpdateState) -> f32 {
    match state.phase {
        UpdatePhase::Idle if state.available.is_none() => 0.0,
        UpdatePhase::Downloading { .. } => 68.0,
        _ => 46.0,
    }
}

fn group_card_h(
    group: &Group,
    color_picker: Option<Field>,
    expanded_menus: (bool, bool),
    update_extra_h: f32,
    inner_w: f32,
) -> f32 {
    group_preview_h(group.preview)
        + group
            .rows
            .iter()
            .map(|r| row_h(r, color_picker, expanded_menus, update_extra_h, inner_w))
            .sum::<f32>()
}

fn total_groups_h(
    groups: &[Group],
    color_picker: Option<Field>,
    expanded_menus: (bool, bool),
    update_extra_h: f32,
    inner_w: f32,
) -> f32 {
    if groups.is_empty() {
        return 0.0;
    }
    let body: f32 = groups
        .iter()
        .map(|g| GROUP_HEAD_H + group_card_h(g, color_picker, expanded_menus, update_extra_h, inner_w))
        .sum();
    body + GROUP_GAP * (groups.len().saturating_sub(1) as f32) + LIST_BOTTOM_PAD
}

fn field_row_range(
    groups: &[Group],
    target: Field,
    color_picker: Option<Field>,
    expanded_menus: (bool, bool),
    update_extra_h: f32,
    inner_w: f32,
) -> Option<(f32, f32)> {
    let mut y = 0.0;
    for (gi, g) in groups.iter().enumerate() {
        if gi > 0 {
            y += GROUP_GAP;
        }
        let group_top = y;
        y += GROUP_HEAD_H;
        let prev_h = group_preview_h(g.preview);
        y += prev_h;
        for (ri, row) in g.rows.iter().enumerate() {
            let h = row_h(row, color_picker, expanded_menus, update_extra_h, inner_w);
            let matches_target = match &row.ctl {
                Ctl::Choice(f, _, _)
                | Ctl::Toggle(f, _)
                | Ctl::Step(f, _, _, _)
                | Ctl::Slider(f, _, _)
                | Ctl::SliderInput { field: f, .. }
                | Ctl::Color { field: f, .. }
                | Ctl::ToolbarButtons { field: f, .. }
                | Ctl::ContextMenuItems { field: f, .. }
                | Ctl::Button(f, _)
                | Ctl::FolderButton { field: f, .. }
                | Ctl::UpdateControl(f) => *f == target,
                Ctl::Keys { .. } => false,
            };
            if matches_target {
                let top = if ri == 0 && prev_h > 0.0 { group_top } else { y };
                return Some((top, y + h + LIST_BOTTOM_PAD));
            }
            y += h;
        }
    }
    None
}

fn field_id(f: Field) -> u64 {
    f as u64
}

fn settings_close_hint(st: &Settings) -> String {
    let chosen = st.hotkeys.primary(Action::Settings).and_then(|c| {
        let full = c.format();
        if full.chars().count() <= 11 {
            Some(full)
        } else {
            let compact = c.format_compact();
            (compact.chars().count() <= 12).then_some(compact)
        }
    });
    match chosen {
        Some(key) => match st.lang {
            Lang::Ru => format!("{key}  или  Esc — закрыть"),
            Lang::En => format!("{key}  or  Esc — close"),
        },
        None => st.lang.pick("Esc — закрыть", "Esc — close").into(),
    }
}

/// Какое сочетание клавиш сейчас записывается пользователем
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HotkeyEdit {
    pub action: Action,
    /// `Some(i)` — замена i-го сочетания; `None` — добавление нового
    pub slot: Option<usize>,
}

#[derive(Clone, Debug)]
struct Notice {
    text: String,
    is_err: bool,
}

/// Активное ручное редактирование числового поля (например, процент вытянутости окна параметров).
#[derive(Clone, Debug)]
struct NumberEdit {
    field: Field,
    buf: String,
    original: u32,
    /// Сразу после фокуса значение выделено целиком — первая цифра заменяет его.
    select_all: bool,
}

pub struct SettingsUi {
    p: Panel<UiHit>,
    /// Тянем ползунок (обычный или канал HSV)
    pub dragging: Option<DragTarget>,
    /// Дорожки ползунков последнего кадра: цель, левый край, ширина
    tracks: Vec<(DragTarget, f32, f32)>,
    /// Поле, для которого раскрыт встроенный подбор цвета (HSV)
    color_picker: Option<Field>,
    /// Раскрыт ли редактор пунктов контекстного меню страницы
    page_menu_expanded: bool,
    /// Раскрыт ли редактор пунктов контекстного меню верхних вкладок
    tab_menu_expanded: bool,
    /// Кэш HSV, чтобы оттенок не прыгал при S=0 или V=0
    color_hsv: (f32, f32, f32),
    /// RGB, из которого последний раз синхронизировали `color_hsv`
    color_hsv_rgb: u32,
    /// Активное числовое поле ручного ввода
    num_edit: Option<NumberEdit>,
    /// Прокрутить список к нужному полю `(поле, мгновенно?)`
    pending_reveal_field: Option<(Field, bool)>,
    /// Активная запись нового сочетания клавиш
    recording: Option<HotkeyEdit>,
    /// Зажатые модификаторы во время записи (живой предпросмотр «Ctrl + Shift + …»)
    rec_mods: (bool, bool, bool),
    /// Второй клик для подтверждения «Сбросить все»
    confirm_reset_all: bool,
    /// Плашка уведомления / ошибки под заголовком
    notice: Option<Notice>,
    /// Текущее состояние проверки и загрузки обновлений (отображается в «О браузере»)
    update_state: UpdateState,
}

impl SettingsUi {
    pub fn new() -> Self {
        Self {
            p: Panel::new(UiHit::None),
            dragging: None,
            tracks: Vec::new(),
            color_picker: None,
            page_menu_expanded: false,
            tab_menu_expanded: false,
            color_hsv: theme::rgb_to_hsv(theme::ACCENT_RGB),
            color_hsv_rgb: theme::ACCENT_RGB,
            num_edit: None,
            pending_reveal_field: None,
            recording: None,
            rec_mods: (false, false, false),
            confirm_reset_all: false,
            notice: None,
            update_state: UpdateState::default(),
        }
    }

    pub fn set_update_state(&mut self, state: UpdateState) {
        self.update_state = state;
    }

    pub fn is_open(&self) -> bool {
        self.p.open
    }

    pub fn section(&self) -> usize {
        self.p.section
    }

    pub fn hover(&self) -> UiHit {
        self.p.hover
    }

    pub fn set_hover(&mut self, h: UiHit) {
        self.p.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<UiHit>) {
        self.p.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<UiHit> {
        self.p.pressed.take()
    }

    pub fn blur(&self) -> f32 {
        self.p.blur()
    }

    pub fn alpha(&self) -> f32 {
        self.p.alpha()
    }

    pub fn show_value(&self) -> f32 {
        self.p.show_value()
    }

    pub fn dim(&self) -> Rgba {
        self.p.dim()
    }

    pub fn finished_closing(&self) -> bool {
        self.p.finished_closing()
    }

    pub fn snap_closed(&mut self) {
        self.p.snap_closed();
        self.dragging = None;
        self.color_picker = None;
        self.page_menu_expanded = false;
        self.tab_menu_expanded = false;
        self.num_edit = None;
        self.pending_reveal_field = None;
        self.recording = None;
        self.rec_mods = (false, false, false);
        self.confirm_reset_all = false;
        self.notice = None;
    }

    pub fn open(&mut self, remember: Duration, from_show: Option<f32>) {
        self.p.open(remember, from_show, UiHit::None);
        self.dragging = None;
        self.color_picker = None;
        self.page_menu_expanded = false;
        self.tab_menu_expanded = false;
        self.num_edit = None;
        self.pending_reveal_field = None;
        self.recording = None;
        self.rec_mods = (false, false, false);
        self.confirm_reset_all = false;
        self.notice = None;
    }

    pub fn open_section(&mut self, section: Section, from_show: Option<f32>) {
        self.open(Duration::ZERO, from_show);
        if let Some(idx) = Section::ALL.iter().position(|&s| s == section) {
            self.p.section = idx;
        }
    }

    /// Открывает «Внешний вид» и сразу прокручивает к редактору кнопок панели.
    pub fn open_toolbar_buttons(&mut self, from_show: Option<f32>) {
        self.open_section(Section::Appearance, from_show);
        self.pending_reveal_field = Some((Field::ToolbarButtons, true));
    }

    /// Открывает «Общие» и прокручивает к настройкам загрузок (все 5 строк сразу на экране).
    pub fn open_download_settings(&mut self, from_show: Option<f32>) {
        self.open_section(Section::General, from_show);
        self.pending_reveal_field = Some((Field::ManageDownloads, true));
    }

    /// Открывает «Общие» и прокручивает к настройке усилителя звука.
    #[cfg(test)]
    pub fn open_sound_settings(&mut self, from_show: Option<f32>) {
        self.open_section(Section::General, from_show);
        self.pending_reveal_field = Some((Field::SoundBooster, true));
    }

    /// Открывает «Приватность» и прокручивает к настройкам истории (все 5 строк сразу на экране).
    pub fn open_history_settings(&mut self, from_show: Option<f32>) {
        self.open_section(Section::Privacy, from_show);
        self.pending_reveal_field = Some((Field::ManageHistory, true));
    }

    /// Открывает «Контекстное меню», раскрывает нужный редактор (страницы или вкладок) и прокручивает к нему.
    pub fn open_context_menu_settings(&mut self, scope: ContextMenuScope, from_show: Option<f32>) {
        self.open_section(Section::ContextMenu, from_show);
        match scope {
            ContextMenuScope::Page => {
                self.page_menu_expanded = true;
                self.tab_menu_expanded = false;
                self.pending_reveal_field = Some((Field::PageMenuMode, true));
            }
            ContextMenuScope::Tab => {
                self.page_menu_expanded = false;
                self.tab_menu_expanded = true;
                self.pending_reveal_field = Some((Field::TabMenuEnabled, true));
            }
        }
    }

    /// Раскрывает или сворачивает встроенный редактор пунктов контекстного меню.
    pub fn toggle_context_menu_editor(&mut self, scope: ContextMenuScope) {
        match scope {
            ContextMenuScope::Page => {
                self.page_menu_expanded = !self.page_menu_expanded;
                if self.page_menu_expanded {
                    self.pending_reveal_field = Some((Field::PageMenuItems, false));
                }
            }
            ContextMenuScope::Tab => {
                self.tab_menu_expanded = !self.tab_menu_expanded;
                if self.tab_menu_expanded {
                    self.pending_reveal_field = Some((Field::TabMenuItems, false));
                }
            }
        }
    }

    /// Открывает «Внешний вид» и сразу прокручивает к настройкам сетки и плиток главной страницы.
    #[cfg(test)]
    pub fn open_home_settings(&mut self, from_show: Option<f32>) {
        self.open_section(Section::Appearance, from_show);
        self.pending_reveal_field = Some((Field::HomeMaxCols, true));
    }

    pub fn close(&mut self) {
        self.p.close(UiHit::None);
        self.dragging = None;
        self.color_picker = None;
        self.page_menu_expanded = false;
        self.tab_menu_expanded = false;
        self.num_edit = None;
        self.pending_reveal_field = None;
        self.recording = None;
        self.rec_mods = (false, false, false);
        self.confirm_reset_all = false;
        self.notice = None;
    }

    pub fn select_section(&mut self, i: usize) {
        self.p.select_section(i, Section::ALL.len());
        self.color_picker = None;
        self.page_menu_expanded = false;
        self.tab_menu_expanded = false;
        self.num_edit = None;
        self.pending_reveal_field = None;
        self.recording = None;
        self.rec_mods = (false, false, false);
        self.confirm_reset_all = false;
        self.notice = None;
    }

    pub fn query(&self) -> &str {
        self.p.query()
    }

    pub fn set_query(&mut self, q: &str) {
        self.p.set_query(q);
        self.num_edit = None;
        self.cancel_recording();
        self.confirm_reset_all = false;
    }

    pub fn type_text(&mut self, text: &str) {
        self.p.type_text(text);
        self.num_edit = None;
        self.cancel_recording();
        self.confirm_reset_all = false;
    }

    pub fn backspace(&mut self, word: bool) {
        self.p.backspace(word);
        self.num_edit = None;
        self.cancel_recording();
        self.confirm_reset_all = false;
    }

    pub fn is_editing_number(&self) -> bool {
        self.num_edit.is_some()
    }

    pub fn editing_number_field(&self) -> Option<Field> {
        self.num_edit.as_ref().map(|e| e.field)
    }

    /// Фокусирует поле ручного ввода числа (повторный клик снимает выделение и ставит каретку в конец).
    pub fn focus_number_input(&mut self, field: Field, current: u32) {
        if let Some(edit) = &mut self.num_edit
            && edit.field == field
        {
            edit.select_all = false;
            return;
        }
        self.num_edit = Some(NumberEdit {
            field,
            buf: current.to_string(),
            original: current,
            select_all: true,
        });
        self.confirm_reset_all = false;
    }

    /// Вставляет ASCII-цифры из строки в активное числовое поле; возвращает новое значение, если оно обновилось.
    pub fn number_insert_digits(&mut self, raw: &str, max: u32) -> Option<u32> {
        let edit = self.num_edit.as_mut()?;
        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        if edit.select_all {
            edit.buf.clear();
            edit.select_all = false;
        }
        for ch in digits.chars() {
            if edit.buf.len() >= 4 {
                break;
            }
            if edit.buf == "0" {
                edit.buf.clear();
            }
            edit.buf.push(ch);
        }
        if let Ok(mut val) = edit.buf.parse::<u32>() {
            if val > max {
                val = max;
                edit.buf = val.to_string();
            }
            return Some(val);
        }
        None
    }

    /// Удаляет последнюю цифру (или всё поле при выделении / Ctrl+Backspace).
    pub fn number_backspace(&mut self, clear_all: bool) -> Option<u32> {
        let edit = self.num_edit.as_mut()?;
        if edit.select_all || clear_all {
            edit.buf.clear();
            edit.select_all = false;
        } else {
            edit.buf.pop();
        }
        edit.buf.parse::<u32>().ok()
    }

    /// Обновляет буфер активного числового поля (например, после шага стрелками вверх/вниз).
    pub fn number_set_value(&mut self, value: u32) {
        if let Some(edit) = &mut self.num_edit {
            edit.buf = value.to_string();
            edit.select_all = false;
        }
    }

    pub fn number_select_all(&mut self) {
        if let Some(edit) = &mut self.num_edit {
            edit.select_all = true;
        }
    }

    pub fn number_text(&self) -> Option<&str> {
        self.num_edit.as_ref().map(|e| e.buf.as_str())
    }

    /// Завершает редактирование числового поля и возвращает `(поле, распарсенное значение)`.
    pub fn commit_number_edit(&mut self, max: u32) -> Option<(Field, Option<u32>)> {
        let edit = self.num_edit.take()?;
        let val = edit.buf.parse::<u32>().ok().map(|v| v.min(max));
        Some((edit.field, val))
    }

    /// Отменяет редактирование числового поля и возвращает исходное значение до начала правки.
    pub fn cancel_number_edit(&mut self) -> Option<(Field, u32)> {
        let edit = self.num_edit.take()?;
        Some((edit.field, edit.original))
    }

    pub fn recording(&self) -> Option<HotkeyEdit> {
        self.recording
    }

    pub fn is_recording_hotkey(&self) -> bool {
        self.recording.is_some()
    }

    pub fn start_recording(&mut self, action: Action, slot: Option<usize>, mods: (bool, bool, bool)) {
        self.recording = Some(HotkeyEdit { action, slot });
        self.rec_mods = mods;
        self.confirm_reset_all = false;
        self.notice = None;
    }

    pub fn set_recording_mods(&mut self, ctrl: bool, shift: bool, alt: bool) {
        self.rec_mods = (ctrl, shift, alt);
    }

    pub fn cancel_recording(&mut self) {
        self.recording = None;
        self.rec_mods = (false, false, false);
        if self.notice.as_ref().is_some_and(|n| n.is_err) {
            self.notice = None;
        }
    }

    pub fn set_notice(&mut self, text: impl Into<String>, is_err: bool) {
        self.notice = Some(Notice { text: text.into(), is_err });
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    pub fn confirm_reset_all(&self) -> bool {
        self.confirm_reset_all
    }

    pub fn set_confirm_reset_all(&mut self, v: bool) {
        self.confirm_reset_all = v;
    }

    fn recording_preview(&self, lang: Lang) -> String {
        let (c, s, a) = self.rec_mods;
        KeyCombo::format_modifiers_preview(c, s, a)
            .unwrap_or_else(|| lang.pick("Нажмите клавиши…", "Press keys…").into())
    }

    #[cfg(test)]
    pub fn scroll_by(&mut self, d: f32) {
        self.p.scroll_by(d);
    }

    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        self.p.scroll_at(p, d)
    }

    /// Раскрыть или скрыть встроенный подбор произвольного цвета (HSV) для поля
    pub fn toggle_color_picker(&mut self, field: Field, rgb: u32) {
        if self.color_picker == Some(field) {
            self.color_picker = None;
            self.pending_reveal_field = None;
        } else {
            self.color_picker = Some(field);
            self.color_hsv = theme::rgb_to_hsv(rgb);
            self.color_hsv_rgb = rgb;
            self.pending_reveal_field = Some((field, false));
        }
    }

    pub fn sync_color_hsv(&mut self, rgb: u32) {
        if self.color_hsv_rgb != rgb {
            self.color_hsv = theme::rgb_to_hsv(rgb);
            self.color_hsv_rgb = rgb;
        }
    }

    /// Устанавливает канал HSV (`0` = оттенок 0..1, `1` = насыщенность, `2` = яркость) и возвращает RGB
    pub fn set_color_channel(&mut self, current_rgb: u32, ch: u8, v: f32) -> u32 {
        self.sync_color_hsv(current_rgb);
        let v = v.clamp(0.0, 1.0);
        match ch {
            0 => self.color_hsv.0 = (v * 360.0).min(359.99),
            1 => self.color_hsv.1 = v,
            _ => self.color_hsv.2 = v,
        }
        let rgb = theme::hsv_to_rgb(self.color_hsv.0, self.color_hsv.1, self.color_hsv.2);
        self.color_hsv_rgb = rgb;
        rgb
    }

    pub fn color_channel_value(&mut self, current_rgb: u32, ch: u8) -> f32 {
        self.sync_color_hsv(current_rgb);
        match ch {
            0 => (self.color_hsv.0 / 360.0).clamp(0.0, 1.0),
            1 => self.color_hsv.1.clamp(0.0, 1.0),
            _ => self.color_hsv.2.clamp(0.0, 1.0),
        }
    }

    /// Положение ползунка (0..1) под курсором по x
    pub fn track_value(&self, target: DragTarget, x: f32) -> Option<f32> {
        let &(_, x0, w) = self.tracks.iter().find(|(t, _, _)| *t == target)?;
        Some(((x - x0) / w).clamp(0.0, 1.0))
    }

    /// Положение обычного ползунка (0..1) под курсором по x
    #[cfg(test)]
    pub fn slider_value(&self, field: Field, x: f32) -> Option<f32> {
        self.track_value(DragTarget::Slider(field), x)
    }

    /// Что под курсором (по раскладке последнего кадра — ровно то, что видно)
    pub fn hit(&self, p: (f32, f32)) -> UiHit {
        self.p.hit(p, UiHit::None)
    }

    /// Шаг анимаций и раскладка кадра. Возвращает true, если нужен ещё кадр.
    pub fn update(&mut self, fs: &mut FontSystem, scale: f32, dt: f32, st: &Settings, win: (f32, f32)) -> bool {
        self.p.set_max_height(settings_panel_max_height(st.settings_height_stretch));
        self.p.set_search_caret(!self.is_editing_number() && !self.is_recording_hotkey());
        if !self.p.begin_frame(scale, dt, win) {
            self.tracks.clear();
            return self.p.busy;
        }

        let lang = st.lang;
        let searching = self.p.searching();
        let in_hotkeys = !searching && Section::from_index(self.p.section) == Section::Hotkeys;
        if st.hotkeys.is_all_default() {
            self.confirm_reset_all = false;
        }
        let show_reset_all = in_hotkeys && !st.hotkeys.is_all_default();
        let (reset_lab, reset_w, head_clip_right) = if show_reset_all {
            let mw = (win.0 - 48.0).clamp(320.0, 820.0);
            let mx = (win.0 - mw) * 0.5;
            let cw = mw - SIDE - 56.0;
            let right = mx + SIDE + 30.0 + cw;
            let text = if self.confirm_reset_all {
                lang.pick("Подтвердить сброс", "Confirm reset")
            } else {
                lang.pick("Сбросить все", "Reset all")
            };
            let lab = self.p.label(fs, text, 12.5, false);
            let w = (self.p.text_w(lab) + 24.0).min(cw * 0.52);
            (Some(lab), w, Some(right - w - 12.0))
        } else {
            (None, 0.0, None)
        };

        let sections = Section::titles(lang);
        let mut badges = [0usize; Section::ALL.len()];
        if self.update_state.has_available() {
            badges[Section::ALL.len() - 1] = 1;
        }
        let hint = settings_close_hint(st);
        let cfg = ChromeCfg {
            current: MenuKind::Settings,
            lang,
            title: lang.pick("Параметры", "Settings"),
            search_placeholder: lang.pick("Поиск параметров", "Search settings"),
            search_results_title: i18n::search_results_title(lang),
            sections: &sections,
            badges: Some(&badges),
            hint: &hint,
            outside: UiHit::Outside,
            panel: UiHit::Panel,
            search_box: UiHit::SearchBox,
            clear_search: UiHit::ClearSearch,
            section_hit: UiHit::Section,
            switch_hit: UiHit::SwitchMenu,
        };
        let (mut l, g) = self.p.draw_chrome(fs, dt, &cfg, head_clip_right);
        let fa = |c: Rgba| with_alpha(c, g.fade);

        // ── Кнопка «Сбросить все» в шапке раздела «Горячие клавиши» ──
        if let Some(lab) = reset_lab {
            let bh = 30.0;
            let by = g.my + 34.0 - bh * 0.5 + g.dy;
            let bx = g.right - reset_w;
            let br: R = [bx, by, reset_w, bh];
            let ba = l.pin(g.rg, TL, br[0], br[1]);
            let b_br = l.pin(g.rg, ba, g.right, br[1] + bh);
            let bplace = Place::new(br, ba).far(b_br, b_br);
            let hv = self.p.hover_anim(anim_id(14, 0, 0), UiHit::HotkeyResetAll, dt);
            let (bg, brd, tc) = if self.confirm_reset_all {
                (
                    mix(with_alpha(theme::CLOSE_RED, 0.24), with_alpha(theme::CLOSE_RED, 0.38), hv),
                    mix(with_alpha(theme::CLOSE_RED, 0.55), with_alpha(theme::CLOSE_RED, 0.85), hv),
                    [1.0, 0.84, 0.86, 1.0],
                )
            } else {
                (
                    mix(theme::FIELD_BG, theme::TAB_HOVER, hv),
                    mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.85), hv),
                    mix(theme::TEXT_DIM, theme::TEXT, hv),
                )
            };
            l.quad(Q::new(bplace, fa(bg), 8.0).border(1.0, fa(brd)));
            l.text(lab, ba, (bx + reset_w * 0.5, by + bh * 0.5), 0.5, bplace, fa(tc));
            l.hit(br, UiHit::HotkeyResetAll);
        }

        // ── Плашка записи сочетания или уведомления / ошибки ──
        let banner: Option<(String, bool, UiHit)> = if let Some(n) = &self.notice
            && n.is_err
        {
            Some((n.text.clone(), true, UiHit::CloseNotice))
        } else if let Some(edit) = self.recording {
            let prompt = if edit.slot.is_some() {
                lang.pick(
                    "Нажмите новое сочетание · Backspace — удалить · Esc — отмена",
                    "Press a shortcut · Backspace — remove · Esc — cancel",
                )
            } else {
                lang.pick("Нажмите новое сочетание · Esc — отмена", "Press a shortcut · Esc — cancel")
            };
            Some((prompt.into(), false, UiHit::HotkeyCancel))
        } else {
            self.notice.as_ref().map(|n| (n.text.clone(), n.is_err, UiHit::CloseNotice))
        };

        let mut list_top = g.my + 58.0;
        if let Some((msg, is_err, close_hit)) = banner {
            let nh = 34.0;
            let ny = g.my + 58.0 + g.dy;
            let nr: R = [g.cx, ny, g.cw, nh];
            let na = l.pin(g.ca, TL, nr[0], nr[1]);
            let n_br = l.pin(g.rg, na, g.right, nr[1] + nh);
            let nplace = Place::new(nr, na).far(n_br, n_br);
            let (bg, border, tc) = if is_err {
                (with_alpha(theme::CLOSE_RED, 0.16), with_alpha(theme::CLOSE_RED, 0.48), [1.0, 0.78, 0.80, 1.0])
            } else {
                (with_alpha(theme::ACCENT_DIM, 0.34), with_alpha(theme::ACCENT, 0.42), theme::TEXT)
            };
            l.quad(Q::new(nplace, fa(bg), 8.0).border(1.0, fa(border)));
            let text_clip = Place::new([g.cx + 12.0, ny, (g.cw - 44.0).max(40.0), nh], na).far(n_br, n_br);
            let ml = self.p.label(fs, &msg, 12.0, false);
            l.text(ml, na, (g.cx + 12.0, ny + nh * 0.5), 0.0, text_clip, fa(tc));

            let cr: R = [g.right - 28.0, ny + 5.0, 24.0, 24.0];
            let ca = l.pin(g.rg, na, cr[0], cr[1]);
            let hv = self.p.hover_anim(anim_id(11, 0, 0), close_hit, dt);
            if hv > 0.001 {
                l.quad(Q::new(Place::new(cr, ca), fa(with_alpha(theme::HOVER, hv * 1.5)), 6.0));
            }
            let x = self.p.label_of(fs, ICON_CLEAR, 9.0, Font::Icon);
            l.text(x, ca, (cr[0] + 12.0, cr[1] + 12.0), 0.5, Place::new(cr, ca), fa(mix(theme::TEXT_DIM, theme::TEXT, hv)));
            l.hit(cr, close_hit);

            list_top = g.my + 100.0;
        }

        let groups = if searching {
            search_groups(self.p.query(), st)
        } else {
            section_groups(Section::from_index(self.p.section), st)
        };
        let inner_x = g.cx + CARD_PAD;
        let inner_right = g.right - CARD_PAD;
        let inner_w = (g.cw - 2.0 * CARD_PAD).max(80.0);
        let color_picker = self.color_picker;
        let expanded_menus = (self.page_menu_expanded, self.tab_menu_expanded);
        let update_extra_h = update_control_extra_h(&self.update_state);
        let total = total_groups_h(&groups, color_picker, expanded_menus, update_extra_h, inner_w);
        let lg = self.p.setup_list(&mut l, &g, list_top, total, dt);
        if let Some((target, snap)) = self.pending_reveal_field.take()
            && let Some((top, bot)) =
                field_row_range(&groups, target, color_picker, expanded_menus, update_extra_h, inner_w)
        {
            let view_h = (lg.bottom - lg.first_y).max(0.0);
            let need = if bot - top > view_h {
                top.clamp(0.0, self.p.scroll_max)
            } else if bot > self.p.scroll.target + view_h {
                (bot - view_h).clamp(0.0, self.p.scroll_max)
            } else if top < self.p.scroll.target {
                top.clamp(0.0, self.p.scroll_max)
            } else {
                self.p.scroll.target
            };
            if snap {
                self.p.scroll.snap(need);
            } else if (need - self.p.scroll.target).abs() > 0.5 {
                self.p.scroll.set(need);
                self.p.busy = true;
            }
        }

        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);
        let mut tracks = Vec::new();

        if groups.is_empty() {
            let q = i18n::no_results(lang, self.p.query().trim());
            let lab = self.p.label(fs, &q, 13.0, false);
            l.text(lab, lg.l_origin, (g.cx, lg.first_y + 22.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_DIM));
        }

        let inner_origin = l.pin(g.ca, lg.l_top, inner_x, lg.top);
        let head_color = fa(mix(theme::TEXT_DIM, theme::ACCENT, 0.25));

        let mut y = lg.first_y + g.dy - self.p.scroll.value;
        let mut prev: Option<usize> = None;
        for (gi, group) in groups.into_iter().enumerate() {
            if gi > 0 {
                y += GROUP_GAP;
            }
            let card_h = group_card_h(&group, color_picker, expanded_menus, update_extra_h, inner_w);
            let group_h = GROUP_HEAD_H + card_h;
            if y >= lg.bottom {
                break;
            }
            if y + group_h <= lg.top {
                y += group_h;
                continue;
            }

            let head_y = y;
            let card_y = y + GROUP_HEAD_H;
            let head_a = l.pin(g.ca, prev.unwrap_or(lg.l_top), g.cx, head_y);
            let card_a = l.pin(g.ca, head_a, g.cx, card_y);
            let card_br = l.pin(g.rg, card_a, g.right, card_y + card_h);
            prev = Some(card_br);

            // Заголовок подраздела
            if head_y + GROUP_HEAD_H > lg.top && head_y < lg.bottom {
                let hl = self.p.label(fs, &group.title, 11.5, true);
                l.text(hl, head_a, (g.cx + 2.0, head_y + 9.0), 0.0, lg.clip, head_color);
            }

            // Карточка подраздела
            if card_y < lg.bottom && card_y + card_h > lg.top {
                l.quad(
                    fill(Place::new([g.cx, card_y, g.cw, card_h], card_a).far(card_br, card_br), fa(CARD_BG), CARD_RADIUS)
                        .border(1.0, fa(CARD_BORDER)),
                );
            }

            let row_count = group.rows.len();
            let prev_h = group_preview_h(group.preview);
            let mut ry = card_y;
            let mut row_prev = card_a;
            if let Some(preview_kind) = group.preview {
                if ry < lg.bottom && ry + prev_h > lg.top {
                    let pa = l.pin(card_a, row_prev, inner_x, ry);
                    let pr = l.pin(card_br, pa, inner_right, ry);
                    row_prev = pa;
                    match preview_kind {
                        GroupPreview::HomeGrid | GroupPreview::HomeStyle => {
                            draw_home_preview(
                                &mut l,
                                &mut self.p,
                                fs,
                                preview_kind,
                                st,
                                [inner_x, ry, inner_w, prev_h],
                                pa,
                                pr,
                                lg,
                                g.fade,
                            );
                        }
                        GroupPreview::PageContextMenu => {
                            draw_context_menu_preview(
                                &mut l,
                                &mut self.p,
                                fs,
                                ContextMenuScope::Page,
                                st,
                                [inner_x, ry, inner_w, prev_h],
                                pa,
                                pr,
                                lg,
                                g.fade,
                            );
                        }
                        GroupPreview::TabContextMenu => {
                            draw_context_menu_preview(
                                &mut l,
                                &mut self.p,
                                fs,
                                ContextMenuScope::Tab,
                                st,
                                [inner_x, ry, inner_w, prev_h],
                                pa,
                                pr,
                                lg,
                                g.fade,
                            );
                        }
                    }
                    l.quad(fill(
                        Place::new([inner_x, ry + prev_h - 0.5, inner_w, 1.0], pa).far_x(pr),
                        fa(DIVIDER),
                        0.0,
                    ));
                }
                ry += prev_h;
            }
            for (ri, row) in group.rows.into_iter().enumerate() {
                let head_h = row_head_h(&row);
                let h = row_h(&row, color_picker, expanded_menus, update_extra_h, inner_w);
                if ry >= lg.bottom {
                    break;
                }
                if ry + h <= lg.top {
                    ry += h;
                    continue;
                }
                let mid = ry + head_h * 0.5;
                let ra = l.pin(card_a, row_prev, inner_x, ry);
                let rr = l.pin(card_br, ra, inner_right, ry);
                row_prev = ra;

                if ri + 1 < row_count {
                    l.quad(fill(Place::new([inner_x, ry + h - 0.5, inner_w, 1.0], ra).far_x(rr), fa(DIVIDER), 0.0));
                }

                let ctl_left = match row.ctl {
                    Ctl::Choice(field, opts, sel) => {
                        let fid = field_id(field);
                        let labels: Vec<usize> = opts.iter().map(|o| self.p.label(fs, o, 12.5, false)).collect();
                        let widths: Vec<f32> = labels.iter().map(|&lab| self.p.text_w(lab) + 18.0).collect();
                        let total: f32 = widths.iter().sum::<f32>() + 6.0;
                        let x0 = inner_right - total;
                        let sh = 32.0;
                        let (top, inner) = (mid - sh * 0.5, mid - sh * 0.5 + 3.0);
                        let gr = l.pin(rr, ra, x0, top);
                        let g_br = l.pin(rr, gr, inner_right, top + sh);
                        l.quad(fill(Place::new([x0, top, total, sh], gr).far(g_br, g_br), fa(theme::FIELD_BG), 9.0));
                        let mut bounds: Vec<(f32, usize)> = Vec::with_capacity(widths.len() + 1);
                        let mut off = 3.0;
                        let mut b = l.pin(gr, gr, x0 + off, inner);
                        bounds.push((off, b));
                        for (i, &w) in widths.iter().enumerate() {
                            off += w;
                            let from = if i + 1 == widths.len() { rr } else { b };
                            b = l.pin(from, gr, x0 + off, inner);
                            bounds.push((off, b));
                        }
                        let between = |l: &mut Lay<UiHit>, v: f32| {
                            let i = bounds.windows(2).position(|w| v <= w[1].0).unwrap_or(bounds.len() - 2);
                            let ((o0, a0), (o1, a1)) = (bounds[i], bounds[i + 1]);
                            l.tween(a0, a1, ((v - o0) / (o1 - o0)).clamp(0.0, 1.0), false)
                        };
                        let prev_pill_a = self.p.anim_value(anim_id(4, fid, 2)).unwrap_or(0.0);
                        let pill_a = self.p.anim(anim_id(4, fid, 2), sel.is_some() as u8 as f32, FAST, dt);
                        if let Some(sel_i) = sel {
                            let sel_x: f32 = 3.0 + widths[..sel_i].iter().sum::<f32>();
                            let sel_w = widths[sel_i];
                            if prev_pill_a < 0.05 {
                                self.p.snap_anim(anim_id(4, fid, 0), sel_x);
                                self.p.snap_anim(anim_id(4, fid, 1), sel_w);
                            }
                            let px = self.p.anim(anim_id(4, fid, 0), sel_x, NORMAL, dt);
                            let pw = self.p.anim(anim_id(4, fid, 1), sel_w, NORMAL, dt);
                            if pill_a > 0.001 {
                                let (pl, pr) = (between(&mut l, px), between(&mut l, px + pw));
                                let pill: R = [x0 + px, inner, pw, sh - 6.0];
                                l.quad(fill(
                                    Place::new(pill, pl).far(pr, g_br),
                                    fa(with_alpha(theme::ACCENT_DIM, pill_a)),
                                    7.0,
                                ));
                            }
                        } else if pill_a > 0.001
                            && let (Some(px), Some(pw)) =
                                (self.p.anim_value(anim_id(4, fid, 0)), self.p.anim_value(anim_id(4, fid, 1)))
                        {
                            let (pl, pr) = (between(&mut l, px), between(&mut l, px + pw));
                            let pill: R = [x0 + px, inner, pw, sh - 6.0];
                            l.quad(fill(
                                Place::new(pill, pl).far(pr, g_br),
                                fa(with_alpha(theme::ACCENT_DIM, pill_a)),
                                7.0,
                            ));
                        }
                        for (i, (&lab, &w)) in labels.iter().zip(&widths).enumerate() {
                            let (a, b) = (bounds[i].1, bounds[i + 1].1);
                            let ox = x0 + bounds[i].0;
                            let r: R = [ox, inner, w, sh - 6.0];
                            let hit = UiHit::Choice(field, i);
                            let hv = self.p.hover_anim(anim_id(5, fid, i as u64), hit, dt);
                            let is_sel = sel == Some(i);
                            if !is_sel && hv > 0.001 {
                                l.quad(fill(Place::new(r, a).far(b, g_br), fa(with_alpha(theme::HOVER, hv)), 7.0));
                            }
                            let c = if is_sel { theme::TEXT } else { mix(theme::TEXT_DIM, theme::TEXT, hv) };
                            l.text(lab, a, (ox + w * 0.5, mid), 0.5, lg.clip, fa(c));
                            l.hit(cut(r), hit);
                        }
                        x0
                    }
                    Ctl::Toggle(field, on) => {
                        let fid = field_id(field);
                        let hit = UiHit::Toggle(field);
                        // Вся строка карточки кликабельна
                        let hit_r = cut([g.cx, ry, g.cw, h]);
                        self.p.draw_toggle(&mut l, 6, fid, on, hit, hit_r, inner_right, mid, ra, rr, lg.vc, g.fade, dt);
                        inner_right - 42.0
                    }
                    Ctl::Step(field, value, can_dec, can_inc) => {
                        let fid = field_id(field);
                        let b = 30.0;
                        let vw = 120.0;
                        let top = mid - b * 0.5;
                        let plus: R = [inner_right - b, top, b, b];
                        let minus: R = [inner_right - 2.0 * b - vw, top, b, b];
                        let plus_a = l.pin(rr, ra, plus[0], top);
                        let minus_a = l.pin(rr, ra, minus[0], top);
                        for (r, a, d, enabled, glyph) in
                            [(minus, minus_a, -1, can_dec, "−"), (plus, plus_a, 1, can_inc, "+")]
                        {
                            let hit = UiHit::Step(field, d);
                            let hv = self.p.hover_anim(anim_id(7, fid, (d + 1) as u64), hit, dt);
                            let hv = if enabled { hv } else { 0.0 };
                            l.quad(fill(Place::new(r, a), fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv * 1.5)), 8.0));
                            let gl = self.p.label(fs, glyph, 16.0, false);
                            let c = if enabled { mix(theme::TEXT_DIM, theme::TEXT, hv) } else { theme::TEXT_FAINT };
                            l.text(gl, a, (r[0] + b * 0.5, mid - 1.0), 0.5, lg.clip, fa(c));
                            if enabled {
                                l.hit(cut(r), hit);
                            }
                        }
                        let vl = self.p.label(fs, &value, 13.0, false);
                        l.text(vl, plus_a, (inner_right - b - vw * 0.5, mid), 0.5, lg.clip, fa(theme::TEXT));
                        minus[0]
                    }
                    Ctl::Slider(field, v, text) => {
                        let fid = field_id(field);
                        let hit = UiHit::Slider(field);
                        let vw = 44.0;
                        let tw = (inner_w * 0.42 - vw).clamp(100.0, 210.0);
                        let x0 = inner_right - vw - tw;
                        let hv = self.p.hover_anim(anim_id(8, fid, 0), hit, dt);
                        let drag = self.p.anim(
                            anim_id(8, fid, 1),
                            (self.dragging == Some(DragTarget::Slider(field))) as u8 as f32,
                            FAST,
                            dt,
                        );
                        let th = 4.0;
                        let s0 = l.pin(rr, ra, x0, mid);
                        let s1 = l.pin(rr, ra, x0 + tw, mid);
                        let end = l.tween(s0, s1, v, true);
                        let track = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
                        l.quad(fill(Place::new([x0, mid - th * 0.5, tw, th], s0).far_x(s1), fa(track), th * 0.5));
                        if v > 0.0 {
                            let done: R = [x0, mid - th * 0.5, tw * v, th];
                            l.quad(fill(Place::new(done, s0).far_x(end), fa(theme::ACCENT), th * 0.5));
                        }
                        let kx = l.x(end);
                        let around = |d: f32| Place::new([kx - d * 0.5, mid - d * 0.5, d, d], end).far(end, end);
                        let k = 14.0 + 2.0 * hv + 2.0 * drag;
                        if drag > 0.001 {
                            let gl = k + 10.0 * drag;
                            l.quad(fill(around(gl), fa(with_alpha(theme::ACCENT, 0.18 * drag)), gl * 0.5));
                        }
                        let knob = fa(mix(theme::TEXT, [1.0, 1.0, 1.0, 1.0], hv));
                        l.quad(fill(around(k), knob, k * 0.5).border(1.5, fa(theme::ACCENT)));
                        let vl = self.p.label(fs, &text, 13.0, false);
                        l.text(vl, rr, (inner_right, mid), 1.0, lg.clip, fa(theme::TEXT));
                        l.hit(cut([x0 - 10.0, mid - 15.0, tw + 20.0, 30.0]), hit);
                        tracks.push((DragTarget::Slider(field), x0, tw));
                        x0 - 10.0
                    }
                    Ctl::SliderInput { field, norm, value, prefix, suffix } => {
                        let fid = field_id(field);
                        // Поле ручного ввода справа (например, «+20%» или «+170%»)
                        let box_w = 78.0;
                        let box_h = 28.0;
                        let box_x = inner_right - box_w;
                        let box_y = mid - box_h * 0.5;
                        let ba = l.pin(rr, ra, box_x, box_y);
                        let b_br = l.pin(rr, ba, inner_right, box_y + box_h);
                        let bplace = Place::new([box_x, box_y, box_w, box_h], ba).far(b_br, b_br);
                        let input_hit = UiHit::NumberInput(field);
                        let ihv = self.p.hover_anim(anim_id(17, fid, 0), input_hit, dt);
                        let editing = self.num_edit.as_ref().filter(|e| e.field == field).cloned();
                        let focused = editing.is_some();
                        let act = self.p.anim(anim_id(17, fid, 1), focused as u8 as f32, FAST, dt);
                        let bg = mix(theme::FIELD_BG, theme::FIELD_BG_FOCUS, act);
                        let border = mix(
                            mix(with_alpha(theme::ACCENT_DIM, 0.50), with_alpha(theme::ACCENT, 0.78), ihv),
                            theme::ACCENT,
                            act,
                        );
                        l.quad(fill(bplace, fa(bg), 7.0).border(1.0, fa(border)));
                        l.hit(cut([box_x, box_y, box_w, box_h]), input_hit);

                        let bclip = lg.text_clip(&mut l, box_x + 4.0, box_w - 8.0, ba, Some(b_br));
                        if let Some(edit) = editing {
                            let pl = self.p.label(fs, prefix, 12.5, false);
                            let sl = self.p.label(fs, suffix, 12.5, false);
                            let dl = self.p.label(fs, &edit.buf, 12.5, false);
                            let pw = self.p.text_w(pl);
                            let sw = self.p.text_w(sl);
                            let dw = if edit.buf.is_empty() { 0.0 } else { self.p.text_w(dl) };
                            let gw = pw + 2.0 + dw + 2.0 + sw;
                            let gx = box_x + (box_w - gw) * 0.5;
                            let dx = gx + pw + 2.0;
                            l.text(pl, ba, (gx, mid), 0.0, bclip, fa(theme::TEXT_DIM));
                            if edit.select_all && !edit.buf.is_empty() {
                                let sel_a = l.pin(ba, ra, dx - 2.0, mid - 8.0);
                                l.quad(fill(
                                    Place::new([dx - 2.0, mid - 8.0, dw + 4.0, 16.0], sel_a),
                                    fa(with_alpha(theme::ACCENT, 0.34)),
                                    3.0,
                                ));
                            }
                            if !edit.buf.is_empty() {
                                l.text(dl, ba, (dx, mid), 0.0, bclip, fa(theme::TEXT));
                            }
                            if !edit.select_all {
                                let da = l.pin(ba, ra, dx, mid);
                                let caret_a = if edit.buf.is_empty() {
                                    da
                                } else {
                                    l.shift(da, dw * self.p.scale, self.p.scale)
                                };
                                l.quad(fill(
                                    Place::new([l.x(caret_a) + 0.5, mid - 7.5, 1.5, 15.0], caret_a),
                                    fa(with_alpha(theme::ACCENT, 0.92)),
                                    0.75,
                                ));
                            }
                            l.text(sl, ba, (dx + dw + 2.0, mid), 0.0, bclip, fa(theme::TEXT_DIM));
                        } else {
                            let disp = format!("{prefix}{value}{suffix}");
                            let vl = self.p.label(fs, &disp, 12.5, false);
                            let tc = mix(theme::TEXT, [1.0, 1.0, 1.0, 1.0], ihv * 0.15);
                            l.text(vl, ba, (box_x + box_w * 0.5, mid), 0.5, bclip, fa(tc));
                        }

                        // Ползунок слева от поля ручного ввода
                        let gap = 14.0;
                        let tw = (inner_w * 0.34).clamp(50.0, 165.0);
                        let x0 = box_x - gap - tw;
                        let hit = UiHit::Slider(field);
                        let hv = self.p.hover_anim(anim_id(8, fid, 0), hit, dt);
                        let drag = self.p.anim(
                            anim_id(8, fid, 1),
                            (self.dragging == Some(DragTarget::Slider(field))) as u8 as f32,
                            FAST,
                            dt,
                        );
                        let th = 4.0;
                        let s0 = l.pin(rr, ra, x0, mid);
                        let s1 = l.pin(rr, ra, x0 + tw, mid);
                        let end = l.tween(s0, s1, norm.clamp(0.0, 1.0), true);
                        let track = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
                        l.quad(fill(Place::new([x0, mid - th * 0.5, tw, th], s0).far_x(s1), fa(track), th * 0.5));
                        if norm > 0.0 {
                            let done: R = [x0, mid - th * 0.5, tw * norm.clamp(0.0, 1.0), th];
                            l.quad(fill(Place::new(done, s0).far_x(end), fa(theme::ACCENT), th * 0.5));
                        }
                        let kx = l.x(end);
                        let around = |d: f32| Place::new([kx - d * 0.5, mid - d * 0.5, d, d], end).far(end, end);
                        let k = 14.0 + 2.0 * hv + 2.0 * drag;
                        if drag > 0.001 {
                            let gl = k + 10.0 * drag;
                            l.quad(fill(around(gl), fa(with_alpha(theme::ACCENT, 0.18 * drag)), gl * 0.5));
                        }
                        let knob = fa(mix(theme::TEXT, [1.0, 1.0, 1.0, 1.0], hv));
                        l.quad(fill(around(k), knob, k * 0.5).border(1.5, fa(theme::ACCENT)));
                        l.hit(cut([x0 - 10.0, mid - 15.0, tw + 20.0, 30.0]), hit);
                        tracks.push((DragTarget::Slider(field), x0, tw));
                        x0 - 10.0
                    }
                    Ctl::Color { field, rgb, presets, preview_count } => {
                        let fid = field_id(field);
                        let cur_rgba = theme::from_rgb(rgb);
                        let expanded = color_picker == Some(field);
                        let is_custom = !presets.contains(&rgb);

                        // Кнопка «#RRGGBB» справа — открывает/закрывает встроенный подбор оттенка (HSV)
                        let pill_w = 90.0;
                        let pill_h = 28.0;
                        let pill_x = inner_right - pill_w;
                        let pill_y = mid - pill_h * 0.5;
                        let pa = l.pin(rr, ra, pill_x, pill_y);
                        let p_br = l.pin(rr, pa, inner_right, pill_y + pill_h);
                        let custom_hit = UiHit::ColorCustom(field);
                        let chv = self.p.hover_anim(anim_id(15, fid, 100), custom_hit, dt);
                        let pbg = if expanded {
                            mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.85), chv)
                        } else {
                            mix(theme::FIELD_BG, theme::TAB_HOVER, chv * 1.4)
                        };
                        let pbrd = if expanded || is_custom {
                            mix(with_alpha(theme::ACCENT, 0.65), theme::ACCENT, chv)
                        } else {
                            mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.65), chv)
                        };
                        l.quad(
                            fill(Place::new([pill_x, pill_y, pill_w, pill_h], pa).far(p_br, p_br), fa(pbg), 7.0)
                                .border(1.0, fa(pbrd)),
                        );
                        let dot_a = l.pin(pa, pa, pill_x + 14.0, mid);
                        let dot_r = Place::new([pill_x + 9.0, mid - 5.0, 10.0, 10.0], dot_a).far(dot_a, dot_a);
                        l.quad(fill(dot_r, fa(cur_rgba), 5.0).border(1.0, fa([1.0, 1.0, 1.0, 0.25])));
                        let hex_str = theme::format_hex(rgb);
                        let hl = self.p.label(fs, &hex_str, 11.5, false);
                        let pill_clip_origin = l.pin(pa, lg.l_top, pill_x + 21.0, lg.top);
                        let pill_clip = Place::new([pill_x + 21.0, lg.top, pill_w - 24.0, lg.bottom - lg.top], pill_clip_origin)
                            .far_y(lg.l_bot);
                        let tc = if expanded { theme::TEXT } else { mix(theme::TEXT_DIM, theme::TEXT, chv) };
                        l.text(hl, pa, (pill_x + 21.0 + (pill_w - 25.0) * 0.5, mid), 0.5, pill_clip, fa(tc));
                        l.hit(cut([pill_x, pill_y, pill_w, pill_h]), custom_hit);

                        // Готовые цветные точки слева от кнопки #HEX
                        let swatch_d = 18.0;
                        let swatch_gap = 6.0;
                        let swatch_step = swatch_d + swatch_gap;
                        let swatches_w = presets.len() as f32 * swatch_d
                            + presets.len().saturating_sub(1) as f32 * swatch_gap;
                        let swatches_x0 = pill_x - 10.0 - swatches_w;
                        for (i, &preset) in presets.iter().enumerate() {
                            let cx = swatches_x0 + i as f32 * swatch_step + swatch_d * 0.5;
                            let sa = l.pin(rr, ra, cx, mid);
                            let hit = UiHit::ColorPreset(field, i);
                            let hv = self.p.hover_anim(anim_id(15, fid, 200 + i as u64), hit, dt);
                            let selected = preset == rgb;
                            let around = |d: f32| Place::new([cx - d * 0.5, mid - d * 0.5, d, d], sa).far(sa, sa);
                            if selected {
                                l.quad(
                                    fill(around(22.0), fa(theme::TOOLBAR_BG), 11.0)
                                        .border(1.5, fa([1.0, 1.0, 1.0, 0.92])),
                                );
                                l.quad(fill(around(14.0), fa(theme::from_rgb(preset)), 7.0));
                            } else {
                                let d = swatch_d + 2.0 * hv;
                                l.quad(
                                    fill(around(d), fa(theme::from_rgb(preset)), d * 0.5)
                                        .border(1.0, fa([1.0, 1.0, 1.0, 0.16 + 0.48 * hv])),
                                );
                            }
                            l.hit(cut([cx - 11.0, mid - 11.0, 22.0, 22.0]), hit);
                        }

                        // Раскрытый встроенный подбор оттенка (живой предпросмотр + H/S/V ползунки)
                        if expanded {
                            self.sync_color_hsv(rgb);
                            let (h_deg, sat, val) = self.color_hsv;
                            let box_y = ry + head_h;
                            let box_h = 134.0;
                            let ba = l.pin(ra, ra, inner_x, box_y);
                            let b_br = l.pin(rr, ba, inner_right, box_y + box_h);
                            l.quad(
                                fill(Place::new([inner_x, box_y, inner_w, box_h], ba).far(b_br, b_br), fa(theme::FIELD_BG), 8.0)
                                    .border(1.0, fa(CARD_BORDER)),
                            );

                            // 1. Живой предпросмотр угасающих вкладок (активная + N угасающих с верхней линией 95%)
                            let px = inner_x + 12.0;
                            let py = box_y + 10.0;
                            let pw = (inner_w - 24.0).max(80.0);
                            let ph = 28.0;
                            let strip_a = l.pin(ba, ba, px, py);
                            let strip_br = l.pin(b_br, strip_a, px + pw, py + ph);
                            l.quad(fill(
                                Place::new([px, py, pw, ph], strip_a).far(strip_br, strip_br),
                                fa(theme::STRIP_BG),
                                6.0,
                            ));
                            let limit = preview_count.max(1) as usize;
                            let shown = limit.min(7);
                            let total_tiles = 1 + shown;
                            let tile_gap = 4.0;
                            let tile_area_w = (pw - 8.0).max(40.0);
                            let tile_w = ((tile_area_w - tile_gap * (total_tiles - 1) as f32) / total_tiles as f32)
                                .max(12.0);
                            let tile_y = py + 3.0;
                            let tile_h = 22.0;
                            for ti in 0..total_tiles {
                                let tx = px + 4.0 + ti as f32 * (tile_w + tile_gap);
                                let ta = l.pin(strip_a, strip_a, tx, tile_y);
                                let t_br = l.pin(strip_a, ta, tx + tile_w, tile_y + tile_h);
                                if ti == 0 {
                                    // Активная вкладка (фон + нижняя акцентная метка)
                                    l.quad(fill(
                                        Place::new([tx, tile_y, tile_w, tile_h], ta).far(t_br, t_br),
                                        fa(theme::TOOLBAR_BG),
                                        5.0,
                                    ));
                                    let ind_w = (tile_w * 0.36).clamp(8.0, 24.0);
                                    let ind_x = tx + (tile_w - ind_w) * 0.5;
                                    let ia = l.pin(ta, ta, ind_x, tile_y + tile_h - 3.0);
                                    l.quad(fill(
                                        Place::new([ind_x, tile_y + tile_h - 3.0, ind_w, 2.0], ia),
                                        fa(theme::ACCENT),
                                        1.0,
                                    ));
                                } else {
                                    // Угасающая вкладка: верхняя центральная линия 95%
                                    l.quad(fill(
                                        Place::new([tx, tile_y, tile_w, tile_h], ta).far(t_br, t_br),
                                        fa([1.0, 1.0, 1.0, 0.028]),
                                        5.0,
                                    ));
                                    let rank = ti - 1;
                                    let a = tab_trace_alpha(rank, limit);
                                    let lw = tile_w * TAB_TRACE_WIDTH_FRAC;
                                    let lx = tx + (tile_w - lw) * 0.5;
                                    let la = l.pin(ta, ta, lx, tile_y + 2.0);
                                    l.quad(fill(
                                        Place::new([lx, tile_y + 2.0, lw, 2.0], la),
                                        fa(with_alpha(cur_rgba, a)),
                                        1.0,
                                    ));
                                }
                            }

                            // 2. Три HSV-ползунка: оттенок, насыщенность, яркость
                            let lab_x = inner_x + 12.0;
                            let lab_w = 104.0;
                            let val_w = 42.0;
                            let val_right = inner_right - 12.0;
                            let track_x = lab_x + lab_w + 8.0;
                            let track_w = (val_right - val_w - 10.0 - track_x).max(80.0);
                            let track_h = 6.0;
                            let hue_stops: [Rgba; 7] = [
                                [1.0, 0.0, 0.0, 1.0],
                                [1.0, 1.0, 0.0, 1.0],
                                [0.0, 1.0, 0.0, 1.0],
                                [0.0, 1.0, 1.0, 1.0],
                                [0.0, 0.0, 1.0, 1.0],
                                [1.0, 0.0, 1.0, 1.0],
                                [1.0, 0.0, 0.0, 1.0],
                            ];
                            let channels = [
                                (
                                    0u8,
                                    lang.pick("Оттенок", "Hue"),
                                    (h_deg / 360.0).clamp(0.0, 1.0),
                                    format!("{}°", h_deg.round() as u32 % 360),
                                ),
                                (
                                    1u8,
                                    lang.pick("Насыщенность", "Saturation"),
                                    sat.clamp(0.0, 1.0),
                                    format!("{}%", (sat * 100.0).round() as u32),
                                ),
                                (
                                    2u8,
                                    lang.pick("Яркость", "Brightness"),
                                    val.clamp(0.0, 1.0),
                                    format!("{}%", (val * 100.0).round() as u32),
                                ),
                            ];
                            for (ch, ch_name, nv, val_str) in channels {
                                let sy = box_y + 46.0 + ch as f32 * 26.0;
                                let smid = sy + 13.0;
                                let sa = l.pin(ba, ba, lab_x, smid);
                                let s0 = l.pin(ba, sa, track_x, smid);
                                let s1 = l.pin(b_br, sa, track_x + track_w, smid);
                                let end = l.tween(s0, s1, nv, true);
                                let hit = UiHit::ColorSlider(field, ch);
                                let hv = self.p.hover_anim(anim_id(15, fid, ch as u64), hit, dt);
                                let drag = self.p.anim(
                                    anim_id(15, fid, 10 + ch as u64),
                                    (self.dragging == Some(DragTarget::ColorChannel(field, ch))) as u8 as f32,
                                    FAST,
                                    dt,
                                );

                                let cl = self.p.label(fs, ch_name, 12.0, false);
                                let lab_clip_origin = l.pin(ba, lg.l_top, lab_x, lg.top);
                                let lab_clip = Place::new([lab_x, lg.top, lab_w, lg.bottom - lg.top], lab_clip_origin).far_y(lg.l_bot);
                                l.text(cl, sa, (lab_x, smid), 0.0, lab_clip, fa(theme::TEXT_DIM));

                                // Градиентная дорожка канала
                                let ty = smid - track_h * 0.5;
                                match ch {
                                    0 => {
                                        let cap = track_h * 0.5;
                                        let in_l = l.pin(s0, sa, track_x + cap, smid);
                                        let in_r = l.pin(s1, sa, track_x + track_w - cap, smid);
                                        let red = fa(hue_stops[0]);
                                        l.quad(fill(Place::new([track_x, ty, track_h, track_h], s0), red, cap));
                                        let rcap_a = l.pin(s1, sa, track_x + track_w - track_h, ty);
                                        l.quad(fill(
                                            Place::new([track_x + track_w - track_h, ty, track_h, track_h], rcap_a),
                                            red,
                                            cap,
                                        ));
                                        let inner_len = (track_w - track_h).max(6.0);
                                        let mut prev_a = in_l;
                                        for si in 0..6 {
                                            let next_a = if si == 5 {
                                                in_r
                                            } else {
                                                l.tween(in_l, in_r, (si + 1) as f32 / 6.0, true)
                                            };
                                            let sx0 = track_x + cap + inner_len * (si as f32 / 6.0);
                                            let sx1 = track_x + cap + inner_len * ((si + 1) as f32 / 6.0);
                                            l.quad(
                                                fill(
                                                    Place::new([sx0, ty, sx1 - sx0, track_h], prev_a).far_x(next_a),
                                                    fa(hue_stops[si]),
                                                    0.0,
                                                )
                                                .gradient_to(fa(hue_stops[si + 1])),
                                            );
                                            prev_a = next_a;
                                        }
                                    }
                                    1 => {
                                        let c0 = fa(theme::from_rgb(theme::hsv_to_rgb(h_deg, 0.0, val)));
                                        let c1 = fa(theme::from_rgb(theme::hsv_to_rgb(h_deg, 1.0, val)));
                                        l.quad(
                                            fill(
                                                Place::new([track_x, ty, track_w, track_h], s0).far_x(s1),
                                                c0,
                                                track_h * 0.5,
                                            )
                                            .gradient_to(c1),
                                        );
                                    }
                                    _ => {
                                        let c0 = fa([0.0, 0.0, 0.0, 1.0]);
                                        let c1 = fa(theme::from_rgb(theme::hsv_to_rgb(h_deg, sat, 1.0)));
                                        l.quad(
                                            fill(
                                                Place::new([track_x, ty, track_w, track_h], s0).far_x(s1),
                                                c0,
                                                track_h * 0.5,
                                            )
                                            .gradient_to(c1),
                                        );
                                    }
                                }

                                // Бегунок канала
                                let kx = l.x(end);
                                let around = |d: f32| Place::new([kx - d * 0.5, smid - d * 0.5, d, d], end).far(end, end);
                                let k = 13.0 + 2.0 * hv + 2.0 * drag;
                                let knob_fill = if ch == 0 {
                                    theme::from_rgb(theme::hsv_to_rgb(h_deg, 1.0, 1.0))
                                } else {
                                    cur_rgba
                                };
                                if drag > 0.001 {
                                    let gl = k + 9.0 * drag;
                                    l.quad(fill(around(gl), fa(with_alpha(knob_fill, 0.24 * drag)), gl * 0.5));
                                }
                                l.quad(fill(around(k), fa(knob_fill), k * 0.5).border(1.5, fa([1.0, 1.0, 1.0, 0.92])));

                                let vl = self.p.label(fs, &val_str, 12.0, false);
                                let val_clip_origin = l.pin(b_br, lg.l_top, val_right - val_w, lg.top);
                                let val_clip = Place::new([val_right - val_w, lg.top, val_w, lg.bottom - lg.top], val_clip_origin)
                                    .far_y(lg.l_bot);
                                l.text(vl, b_br, (val_right, smid), 1.0, val_clip, fa(theme::TEXT));
                                l.hit(cut([track_x - 8.0, smid - 12.0, track_w + 16.0, 24.0]), hit);
                                tracks.push((DragTarget::ColorChannel(field, ch), track_x, track_w));
                            }
                        }

                        swatches_x0
                    }
                    Ctl::ToolbarButtons { active, .. } => {
                        // Правый элемент шапки строки: «Нет кнопок» или кнопка «Убрать все»
                        let head_right_left = if active.is_empty() {
                            let lab = self.p.label(fs, lang.pick("Нет кнопок", "No buttons"), 12.0, false);
                            let bw = self.p.text_w(lab) + 18.0;
                            let bh = 24.0;
                            let bx = inner_right - bw;
                            let by = mid - bh * 0.5;
                            let pa = l.pin(rr, ra, bx, by);
                            let p_br = l.pin(rr, pa, inner_right, by + bh);
                            l.quad(
                                fill(Place::new([bx, by, bw, bh], pa).far(p_br, p_br), fa(theme::FIELD_BG), 6.0)
                                    .border(1.0, fa(CARD_BORDER)),
                            );
                            l.text(lab, pa, (bx + bw * 0.5, mid), 0.5, lg.clip, fa(theme::TEXT_FAINT));
                            bx
                        } else {
                            let lab = self.p.label(fs, lang.pick("Убрать все", "Clear all"), 12.0, false);
                            let bw = (self.p.text_w(lab) + 20.0).max(76.0);
                            let bh = 26.0;
                            let bx = inner_right - bw;
                            let by = mid - bh * 0.5;
                            let pa = l.pin(rr, ra, bx, by);
                            let p_br = l.pin(rr, pa, inner_right, by + bh);
                            let hv = self.p.hover_anim(anim_id(16, 0, 0), UiHit::ToolbarButtonsClear, dt);
                            let bg = mix(theme::FIELD_BG, with_alpha(theme::CLOSE_RED, 0.22), hv);
                            let brd = mix(CARD_BORDER, with_alpha(theme::CLOSE_RED, 0.58), hv);
                            let tc = mix(theme::TEXT_DIM, [1.0, 0.82, 0.84, 1.0], hv);
                            l.quad(
                                fill(Place::new([bx, by, bw, bh], pa).far(p_br, p_br), fa(bg), 7.0)
                                    .border(1.0, fa(brd)),
                            );
                            l.text(lab, pa, (bx + bw * 0.5, mid), 0.5, lg.clip, fa(tc));
                            l.hit(cut([bx, by, bw, bh]), UiHit::ToolbarButtonsClear);
                            bx
                        };

                        // Встроенная область редактирования: живой предпросмотр панели + сетка кнопок
                        let box_y = ry + head_h;
                        let box_h = toolbar_editor_box_h(inner_w);
                        let ba = l.pin(ra, ra, inner_x, box_y);
                        let b_br = l.pin(rr, ba, inner_right, box_y + box_h);
                        l.quad(
                            fill(Place::new([inner_x, box_y, inner_w, box_h], ba).far(b_br, b_br), fa(theme::FIELD_BG), 8.0)
                                .border(1.0, fa(CARD_BORDER)),
                        );

                        let px = inner_x + 10.0;
                        let py = box_y + 10.0;
                        let pw = (inner_w - 20.0).max(80.0);
                        let ph = TB_PREVIEW_H;
                        let pmid = py + ph * 0.5;
                        let strip_a = l.pin(ba, ba, px, py);
                        let strip_br = l.pin(b_br, strip_a, px + pw, py + ph);
                        l.quad(
                            fill(Place::new([px, py, pw, ph], strip_a).far(strip_br, strip_br), fa(theme::TOOLBAR_BG), 7.0)
                                .border(1.0, fa([1.0, 1.0, 1.0, 0.06])),
                        );

                        // 1. Декоративные стрелки слева в предпросмотре
                        let addr_x = if pw >= 240.0 {
                            let nav_col = fa(theme::TEXT_FAINT);
                            for (ni, (glyph, size)) in
                                [(ICON_BACK, 9.5), (ICON_FWD, 9.5), (ICON_RELOAD, 9.0)].into_iter().enumerate()
                            {
                                let il = self.p.label_of(fs, glyph, size, Font::Icon);
                                l.text(il, strip_a, (px + 14.0 + ni as f32 * 15.0, pmid), 0.5, lg.clip, nav_col);
                            }
                            px + 58.0
                        } else {
                            px + 6.0
                        };

                        // 2. Активные кнопки справа в предпросмотре (в реальном порядке, клик — убрать)
                        let pbtn = 24.0;
                        let pgap = 3.0;
                        let pstep = pbtn + pgap;
                        let active_n = active.len();
                        let btns_total_w = if active_n == 0 {
                            0.0
                        } else {
                            active_n as f32 * pbtn + (active_n - 1) as f32 * pgap
                        };
                        let btns_x0 = px + pw - 5.0 - btns_total_w;
                        let mut leftmost_btn_a: Option<usize> = None;
                        for (idx, &tb) in active.iter().enumerate() {
                            let bx = btns_x0 + idx as f32 * pstep;
                            let by = py + (ph - pbtn) * 0.5;
                            let pba = l.pin(strip_br, strip_a, bx, by);
                            let pb_br = l.pin(strip_br, pba, bx + pbtn, by + pbtn);
                            if idx == 0 {
                                leftmost_btn_a = Some(pba);
                            }
                            let focused = matches!(
                                self.p.hover,
                                UiHit::ToolbarButtonToggle(b) | UiHit::ToolbarButtonMove(b, _) if b == tb
                            );
                            let focus_a = self.p.anim(anim_id(16, 2, tb.index() as u64), focused as u8 as f32, FAST, dt);
                            let pbg = mix([1.0, 1.0, 1.0, 0.045], with_alpha(theme::ACCENT_DIM, 0.72), focus_a);
                            let pbrd = mix([1.0, 1.0, 1.0, 0.08], with_alpha(theme::ACCENT, 0.85), focus_a);
                            l.quad(
                                fill(Place::new([bx, by, pbtn, pbtn], pba).far(pb_br, pb_br), fa(pbg), 6.0)
                                    .border(1.0, fa(pbrd)),
                            );
                            let il = self.p.label_of(fs, tb.icon(), 11.5, Font::Icon);
                            let ic = mix(theme::TEXT_DIM, theme::TEXT, 0.35 + 0.65 * focus_a);
                            l.text(il, pba, (bx + pbtn * 0.5, pmid), 0.5, lg.clip, fa(ic));
                            l.hit(cut([bx, by, pbtn, pbtn]), UiHit::ToolbarButtonToggle(tb));
                        }

                        // 3. Мини-адресная строка в предпросмотре (тянется до правого края, если кнопок нет)
                        let addr_right = if active_n == 0 { px + pw - 6.0 } else { btns_x0 - 6.0 };
                        let addr_w = (addr_right - addr_x).max(0.0);
                        if addr_w >= 14.0 {
                            let addr_h = 22.0;
                            let addr_y = py + (ph - addr_h) * 0.5;
                            let aa = l.pin(strip_a, strip_a, addr_x, addr_y);
                            let a_br = l.pin(leftmost_btn_a.unwrap_or(strip_br), aa, addr_x + addr_w, addr_y + addr_h);
                            l.quad(
                                fill(Place::new([addr_x, addr_y, addr_w, addr_h], aa).far(a_br, a_br), fa(theme::FIELD_BG), 6.0)
                                    .border(1.0, fa([1.0, 1.0, 1.0, 0.05])),
                            );
                            if addr_w >= 40.0 {
                                let lock_l = self.p.label_of(fs, ICON_LOCK, 9.0, Font::Icon);
                                l.text(lock_l, aa, (addr_x + 11.0, pmid), 0.5, lg.clip, fa(theme::TEXT_FAINT));
                                let bar_w = (addr_w * 0.34).clamp(18.0, 96.0).min((addr_w - 30.0).max(0.0));
                                if bar_w >= 10.0 {
                                    let bar_a = l.pin(aa, aa, addr_x + 22.0, pmid - 2.0);
                                    l.quad(fill(
                                        Place::new([addr_x + 22.0, pmid - 2.0, bar_w, 4.0], bar_a),
                                        fa([1.0, 1.0, 1.0, 0.09]),
                                        2.0,
                                    ));
                                }
                            }
                        }

                        // 4. Сетка доступных кнопок: клик — добавить/убрать, ‹ › — сдвинуть порядок
                        let cols = toolbar_editor_cols(inner_w);
                        let col_w = if cols == 2 { (pw - TB_TILE_GAP) * 0.5 } else { pw };
                        let grid_y = py + ph + 10.0;
                        let can_reorder = active.len() > 1;
                        for (idx, tb) in ToolbarButton::ALL.into_iter().enumerate() {
                            let row_i = idx / cols;
                            let col_i = idx % cols;
                            let tx = px + col_i as f32 * (col_w + TB_TILE_GAP);
                            let ty = grid_y + row_i as f32 * (TB_TILE_H + TB_TILE_GAP);
                            let tmid = ty + TB_TILE_H * 0.5;
                            let ta = l.pin(strip_a, ba, tx, ty);
                            let t_br = if col_i + 1 == cols {
                                l.pin(strip_br, ta, px + pw, ty + TB_TILE_H)
                            } else {
                                l.pin(strip_a, ta, tx + col_w, ty + TB_TILE_H)
                            };

                            let active_pos = active.iter().position(|&b| b == tb);
                            let enabled = active_pos.is_some();
                            let toggle_hit = UiHit::ToolbarButtonToggle(tb);
                            let hv = self.p.hover_anim(anim_id(16, 1, tb.index() as u64), toggle_hit, dt);
                            let (tbg, tbrd) = if enabled {
                                (
                                    mix(with_alpha(theme::ACCENT_DIM, 0.30), with_alpha(theme::ACCENT_DIM, 0.48), hv),
                                    mix(with_alpha(theme::ACCENT, 0.48), with_alpha(theme::ACCENT, 0.85), hv),
                                )
                            } else {
                                (
                                    mix([1.0, 1.0, 1.0, 0.025], theme::TOOLBAR_BG, hv),
                                    mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.80), hv),
                                )
                            };
                            l.quad(
                                fill(Place::new([tx, ty, col_w, TB_TILE_H], ta).far(t_br, t_br), fa(tbg), 7.0)
                                    .border(1.0, fa(tbrd)),
                            );
                            l.hit(cut([tx, ty, col_w, TB_TILE_H]), toggle_hit);

                            // Иконка кнопки слева
                            let ic_l = self.p.label_of(fs, tb.icon(), 13.0, Font::Icon);
                            let ic_col = if enabled {
                                mix(theme::ACCENT, [1.0; 4], hv * 0.25)
                            } else {
                                mix(theme::TEXT_DIM, theme::TEXT, hv)
                            };
                            l.text(ic_l, ta, (tx + 17.0, tmid), 0.5, lg.clip, fa(ic_col));

                            // Индикатор справа (✓/× для активной, + для скрытой)
                            let status_x = tx + col_w - 15.0;
                            if enabled {
                                let (glyph, sz, col) = if hv > 0.5 {
                                    (ICON_CLEAR, 8.5, mix(theme::TEXT_DIM, theme::TEXT, hv))
                                } else {
                                    (ICON_CHECK, 10.0, theme::ACCENT)
                                };
                                let sl = self.p.label_of(fs, glyph, sz, Font::Icon);
                                l.text(sl, t_br, (status_x, tmid), 0.5, lg.clip, fa(col));
                            } else {
                                let pl = self.p.label_of(fs, ICON_ADD, 9.5, Font::Icon);
                                l.text(pl, t_br, (status_x, tmid), 0.5, lg.clip, fa(mix(theme::TEXT_FAINT, theme::TEXT, hv)));
                            }

                            // Стрелки перемещения ‹ ›, если на панели больше одной кнопки
                            if let Some(pos) = active_pos
                                && can_reorder
                            {
                                let mb = 22.0;
                                let my_b = tmid - mb * 0.5;
                                let rx = tx + col_w - 28.0 - mb;
                                let lx = rx - 2.0 - mb;
                                for (mx_b, dir, can_move, glyph, anim_k) in [
                                    (lx, -1, pos > 0, ICON_LEFT, 3u64),
                                    (rx, 1, pos + 1 < active.len(), ICON_RIGHT, 4u64),
                                ] {
                                    let mhit = UiHit::ToolbarButtonMove(tb, dir);
                                    let mhv = if can_move {
                                        self.p.hover_anim(anim_id(16, anim_k, tb.index() as u64), mhit, dt)
                                    } else {
                                        0.0
                                    };
                                    let ma = l.pin(t_br, ta, mx_b, my_b);
                                    let m_br = l.pin(t_br, ma, mx_b + mb, my_b + mb);
                                    let mbg = if can_move {
                                        mix([1.0, 1.0, 1.0, 0.04], with_alpha(theme::ACCENT_DIM, 0.78), mhv)
                                    } else {
                                        [1.0, 1.0, 1.0, 0.015]
                                    };
                                    let mc = if can_move {
                                        mix(theme::TEXT_DIM, theme::TEXT, mhv)
                                    } else {
                                        with_alpha(theme::TEXT_FAINT, 0.45)
                                    };
                                    l.quad(fill(Place::new([mx_b, my_b, mb, mb], ma).far(m_br, m_br), fa(mbg), 5.0));
                                    let gl = self.p.label_of(fs, glyph, 9.5, Font::Icon);
                                    l.text(gl, ma, (mx_b + mb * 0.5, tmid), 0.5, lg.clip, fa(mc));
                                    l.hit(
                                        cut([mx_b, my_b, mb, mb]),
                                        if can_move { mhit } else { UiHit::Panel },
                                    );
                                }
                            }

                            // Название кнопки
                            let right_pad = if enabled && can_reorder { 78.0 } else { 28.0 };
                            let label_w = (col_w - 33.0 - right_pad).max(32.0);
                            let lab_origin = l.pin(ta, lg.l_top, tx + 33.0, lg.top);
                            let lab_clip = Place::new([tx + 33.0, lg.top, label_w, lg.bottom - lg.top], lab_origin)
                                .far_y(lg.l_bot);
                            let nl = self.p.label(fs, tb.title(lang), 12.5, false);
                            let nc = if enabled { theme::TEXT } else { mix(theme::TEXT_DIM, theme::TEXT, hv) };
                            l.text(nl, ta, (tx + 33.0, tmid), 0.0, lab_clip, fa(nc));
                        }

                        head_right_left
                    }
                    Ctl::ContextMenuItems { scope, .. } => {
                        let scope_id = match scope {
                            ContextMenuScope::Page => 0u64,
                            ContextMenuScope::Tab => 1u64,
                        };
                        let (active_count, total_count, is_default, expanded) = match scope {
                            ContextMenuScope::Page => (
                                st.page_menu_items.len(),
                                PageMenuItem::COUNT,
                                st.is_page_menu_default(),
                                self.page_menu_expanded,
                            ),
                            ContextMenuScope::Tab => (
                                st.tab_menu_items.len(),
                                TabMenuItem::COUNT,
                                st.is_tab_menu_default(),
                                self.tab_menu_expanded,
                            ),
                        };

                        // Кнопка раскрытия / сворачивания справа в шапке строки
                        let expand_hit = UiHit::ContextMenuExpand(scope);
                        let btn_text = if expanded {
                            match lang {
                                Lang::Ru => format!("Свернуть ({active_count}/{total_count})"),
                                Lang::En => format!("Collapse ({active_count}/{total_count})"),
                            }
                        } else {
                            match lang {
                                Lang::Ru => format!("Настроить ({active_count}/{total_count})"),
                                Lang::En => format!("Customize ({active_count}/{total_count})"),
                            }
                        };
                        let bl = self.p.label(fs, &btn_text, 12.0, false);
                        let bw = (self.p.text_w(bl) + 34.0).max(116.0);
                        let bh = 30.0;
                        let bx = inner_right - bw;
                        let by = mid - bh * 0.5;
                        let ba_btn = l.pin(rr, ra, bx, by);
                        let b_br = l.pin(rr, ba_btn, inner_right, by + bh);
                        let hv = self.p.hover_anim(anim_id(17, scope_id, 0), expand_hit, dt);
                        let (bg, brd, tc) = if expanded {
                            (
                                mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.85), hv),
                                mix(with_alpha(theme::ACCENT, 0.50), with_alpha(theme::ACCENT, 0.85), hv),
                                theme::TEXT,
                            )
                        } else {
                            (
                                mix(theme::FIELD_BG, theme::TAB_HOVER, hv),
                                mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.80), hv),
                                mix(theme::TEXT_DIM, theme::TEXT, hv),
                            )
                        };
                        l.quad(
                            fill(Place::new([bx, by, bw, bh], ba_btn).far(b_br, b_br), fa(bg), 8.0)
                                .border(1.0, fa(brd)),
                        );
                        l.text(bl, ba_btn, (bx + 12.0, mid), 0.0, lg.clip, fa(tc));
                        let chev = self.p.label_of(fs, if expanded { ICON_UP } else { ICON_DOWN }, 9.0, Font::Icon);
                        l.text(chev, b_br, (inner_right - 13.0, mid), 0.5, lg.clip, fa(tc));
                        l.hit(cut([bx, by, bw, bh]), expand_hit);

                        if expanded {
                            let box_y = ry + head_h;
                            let box_h = context_menu_editor_box_h(scope);
                            let ba = l.pin(ra, ra, inner_x, box_y);
                            let box_br = l.pin(rr, ba, inner_right, box_y + box_h);
                            l.quad(
                                fill(Place::new([inner_x, box_y, inner_w, box_h], ba).far(box_br, box_br), fa(theme::FIELD_BG), 8.0)
                                    .border(1.0, fa(CARD_BORDER)),
                            );

                            let px = inner_x + 10.0;
                            let pw = (inner_w - 20.0).max(80.0);
                            let ty_bar = box_y + 10.0;
                            let tmid = ty_bar + CM_TOOLBAR_H * 0.5;
                            let strip_a = l.pin(ba, ba, px, ty_bar);
                            let strip_br = l.pin(box_br, strip_a, px + pw, ty_bar + CM_TOOLBAR_H);

                            // Кнопки быстрых действий справа в панели редактора: [Все] [Скрыть] [Сброс]
                            let mut action_right = px + pw;
                            let mut draw_bar_btn =
                                |p: &mut Panel<UiHit>,
                                 l: &mut Lay<UiHit>,
                                 fs: &mut FontSystem,
                                 label: &str,
                                 enabled: bool,
                                 danger: bool,
                                 hit: UiHit,
                                 anim_k: u64| {
                                    let lb = p.label(fs, label, 11.5, false);
                                    let w = (p.text_w(lb) + 18.0).max(54.0);
                                    let bh_s = 26.0;
                                    let x_b = action_right - w;
                                    let y_b = tmid - bh_s * 0.5;
                                    let a0 = l.pin(strip_br, strip_a, x_b, y_b);
                                    let a1 = l.pin(strip_br, a0, action_right, y_b + bh_s);
                                    let hv_b = if enabled {
                                        p.hover_anim(anim_id(17, scope_id * 10 + anim_k, 0), hit, dt)
                                    } else {
                                        0.0
                                    };
                                    let (bg_b, brd_b, tc_b) = if !enabled {
                                        ([1.0, 1.0, 1.0, 0.015], [1.0, 1.0, 1.0, 0.04], with_alpha(theme::TEXT_FAINT, 0.45))
                                    } else if danger {
                                        (
                                            mix([1.0, 1.0, 1.0, 0.03], with_alpha(theme::CLOSE_RED, 0.22), hv_b),
                                            mix(CARD_BORDER, with_alpha(theme::CLOSE_RED, 0.58), hv_b),
                                            mix(theme::TEXT_DIM, [1.0, 0.82, 0.84, 1.0], hv_b),
                                        )
                                    } else {
                                        (
                                            mix([1.0, 1.0, 1.0, 0.03], with_alpha(theme::ACCENT_DIM, 0.60), hv_b),
                                            mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.65), hv_b),
                                            mix(theme::TEXT_DIM, theme::TEXT, hv_b),
                                        )
                                    };
                                    l.quad(
                                        fill(Place::new([x_b, y_b, w, bh_s], a0).far(a1, a1), fa(bg_b), 6.0)
                                            .border(1.0, fa(brd_b)),
                                    );
                                    l.text(lb, a0, (x_b + w * 0.5, tmid), 0.5, lg.clip, fa(tc_b));
                                    if enabled {
                                        l.hit(cut([x_b, y_b, w, bh_s]), hit);
                                    }
                                    action_right = x_b - 6.0;
                                };

                            draw_bar_btn(
                                &mut self.p,
                                &mut l,
                                fs,
                                lang.pick("По умолчанию", "Reset"),
                                !is_default,
                                false,
                                UiHit::ContextMenuReset(scope),
                                1,
                            );
                            draw_bar_btn(
                                &mut self.p,
                                &mut l,
                                fs,
                                lang.pick("Скрыть все", "Hide all"),
                                active_count > 0,
                                true,
                                UiHit::ContextMenuClear(scope),
                                2,
                            );
                            draw_bar_btn(
                                &mut self.p,
                                &mut l,
                                fs,
                                lang.pick("Все", "All"),
                                active_count < total_count,
                                false,
                                UiHit::ContextMenuEnableAll(scope),
                                3,
                            );

                            // Счётчик слева в панели редактора
                            let status_txt = match lang {
                                Lang::Ru => format!("Показано: {active_count} из {total_count}"),
                                Lang::En => format!("Shown: {active_count} of {total_count}"),
                            };
                            let status_avail = (action_right - px - 4.0).max(20.0);
                            if status_avail >= 48.0 {
                                let sl = self.p.label(fs, &status_txt, 12.0, false);
                                let s_origin = l.pin(strip_a, lg.l_top, px, lg.top);
                                let s_clip = Place::new([px, lg.top, status_avail, lg.bottom - lg.top], s_origin)
                                    .far_y(lg.l_bot);
                                l.text(sl, strip_a, (px + 2.0, tmid), 0.0, s_clip, fa(theme::TEXT_DIM));
                            }

                            // Упорядоченный список: сначала активные в их реальном порядке, затем скрытые
                            let ordered: Vec<(usize, &'static str, &'static str, &'static str, Option<usize>)> =
                                match scope {
                                    ContextMenuScope::Page => {
                                        let mut v = Vec::with_capacity(PageMenuItem::COUNT);
                                        for (pos, &it) in st.page_menu_items.iter().enumerate() {
                                            v.push((it.index(), it.icon(), it.title(lang), it.group().label(lang), Some(pos)));
                                        }
                                        for it in PageMenuItem::ALL {
                                            if !st.page_menu_items.contains(&it) {
                                                v.push((it.index(), it.icon(), it.title(lang), it.group().label(lang), None));
                                            }
                                        }
                                        v
                                    }
                                    ContextMenuScope::Tab => {
                                        let mut v = Vec::with_capacity(TabMenuItem::COUNT);
                                        for (pos, &it) in st.tab_menu_items.iter().enumerate() {
                                            v.push((it.index(), it.icon(), it.title(lang), it.group().label(lang), Some(pos)));
                                        }
                                        for it in TabMenuItem::ALL {
                                            if !st.tab_menu_items.contains(&it) {
                                                v.push((it.index(), it.icon(), it.title(lang), it.group().label(lang), None));
                                            }
                                        }
                                        v
                                    }
                                };

                            let list_y0 = ty_bar + CM_TOOLBAR_H + 8.0;
                            let can_reorder = active_count > 1;
                            let show_group_pill = pw >= 390.0;

                            for (row_idx, &(item_idx, icon_glyph, title_str, grp_label, active_pos)) in
                                ordered.iter().enumerate()
                            {
                                let iy = list_y0 + row_idx as f32 * (CM_ROW_H + CM_ROW_GAP);
                                if iy + CM_ROW_H < lg.top || iy > lg.bottom {
                                    continue;
                                }
                                let imid = iy + CM_ROW_H * 0.5;
                                let ia = l.pin(strip_a, ba, px, iy);
                                let i_br = l.pin(strip_br, ia, px + pw, iy + CM_ROW_H);

                                let enabled = active_pos.is_some();
                                let toggle_hit = UiHit::ContextMenuItemToggle(scope, item_idx);
                                let hv_i = self.p.hover_anim(
                                    anim_id(18, scope_id * 100 + item_idx as u64, 0),
                                    toggle_hit,
                                    dt,
                                );
                                let (ibg, ibrd) = if enabled {
                                    (
                                        mix(with_alpha(theme::ACCENT_DIM, 0.26), with_alpha(theme::ACCENT_DIM, 0.44), hv_i),
                                        mix(with_alpha(theme::ACCENT, 0.42), with_alpha(theme::ACCENT, 0.78), hv_i),
                                    )
                                } else {
                                    (
                                        mix([1.0, 1.0, 1.0, 0.022], theme::TOOLBAR_BG, hv_i),
                                        mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.75), hv_i),
                                    )
                                };
                                l.quad(
                                    fill(Place::new([px, iy, pw, CM_ROW_H], ia).far(i_br, i_br), fa(ibg), 7.0)
                                        .border(1.0, fa(ibrd)),
                                );
                                l.hit(cut([px, iy, pw, CM_ROW_H]), toggle_hit);

                                // Номер позиции (для активных) + иконка
                                let mut left_x = px + 10.0;
                                if let Some(pos) = active_pos {
                                    let num_s = format!("{}", pos + 1);
                                    let nl = self.p.label(fs, &num_s, 10.5, false);
                                    l.text(nl, ia, (left_x + 8.0, imid), 0.5, lg.clip, fa(theme::TEXT_FAINT));
                                    left_x += 22.0;
                                }
                                let il = self.p.label_of(fs, icon_glyph, 12.0, Font::Icon);
                                let ic_col = if enabled {
                                    mix(theme::ACCENT, [1.0; 4], hv_i * 0.22)
                                } else {
                                    mix(theme::TEXT_FAINT, theme::TEXT_DIM, hv_i)
                                };
                                l.text(il, ia, (left_x + 7.0, imid), 0.5, lg.clip, fa(ic_col));
                                left_x += 22.0;

                                // Справа: ✓/×/+ + стрелки ▲ ▼ (для активных) + бейдж категории
                                let status_x = px + pw - 15.0;
                                if enabled {
                                    let (glyph, sz, col) = if hv_i > 0.5 {
                                        (ICON_CLEAR, 8.5, mix(theme::TEXT_DIM, theme::TEXT, hv_i))
                                    } else {
                                        (ICON_CHECK, 10.0, theme::ACCENT)
                                    };
                                    let sl = self.p.label_of(fs, glyph, sz, Font::Icon);
                                    l.text(sl, i_br, (status_x, imid), 0.5, lg.clip, fa(col));
                                } else {
                                    let pl = self.p.label_of(fs, ICON_ADD, 9.5, Font::Icon);
                                    l.text(pl, i_br, (status_x, imid), 0.5, lg.clip, fa(mix(theme::TEXT_FAINT, theme::TEXT, hv_i)));
                                }

                                let mut right_bound = px + pw - 28.0;
                                if let Some(pos) = active_pos
                                    && can_reorder
                                {
                                    let mb = 22.0;
                                    let my_b = imid - mb * 0.5;
                                    let dn_x = right_bound - mb;
                                    let up_x = dn_x - 3.0 - mb;
                                    for (mx_b, dir, can_move, glyph, ak) in [
                                        (up_x, -1, pos > 0, ICON_UP, 1u64),
                                        (dn_x, 1, pos + 1 < active_count, ICON_DOWN, 2u64),
                                    ] {
                                        let mhit = UiHit::ContextMenuItemMove(scope, item_idx, dir);
                                        let mhv = if can_move {
                                            self.p.hover_anim(
                                                anim_id(18, scope_id * 100 + item_idx as u64, ak),
                                                mhit,
                                                dt,
                                            )
                                        } else {
                                            0.0
                                        };
                                        let ma = l.pin(i_br, ia, mx_b, my_b);
                                        let m_br = l.pin(i_br, ma, mx_b + mb, my_b + mb);
                                        let mbg = if can_move {
                                            mix([1.0, 1.0, 1.0, 0.04], with_alpha(theme::ACCENT_DIM, 0.78), mhv)
                                        } else {
                                            [1.0, 1.0, 1.0, 0.015]
                                        };
                                        let mc = if can_move {
                                            mix(theme::TEXT_DIM, theme::TEXT, mhv)
                                        } else {
                                            with_alpha(theme::TEXT_FAINT, 0.42)
                                        };
                                        l.quad(fill(Place::new([mx_b, my_b, mb, mb], ma).far(m_br, m_br), fa(mbg), 5.0));
                                        let gl = self.p.label_of(fs, glyph, 9.0, Font::Icon);
                                        l.text(gl, ma, (mx_b + mb * 0.5, imid), 0.5, lg.clip, fa(mc));
                                        l.hit(
                                            cut([mx_b, my_b, mb, mb]),
                                            if can_move { mhit } else { UiHit::Panel },
                                        );
                                    }
                                    right_bound = up_x - 8.0;
                                }

                                if show_group_pill {
                                    let gl = self.p.label(fs, grp_label, 10.5, false);
                                    let gw = self.p.text_w(gl) + 12.0;
                                    let gh = 19.0;
                                    if right_bound - gw - 10.0 > left_x + 120.0 {
                                        let gx = right_bound - gw;
                                        let gy = imid - gh * 0.5;
                                        let ga = l.pin(i_br, ia, gx, gy);
                                        let g_br = l.pin(i_br, ga, right_bound, gy + gh);
                                        l.quad(fill(
                                            Place::new([gx, gy, gw, gh], ga).far(g_br, g_br),
                                            fa([1.0, 1.0, 1.0, 0.04]),
                                            5.0,
                                        ));
                                        l.text(gl, ga, (gx + gw * 0.5, imid), 0.5, lg.clip, fa(theme::TEXT_FAINT));
                                        right_bound = gx - 8.0;
                                    }
                                }

                                let label_w = (right_bound - left_x).max(32.0);
                                let lab_origin = l.pin(ia, lg.l_top, left_x, lg.top);
                                let lab_clip = Place::new([left_x, lg.top, label_w, lg.bottom - lg.top], lab_origin)
                                    .far_y(lg.l_bot);
                                let tl = self.p.label(fs, title_str, 12.5, false);
                                let nc = if enabled {
                                    theme::TEXT
                                } else {
                                    mix(theme::TEXT_DIM, theme::TEXT, hv_i)
                                };
                                l.text(tl, ia, (left_x, imid), 0.0, lab_clip, fa(nc));
                            }
                        }

                        bx
                    }
                    Ctl::Button(field, label) => {
                        let fid = field_id(field);
                        let hit = UiHit::Button(field);
                        let bl = self.p.label(fs, label, 12.5, false);
                        let bw = (self.p.text_w(bl) + 28.0).max(84.0);
                        let bh = 30.0;
                        let bx = inner_right - bw;
                        let by = mid - bh * 0.5;
                        let ba = l.pin(rr, ra, bx, by);
                        let b_br = l.pin(rr, ba, inner_right, by + bh);
                        let hv = self.p.hover_anim(anim_id(10, fid, 0), hit, dt);
                        let bg = mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.90), hv);
                        let brd = mix(with_alpha(theme::ACCENT, 0.35), with_alpha(theme::ACCENT, 0.72), hv);
                        l.quad(fill(Place::new([bx, by, bw, bh], ba).far(b_br, b_br), fa(bg), 8.0).border(1.0, fa(brd)));
                        l.text(bl, ba, (bx + bw * 0.5, mid), 0.5, lg.clip, fa(mix(theme::TEXT, [1.0; 4], hv * 0.35)));
                        l.hit(cut([bx, by, bw, bh]), hit);
                        bx
                    }
                    Ctl::FolderButton { field, label, has_custom } => {
                        let fid = field_id(field);
                        let hit = UiHit::Button(field);
                        let bl = self.p.label(fs, label, 12.5, false);
                        let bw = (self.p.text_w(bl) + 26.0).max(84.0);
                        let bh = 30.0;
                        let bx = inner_right - bw;
                        let by = mid - bh * 0.5;
                        let ba = l.pin(rr, ra, bx, by);
                        let b_br = l.pin(rr, ba, inner_right, by + bh);
                        let hv = self.p.hover_anim(anim_id(10, fid, 0), hit, dt);
                        let bg = mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.90), hv);
                        let brd = mix(with_alpha(theme::ACCENT, 0.35), with_alpha(theme::ACCENT, 0.72), hv);
                        l.quad(fill(Place::new([bx, by, bw, bh], ba).far(b_br, b_br), fa(bg), 8.0).border(1.0, fa(brd)));
                        l.text(bl, ba, (bx + bw * 0.5, mid), 0.5, lg.clip, fa(mix(theme::TEXT, [1.0; 4], hv * 0.35)));
                        l.hit(cut([bx, by, bw, bh]), hit);

                        if has_custom {
                            let rw = 30.0;
                            let rx = bx - 6.0 - rw;
                            let r_a = l.pin(rr, ra, rx, by);
                            let r_br = l.pin(rr, r_a, rx + rw, by + bh);
                            let rhit = UiHit::ResetDownloadDir;
                            let rhv = self.p.hover_anim(anim_id(10, fid, 1), rhit, dt);
                            l.quad(
                                fill(
                                    Place::new([rx, by, rw, bh], r_a).far(r_br, r_br),
                                    fa(mix(theme::FIELD_BG, theme::TAB_HOVER, rhv)),
                                    8.0,
                                )
                                .border(1.0, fa(CARD_BORDER)),
                            );
                            let ric = self.p.label_of(fs, ICON_RESET, 12.0, Font::Icon);
                            l.text(ric, r_a, (rx + rw * 0.5, mid), 0.5, lg.clip, fa(mix(theme::TEXT_DIM, theme::TEXT, rhv)));
                            l.hit(cut([rx, by, rw, bh]), rhit);
                            rx
                        } else {
                            bx
                        }
                    }
                    Ctl::UpdateControl(field) => {
                        let fid = field_id(field);
                        let ust = self.update_state.clone();
                        let bh = 30.0;
                        let by = mid - bh * 0.5;
                        let left_x = match &ust.phase {
                            UpdatePhase::Checking => {
                                let lbl = self.p.label(fs, lang.pick("Проверка…", "Checking…"), 12.5, false);
                                let bw = (self.p.text_w(lbl) + 24.0).max(94.0);
                                let bx = inner_right - bw;
                                let ba = l.pin(rr, ra, bx, by);
                                let b_br = l.pin(rr, ba, inner_right, by + bh);
                                l.quad(
                                    fill(Place::new([bx, by, bw, bh], ba).far(b_br, b_br), fa(theme::FIELD_BG), 8.0)
                                        .border(1.0, fa(CARD_BORDER)),
                                );
                                l.text(lbl, ba, (bx + bw * 0.5, mid), 0.5, lg.clip, fa(theme::TEXT_DIM));
                                bx
                            }
                            UpdatePhase::Downloading { .. } => {
                                let hit = UiHit::UpdateCancel;
                                let lbl = self.p.label(fs, lang.pick("Отмена", "Cancel"), 12.5, false);
                                let bw = (self.p.text_w(lbl) + 28.0).max(84.0);
                                let bx = inner_right - bw;
                                let ba = l.pin(rr, ra, bx, by);
                                let b_br = l.pin(rr, ba, inner_right, by + bh);
                                let hv = self.p.hover_anim(anim_id(19, fid, 2), hit, dt);
                                let bg = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
                                let brd = mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.85), hv);
                                l.quad(
                                    fill(Place::new([bx, by, bw, bh], ba).far(b_br, b_br), fa(bg), 8.0)
                                        .border(1.0, fa(brd)),
                                );
                                l.text(lbl, ba, (bx + bw * 0.5, mid), 0.5, lg.clip, fa(mix(theme::TEXT_DIM, theme::TEXT, hv)));
                                l.hit(cut([bx, by, bw, bh]), hit);
                                bx
                            }
                            UpdatePhase::Installing => {
                                let lbl = self.p.label(fs, lang.pick("Установка…", "Installing…"), 12.5, false);
                                let bw = (self.p.text_w(lbl) + 24.0).max(98.0);
                                let bx = inner_right - bw;
                                let ba = l.pin(rr, ra, bx, by);
                                let b_br = l.pin(rr, ba, inner_right, by + bh);
                                l.quad(
                                    fill(
                                        Place::new([bx, by, bw, bh], ba).far(b_br, b_br),
                                        fa(with_alpha(theme::ACCENT_DIM, 0.45)),
                                        8.0,
                                    )
                                    .border(1.0, fa(with_alpha(theme::ACCENT, 0.42))),
                                );
                                l.text(lbl, ba, (bx + bw * 0.5, mid), 0.5, lg.clip, fa(theme::TEXT));
                                bx
                            }
                            _ => {
                                // Если обновление найдено (даже если всплывающее окно было отклонено или выключено) —
                                // справа всегда доступна акцентная кнопка «Обновить»
                                let mut cur_right = inner_right;
                                if ust.available.is_some() {
                                    let hit = UiHit::UpdateInstall;
                                    let lbl = self.p.label(fs, lang.pick("Обновить", "Update"), 12.5, true);
                                    let bw = (self.p.text_w(lbl) + 26.0).max(88.0);
                                    let bx = cur_right - bw;
                                    let ba = l.pin(rr, ra, bx, by);
                                    let b_br = l.pin(rr, ba, cur_right, by + bh);
                                    let hv = self.p.hover_anim(anim_id(19, fid, 1), hit, dt);
                                    let bg = mix(
                                        with_alpha(theme::ACCENT_DIM, 0.62),
                                        with_alpha(theme::ACCENT_DIM, 0.96),
                                        hv,
                                    );
                                    let brd =
                                        mix(with_alpha(theme::ACCENT, 0.45), with_alpha(theme::ACCENT, 0.85), hv);
                                    l.quad(
                                        fill(Place::new([bx, by, bw, bh], ba).far(b_br, b_br), fa(bg), 8.0)
                                            .border(1.0, fa(brd)),
                                    );
                                    l.text(
                                        lbl,
                                        ba,
                                        (bx + bw * 0.5, mid),
                                        0.5,
                                        lg.clip,
                                        fa(mix(theme::TEXT, [1.0; 4], hv * 0.35)),
                                    );
                                    l.hit(cut([bx, by, bw, bh]), hit);
                                    cur_right = bx - 8.0;
                                }

                                // Кнопка ручной проверки «Проверить»
                                let check_hit = UiHit::Button(field);
                                let check_txt = if ust.available.is_some() {
                                    lang.pick("Проверить", "Check")
                                } else {
                                    lang.pick("Проверить", "Check now")
                                };
                                let cl = self.p.label(fs, check_txt, 12.5, false);
                                let cw_b = (self.p.text_w(cl) + 24.0).max(84.0);
                                let cx_b = cur_right - cw_b;
                                let ca_b = l.pin(rr, ra, cx_b, by);
                                let cb_br = l.pin(rr, ca_b, cur_right, by + bh);
                                let chv = self.p.hover_anim(anim_id(19, fid, 0), check_hit, dt);
                                let (cbg, cbrd, ctc) = if ust.available.is_some() {
                                    (
                                        mix(theme::FIELD_BG, theme::TAB_HOVER, chv),
                                        mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.85), chv),
                                        mix(theme::TEXT_DIM, theme::TEXT, chv),
                                    )
                                } else {
                                    (
                                        mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.90), chv),
                                        mix(with_alpha(theme::ACCENT, 0.35), with_alpha(theme::ACCENT, 0.72), chv),
                                        mix(theme::TEXT, [1.0; 4], chv * 0.35),
                                    )
                                };
                                l.quad(
                                    fill(Place::new([cx_b, by, cw_b, bh], ca_b).far(cb_br, cb_br), fa(cbg), 8.0)
                                        .border(1.0, fa(cbrd)),
                                );
                                l.text(cl, ca_b, (cx_b + cw_b * 0.5, mid), 0.5, lg.clip, fa(ctc));
                                l.hit(cut([cx_b, by, cw_b, bh]), check_hit);
                                cx_b
                            }
                        };

                        // Нижняя строка статуса / прогресса (если проверка уже выполнялась или есть доступное обновление)
                        if update_extra_h > 0.5 {
                            let box_y = ry + head_h;
                            let box_h = (update_extra_h - 10.0).max(32.0);
                            let box_r: R = [inner_x, box_y, inner_w, box_h];
                            let box_a = l.pin(ra, ra, box_r[0], box_r[1]);
                            let box_br = l.pin(rr, box_a, inner_right, box_r[1] + box_h);

                            let is_err = matches!(ust.phase, UpdatePhase::Error(_));
                            let (bg, brd) = if is_err {
                                (with_alpha(ERR_RED, 0.10), with_alpha(ERR_RED, 0.38))
                            } else if ust.available.is_some() {
                                (with_alpha(theme::ACCENT_DIM, 0.18), with_alpha(theme::ACCENT, 0.34))
                            } else {
                                (theme::FIELD_BG, CARD_BORDER)
                            };
                            l.quad(
                                fill(Place::new(box_r, box_a).far(box_br, box_br), fa(bg), 8.0)
                                    .border(1.0, fa(brd)),
                            );

                            match &ust.phase {
                                UpdatePhase::Downloading { downloaded, total } => {
                                    let ver = ust
                                        .available
                                        .as_ref()
                                        .map(|r| r.version.v_string())
                                        .unwrap_or_default();
                                    let frac = if *total > 0 {
                                        (*downloaded as f32 / *total as f32).clamp(0.0, 1.0)
                                    } else {
                                        0.0
                                    };
                                    let smooth = self.p.anim(anim_id(19, fid, 10), frac, NORMAL, dt);
                                    let left_txt = if *total > 0 {
                                        let pct = (frac * 100.0).round() as u32;
                                        match lang {
                                            Lang::Ru => format!("Загрузка {ver}… {pct}%"),
                                            Lang::En => format!("Downloading {ver}… {pct}%"),
                                        }
                                    } else {
                                        lang.pick("Подготовка загрузки…", "Preparing download…").into()
                                    };
                                    let right_txt = if *total > 0 {
                                        format!("{} / {}", format_bytes(*downloaded, lang), format_bytes(*total, lang))
                                    } else if *downloaded > 0 {
                                        format_bytes(*downloaded, lang)
                                    } else {
                                        String::new()
                                    };

                                    let rl_w = if right_txt.is_empty() {
                                        0.0
                                    } else {
                                        let rl = self.p.label(fs, &right_txt, 11.5, false);
                                        let w = self.p.text_w(rl);
                                        let rclip = lg.text_clip(&mut l, inner_right - w - 16.0, w + 8.0, box_br, Some(box_br));
                                        l.text(rl, box_br, (inner_right - 12.0, box_y + 20.0), 1.0, rclip, fa(theme::TEXT_DIM));
                                        w + 16.0
                                    };
                                    let l_avail = (inner_w - 24.0 - rl_w).max(60.0);
                                    let ll = ellipsize_label(&mut self.p, fs, &left_txt, 12.0, l_avail);
                                    let lclip = lg.text_clip(&mut l, inner_x + 12.0, l_avail + 2.0, box_a, None);
                                    l.text(ll, box_a, (inner_x + 12.0, box_y + 20.0), 0.0, lclip, fa(theme::TEXT));

                                    let track_r: R = [inner_x + 12.0, box_y + 38.0, (inner_w - 24.0).max(40.0), 6.0];
                                    let ta = l.pin(box_a, box_a, track_r[0], track_r[1]);
                                    let tb = l.pin(box_br, ta, track_r[0] + track_r[2], track_r[1] + track_r[3]);
                                    l.quad(fill(Place::new(track_r, ta).far(tb, tb), fa(theme::FIELD_BG), 3.0));
                                    if smooth > 0.005 {
                                        let fw = (track_r[2] * smooth).max(6.0).min(track_r[2]);
                                        let end = l.tween(ta, tb, (fw / track_r[2]).clamp(0.0, 1.0), true);
                                        l.quad(fill(
                                            Place::new([track_r[0], track_r[1], fw, track_r[3]], ta).far(end, tb),
                                            fa(theme::ACCENT),
                                            3.0,
                                        ));
                                    }
                                }
                                _ => {
                                    let (icon, icon_col, text_col, msg) = match &ust.phase {
                                        UpdatePhase::Checking => (
                                            ICON_RELOAD,
                                            theme::ACCENT,
                                            theme::TEXT_DIM,
                                            lang.pick(
                                                "Проверка новых релизов на GitHub…",
                                                "Checking GitHub for new releases…",
                                            )
                                            .to_string(),
                                        ),
                                        UpdatePhase::UpToDate => (
                                            ICON_CHECK,
                                            GOOD_GREEN,
                                            theme::TEXT,
                                            match lang {
                                                Lang::Ru => format!("Установлена последняя версия v{CURRENT_VERSION}"),
                                                Lang::En => format!("Up to date — v{CURRENT_VERSION}"),
                                            },
                                        ),
                                        UpdatePhase::Installing => (
                                            ICON_DOWNLOAD,
                                            theme::ACCENT,
                                            theme::TEXT,
                                            lang.pick(
                                                "Проверка файла и перезапуск Violet…",
                                                "Verifying package and restarting Violet…",
                                            )
                                            .to_string(),
                                        ),
                                        UpdatePhase::Error(err) => (
                                            ICON_WARN,
                                            ERR_RED,
                                            [1.0, 0.80, 0.82, 1.0],
                                            err.clone(),
                                        ),
                                        _ => {
                                            if let Some(rel) = &ust.available {
                                                let skipped = st.skipped_update_version.trim() == rel.version_key();
                                                let ver = rel.version.v_string();
                                                let mut txt = match (lang, skipped) {
                                                    (Lang::Ru, true) => {
                                                        format!("Доступна версия {ver} (всплывающее окно пропущено)")
                                                    }
                                                    (Lang::Ru, false) => format!("Доступна новая версия {ver}"),
                                                    (Lang::En, true) => {
                                                        format!("Version {ver} available (popup skipped)")
                                                    }
                                                    (Lang::En, false) => format!("New version {ver} available"),
                                                };
                                                if rel.asset_size > 0 && !skipped {
                                                    txt.push_str(" · ");
                                                    txt.push_str(&format_bytes(rel.asset_size, lang));
                                                }
                                                (ICON_DOWNLOAD, theme::ACCENT, theme::TEXT, txt)
                                            } else {
                                                (ICON_CHECK, GOOD_GREEN, theme::TEXT_DIM, String::new())
                                            }
                                        }
                                    };
                                    let bmid = box_y + box_h * 0.5;
                                    let il = self.p.label_of(fs, icon, 12.0, Font::Icon);
                                    let iclip = lg.text_clip(&mut l, inner_x + 6.0, 22.0, box_a, None);
                                    l.text(il, box_a, (inner_x + 18.0, bmid), 0.5, iclip, fa(icon_col));
                                    let avail_w = (inner_w - 42.0).max(60.0);
                                    let ml = ellipsize_label(&mut self.p, fs, &msg, 12.0, avail_w);
                                    let mclip = lg.text_clip(&mut l, inner_x + 32.0, avail_w + 2.0, box_a, Some(box_br));
                                    l.text(ml, box_a, (inner_x + 32.0, bmid), 0.0, mclip, fa(text_col));
                                }
                            }
                        }

                        left_x
                    }
                    Ctl::Keys { action, bindings, is_default } => {
                        let aid = action.index() as u64;
                        let rec_slot = self.recording.filter(|e| e.action == action).map(|e| e.slot);
                        let mut x = inner_right;
                        let mut edge = rr;
                        let mut left = inner_right;
                        let bh = 26.0;
                        let top = mid - bh * 0.5;

                        let draw_icon = |p: &mut Panel<UiHit>,
                                         l: &mut Lay<UiHit>,
                                         fs: &mut FontSystem,
                                         x: &mut f32,
                                         edge: &mut usize,
                                         left: &mut f32,
                                         icon: &str,
                                         size: f32,
                                         hit: UiHit,
                                         btn_kind: u64,
                                         danger: bool,
                                         subtle: bool| {
                            let bw = 26.0;
                            *x -= bw;
                            let bx = *x;
                            *left = bx;
                            let ba = l.pin(*edge, ra, bx, top);
                            let b_br = l.pin(*edge, ba, bx + bw, top + bh);
                            let hv = p.hover_anim(anim_id(13, aid, btn_kind), hit, dt);
                            let (bg, brd, ic_col) = if danger {
                                (
                                    mix(theme::FIELD_BG, with_alpha(theme::CLOSE_RED, 0.24), hv),
                                    mix(CARD_BORDER, with_alpha(theme::CLOSE_RED, 0.58), hv),
                                    mix(theme::TEXT_DIM, [1.0, 0.78, 0.80, 1.0], hv),
                                )
                            } else if subtle {
                                (
                                    mix([1.0, 1.0, 1.0, 0.018], theme::TAB_HOVER, hv),
                                    mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.85), hv),
                                    mix(theme::TEXT_FAINT, theme::TEXT, hv),
                                )
                            } else {
                                (
                                    mix(theme::FIELD_BG, with_alpha(theme::ACCENT_DIM, 0.45), hv),
                                    mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.55), hv),
                                    mix(theme::TEXT_DIM, theme::TEXT, hv),
                                )
                            };
                            l.quad(
                                fill(Place::new([bx, top, bw, bh], ba).far(b_br, b_br), fa(bg), 6.0)
                                    .border(1.0, fa(brd)),
                            );
                            let il = p.label_of(fs, icon, size, Font::Icon);
                            l.text(il, ba, (bx + bw * 0.5, mid), 0.5, lg.clip, fa(ic_col));
                            l.hit(cut([bx, top, bw, bh]), hit);
                            *x -= 6.0;
                            *edge = l.pin(ba, ra, *x, mid);
                        };

                        let draw_badge = |p: &mut Panel<UiHit>,
                                          l: &mut Lay<UiHit>,
                                          fs: &mut FontSystem,
                                          x: &mut f32,
                                          edge: &mut usize,
                                          left: &mut f32,
                                          text: &str,
                                          hit: UiHit,
                                          slot_key: u64,
                                          recording: bool,
                                          placeholder: bool| {
                            let lab = p.label(fs, text, 12.0, false);
                            let w = (p.text_w(lab) + 20.0).max(36.0);
                            *x -= w;
                            let bx = *x;
                            *left = bx;
                            let ka = l.pin(*edge, ra, bx, top);
                            let k_br = l.pin(*edge, ka, bx + w, top + bh);
                            let hv = p.hover_anim(anim_id(12, aid, slot_key), hit, dt);
                            let (bg, brd_w, brd_c, tc) = if recording {
                                (with_alpha(theme::ACCENT_DIM, 0.55), 1.5, theme::ACCENT, theme::TEXT)
                            } else if placeholder {
                                (
                                    mix(with_alpha(theme::FIELD_BG, 0.55), theme::TAB_HOVER, hv),
                                    1.0,
                                    mix([1.0, 1.0, 1.0, 0.08], with_alpha(theme::ACCENT, 0.65), hv),
                                    mix(theme::TEXT_FAINT, theme::TEXT, hv),
                                )
                            } else {
                                (
                                    mix(theme::FIELD_BG, with_alpha(theme::ACCENT_DIM, 0.45), hv),
                                    1.0,
                                    mix(with_alpha(theme::ACCENT_DIM, 0.6), theme::ACCENT, hv),
                                    mix(theme::TEXT, [1.0, 1.0, 1.0, 1.0], hv * 0.25),
                                )
                            };
                            l.quad(
                                fill(Place::new([bx, top, w, bh], ka).far(k_br, k_br), fa(bg), 6.0)
                                    .border(brd_w, fa(brd_c)),
                            );
                            l.text(lab, ka, (bx + w * 0.5, mid), 0.5, lg.clip, fa(tc));
                            l.hit(cut([bx, top, w, bh]), hit);
                            *x -= 6.0;
                            *edge = l.pin(ka, ra, *x, mid);
                        };

                        // Правые вспомогательные кнопки (удалить/отменить при записи или сброс/«+» в обычном режиме)
                        match rec_slot {
                            Some(Some(idx)) => draw_icon(
                                &mut self.p,
                                &mut l,
                                fs,
                                &mut x,
                                &mut edge,
                                &mut left,
                                ICON_TRASH,
                                11.5,
                                UiHit::HotkeyClear(action, idx),
                                2,
                                true,
                                false,
                            ),
                            Some(None) => draw_icon(
                                &mut self.p,
                                &mut l,
                                fs,
                                &mut x,
                                &mut edge,
                                &mut left,
                                ICON_CLEAR,
                                9.5,
                                UiHit::HotkeyCancel,
                                3,
                                false,
                                false,
                            ),
                            None => {
                                if !is_default {
                                    draw_icon(
                                        &mut self.p,
                                        &mut l,
                                        fs,
                                        &mut x,
                                        &mut edge,
                                        &mut left,
                                        ICON_RESET,
                                        11.0,
                                        UiHit::HotkeyReset(action),
                                        1,
                                        false,
                                        false,
                                    );
                                }
                                if !bindings.is_empty() && bindings.len() < MAX_BINDINGS_PER_ACTION {
                                    draw_icon(
                                        &mut self.p,
                                        &mut l,
                                        fs,
                                        &mut x,
                                        &mut edge,
                                        &mut left,
                                        ICON_ADD,
                                        10.0,
                                        UiHit::HotkeyAdd(action),
                                        0,
                                        false,
                                        true,
                                    );
                                }
                            }
                        }

                        // Слот добавления нового (второго) сочетания во время записи
                        if rec_slot == Some(None) && !bindings.is_empty() {
                            let preview = self.recording_preview(lang);
                            draw_badge(
                                &mut self.p,
                                &mut l,
                                fs,
                                &mut x,
                                &mut edge,
                                &mut left,
                                &preview,
                                UiHit::HotkeySlot(action, None),
                                99,
                                true,
                                false,
                            );
                        }

                        if bindings.is_empty() {
                            let is_rec = rec_slot == Some(None);
                            let label = if is_rec {
                                self.recording_preview(lang)
                            } else {
                                lang.pick("Не назначено", "Not set").into()
                            };
                            draw_badge(
                                &mut self.p,
                                &mut l,
                                fs,
                                &mut x,
                                &mut edge,
                                &mut left,
                                &label,
                                UiHit::HotkeySlot(action, None),
                                0,
                                is_rec,
                                !is_rec,
                            );
                        } else {
                            for (idx, combo) in bindings.iter().enumerate().rev() {
                                let is_rec = rec_slot == Some(Some(idx));
                                let text = if is_rec { self.recording_preview(lang) } else { combo.format() };
                                draw_badge(
                                    &mut self.p,
                                    &mut l,
                                    fs,
                                    &mut x,
                                    &mut edge,
                                    &mut left,
                                    &text,
                                    UiHit::HotkeySlot(action, Some(idx)),
                                    idx as u64,
                                    is_rec,
                                    false,
                                );
                            }
                        }
                        left
                    }
                };

                let text_w = (ctl_left - 12.0 - inner_x).max(60.0);
                let text_clip = Place::new([inner_x, lg.top, text_w, lg.bottom - lg.top], inner_origin).far_y(lg.l_bot);
                let tl = self.p.label(fs, row.title, 13.5, false);
                if let Some(sub) = &row.sub {
                    let sl = self.p.label(fs, sub, 12.0, false);
                    l.text(tl, ra, (inner_x, mid - 9.5), 0.0, text_clip, fa(theme::TEXT));
                    l.text(sl, ra, (inner_x, mid + 10.5), 0.0, text_clip, fa(theme::TEXT_DIM));
                } else {
                    l.text(tl, ra, (inner_x, mid), 0.0, text_clip, fa(theme::TEXT));
                }

                ry += h;
            }
            y += group_h;
        }

        self.tracks = tracks;
        self.p.finish_frame(l)
    }

    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        self.p.build(bg, texts)
    }
}

fn ellipsize_label(p: &mut Panel<UiHit>, fs: &mut FontSystem, text: &str, size: f32, max_w: f32) -> usize {
    let full = p.label(fs, text, size, false);
    if p.text_w(full) <= max_w {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut s: String = chars[..mid].iter().collect();
        s.push('…');
        let cand = p.label(fs, &s, size, false);
        if p.text_w(cand) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut s: String = chars[..lo].iter().collect();
    s.push('…');
    p.label(fs, &s, size, false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewTileKind {
    Site(u32),
    Folder,
    Locked(u32),
}

#[allow(clippy::too_many_arguments)]
fn draw_home_preview(
    l: &mut Lay<UiHit>,
    p: &mut Panel<UiHit>,
    fs: &mut FontSystem,
    kind: GroupPreview,
    st: &Settings,
    area: R,
    pa: usize,
    pr: usize,
    lg: ListGeom,
    fade: f32,
) {
    let fa = |c: Rgba| with_alpha(c, fade);
    let fill = |pl: Place, c: Rgba, radius: f32| Q::new(pl, c, radius).vclip(lg.vc);

    let box_y = area[1] + 10.0;
    let box_h = (area[3] - 20.0).max(24.0);
    let box_r: R = [area[0], box_y, area[2], box_h];
    let box_a = l.pin(pa, pa, box_r[0], box_r[1]);
    let box_br = l.pin(pr, box_a, area[0] + area[2], box_y + box_h);

    // Фон мини-экрана «Главной» с мягким фиолетовым отблеском сверху
    l.quad(
        fill(Place::new(box_r, box_a).far(box_br, box_br), fa(theme::PAGE_BG), 10.0)
            .border(1.0, fa([1.0, 1.0, 1.0, 0.08])),
    );
    let glow_h = (box_h * 0.36).min(36.0);
    let glow_br = l.pin(pr, box_a, area[0] + area[2] - 1.0, box_y + glow_h);
    l.quad(fill(
        Place::new([box_r[0] + 1.0, box_r[1] + 1.0, (box_r[2] - 2.0).max(1.0), glow_h], box_a)
            .far(glow_br, glow_br),
        fa(with_alpha(theme::ACCENT, 0.055)),
        9.0,
    ));

    let pad_x = 14.0;
    let pad_y = 10.0;
    let avail_w = (box_r[2] - 2.0 * pad_x).max(40.0);
    let avail_h = (box_r[3] - 2.0 * pad_y).max(20.0);

    match kind {
        GroupPreview::HomeGrid => {
            let max_cols = st.home_max_cols.clamp(2, 10) as usize;
            let count = (max_cols + 2).min(12);
            let rows = count.div_ceil(max_cols).max(1);
            let gap = (st.home_tile_gap as f32 * 0.34).clamp(2.0, 16.0);
            let size_mul = match st.home_tile_size {
                HomeTileSize::Small => 0.80,
                HomeTileSize::Medium => 1.0,
                HomeTileSize::Large => 1.18,
            };
            let (base_w, base_h) = match st.home_tile_style {
                HomeTileStyle::Cards => (60.0 * size_mul, 44.0 * size_mul),
                HomeTileStyle::Compact => (78.0 * size_mul, 24.0 * size_mul),
                HomeTileStyle::Icons => (42.0 * size_mul, 44.0 * size_mul),
                HomeTileStyle::Minimal => (34.0 * size_mul, 34.0 * size_mul),
            };
            let max_w_fit = ((avail_w - gap * (max_cols.saturating_sub(1) as f32)) / max_cols as f32).max(14.0);
            let max_h_fit = ((avail_h - gap * (rows.saturating_sub(1) as f32)) / rows as f32).max(14.0);
            let scale_fit = (max_w_fit / base_w).min(max_h_fit / base_h).min(1.0);
            let tw = (base_w * scale_fit).max(14.0);
            let th = (base_h * scale_fit).max(14.0);
            let total_h = rows as f32 * th + rows.saturating_sub(1) as f32 * gap;
            let y0 = box_y + (box_h - total_h) * 0.5;
            let grid_w = max_cols as f32 * tw + max_cols.saturating_sub(1) as f32 * gap;
            let left_anchor = match st.home_grid_align {
                HomeGridAlign::Center => box_r[0] + (box_r[2] - grid_w) * 0.5,
                HomeGridAlign::Left => box_r[0] + pad_x,
            };

            const AUTO_PREVIEW_COLORS: [u32; 6] = [
                0xF25252, // красный
                0x4AB7F0, // голубой
                0x3AD474, // зелёный
                0xF0AE4A, // янтарный
                crate::speed_dial::TILE_COLOR_GRAY, // серый (монохромные иконки)
                crate::speed_dial::TILE_COLOR_CLASSIC, // классический Violet
            ];
            let rad = (st.home_tile_radius as f32 * 0.42).min(tw.min(th) * 0.48);

            for idx in 0..count {
                let r_i = idx / max_cols;
                let c_i = idx % max_cols;
                let cols_in_row = if r_i + 1 == rows {
                    let rem = count % max_cols;
                    if rem == 0 { max_cols } else { rem }
                } else {
                    max_cols
                };
                let row_w = cols_in_row as f32 * tw + cols_in_row.saturating_sub(1) as f32 * gap;
                let rx = match st.home_grid_align {
                    HomeGridAlign::Center => box_r[0] + (box_r[2] - row_w) * 0.5,
                    HomeGridAlign::Left => left_anchor,
                };
                let tx = rx + c_i as f32 * (tw + gap);
                let ty = y0 + r_i as f32 * (th + gap);
                let col = if st.home_auto_accent {
                    AUTO_PREVIEW_COLORS[idx % AUTO_PREVIEW_COLORS.len()]
                } else {
                    crate::speed_dial::TILE_COLOR_CLASSIC
                };
                let tile_kind = if idx == 1 {
                    PreviewTileKind::Folder
                } else if idx == count.saturating_sub(1) || idx == 3.min(count.saturating_sub(1)) {
                    PreviewTileKind::Locked(col)
                } else {
                    PreviewTileKind::Site(col)
                };
                draw_preview_tile(l, p, fs, tile_kind, st, [tx, ty, tw, th], rad, box_a, lg, fade, false);
            }
        }
        GroupPreview::HomeStyle => {
            let count = 3usize;
            let gap = (st.home_tile_gap as f32 * 0.62).clamp(4.0, 28.0);
            let size_mul = match st.home_tile_size {
                HomeTileSize::Small => 0.80,
                HomeTileSize::Medium => 0.96,
                HomeTileSize::Large => 1.12,
            };
            let (base_w, base_h) = match st.home_tile_style {
                HomeTileStyle::Cards => (112.0 * size_mul, 76.0 * size_mul),
                HomeTileStyle::Compact => (134.0 * size_mul, 44.0 * size_mul),
                HomeTileStyle::Icons => (78.0 * size_mul, 76.0 * size_mul),
                HomeTileStyle::Minimal => (62.0 * size_mul, 62.0 * size_mul),
            };
            let max_w_fit = ((avail_w - gap * (count - 1) as f32) / count as f32).max(32.0);
            let max_h_fit = avail_h.max(28.0);
            let scale_fit = (max_w_fit / base_w).min(max_h_fit / base_h).min(1.0);
            let tw = (base_w * scale_fit).max(32.0);
            let th = (base_h * scale_fit).max(28.0);
            let total_w = count as f32 * tw + (count - 1) as f32 * gap;
            let x0 = match st.home_grid_align {
                HomeGridAlign::Center => box_r[0] + (box_r[2] - total_w) * 0.5,
                HomeGridAlign::Left => box_r[0] + pad_x,
            };
            let y0 = box_y + (box_h - th) * 0.5;
            let rad = (st.home_tile_radius as f32 * 0.72).min(tw.min(th) * 0.48);

            let items = if st.home_auto_accent {
                [
                    PreviewTileKind::Site(0x4AB7F0),
                    PreviewTileKind::Folder,
                    PreviewTileKind::Locked(0xF25252),
                ]
            } else {
                [
                    PreviewTileKind::Site(crate::speed_dial::TILE_COLOR_CLASSIC),
                    PreviewTileKind::Folder,
                    PreviewTileKind::Locked(crate::speed_dial::TILE_COLOR_CLASSIC),
                ]
            };
            for (i, item) in items.into_iter().enumerate() {
                let tx = x0 + i as f32 * (tw + gap);
                draw_preview_tile(l, p, fs, item, st, [tx, y0, tw, th], rad, box_a, lg, fade, true);
            }
        }
        GroupPreview::PageContextMenu | GroupPreview::TabContextMenu => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_preview_tile(
    l: &mut Lay<UiHit>,
    p: &mut Panel<UiHit>,
    fs: &mut FontSystem,
    kind: PreviewTileKind,
    st: &Settings,
    r: R,
    rad: f32,
    anchor: usize,
    lg: ListGeom,
    fade: f32,
    detailed: bool,
) {
    let fa = |c: Rgba| with_alpha(c, fade);
    let fill = |pl: Place, c: Rgba, radius: f32| Q::new(pl, c, radius).vclip(lg.vc);
    let [x, y, w, h] = r;
    let ta = l.pin(anchor, anchor, x, y);

    let is_icons_style = st.home_tile_style == HomeTileStyle::Icons;
    let is_compact = st.home_tile_style == HomeTileStyle::Compact;
    let is_minimal = st.home_tile_style == HomeTileStyle::Minimal;
    let show_title = !is_minimal && st.home_tile_labels != HomeTileLabels::Hidden;
    let show_url = !is_minimal && st.home_tile_labels == HomeTileLabels::WithUrl;

    // Фон самой карточки (в стиле «Иконки» рамка на самом значке, а не на всей ячейке)
    if !is_icons_style {
        l.quad(
            fill(Place::new(r, ta), fa(theme::TOOLBAR_BG), rad)
                .border(1.0, fa([1.0, 1.0, 1.0, 0.09])),
        );
    }

    let blur_t = match kind {
        PreviewTileKind::Locked(_) => (st.home_pin_blur.min(HOME_PIN_BLUR_MAX) as f32) / HOME_PIN_BLUR_MAX as f32,
        _ => 0.0,
    };

    // Вычисляем геометрию иконки и полосок подписи
    let (icon_r, text_x, text_w, title_y, sub_y, align_left) = if is_compact {
        let isz = (h - 10.0).clamp(10.0, h * 0.72);
        let ix = x + 6.0;
        let iy = y + (h - isz) * 0.5;
        let tx = ix + isz + 6.0;
        let tw = (x + w - tx - 6.0).max(0.0);
        let (ty, sy) = if show_url { (y + h * 0.36, y + h * 0.68) } else { (y + h * 0.5, y + h * 0.72) };
        ([ix, iy, isz, isz], tx, tw, ty, sy, true)
    } else if is_minimal || !show_title {
        let isz = (w.min(h) * 0.62).clamp(10.0, w.min(h) - 6.0);
        ([x + (w - isz) * 0.5, y + (h - isz) * 0.5, isz, isz], x, 0.0, y, y, false)
    } else {
        let text_band = if show_url { (h * 0.34).clamp(10.0, 22.0) } else { (h * 0.24).clamp(8.0, 16.0) };
        let isz = ((h - text_band - 8.0).min(w - 10.0)).clamp(10.0, if is_icons_style { h * 0.66 } else { h * 0.52 });
        let iy = y + ((h - text_band) - isz) * 0.5 + 1.0;
        let ty = iy + isz + (text_band * if show_url { 0.34 } else { 0.52 });
        let sy = iy + isz + text_band * 0.74;
        ([x + (w - isz) * 0.5, iy, isz, isz], x + 6.0, (w - 12.0).max(0.0), ty, sy, false)
    };

    let icon_rad = if is_icons_style {
        rad.min(icon_r[2] * 0.48)
    } else {
        (rad * 0.65).clamp(3.0, icon_r[2] * 0.48)
    };

    // Отрисовка содержимого (обычного или заблюренного)
    match kind {
        PreviewTileKind::Site(rgb) => {
            let c = theme::from_rgb(rgb);
            let bg = if is_icons_style { theme::TOOLBAR_BG } else { with_alpha(c, 0.22) };
            l.quad(
                fill(Place::new(icon_r, ta), fa(bg), icon_rad)
                    .border(1.0, fa(with_alpha(c, if is_icons_style { 0.40 } else { 0.28 }))),
            );
            let dot = (icon_r[2] * 0.42).max(4.0);
            let dr = [
                icon_r[0] + (icon_r[2] - dot) * 0.5,
                icon_r[1] + (icon_r[3] - dot) * 0.5,
                dot,
                dot,
            ];
            l.quad(fill(Place::new(dr, ta), fa(c), dot * 0.35));
        }
        PreviewTileKind::Folder => {
            let bg = if is_icons_style { theme::TOOLBAR_BG } else { [1.0, 1.0, 1.0, 0.06] };
            l.quad(
                fill(Place::new(icon_r, ta), fa(bg), icon_rad)
                    .border(1.0, fa([1.0, 1.0, 1.0, 0.14])),
            );
            let pad = (icon_r[2] * 0.15).max(2.0);
            let mgap = (icon_r[2] * 0.08).max(1.5);
            let cell = ((icon_r[2] - 2.0 * pad - mgap) * 0.5).max(2.5);
            let mini_cols = if st.home_auto_accent {
                [0xF25252u32, 0x4AB7F0, 0x3AD474, crate::speed_dial::TILE_COLOR_GRAY]
            } else {
                [crate::speed_dial::TILE_COLOR_CLASSIC; 4]
            };
            for mi in 0..4 {
                let mx = icon_r[0] + pad + (mi % 2) as f32 * (cell + mgap);
                let my = icon_r[1] + pad + (mi / 2) as f32 * (cell + mgap);
                l.quad(fill(
                    Place::new([mx, my, cell, cell], ta),
                    fa(with_alpha(theme::from_rgb(mini_cols[mi]), 0.85)),
                    (cell * 0.28).max(1.5),
                ));
            }
        }
        PreviewTileKind::Locked(rgb) => {
            let c = theme::from_rgb(rgb);
            // Многослойное плавное размытие содержимого, управляемое `home_pin_blur` (0–100%)
            let max_spread = (icon_r[2] * 0.42).min(if detailed { 14.0 } else { 8.0 });
            let spread = blur_t * max_spread;
            if blur_t <= 0.02 {
                let bg = if is_icons_style { theme::TOOLBAR_BG } else { with_alpha(c, 0.22) };
                l.quad(
                    fill(Place::new(icon_r, ta), fa(bg), icon_rad)
                        .border(1.0, fa(with_alpha(c, 0.35))),
                );
                let dot = (icon_r[2] * 0.42).max(4.0);
                let dr = [
                    icon_r[0] + (icon_r[2] - dot) * 0.5,
                    icon_r[1] + (icon_r[3] - dot) * 0.5,
                    dot,
                    dot,
                ];
                l.quad(fill(Place::new(dr, ta), fa(c), dot * 0.35));
            } else {
                // Расходящиеся полупрозрачные слои создают мягкий гауссов блюр прямо в SDF
                let layers = 5;
                for li in (0..layers).rev() {
                    let frac = (li + 1) as f32 / layers as f32;
                    let grow = spread * frac;
                    let bx = (icon_r[0] - grow).max(x + 2.0);
                    let by = (icon_r[1] - grow).max(y + 2.0);
                    let br = (icon_r[0] + icon_r[2] + grow).min(x + w - 2.0);
                    let bb = (icon_r[1] + icon_r[3] + grow).min(y + h - 2.0);
                    let bw = (br - bx).max(2.0);
                    let bh = (bb - by).max(2.0);
                    let alpha = (0.28 - 0.14 * blur_t) * (1.15 - 0.72 * frac);
                    let brad = (icon_rad + grow * 0.85).min(bw.min(bh) * 0.5);
                    l.quad(fill(Place::new([bx, by, bw, bh], ta), fa(with_alpha(c, alpha.max(0.03))), brad));
                }
                let core_a = 0.78 * (1.0 - 0.65 * blur_t);
                let core_sz = (icon_r[2] * (0.42 + 0.28 * blur_t)).min(w - 6.0).min(h - 6.0).max(4.0);
                let cr = [
                    icon_r[0] + (icon_r[2] - core_sz) * 0.5,
                    icon_r[1] + (icon_r[3] - core_sz) * 0.5,
                    core_sz,
                    core_sz,
                ];
                l.quad(fill(Place::new(cr, ta), fa(with_alpha(c, core_a)), core_sz * 0.45));
            }
        }
    }

    // Полоски текста подписи и домена
    if show_title && text_w >= 8.0 {
        let bar_h = if detailed { 4.0 } else { 2.5 };
        let t_w = (text_w * 0.68).min(if detailed { 64.0 } else { 36.0 });
        let tx = if align_left { text_x } else { text_x + (text_w - t_w) * 0.5 };
        let bar_grow = blur_t * if detailed { 4.5 } else { 2.2 };
        let bar_alpha = 0.72 * (1.0 - 0.62 * blur_t);
        l.quad(fill(
            Place::new(
                [
                    (tx - bar_grow).max(x + 3.0),
                    title_y - bar_h * 0.5 - bar_grow * 0.4,
                    (t_w + bar_grow * 2.0).min(w - 6.0).max(4.0),
                    bar_h + bar_grow * 0.8,
                ],
                ta,
            ),
            fa(with_alpha(theme::TEXT, bar_alpha)),
            (bar_h + bar_grow) * 0.5,
        ));
        if show_url {
            let s_h = if detailed { 3.0 } else { 2.0 };
            let s_w = (text_w * 0.48).min(if detailed { 46.0 } else { 24.0 });
            let sx = if align_left { text_x } else { text_x + (text_w - s_w) * 0.5 };
            let sub_alpha = 0.48 * (1.0 - 0.65 * blur_t);
            l.quad(fill(
                Place::new(
                    [
                        (sx - bar_grow).max(x + 3.0),
                        sub_y - s_h * 0.5 - bar_grow * 0.3,
                        (s_w + bar_grow * 2.0).min(w - 6.0).max(4.0),
                        s_h + bar_grow * 0.6,
                    ],
                    ta,
                ),
                fa(with_alpha(theme::TEXT_DIM, sub_alpha)),
                (s_h + bar_grow) * 0.5,
            ));
        }
    }

    // Чёткая капсула замка поверх заблокированной PIN-плитки
    if matches!(kind, PreviewTileKind::Locked(_)) {
        let pill = (w.min(h) * if detailed { 0.42 } else { 0.54 }).clamp(14.0, if detailed { 28.0 } else { 18.0 });
        let pr_rect: R = [x + (w - pill) * 0.5, y + (h - pill) * 0.5, pill, pill];
        l.quad(
            fill(Place::new(pr_rect, ta), fa([0.08, 0.07, 0.11, 0.84]), pill * 0.32)
                .border(1.0, fa(with_alpha(theme::ACCENT, 0.55))),
        );
        let lock_px = (pill * 0.48).clamp(8.0, 12.5);
        let ic = p.label_of(fs, ICON_LOCK, lock_px, Font::Icon);
        let ic_clip = lg.text_clip(l, pr_rect[0], pr_rect[2], ta, None);
        l.text(ic, ta, (pr_rect[0] + pill * 0.5, pr_rect[1] + pill * 0.5), 0.5, ic_clip, fa(theme::TEXT));
    }
}

/// Живой предпросмотр контекстного меню (отдельно для страницы и для верхних вкладок).
#[allow(clippy::too_many_arguments)]
fn draw_context_menu_preview(
    l: &mut Lay<UiHit>,
    p: &mut Panel<UiHit>,
    fs: &mut FontSystem,
    scope: ContextMenuScope,
    st: &Settings,
    area: R,
    pa: usize,
    pr: usize,
    lg: ListGeom,
    fade: f32,
) {
    let lang = st.lang;
    let fa = |c: Rgba| with_alpha(c, fade);
    let fill = |pl: Place, c: Rgba, radius: f32| Q::new(pl, c, radius).vclip(lg.vc);

    let box_y = area[1] + 10.0;
    let box_h = (area[3] - 20.0).max(40.0);
    let box_r: R = [area[0], box_y, area[2], box_h];
    let box_a = l.pin(pa, pa, box_r[0], box_r[1]);
    let box_br = l.pin(pr, box_a, area[0] + area[2], box_y + box_h);

    // Фон мини-сцены (для страницы — мини-страница, для вкладок — полоса верхних вкладок)
    l.quad(
        fill(Place::new(box_r, box_a).far(box_br, box_br), fa(theme::PAGE_BG), 10.0)
            .border(1.0, fa([1.0, 1.0, 1.0, 0.08])),
    );

    let (style, disabled_note): (ContextMenuStyle, Option<&'static str>) = match scope {
        ContextMenuScope::Page => {
            // Декоративные «строки текста» страницы на фоне
            for (li, frac) in [0.46f32, 0.62, 0.38, 0.54].into_iter().enumerate() {
                let ly = box_y + 18.0 + li as f32 * 22.0;
                let lw = (box_r[2] * frac).min(180.0);
                let la = l.pin(box_a, box_a, box_r[0] + 16.0, ly);
                l.quad(fill(
                    Place::new([box_r[0] + 16.0, ly, lw, 5.0], la),
                    fa([1.0, 1.0, 1.0, 0.045]),
                    2.5,
                ));
            }
            let note = if st.page_menu_items.is_empty() {
                Some(lang.pick("Все пункты скрыты — меню не откроется", "All items hidden — menu disabled"))
            } else if st.page_menu_mode == PageMenuMode::System {
                if cfg!(target_os = "macos") {
                    Some(lang.pick("Системное меню WebKit", "Native WebKit menu"))
                } else {
                    Some(lang.pick("Системное меню WebView2", "Native WebView2 menu"))
                }
            } else {
                None
            };
            (st.page_menu_style, note)
        }
        ContextMenuScope::Tab => {
            // Мини-полоса верхних вкладок вверху карточки предпросмотра
            let strip_h = 26.0;
            let strip_br = l.pin(box_br, box_a, area[0] + area[2] - 1.0, box_y + strip_h);
            l.quad(fill(
                Place::new([box_r[0] + 1.0, box_r[1] + 1.0, (box_r[2] - 2.0).max(1.0), strip_h], box_a)
                    .far(strip_br, strip_br),
                fa(theme::STRIP_BG),
                9.0,
            ));
            let tab_w = 88.0f32.min((box_r[2] - 40.0) / 3.0).max(46.0);
            for ti in 0..3 {
                let tx = box_r[0] + 10.0 + ti as f32 * (tab_w + 4.0);
                let ty = box_y + 4.0;
                let ta = l.pin(box_a, box_a, tx, ty);
                let active = ti == 1;
                let tc = if active { theme::TOOLBAR_BG } else { [1.0, 1.0, 1.0, 0.03] };
                let tbrd = if active { with_alpha(theme::ACCENT, 0.55) } else { [1.0, 1.0, 1.0, 0.05] };
                l.quad(fill(Place::new([tx, ty, tab_w, 19.0], ta), fa(tc), 5.0).border(1.0, fa(tbrd)));
                let bw = (tab_w - 18.0).max(12.0);
                let ba_l = l.pin(ta, ta, tx + 8.0, ty + 8.0);
                l.quad(fill(
                    Place::new([tx + 8.0, ty + 8.0, bw * if active { 0.72 } else { 0.52 }, 3.0], ba_l),
                    fa(if active { [1.0, 1.0, 1.0, 0.45] } else { [1.0, 1.0, 1.0, 0.16] }),
                    1.5,
                ));
            }
            let note = if !st.tab_menu_enabled {
                Some(lang.pick("Меню по ПКМ на вкладках отключено", "Tab right-click menu is disabled"))
            } else if st.tab_menu_items.is_empty() {
                Some(lang.pick("Все пункты скрыты — меню не откроется", "All items hidden — menu disabled"))
            } else {
                None
            };
            (st.tab_menu_style, note)
        }
    };

    // Бейдж статуса (если меню выключено / пустое / системное)
    if let Some(msg) = disabled_note
        && !(scope == ContextMenuScope::Page && st.page_menu_mode == PageMenuMode::System && !st.page_menu_items.is_empty())
    {
        let ml = p.label(fs, msg, 12.0, false);
        let mclip = lg.text_clip(l, box_r[0] + 12.0, (box_r[2] - 24.0).max(40.0), box_a, None);
        l.text(ml, box_a, (box_r[0] + box_r[2] * 0.5, box_y + box_h * 0.56), 0.5, mclip, fa(theme::TEXT_DIM));
        return;
    }

    // Собираем до 4 показательных пунктов из реального порядка пользователя
    struct PrevRow {
        icon: &'static str,
        title: &'static str,
        shortcut: String,
        group_id: u8,
        danger: bool,
        is_volume: bool,
    }
    let rows: Vec<PrevRow> = match scope {
        ContextMenuScope::Page => st
            .page_menu_items
            .iter()
            .take(4)
            .map(|&it| PrevRow {
                icon: it.icon(),
                title: it.title(lang),
                shortcut: it.shortcut_label(st),
                group_id: it.group() as u8,
                danger: false,
                is_volume: false,
            })
            .collect(),
        ContextMenuScope::Tab => st
            .tab_menu_items
            .iter()
            .take(4)
            .map(|&it| PrevRow {
                icon: it.icon(),
                title: it.title(lang),
                shortcut: it.shortcut_label(st),
                group_id: it.group() as u8,
                danger: it.is_danger(),
                is_volume: st.sound_booster && it == TabMenuItem::ToggleMute,
            })
            .collect(),
    };
    let total_active = match scope {
        ContextMenuScope::Page => st.page_menu_items.len(),
        ContextMenuScope::Tab => st.tab_menu_items.len(),
    };

    let density_scale: f32 = match style.density {
        ContextMenuDensity::Compact => 0.78,
        ContextMenuDensity::Normal => 0.88,
        ContextMenuDensity::Comfortable => 1.0,
    };
    let row_h = (25.0 * density_scale).round();
    let div_h = if style.show_dividers { 6.0 } else { 0.0 };
    let pad_y = (5.0 * density_scale).round();
    let font_sz = (11.5 * density_scale).clamp(10.0, 12.0);
    let sc_sz = (font_sz - 1.5).max(9.0);
    let radius = (style.corner_radius as f32 * 0.85).clamp(0.0, 18.0);

    let mut dividers = 0usize;
    if style.show_dividers {
        for w in rows.windows(2) {
            if w[0].group_id != w[1].group_id {
                dividers += 1;
            }
        }
    }
    let menu_h = (pad_y * 2.0 + rows.len() as f32 * row_h + dividers as f32 * div_h).min(box_h - 18.0);
    let menu_w = (box_r[2] * 0.56).clamp(190.0, 290.0).min((box_r[2] - 24.0).max(120.0));
    let mx = match scope {
        ContextMenuScope::Page => box_r[0] + (box_r[2] - menu_w) * 0.5,
        ContextMenuScope::Tab => (box_r[0] + 84.0).min(box_r[0] + box_r[2] - menu_w - 12.0).max(box_r[0] + 12.0),
    };
    let my = match scope {
        ContextMenuScope::Page => box_y + (box_h - menu_h) * 0.5,
        ContextMenuScope::Tab => (box_y + 24.0).min(box_y + box_h - menu_h - 6.0).max(box_y + 6.0),
    };

    let ma = l.pin(box_a, box_a, mx, my);
    let m_br = l.pin(box_a, ma, mx + menu_w, my + menu_h);

    // Мягкая тень + карточка мини-меню
    l.quad(fill(
        Place::new([mx - 5.0, my - 2.0, menu_w + 10.0, menu_h + 10.0], ma).far(m_br, m_br),
        fa([0.0, 0.0, 0.0, 0.24]),
        radius + 4.0,
    ));
    l.quad(
        fill(Place::new([mx, my, menu_w, menu_h], ma).far(m_br, m_br), fa(theme::TOOLBAR_BG), radius)
            .border(1.0, fa([1.0, 1.0, 1.0, 0.11])),
    );

    let mut cy = my + pad_y;
    let max_cy = my + menu_h - pad_y;
    let mut prev_grp: Option<u8> = None;
    let left_slot = if style.show_icons { 18.0 } else { 0.0 };
    let item_r = (radius - 3.0).clamp(2.0, 6.0);

    for (idx, r) in rows.iter().enumerate() {
        if style.show_dividers
            && let Some(pg) = prev_grp
            && pg != r.group_id
        {
            if cy + div_h <= max_cy {
                let da = l.pin(ma, ma, mx + 8.0, cy + div_h * 0.5);
                let d_br = l.pin(m_br, da, mx + menu_w - 8.0, cy + div_h * 0.5 + 1.0);
                l.quad(fill(
                    Place::new([mx + 8.0, cy + div_h * 0.5, menu_w - 16.0, 1.0], da).far(d_br, d_br),
                    fa([1.0, 1.0, 1.0, 0.08]),
                    0.0,
                ));
            }
            cy += div_h;
        }
        prev_grp = Some(r.group_id);
        if cy + row_h > max_cy + 0.5 {
            break;
        }
        let rmid = cy + row_h * 0.5;
        let ra = l.pin(ma, ma, mx + 4.0, cy);
        let r_br = l.pin(m_br, ra, mx + menu_w - 4.0, cy + row_h);
        if idx == 0 {
            let hl = if r.danger {
                with_alpha(theme::CLOSE_RED, 0.22)
            } else {
                with_alpha(theme::ACCENT_DIM, 0.52)
            };
            l.quad(fill(Place::new([mx + 4.0, cy, menu_w - 8.0, row_h], ra).far(r_br, r_br), fa(hl), item_r));
        }

        if r.is_volume {
            // Миниатюрное объединённое поле «динамик + ползунок + 100%» в предпросмотре
            let ic = p.label_of(fs, r.icon, (font_sz - 0.5).max(9.5), Font::Icon);
            let ic_clip = lg.text_clip(l, mx + 6.0, 18.0, ra, None);
            l.text(ic, ra, (mx + 14.0, rmid), 0.5, ic_clip, fa(theme::ACCENT));

            let plab = p.label(fs, "100%", sc_sz, true);
            let pw_lbl = p.text_w(plab);
            let rx_pct = mx + menu_w - 10.0;
            let pclip = lg.text_clip(l, rx_pct - pw_lbl - 2.0, pw_lbl + 4.0, r_br, None);
            l.text(plab, r_br, (rx_pct, rmid), 1.0, pclip, fa(theme::TEXT_DIM));

            let tx0 = mx + 26.0;
            let tx1 = (rx_pct - pw_lbl - 8.0).max(tx0 + 24.0);
            let tw = tx1 - tx0;
            let ty = rmid - 1.5;
            let ta = l.pin(ra, ra, tx0, ty);
            let tb = l.pin(r_br, ta, tx1, ty + 3.0);
            l.quad(fill(Place::new([tx0, ty, tw, 3.0], ta).far(tb, tb), fa([1.0, 1.0, 1.0, 0.14]), 1.5));
            let fw = tw * crate::sound_booster::NORMAL_MARK_POS;
            let fa_end = l.pin(ta, ta, tx0 + fw, ty + 3.0);
            l.quad(fill(Place::new([tx0, ty, fw, 3.0], ta).far(fa_end, tb), fa(theme::ACCENT), 1.5));
            let ka = l.pin(ta, ta, tx0 + fw - 4.0, rmid - 4.0);
            l.quad(fill(Place::new([tx0 + fw - 4.0, rmid - 4.0, 8.0, 8.0], ka), fa(theme::TEXT), 4.0));

            cy += row_h;
            continue;
        }

        if style.show_icons {
            let ic = p.label_of(fs, r.icon, (font_sz - 0.5).max(9.5), Font::Icon);
            let ic_col = if idx == 0 { theme::TEXT } else { theme::TEXT_DIM };
            let ic_clip = lg.text_clip(l, mx + 6.0, 18.0, ra, None);
            l.text(ic, ra, (mx + 14.0, rmid), 0.5, ic_clip, fa(ic_col));
        }

        let mut right_edge = mx + menu_w - 10.0;
        if style.show_shortcuts && !r.shortcut.is_empty() {
            let sl = p.label(fs, &r.shortcut, sc_sz, false);
            let sw = p.text_w(sl);
            if right_edge - sw - 12.0 > mx + 10.0 + left_slot + 56.0 {
                let sc_clip = lg.text_clip(l, right_edge - sw - 2.0, sw + 4.0, r_br, None);
                l.text(sl, r_br, (right_edge, rmid), 1.0, sc_clip, fa(theme::TEXT_FAINT));
                right_edge -= sw + 10.0;
            }
        }

        let tx = mx + 10.0 + left_slot;
        let avail_w = (right_edge - tx).max(20.0);
        let tl = {
            let full = p.label(fs, r.title, font_sz, false);
            if p.text_w(full) <= avail_w {
                full
            } else {
                let chars: Vec<char> = r.title.chars().collect();
                let mut lo = 0usize;
                let mut hi = chars.len();
                while lo < hi {
                    let mid_i = (lo + hi).div_ceil(2);
                    let mut s: String = chars[..mid_i].iter().collect();
                    s.push('…');
                    let cand = p.label(fs, &s, font_sz, false);
                    if p.text_w(cand) <= avail_w {
                        lo = mid_i;
                    } else {
                        hi = mid_i - 1;
                    }
                }
                let mut s: String = chars[..lo].iter().collect();
                s.push('…');
                p.label(fs, &s, font_sz, false)
            }
        };
        let tc = if idx == 0 { theme::TEXT } else { theme::TEXT_DIM };
        let tclip = lg.text_clip(l, tx, avail_w + 1.0, ra, None);
        l.text(tl, ra, (tx, rmid), 0.0, tclip, fa(tc));
        cy += row_h;
    }

    // Небольшая подпись в правом нижнем углу предпросмотра (число скрытых/режим)
    let badge_text = if let Some(note) = disabled_note {
        note.to_string()
    } else if total_active > rows.len() {
        let rest = total_active - rows.len();
        match lang {
            Lang::Ru => format!("ещё +{rest}"),
            Lang::En => format!("+{rest} more"),
        }
    } else {
        String::new()
    };
    if !badge_text.is_empty() {
        let bl = p.label(fs, &badge_text, 10.5, false);
        let bw = p.text_w(bl) + 12.0;
        let bh = 18.0;
        let bx = box_r[0] + box_r[2] - bw - 8.0;
        let by = box_y + box_h - bh - 6.0;
        if bx > mx + menu_w + 4.0 || by > my + menu_h {
            let ba = l.pin(box_br, box_br, bx, by);
            let b_br = l.pin(box_br, ba, bx + bw, by + bh);
            l.quad(fill(
                Place::new([bx, by, bw, bh], ba).far(b_br, b_br),
                fa([1.0, 1.0, 1.0, 0.05]),
                5.0,
            ));
            let bclip = lg.text_clip(l, bx, bw + 1.0, ba, None);
            l.text(bl, ba, (bx + bw * 0.5, by + bh * 0.5), 0.5, bclip, fa(theme::TEXT_FAINT));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::gfx;

    #[test]
    fn every_field_and_hotkey_is_placed_in_structured_groups_once() {
        for lang in Lang::ALL {
            let s = Settings { lang, ..Settings::default() };
            let mut seen_fields = Vec::new();
            let mut seen_row_titles = HashSet::new();
            let mut hotkey_rows = 0usize;

            for sec in Section::ALL {
                let groups = section_groups(sec, &s);
                assert!(!groups.is_empty(), "section {:?} ({:?}) must have at least one subsection", sec, lang);

                let mut seen_group_titles = HashSet::new();
                for group in &groups {
                    assert!(!group.title.trim().is_empty(), "empty subsection title in {:?} ({:?})", sec, lang);
                    assert_ne!(
                        group.title,
                        sec.title(lang),
                        "subsection title must not duplicate its parent section {:?} ({:?})",
                        sec,
                        lang
                    );
                    assert!(
                        seen_group_titles.insert(group.title.as_str()),
                        "duplicate subsection {:?} in {:?} ({:?})",
                        group.title,
                        sec,
                        lang
                    );
                    assert!(
                        !group.rows.is_empty(),
                        "subsection {:?} in {:?} ({:?}) must not be empty",
                        group.title,
                        sec,
                        lang
                    );

                    for row in &group.rows {
                        assert!(
                            seen_row_titles.insert(row.title),
                            "duplicate row title {:?} ({:?})",
                            row.title,
                            lang
                        );
                        if let Some(f) = row.ctl.field() {
                            seen_fields.push(f);
                        } else if sec == Section::Hotkeys {
                            hotkey_rows += 1;
                        }
                    }
                }
            }

            for f in Field::ALL {
                let count = seen_fields.iter().filter(|&&x| x == f).count();
                assert_eq!(
                    count, 1,
                    "Field::{f:?} must appear exactly once across all sections in {lang:?} (found {count})"
                );
            }
            assert_eq!(seen_fields.len(), Field::ALL.len());
            assert_eq!(hotkey_rows, Action::ALL.len(), "every Action::ALL must appear in Hotkeys section");
        }
    }

    #[test]
    fn search_matches_subsection_titles_and_groups_results() {
        let s = Settings::default();

        // Поиск по названию подраздела «Запуск и сеанс» находит оба параметра запуска
        let startup = search_groups("запуск и сеанс", &s);
        assert_eq!(startup.len(), 1);
        assert_eq!(startup[0].title, "Общие · Запуск и сеанс");
        let fields: Vec<Field> = startup[0].rows.iter().filter_map(|r| r.ctl.field()).collect();
        assert_eq!(fields, vec![Field::RestoreTabs, Field::Autostart]);

        // Поиск по разделу «Внешний вид» возвращает все пять его подразделов
        let appearance = search_groups("внешний вид", &s);
        let titles: Vec<&str> = appearance.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Внешний вид · Оформление",
                "Внешний вид · Анимации",
                "Внешний вид · Панель и вкладки",
                "Внешний вид · Сетка главной",
                "Внешний вид · Оформление плиток",
            ]
        );

        // Поиск по «угасание», «opera» и «цвет» находит настройки угасания вкладок
        for q in ["угасание", "opera", "цвет"] {
            let found = search_groups(q, &s);
            assert!(
                found.iter().any(|g| g.title == "Внешний вид · Панель и вкладки"),
                "query {q:?} did not match Tabs & bar subsection"
            );
        }

        // Поиск по «память» находит раздел производительности
        let mem = search_groups("память", &s);
        assert!(mem.iter().any(|g| g.title == "Производительность · Память"));

        // Поиск по «куки» и «cookie» находит настройки трекинга и данных сайтов
        let cookies_ru = search_groups("куки", &s);
        assert!(cookies_ru.iter().any(|g| g.title == "Приватность · Защита"));
        assert!(cookies_ru.iter().any(|g| g.title == "Приватность · Данные сайтов"));

        // Поиск по подразделу горячих клавиш «навигация» находит все 4 навигационных действия
        let nav = search_groups("навигация", &s);
        assert_eq!(nav.len(), 1);
        assert_eq!(nav[0].title, "Горячие клавиши · Навигация");
        assert_eq!(nav[0].rows.len(), 4);

        // В английском интерфейсе поиск работает по английским названиям разделов и подразделов
        let en = Settings { lang: Lang::En, ..Settings::default() };
        let startup_en = search_groups("startup & session", &en);
        assert_eq!(startup_en.len(), 1);
        assert_eq!(startup_en[0].title, "General · Startup & session");
        assert!(search_groups("startup", &en).iter().any(|g| g.title == "About · Updates"));

        let appearance_en = search_groups("appearance", &en);
        let titles_en: Vec<&str> = appearance_en.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(
            titles_en,
            vec![
                "Appearance · Style",
                "Appearance · Animations",
                "Appearance · Tabs & bar",
                "Appearance · Home grid",
                "Appearance · Tile style",
            ]
        );

        let nav_en = search_groups("navigation", &en);
        assert_eq!(nav_en.len(), 1);
        assert_eq!(nav_en[0].title, "Shortcuts · Navigation");
        assert_eq!(nav_en[0].rows.len(), 4);

        // Параметр языка находится на обоих языках вне зависимости от текущего языка интерфейса
        for st in [&s, &en] {
            for q in ["язык", "language", "русский", "english", "russian", "английский"] {
                let found = search_groups(q, st);
                assert!(
                    found.iter().flat_map(|g| &g.rows).any(|r| r.ctl.field() == Some(Field::Language)),
                    "query {q:?} did not match Field::Language for {:?}",
                    st.lang
                );
            }
        }
    }

    #[test]
    fn autostart_toggle_is_searchable_and_clickable() {
        let mut s = Settings::default();
        assert!(!s.autostart);

        // Поиск находит параметр по «windows», «автозапуск» и «запуск»
        for q in ["windows", "автозапуск", "запуск"] {
            let groups = search_groups(q, &s);
            assert!(
                groups
                    .iter()
                    .flat_map(|g| &g.rows)
                    .any(|r| matches!(r.ctl, Ctl::Toggle(Field::Autostart, false))),
                "query {q:?} did not match Field::Autostart"
            );
        }

        // Отрисовка раздела «Общие» даёт кликабельный хит-бокс для переключателя автозапуска
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        ui.open(Duration::from_secs(60), Some(1.0));
        s.autostart = true;
        ui.update(&mut fs, 1.0, 0.016, &s, (1280.0, 800.0));

        let mut found = false;
        for y in (150..650).step_by(8) {
            if ui.hit((700.0, y as f32)) == UiHit::Toggle(Field::Autostart) {
                found = true;
                break;
            }
        }
        assert!(found, "UiHit::Toggle(Field::Autostart) not reachable in General section");
    }

    #[test]
    fn all_sections_render_and_expose_interactive_controls() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        ui.open(Duration::from_secs(60), Some(1.0));

        for lang in Lang::ALL {
            let s = Settings { lang, ..Settings::default() };

            // Проверяем рендер каждого раздела и ключевых контролов в разделах
            for (idx, sec) in Section::ALL.into_iter().enumerate() {
                ui.select_section(idx);
                ui.update(&mut fs, 1.0, 0.016, &s, (1280.0, 800.0));
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                let bounds = ui.build(&mut bg, &mut texts);
                assert!(bounds[2] > 0 && bounds[3] > 0, "empty bounds for {:?} ({:?})", sec, lang);
                assert!(!bg.is_empty());
                assert!(!texts.is_empty());

                if sec == Section::General {
                    let mut found_lang = false;
                    for y in (180..650).step_by(6) {
                        for x in (650..1020).step_by(20) {
                            if matches!(ui.hit((x as f32, y as f32)), UiHit::Choice(Field::Language, _)) {
                                found_lang = true;
                                break;
                            }
                        }
                        if found_lang {
                            break;
                        }
                    }
                    assert!(found_lang, "Field::Language not clickable in General section ({:?})", lang);
                }

                if sec == Section::Appearance {
                    // В «Внешнем виде» вверху доступны размытие, высота параметров, ручная вытянутость и скорость анимаций
                    assert!(ui.slider_value(Field::BackdropBlur, 850.0).is_some());
                    assert!(ui.slider_value(Field::SettingsHeightStretch, 850.0).is_some());
                    let mut found_height = false;
                    let mut found_stretch_input = false;
                    let mut found_anim = false;
                    for y in (180..650).step_by(6) {
                        for x in (620..1020).step_by(10) {
                            match ui.hit((x as f32, y as f32)) {
                                UiHit::Choice(Field::SettingsHeight, _) => found_height = true,
                                UiHit::NumberInput(Field::SettingsHeightStretch) => found_stretch_input = true,
                                UiHit::Choice(Field::AnimSpeed, _) => found_anim = true,
                                _ => {}
                            }
                        }
                    }
                    assert!(found_height, "Field::SettingsHeight not clickable in Appearance section ({:?})", lang);
                    assert!(
                        found_stretch_input,
                        "Field::SettingsHeightStretch input not clickable in Appearance section ({:?})",
                        lang
                    );
                    assert!(found_anim, "Field::AnimSpeed not clickable in Appearance section ({:?})", lang);

                    // После прокрутки ниже доступны параметры угасания вкладок
                    ui.scroll_by(240.0);
                    for _ in 0..40 {
                        ui.update(&mut fs, 1.0, 0.05, &s, (1280.0, 800.0));
                    }
                    let mut found_traces = false;
                    let mut found_limit = false;
                    let mut found_preset = false;
                    let mut found_custom = false;
                    for y in (180..650).step_by(6) {
                        for x in (620..1020).step_by(12) {
                            match ui.hit((x as f32, y as f32)) {
                                UiHit::Toggle(Field::TabTraces) => found_traces = true,
                                UiHit::Step(Field::TabTraceLimit, _) => found_limit = true,
                                UiHit::ColorPreset(Field::TabTraceColor, _) => found_preset = true,
                                UiHit::ColorCustom(Field::TabTraceColor) => found_custom = true,
                                _ => {}
                            }
                        }
                    }
                    assert!(found_traces, "Field::TabTraces not clickable in Appearance section ({:?})", lang);
                    assert!(found_limit, "Field::TabTraceLimit not clickable in Appearance section ({:?})", lang);
                    assert!(found_preset, "Field::TabTraceColor presets not clickable ({:?})", lang);
                    assert!(found_custom, "Field::TabTraceColor custom button not clickable ({:?})", lang);
                }

                if sec == Section::Performance {
                    let mut found_mem = false;
                    for y in (180..620).step_by(6) {
                        if ui.hit((700.0, y as f32)) == UiHit::Toggle(Field::SaveMemory) {
                            found_mem = true;
                            break;
                        }
                    }
                    assert!(found_mem, "Field::SaveMemory not clickable in Performance section ({:?})", lang);
                }

                if sec == Section::Privacy {
                    let mut found_track = false;
                    let mut found_exit = false;
                    let mut found_manage = false;
                    for y in (180..620).step_by(6) {
                        for x in (650..1020).step_by(20) {
                            match ui.hit((x as f32, y as f32)) {
                                UiHit::Choice(Field::TrackingPrevention, _) => found_track = true,
                                UiHit::Toggle(Field::ClearCookiesOnExit) => found_exit = true,
                                UiHit::Button(Field::ManageCookies) => found_manage = true,
                                _ => {}
                            }
                        }
                    }
                    assert!(found_track, "Field::TrackingPrevention not clickable in Privacy ({:?})", lang);
                    assert!(found_exit, "Field::ClearCookiesOnExit not clickable in Privacy ({:?})", lang);
                    assert!(found_manage, "Field::ManageCookies not clickable in Privacy ({:?})", lang);

                    // После прокрутки вниз доступна кнопка открытия менеджера паролей
                    ui.scroll_by(1000.0);
                    for _ in 0..40 {
                        ui.update(&mut fs, 1.0, 0.05, &s, (1280.0, 800.0));
                    }
                    let mut found_pm = false;
                    for y in (180..650).step_by(6) {
                        for x in (650..1020).step_by(20) {
                            if ui.hit((x as f32, y as f32)) == UiHit::Button(Field::ManagePasswords) {
                                found_pm = true;
                                break;
                            }
                        }
                        if found_pm {
                            break;
                        }
                    }
                    assert!(found_pm, "Field::ManagePasswords not clickable in Privacy ({:?})", lang);
                }
            }

            // В боковой колонке Параметров доступны прямые переходы в Расширения, Пароли и Cookie
            ui.select_section(0);
            ui.update(&mut fs, 1.0, 0.016, &s, (1280.0, 800.0));
            let mut switched = Vec::new();
            for y in (450..660).step_by(4) {
                if let UiHit::SwitchMenu(k) = ui.hit((300.0, y as f32))
                    && !switched.contains(&k)
                {
                    switched.push(k);
                }
            }
            assert_eq!(
                switched,
                vec![
                    MenuKind::History,
                    MenuKind::Downloads,
                    MenuKind::Extensions,
                    MenuKind::Passwords,
                    MenuKind::Cookies
                ],
                "sidebar menu switcher mismatch in Settings ({:?})",
                lang
            );

            // Поиск по «история» / «history» находит кнопку открытия истории
            let hq = lang.pick("история", "history");
            let found_hist = search_groups(hq, &s);
            assert!(
                found_hist.iter().flat_map(|g| &g.rows).any(|r| r.ctl.field() == Some(Field::ManageHistory)),
                "query {hq:?} did not match Field::ManageHistory ({lang:?})"
            );

            // Поиск по «пароли» / «passwords» находит кнопку открытия менеджера паролей
            let q = lang.pick("пароли", "passwords");
            let found_pm = search_groups(q, &s);
            assert!(
                found_pm.iter().flat_map(|g| &g.rows).any(|r| r.ctl.field() == Some(Field::ManagePasswords)),
                "query {q:?} did not match Field::ManagePasswords ({lang:?})"
            );
        }
    }

    #[test]
    fn section_names_and_row_copy_fit_standard_panel() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        ui.open(Duration::from_secs(60), Some(1.0));

        // Названия разделов гарантированно помещаются в боковую колонку SIDE = 214 px на обоих языках
        let max_side_w = crate::panel::SIDE - 48.0;
        for lang in Lang::ALL {
            for name in Section::titles(lang) {
                let lab = ui.p.label(&mut fs, name, 13.5, false);
                let w = ui.p.text_w(lab);
                assert!(
                    w <= max_side_w,
                    "section title {name:?} ({lang:?}) is too wide for sidebar ({w:.1} > {max_side_w:.1})"
                );
            }

            for remember_minutes in [0, 5] {
                let s = Settings { lang, remember_minutes, ..Settings::default() };
                // Проверяем, что при 1280×800 ни один заголовок/подпись строки не обрезается элементом управления
                for (idx, sec) in Section::ALL.into_iter().enumerate() {
                    ui.select_section(idx);
                    ui.update(&mut fs, 1.0, 0.016, &s, (1280.0, 800.0));
                    let mut bg = Vec::new();
                    let mut texts = Vec::new();
                    ui.build(&mut bg, &mut texts);
                    for t in &texts {
                        let text_right = t.x + t.label.width();
                        let clip_right = t.clip[2];
                        assert!(
                            text_right <= clip_right + 1.0,
                            "text clipped in {:?} ({:?}): right={text_right:.1} > clip={clip_right:.1}",
                            sec,
                            lang
                        );
                    }
                }
            }

            let zero_label = ui.p.label(&mut fs, lang.pick("Не запоминать", "Don't remember"), 13.0, false);
            let zero_w = ui.p.text_w(zero_label);
            assert!(zero_w <= 112.0, "step zero label ({lang:?}) too wide for 120px slot: {zero_w:.1}");
        }
    }

    #[test]
    fn no_scrollbar_is_drawn_when_settings_overflow() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        ui.open(Duration::from_secs(60), Some(1.0));
        let s = Settings::default();
        let win = (1280.0, 800.0);
        let mw = (win.0 - 48.0_f32).clamp(320.0, 820.0);
        let mx = (win.0 - mw) * 0.5;
        let gutter_x = mx + mw - 20.0;

        // Раздел «Приватность» гарантированно длиннее высоты панели
        let privacy_idx = Section::ALL.iter().position(|&sec| sec == Section::Privacy).unwrap();
        ui.select_section(privacy_idx);
        ui.update(&mut fs, 1.0, 0.016, &s, win);
        assert!(ui.p.scroll_max > 0.5, "Privacy section should overflow panel height");

        let mut bg = Vec::new();
        let mut texts = Vec::new();
        ui.build(&mut bg, &mut texts);
        assert!(
            !bg.iter().any(|q| q.rect[0] >= gutter_x && q.rect[2] <= 6.0 && q.rect[3] >= 20.0),
            "settings panel must not render a scrollbar quad in the right gutter"
        );

        // Прокрутка (колесом мыши) продолжает работать
        ui.scroll_by(120.0);
        assert!(ui.p.scroll.target > 0.0);
    }

    #[test]
    fn wheel_scrolls_left_and_right_sections_independently() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        ui.open(Duration::from_secs(60), Some(1.0));
        let s = Settings::default();
        let privacy_idx = Section::ALL.iter().position(|&sec| sec == Section::Privacy).unwrap();
        ui.select_section(privacy_idx);

        // 1. На стандартном окне правая часть переполняется, левая помещается:
        // прокрутка над левой частью НЕ должна двигать правый список
        let std_win = (1280.0, 800.0);
        ui.update(&mut fs, 1.0, 0.016, &s, std_win);
        let mw = (std_win.0 - 48.0_f32).clamp(320.0, 820.0);
        let mh = (std_win.1 - 48.0_f32).clamp(220.0, 540.0);
        let mx = (std_win.0 - mw) * 0.5;
        let my = (std_win.1 - mh) * 0.5;
        assert!(ui.p.scroll_max > 0.5);
        assert_eq!(ui.p.side_scroll_max, 0.0);

        assert!(!ui.scroll_at((mx + 80.0, my + 200.0), 120.0));
        assert_eq!(ui.p.scroll.target, 0.0);
        assert!(!ui.scroll_at((5.0, 5.0), 120.0));
        assert_eq!(ui.p.scroll.target, 0.0);

        assert!(ui.scroll_at((mx + crate::panel::SIDE + 100.0, my + 200.0), 120.0));
        assert!(ui.p.scroll.target > 0.0);

        // 2. На низком окне переполняются обе части — каждая прокручивается отдельно от другой
        let short_win = (900.0, 340.0);
        ui.open(Duration::from_secs(60), Some(1.0));
        ui.select_section(privacy_idx);
        ui.update(&mut fs, 1.0, 0.016, &s, short_win);
        let smw = (short_win.0 - 48.0_f32).clamp(320.0, 820.0);
        let smh = (short_win.1 - 48.0_f32).clamp(220.0, 540.0);
        let smx = (short_win.0 - smw) * 0.5;
        let smy = (short_win.1 - smh) * 0.5;
        assert!(ui.p.side_scroll_max > 0.5);
        assert!(ui.p.scroll_max > 0.5);

        let initial_side = ui.p.side_scroll.target;
        assert!(ui.scroll_at((smx + 80.0, smy + 150.0), 120.0));
        let scrolled_side = ui.p.side_scroll.target;
        assert!(scrolled_side > initial_side);
        assert_eq!(ui.p.scroll.target, 0.0);

        assert!(ui.scroll_at((smx + crate::panel::SIDE + 120.0, smy + 150.0), 120.0));
        assert!(ui.p.scroll.target > 0.0);
        assert_eq!(ui.p.side_scroll.target, scrolled_side);
    }

    #[test]
    fn hotkey_editing_controls_render_without_clipping_and_expose_hits() {
        use winit::keyboard::KeyCode;

        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        ui.open(Duration::from_secs(60), Some(1.0));
        let hotkeys_idx = Section::ALL.iter().position(|&sec| sec == Section::Hotkeys).unwrap();
        let win = (1280.0, 800.0);

        let assert_no_clip = |ui: &SettingsUi, label: &str| {
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                let text_right = t.x + t.label.width();
                let clip_right = t.clip[2];
                assert!(
                    text_right <= clip_right + 1.0,
                    "text clipped in {label}: right={text_right:.1} > clip={clip_right:.1}"
                );
            }
        };

        let collect_hits = |ui: &SettingsUi| -> Vec<UiHit> {
            let mut hits = Vec::new();
            for y in (140..660).step_by(6) {
                for x in (480..1040).step_by(10) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            hits
        };

        for lang in Lang::ALL {
            let mut s = Settings { lang, ..Settings::default() };

            // 1. По умолчанию: бейджи и кнопки «+» кликабельны, кнопки «Сбросить все» нет
            ui.select_section(hotkeys_idx);
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert_no_clip(&ui, "hotkeys default");
            let hits = collect_hits(&ui);
            assert!(hits.contains(&UiHit::HotkeySlot(Action::NewTab, Some(0))));
            assert!(hits.contains(&UiHit::HotkeyAdd(Action::NewTab)));
            assert!(!hits.contains(&UiHit::HotkeyResetAll));

            // 2. Изменённые и очищенные сочетания: появляются сброс строки, сброс всех и слот «Не назначено»
            let ctrl_n = KeyCombo::new(true, false, false, KeyCode::KeyN);
            s.hotkeys.assign(Action::NewTab, Some(0), ctrl_n);
            s.hotkeys.remove(Action::CloseTab, 0);
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert_no_clip(&ui, "hotkeys customized");
            let hits = collect_hits(&ui);
            assert!(hits.contains(&UiHit::HotkeyResetAll));
            assert!(hits.contains(&UiHit::HotkeyReset(Action::NewTab)));
            assert!(hits.contains(&UiHit::HotkeySlot(Action::CloseTab, None)));

            // Поиск находит изменённое сочетание как с пробелами, так и слитно
            let mod_key = crate::hotkeys::primary_mod_label().to_ascii_lowercase();
            let q_spaced = format!("{mod_key} + n");
            let q_compact = format!("{mod_key}+n");
            for q in [q_spaced.as_str(), q_compact.as_str()] {
                let found = search_groups(q, &s);
                assert!(
                    found
                        .iter()
                        .flat_map(|g| &g.rows)
                        .any(|r| matches!(r.ctl, Ctl::Keys { action: Action::NewTab, .. })),
                    "query {q:?} did not find customized NewTab hotkey ({lang:?})"
                );
            }

            // 3. Режим записи существующего слота с живым предпросмотром модификаторов
            ui.start_recording(Action::NewTab, Some(0), (true, true, false));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert_no_clip(&ui, "hotkeys recording edit");
            let hits = collect_hits(&ui);
            assert!(hits.contains(&UiHit::HotkeyClear(Action::NewTab, 0)));
            assert!(hits.contains(&UiHit::HotkeyCancel));

            // 4. Режим записи добавления второго сочетания
            ui.start_recording(Action::NewTab, None, (false, false, false));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert_no_clip(&ui, "hotkeys recording add");
            let hits = collect_hits(&ui);
            assert!(hits.contains(&UiHit::HotkeySlot(Action::NewTab, None)));
            assert!(hits.contains(&UiHit::HotkeyCancel));

            // 5. Подтверждение «Сбросить все» и плашка уведомления
            ui.cancel_recording();
            ui.set_confirm_reset_all(true);
            ui.set_notice(lang.pick("Ctrl + N перенесено с «Закрыть вкладку»", "Ctrl + N moved from \"Close tab\""), false);
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert_no_clip(&ui, "hotkeys confirm reset + notice");
            let hits = collect_hits(&ui);
            assert!(hits.contains(&UiHit::HotkeyResetAll));
            assert!(hits.contains(&UiHit::CloseNotice));
        }
    }

    #[test]
    fn tab_trace_color_picker_expands_without_clipping_and_exposes_hsv_tracks() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        ui.open(Duration::from_secs(60), Some(1.0));
        let app_idx = Section::ALL.iter().position(|&sec| sec == Section::Appearance).unwrap();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            let s = Settings { lang, tab_trace_color: 0x3A9BDC, ..Settings::default() };
            ui.select_section(app_idx);
            ui.toggle_color_picker(Field::TabTraceColor, s.tab_trace_color);
            for _ in 0..40 {
                ui.update(&mut fs, 1.0, 0.05, &s, win);
            }

            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                let text_right = t.x + t.label.width();
                let clip_right = t.clip[2];
                assert!(
                    text_right <= clip_right + 1.0,
                    "text clipped in expanded color picker ({lang:?}): right={text_right:.1} > clip={clip_right:.1}"
                );
            }

            for ch in 0u8..3 {
                assert!(
                    ui.track_value(DragTarget::ColorChannel(Field::TabTraceColor, ch), 750.0).is_some(),
                    "missing HSV track {ch} ({lang:?})"
                );
            }
            let mut hits = Vec::new();
            for y in (200..655).step_by(6) {
                for x in (520..1020).step_by(12) {
                    let h = ui.hit((x as f32, y as f32));
                    if matches!(h, UiHit::ColorSlider(Field::TabTraceColor, _)) && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            assert_eq!(hits.len(), 3, "expected all 3 HSV sliders clickable ({lang:?}), got {hits:?}");

            // Изменение каналов HSV сохраняет оттенок даже при нулевой насыщенности
            let rgb_h = ui.set_color_channel(s.tab_trace_color, 0, 0.5); // 180° (cyan)
            let rgb_s0 = ui.set_color_channel(rgb_h, 1, 0.0);
            let rgb_s1 = ui.set_color_channel(rgb_s0, 1, 1.0);
            let (h_after, _, _) = theme::rgb_to_hsv(rgb_s1);
            assert!((h_after - 180.0).abs() < 3.0, "hue drifted after S=0 bounce: {h_after}");
        }
    }

    #[test]
    fn toolbar_buttons_editor_renders_without_clipping_and_exposes_controls() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let win = (1280.0, 800.0);

        let assert_no_clip = |ui: &SettingsUi, label: &str| {
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                let text_right = t.x + t.label.width();
                let clip_right = t.clip[2];
                assert!(
                    text_right <= clip_right + 1.0,
                    "text clipped in {label}: right={text_right:.1} > clip={clip_right:.1}"
                );
            }
        };

        let collect_hits = |ui: &SettingsUi| -> Vec<UiHit> {
            let mut hits = Vec::new();
            for y in (180..655).step_by(6) {
                for x in (480..1040).step_by(8) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            hits
        };

        for lang in Lang::ALL {
            // 1. По умолчанию (пустой список): доступны все 6 кнопок, «Убрать все» нет
            let mut s = Settings { lang, ..Settings::default() };
            assert!(s.toolbar_buttons.is_empty());
            ui.open_toolbar_buttons(Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert_no_clip(&ui, "toolbar buttons empty");
            let hits = collect_hits(&ui);
            for tb in ToolbarButton::ALL {
                assert!(
                    hits.contains(&UiHit::ToolbarButtonToggle(tb)),
                    "missing toggle hit for {tb:?} ({lang:?})"
                );
            }
            assert!(!hits.contains(&UiHit::ToolbarButtonsClear));

            // 2. С выбранными кнопками появляются «Убрать все» и стрелки порядка ‹ ›
            s.toggle_toolbar_button(ToolbarButton::Cookies);
            s.toggle_toolbar_button(ToolbarButton::Passwords);
            s.toggle_toolbar_button(ToolbarButton::Settings);
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert_no_clip(&ui, "toolbar buttons customized");
            let hits = collect_hits(&ui);
            assert!(hits.contains(&UiHit::ToolbarButtonsClear));
            assert!(hits.contains(&UiHit::ToolbarButtonMove(ToolbarButton::Cookies, 1)));
            assert!(!hits.contains(&UiHit::ToolbarButtonMove(ToolbarButton::Cookies, -1)));
            assert!(hits.contains(&UiHit::ToolbarButtonMove(ToolbarButton::Passwords, -1)));
            assert!(hits.contains(&UiHit::ToolbarButtonMove(ToolbarButton::Passwords, 1)));
            assert!(hits.contains(&UiHit::ToolbarButtonMove(ToolbarButton::Settings, -1)));
            assert!(!hits.contains(&UiHit::ToolbarButtonMove(ToolbarButton::Settings, 1)));

            // 3. Поиск находит редактор кнопок на обоих языках
            for q in [lang.pick("кнопки", "toolbar"), lang.pick("куки", "cookies"), lang.pick("пароли", "passwords")] {
                let found = search_groups(q, &s);
                assert!(
                    found
                        .iter()
                        .flat_map(|g| &g.rows)
                        .any(|r| r.ctl.field() == Some(Field::ToolbarButtons)),
                    "query {q:?} did not match Field::ToolbarButtons ({lang:?})"
                );
            }

            // 4. Со всеми 6 включёнными кнопками нет обрезки текста на стандартном окне,
            // а на минимальном окне редактор корректно перестраивается в 1 колонку
            s.toolbar_buttons = ToolbarButton::ALL.to_vec();
            ui.open_toolbar_buttons(Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert_no_clip(&ui, "toolbar buttons all 6");

            ui.open_toolbar_buttons(Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, (560.0, 320.0));
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            let bounds = ui.build(&mut bg, &mut texts);
            assert!(bounds[2] > 0 && bounds[3] > 0);
            for tb in ToolbarButton::ALL {
                let title = tb.title(lang);
                for t in texts.iter().filter(|t| t.label.text() == title) {
                    assert!(
                        t.x + t.label.width() <= t.clip[2] + 1.0,
                        "toolbar tile {title:?} clipped on narrow window ({lang:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn toolbar_button_hover_animation_has_no_brightness_flash() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let win = (1280.0, 900.0);
        let s = Settings::default();
        assert!(s.toolbar_buttons.is_empty());

        ui.open_toolbar_buttons(Some(1.0));
        ui.update(&mut fs, 1.0, 0.016, &s, win);

        let target_hit = UiHit::ToolbarButtonToggle(ToolbarButton::History);
        let mut hit_pos = None;
        'find_hit: for y in (120..820).step_by(6) {
            for x in (480..1040).step_by(6) {
                let p = (x as f32, y as f32);
                if ui.hit(p) == target_hit {
                    hit_pos = Some(p);
                    break 'find_hit;
                }
            }
        }
        let (hx, hy) = hit_pos.expect("history toolbar tile hit not found");

        let sample_tile = |ui: &SettingsUi| -> ([f32; 3], [f32; 3]) {
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            let q = bg
                .iter()
                .rev()
                .find(|q| {
                    q.rect[0] <= hx
                        && hx < q.rect[0] + q.rect[2]
                        && q.rect[1] <= hy
                        && hy < q.rect[1] + q.rect[3]
                        && (q.rect[3] - TB_TILE_H).abs() <= 1.5
                })
                .expect("history toolbar tile quad not found");
            let over = |fg: Rgba, under: [f32; 3]| -> [f32; 3] {
                let a = fg[3].clamp(0.0, 1.0);
                [
                    fg[0] * a + under[0] * (1.0 - a),
                    fg[1] * a + under[1] * (1.0 - a),
                    fg[2] * a + under[2] * (1.0 - a),
                ]
            };
            let fill = over(q.color0, [theme::FIELD_BG[0], theme::FIELD_BG[1], theme::FIELD_BG[2]]);
            let border = over(q.border, fill);
            (fill, border)
        };

        let assert_no_overshoot = |samples: &[([f32; 3], [f32; 3])], phase: &str| {
            let first = samples[0];
            let last = *samples.last().unwrap();
            for (fi, &(fill, border)) in samples.iter().enumerate() {
                for ch in 0..3 {
                    let fmin = first.0[ch].min(last.0[ch]) - 1e-4;
                    let fmax = first.0[ch].max(last.0[ch]) + 1e-4;
                    assert!(
                        fill[ch] >= fmin && fill[ch] <= fmax,
                        "fill flash during {phase} at frame {fi}, ch={ch}: {} outside [{fmin}, {fmax}]",
                        fill[ch]
                    );
                    let bmin = first.1[ch].min(last.1[ch]) - 1e-4;
                    let bmax = first.1[ch].max(last.1[ch]) + 1e-4;
                    assert!(
                        border[ch] >= bmin && border[ch] <= bmax,
                        "border flash during {phase} at frame {fi}, ch={ch}: {} outside [{bmin}, {bmax}]",
                        border[ch]
                    );
                }
            }
        };

        // 1. Наведение мыши (0 → 1)
        let mut hover_in = vec![sample_tile(&ui)];
        ui.set_hover(target_hit);
        for _ in 0..40 {
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            hover_in.push(sample_tile(&ui));
        }
        assert_no_overshoot(&hover_in, "hover-in");

        // 2. Уход мыши (1 → 0)
        let mut hover_out = vec![sample_tile(&ui)];
        ui.set_hover(UiHit::Panel);
        for _ in 0..40 {
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            hover_out.push(sample_tile(&ui));
        }
        assert_no_overshoot(&hover_out, "hover-out");
    }

    #[test]
    fn settings_height_presets_manual_stretch_and_panel_geometry_work() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let app_idx = Section::ALL.iter().position(|&sec| sec == Section::Appearance).unwrap();

        let panel_h = |ui: &SettingsUi| -> f32 {
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            // Первые 4 квадрата — тень, 5-й (индекс 4) — основная панель (panel_rect)
            bg[4].rect[3]
        };

        let assert_no_clip = |ui: &SettingsUi, label: &str| {
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                let text_right = t.x + t.label.width();
                let clip_right = t.clip[2];
                assert!(
                    text_right <= clip_right + 1.0,
                    "text clipped in {label}: right={text_right:.1} > clip={clip_right:.1}"
                );
            }
        };

        // 1. На высоком окне (1280×1600) все пресеты и ручные значения (+20%, +170%) точно задают высоту
        let tall_win = (1280.0, 1600.0);
        let mut s = Settings::default();
        ui.open(Duration::from_secs(60), Some(1.0));
        ui.select_section(app_idx);
        ui.update(&mut fs, 1.0, 0.016, &s, tall_win);
        assert!((panel_h(&ui) - 540.0).abs() <= 1.0, "default (Small) height should be 540 px");

        for (stretch, expected_h) in [
            (SettingsHeight::Medium.stretch_percent(), 675.0),
            (SettingsHeight::Large.stretch_percent(), 864.0),
            (SettingsHeight::ExtraLarge.stretch_percent(), 1080.0),
            (20, 648.0),
            (170, 1458.0),
        ] {
            s.settings_height_stretch = stretch;
            for _ in 0..80 {
                ui.update(&mut fs, 1.0, 0.03, &s, tall_win);
            }
            let actual = panel_h(&ui);
            assert!(
                (actual - expected_h).abs() <= 1.0,
                "stretch +{stretch}% expected {expected_h} px, got {actual} px"
            );
        }

        // 2. На стандартном окне (1280×800) сильное растяжение безопасно ограничивается высотой окна (wh - 48 = 752)
        let std_win = (1280.0, 800.0);
        s.settings_height_stretch = 170;
        ui.snap_closed();
        ui.open(Duration::from_secs(60), Some(1.0));
        ui.select_section(app_idx);
        ui.update(&mut fs, 1.0, 0.016, &s, std_win);
        assert!(
            (panel_h(&ui) - 752.0).abs() <= 1.0,
            "clamped height on 1280x800 should be 752 px immediately on open, got {}",
            panel_h(&ui)
        );

        // 3. Все 4 кнопки пресетов, ползунок и поле ручного ввода кликабельны и не обрезаются на обоих языках
        for lang in Lang::ALL {
            let mut st = Settings { lang, settings_height_stretch: 0, ..Settings::default() };
            ui.snap_closed();
            ui.open(Duration::from_secs(60), Some(1.0));
            ui.select_section(app_idx);
            ui.update(&mut fs, 1.0, 0.016, &st, std_win);
            assert_no_clip(&ui, "height default unfocused");

            let mut choice_hits = Vec::new();
            let mut found_slider = false;
            let mut found_input = false;
            for y in (180..430).step_by(4) {
                for x in (500..1040).step_by(6) {
                    match ui.hit((x as f32, y as f32)) {
                        UiHit::Choice(Field::SettingsHeight, i) if !choice_hits.contains(&i) => choice_hits.push(i),
                        UiHit::Slider(Field::SettingsHeightStretch) => found_slider = true,
                        UiHit::NumberInput(Field::SettingsHeightStretch) => found_input = true,
                        _ => {}
                    }
                }
            }
            choice_hits.sort_unstable();
            assert_eq!(choice_hits, vec![0, 1, 2, 3], "all 4 height presets must be clickable ({lang:?})");
            assert!(found_slider, "custom stretch slider must be clickable ({lang:?})");
            assert!(found_input, "custom stretch manual input must be clickable ({lang:?})");

            // Ручной ввод: выделение при фокусе, ввод «20», «170», вставка «+170%», ограничение 300%, отмена и подтверждение
            ui.focus_number_input(Field::SettingsHeightStretch, st.settings_height_stretch);
            ui.update(&mut fs, 1.0, 0.016, &st, std_win);
            assert_no_clip(&ui, "height number input focused select_all");

            assert_eq!(ui.number_insert_digits("2", SETTINGS_HEIGHT_STRETCH_MAX), Some(2));
            assert_eq!(ui.number_insert_digits("0", SETTINGS_HEIGHT_STRETCH_MAX), Some(20));
            st.settings_height_stretch = 20;
            ui.update(&mut fs, 1.0, 0.016, &st, std_win);
            assert_no_clip(&ui, "height number input typing 20");

            ui.number_select_all();
            assert_eq!(ui.number_insert_digits("+170%", SETTINGS_HEIGHT_STRETCH_MAX), Some(170));
            st.settings_height_stretch = 170;
            ui.update(&mut fs, 1.0, 0.016, &st, std_win);
            assert_no_clip(&ui, "height number input typing 170");

            // Превышение максимума безопасно ограничивается 300%
            ui.number_select_all();
            assert_eq!(ui.number_insert_digits("999", SETTINGS_HEIGHT_STRETCH_MAX), Some(SETTINGS_HEIGHT_STRETCH_MAX));
            assert_eq!(ui.number_text(), Some("300"));

            // Очистка и отмена возвращают исходное значение
            assert_eq!(ui.number_backspace(true), None);
            ui.update(&mut fs, 1.0, 0.016, &st, std_win);
            assert_no_clip(&ui, "height number input empty");
            assert_eq!(ui.cancel_number_edit(), Some((Field::SettingsHeightStretch, 0)));

            // Подтверждение возвращает введённое значение
            ui.focus_number_input(Field::SettingsHeightStretch, 0);
            assert_eq!(ui.number_insert_digits("170", SETTINGS_HEIGHT_STRETCH_MAX), Some(170));
            assert_eq!(
                ui.commit_number_edit(SETTINGS_HEIGHT_STRETCH_MAX),
                Some((Field::SettingsHeightStretch, Some(170)))
            );

            // Поиск находит обе настройки на обоих языках
            for q in [
                lang.pick("растянутость", "stretch"),
                lang.pick("высота", "height"),
                lang.pick("сильно большое", "extra large"),
                lang.pick("вытянутость", "custom"),
            ] {
                let found = search_groups(q, &st);
                let fields: Vec<Field> = found.iter().flat_map(|g| &g.rows).filter_map(|r| r.ctl.field()).collect();
                assert!(
                    fields.contains(&Field::SettingsHeight) || fields.contains(&Field::SettingsHeightStretch),
                    "query {q:?} did not match height settings ({lang:?})"
                );
            }
        }
    }

    #[test]
    fn home_speed_dial_settings_are_searchable_clickable_and_unclipped() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            let s = Settings { lang, ..Settings::default() };

            // Поиск находит настройки плиток, отступов, вида и блюра под PIN на обоих языках
            for (q, expected) in [
                (lang.pick("горизонтал", "horizontal"), Field::HomeMaxCols),
                (lang.pick("отступы", "spacing"), Field::HomeTileGap),
                (lang.pick("вид плиток", "tile layout"), Field::HomeTileStyle),
                (lang.pick("автоцвет", "auto accent"), Field::HomeAutoAccent),
                (lang.pick("блюр", "blur"), Field::HomePinBlur),
                ("pin", Field::HomePinBlur),
            ] {
                let found = search_groups(q, &s);
                let fields: Vec<Field> = found.iter().flat_map(|g| &g.rows).filter_map(|r| r.ctl.field()).collect();
                assert!(fields.contains(&expected), "query {q:?} did not find {expected:?} ({lang:?})");
            }

            // open_home_settings прокручивает к настройкам главной и делает все контролы кликабельными
            ui.snap_closed();
            ui.open_home_settings(Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            assert!(ui.slider_value(Field::HomeTileGap, 850.0).is_some());

            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                let text_right = t.x + t.label.width();
                let clip_right = t.clip[2];
                assert!(
                    text_right <= clip_right + 1.0,
                    "text clipped in home grid settings ({lang:?}): right={text_right:.1} > clip={clip_right:.1}"
                );
            }

            // Докручиваем до конца раздела и проверяем контролы оформления плиток и блюра PIN
            ui.scroll_by(1200.0);
            for _ in 0..40 {
                ui.update(&mut fs, 1.0, 0.05, &s, win);
            }
            assert!(ui.slider_value(Field::HomeTileRadius, 850.0).is_some());
            assert!(ui.slider_value(Field::HomePinBlur, 850.0).is_some());
            let mut found_auto_accent = false;
            for y in (180..680).step_by(6) {
                if ui.hit((700.0, y as f32)) == UiHit::Toggle(Field::HomeAutoAccent) {
                    found_auto_accent = true;
                    break;
                }
            }
            assert!(found_auto_accent, "Field::HomeAutoAccent toggle not clickable ({lang:?})");

            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                let text_right = t.x + t.label.width();
                let clip_right = t.clip[2];
                assert!(
                    text_right <= clip_right + 1.0,
                    "text clipped in home tile style settings ({lang:?}): right={text_right:.1} > clip={clip_right:.1}"
                );
            }

            // Живой предпросмотр мгновенно реагирует на изменение уровня блюра под PIN
            let blur_quads_70 = bg.len();
            let s_zero_blur = Settings { home_pin_blur: 0, ..s.clone() };
            ui.update(&mut fs, 1.0, 0.016, &s_zero_blur, win);
            let mut bg0 = Vec::new();
            let mut texts0 = Vec::new();
            ui.build(&mut bg0, &mut texts0);
            assert_ne!(
                blur_quads_70,
                bg0.len(),
                "live preview should visually update when home_pin_blur changes ({lang:?})"
            );
        }
    }

    #[test]
    fn context_menu_section_exposes_all_page_and_tab_items_without_clipping() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            let s = Settings { lang, ..Settings::default() };

            // 1. Поиск находит все ключевые настройки ПКМ и каждый пункт обоих меню
            for q in [
                lang.pick("пкм", "right-click"),
                lang.pick("контекстное меню", "context menu"),
                lang.pick("дублировать", "duplicate"),
                lang.pick("печать", "print"),
                "devtools",
            ] {
                let found = search_groups(q, &s);
                assert!(
                    !found.is_empty(),
                    "query {q:?} returned no results in ContextMenu ({lang:?})"
                );
            }
            for item in PageMenuItem::ALL {
                let found = search_groups(item.title(lang), &s);
                assert!(
                    found
                        .iter()
                        .flat_map(|g| &g.rows)
                        .any(|r| r.ctl.field() == Some(Field::PageMenuItems)),
                    "PageMenuItem::{item:?} not searchable via Field::PageMenuItems ({lang:?})"
                );
            }
            for item in TabMenuItem::ALL {
                let found = search_groups(item.title(lang), &s);
                assert!(
                    found
                        .iter()
                        .flat_map(|g| &g.rows)
                        .any(|r| r.ctl.field() == Some(Field::TabMenuItems)),
                    "TabMenuItem::{item:?} not searchable via Field::TabMenuItems ({lang:?})"
                );
            }

            // 2. В свёрнутом состоянии доступны оба блока (страница и вкладки) без обрезки текста
            ui.snap_closed();
            ui.open_section(Section::ContextMenu, Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                let right = t.x + t.label.width();
                assert!(
                    right <= t.clip[2] + 1.5,
                    "text clipped in collapsed ContextMenu ({lang:?}): right={right:.1} > clip={:.1}",
                    t.clip[2]
                );
            }

            // 3. Раскрываем редактор пунктов страницы и проверяем доступность всех PageMenuItem
            ui.snap_closed();
            ui.open_context_menu_settings(ContextMenuScope::Page, Some(1.0));
            let mut seen_page_toggles = HashSet::new();
            let mut seen_page_moves = false;
            for step in 0..18 {
                if step > 0 {
                    ui.scroll_by(120.0);
                }
                for _ in 0..12 {
                    ui.update(&mut fs, 1.0, 0.05, &s, win);
                }
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                ui.build(&mut bg, &mut texts);
                for t in &texts {
                    let right = t.x + t.label.width();
                    assert!(
                        right <= t.clip[2] + 1.5,
                        "text clipped in expanded Page menu editor ({lang:?}): right={right:.1} > clip={:.1}",
                        t.clip[2]
                    );
                }
                for y in (160..660).step_by(8) {
                    for x in (520..1020).step_by(14) {
                        match ui.hit((x as f32, y as f32)) {
                            UiHit::ContextMenuItemToggle(ContextMenuScope::Page, idx) => {
                                seen_page_toggles.insert(idx);
                            }
                            UiHit::ContextMenuItemMove(ContextMenuScope::Page, _, _) => {
                                seen_page_moves = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
            assert_eq!(
                seen_page_toggles.len(),
                PageMenuItem::COUNT,
                "every PageMenuItem must be clickable in expanded Page editor ({lang:?})"
            );
            assert!(seen_page_moves, "Page menu reorder buttons must be clickable ({lang:?})");

            // 4. Раскрываем редактор пунктов вкладок и проверяем доступность всех TabMenuItem
            ui.snap_closed();
            ui.open_context_menu_settings(ContextMenuScope::Tab, Some(1.0));
            let mut seen_tab_toggles = HashSet::new();
            let mut seen_tab_moves = false;
            for step in 0..12 {
                if step > 0 {
                    ui.scroll_by(120.0);
                }
                for _ in 0..12 {
                    ui.update(&mut fs, 1.0, 0.05, &s, win);
                }
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                ui.build(&mut bg, &mut texts);
                for t in &texts {
                    let right = t.x + t.label.width();
                    assert!(
                        right <= t.clip[2] + 1.5,
                        "text clipped in expanded Tab menu editor ({lang:?}): right={right:.1} > clip={:.1}",
                        t.clip[2]
                    );
                }
                for y in (160..660).step_by(8) {
                    for x in (520..1020).step_by(14) {
                        match ui.hit((x as f32, y as f32)) {
                            UiHit::ContextMenuItemToggle(ContextMenuScope::Tab, idx) => {
                                seen_tab_toggles.insert(idx);
                            }
                            UiHit::ContextMenuItemMove(ContextMenuScope::Tab, _, _) => {
                                seen_tab_moves = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
            assert_eq!(
                seen_tab_toggles.len(),
                TabMenuItem::COUNT,
                "every TabMenuItem must be clickable in expanded Tab editor ({lang:?})"
            );
            assert!(seen_tab_moves, "Tab menu reorder buttons must be clickable ({lang:?})");
        }
    }

    #[test]
    fn about_section_exposes_manual_check_update_button_and_popup_toggle() {
        use crate::updater::{RELEASES_PAGE_URL, ReleaseInfo, Version};

        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let win = (1280.0, 800.0);
        let rel = ReleaseInfo {
            version: Version { major: 0, minor: 4, patch: 0 },
            tag: "v0.4.0".into(),
            name: "Violet v0.4.0".into(),
            notes: String::new(),
            html_url: RELEASES_PAGE_URL.into(),
            asset_name: "violet.exe".into(),
            asset_url: "https://github.com/Kentakle/violet/releases/download/v0.4.0/violet.exe".into(),
            asset_size: 5 * 1024 * 1024,
            sha256_url: None,
            expected_sha256: None,
        };

        for lang in Lang::ALL {
            let mut s = Settings { lang, ..Settings::default() };

            // Поиск находит все 3 поля раздела «О браузере» на обоих языках
            for (q, expected) in [
                (lang.pick("обновление", "update"), Field::CheckUpdates),
                (lang.pick("при запуске", "on startup"), Field::CheckUpdatesOnStartup),
                (lang.pick("всплывающее", "popup"), Field::UpdatePopup),
            ] {
                let found = search_groups(q, &s);
                let fields: Vec<Field> = found.iter().flat_map(|g| &g.rows).filter_map(|r| r.ctl.field()).collect();
                assert!(fields.contains(&expected), "query {q:?} did not find {expected:?} ({lang:?})");
            }

            // 1. В состоянии Available (даже когда эта версия пропущена во всплывающем окне)
            //    доступны кнопки «Проверить», «Обновить» и оба переключателя
            s.skipped_update_version = "0.4.0".into();
            ui.set_update_state(UpdateState {
                phase: UpdatePhase::Available,
                available: Some(rel.clone()),
                popup_dismissed_session: true,
            });
            ui.snap_closed();
            ui.open_section(Section::About, Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);

            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.5,
                    "text clipped in About Available ({lang:?}): {:?} right={} > clip={}",
                    t.label.text(),
                    t.x + t.label.width(),
                    t.clip[2]
                );
            }

            let mut hits = Vec::new();
            for y in (160..620).step_by(6) {
                for x in (480..1040).step_by(8) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            assert!(hits.contains(&UiHit::Button(Field::CheckUpdates)), "Check button missing ({lang:?})");
            assert!(hits.contains(&UiHit::UpdateInstall), "Update button must remain even after skip ({lang:?})");
            assert!(hits.contains(&UiHit::Toggle(Field::CheckUpdatesOnStartup)), "Startup toggle missing ({lang:?})");
            assert!(hits.contains(&UiHit::Toggle(Field::UpdatePopup)), "Popup toggle missing ({lang:?})");

            // 2. Во время загрузки отображается прогресс и кнопка «Отмена» без обрезки
            ui.set_update_state(UpdateState {
                phase: UpdatePhase::Downloading { downloaded: 2 * 1024 * 1024, total: 5 * 1024 * 1024 },
                available: Some(rel.clone()),
                popup_dismissed_session: false,
            });
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.5,
                    "text clipped in About Downloading ({lang:?}): {:?} right={} > clip={}",
                    t.label.text(),
                    t.x + t.label.width(),
                    t.clip[2]
                );
            }
            let mut found_cancel = false;
            for y in (160..340).step_by(6) {
                for x in (800..1040).step_by(8) {
                    if ui.hit((x as f32, y as f32)) == UiHit::UpdateCancel {
                        found_cancel = true;
                        break;
                    }
                }
            }
            assert!(found_cancel, "Cancel button missing during download ({lang:?})");

            // 3. При ошибке с уже найденным релизом кнопка «Обновить» остаётся доступной
            ui.set_update_state(UpdateState {
                phase: UpdatePhase::Error("Сетевая ошибка".into()),
                available: Some(rel.clone()),
                popup_dismissed_session: false,
            });
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            let mut found_retry = false;
            for y in (160..340).step_by(6) {
                for x in (800..1040).step_by(8) {
                    if ui.hit((x as f32, y as f32)) == UiHit::UpdateInstall {
                        found_retry = true;
                        break;
                    }
                }
            }
            assert!(found_retry, "Update button must remain after error ({lang:?})");
        }
    }

    #[test]
    fn download_and_history_display_settings_are_searchable_clickable_and_unclipped() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            let mut s = Settings {
                lang,
                download_dir: r"D:\Files\VioletDownloads".into(),
                download_display_scope: HistoryDisplayScope::TodayOnly,
                download_display_limit: 10,
                history_display_scope: HistoryDisplayScope::TodayOnly,
                history_display_limit: 10,
                ..Settings::default()
            };

            for (q, expected) in [
                (lang.pick("папка загрузок", "download folder"), Field::DownloadDir),
                (lang.pick("спрашивать", "ask where"), Field::DownloadAskPath),
                (lang.pick("только сегодняшние", "today only"), Field::DownloadDisplayScope),
                (lang.pick("последние 10", "recent 10"), Field::DownloadDisplayLimit),
                (lang.pick("менеджер загрузок", "download manager"), Field::ManageDownloads),
                (lang.pick("только сегодняшние", "today only"), Field::HistoryDisplayScope),
                (lang.pick("записей в истории", "history limit"), Field::HistoryDisplayLimit),
            ] {
                let found = search_groups(q, &s);
                let fields: Vec<Field> = found.iter().flat_map(|g| &g.rows).filter_map(|r| r.ctl.field()).collect();
                assert!(fields.contains(&expected), "query {q:?} did not find {expected:?} ({lang:?})");
            }

            // Открываем настройки загрузок в «Общие» — видны выбор папки, сброс, переключатель, выбор периода, лимит и кнопка «Открыть»
            ui.snap_closed();
            ui.open_download_settings(Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.5,
                    "text clipped in download settings ({lang:?}): {:?}",
                    t.label.text()
                );
            }
            let mut hits = Vec::new();
            for y in (160..660).step_by(6) {
                for x in (480..1040).step_by(8) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            assert!(hits.contains(&UiHit::Button(Field::DownloadDir)), "DownloadDir missing ({lang:?})");
            assert!(hits.contains(&UiHit::ResetDownloadDir), "ResetDownloadDir missing ({lang:?})");
            assert!(hits.contains(&UiHit::Toggle(Field::DownloadAskPath)), "DownloadAskPath missing ({lang:?})");
            assert!(
                hits.contains(&UiHit::Choice(Field::DownloadDisplayScope, 0)),
                "DownloadDisplayScope missing ({lang:?})"
            );
            assert!(
                hits.contains(&UiHit::Step(Field::DownloadDisplayLimit, -1)),
                "DownloadDisplayLimit missing ({lang:?})"
            );
            assert!(hits.contains(&UiHit::Button(Field::ManageDownloads)), "ManageDownloads missing ({lang:?})");

            // Открываем настройки истории в «Приватность» — видны выбор периода и лимита истории
            s.download_dir.clear();
            ui.snap_closed();
            ui.open_history_settings(Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            let mut bg_h = Vec::new();
            let mut texts_h = Vec::new();
            ui.build(&mut bg_h, &mut texts_h);
            for t in &texts_h {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.5,
                    "text clipped in history settings ({lang:?}): {:?}",
                    t.label.text()
                );
            }
            let mut h_hits = Vec::new();
            for y in (160..660).step_by(6) {
                for x in (480..1040).step_by(8) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !h_hits.contains(&h) {
                        h_hits.push(h);
                    }
                }
            }
            assert!(
                h_hits.contains(&UiHit::Choice(Field::HistoryDisplayScope, 1)),
                "HistoryDisplayScope missing ({lang:?})"
            );
            assert!(
                h_hits.contains(&UiHit::Step(Field::HistoryDisplayLimit, 1)),
                "HistoryDisplayLimit missing ({lang:?})"
            );
        }
    }

    #[test]
    fn incognito_settings_are_searchable_clickable_and_unclipped() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            let s = Settings { lang, ..Settings::default() };
            for (q, expected) in [
                (lang.pick("инкогнито", "incognito"), Field::OpenIncognito),
                (lang.pick("строгая защита", "strict tracking"), Field::IncognitoStrictTracking),
                (lang.pick("инкогнито", "incognito"), Field::ToolbarButtons),
            ] {
                let found = search_groups(q, &s);
                let fields: Vec<Field> = found.iter().flat_map(|g| &g.rows).filter_map(|r| r.ctl.field()).collect();
                assert!(fields.contains(&expected), "query {q:?} did not find {expected:?} ({lang:?})");
            }

            ui.snap_closed();
            ui.open_section(Section::Privacy, Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.5,
                    "text clipped in Privacy Incognito ({lang:?}): {:?}",
                    t.label.text()
                );
            }
            let mut hits = Vec::new();
            for y in (160..660).step_by(6) {
                for x in (480..1040).step_by(8) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            assert!(hits.contains(&UiHit::Button(Field::OpenIncognito)), "OpenIncognito missing ({lang:?})");
            assert!(
                hits.contains(&UiHit::Toggle(Field::IncognitoStrictTracking)),
                "IncognitoStrictTracking missing ({lang:?})"
            );
        }
    }

    #[test]
    fn sound_booster_setting_is_searchable_clickable_and_unclipped() {
        let mut fs = gfx::make_font_system();
        let mut ui = SettingsUi::new();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            let s = Settings { lang, ..Settings::default() };
            assert!(s.sound_booster);

            for q in [
                lang.pick("усилитель звука", "sound booster"),
                lang.pick("громкость", "volume"),
            ] {
                let found = search_groups(q, &s);
                let fields: Vec<Field> = found.iter().flat_map(|g| &g.rows).filter_map(|r| r.ctl.field()).collect();
                assert!(fields.contains(&Field::SoundBooster), "query {q:?} did not find SoundBooster ({lang:?})");
            }

            ui.snap_closed();
            ui.open_sound_settings(Some(1.0));
            ui.update(&mut fs, 1.0, 0.016, &s, win);
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.5,
                    "text clipped in Sound settings ({lang:?}): {:?}",
                    t.label.text()
                );
            }
            let mut hits = Vec::new();
            for y in (160..660).step_by(6) {
                for x in (480..1040).step_by(8) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            assert!(
                hits.contains(&UiHit::Toggle(Field::SoundBooster)),
                "SoundBooster toggle missing ({lang:?})"
            );
        }
    }
}
