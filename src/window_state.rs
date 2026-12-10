//! Положение и состояние окна между запусками: %LOCALAPPDATA%\Violet\window.ini
//! Храним «обычный» прямоугольник окна (как его отдаёт GetWindowPlacement) и флаг «развёрнуто».

use std::path::PathBuf;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SetWindowPlacement,
    WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
};

pub struct WindowState {
    pub rect: RECT,
    pub maximized: bool,
}

fn path() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA").ok().map(|p| PathBuf::from(p).join("Violet").join("window.ini"))
}

impl WindowState {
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
        let rect = RECT { left: l?, top: t?, right: r?, bottom: b? };
        (rect.right > rect.left && rect.bottom > rect.top).then_some(Self { rect, maximized })
    }

    /// Снимок текущего окна. Свёрнутое окно запоминаем таким, каким оно было до сворачивания.
    pub fn capture(hwnd: HWND) -> Option<Self> {
        let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        unsafe { GetWindowPlacement(hwnd, &mut wp).ok()? };
        let cmd = wp.showCmd as i32;
        let maximized = cmd == SW_SHOWMAXIMIZED.0
            || (cmd == SW_SHOWMINIMIZED.0 && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);
        Some(Self { rect: wp.rcNormalPosition, maximized })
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

    /// Задаёт «обычный» прямоугольник, не показывая окно.
    /// Если он целиком за пределами экранов (монитор отключили), Windows сама вернёт окно на экран.
    pub fn apply_rect(&self, hwnd: HWND) {
        let wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            showCmd: SW_HIDE.0 as u32,
            rcNormalPosition: self.rect,
            ..Default::default()
        };
        unsafe {
            let _ = SetWindowPlacement(hwnd, &wp);
        }
    }
}
