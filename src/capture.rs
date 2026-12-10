//! Снимок окна для размытого фона под окном параметров.
//!
//! Страница — отдельное окно WebView2, рисовать поверх него мы не можем.
//! Поэтому: снимаем то, что сейчас на экране в нашем окне, прячем страницу
//! и рисуем вместо неё снимок, который плавно перетекает в размытую версию
//! (размытие считает GPU, см. gfx.rs).

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

/// Снимок: пиксели BGRX (альфа не заполнена — шейдер её не читает), строки сверху вниз.
/// Лежит прямо в памяти DIB-секции, куда его скопировал BitBlt: без лишних копий
/// (на мониторе 5120×2160 это десятки мегабайт).
pub struct Shot {
    pub w: u32,
    pub h: u32,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *const u8,
}

impl Shot {
    pub fn px(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.w as usize * self.h as usize * 4) }
    }
}

impl Drop for Shot {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Снимок клиентской области окна (как она видна на экране сейчас)
pub fn capture(hwnd: HWND) -> Option<Shot> {
    unsafe {
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc).ok()?;
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut origin = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut origin).as_bool() {
            return None;
        }

        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // сверху вниз
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) if !bits.is_null() => b,
            Ok(b) => {
                let _ = DeleteObject(b.into());
                let _ = DeleteDC(dc);
                return None;
            }
            Err(_) => {
                let _ = DeleteDC(dc);
                return None;
            }
        };
        let old = SelectObject(dc, bmp.into());
        // Дальше всё освободит Drop
        let shot = Shot { w: w as u32, h: h as u32, dc, bmp, old, bits: bits as *const u8 };

        let screen = GetDC(None);
        let ok = BitBlt(dc, 0, 0, w, h, Some(screen), origin.x, origin.y, SRCCOPY).is_ok();
        ReleaseDC(None, screen);
        // GDI мог отложить копирование — до чтения пикселей оно должно завершиться
        let _ = GdiFlush();
        ok.then_some(shot)
    }
}
