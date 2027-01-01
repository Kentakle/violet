//! Положение и состояние окна между запусками (`window.ini` в каталоге профиля).
//! Храним «обычный» прямоугольник окна и флаг «развёрнуто».

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub struct WindowState {
    pub rect: WindowRect,
    pub maximized: bool,
}

fn path() -> Option<PathBuf> {
    crate::platform::data_file("window.ini")
}

impl WindowState {
    /// Смещает неразвёрнутое окно на `(dx, dy)` (для нового окна инкогнито поверх обычного).
    pub fn cascaded(mut self, dx: i32, dy: i32) -> Self {
        if !self.maximized {
            self.rect.left += dx;
            self.rect.right += dx;
            self.rect.top += dy;
            self.rect.bottom += dy;
        }
        self
    }

    pub fn load() -> Option<Self> {
        let text = std::fs::read_to_string(path()?).ok()?;
        let (mut l, mut t, mut r, mut b, mut maximized) = (None, None, None, None, false);
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "left" => l = v.parse().ok(),
                "top" => t = v.parse().ok(),
                "right" => r = v.parse().ok(),
                "bottom" => b = v.parse().ok(),
                "maximized" => maximized = v == "true",
                _ => {}
            }
        }
        let rect = WindowRect { left: l?, top: t?, right: r?, bottom: b? };
        (rect.right > rect.left && rect.bottom > rect.top).then_some(Self { rect, maximized })
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let r = self.rect;
        let text = format!(
            "# Окно Violet\nleft = {}\ntop = {}\nright = {}\nbottom = {}\nmaximized = {}\n",
            r.left, r.top, r.right, r.bottom, self.maximized
        );
        let _ = std::fs::write(p, text);
    }

    #[cfg(target_os = "windows")]
    pub fn capture(hwnd: windows::Win32::Foundation::HWND) -> Option<Self> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowPlacement, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, WINDOWPLACEMENT,
            WPF_RESTORETOMAXIMIZED,
        };
        let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        unsafe { GetWindowPlacement(hwnd, &mut wp).ok()? };
        let cmd = wp.showCmd as i32;
        let maximized = cmd == SW_SHOWMAXIMIZED.0
            || (cmd == SW_SHOWMINIMIZED.0 && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);
        let r = wp.rcNormalPosition;
        Some(Self {
            rect: WindowRect { left: r.left, top: r.top, right: r.right, bottom: r.bottom },
            maximized,
        })
    }

    #[cfg(target_os = "windows")]
    pub fn apply_rect(&self, hwnd: windows::Win32::Foundation::HWND) {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SetWindowPlacement, WINDOWPLACEMENT};
        let r = self.rect;
        let wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: SW_HIDE.0 as u32,
            rcNormalPosition: RECT { left: r.left, top: r.top, right: r.right, bottom: r.bottom },
            ..Default::default()
        };
        unsafe {
            let _ = SetWindowPlacement(hwnd, &wp);
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn capture_window(window: &winit::window::Window) -> Option<Self> {
        let pos = window.outer_position().ok()?;
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let scale = window.scale_factor().max(0.5);
        let lx = (pos.x as f64 / scale).round() as i32;
        let ly = (pos.y as f64 / scale).round() as i32;
        let lw = (size.width as f64 / scale).round() as i32;
        let lh = (size.height as f64 / scale).round() as i32;
        Some(Self {
            rect: WindowRect { left: lx, top: ly, right: lx + lw, bottom: ly + lh },
            maximized: window.is_maximized(),
        })
    }

    #[cfg(not(target_os = "windows"))]
    pub fn apply_to_window(&self, window: &winit::window::Window) {
        use winit::dpi::{LogicalPosition, LogicalSize};
        let w = (self.rect.right - self.rect.left).clamp(640, 8192) as u32;
        let h = (self.rect.bottom - self.rect.top).clamp(480, 4320) as u32;
        let _ = window.request_inner_size(LogicalSize::new(w, h));
        window.set_outer_position(LogicalPosition::new(self.rect.left, self.rect.top));
    }
}
