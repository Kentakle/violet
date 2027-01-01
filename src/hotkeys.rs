//! Горячие клавиши — единая таблица и настраиваемые привязки.
//! По ней работают: окно (winit), страница (WebView2, когда фокус внутри сайта),
//! боковой переключатель/подсказки меню и раздел «Горячие клавиши» в параметрах
//! (автоматически разбивается на подразделы по `Action::group`).
//!
//! Клавиши привязаны к физическому положению, поэтому работают в любой раскладке
//! (Ctrl+T = Ctrl+Е, Ctrl+, = Ctrl+Б).

use std::sync::RwLock;
use std::sync::atomic::{AtomicU32, Ordering};

use winit::keyboard::KeyCode;

use crate::i18n::Lang;

/// Максимум сочетаний на одно действие (основное + дополнительное, как `Ctrl + R` и `F5`).
pub const MAX_BINDINGS_PER_ACTION: usize = 2;

/// Подраздел в разделе «Горячие клавиши» окна параметров.
/// Каждое действие `Action` обязано указать свою группу в `Action::group`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActionGroup {
    Tabs,
    Navigation,
    Windows,
    Developer,
}

impl ActionGroup {
    /// Порядок подразделов: от основных ежедневных действий к вспомогательным
    pub const ALL: [ActionGroup; 4] = [
        ActionGroup::Tabs,
        ActionGroup::Navigation,
        ActionGroup::Windows,
        ActionGroup::Developer,
    ];

    pub fn title(self, lang: Lang) -> &'static str {
        match self {
            ActionGroup::Tabs => lang.pick("Вкладки", "Tabs"),
            ActionGroup::Navigation => lang.pick("Навигация", "Navigation"),
            ActionGroup::Windows => lang.pick("Окна и меню", "Windows & menus"),
            ActionGroup::Developer => lang.pick("Разработчик", "Developer"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action {
    NewTab,
    NewIncognito,
    CloseTab,
    ReopenTab,
    NextTab,
    PrevTab,
    FocusAddress,
    Reload,
    Back,
    Forward,
    Settings,
    History,
    Downloads,
    Extensions,
    Passwords,
    Cookies,
    DevTools,
    InspectElement,
    DevToolsConsole,
    ViewSource,
}

impl Action {
    pub const COUNT: usize = 20;

    /// Порядок и подписи для списка в параметрах (внутри своей группы `Action::group`)
    pub const ALL: [Action; Self::COUNT] = [
        Action::NewTab,
        Action::NewIncognito,
        Action::CloseTab,
        Action::ReopenTab,
        Action::NextTab,
        Action::PrevTab,
        Action::FocusAddress,
        Action::Reload,
        Action::Back,
        Action::Forward,
        Action::Settings,
        Action::History,
        Action::Downloads,
        Action::Extensions,
        Action::Passwords,
        Action::Cookies,
        Action::DevTools,
        Action::InspectElement,
        Action::DevToolsConsole,
        Action::ViewSource,
    ];

    pub const fn index(self) -> usize {
        match self {
            Action::NewTab => 0,
            Action::NewIncognito => 1,
            Action::CloseTab => 2,
            Action::ReopenTab => 3,
            Action::NextTab => 4,
            Action::PrevTab => 5,
            Action::FocusAddress => 6,
            Action::Reload => 7,
            Action::Back => 8,
            Action::Forward => 9,
            Action::Settings => 10,
            Action::History => 11,
            Action::Downloads => 12,
            Action::Extensions => 13,
            Action::Passwords => 14,
            Action::Cookies => 15,
            Action::DevTools => 16,
            Action::InspectElement => 17,
            Action::DevToolsConsole => 18,
            Action::ViewSource => 19,
        }
    }

    pub const fn ini_key(self) -> &'static str {
        match self {
            Action::NewTab => "new_tab",
            Action::NewIncognito => "new_incognito",
            Action::CloseTab => "close_tab",
            Action::ReopenTab => "reopen_tab",
            Action::NextTab => "next_tab",
            Action::PrevTab => "prev_tab",
            Action::FocusAddress => "focus_address",
            Action::Reload => "reload",
            Action::Back => "back",
            Action::Forward => "forward",
            Action::Settings => "settings",
            Action::History => "history",
            Action::Downloads => "downloads",
            Action::Extensions => "extensions",
            Action::Passwords => "passwords",
            Action::Cookies => "cookies",
            Action::DevTools => "devtools",
            Action::InspectElement => "inspect_element",
            Action::DevToolsConsole => "devtools_console",
            Action::ViewSource => "view_source",
        }
    }

    pub fn from_ini_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.ini_key() == key)
    }

    pub fn group(self) -> ActionGroup {
        match self {
            Action::NewTab | Action::CloseTab | Action::ReopenTab | Action::NextTab | Action::PrevTab => {
                ActionGroup::Tabs
            }
            Action::FocusAddress | Action::Reload | Action::Back | Action::Forward => ActionGroup::Navigation,
            Action::NewIncognito
            | Action::Settings
            | Action::History
            | Action::Downloads
            | Action::Extensions
            | Action::Passwords
            | Action::Cookies => ActionGroup::Windows,
            Action::DevTools | Action::InspectElement | Action::DevToolsConsole | Action::ViewSource => {
                ActionGroup::Developer
            }
        }
    }

