//! Контекстные меню (ПКМ) браузера Violet — единый источник правды для пунктов,
//! стилей оформления, сборки меню страницы и меню верхних вкладок, а также перехвата
//! `ICoreWebView2_11::ContextMenuRequested`.
//!
//! Обязательное правило проекта (см. `AGENTS.md`):
//! любое новое действие ПКМ для страницы обязано быть добавлено в `PageMenuItem` (`ALL`),
//! а любое новое действие ПКМ для верхних вкладок — в `TabMenuItem` (`ALL`).
//! Тогда оно автоматически появляется в «Параметры → Контекстное меню» и проверяется автотестами.

#[cfg(target_os = "windows")]
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

#[cfg(target_os = "windows")]
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_CHECK_BOX,
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_RADIO,
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_AUDIO,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_PAGE,
    COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_SELECTED_TEXT, COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_VIDEO,
    ICoreWebView2_11, ICoreWebView2ContextMenuItem, ICoreWebView2ContextMenuItemCollection,
    ICoreWebView2ContextMenuRequestedEventArgs, ICoreWebView2Deferral,
};
#[cfg(target_os = "windows")]
use webview2_com::{ContextMenuRequestedEventHandler, take_pwstr};
#[cfg(target_os = "windows")]
use windows::Win32::Foundation::POINT;
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
#[cfg(target_os = "windows")]
use windows_core::{Interface, PWSTR};
use wry::WebView;
#[cfg(target_os = "windows")]
use wry::WebViewExtWindows;

use crate::browser;
use crate::hotkeys::Action;
use crate::i18n::Lang;
use crate::page_source;
use crate::settings::Settings;
use crate::speed_dial::{self, PinStatus};

pub const CONTEXT_MENU_RADIUS_MIN: u32 = 0;
pub const CONTEXT_MENU_RADIUS_MAX: u32 = 20;
pub const CONTEXT_MENU_RADIUS_DEFAULT: u32 = 10;

/// Область контекстного меню: отдельно внутри страницы и отдельно на верхних вкладках.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ContextMenuScope {
    Page,
    Tab,
}

/// Режим контекстного меню внутри веб-страницы.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PageMenuMode {
    /// Фирменное GPU-меню Violet с полной настройкой пунктов, порядка и оформления.
    #[default]
    Violet,
    /// Системное меню WebView2 (отключённые в параметрах пункты автоматически скрываются).
    System,
}

impl PageMenuMode {
    pub const ALL: [PageMenuMode; 2] = [PageMenuMode::Violet, PageMenuMode::System];

    pub const fn name(self, lang: Lang) -> &'static str {
        match self {
            PageMenuMode::Violet => "Violet",
            PageMenuMode::System => lang.pick("Системное", "System"),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            PageMenuMode::Violet => "violet",
            PageMenuMode::System => "system",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        let s = s.trim();
        Self::ALL.into_iter().find(|m| m.key().eq_ignore_ascii_case(s))
    }
}

/// Плотность строк контекстного меню (настраивается отдельно для страницы и для вкладок).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ContextMenuDensity {
    Compact,
    #[default]
    Normal,
    Comfortable,
}

impl ContextMenuDensity {
    pub const ALL: [ContextMenuDensity; 3] = [
        ContextMenuDensity::Compact,
        ContextMenuDensity::Normal,
        ContextMenuDensity::Comfortable,
    ];

    pub const fn name(self, lang: Lang) -> &'static str {
        match self {
            ContextMenuDensity::Compact => lang.pick("Компактно", "Compact"),
            ContextMenuDensity::Normal => lang.pick("Обычно", "Normal"),
            ContextMenuDensity::Comfortable => lang.pick("Просторно", "Spacious"),
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            ContextMenuDensity::Compact => "compact",
            ContextMenuDensity::Normal => "normal",
            ContextMenuDensity::Comfortable => "comfortable",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        let s = s.trim();
        Self::ALL.into_iter().find(|d| d.key().eq_ignore_ascii_case(s))
    }

    pub const fn row_height(self) -> f32 {
        match self {
            ContextMenuDensity::Compact => 26.0,
            ContextMenuDensity::Normal => 32.0,
            ContextMenuDensity::Comfortable => 38.0,
        }
    }

    pub const fn font_size(self) -> f32 {
        match self {
            ContextMenuDensity::Compact => 12.0,
            ContextMenuDensity::Normal => 12.5,
            ContextMenuDensity::Comfortable => 13.5,
        }
    }

    pub const fn icon_size(self) -> f32 {
        match self {
            ContextMenuDensity::Compact => 11.5,
            ContextMenuDensity::Normal => 12.5,
            ContextMenuDensity::Comfortable => 13.5,
        }
    }

    pub const fn pad_y(self) -> f32 {
        match self {
            ContextMenuDensity::Compact => 4.0,
            ContextMenuDensity::Normal => 6.0,
            ContextMenuDensity::Comfortable => 8.0,
        }
    }

    pub const fn pad_x(self) -> f32 {
        match self {
            ContextMenuDensity::Compact => 8.0,
            ContextMenuDensity::Normal => 10.0,
            ContextMenuDensity::Comfortable => 12.0,
        }
    }

    pub const fn divider_height(self) -> f32 {
        match self {
            ContextMenuDensity::Compact => 7.0,
            ContextMenuDensity::Normal => 9.0,
            ContextMenuDensity::Comfortable => 11.0,
        }
    }
}

/// Оформление конкретного контекстного меню (хранится раздельно для страницы и вкладок).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ContextMenuStyle {
    pub density: ContextMenuDensity,
    pub corner_radius: u32,
    pub show_icons: bool,
    pub show_shortcuts: bool,
    pub show_dividers: bool,
}

impl Default for ContextMenuStyle {
    fn default() -> Self {
        Self {
            density: ContextMenuDensity::Normal,
            corner_radius: CONTEXT_MENU_RADIUS_DEFAULT,
            show_icons: true,
            show_shortcuts: true,
            show_dividers: true,
        }
    }
}

// ─────────── Пункты контекстного меню страницы ───────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageItemGroup {
    Link,
    Media,
    Edit,
    Navigation,
    Page,
    Tools,
}

impl PageItemGroup {
    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            PageItemGroup::Link => lang.pick("Ссылка", "Link"),
            PageItemGroup::Media => lang.pick("Медиа", "Media"),
            PageItemGroup::Edit => lang.pick("Текст", "Text"),
            PageItemGroup::Navigation => lang.pick("Навигация", "Navigation"),
            PageItemGroup::Page => lang.pick("Страница", "Page"),
            PageItemGroup::Tools => lang.pick("Инструменты", "Tools"),
        }
    }
}

/// Все поддерживаемые пункты контекстного меню внутри веб-страницы.
/// Каждый вариант обязан присутствовать в `PageMenuItem::ALL` и автоматически
/// отображается в «Параметры → Контекстное меню → Меню страницы».
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PageMenuItem {
    // Ссылки
    OpenLinkNewTab,
    OpenLinkIncognito,
    CopyLink,
    SaveLinkAs,
    // Изображения и медиа
    OpenMediaNewTab,
    SaveMediaAs,
    CopyImage,
    CopyMediaUrl,
    PictureInPicture,
    LoopMedia,
    MuteMedia,
    // Текст и редактирование
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    PastePlainText,
    SelectAll,
    SearchSelection,
    Emoji,
    SpellCheck,
    // Навигация
    Back,
    Forward,
    Reload,
    // Страница
    CopyPageUrl,
    PinToHome,
    SavePageAs,
    Print,
    SiteInfo,
    // Инструменты и сервис
    ViewSource,
    Inspect,
    Extensions,
    CustomizeMenu,
}

impl PageMenuItem {
    pub const COUNT: usize = 33;

    pub const ALL: [PageMenuItem; Self::COUNT] = [
        PageMenuItem::OpenLinkNewTab,
        PageMenuItem::OpenLinkIncognito,
        PageMenuItem::CopyLink,
        PageMenuItem::SaveLinkAs,
        PageMenuItem::OpenMediaNewTab,
        PageMenuItem::SaveMediaAs,
        PageMenuItem::CopyImage,
        PageMenuItem::CopyMediaUrl,
        PageMenuItem::PictureInPicture,
        PageMenuItem::LoopMedia,
        PageMenuItem::MuteMedia,
        PageMenuItem::Undo,
        PageMenuItem::Redo,
        PageMenuItem::Cut,
        PageMenuItem::Copy,
        PageMenuItem::Paste,
        PageMenuItem::PastePlainText,
        PageMenuItem::SelectAll,
        PageMenuItem::SearchSelection,
        PageMenuItem::Emoji,
        PageMenuItem::SpellCheck,
        PageMenuItem::Back,
        PageMenuItem::Forward,
        PageMenuItem::Reload,
        PageMenuItem::CopyPageUrl,
        PageMenuItem::PinToHome,
        PageMenuItem::SavePageAs,
        PageMenuItem::Print,
        PageMenuItem::SiteInfo,
        PageMenuItem::ViewSource,
        PageMenuItem::Inspect,
        PageMenuItem::Extensions,
        PageMenuItem::CustomizeMenu,
    ];

