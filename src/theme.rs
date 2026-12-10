//! Палитра Violet: нежный тёмно-фиолетовый + тёмно-серый.
//! Все цвета в sRGB, 0..1, не премультиплицированы.

pub type Rgba = [f32; 4];

const fn hex(rgb: u32) -> Rgba {
    [
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
        1.0,
    ]
}

/// Полоса вкладок (самый тёмный серый с лёгким фиолетовым оттенком)
pub const STRIP_BG: Rgba = hex(0x16151A);
/// Панель инструментов и активная вкладка
pub const TOOLBAR_BG: Rgba = hex(0x221F29);
/// Неактивная вкладка под курсором
pub const TAB_HOVER: Rgba = hex(0x1E1C24);
/// Поле адреса
pub const FIELD_BG: Rgba = hex(0x18161D);
pub const FIELD_BG_FOCUS: Rgba = hex(0x141218);
/// Фон под страницей (видна, пока страница грузится)
pub const PAGE_BG: Rgba = hex(0x1A181F);

/// Акцент: нежный фиолетовый
pub const ACCENT: Rgba = hex(0x9F8FE0);
/// Приглушённый акцент (выделение текста, рамки)
pub const ACCENT_DIM: Rgba = hex(0x4E4475);

pub const TEXT: Rgba = hex(0xE7E3F0);
pub const TEXT_DIM: Rgba = hex(0x8F8A9C);
pub const TEXT_FAINT: Rgba = hex(0x5C5868);

/// Подсветка кнопок под курсором
pub const HOVER: Rgba = [1.0, 1.0, 1.0, 0.07];
pub const PRESS: Rgba = [1.0, 1.0, 1.0, 0.12];
/// Кнопка «закрыть окно» под курсором
pub const CLOSE_RED: Rgba = hex(0xC42B43);

pub fn with_alpha(c: Rgba, a: f32) -> Rgba {
    [c[0], c[1], c[2], c[3] * a]
}

pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Цвет для WebView2 (фон до отрисовки страницы) — без белой вспышки
pub fn page_bg_u8() -> (u8, u8, u8, u8) {
    let c = PAGE_BG;
    ((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, 255)
}