    pub fn title(self, lang: Lang) -> &'static str {
        match self {
            Action::NewTab => lang.pick("Новая вкладка", "New tab"),
            Action::NewIncognito => lang.pick("Новое окно инкогнито", "New incognito window"),
            Action::CloseTab => lang.pick("Закрыть вкладку", "Close tab"),
            Action::ReopenTab => lang.pick("Вернуть закрытую вкладку", "Reopen closed tab"),
            Action::NextTab => lang.pick("Следующая вкладка", "Next tab"),
            Action::PrevTab => lang.pick("Предыдущая вкладка", "Previous tab"),
            Action::FocusAddress => lang.pick("Адресная строка", "Address bar"),
            Action::Reload => lang.pick("Обновить страницу", "Reload page"),
            Action::Back => lang.pick("Назад", "Back"),
            Action::Forward => lang.pick("Вперёд", "Forward"),
            Action::Settings => lang.pick("Параметры", "Settings"),
            Action::History => lang.pick("История", "History"),
            Action::Downloads => lang.pick("Загрузки", "Downloads"),
            Action::Extensions => lang.pick("Расширения", "Extensions"),
            Action::Passwords => lang.pick("Менеджер паролей", "Password manager"),
            Action::Cookies => lang.pick("Менеджер cookie", "Cookie manager"),
            Action::DevTools => lang.pick("Инструменты разработчика", "Developer tools"),
            Action::InspectElement => lang.pick("Инспектор элементов", "Inspect element"),
            Action::DevToolsConsole => lang.pick("Консоль разработчика", "Developer console"),
            Action::ViewSource => lang.pick("Код страницы", "View page source"),
        }
    }

    /// Можно ли повторять при удержании клавиши
    pub fn repeats(self) -> bool {
        !matches!(
            self,
            Action::Settings
                | Action::History
                | Action::Downloads
                | Action::Extensions
                | Action::Passwords
                | Action::Cookies
                | Action::NewTab
                | Action::NewIncognito
                | Action::ReopenTab
                | Action::DevTools
                | Action::InspectElement
                | Action::DevToolsConsole
                | Action::ViewSource
        )
    }

    /// Сочетания по умолчанию для данного действия
    pub const fn default_combos(self) -> &'static [KeyCombo] {
        match self {
            Action::NewTab => const { &[KeyCombo::new(true, false, false, KeyCode::KeyT)] },
            Action::NewIncognito => const { &[KeyCombo::new(true, true, false, KeyCode::KeyN)] },
            Action::CloseTab => const { &[KeyCombo::new(true, false, false, KeyCode::KeyW)] },
            Action::ReopenTab => const { &[KeyCombo::new(true, true, false, KeyCode::KeyT)] },
            Action::NextTab => const { &[KeyCombo::new(true, false, false, KeyCode::Tab)] },
            Action::PrevTab => const { &[KeyCombo::new(true, true, false, KeyCode::Tab)] },
            Action::FocusAddress => const { &[KeyCombo::new(true, false, false, KeyCode::KeyL)] },
            Action::Reload => const {
                &[
                    KeyCombo::new(true, false, false, KeyCode::KeyR),
                    KeyCombo::new(false, false, false, KeyCode::F5),
                ]
            },
            Action::Back => const { &[KeyCombo::new(false, false, true, KeyCode::ArrowLeft)] },
            Action::Forward => const { &[KeyCombo::new(false, false, true, KeyCode::ArrowRight)] },
            Action::Settings => const { &[KeyCombo::new(true, false, false, KeyCode::Comma)] },
            Action::History => const { &[KeyCombo::new(true, false, false, KeyCode::KeyH)] },
            Action::Downloads => const { &[KeyCombo::new(true, false, false, KeyCode::KeyJ)] },
            Action::Extensions => const { &[KeyCombo::new(true, false, false, KeyCode::Period)] },
            Action::Passwords => const { &[KeyCombo::new(true, false, false, KeyCode::Slash)] },
            Action::Cookies => const { &[KeyCombo::new(true, false, false, KeyCode::Semicolon)] },
            Action::DevTools => const {
                &[
                    KeyCombo::new(false, false, false, KeyCode::F12),
                    KeyCombo::new(true, true, false, KeyCode::KeyI),
                ]
            },
            Action::InspectElement => const { &[KeyCombo::new(true, true, false, KeyCode::KeyC)] },
            Action::DevToolsConsole => const { &[KeyCombo::new(true, true, false, KeyCode::KeyJ)] },
            Action::ViewSource => const { &[KeyCombo::new(true, false, false, KeyCode::KeyU)] },
        }
    }
}

/// Описание поддерживаемой физической клавиши: соответствие между winit `KeyCode`,
/// Windows virtual-key (для WebView2), токеном в `settings.ini` и подписью в UI.
struct KeyInfo {
    code: KeyCode,
    vk: u32,
    id: &'static str,
    label: &'static str,
}

const fn ki(code: KeyCode, vk: u32, id: &'static str, label: &'static str) -> KeyInfo {
    KeyInfo { code, vk, id, label }
}