    /// Минимальный стартовый набор: только самые часто используемые действия в каждом контексте
    /// (ссылка, медиа, текст, страница); остальные пункты пользователь может включить в параметрах.
    pub const DEFAULTS: &'static [PageMenuItem] = &[
        PageMenuItem::OpenLinkNewTab,
        PageMenuItem::OpenLinkIncognito,
        PageMenuItem::CopyLink,
        PageMenuItem::OpenMediaNewTab,
        PageMenuItem::CopyImage,
        PageMenuItem::SaveMediaAs,
        PageMenuItem::Cut,
        PageMenuItem::Copy,
        PageMenuItem::Paste,
        PageMenuItem::SearchSelection,
        PageMenuItem::Back,
        PageMenuItem::Reload,
        PageMenuItem::ViewSource,
        PageMenuItem::Inspect,
    ];

    pub const fn index(self) -> usize {
        match self {
            PageMenuItem::OpenLinkNewTab => 0,
            PageMenuItem::OpenLinkIncognito => 1,
            PageMenuItem::CopyLink => 2,
            PageMenuItem::SaveLinkAs => 3,
            PageMenuItem::OpenMediaNewTab => 4,
            PageMenuItem::SaveMediaAs => 5,
            PageMenuItem::CopyImage => 6,
            PageMenuItem::CopyMediaUrl => 7,
            PageMenuItem::PictureInPicture => 8,
            PageMenuItem::LoopMedia => 9,
            PageMenuItem::MuteMedia => 10,
            PageMenuItem::Undo => 11,
            PageMenuItem::Redo => 12,
            PageMenuItem::Cut => 13,
            PageMenuItem::Copy => 14,
            PageMenuItem::Paste => 15,
            PageMenuItem::PastePlainText => 16,
            PageMenuItem::SelectAll => 17,
            PageMenuItem::SearchSelection => 18,
            PageMenuItem::Emoji => 19,
            PageMenuItem::SpellCheck => 20,
            PageMenuItem::Back => 21,
            PageMenuItem::Forward => 22,
            PageMenuItem::Reload => 23,
            PageMenuItem::CopyPageUrl => 24,
            PageMenuItem::PinToHome => 25,
            PageMenuItem::SavePageAs => 26,
            PageMenuItem::Print => 27,
            PageMenuItem::SiteInfo => 28,
            PageMenuItem::ViewSource => 29,
            PageMenuItem::Inspect => 30,
            PageMenuItem::Extensions => 31,
            PageMenuItem::CustomizeMenu => 32,
        }
    }

    pub fn from_index(i: usize) -> Option<Self> {
        Self::ALL.get(i).copied()
    }

    pub const fn key(self) -> &'static str {
        match self {
            PageMenuItem::OpenLinkNewTab => "open_link_new_tab",
            PageMenuItem::OpenLinkIncognito => "open_link_incognito",
            PageMenuItem::CopyLink => "copy_link",
            PageMenuItem::SaveLinkAs => "save_link_as",
            PageMenuItem::OpenMediaNewTab => "open_media_new_tab",
            PageMenuItem::SaveMediaAs => "save_media_as",
            PageMenuItem::CopyImage => "copy_image",
            PageMenuItem::CopyMediaUrl => "copy_media_url",
            PageMenuItem::PictureInPicture => "picture_in_picture",
            PageMenuItem::LoopMedia => "loop_media",
            PageMenuItem::MuteMedia => "mute_media",
            PageMenuItem::Undo => "undo",
            PageMenuItem::Redo => "redo",
            PageMenuItem::Cut => "cut",
            PageMenuItem::Copy => "copy",
            PageMenuItem::Paste => "paste",
            PageMenuItem::PastePlainText => "paste_plain",
            PageMenuItem::SelectAll => "select_all",
            PageMenuItem::SearchSelection => "search_selection",
            PageMenuItem::Emoji => "emoji",
            PageMenuItem::SpellCheck => "spell_check",
            PageMenuItem::Back => "back",
            PageMenuItem::Forward => "forward",
            PageMenuItem::Reload => "reload",
            PageMenuItem::CopyPageUrl => "copy_page_url",
            PageMenuItem::PinToHome => "pin_to_home",
            PageMenuItem::SavePageAs => "save_page_as",
            PageMenuItem::Print => "print",
            PageMenuItem::SiteInfo => "site_info",
            PageMenuItem::ViewSource => "view_source",
            PageMenuItem::Inspect => "inspect",
            PageMenuItem::Extensions => "extensions",
            PageMenuItem::CustomizeMenu => "customize_menu",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        let s = s.trim();
        Self::ALL.into_iter().find(|it| it.key().eq_ignore_ascii_case(s))
    }

    pub const fn group(self) -> PageItemGroup {
        match self {
            PageMenuItem::OpenLinkNewTab
            | PageMenuItem::OpenLinkIncognito
            | PageMenuItem::CopyLink
            | PageMenuItem::SaveLinkAs => PageItemGroup::Link,
            PageMenuItem::OpenMediaNewTab
            | PageMenuItem::SaveMediaAs
            | PageMenuItem::CopyImage
            | PageMenuItem::CopyMediaUrl
            | PageMenuItem::PictureInPicture
            | PageMenuItem::LoopMedia
            | PageMenuItem::MuteMedia => PageItemGroup::Media,
            PageMenuItem::Undo
            | PageMenuItem::Redo
            | PageMenuItem::Cut
            | PageMenuItem::Copy
            | PageMenuItem::Paste
            | PageMenuItem::PastePlainText
            | PageMenuItem::SelectAll
            | PageMenuItem::SearchSelection
            | PageMenuItem::Emoji
            | PageMenuItem::SpellCheck => PageItemGroup::Edit,
            PageMenuItem::Back | PageMenuItem::Forward | PageMenuItem::Reload => PageItemGroup::Navigation,
            PageMenuItem::CopyPageUrl
            | PageMenuItem::PinToHome
            | PageMenuItem::SavePageAs
            | PageMenuItem::Print
            | PageMenuItem::SiteInfo => PageItemGroup::Page,
            PageMenuItem::ViewSource
            | PageMenuItem::Inspect
            | PageMenuItem::Extensions
            | PageMenuItem::CustomizeMenu => PageItemGroup::Tools,
        }
    }

    pub const fn title(self, lang: Lang) -> &'static str {
        match self {
            PageMenuItem::OpenLinkNewTab => lang.pick("Открыть ссылку в новой вкладке", "Open link in new tab"),
            PageMenuItem::OpenLinkIncognito => lang.pick("Открыть ссылку в инкогнито", "Open link in incognito"),
            PageMenuItem::CopyLink => lang.pick("Копировать адрес ссылки", "Copy link address"),
            PageMenuItem::SaveLinkAs => lang.pick("Сохранить ссылку как…", "Save link as…"),
            PageMenuItem::OpenMediaNewTab => lang.pick("Открыть медиа в новой вкладке", "Open media in new tab"),
            PageMenuItem::SaveMediaAs => lang.pick("Сохранить медиа как…", "Save media as…"),
            PageMenuItem::CopyImage => lang.pick("Копировать изображение", "Copy image"),
            PageMenuItem::CopyMediaUrl => lang.pick("Копировать адрес медиа", "Copy media link"),
            PageMenuItem::PictureInPicture => lang.pick("Картинка в картинке", "Picture in picture"),
            PageMenuItem::LoopMedia => lang.pick("Повтор медиа", "Loop media"),
            PageMenuItem::MuteMedia => lang.pick("Отключить звук медиа", "Mute media"),
            PageMenuItem::Undo => lang.pick("Отменить", "Undo"),
            PageMenuItem::Redo => lang.pick("Повторить", "Redo"),
            PageMenuItem::Cut => lang.pick("Вырезать", "Cut"),
            PageMenuItem::Copy => lang.pick("Копировать", "Copy"),
            PageMenuItem::Paste => lang.pick("Вставить", "Paste"),
            PageMenuItem::PastePlainText => lang.pick("Вставить без формата", "Paste as plain text"),
            PageMenuItem::SelectAll => lang.pick("Выделить всё", "Select all"),
            PageMenuItem::SearchSelection => lang.pick("Найти выделенное", "Search selection"),
            PageMenuItem::Emoji => lang.pick("Эмодзи", "Emoji"),
            PageMenuItem::SpellCheck => lang.pick("Проверка орфографии", "Spell check"),
            PageMenuItem::Back => lang.pick("Назад", "Back"),
            PageMenuItem::Forward => lang.pick("Вперёд", "Forward"),
            PageMenuItem::Reload => lang.pick("Обновить", "Reload"),
            PageMenuItem::CopyPageUrl => lang.pick("Копировать адрес страницы", "Copy page URL"),
            PageMenuItem::PinToHome => lang.pick("Закрепить на главной", "Pin to home"),
            PageMenuItem::SavePageAs => lang.pick("Сохранить страницу как…", "Save page as…"),
            PageMenuItem::Print => lang.pick("Печать…", "Print…"),
            PageMenuItem::SiteInfo => lang.pick("Сведения о сайте", "Site info"),
            PageMenuItem::ViewSource => lang.pick("Код страницы", "View page source"),
            PageMenuItem::Inspect => lang.pick("Просмотреть код", "Inspect"),
            PageMenuItem::Extensions => lang.pick("Пункты расширений", "Extension items"),
            PageMenuItem::CustomizeMenu => lang.pick("Настроить меню…", "Customize menu…"),
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            PageMenuItem::OpenLinkNewTab | PageMenuItem::OpenMediaNewTab => "\u{E8A7}",
            PageMenuItem::OpenLinkIncognito => "\u{E727}",
            PageMenuItem::CopyLink | PageMenuItem::CopyMediaUrl | PageMenuItem::CopyPageUrl => "\u{E71B}",
            PageMenuItem::SaveLinkAs => "\u{E896}",
            PageMenuItem::SaveMediaAs | PageMenuItem::SavePageAs => "\u{E74E}",
            PageMenuItem::CopyImage => "\u{EB9F}",
            PageMenuItem::PictureInPicture => "\u{E740}",
            PageMenuItem::LoopMedia => "\u{E8EE}",
            PageMenuItem::MuteMedia => "\u{E74F}",
            PageMenuItem::Undo => "\u{E7A7}",
            PageMenuItem::Redo => "\u{E7A6}",
            PageMenuItem::Cut => "\u{E8C6}",
            PageMenuItem::Copy => "\u{E8C8}",
            PageMenuItem::Paste | PageMenuItem::PastePlainText => "\u{E77F}",
            PageMenuItem::SelectAll => "\u{E8B3}",
            PageMenuItem::SearchSelection => "\u{E721}",
            PageMenuItem::Emoji => "\u{E76E}",
            PageMenuItem::SpellCheck => "\u{E8D2}",
            PageMenuItem::Back => "\u{E72B}",
            PageMenuItem::Forward => "\u{E72A}",
            PageMenuItem::Reload => "\u{E72C}",
            PageMenuItem::PinToHome => "\u{E718}",
            PageMenuItem::Print => "\u{E749}",
            PageMenuItem::SiteInfo => "\u{E72E}",
            PageMenuItem::ViewSource => "\u{E943}",
            PageMenuItem::Inspect => "\u{E90F}",
            PageMenuItem::Extensions => "\u{EA86}",
            PageMenuItem::CustomizeMenu => "\u{E713}",
        }
    }

    /// Горячая клавиша Violet (если действие привязано к таблице `hotkeys`).
    pub const fn shortcut_action(self) -> Option<Action> {
        match self {
            PageMenuItem::Back => Some(Action::Back),
            PageMenuItem::Forward => Some(Action::Forward),
            PageMenuItem::Reload => Some(Action::Reload),
            PageMenuItem::ViewSource => Some(Action::ViewSource),
            PageMenuItem::Inspect => Some(Action::DevTools),
            _ => None,
        }
    }

    /// Фиксированное системное сочетание клавиш (для веб-действий WebView2).
    pub const fn static_shortcut(self) -> Option<&'static str> {
        match self {
            PageMenuItem::Undo => Some("Ctrl + Z"),
            PageMenuItem::Redo => Some("Ctrl + Y"),
            PageMenuItem::Cut => Some("Ctrl + X"),
            PageMenuItem::Copy => Some("Ctrl + C"),
            PageMenuItem::Paste => Some("Ctrl + V"),
            PageMenuItem::PastePlainText => Some("Ctrl + Shift + V"),
            PageMenuItem::SelectAll => Some("Ctrl + A"),
            PageMenuItem::SavePageAs => Some("Ctrl + S"),
            PageMenuItem::Print => Some("Ctrl + P"),
            _ => None,
        }
    }

    pub fn shortcut_label(self, settings: &Settings) -> String {
        if let Some(act) = self.shortcut_action() {
            return settings
                .hotkeys
                .primary(act)
                .map(|c| c.format())
                .unwrap_or_default();
        }
        self.static_shortcut().unwrap_or_default().to_string()
    }

    /// Сопоставление встроенного имени пункта WebView2 (`ICoreWebView2ContextMenuItem::Name`)
    /// с соответствующим `PageMenuItem`.
    pub fn from_webview_name(name: &str) -> Option<Self> {
        match name {
            "back" => Some(PageMenuItem::Back),
            "forward" => Some(PageMenuItem::Forward),
            "reload" => Some(PageMenuItem::Reload),
            "saveAs" => Some(PageMenuItem::SavePageAs),
            "print" => Some(PageMenuItem::Print),
            "viewSource" => Some(PageMenuItem::ViewSource),
            "inspectElement" => Some(PageMenuItem::Inspect),
            "undo" => Some(PageMenuItem::Undo),
            "redo" => Some(PageMenuItem::Redo),
            "cut" => Some(PageMenuItem::Cut),
            "copy" => Some(PageMenuItem::Copy),
            "paste" => Some(PageMenuItem::Paste),
            "pasteAndMatchStyle" => Some(PageMenuItem::PastePlainText),
            "selectAll" => Some(PageMenuItem::SelectAll),
            "emoji" => Some(PageMenuItem::Emoji),
            "spellCheck" | "spellcheck" => Some(PageMenuItem::SpellCheck),
            "openLinkInNewWindow" | "openLinkInTab" | "openLinkInNewTab" => Some(PageMenuItem::OpenLinkNewTab),
            "openLinkInPrivateWindow" | "openLinkInInPrivateWindow" => Some(PageMenuItem::OpenLinkIncognito),
            "copyLinkLocation" | "copyLink" => Some(PageMenuItem::CopyLink),
            "saveLinkAs" => Some(PageMenuItem::SaveLinkAs),
            "openImageInNewWindow" | "openMediaInNewWindow" => Some(PageMenuItem::OpenMediaNewTab),
            "saveImageAs" | "saveMediaAs" => Some(PageMenuItem::SaveMediaAs),
            "copyImage" => Some(PageMenuItem::CopyImage),
            "copyImageLocation" | "copyImageLink" | "copyMediaLocation" => Some(PageMenuItem::CopyMediaUrl),
            "pictureInPicture" => Some(PageMenuItem::PictureInPicture),
            "loop" => Some(PageMenuItem::LoopMedia),
            "muteMedia" => Some(PageMenuItem::MuteMedia),
            "extension" => Some(PageMenuItem::Extensions),
            _ => None,
        }
    }

    pub const fn keywords(self) -> &'static str {
        match self {
            PageMenuItem::OpenLinkNewTab => "ссылка новая вкладка link tab",
            PageMenuItem::OpenLinkIncognito => "ссылка инкогнито приватное окно link incognito private window",
            PageMenuItem::CopyLink => "копировать ссылка url адрес copy link",
            PageMenuItem::SaveLinkAs => "сохранить скачать ссылка save download link",
            PageMenuItem::OpenMediaNewTab => "картинка изображение видео аудио медиа image video audio",
            PageMenuItem::SaveMediaAs => "сохранить скачать картинка изображение видео аудио save image video",
            PageMenuItem::CopyImage => "копировать картинка изображение copy image",
            PageMenuItem::CopyMediaUrl => "копировать ссылка адрес картинка изображение видео image media url",
            PageMenuItem::PictureInPicture => "pip картинка в картинке видео video",
            PageMenuItem::LoopMedia => "повтор цикл видео аудио loop",
            PageMenuItem::MuteMedia => "звук без звука видео аудио mute",
            PageMenuItem::Undo => "отменить undo",
            PageMenuItem::Redo => "повторить redo",
            PageMenuItem::Cut => "вырезать буфер cut",
            PageMenuItem::Copy => "копировать буфер copy",
            PageMenuItem::Paste => "вставить буфер paste",
            PageMenuItem::PastePlainText => "вставить текст без форматирования plain text",
            PageMenuItem::SelectAll => "выделить всё текст select all",
            PageMenuItem::SearchSelection => "найти поиск выделенный текст google яндекс search",
            PageMenuItem::Emoji => "эмодзи смайлы смайлики emoji",
            PageMenuItem::SpellCheck => "орфография правописание ошибки spellcheck",
            PageMenuItem::Back => "назад история back",
            PageMenuItem::Forward => "вперёд история forward",
            PageMenuItem::Reload => "обновить перезагрузить reload refresh",
            PageMenuItem::CopyPageUrl => "копировать адрес url страницы copy url",
            PageMenuItem::PinToHome => "закрепить главная плитка спиддиал pin home speed dial",
            PageMenuItem::SavePageAs => "сохранить страницу html save page",
            PageMenuItem::Print => "печать принтер pdf print",
            PageMenuItem::SiteInfo => "сведения сайт сертификат разрешения замок site info permissions",
            PageMenuItem::ViewSource => "код html исходник source",
            PageMenuItem::Inspect => "devtools инспектор разработчик элемент inspect code",
            PageMenuItem::Extensions => "расширения плагины extensions",
            PageMenuItem::CustomizeMenu => "настроить меню параметры пкм customize context",
        }
    }
}

