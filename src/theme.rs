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

/// Преобразование 24-битного цвета `0xRRGGBB` в `Rgba`
pub const fn from_rgb(rgb: u32) -> Rgba {
    hex(rgb)
}

/// Форматирует 24-битный цвет `0xRRGGBB` в строку `#RRGGBB`
pub fn format_hex(rgb: u32) -> String {
    format!("#{:06X}", rgb & 0x00FF_FFFF)
}

/// Разбирает строку `#RRGGBB` или `RRGGBB` в 24-битный цвет `0xRRGGBB`
pub fn parse_hex(s: &str) -> Option<u32> {
    let hex_str = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if hex_str.len() != 6 || !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex_str, 16).ok()
}

/// Перевод 24-битного RGB в HSV: `h` в `0..360`, `s` и `v` в `0..1`
pub fn rgb_to_hsv(rgb: u32) -> (f32, f32, f32) {
    let r = ((rgb >> 16) & 0xff) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xff) as f32 / 255.0;
    let b = (rgb & 0xff) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let v = max;
    let s = if max > 1e-6 { d / max } else { 0.0 };
    let h = if d <= 1e-6 {
        0.0
    } else if (max - r).abs() <= 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() <= 1e-6 {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), v.clamp(0.0, 1.0))
}

/// Перевод HSV (`h` в `0..360`, `s` и `v` в `0..1`) в 24-битный RGB `0xRRGGBB`
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let u = |f: f32| ((f + m).clamp(0.0, 1.0) * 255.0).round() as u32;
    (u(r1) << 16) | (u(g1) << 8) | u(b1)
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
pub const ACCENT_RGB: u32 = 0x9F8FE0;
pub const ACCENT: Rgba = hex(ACCENT_RGB);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_hsv_roundtrip() {
        for &rgb in &[ACCENT_RGB, 0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0x5CA8FF, 0xF4BE4F, 0xEC689A] {
            let formatted = format_hex(rgb);
            assert_eq!(parse_hex(&formatted), Some(rgb));
            assert_eq!(parse_hex(&formatted[1..].to_lowercase()), Some(rgb));
            let (h, s, v) = rgb_to_hsv(rgb);
            let back = hsv_to_rgb(h, s, v);
            for shift in [16, 8, 0] {
                let a = ((rgb >> shift) & 0xff) as i32;
                let b = ((back >> shift) & 0xff) as i32;
                assert!((a - b).abs() <= 1, "rgb={rgb:#08X} -> hsv=({h},{s},{v}) -> {back:#08X}");
            }
        }
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#1234567"), None);
        assert_eq!(parse_hex("#GGGGGG"), None);
    }
}