const KEYS: &[KeyInfo] = &[
    // Буквы A–Z (физическое положение, не зависит от раскладки)
    ki(KeyCode::KeyA, b'A' as u32, "A", "A"),
    ki(KeyCode::KeyB, b'B' as u32, "B", "B"),
    ki(KeyCode::KeyC, b'C' as u32, "C", "C"),
    ki(KeyCode::KeyD, b'D' as u32, "D", "D"),
    ki(KeyCode::KeyE, b'E' as u32, "E", "E"),
    ki(KeyCode::KeyF, b'F' as u32, "F", "F"),
    ki(KeyCode::KeyG, b'G' as u32, "G", "G"),
    ki(KeyCode::KeyH, b'H' as u32, "H", "H"),
    ki(KeyCode::KeyI, b'I' as u32, "I", "I"),
    ki(KeyCode::KeyJ, b'J' as u32, "J", "J"),
    ki(KeyCode::KeyK, b'K' as u32, "K", "K"),
    ki(KeyCode::KeyL, b'L' as u32, "L", "L"),
    ki(KeyCode::KeyM, b'M' as u32, "M", "M"),
    ki(KeyCode::KeyN, b'N' as u32, "N", "N"),
    ki(KeyCode::KeyO, b'O' as u32, "O", "O"),
    ki(KeyCode::KeyP, b'P' as u32, "P", "P"),
    ki(KeyCode::KeyQ, b'Q' as u32, "Q", "Q"),
    ki(KeyCode::KeyR, b'R' as u32, "R", "R"),
    ki(KeyCode::KeyS, b'S' as u32, "S", "S"),
    ki(KeyCode::KeyT, b'T' as u32, "T", "T"),
    ki(KeyCode::KeyU, b'U' as u32, "U", "U"),
    ki(KeyCode::KeyV, b'V' as u32, "V", "V"),
    ki(KeyCode::KeyW, b'W' as u32, "W", "W"),
    ki(KeyCode::KeyX, b'X' as u32, "X", "X"),
    ki(KeyCode::KeyY, b'Y' as u32, "Y", "Y"),
    ki(KeyCode::KeyZ, b'Z' as u32, "Z", "Z"),
    // Цифры 0–9
    ki(KeyCode::Digit0, b'0' as u32, "0", "0"),
    ki(KeyCode::Digit1, b'1' as u32, "1", "1"),
    ki(KeyCode::Digit2, b'2' as u32, "2", "2"),
    ki(KeyCode::Digit3, b'3' as u32, "3", "3"),
    ki(KeyCode::Digit4, b'4' as u32, "4", "4"),
    ki(KeyCode::Digit5, b'5' as u32, "5", "5"),
    ki(KeyCode::Digit6, b'6' as u32, "6", "6"),
    ki(KeyCode::Digit7, b'7' as u32, "7", "7"),
    ki(KeyCode::Digit8, b'8' as u32, "8", "8"),
    ki(KeyCode::Digit9, b'9' as u32, "9", "9"),
    // Функциональные клавиши F1–F12
    ki(KeyCode::F1, 0x70, "F1", "F1"),
    ki(KeyCode::F2, 0x71, "F2", "F2"),
    ki(KeyCode::F3, 0x72, "F3", "F3"),
    ki(KeyCode::F4, 0x73, "F4", "F4"),
    ki(KeyCode::F5, 0x74, "F5", "F5"),
    ki(KeyCode::F6, 0x75, "F6", "F6"),
    ki(KeyCode::F7, 0x76, "F7", "F7"),
    ki(KeyCode::F8, 0x77, "F8", "F8"),
    ki(KeyCode::F9, 0x78, "F9", "F9"),
    ki(KeyCode::F10, 0x79, "F10", "F10"),
    ki(KeyCode::F11, 0x7A, "F11", "F11"),
    ki(KeyCode::F12, 0x7B, "F12", "F12"),
    // Навигация и редактирование
    ki(KeyCode::Tab, 0x09, "Tab", "Tab"),
    ki(KeyCode::Enter, 0x0D, "Enter", "Enter"),
    ki(KeyCode::Space, 0x20, "Space", "Space"),
    ki(KeyCode::Backspace, 0x08, "Backspace", "Bksp"),
    ki(KeyCode::Delete, 0x2E, "Delete", "Del"),
    ki(KeyCode::Insert, 0x2D, "Insert", "Ins"),
    ki(KeyCode::PageUp, 0x21, "PageUp", "PgUp"),
    ki(KeyCode::PageDown, 0x22, "PageDown", "PgDn"),
    ki(KeyCode::End, 0x23, "End", "End"),
    ki(KeyCode::Home, 0x24, "Home", "Home"),
    ki(KeyCode::ArrowLeft, 0x25, "ArrowLeft", "←"),
    ki(KeyCode::ArrowUp, 0x26, "ArrowUp", "↑"),
    ki(KeyCode::ArrowRight, 0x27, "ArrowRight", "→"),
    ki(KeyCode::ArrowDown, 0x28, "ArrowDown", "↓"),
    // Пунктуация (OEM)
    ki(KeyCode::Semicolon, 0xBA, "Semicolon", ";"),
    ki(KeyCode::Equal, 0xBB, "Equal", "="),
    ki(KeyCode::Comma, 0xBC, "Comma", ","),
    ki(KeyCode::Minus, 0xBD, "Minus", "-"),
    ki(KeyCode::Period, 0xBE, "Period", "."),
    ki(KeyCode::Slash, 0xBF, "Slash", "/"),
    ki(KeyCode::Backquote, 0xC0, "Backquote", "`"),
    ki(KeyCode::BracketLeft, 0xDB, "BracketLeft", "["),
    ki(KeyCode::Backslash, 0xDC, "Backslash", "\\"),
    ki(KeyCode::BracketRight, 0xDD, "BracketRight", "]"),
    ki(KeyCode::Quote, 0xDE, "Quote", "'"),
    // Цифровой блок (Numpad)
    ki(KeyCode::Numpad0, 0x60, "Numpad0", "Num 0"),
    ki(KeyCode::Numpad1, 0x61, "Numpad1", "Num 1"),
    ki(KeyCode::Numpad2, 0x62, "Numpad2", "Num 2"),
    ki(KeyCode::Numpad3, 0x63, "Numpad3", "Num 3"),
    ki(KeyCode::Numpad4, 0x64, "Numpad4", "Num 4"),
    ki(KeyCode::Numpad5, 0x65, "Numpad5", "Num 5"),
    ki(KeyCode::Numpad6, 0x66, "Numpad6", "Num 6"),
    ki(KeyCode::Numpad7, 0x67, "Numpad7", "Num 7"),
    ki(KeyCode::Numpad8, 0x68, "Numpad8", "Num 8"),
    ki(KeyCode::Numpad9, 0x69, "Numpad9", "Num 9"),
    ki(KeyCode::NumpadMultiply, 0x6A, "NumpadMultiply", "Num *"),
    ki(KeyCode::NumpadAdd, 0x6B, "NumpadAdd", "Num +"),
    ki(KeyCode::NumpadSubtract, 0x6D, "NumpadSubtract", "Num -"),
    ki(KeyCode::NumpadDecimal, 0x6E, "NumpadDecimal", "Num ."),
    ki(KeyCode::NumpadDivide, 0x6F, "NumpadDivide", "Num /"),
];

fn normalize_code(code: KeyCode) -> KeyCode {
    match code {
        KeyCode::NumpadEnter => KeyCode::Enter,
        other => other,
    }
}

fn info_by_code(code: KeyCode) -> Option<&'static KeyInfo> {
    let code = normalize_code(code);
    KEYS.iter().find(|k| k.code == code)
}

fn info_by_vk(vk: u32) -> Option<&'static KeyInfo> {
    KEYS.iter().find(|k| k.vk == vk)
}

