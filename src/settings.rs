//! Параметры браузера: хранятся в %LOCALAPPDATA%\Violet\settings.ini
//! (простой формат «ключ = значение», можно править руками).
//!
//! Как добавить параметр:
//! 1. поле в `Settings` + значение по умолчанию в `Default`;
//! 2. строка в `load` и `save`;
//! 3. строка в разделе окна параметров (settings_ui.rs, `rows`) и обработка в `apply`.

use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Search {
    Google,
    Yandex,
    DuckDuckGo,
    Bing,
}

impl Search {
    pub const ALL: [Search; 4] = [Search::Google, Search::Yandex, Search::DuckDuckGo, Search::Bing];

    pub fn name(self) -> &'static str {
        match self {
            Search::Google => "Google",
            Search::Yandex => "Яндекс",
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
    pub fn placeholder(self) -> String {
        format!("Поиск в {} или адрес сайта", self.name())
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

    pub fn name(self) -> &'static str {
        match self {
            AnimSpeed::Slow => "Плавнее",
            AnimSpeed::Normal => "Обычно",
            AnimSpeed::Fast => "Быстрее",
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

#[derive(Clone, Debug)]
pub struct Settings {
    pub search: Search,
    /// Сколько минут после закрытия параметров открывать тот же раздел (0 — всегда «Общие»)
    pub remember_minutes: u32,
    /// Скрытые вкладки отдают память системе
    pub save_memory: bool,
    pub anim_speed: AnimSpeed,
    /// Размытие браузера за окном параметров, 0–100 %
    pub backdrop_blur: u32,
    /// При запуске открывать вкладки прошлого сеанса
    pub restore_tabs: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { search: Search::Google, remember_minutes: 5, save_memory: true, anim_speed: AnimSpeed::Normal, backdrop_blur: 100, restore_tabs: true }
    }
}

pub const REMEMBER_MAX: u32 = 60;

fn path() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA").ok().map(|p| PathBuf::from(p).join("Violet").join("settings.ini"))
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Self::default();
        let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else { return s };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "search" => {
                    if let Some(e) = Search::ALL.into_iter().find(|e| e.key() == v) {
                        s.search = e;
                    }
                }
                "remember_minutes" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.remember_minutes = n.min(REMEMBER_MAX);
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
                _ => {}
            }
        }
        s
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = format!(
            "# Параметры Violet\n\
             search = {}\n\
             remember_minutes = {}\n\
             save_memory = {}\n\
             anim_speed = {}\n\
             backdrop_blur = {}\n\
             restore_tabs = {}\n",
            self.search.key(),
            self.remember_minutes,
            self.save_memory,
            self.anim_speed.key(),
            self.backdrop_blur,
            self.restore_tabs,
        );
        let _ = std::fs::write(p, text);
    }
}