// ─────────── Пункты контекстного меню верхних вкладок ───────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TabItemGroup {
    TabActions,
    Page,
    Order,
    History,
    Close,
    Settings,
}

impl TabItemGroup {
    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            TabItemGroup::TabActions => lang.pick("Вкладка", "Tab"),
            TabItemGroup::Page => lang.pick("Страница", "Page"),
            TabItemGroup::Order => lang.pick("Порядок", "Order"),
            TabItemGroup::History => lang.pick("История", "History"),
            TabItemGroup::Close => lang.pick("Закрытие", "Close"),
            TabItemGroup::Settings => lang.pick("Меню", "Menu"),
        }
    }
}

/// Все поддерживаемые пункты контекстного меню по ПКМ на верхних вкладках.
/// Каждый вариант обязан присутствовать в `TabMenuItem::ALL` и автоматически
/// отображается в «Параметры → Контекстное меню → Меню вкладок».
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TabMenuItem {
    NewTabRight,
    Reload,
    Duplicate,
    OpenInIncognito,
    ToggleMute,
    CopyUrl,
    PinToHome,
    SiteInfo,
    MoveLeft,
    MoveRight,
    ReopenClosed,
    CloseTab,
    CloseOthers,
    CloseToRight,
    CloseToLeft,
    CustomizeMenu,
}

impl TabMenuItem {
    pub const COUNT: usize = 16;

    pub const ALL: [TabMenuItem; Self::COUNT] = [
        TabMenuItem::NewTabRight,
        TabMenuItem::Reload,
        TabMenuItem::Duplicate,
        TabMenuItem::OpenInIncognito,
        TabMenuItem::ToggleMute,
        TabMenuItem::CopyUrl,
        TabMenuItem::PinToHome,
        TabMenuItem::SiteInfo,
        TabMenuItem::MoveLeft,
        TabMenuItem::MoveRight,
        TabMenuItem::ReopenClosed,
        TabMenuItem::CloseTab,
        TabMenuItem::CloseOthers,
        TabMenuItem::CloseToRight,
        TabMenuItem::CloseToLeft,
        TabMenuItem::CustomizeMenu,
    ];

    /// Минимальный стартовый набор: только ключевые повседневные действия со вкладками;
    /// остальные пункты доступны в «Параметры → Контекстное меню → Меню вкладок».
    pub const DEFAULTS: &'static [TabMenuItem] = &[
        TabMenuItem::Reload,
        TabMenuItem::Duplicate,
        TabMenuItem::OpenInIncognito,
        TabMenuItem::ToggleMute,
        TabMenuItem::PinToHome,
        TabMenuItem::CloseTab,
        TabMenuItem::CloseOthers,
    ];

    pub const fn index(self) -> usize {
        match self {
            TabMenuItem::NewTabRight => 0,
            TabMenuItem::Reload => 1,
            TabMenuItem::Duplicate => 2,
            TabMenuItem::OpenInIncognito => 3,
            TabMenuItem::ToggleMute => 4,
            TabMenuItem::CopyUrl => 5,
            TabMenuItem::PinToHome => 6,
            TabMenuItem::SiteInfo => 7,
            TabMenuItem::MoveLeft => 8,
            TabMenuItem::MoveRight => 9,
            TabMenuItem::ReopenClosed => 10,
            TabMenuItem::CloseTab => 11,
            TabMenuItem::CloseOthers => 12,
            TabMenuItem::CloseToRight => 13,
            TabMenuItem::CloseToLeft => 14,
            TabMenuItem::CustomizeMenu => 15,
        }
    }

    pub fn from_index(i: usize) -> Option<Self> {
        Self::ALL.get(i).copied()
    }

    pub const fn key(self) -> &'static str {
        match self {
            TabMenuItem::NewTabRight => "new_tab_right",
            TabMenuItem::Reload => "reload",
            TabMenuItem::Duplicate => "duplicate",
            TabMenuItem::OpenInIncognito => "open_in_incognito",
            TabMenuItem::ToggleMute => "toggle_mute",
            TabMenuItem::CopyUrl => "copy_url",
            TabMenuItem::PinToHome => "pin_to_home",
            TabMenuItem::SiteInfo => "site_info",
            TabMenuItem::MoveLeft => "move_left",
            TabMenuItem::MoveRight => "move_right",
            TabMenuItem::ReopenClosed => "reopen_closed",
            TabMenuItem::CloseTab => "close_tab",
            TabMenuItem::CloseOthers => "close_others",
            TabMenuItem::CloseToRight => "close_to_right",
            TabMenuItem::CloseToLeft => "close_to_left",
            TabMenuItem::CustomizeMenu => "customize_menu",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        let s = s.trim();
        Self::ALL.into_iter().find(|it| it.key().eq_ignore_ascii_case(s))
    }

    pub const fn group(self) -> TabItemGroup {
        match self {
            TabMenuItem::NewTabRight
            | TabMenuItem::Reload
            | TabMenuItem::Duplicate
            | TabMenuItem::OpenInIncognito
            | TabMenuItem::ToggleMute => TabItemGroup::TabActions,
            TabMenuItem::CopyUrl | TabMenuItem::PinToHome | TabMenuItem::SiteInfo => TabItemGroup::Page,
            TabMenuItem::MoveLeft | TabMenuItem::MoveRight => TabItemGroup::Order,
            TabMenuItem::ReopenClosed => TabItemGroup::History,
            TabMenuItem::CloseTab
            | TabMenuItem::CloseOthers
            | TabMenuItem::CloseToRight
            | TabMenuItem::CloseToLeft => TabItemGroup::Close,
            TabMenuItem::CustomizeMenu => TabItemGroup::Settings,
        }
    }

    pub const fn title(self, lang: Lang) -> &'static str {
        match self {
            TabMenuItem::NewTabRight => lang.pick("Новая вкладка справа", "New tab to the right"),
            TabMenuItem::Reload => lang.pick("Обновить", "Reload"),
            TabMenuItem::Duplicate => lang.pick("Дублировать", "Duplicate"),
            TabMenuItem::OpenInIncognito => lang.pick("Открыть в инкогнито", "Open in incognito"),
            TabMenuItem::ToggleMute => lang.pick("Звук и громкость", "Sound & volume"),
            TabMenuItem::CopyUrl => lang.pick("Копировать адрес", "Copy link"),
            TabMenuItem::PinToHome => lang.pick("Закрепить на главной", "Pin to home"),
            TabMenuItem::SiteInfo => lang.pick("Сведения о сайте", "Site info"),
            TabMenuItem::MoveLeft => lang.pick("Сдвинуть влево", "Move left"),
            TabMenuItem::MoveRight => lang.pick("Сдвинуть вправо", "Move right"),
            TabMenuItem::ReopenClosed => lang.pick("Вернуть закрытую", "Reopen closed tab"),
            TabMenuItem::CloseTab => lang.pick("Закрыть вкладку", "Close tab"),
            TabMenuItem::CloseOthers => lang.pick("Закрыть другие", "Close other tabs"),
            TabMenuItem::CloseToRight => lang.pick("Закрыть справа", "Close tabs to the right"),
            TabMenuItem::CloseToLeft => lang.pick("Закрыть слева", "Close tabs to the left"),
            TabMenuItem::CustomizeMenu => lang.pick("Настроить меню…", "Customize menu…"),
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            TabMenuItem::NewTabRight => "\u{E710}",
            TabMenuItem::Reload => "\u{E72C}",
            TabMenuItem::Duplicate => "\u{E8C8}",
            TabMenuItem::OpenInIncognito => "\u{E727}",
            TabMenuItem::ToggleMute => "\u{E767}",
            TabMenuItem::CopyUrl => "\u{E71B}",
            TabMenuItem::PinToHome => "\u{E718}",
            TabMenuItem::SiteInfo => "\u{E72E}",
            TabMenuItem::MoveLeft => "\u{E76B}",
            TabMenuItem::MoveRight => "\u{E76C}",
            TabMenuItem::ReopenClosed => "\u{E81C}",
            TabMenuItem::CloseTab => "\u{E711}",
            TabMenuItem::CloseOthers => "\u{E711}",
            TabMenuItem::CloseToRight => "\u{E76C}",
            TabMenuItem::CloseToLeft => "\u{E76B}",
            TabMenuItem::CustomizeMenu => "\u{E713}",
        }
    }

    pub const fn is_danger(self) -> bool {
        matches!(self, TabMenuItem::CloseTab)
    }

    pub const fn shortcut_action(self) -> Option<Action> {
        match self {
            TabMenuItem::Reload => Some(Action::Reload),
            TabMenuItem::ReopenClosed => Some(Action::ReopenTab),
            TabMenuItem::CloseTab => Some(Action::CloseTab),
            _ => None,
        }
    }

    pub fn shortcut_label(self, settings: &Settings) -> String {
        self.shortcut_action()
            .and_then(|a| settings.hotkeys.primary(a))
            .map(|c| c.format())
            .unwrap_or_default()
    }

    pub const fn keywords(self) -> &'static str {
        match self {
            TabMenuItem::NewTabRight => "новая вкладка справа new tab right",
            TabMenuItem::Reload => "обновить перезагрузить вкладку reload refresh",
            TabMenuItem::Duplicate => "дублировать клонировать копия вкладки duplicate clone",
            TabMenuItem::OpenInIncognito => "инкогнито приватное окно открыть incognito private window",
            TabMenuItem::ToggleMute => "звук громкость усилитель ползунок бустер выключить включить тишина mute unmute audio sound volume booster slider",
            TabMenuItem::CopyUrl => "копировать адрес ссылку url copy link",
            TabMenuItem::PinToHome => "закрепить главная плитка спиддиал pin home speed dial",
            TabMenuItem::SiteInfo => "сведения сайт замок разрешения site info permissions",
            TabMenuItem::MoveLeft => "сдвинуть переместить влево порядок move left",
            TabMenuItem::MoveRight => "сдвинуть переместить вправо порядок move right",
            TabMenuItem::ReopenClosed => "вернуть восстановить закрытую вкладку reopen closed",
            TabMenuItem::CloseTab => "закрыть вкладку close tab",
            TabMenuItem::CloseOthers => "закрыть другие остальные вкладки close others",
            TabMenuItem::CloseToRight => "закрыть вкладки справа close right",
            TabMenuItem::CloseToLeft => "закрыть вкладки слева close left",
            TabMenuItem::CustomizeMenu => "настроить меню параметры пкм customize context",
        }
    }
}