fn info_by_token(token: &str) -> Option<&'static KeyInfo> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(info) = KEYS.iter().find(|k| k.id.eq_ignore_ascii_case(t)) {
        return Some(info);
    }
    // Дополнительные псевдонимы на случай ручного редактирования settings.ini
    let code = match t.to_ascii_lowercase().as_str() {
        "," => KeyCode::Comma,
        "." => KeyCode::Period,
        "/" => KeyCode::Slash,
        ";" => KeyCode::Semicolon,
        "-" => KeyCode::Minus,
        "=" => KeyCode::Equal,
        "[" => KeyCode::BracketLeft,
        "]" => KeyCode::BracketRight,
        "\\" => KeyCode::Backslash,
        "'" => KeyCode::Quote,
        "`" => KeyCode::Backquote,
        "←" | "left" => KeyCode::ArrowLeft,
        "→" | "right" => KeyCode::ArrowRight,
        "↑" | "up" => KeyCode::ArrowUp,
        "↓" | "down" => KeyCode::ArrowDown,
        "bksp" => KeyCode::Backspace,
        "del" => KeyCode::Delete,
        "ins" => KeyCode::Insert,
        "pgup" => KeyCode::PageUp,
        "pgdn" => KeyCode::PageDown,
        _ => return None,
    };
    info_by_code(code)
}

/// Является ли клавиша чистым модификатором (во время записи ждём основную клавишу).
pub const fn is_modifier(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::ControlLeft
            | KeyCode::ControlRight
            | KeyCode::ShiftLeft
            | KeyCode::ShiftRight
            | KeyCode::AltLeft
            | KeyCode::AltRight
            | KeyCode::SuperLeft
            | KeyCode::SuperRight
    )
}

/// Функциональные клавиши F1–F12 можно назначать без Ctrl/Alt (например, F5).
pub const fn is_function_key(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::F1
            | KeyCode::F2
            | KeyCode::F3
            | KeyCode::F4
            | KeyCode::F5
            | KeyCode::F6
            | KeyCode::F7
            | KeyCode::F8
            | KeyCode::F9
            | KeyCode::F10
            | KeyCode::F11
            | KeyCode::F12
    )
}

pub fn vk_for_code(code: KeyCode) -> Option<u32> {
    info_by_code(code).map(|k| k.vk)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ComboError {
    /// Для обычных клавиш нужен Ctrl или Alt, чтобы не ломать ввод текста на сайтах
    NeedModifier,
    /// Системное сочетание (Alt + F4)
    Reserved,
    /// Клавиша не входит в поддерживаемую таблицу
    UnsupportedKey,
}

impl ComboError {
    pub fn message(self, lang: Lang) -> &'static str {
        match self {
            ComboError::NeedModifier => {
                lang.pick("Добавьте Ctrl или Alt, либо используйте клавиши F1–F12", "Add Ctrl or Alt, or use F1–F12")
            }
            ComboError::Reserved => {
                lang.pick("Alt + F4 зарезервировано системой", "Alt + F4 is reserved by the system")
            }
            ComboError::UnsupportedKey => lang.pick("Эта клавиша не поддерживается", "This key is not supported"),
        }
    }
}

/// Одно сочетание клавиш: модификаторы + физическая клавиша.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct KeyCombo {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub code: KeyCode,
}

impl KeyCombo {
    pub const fn new(ctrl: bool, shift: bool, alt: bool, code: KeyCode) -> Self {
        Self { ctrl, shift, alt, code }
    }

    /// Проверяет и создаёт сочетание из события клавиатуры.
    pub fn from_input(code: KeyCode, ctrl: bool, shift: bool, alt: bool) -> Result<Self, ComboError> {
        let code = normalize_code(code);
        if info_by_code(code).is_none() {
            return Err(ComboError::UnsupportedKey);
        }
        if alt && !ctrl && !shift && code == KeyCode::F4 {
            return Err(ComboError::Reserved);
        }
        if !ctrl && !alt && !is_function_key(code) {
            return Err(ComboError::NeedModifier);
        }
        Ok(Self { ctrl, shift, alt, code })
    }

    pub fn is_valid(self) -> bool {
        Self::from_input(self.code, self.ctrl, self.shift, self.alt).is_ok()
    }

    pub fn vk(self) -> u32 {
        info_by_code(self.code).map_or(0, |k| k.vk)
    }

    /// Человекочитаемая запись для UI (`Ctrl + Shift + Tab`, `Alt + ←`, `F5`).
    pub fn format(self) -> String {
        self.format_with(" + ")
    }

    /// Компактная запись (`Ctrl+Shift+Tab`) — для узких слотов и поиска.
    pub fn format_compact(self) -> String {
        self.format_with("+")
    }

