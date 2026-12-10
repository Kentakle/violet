//! Горячие клавиши — единая таблица.
//! По ней работают: окно (winit), страница (WebView2, когда фокус внутри сайта)
//! и раздел «Горячие клавиши» в параметрах. Новое действие = новая строка здесь.
//!
//! Клавиши привязаны к физическому положению, поэтому работают в любой раскладке
//! (Ctrl+T = Ctrl+Е, Ctrl+, = Ctrl+Б).

use std::sync::atomic::{AtomicU32, Ordering};

use winit::keyboard::KeyCode;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    FocusAddress,
    Reload,
    Back,
    Forward,
    Settings,
}

impl Action {
    /// Порядок и подписи для списка в параметрах
    pub const ALL: [Action; 9] = [
        Action::Settings,
        Action::NewTab,
        Action::CloseTab,
        Action::NextTab,
        Action::PrevTab,
        Action::FocusAddress,
        Action::Reload,
        Action::Back,
        Action::Forward,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Action::NewTab => "Новая вкладка",
            Action::CloseTab => "Закрыть вкладку",
            Action::NextTab => "Следующая вкладка",
            Action::PrevTab => "Предыдущая вкладка",
            Action::FocusAddress => "Адресная строка",
            Action::Reload => "Обновить страницу",
            Action::Back => "Назад",
            Action::Forward => "Вперёд",
            Action::Settings => "Параметры",
        }
    }

    /// Можно ли повторять при удержании клавиши
    pub fn repeats(self) -> bool {
        !matches!(self, Action::Settings | Action::NewTab)
    }
}

pub struct Hotkey {
    pub action: Action,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Клавиша для окна (winit)
    pub code: KeyCode,
    /// Та же клавиша как Windows virtual-key (для WebView2)
    pub vk: u32,
    /// Как показывать в параметрах
    pub keys: &'static str,
}

const fn hk(action: Action, ctrl: bool, shift: bool, alt: bool, code: KeyCode, vk: u32, keys: &'static str) -> Hotkey {
    Hotkey { action, ctrl, shift, alt, code, vk, keys }
}

// Virtual-key коды Windows
const VK_TAB: u32 = 0x09;
const VK_LEFT: u32 = 0x25;
const VK_RIGHT: u32 = 0x27;
const VK_F5: u32 = 0x74;
const VK_OEM_COMMA: u32 = 0xBC;

pub const HOTKEYS: &[Hotkey] = &[
    hk(Action::Settings, true, false, false, KeyCode::Comma, VK_OEM_COMMA, "Ctrl + ,"),
    hk(Action::NewTab, true, false, false, KeyCode::KeyT, b'T' as u32, "Ctrl + T"),
    hk(Action::CloseTab, true, false, false, KeyCode::KeyW, b'W' as u32, "Ctrl + W"),
    hk(Action::NextTab, true, false, false, KeyCode::Tab, VK_TAB, "Ctrl + Tab"),
    hk(Action::PrevTab, true, true, false, KeyCode::Tab, VK_TAB, "Ctrl + Shift + Tab"),
    hk(Action::FocusAddress, true, false, false, KeyCode::KeyL, b'L' as u32, "Ctrl + L"),
    hk(Action::Reload, true, false, false, KeyCode::KeyR, b'R' as u32, "Ctrl + R"),
    hk(Action::Reload, false, false, false, KeyCode::F5, VK_F5, "F5"),
    hk(Action::Back, false, false, true, KeyCode::ArrowLeft, VK_LEFT, "Alt + ←"),
    hk(Action::Forward, false, false, true, KeyCode::ArrowRight, VK_RIGHT, "Alt + →"),
];

pub fn by_code(code: KeyCode, ctrl: bool, shift: bool, alt: bool) -> Option<&'static Hotkey> {
    HOTKEYS.iter().find(|h| h.code == code && h.ctrl == ctrl && h.shift == shift && h.alt == alt)
}

pub fn by_vk(vk: u32, ctrl: bool, shift: bool, alt: bool) -> Option<&'static Hotkey> {
    HOTKEYS.iter().find(|h| h.vk == vk && h.ctrl == ctrl && h.shift == shift && h.alt == alt)
}

/// Клавиша последнего сработавшего сочетания, пока её держат (virtual-key, 0 — нет).
/// Её автоповтор ничего не печатает, даже когда модификатор уже отпущен: отпустили Ctrl
/// раньше «,» — и дальше в поиск параметров (или в страницу) сыпалось бы «ббб».
/// Общая для окна и всех страниц: зажатая клавиша переезжает вместе с фокусом.
static HELD: AtomicU32 = AtomicU32::new(0);

/// Сочетание сработало — его клавиша теперь «занята», пока её не отпустят
pub fn hold(h: &Hotkey) {
    HELD.store(h.vk, Ordering::Relaxed);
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
    vk != 0 && HOTKEYS.iter().any(|h| h.vk == vk && h.code == code)
}

/// Все сочетания для действия (для списка в параметрах)
pub fn keys_for(action: Action) -> impl Iterator<Item = &'static str> {
    HOTKEYS.iter().filter(move |h| h.action == action).map(|h| h.keys)
}