// ─────────── Парсинг и сериализация списков пунктов для settings.ini ───────────

pub fn parse_page_menu_items(v: &str) -> Vec<PageMenuItem> {
    let trimmed = v.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for part in trimmed.split([',', ';']) {
        if let Some(item) = PageMenuItem::from_key(part)
            && !out.contains(&item)
        {
            out.push(item);
        }
    }
    out
}

pub fn format_page_menu_items(items: &[PageMenuItem]) -> String {
    if items.is_empty() {
        return "none".to_string();
    }
    items.iter().map(|i| i.key()).collect::<Vec<_>>().join(", ")
}

pub fn parse_tab_menu_items(v: &str) -> Vec<TabMenuItem> {
    let trimmed = v.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for part in trimmed.split([',', ';']) {
        if let Some(item) = TabMenuItem::from_key(part)
            && !out.contains(&item)
        {
            out.push(item);
        }
    }
    out
}

pub fn format_tab_menu_items(items: &[TabMenuItem]) -> String {
    if items.is_empty() {
        return "none".to_string();
    }
    items.iter().map(|i| i.key()).collect::<Vec<_>>().join(", ")
}

// ─────────── Живые модели элементов меню (Runtime) ───────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageNativeAction {
    OpenUrlNewTab { url: String, activate: bool },
    OpenUrlIncognito(String),
    CopyText(String),
    SearchSelection(String),
    Reload,
    PinToHome,
    SiteInfo,
    ViewSource,
    InspectDevTools,
    CustomizeMenu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabNativeAction {
    NewTabRight(u64),
    Reload(u64),
    Duplicate(u64),
    OpenInIncognito(u64),
    ToggleMute(u64),
    CopyUrl(u64),
    PinToHome(u64),
    SiteInfo(u64),
    MoveLeft(u64),
    MoveRight(u64),
    ReopenClosed,
    CloseTab(u64),
    CloseOthers(u64),
    CloseToRight(u64),
    CloseToLeft(u64),
    CustomizeMenu,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeMenuAction {
    None,
    WebViewCommand { req_id: u64, command_id: i32 },
    Page(PageNativeAction),
    Tab(TabNativeAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeMenuItem {
    pub label: String,
    pub icon: &'static str,
    pub shortcut: String,
    pub enabled: bool,
    pub checked: bool,
    pub danger: bool,
    pub action: RuntimeMenuAction,
    pub children: Vec<RuntimeMenuEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeVolumeRow {
    pub tab_id: u64,
    /// Громкость вкладки в процентах (`0..=600`)
    pub volume: u32,
    /// Звук сайта отключён в «Разрешениях сайтов»
    pub site_muted: bool,
    /// Вкладка сейчас воспроизводит звук
    pub audible: bool,
    pub label_on: String,
    pub label_muted: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeMenuEntry {
    Item(RuntimeMenuItem),
    /// Объединённое поле «Звук + усилитель громкости» в меню ПКМ по вкладке
    Volume(RuntimeVolumeRow),
    Separator,
}

/// Контекст конкретной вкладки для сборки меню верхних вкладок.
pub struct TabMenuCtx<'a> {
    pub tab_id: u64,
    pub url: &'a str,
    pub is_home: bool,
    pub is_loading: bool,
    pub is_muted: bool,
    pub is_audible: bool,
    pub tab_volume: u32,
    pub has_origin: bool,
    pub can_pin_home: bool,
    pub pin_status: PinStatus,
    pub open_idx: usize,
    pub open_count: usize,
    pub has_closed_tabs: bool,
}

/// Собирает итоговый список пунктов контекстного меню для верхней вкладки
/// строго по пользовательскому порядку и включённым пунктам.
pub fn build_tab_menu(ctx: &TabMenuCtx<'_>, settings: &Settings) -> Vec<RuntimeMenuEntry> {
    if !settings.tab_menu_enabled || settings.tab_menu_items.is_empty() {
        return Vec::new();
    }
    let lang = settings.lang;
    let mut out = Vec::new();
    let mut prev_group: Option<TabItemGroup> = None;

    for &item in &settings.tab_menu_items {
        let group = item.group();
        if settings.tab_menu_style.show_dividers
            && let Some(pg) = prev_group
            && pg != group
        {
            out.push(RuntimeMenuEntry::Separator);
        }
        prev_group = Some(group);

        if item == TabMenuItem::ToggleMute && settings.sound_booster {
            out.push(RuntimeMenuEntry::Volume(RuntimeVolumeRow {
                tab_id: ctx.tab_id,
                volume: crate::sound_booster::clamp_volume(ctx.tab_volume),
                site_muted: ctx.is_muted,
                audible: ctx.is_audible,
                label_on: lang.pick("Звук", "Sound").to_string(),
                label_muted: lang.pick("Без звука", "Muted").to_string(),
            }));
            continue;
        }

        let (label, icon, enabled, checked, action) = match item {
            TabMenuItem::NewTabRight => (
                item.title(lang).to_string(),
                item.icon(),
                true,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::NewTabRight(ctx.tab_id)),
            ),
            TabMenuItem::Reload => (
                if ctx.is_loading {
                    lang.pick("Остановить", "Stop").to_string()
                } else {
                    item.title(lang).to_string()
                },
                if ctx.is_loading { "\u{E711}" } else { item.icon() },
                true,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::Reload(ctx.tab_id)),
            ),
            TabMenuItem::Duplicate => (
                item.title(lang).to_string(),
                item.icon(),
                true,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::Duplicate(ctx.tab_id)),
            ),
            TabMenuItem::OpenInIncognito => (
                item.title(lang).to_string(),
                item.icon(),
                true,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::OpenInIncognito(ctx.tab_id)),
            ),
            TabMenuItem::ToggleMute => (
                if ctx.is_muted {
                    lang.pick("Включить звук сайта", "Unmute site").to_string()
                } else {
                    lang.pick("Отключить звук сайта", "Mute site").to_string()
                },
                if ctx.is_muted { "\u{E767}" } else { "\u{E74F}" },
                ctx.has_origin,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::ToggleMute(ctx.tab_id)),
            ),
            TabMenuItem::CopyUrl => (
                item.title(lang).to_string(),
                item.icon(),
                !ctx.is_home && !ctx.url.is_empty(),
                false,
                RuntimeMenuAction::Tab(TabNativeAction::CopyUrl(ctx.tab_id)),
            ),
            TabMenuItem::PinToHome => match ctx.pin_status {
                PinStatus::NotPinned => (
                    item.title(lang).to_string(),
                    item.icon(),
                    ctx.can_pin_home,
                    false,
                    RuntimeMenuAction::Tab(TabNativeAction::PinToHome(ctx.tab_id)),
                ),
                PinStatus::PinnedUnlocked => (
                    lang.pick("Открепить с главной", "Unpin from home").to_string(),
                    "\u{E77A}",
                    true,
                    false,
                    RuntimeMenuAction::Tab(TabNativeAction::PinToHome(ctx.tab_id)),
                ),
                PinStatus::PinnedLocked => (
                    lang.pick("Закреплено (PIN)", "Pinned (PIN)").to_string(),
                    "\u{E72E}",
                    false,
                    true,
                    RuntimeMenuAction::Tab(TabNativeAction::PinToHome(ctx.tab_id)),
                ),
            },
            TabMenuItem::SiteInfo => (
                item.title(lang).to_string(),
                item.icon(),
                true,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::SiteInfo(ctx.tab_id)),
            ),
            TabMenuItem::MoveLeft => (
                item.title(lang).to_string(),
                item.icon(),
                ctx.open_idx > 0,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::MoveLeft(ctx.tab_id)),
            ),
            TabMenuItem::MoveRight => (
                item.title(lang).to_string(),
                item.icon(),
                ctx.open_idx + 1 < ctx.open_count,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::MoveRight(ctx.tab_id)),
            ),
            TabMenuItem::ReopenClosed => (
                item.title(lang).to_string(),
                item.icon(),
                ctx.has_closed_tabs,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::ReopenClosed),
            ),
            TabMenuItem::CloseTab => (
                item.title(lang).to_string(),
                item.icon(),
                true,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::CloseTab(ctx.tab_id)),
            ),
            TabMenuItem::CloseOthers => (
                item.title(lang).to_string(),
                item.icon(),
                ctx.open_count > 1,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::CloseOthers(ctx.tab_id)),
            ),
            TabMenuItem::CloseToRight => (
                item.title(lang).to_string(),
                item.icon(),
                ctx.open_idx + 1 < ctx.open_count,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::CloseToRight(ctx.tab_id)),
            ),
            TabMenuItem::CloseToLeft => (
                item.title(lang).to_string(),
                item.icon(),
                ctx.open_idx > 0,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::CloseToLeft(ctx.tab_id)),
            ),
            TabMenuItem::CustomizeMenu => (
                item.title(lang).to_string(),
                item.icon(),
                true,
                false,
                RuntimeMenuAction::Tab(TabNativeAction::CustomizeMenu),
            ),
        };

        out.push(RuntimeMenuEntry::Item(RuntimeMenuItem {
            label,
            icon,
            shortcut: item.shortcut_label(settings),
            enabled,
            checked,
            danger: item.is_danger(),
            action,
            children: Vec::new(),
        }));
    }

    out
}

// ─────────── Контекст страницы от WebView2 ───────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TargetKind {
    Page,
    Image,
    SelectedText,
    Audio,
    Video,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WebViewMenuItemKind {
    Command,
    CheckBox,
    Radio,
    Separator,
    Submenu,
}