    fn format_with(self, sep: &str) -> String {
        let mut parts: Vec<&'static str> = Vec::with_capacity(4);
        if self.ctrl {
            #[cfg(target_os = "macos")]
            let m = if self.code == KeyCode::Tab { "Ctrl" } else { primary_mod_label() };
            #[cfg(not(target_os = "macos"))]
            let m = primary_mod_label();
            parts.push(m);
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        if let Some(info) = info_by_code(self.code) {
            parts.push(info.label);
        }
        parts.join(sep)
    }

    /// Предпросмотр зажатых модификаторов во время записи (`Ctrl + Shift + …` / `Cmd + Shift + …`).
    pub fn format_modifiers_preview(ctrl: bool, shift: bool, alt: bool) -> Option<String> {
        let mut parts: Vec<&'static str> = Vec::with_capacity(4);
        if ctrl {
            parts.push(primary_mod_label());
        }
        if shift {
            parts.push("Shift");
        }
        if alt {
            parts.push("Alt");
        }
        if parts.is_empty() {
            return None;
        }
        parts.push("…");
        Some(parts.join(" + "))
    }

    /// Сериализация в `settings.ini` (`Ctrl+Comma`, `Alt+ArrowLeft`, `F5`).
    pub fn to_ini(self) -> String {
        let mut parts: Vec<&'static str> = Vec::with_capacity(4);
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        if let Some(info) = info_by_code(self.code) {
            parts.push(info.id);
        }
        parts.join("+")
    }

    /// Разбор из `settings.ini` (`Ctrl+Comma`, `Ctrl + Shift + Tab`, `F5`).
    pub fn from_ini(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut key_code: Option<KeyCode> = None;

        for raw in trimmed.split('+') {
            let part = raw.trim();
            if part.is_empty() {
                return None;
            }
            if part.eq_ignore_ascii_case("ctrl")
                || part.eq_ignore_ascii_case("control")
                || part.eq_ignore_ascii_case("cmd")
                || part.eq_ignore_ascii_case("command")
                || part.eq_ignore_ascii_case("meta")
            {
                ctrl = true;
            } else if part.eq_ignore_ascii_case("shift") {
                shift = true;
            } else if part.eq_ignore_ascii_case("alt") {
                alt = true;
            } else {
                if key_code.is_some() {
                    return None;
                }
                key_code = Some(info_by_token(part)?.code);
            }
        }
        Self::from_input(key_code?, ctrl, shift, alt).ok()
    }
}

/// Результат поиска сработавшего сочетания
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HotkeyMatch {
    pub action: Action,
    pub vk: u32,
}

/// Результат назначения нового сочетания
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AssignOutcome {
    /// Изменилась ли таблица привязок
    pub changed: bool,
    /// Если это сочетание было занято другим действием, оно снято оттуда
    pub stolen_from: Option<Action>,
}

/// Полная таблица привязок горячих клавиш.
/// Инвариант: каждое `KeyCombo` принадлежит не более чем одному `Action`,
/// а у каждого `Action` не более `MAX_BINDINGS_PER_ACTION` уникальных сочетаний.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HotkeyBindings {
    slots: [Vec<KeyCombo>; Action::COUNT],
}

impl Default for HotkeyBindings {
    fn default() -> Self {
        Self::defaults()
    }
}

impl HotkeyBindings {
    pub fn defaults() -> Self {
        let slots = std::array::from_fn(|i| Action::ALL[i].default_combos().to_vec());
        Self { slots }
    }

    pub fn combos(&self, action: Action) -> &[KeyCombo] {
        &self.slots[action.index()]
    }

    pub fn primary(&self, action: Action) -> Option<KeyCombo> {
        self.slots[action.index()].first().copied()
    }

    pub fn is_default(&self, action: Action) -> bool {
        self.combos(action) == action.default_combos()
    }

    pub fn is_all_default(&self) -> bool {
        Action::ALL.iter().all(|&a| self.is_default(a))
    }

    pub fn by_code(&self, code: KeyCode, ctrl: bool, shift: bool, alt: bool) -> Option<HotkeyMatch> {
        let code = normalize_code(code);
        for action in Action::ALL {
            for &c in &self.slots[action.index()] {
                if c.code == code && c.ctrl == ctrl && c.shift == shift && c.alt == alt {
                    return Some(HotkeyMatch { action, vk: c.vk() });
                }
            }
        }
        None
    }

    pub fn by_vk(&self, vk: u32, ctrl: bool, shift: bool, alt: bool) -> Option<HotkeyMatch> {
        let code = info_by_vk(vk)?.code;
        self.by_code(code, ctrl, shift, alt)
    }

    /// Назначает `combo` действию `action` в позицию `slot` (`Some(i)` — заменить, `None` — добавить).
    /// При конфликте снимает это сочетание с другого действия.
    pub fn assign(&mut self, action: Action, slot: Option<usize>, combo: KeyCombo) -> AssignOutcome {
        let idx = action.index();
        if let Some(i) = slot
            && self.slots[idx].get(i) == Some(&combo)
        {
            return AssignOutcome { changed: false, stolen_from: None };
        }

        let mut stolen_from = None;
        for other in Action::ALL {
            if other == action {
                continue;
            }
            let list = &mut self.slots[other.index()];
            if let Some(pos) = list.iter().position(|&c| c == combo) {
                list.remove(pos);
                stolen_from = Some(other);
            }
        }

        let list = &mut self.slots[idx];
        let mut changed = stolen_from.is_some();
        match slot {
            Some(i) if i < list.len() => {
                if let Some(dup) = list.iter().position(|&c| c == combo) {
                    if dup != i {
                        list[i] = combo;
                        list.remove(dup);
                        changed = true;
                    }
                } else {
                    list[i] = combo;
                    changed = true;
                }
            }
            _ => {
                if !list.contains(&combo) {
                    if list.len() < MAX_BINDINGS_PER_ACTION {
                        list.push(combo);
                    } else {
                        list[MAX_BINDINGS_PER_ACTION - 1] = combo;
                    }
                    changed = true;
                }
            }
        }

        AssignOutcome { changed, stolen_from }
    }

    /// Удаляет сочетание `slot` у действия `action`.
    pub fn remove(&mut self, action: Action, slot: usize) -> bool {
        let list = &mut self.slots[action.index()];
        if slot < list.len() {
            list.remove(slot);
            true
        } else {
            false
        }
    }

    /// Сбрасывает одно действие к сочетаниям по умолчанию.
    /// Возвращает список других действий, у которых пришлось снять конфликтующее сочетание.
    pub fn reset_action(&mut self, action: Action) -> Vec<Action> {
        let defaults = action.default_combos();
        let mut affected = Vec::new();
        for other in Action::ALL {
            if other == action {
                continue;
            }
            let list = &mut self.slots[other.index()];
            let before = list.len();
            list.retain(|c| !defaults.contains(c));
            if list.len() != before {
                affected.push(other);
            }
        }
        self.slots[action.index()] = defaults.to_vec();
        affected
    }

    /// Сбрасывает все действия к значениям по умолчанию.
    pub fn reset_all(&mut self) -> bool {
        if self.is_all_default() {
            return false;
        }
        *self = Self::defaults();
        true
    }

    /// Собирает таблицу из переопределений, прочитанных из `settings.ini`,
    /// гарантируя отсутствие дубликатов даже при ручной правке файла.
    pub fn from_overrides(overrides: [Option<Vec<KeyCombo>>; Action::COUNT]) -> Self {
        let mut out = Self::defaults();
        let mut explicit = [false; Action::COUNT];
        for (i, ov) in overrides.into_iter().enumerate() {
            if let Some(combos) = ov {
                out.slots[i] = combos;
                explicit[i] = true;
            }
        }
        // Снимаем конфликты: явные переопределения имеют приоритет над значениями по умолчанию
        let mut claimed: Vec<KeyCombo> = Vec::new();
        for pass in [true, false] {
            for i in 0..Action::COUNT {
                if explicit[i] != pass {
                    continue;
                }
                let mut kept = Vec::with_capacity(out.slots[i].len());
                for c in out.slots[i].drain(..) {
                    if c.is_valid() && !claimed.contains(&c) && !kept.contains(&c) && kept.len() < MAX_BINDINGS_PER_ACTION {
                        claimed.push(c);
                        kept.push(c);
                    }
                }
                out.slots[i] = kept;
            }
        }
        out
    }

    /// Возвращает только изменённые относительно умолчания строки для записи в `settings.ini`.
    pub fn serialize_overrides(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        for action in Action::ALL {
            if !self.is_default(action) {
                out.push((action.ini_key(), format_ini_combos(self.combos(action))));
            }
        }
        out
    }
}

/// Разбирает значение строки `hotkey.<action> = ...` из `settings.ini`.
/// Возвращает `Some(vec)` (пустой для `"none"`) или `None`, если строка некорректна.
pub fn parse_ini_combos(value: &str) -> Option<Vec<KeyCombo>> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    let mut combos = Vec::new();
    for part in trimmed.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some(c) = KeyCombo::from_ini(part)
            && !combos.contains(&c)
            && combos.len() < MAX_BINDINGS_PER_ACTION
        {
            combos.push(c);
        }
    }
    if combos.is_empty() { None } else { Some(combos) }
}

pub fn format_ini_combos(combos: &[KeyCombo]) -> String {
    if combos.is_empty() {
        return "none".to_string();
    }
    combos.iter().map(|c| c.to_ini()).collect::<Vec<_>>().join("; ")
}

// ─────────── Активная таблица в памяти (окно, WebView2, боковые подсказки) ───────────

static ACTIVE: RwLock<Option<HotkeyBindings>> = RwLock::new(None);

pub fn set_active(bindings: &HotkeyBindings) {
    if let Ok(mut guard) = ACTIVE.write() {
        *guard = Some(bindings.clone());
    }
}

fn with_active<R>(f: impl FnOnce(&HotkeyBindings) -> R) -> R {
    if let Ok(guard) = ACTIVE.read()
        && let Some(active) = guard.as_ref()
    {
        return f(active);
    }
    f(&HotkeyBindings::defaults())
}

pub fn by_code(code: KeyCode, ctrl: bool, shift: bool, alt: bool) -> Option<HotkeyMatch> {
    with_active(|b| b.by_code(code, ctrl, shift, alt))
}

/// Подпись основного модификатора для UI (`Ctrl` на Windows, `Cmd` на macOS).
pub const fn primary_mod_label() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Cmd"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Ctrl"
    }
}

/// Ищет активное сочетание по строковому `KeyboardEvent.code` браузера (используется в JS-мосте macOS).
#[cfg(not(target_os = "windows"))]
pub fn by_js_code(js_code: &str, ctrl: bool, shift: bool, alt: bool) -> Option<HotkeyMatch> {
    let info = KEYS.iter().find(|k| {
        k.id.eq_ignore_ascii_case(js_code)
            || (js_code.len() == 4
                && js_code.starts_with("Key")
                && k.id.eq_ignore_ascii_case(&js_code[3..]))
            || (js_code.len() == 6
                && js_code.starts_with("Digit")
                && k.id.eq_ignore_ascii_case(&js_code[5..]))
    })?;
    by_code(info.code, ctrl, shift, alt)
}

/// Сериализует активные сочетания в JSON-массив `[[js_code, ctrl, shift, alt], ...]`
/// для синхронного перехвата в JS-мосте macOS (`WKWebView`).
#[cfg(not(target_os = "windows"))]
pub fn js_bindings_json(bindings: &HotkeyBindings) -> String {
    let mut out = String::from("[");
    let mut first = true;
    for action in Action::ALL {
        for combo in bindings.combos(action) {
            let Some(info) = KEYS.iter().find(|k| k.code == combo.code) else {
                continue;
            };
            let js_code = if info.id.len() == 1 && info.id.as_bytes()[0].is_ascii_uppercase() {
                format!("Key{}", info.id)
            } else if info.id.len() == 1 && info.id.as_bytes()[0].is_ascii_digit() {
                format!("Digit{}", info.id)
            } else {
                info.id.to_string()
            };
            if !first {
                out.push(',');
            }
            first = false;
            use std::fmt::Write as _;
            let _ = write!(
                out,
                "[\"{}\",{},{},{}]",
                js_code,
                u8::from(combo.ctrl),
                u8::from(combo.shift),
                u8::from(combo.alt)
            );
        }
    }
    out.push(']');
    out
}

pub fn by_vk(vk: u32, ctrl: bool, shift: bool, alt: bool) -> Option<HotkeyMatch> {
    with_active(|b| b.by_vk(vk, ctrl, shift, alt))
}

pub fn primary_key(action: Action) -> Option<String> {
    with_active(|b| b.primary(action).map(KeyCombo::format))
}

pub fn primary_key_compact(action: Action) -> Option<String> {
    with_active(|b| b.primary(action).map(KeyCombo::format_compact))
}