#[derive(Clone, Debug)]
pub struct WebViewMenuItem {
    pub name: String,
    pub label: String,
    pub command_id: i32,
    pub kind: WebViewMenuItemKind,
    pub enabled: bool,
    pub checked: bool,
    pub shortcut: String,
    pub children: Vec<WebViewMenuItem>,
}

#[derive(Clone, Debug, Default)]
pub struct ContextMenuTargetInfo {
    pub kind: Option<TargetKind>,
    pub is_editable: bool,
    pub is_main_frame: bool,
    pub page_uri: String,
    pub frame_uri: String,
    pub link_uri: Option<String>,
    pub link_text: Option<String>,
    pub source_uri: Option<String>,
    pub selection_text: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PageContextMenuRequest {
    pub id: u64,
    pub tab_id: u64,
    pub location_px: (i32, i32),
    pub cursor_screen_px: Option<(i32, i32)>,
    pub target: ContextMenuTargetInfo,
    pub webview_items: Vec<WebViewMenuItem>,
}

fn find_wv_item<'a>(items: &'a [WebViewMenuItem], names: &[&str]) -> Option<&'a WebViewMenuItem> {
    items.iter().find(|it| {
        !matches!(it.kind, WebViewMenuItemKind::Separator) && names.iter().any(|&n| it.name == n)
    })
}