/// Проверяет, совпадает ли нажатие в WebView2 с нативным системным ускорителем DevTools
/// именно для данного действия (тогда его лучше пропустить в WebView2 напрямую:
/// `F12` / `Ctrl+Shift+I` переключает окно DevTools, `Ctrl+Shift+C` включает выбор элемента,
/// `Ctrl+Shift+J` открывает сразу вкладку «Консоль»).
pub const fn is_native_webview_devtools_combo(
    action: Action,
    vk: u32,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> bool {
    if alt {
        return false;
    }
    match action {
        Action::DevTools => (!ctrl && !shift && vk == 0x7B) || (ctrl && shift && vk == b'I' as u32),
        Action::InspectElement => ctrl && shift && vk == b'C' as u32,
        Action::DevToolsConsole => ctrl && shift && vk == b'J' as u32,
        _ => false,
    }
}

/// Является ли нажатие одним из встроенных в WebView2 ускорителей DevTools
/// (`F12`, `Ctrl+Shift+I`, `Ctrl+Shift+C`, `Ctrl+Shift+J`).
pub const fn is_native_webview_devtools_key(vk: u32, ctrl: bool, shift: bool, alt: bool) -> bool {
    if alt {
        return false;
    }
    (!ctrl && !shift && vk == 0x7B)
        || (ctrl && shift && matches!(vk, x if x == b'I' as u32 || x == b'C' as u32 || x == b'J' as u32))
}

/// Клавиша последнего сработавшего (или только что записанного) сочетания, пока её держат
/// (virtual-key, 0 — нет). Её автоповтор ничего не печатает, даже когда модификатор уже
/// отпущен: отпустили Ctrl раньше «,» — и дальше в поиск параметров (или в страницу)
/// сыпалось бы «ббб». Общая для окна и всех страниц: зажатая клавиша переезжает вместе с фокусом.
static HELD: AtomicU32 = AtomicU32::new(0);

/// Сочетание сработало — его клавиша теперь «занята», пока её не отпустят
pub fn hold(m: HotkeyMatch) {
    HELD.store(m.vk, Ordering::Relaxed);
}

/// Зафиксировать конкретный virtual-key как удерживаемый (например, сразу после записи сочетания)
pub fn hold_vk(vk: u32) {
    if vk != 0 {
        HELD.store(vk, Ordering::Relaxed);
    }
}

/// Клавишу отпустили (или нажали другую — автоповтор у прежней тогда прекращается)
pub fn release() {
    HELD.store(0, Ordering::Relaxed);
}

pub fn is_held_vk(vk: u32) -> bool {
    vk != 0 && HELD.load(Ordering::Relaxed) == vk
}

pub fn is_held_code(code: KeyCode) -> bool {
    let vk = HELD.load(Ordering::Relaxed);
    vk != 0 && vk_for_code(code) == Some(vk)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn key_table_is_strictly_unique_and_defaults_are_valid() {
        let mut codes = HashSet::new();
        let mut vks = HashSet::new();
        let mut ids = HashSet::new();
        let mut labels = HashSet::new();

        for k in KEYS {
            assert!(codes.insert(k.code), "duplicate KeyCode {:?}", k.code);
            assert!(vks.insert(k.vk), "duplicate VK {:#x}", k.vk);
            assert!(ids.insert(k.id.to_ascii_lowercase()), "duplicate id {:?}", k.id);
            assert!(labels.insert(k.label), "duplicate label {:?}", k.label);
        }

        // Проверяем индексы, ini_key и валидность всех сочетаний по умолчанию
        let mut default_combos = HashSet::new();
        let mut ini_keys = HashSet::new();
        for (i, &a) in Action::ALL.iter().enumerate() {
            assert_eq!(a.index(), i);
            assert!(ini_keys.insert(a.ini_key()));
            assert_eq!(Action::from_ini_key(a.ini_key()), Some(a));
            assert!(!a.default_combos().is_empty());
            for &c in a.default_combos() {
                assert!(c.is_valid(), "default combo {c:?} for {a:?} must be valid");
                assert_ne!(c.vk(), 0);
                assert!(default_combos.insert(c), "duplicate default combo {c:?}");
                assert_eq!(KeyCombo::from_ini(&c.to_ini()), Some(c));
            }
        }
    }

    #[test]
    fn default_formatting_and_lookup_match_expected_labels() {
        let b = HotkeyBindings::defaults();
        let m = primary_mod_label();
        assert_eq!(b.primary(Action::Settings).unwrap().format(), format!("{m} + ,"));
        assert_eq!(b.primary(Action::History).unwrap().format(), format!("{m} + H"));
        assert_eq!(b.primary(Action::Downloads).unwrap().format(), format!("{m} + J"));
        assert_eq!(b.primary(Action::Extensions).unwrap().format(), format!("{m} + ."));
        assert_eq!(b.primary(Action::Passwords).unwrap().format(), format!("{m} + /"));
        assert_eq!(b.primary(Action::Cookies).unwrap().format(), format!("{m} + ;"));
        assert_eq!(b.primary(Action::NewTab).unwrap().format(), format!("{m} + T"));
        assert_eq!(b.primary(Action::ReopenTab).unwrap().format(), format!("{m} + Shift + T"));
        assert_eq!(b.primary(Action::PrevTab).unwrap().format(), "Ctrl + Shift + Tab");
        assert_eq!(b.primary(Action::Back).unwrap().format(), "Alt + ←");
        assert_eq!(b.primary(Action::Forward).unwrap().format(), "Alt + →");
        assert_eq!(b.combos(Action::Reload).len(), 2);
        assert_eq!(b.combos(Action::Reload)[0].format(), format!("{m} + R"));
        assert_eq!(b.combos(Action::Reload)[1].format(), "F5");
        assert_eq!(b.combos(Action::DevTools).len(), 2);
        assert_eq!(b.combos(Action::DevTools)[0].format(), "F12");
        assert_eq!(b.combos(Action::DevTools)[1].format(), format!("{m} + Shift + I"));
        assert_eq!(b.primary(Action::InspectElement).unwrap().format(), format!("{m} + Shift + C"));
        assert_eq!(b.primary(Action::DevToolsConsole).unwrap().format(), format!("{m} + Shift + J"));
        assert_eq!(b.primary(Action::ViewSource).unwrap().format(), format!("{m} + U"));

        // Нативные ускорители DevTools WebView2 распознаются точно
        assert!(is_native_webview_devtools_combo(Action::DevTools, 0x7B, false, false, false));
        assert!(is_native_webview_devtools_combo(Action::DevTools, b'I' as u32, true, true, false));
        assert!(is_native_webview_devtools_combo(Action::InspectElement, b'C' as u32, true, true, false));
        assert!(is_native_webview_devtools_combo(Action::DevToolsConsole, b'J' as u32, true, true, false));
        assert!(!is_native_webview_devtools_combo(Action::ViewSource, b'U' as u32, true, false, false));
        assert!(is_native_webview_devtools_key(0x7B, false, false, false));
        assert!(!is_native_webview_devtools_key(b'U' as u32, true, false, false));

        // Поиск работает одинаково по KeyCode и по Windows VK
        assert_eq!(b.by_code(KeyCode::KeyT, true, false, false).map(|m| m.action), Some(Action::NewTab));
        assert_eq!(b.by_vk(b'T' as u32, true, false, false).map(|m| m.action), Some(Action::NewTab));
        assert_eq!(b.by_vk(0x74, false, false, false).map(|m| m.action), Some(Action::Reload));
        assert_eq!(b.by_vk(0x7B, false, false, false).map(|m| m.action), Some(Action::DevTools));
        assert_eq!(b.by_vk(b'U' as u32, true, false, false).map(|m| m.action), Some(Action::ViewSource));
        assert_eq!(b.by_vk(0x25, false, false, true).map(|m| m.action), Some(Action::Back));
    }

    #[test]
    fn validation_rejects_unmodified_typing_keys_and_system_combos() {
        assert_eq!(KeyCombo::from_input(KeyCode::KeyA, false, false, false), Err(ComboError::NeedModifier));
        assert_eq!(KeyCombo::from_input(KeyCode::KeyA, false, true, false), Err(ComboError::NeedModifier));
        assert_eq!(KeyCombo::from_input(KeyCode::Space, false, false, false), Err(ComboError::NeedModifier));
        assert_eq!(KeyCombo::from_input(KeyCode::F4, false, false, true), Err(ComboError::Reserved));
        assert_eq!(KeyCombo::from_input(KeyCode::Escape, true, false, false), Err(ComboError::UnsupportedKey));

        // Допустимы F-клавиши без модификаторов и любые поддерживаемые клавиши с Ctrl/Alt
        assert!(KeyCombo::from_input(KeyCode::F2, false, false, false).is_ok());
        assert!(KeyCombo::from_input(KeyCode::KeyN, true, false, false).is_ok());
        assert!(KeyCombo::from_input(KeyCode::Backspace, true, false, false).is_ok());
        assert!(KeyCombo::from_input(KeyCode::F4, true, false, false).is_ok());
        assert!(KeyCombo::from_input(KeyCode::NumpadEnter, true, false, false).is_ok());
    }

    #[test]
    fn assign_handles_conflicts_deduplication_removal_and_reset() {
        let mut b = HotkeyBindings::defaults();
        assert!(b.is_all_default());

        // Конфликт: переносим Ctrl+W с CloseTab на NewTab
        let ctrl_w = KeyCombo::new(true, false, false, KeyCode::KeyW);
        let out = b.assign(Action::NewTab, Some(0), ctrl_w);
        assert!(out.changed);
        assert_eq!(out.stolen_from, Some(Action::CloseTab));
        assert_eq!(b.combos(Action::NewTab), &[ctrl_w]);
        assert!(b.combos(Action::CloseTab).is_empty());
        assert!(!b.is_all_default());

        // Повторное назначение того же сочетания в ту же позицию — без изменений
        let same = b.assign(Action::NewTab, Some(0), ctrl_w);
        assert!(!same.changed);
        assert_eq!(same.stolen_from, None);

        // Добавление второго сочетания
        let alt_n = KeyCombo::new(false, false, true, KeyCode::KeyN);
        let add = b.assign(Action::NewTab, None, alt_n);
        assert!(add.changed);
        assert_eq!(b.combos(Action::NewTab), &[ctrl_w, alt_n]);

        // Сброс CloseTab возвращает ему Ctrl+W и снимает конфликт с NewTab
        let affected = b.reset_action(Action::CloseTab);
        assert_eq!(affected, vec![Action::NewTab]);
        assert_eq!(b.combos(Action::CloseTab), &[ctrl_w]);
        assert_eq!(b.combos(Action::NewTab), &[alt_n]);

        // Удаление слота и полный сброс
        assert!(b.remove(Action::NewTab, 0));
        assert!(b.combos(Action::NewTab).is_empty());
        assert!(b.reset_all());
        assert!(b.is_all_default());
        assert!(!b.reset_all());
    }

    #[test]
    fn ini_parse_and_overrides_resolve_conflicts_cleanly() {
        assert_eq!(parse_ini_combos("none"), Some(vec![]));
        assert_eq!(parse_ini_combos("Ctrl+N; Alt+ArrowUp"), Some(vec![
            KeyCombo::new(true, false, false, KeyCode::KeyN),
            KeyCombo::new(false, false, true, KeyCode::ArrowUp),
        ]));
        assert_eq!(parse_ini_combos("Ctrl+,"), Some(vec![KeyCombo::new(true, false, false, KeyCode::Comma)]));
        assert_eq!(parse_ini_combos("garbage_key"), None);

        // Ручное переопределение только new_tab = Ctrl+W должно снять Ctrl+W с close_tab (без дублей)
        let mut ov: [Option<Vec<KeyCombo>>; Action::COUNT] = std::array::from_fn(|_| None);
        ov[Action::NewTab.index()] = Some(vec![KeyCombo::new(true, false, false, KeyCode::KeyW)]);
        let b = HotkeyBindings::from_overrides(ov);
        assert_eq!(b.combos(Action::NewTab), &[KeyCombo::new(true, false, false, KeyCode::KeyW)]);
        assert!(b.combos(Action::CloseTab).is_empty());
        assert_eq!(b.by_code(KeyCode::KeyW, true, false, false).map(|m| m.action), Some(Action::NewTab));
    }
}