fn truncate_selection(text: &str, max_chars: usize) -> String {
    let clean: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut chars = clean.chars();
    for _ in 0..max_chars {
        if let Some(c) = chars.next() {
            out.push(c);
        } else {
            return out;
        }
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn convert_webview_subtree(req_id: u64, items: &[WebViewMenuItem]) -> Vec<RuntimeMenuEntry> {
    let mut out = Vec::new();
    let mut prev_sep = true;
    for it in items {
        match it.kind {
            WebViewMenuItemKind::Separator => {
                if !prev_sep && !out.is_empty() {
                    out.push(RuntimeMenuEntry::Separator);
                    prev_sep = true;
                }
            }
            WebViewMenuItemKind::Submenu => {
                let children = convert_webview_subtree(req_id, &it.children);
                if children.is_empty() {
                    continue;
                }
                let label = it.label.trim();
                if label.is_empty() {
                    continue;
                }
                out.push(RuntimeMenuEntry::Item(RuntimeMenuItem {
                    label: label.to_string(),
                    icon: "",
                    shortcut: String::new(),
                    enabled: it.enabled,
                    checked: false,
                    danger: false,
                    action: RuntimeMenuAction::None,
                    children,
                }));
                prev_sep = false;
            }
            WebViewMenuItemKind::Command | WebViewMenuItemKind::CheckBox | WebViewMenuItemKind::Radio => {
                let label = it.label.trim();
                if label.is_empty() {
                    continue;
                }
                out.push(RuntimeMenuEntry::Item(RuntimeMenuItem {
                    label: label.to_string(),
                    icon: "",
                    shortcut: it.shortcut.clone(),
                    enabled: it.enabled,
                    checked: it.checked,
                    danger: false,
                    action: RuntimeMenuAction::WebViewCommand {
                        req_id,
                        command_id: it.command_id,
                    },
                    children: Vec::new(),
                }));
                prev_sep = false;
            }
        }
    }
    while matches!(out.last(), Some(RuntimeMenuEntry::Separator)) {
        out.pop();
    }
    out
}

/// Собирает итоговый список пунктов контекстного меню для веб-страницы
/// строго в соответствии с включёнными пунктами, порядком и контекстом клика.
pub fn build_page_menu(
    req: &PageContextMenuRequest,
    settings: &Settings,
    tab_url: &str,
    pin_status: PinStatus,
    incognito: bool,
) -> Vec<RuntimeMenuEntry> {
    if settings.page_menu_items.is_empty() {
        return Vec::new();
    }
    let lang = settings.lang;
    let t = &req.target;
    let is_media = matches!(t.kind, Some(TargetKind::Image | TargetKind::Video | TargetKind::Audio));
    let is_image = t.kind == Some(TargetKind::Image);
    let is_video = t.kind == Some(TargetKind::Video);
    let is_audio = t.kind == Some(TargetKind::Audio);
    let has_link = t.link_uri.as_deref().is_some_and(|u| !u.is_empty());
    let has_source = t.source_uri.as_deref().is_some_and(|u| !u.is_empty());
    let selection = t.selection_text.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let is_plain_page = !t.is_editable && !has_link && !is_media && selection.is_none();
    let effective_url = if !tab_url.is_empty() && !browser::is_home(tab_url) {
        tab_url
    } else if !t.page_uri.is_empty() && !browser::is_home(&t.page_uri) {
        t.page_uri.as_str()
    } else {
        ""
    };
    let can_pin_home = !incognito && !effective_url.is_empty() && speed_dial::normalize_url(effective_url).is_ok();

    let mut out = Vec::new();
    let mut prev_group: Option<PageItemGroup> = None;

    let push_entry = |out: &mut Vec<RuntimeMenuEntry>,
                      prev_group: &mut Option<PageItemGroup>,
                      group: PageItemGroup,
                      entry: RuntimeMenuItem| {
        if settings.page_menu_style.show_dividers
            && let Some(pg) = *prev_group
            && pg != group
        {
            out.push(RuntimeMenuEntry::Separator);
        }
        *prev_group = Some(group);
        out.push(RuntimeMenuEntry::Item(entry));
    };

    for &item in &settings.page_menu_items {
        let group = item.group();
        match item {
            PageMenuItem::OpenLinkNewTab => {
                if let Some(url) = t.link_uri.as_deref().filter(|u| !u.is_empty()) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::OpenUrlNewTab {
                                url: url.to_string(),
                                activate: false,
                            }),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::OpenLinkIncognito => {
                if let Some(url) = t.link_uri.as_deref().filter(|u| !u.is_empty()) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::OpenUrlIncognito(
                                url.to_string(),
                            )),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::CopyLink => {
                if let Some(url) = t.link_uri.as_deref().filter(|u| !u.is_empty()) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::CopyText(url.to_string())),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::SaveLinkAs => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["saveLinkAs"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: wv.enabled,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::OpenMediaNewTab => {
                if is_media && let Some(src) = t.source_uri.as_deref().filter(|u| !u.is_empty()) {
                    let label = if is_image {
                        lang.pick("Открыть изображение в новой вкладке", "Open image in new tab")
                    } else if is_video {
                        lang.pick("Открыть видео в новой вкладке", "Open video in new tab")
                    } else if is_audio {
                        lang.pick("Открыть аудио в новой вкладке", "Open audio in new tab")
                    } else {
                        item.title(lang)
                    };
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: label.to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::OpenUrlNewTab {
                                url: src.to_string(),
                                activate: false,
                            }),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::SaveMediaAs => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["saveImageAs", "saveMediaAs"]) {
                    let label = if is_image {
                        lang.pick("Сохранить изображение как…", "Save image as…")
                    } else if is_video {
                        lang.pick("Сохранить видео как…", "Save video as…")
                    } else if is_audio {
                        lang.pick("Сохранить аудио как…", "Save audio as…")
                    } else {
                        item.title(lang)
                    };
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: label.to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: wv.enabled,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::CopyImage => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["copyImage"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: wv.enabled,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::CopyMediaUrl => {
                if is_media && has_source {
                    let src = t.source_uri.as_deref().unwrap_or_default();
                    let label = if is_image {
                        lang.pick("Копировать адрес изображения", "Copy image address")
                    } else if is_video {
                        lang.pick("Копировать адрес видео", "Copy video address")
                    } else if is_audio {
                        lang.pick("Копировать адрес аудио", "Copy audio address")
                    } else {
                        item.title(lang)
                    };
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: label.to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::CopyText(src.to_string())),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::PictureInPicture => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["pictureInPicture"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: wv.enabled,
                            checked: wv.checked,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::LoopMedia => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["loop"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: wv.enabled,
                            checked: wv.checked,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::MuteMedia => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["muteMedia"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: if wv.checked { "\u{E767}" } else { item.icon() },
                            shortcut: String::new(),
                            enabled: wv.enabled,
                            checked: wv.checked,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::Undo
            | PageMenuItem::Redo
            | PageMenuItem::Cut
            | PageMenuItem::Copy
            | PageMenuItem::Paste
            | PageMenuItem::PastePlainText
            | PageMenuItem::SelectAll
            | PageMenuItem::Emoji => {
                let wv_name = match item {
                    PageMenuItem::Undo => "undo",
                    PageMenuItem::Redo => "redo",
                    PageMenuItem::Cut => "cut",
                    PageMenuItem::Copy => "copy",
                    PageMenuItem::Paste => "paste",
                    PageMenuItem::PastePlainText => "pasteAndMatchStyle",
                    PageMenuItem::SelectAll => "selectAll",
                    PageMenuItem::Emoji => "emoji",
                    _ => unreachable!(),
                };
                if let Some(wv) = find_wv_item(&req.webview_items, &[wv_name]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: item.shortcut_label(settings),
                            enabled: wv.enabled,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::SearchSelection => {
                if let Some(sel) = selection {
                    let snippet = truncate_selection(sel, 24);
                    let engine = settings.search.name(lang);
                    let label = match lang {
                        Lang::Ru => format!("Найти «{snippet}» в {engine}"),
                        Lang::En => format!("Search {engine} for \"{snippet}\""),
                    };
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label,
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::SearchSelection(sel.to_string())),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::SpellCheck => {
                for wv in &req.webview_items {
                    if matches!(wv.kind, WebViewMenuItemKind::Separator) {
                        continue;
                    }
                    if wv.name == "spellCheck" || wv.name == "spellcheck" {
                        let children = if wv.kind == WebViewMenuItemKind::Submenu {
                            convert_webview_subtree(req.id, &wv.children)
                        } else {
                            Vec::new()
                        };
                        if wv.kind == WebViewMenuItemKind::Submenu && children.is_empty() {
                            continue;
                        }
                        let label = if wv.label.trim().is_empty() {
                            item.title(lang).to_string()
                        } else {
                            wv.label.trim().to_string()
                        };
                        push_entry(
                            &mut out,
                            &mut prev_group,
                            group,
                            RuntimeMenuItem {
                                label,
                                icon: item.icon(),
                                shortcut: String::new(),
                                enabled: wv.enabled,
                                checked: wv.checked,
                                danger: false,
                                action: if children.is_empty() {
                                    RuntimeMenuAction::WebViewCommand {
                                        req_id: req.id,
                                        command_id: wv.command_id,
                                    }
                                } else {
                                    RuntimeMenuAction::None
                                },
                                children,
                            },
                        );
                    }
                }
            }
            PageMenuItem::Back => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["back"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: item.shortcut_label(settings),
                            enabled: wv.enabled,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::Forward => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["forward"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: item.shortcut_label(settings),
                            enabled: wv.enabled,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::Reload => {
                if find_wv_item(&req.webview_items, &["reload"]).is_some() || is_plain_page {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: item.shortcut_label(settings),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::Reload),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::CopyPageUrl => {
                if is_plain_page && !effective_url.is_empty() {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::CopyText(
                                effective_url.to_string(),
                            )),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::PinToHome => {
                if is_plain_page && can_pin_home {
                    let (label, icon, enabled, checked) = match pin_status {
                        PinStatus::NotPinned => (item.title(lang).to_string(), item.icon(), true, false),
                        PinStatus::PinnedUnlocked => (
                            lang.pick("Открепить с главной", "Unpin from home").to_string(),
                            "\u{E77A}",
                            true,
                            false,
                        ),
                        PinStatus::PinnedLocked => (
                            lang.pick("Закреплено (PIN)", "Pinned (PIN)").to_string(),
                            "\u{E72E}",
                            false,
                            true,
                        ),
                    };
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label,
                            icon,
                            shortcut: String::new(),
                            enabled,
                            checked,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::PinToHome),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::SavePageAs => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["saveAs"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: item.shortcut_label(settings),
                            enabled: wv.enabled,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::Print => {
                if let Some(wv) = find_wv_item(&req.webview_items, &["print"]) {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: item.shortcut_label(settings),
                            enabled: wv.enabled,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::WebViewCommand {
                                req_id: req.id,
                                command_id: wv.command_id,
                            },
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::SiteInfo => {
                if is_plain_page {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: String::new(),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::SiteInfo),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::ViewSource => {
                let already_source_view = page_source::is_view_source_url(tab_url);
                if !already_source_view
                    && (is_plain_page || find_wv_item(&req.webview_items, &["viewSource"]).is_some())
                {
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: item.title(lang).to_string(),
                            icon: item.icon(),
                            shortcut: item.shortcut_label(settings),
                            enabled: true,
                            checked: false,
                            danger: false,
                            action: RuntimeMenuAction::Page(PageNativeAction::ViewSource),
                            children: Vec::new(),
                        },
                    );
                }
            }
            PageMenuItem::Inspect => {
                let (enabled, action) = if let Some(wv) = find_wv_item(&req.webview_items, &["inspectElement"]) {
                    (
                        wv.enabled,
                        RuntimeMenuAction::WebViewCommand {
                            req_id: req.id,
                            command_id: wv.command_id,
                        },
                    )
                } else {
                    (true, RuntimeMenuAction::Page(PageNativeAction::InspectDevTools))
                };
                push_entry(
                    &mut out,
                    &mut prev_group,
                    group,
                    RuntimeMenuItem {
                        label: item.title(lang).to_string(),
                        icon: item.icon(),
                        shortcut: item.shortcut_label(settings),
                        enabled,
                        checked: false,
                        danger: false,
                        action,
                        children: Vec::new(),
                    },
                );
            }
            PageMenuItem::Extensions => {
                for wv in &req.webview_items {
                    if matches!(wv.kind, WebViewMenuItemKind::Separator) || wv.name != "extension" {
                        continue;
                    }
                    let label = wv.label.trim();
                    if label.is_empty() {
                        continue;
                    }
                    let children = if wv.kind == WebViewMenuItemKind::Submenu {
                        convert_webview_subtree(req.id, &wv.children)
                    } else {
                        Vec::new()
                    };
                    if wv.kind == WebViewMenuItemKind::Submenu && children.is_empty() {
                        continue;
                    }
                    push_entry(
                        &mut out,
                        &mut prev_group,
                        group,
                        RuntimeMenuItem {
                            label: label.to_string(),
                            icon: item.icon(),
                            shortcut: wv.shortcut.clone(),
                            enabled: wv.enabled,
                            checked: wv.checked,
                            danger: false,
                            action: if children.is_empty() {
                                RuntimeMenuAction::WebViewCommand {
                                    req_id: req.id,
                                    command_id: wv.command_id,
                                }
                            } else {
                                RuntimeMenuAction::None
                            },
                            children,
                        },
                    );
                }
            }
            PageMenuItem::CustomizeMenu => {
                push_entry(
                    &mut out,
                    &mut prev_group,
                    group,
                    RuntimeMenuItem {
                        label: item.title(lang).to_string(),
                        icon: item.icon(),
                        shortcut: String::new(),
                        enabled: true,
                        checked: false,
                        danger: false,
                        action: RuntimeMenuAction::Page(PageNativeAction::CustomizeMenu),
                        children: Vec::new(),
                    },
                );
            }
        }
    }

    out
}

// ─────────── Кэш настроек для WebView2-коллбэка и управление Deferral ───────────

#[derive(Clone)]
struct HookConfig {
    mode: PageMenuMode,
    items: Vec<PageMenuItem>,
}

impl Default for HookConfig {
    fn default() -> Self {
        Self {
            mode: PageMenuMode::Violet,
            items: PageMenuItem::DEFAULTS.to_vec(),
        }
    }
}

fn hook_config() -> &'static RwLock<HookConfig> {
    static CFG: OnceLock<RwLock<HookConfig>> = OnceLock::new();
    CFG.get_or_init(|| RwLock::new(HookConfig::default()))
}

/// Синхронизирует активные настройки контекстного меню страницы для перехватчика.
pub fn sync_page_menu_hook_config(mode: PageMenuMode, items: &[PageMenuItem]) {
    if let Ok(mut cfg) = hook_config().write() {
        cfg.mode = mode;
        cfg.items.clear();
        cfg.items.extend_from_slice(items);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn current_page_menu_mode() -> PageMenuMode {
    hook_config().read().map(|g| g.mode).unwrap_or_default()
}

#[cfg(not(target_os = "windows"))]
pub fn current_page_menu_items_empty() -> bool {
    hook_config().read().map(|g| g.items.is_empty()).unwrap_or(false)
}

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

/// Убирает мнемонические `&` из заголовков системных пунктов Windows/WebView2 (`&Copy` → `Copy`, `A && B` → `A & B`).
pub fn strip_mnemonic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            if let Some(&next) = chars.peek() {
                if next == '&' {
                    out.push('&');
                    chars.next();
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(target_os = "windows")]
mod backend {
    use super::*;

    struct PendingPageMenu {
        id: u64,
        args: ICoreWebView2ContextMenuRequestedEventArgs,
        deferral: ICoreWebView2Deferral,
    }

    thread_local! {
        static PENDING_PAGE_MENU: RefCell<Option<PendingPageMenu>> = const { RefCell::new(None) };
    }

    pub fn complete_page_menu(req_id: u64, selected_command_id: Option<i32>) {
        let pending = PENDING_PAGE_MENU.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.as_ref().is_some_and(|p| p.id == req_id) {
                slot.take()
            } else {
                None
            }
        });
        if let Some(p) = pending {
            unsafe {
                if let Some(cmd) = selected_command_id {
                    let _ = p.args.SetSelectedCommandId(cmd);
                }
                let _ = p.deferral.Complete();
            }
        }
    }

    pub fn cancel_pending_page_menu() {
        let pending = PENDING_PAGE_MENU.with(|cell| cell.borrow_mut().take());
        if let Some(p) = pending {
            unsafe {
                let _ = p.deferral.Complete();
            }
        }
    }

    fn map_target_kind(k: COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND) -> Option<TargetKind> {
        if k == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_PAGE {
            Some(TargetKind::Page)
        } else if k == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_IMAGE {
            Some(TargetKind::Image)
        } else if k == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_SELECTED_TEXT {
            Some(TargetKind::SelectedText)
        } else if k == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_AUDIO {
            Some(TargetKind::Audio)
        } else if k == COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND_VIDEO {
            Some(TargetKind::Video)
        } else {
            None
        }
    }

    fn map_item_kind(k: COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND) -> WebViewMenuItemKind {
        if k == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_CHECK_BOX {
            WebViewMenuItemKind::CheckBox
        } else if k == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_RADIO {
            WebViewMenuItemKind::Radio
        } else if k == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR {
            WebViewMenuItemKind::Separator
        } else if k == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SUBMENU {
            WebViewMenuItemKind::Submenu
        } else if k == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND {
            WebViewMenuItemKind::Command
        } else {
            WebViewMenuItemKind::Command
        }
    }

    unsafe fn read_pwstr_field(f: impl FnOnce(*mut PWSTR) -> windows_core::Result<()>) -> String {
        let mut pw = PWSTR::null();
        if f(&mut pw).is_ok() {
            take_pwstr(pw)
        } else {
            String::new()
        }
    }

    unsafe fn read_webview_menu_collection(col: &ICoreWebView2ContextMenuItemCollection, depth: u8) -> Vec<WebViewMenuItem> {
        let mut count = 0u32;
        if unsafe { col.Count(&mut count) }.is_err() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(item) = (unsafe { col.GetValueAtIndex(i) }) else {
                continue;
            };
            if let Some(parsed) = unsafe { read_webview_menu_item(&item, depth) } {
                out.push(parsed);
            }
        }
        out
    }

    unsafe fn read_webview_menu_item(item: &ICoreWebView2ContextMenuItem, depth: u8) -> Option<WebViewMenuItem> {
        let mut raw_kind = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
        unsafe { item.Kind(&mut raw_kind) }.ok()?;
        let kind = map_item_kind(raw_kind);
        let name = unsafe { read_pwstr_field(|p| item.Name(p)) };
        let raw_label = unsafe { read_pwstr_field(|p| item.Label(p)) };
        let label = strip_mnemonic(&raw_label);
        let mut command_id = -1i32;
        let _ = unsafe { item.CommandId(&mut command_id) };
        let mut enabled_b = windows_core::BOOL(1);
        let _ = unsafe { item.IsEnabled(&mut enabled_b) };
        let mut checked_b = windows_core::BOOL(0);
        let _ = unsafe { item.IsChecked(&mut checked_b) };
        let shortcut = unsafe { read_pwstr_field(|p| item.ShortcutKeyDescription(p)) };
        let children = if kind == WebViewMenuItemKind::Submenu && depth < 2 {
            unsafe { item.Children() }
                .map(|c| unsafe { read_webview_menu_collection(&c, depth + 1) })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Some(WebViewMenuItem {
            name,
            label,
            command_id,
            kind,
            enabled: enabled_b.as_bool(),
            checked: checked_b.as_bool(),
            shortcut,
            children,
        })
    }

    unsafe fn filter_system_webview_menu(col: &ICoreWebView2ContextMenuItemCollection, enabled: &[PageMenuItem]) {
        let mut count = 0u32;
        if unsafe { col.Count(&mut count) }.is_err() || count == 0 {
            return;
        }
        for idx in (0..count).rev() {
            let Ok(item) = (unsafe { col.GetValueAtIndex(idx) }) else {
                continue;
            };
            let mut raw_kind = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
            if unsafe { item.Kind(&mut raw_kind) }.is_err() {
                continue;
            }
            if raw_kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR {
                continue;
            }
            let name = unsafe { read_pwstr_field(|p| item.Name(p)) };
            let keep = match PageMenuItem::from_webview_name(&name) {
                Some(mapped) => enabled.contains(&mapped),
                None => true,
            };
            if !keep {
                let _ = unsafe { col.RemoveValueAtIndex(idx) };
            }
        }
        let mut count = 0u32;
        if unsafe { col.Count(&mut count) }.is_err() || count == 0 {
            return;
        }
        let mut prev_was_sep = true;
        let mut idx = 0u32;
        while idx < count {
            let is_sep = unsafe { col.GetValueAtIndex(idx) }
                .ok()
                .and_then(|it| {
                    let mut k = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
                    unsafe { it.Kind(&mut k) }.ok().map(|_| k == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR)
                })
                .unwrap_or(false);
            if is_sep && prev_was_sep {
                let _ = unsafe { col.RemoveValueAtIndex(idx) };
                count = count.saturating_sub(1);
            } else {
                prev_was_sep = is_sep;
                idx += 1;
            }
        }
        while count > 0 {
            let is_sep = unsafe { col.GetValueAtIndex(count - 1) }
                .ok()
                .and_then(|it| {
                    let mut k = COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND::default();
                    unsafe { it.Kind(&mut k) }.ok().map(|_| k == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR)
                })
                .unwrap_or(false);
            if is_sep {
                let _ = unsafe { col.RemoveValueAtIndex(count - 1) };
                count -= 1;
            } else {
                break;
            }
        }
    }

    pub fn hook_context_menu_requested<F>(webview: &WebView, tab_id: u64, on_request: F)
    where
        F: Fn(PageContextMenuRequest) + 'static,
    {
        let Ok(wv11) = webview.webview().cast::<ICoreWebView2_11>() else {
            return;
        };
        let handler = ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let cfg = hook_config().read().map(|g| g.clone()).unwrap_or_default();

            unsafe {
                if cfg.mode == PageMenuMode::System {
                    if cfg.items.is_empty() {
                        let _ = args.SetHandled(true);
                        return Ok(());
                    }
                    if let Ok(items) = args.MenuItems() {
                        filter_system_webview_menu(&items, &cfg.items);
                        let mut remaining = 0u32;
                        if items.Count(&mut remaining).is_ok() && remaining == 0 {
                            let _ = args.SetHandled(true);
                        }
                    }
                    return Ok(());
                }

                if cfg.items.is_empty() {
                    let _ = args.SetHandled(true);
                    return Ok(());
                }

                let mut target_info = ContextMenuTargetInfo::default();
                if let Ok(target) = args.ContextMenuTarget() {
                    let mut raw_kind = COREWEBVIEW2_CONTEXT_MENU_TARGET_KIND::default();
                    if target.Kind(&mut raw_kind).is_ok() {
                        target_info.kind = map_target_kind(raw_kind);
                    }
                    let mut b = windows_core::BOOL(0);
                    if target.IsEditable(&mut b).is_ok() {
                        target_info.is_editable = b.as_bool();
                    }
                    if target.IsRequestedForMainFrame(&mut b).is_ok() {
                        target_info.is_main_frame = b.as_bool();
                    }
                    target_info.page_uri = read_pwstr_field(|p| target.PageUri(p));
                    target_info.frame_uri = read_pwstr_field(|p| target.FrameUri(p));
                    let mut has = windows_core::BOOL(0);
                    if target.HasLinkUri(&mut has).is_ok() && has.as_bool() {
                        let u = read_pwstr_field(|p| target.LinkUri(p));
                        if !u.is_empty() {
                            target_info.link_uri = Some(u);
                        }
                    }
                    if target.HasLinkText(&mut has).is_ok() && has.as_bool() {
                        let u = read_pwstr_field(|p| target.LinkText(p));
                        if !u.is_empty() {
                            target_info.link_text = Some(u);
                        }
                    }
                    if target.HasSourceUri(&mut has).is_ok() && has.as_bool() {
                        let u = read_pwstr_field(|p| target.SourceUri(p));
                        if !u.is_empty() {
                            target_info.source_uri = Some(u);
                        }
                    }
                    if target.HasSelection(&mut has).is_ok() && has.as_bool() {
                        let u = read_pwstr_field(|p| target.SelectionText(p));
                        if !u.is_empty() {
                            target_info.selection_text = Some(u);
                        }
                    }
                }

                let webview_items = args
                    .MenuItems()
                    .map(|c| read_webview_menu_collection(&c, 0))
                    .unwrap_or_default();

                let mut loc = POINT::default();
                let _ = args.Location(&mut loc);
                let mut cur = POINT::default();
                let cursor_screen_px = GetCursorPos(&mut cur).is_ok().then_some((cur.x, cur.y));

                let _ = args.SetHandled(true);
                if let Ok(deferral) = args.GetDeferral() {
                    cancel_pending_page_menu();
                    let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
                    PENDING_PAGE_MENU.with(|cell| {
                        *cell.borrow_mut() = Some(PendingPageMenu {
                            id,
                            args: args.clone(),
                            deferral,
                        });
                    });
                    on_request(PageContextMenuRequest {
                        id,
                        tab_id,
                        location_px: (loc.x, loc.y),
                        cursor_screen_px,
                        target: target_info,
                        webview_items,
                    });
                }
            }
            Ok(())
        }));

        let mut token = 0i64;
        unsafe {
            let _ = wv11.add_ContextMenuRequested(&handler, &mut token);
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod backend {
    use super::*;

    pub const MAC_CMD_BACK: i32 = -101;
    pub const MAC_CMD_FORWARD: i32 = -102;
    pub const MAC_CMD_RELOAD: i32 = -103;
    pub const MAC_CMD_PRINT: i32 = -104;
    pub const MAC_CMD_COPY: i32 = -105;
    pub const MAC_CMD_CUT: i32 = -106;
    pub const MAC_CMD_PASTE: i32 = -107;
    pub const MAC_CMD_SELECT_ALL: i32 = -108;
    pub const MAC_CMD_UNDO: i32 = -109;
    pub const MAC_CMD_REDO: i32 = -110;
    pub const MAC_CMD_SAVE_LINK: i32 = -111;
    pub const MAC_CMD_SAVE_MEDIA: i32 = -112;

    pub fn complete_page_menu(_req_id: u64, _selected_command_id: Option<i32>) {}
    pub fn cancel_pending_page_menu() {}

    pub fn hook_context_menu_requested<F>(_webview: &WebView, _tab_id: u64, _on_request: F)
    where
        F: Fn(PageContextMenuRequest) + 'static,
    {
        // На macOS ПКМ внутри страницы перехватывается через JS-мост и IPC.
    }

    /// Строит `PageContextMenuRequest` из IPC-снимка `WKWebView` на macOS.
    pub fn build_mac_page_request(
        tab_id: u64,
        loc_px: (i32, i32),
        target: ContextMenuTargetInfo,
        can_back: bool,
        can_fwd: bool,
    ) -> PageContextMenuRequest {
        let cmd = |name: &str, id: i32, enabled: bool| WebViewMenuItem {
            name: name.to_string(),
            label: String::new(),
            command_id: id,
            kind: WebViewMenuItemKind::Command,
            enabled,
            checked: false,
            shortcut: String::new(),
            children: Vec::new(),
        };
        let mut items = vec![
            cmd("back", MAC_CMD_BACK, can_back),
            cmd("forward", MAC_CMD_FORWARD, can_fwd),
            cmd("reload", MAC_CMD_RELOAD, true),
            cmd("print", MAC_CMD_PRINT, true),
            cmd("selectAll", MAC_CMD_SELECT_ALL, true),
        ];
        if target.link_uri.is_some() {
            items.push(cmd("saveLinkAs", MAC_CMD_SAVE_LINK, true));
        }
        if target.source_uri.is_some() {
            items.push(cmd("saveImageAs", MAC_CMD_SAVE_MEDIA, true));
        }
        if target.selection_text.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            items.push(cmd("copy", MAC_CMD_COPY, true));
        }
        if target.is_editable {
            items.push(cmd("undo", MAC_CMD_UNDO, true));
            items.push(cmd("redo", MAC_CMD_REDO, true));
            items.push(cmd("cut", MAC_CMD_CUT, true));
            items.push(cmd("copy", MAC_CMD_COPY, true));
            items.push(cmd("paste", MAC_CMD_PASTE, true));
        }
        let id = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
        PageContextMenuRequest {
            id,
            tab_id,
            location_px: loc_px,
            cursor_screen_px: None,
            target,
            webview_items: items,
        }
    }
}

#[cfg(target_os = "windows")]
pub use backend::hook_context_menu_requested;
pub use backend::{cancel_pending_page_menu, complete_page_menu};
#[cfg(not(target_os = "windows"))]
pub use backend::{
    MAC_CMD_BACK, MAC_CMD_COPY, MAC_CMD_CUT, MAC_CMD_FORWARD, MAC_CMD_PASTE, MAC_CMD_PRINT,
    MAC_CMD_REDO, MAC_CMD_RELOAD, MAC_CMD_SAVE_LINK, MAC_CMD_SAVE_MEDIA, MAC_CMD_SELECT_ALL,
    MAC_CMD_UNDO, build_mac_page_request,
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn page_and_tab_items_have_unique_keys_indices_and_valid_defaults() {
        let mut page_keys = HashSet::new();
        for (i, &item) in PageMenuItem::ALL.iter().enumerate() {
            assert_eq!(item.index(), i, "PageMenuItem::{item:?} index mismatch");
            assert_eq!(PageMenuItem::from_index(i), Some(item));
            assert!(page_keys.insert(item.key()), "duplicate PageMenuItem key {}", item.key());
            assert_eq!(PageMenuItem::from_key(item.key()), Some(item));
            assert!(!item.icon().is_empty(), "empty icon for PageMenuItem::{item:?}");
            for lang in Lang::ALL {
                assert!(!item.title(lang).trim().is_empty(), "empty title for PageMenuItem::{item:?} ({lang:?})");
            }
        }
        assert_eq!(PageMenuItem::ALL.len(), PageMenuItem::COUNT);
        let mut page_def = HashSet::new();
        for &d in PageMenuItem::DEFAULTS {
            assert!(page_def.insert(d), "duplicate PageMenuItem default {d:?}");
        }

        let mut tab_keys = HashSet::new();
        for (i, &item) in TabMenuItem::ALL.iter().enumerate() {
            assert_eq!(item.index(), i, "TabMenuItem::{item:?} index mismatch");
            assert_eq!(TabMenuItem::from_index(i), Some(item));
            assert!(tab_keys.insert(item.key()), "duplicate TabMenuItem key {}", item.key());
            assert_eq!(TabMenuItem::from_key(item.key()), Some(item));
            assert!(!item.icon().is_empty(), "empty icon for TabMenuItem::{item:?}");
            for lang in Lang::ALL {
                assert!(!item.title(lang).trim().is_empty(), "empty title for TabMenuItem::{item:?} ({lang:?})");
            }
        }
        assert_eq!(TabMenuItem::ALL.len(), TabMenuItem::COUNT);
        let mut tab_def = HashSet::new();
        for &d in TabMenuItem::DEFAULTS {
            assert!(tab_def.insert(d), "duplicate TabMenuItem default {d:?}");
        }
    }

    #[test]
    fn parse_and_format_item_lists_roundtrip_and_deduplicate() {
        let custom_page = vec![PageMenuItem::Inspect, PageMenuItem::Reload, PageMenuItem::Copy];
        let text = format_page_menu_items(&custom_page);
        assert_eq!(parse_page_menu_items(&text), custom_page);
        assert_eq!(parse_page_menu_items("copy, unknown, copy, reload"), vec![PageMenuItem::Copy, PageMenuItem::Reload]);
        assert!(parse_page_menu_items("none").is_empty());
        assert_eq!(format_page_menu_items(&[]), "none");

        let custom_tab = vec![TabMenuItem::CloseTab, TabMenuItem::Duplicate, TabMenuItem::MoveLeft];
        let text = format_tab_menu_items(&custom_tab);
        assert_eq!(parse_tab_menu_items(&text), custom_tab);
        assert_eq!(
            parse_tab_menu_items("duplicate; bad_key; duplicate; close_tab"),
            vec![TabMenuItem::Duplicate, TabMenuItem::CloseTab]
        );
        assert!(parse_tab_menu_items("none").is_empty());
        assert_eq!(format_tab_menu_items(&[]), "none");
    }

    #[test]
    fn strip_mnemonic_removes_accelerators_and_keeps_escaped_ampersands() {
        assert_eq!(strip_mnemonic("&Copy"), "Copy");
        assert_eq!(strip_mnemonic("Save &as…"), "Save as…");
        assert_eq!(strip_mnemonic("Find && &Replace"), "Find & Replace");
        assert_eq!(strip_mnemonic("Plain"), "Plain");
    }

    #[test]
    fn build_tab_menu_respects_order_enabled_state_and_dividers() {
        let mut s = Settings::default();
        s.tab_menu_items = vec![TabMenuItem::Duplicate, TabMenuItem::CloseTab, TabMenuItem::MoveLeft];
        s.tab_menu_style.show_dividers = true;

        let ctx = TabMenuCtx {
            tab_id: 7,
            url: "https://example.com",
            is_home: false,
            is_loading: false,
            is_muted: false,
            is_audible: false,
            tab_volume: 100,
            has_origin: true,
            can_pin_home: true,
            pin_status: PinStatus::NotPinned,
            open_idx: 0,
            open_count: 2,
            has_closed_tabs: false,
        };
        let entries = build_tab_menu(&ctx, &s);
        // 3 разных группы → 2 разделителя между ними
        assert_eq!(entries.len(), 5);
        assert!(matches!(entries[1], RuntimeMenuEntry::Separator));
        assert!(matches!(entries[3], RuntimeMenuEntry::Separator));
        let RuntimeMenuEntry::Item(first) = &entries[0] else { panic!("expected item") };
        assert_eq!(first.action, RuntimeMenuAction::Tab(TabNativeAction::Duplicate(7)));
        let RuntimeMenuEntry::Item(last) = &entries[4] else { panic!("expected item") };
        assert!(!last.enabled, "MoveLeft must be disabled for leftmost tab");

        s.tab_menu_style.show_dividers = false;
        assert_eq!(build_tab_menu(&ctx, &s).len(), 3);

        s.tab_menu_enabled = false;
        assert!(build_tab_menu(&ctx, &s).is_empty());
    }

    #[test]
    fn build_page_menu_filters_by_target_and_preserves_custom_order() {
        let mut s = Settings::default();
        s.page_menu_items = vec![
            PageMenuItem::CopyLink,
            PageMenuItem::OpenLinkNewTab,
            PageMenuItem::SearchSelection,
            PageMenuItem::Inspect,
            PageMenuItem::CustomizeMenu,
        ];
        s.page_menu_style.show_dividers = true;

        let req = PageContextMenuRequest {
            id: 42,
            tab_id: 1,
            location_px: (100, 100),
            cursor_screen_px: Some((100, 180)),
            target: ContextMenuTargetInfo {
                kind: Some(TargetKind::Page),
                link_uri: Some("https://rust-lang.org".into()),
                selection_text: Some("hello   world".into()),
                ..Default::default()
            },
            webview_items: vec![WebViewMenuItem {
                name: "inspectElement".into(),
                label: "&Inspect".into(),
                command_id: 5001,
                kind: WebViewMenuItemKind::Command,
                enabled: true,
                checked: false,
                shortcut: String::new(),
                children: Vec::new(),
            }],
        };
        let entries = build_page_menu(&req, &s, "https://example.com", PinStatus::NotPinned, false);
        let actions: Vec<RuntimeMenuAction> = entries
            .iter()
            .filter_map(|e| match e {
                RuntimeMenuEntry::Item(it) => Some(it.action.clone()),
                RuntimeMenuEntry::Volume(_) | RuntimeMenuEntry::Separator => None,
            })
            .collect();
        assert_eq!(
            actions,
            vec![
                RuntimeMenuAction::Page(PageNativeAction::CopyText("https://rust-lang.org".into())),
                RuntimeMenuAction::Page(PageNativeAction::OpenUrlNewTab {
                    url: "https://rust-lang.org".into(),
                    activate: false,
                }),
                RuntimeMenuAction::Page(PageNativeAction::SearchSelection("hello   world".into())),
                RuntimeMenuAction::WebViewCommand { req_id: 42, command_id: 5001 },
                RuntimeMenuAction::Page(PageNativeAction::CustomizeMenu),
            ]
        );
    }

    #[test]
    fn pin_to_home_toggles_label_and_respects_pin_lock() {
        let mut s = Settings::default();
        s.tab_menu_items = vec![TabMenuItem::PinToHome];
        s.page_menu_items = vec![PageMenuItem::PinToHome];

        let mut tab_ctx = TabMenuCtx {
            tab_id: 1,
            url: "https://example.com/",
            is_home: false,
            is_loading: false,
            is_muted: false,
            is_audible: false,
            tab_volume: 100,
            has_origin: true,
            can_pin_home: true,
            pin_status: PinStatus::NotPinned,
            open_idx: 0,
            open_count: 1,
            has_closed_tabs: false,
        };
        let RuntimeMenuEntry::Item(tab_unpinned) = &build_tab_menu(&tab_ctx, &s)[0] else {
            panic!("expected item");
        };
        assert!(tab_unpinned.enabled);
        assert_eq!(tab_unpinned.label, "Закрепить на главной");

        tab_ctx.pin_status = PinStatus::PinnedUnlocked;
        let RuntimeMenuEntry::Item(tab_pinned) = &build_tab_menu(&tab_ctx, &s)[0] else {
            panic!("expected item");
        };
        assert!(tab_pinned.enabled, "unlocked pinned item should be clickable to unpin");
        assert!(!tab_pinned.checked);
        assert_eq!(tab_pinned.label, "Открепить с главной");

        tab_ctx.pin_status = PinStatus::PinnedLocked;
        let RuntimeMenuEntry::Item(tab_locked) = &build_tab_menu(&tab_ctx, &s)[0] else {
            panic!("expected item");
        };
        assert!(!tab_locked.enabled);
        assert!(tab_locked.checked);
        assert_eq!(tab_locked.label, "Закреплено (PIN)");

        let page_req = PageContextMenuRequest {
            id: 10,
            tab_id: 1,
            location_px: (50, 50),
            cursor_screen_px: None,
            target: ContextMenuTargetInfo {
                kind: Some(TargetKind::Page),
                page_uri: "https://example.com/".into(),
                ..Default::default()
            },
            webview_items: Vec::new(),
        };
        let RuntimeMenuEntry::Item(page_unpinned) =
            &build_page_menu(&page_req, &s, "https://example.com/", PinStatus::NotPinned, false)[0]
        else {
            panic!("expected item");
        };
        assert!(page_unpinned.enabled);
        assert_eq!(page_unpinned.label, "Закрепить на главной");

        let RuntimeMenuEntry::Item(page_pinned) =
            &build_page_menu(&page_req, &s, "https://example.com/", PinStatus::PinnedUnlocked, false)[0]
        else {
            panic!("expected item");
        };
        assert!(page_pinned.enabled);
        assert_eq!(page_pinned.label, "Открепить с главной");

        let RuntimeMenuEntry::Item(page_locked) =
            &build_page_menu(&page_req, &s, "https://example.com/", PinStatus::PinnedLocked, false)[0]
        else {
            panic!("expected item");
        };
        assert!(!page_locked.enabled);
        assert!(page_locked.checked);

        // В инкогнито пункт «Закрепить на главной» скрыт, чтобы не сохранять приватные адреса
        assert!(build_page_menu(&page_req, &s, "https://example.com/", PinStatus::NotPinned, true).is_empty());
    }

    #[test]
    fn view_source_and_inspect_use_dynamic_shortcuts_and_fallbacks() {
        let mut s = Settings::default();
        s.page_menu_items = vec![PageMenuItem::ViewSource, PageMenuItem::Inspect];
        s.page_menu_style.show_dividers = false;

        let req = PageContextMenuRequest {
            id: 77,
            tab_id: 2,
            location_px: (40, 40),
            cursor_screen_px: None,
            target: ContextMenuTargetInfo {
                kind: Some(TargetKind::Page),
                page_uri: "https://example.com/".into(),
                ..Default::default()
            },
            webview_items: Vec::new(),
        };

        let entries = build_page_menu(&req, &s, "https://example.com/", PinStatus::NotPinned, false);
        assert_eq!(entries.len(), 2);
        let RuntimeMenuEntry::Item(vs) = &entries[0] else { panic!("expected ViewSource") };
        assert_eq!(vs.action, RuntimeMenuAction::Page(PageNativeAction::ViewSource));
        assert_eq!(vs.shortcut, format!("{} + U", crate::hotkeys::primary_mod_label()));
        let RuntimeMenuEntry::Item(insp) = &entries[1] else { panic!("expected Inspect") };
        assert_eq!(insp.action, RuntimeMenuAction::Page(PageNativeAction::InspectDevTools));
        assert_eq!(insp.shortcut, "F12");

        // На самой вкладке view-source: пункт «Код страницы» скрывается, а «Просмотреть код» остаётся
        let entries_on_vs = build_page_menu(&req, &s, "view-source:https://example.com/", PinStatus::NotPinned, false);
        assert_eq!(entries_on_vs.len(), 1);
        let RuntimeMenuEntry::Item(only_insp) = &entries_on_vs[0] else { panic!("expected Inspect") };
        assert_eq!(only_insp.action, RuntimeMenuAction::Page(PageNativeAction::InspectDevTools));
    }

    #[test]
    fn incognito_menu_items_emit_incognito_actions() {
        let mut s = Settings::default();
        s.page_menu_items = vec![PageMenuItem::OpenLinkIncognito];
        s.tab_menu_items = vec![TabMenuItem::OpenInIncognito];

        let req = PageContextMenuRequest {
            id: 99,
            tab_id: 3,
            location_px: (20, 20),
            cursor_screen_px: None,
            target: ContextMenuTargetInfo {
                kind: Some(TargetKind::Page),
                link_uri: Some("https://example.org/private".into()),
                ..Default::default()
            },
            webview_items: Vec::new(),
        };
        let page_entries = build_page_menu(&req, &s, "https://example.org/", PinStatus::NotPinned, false);
        assert_eq!(page_entries.len(), 1);
        let RuntimeMenuEntry::Item(page_it) = &page_entries[0] else { panic!("expected item") };
        assert_eq!(
            page_it.action,
            RuntimeMenuAction::Page(PageNativeAction::OpenUrlIncognito("https://example.org/private".into()))
        );

        let tab_ctx = TabMenuCtx {
            tab_id: 3,
            url: "https://example.org/",
            is_home: false,
            is_loading: false,
            is_muted: false,
            is_audible: false,
            tab_volume: 100,
            has_origin: true,
            can_pin_home: false,
            pin_status: PinStatus::NotPinned,
            open_idx: 0,
            open_count: 1,
            has_closed_tabs: false,
        };
        let tab_entries = build_tab_menu(&tab_ctx, &s);
        assert_eq!(tab_entries.len(), 1);
        let RuntimeMenuEntry::Item(tab_it) = &tab_entries[0] else { panic!("expected item") };
        assert_eq!(tab_it.action, RuntimeMenuAction::Tab(TabNativeAction::OpenInIncognito(3)));
    }

    #[test]
    fn sound_booster_tab_menu_item_respects_setting_and_shows_volume() {
        let mut s = Settings::default();
        s.tab_menu_items = vec![TabMenuItem::ToggleMute];

        let ctx = TabMenuCtx {
            tab_id: 5,
            url: "https://youtube.com/watch?v=1",
            is_home: false,
            is_loading: false,
            is_muted: false,
            is_audible: true,
            tab_volume: 250,
            has_origin: true,
            can_pin_home: true,
            pin_status: PinStatus::NotPinned,
            open_idx: 0,
            open_count: 1,
            has_closed_tabs: false,
        };
        let entries = build_tab_menu(&ctx, &s);
        assert_eq!(entries.len(), 1);
        let RuntimeMenuEntry::Volume(row) = &entries[0] else {
            panic!("expected unified Volume row when sound_booster is enabled");
        };
        assert_eq!(row.tab_id, 5);
        assert_eq!(row.volume, 250);
        assert!(row.audible);
        assert!(!row.site_muted);

        // При выключении «Усилителя звука» поле превращается в классический пункт выключения звука сайта
        s.sound_booster = false;
        let off_entries = build_tab_menu(&ctx, &s);
        assert_eq!(off_entries.len(), 1);
        let RuntimeMenuEntry::Item(item) = &off_entries[0] else {
            panic!("expected classic ToggleMute item when sound_booster is disabled");
        };
        assert_eq!(item.action, RuntimeMenuAction::Tab(TabNativeAction::ToggleMute(5)));
    }
}
