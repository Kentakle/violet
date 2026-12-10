//! Вкладки прошлого сеанса: %LOCALAPPDATA%\Violet\session.ini
//! Строки «tab = адрес<TAB>заголовок» по порядку и «active = номер». Пустой адрес — «Главная».

use std::path::PathBuf;

pub struct SavedTab {
    pub url: String,
    pub title: String,
}

pub struct Session {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
}

fn path() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA").ok().map(|p| PathBuf::from(p).join("Violet").join("session.ini"))
}

/// Табуляции и переводы строк сломали бы формат
fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_string()
}

impl Session {
    pub fn load() -> Option<Self> {
        let text = std::fs::read_to_string(path()?).ok()?;
        let mut s = Session { tabs: Vec::new(), active: 0 };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "tab" => {
                    let (url, title) = v.split_once('\t').unwrap_or((v, ""));
                    s.tabs.push(SavedTab { url: url.trim().to_string(), title: title.trim().to_string() });
                }
                "active" => s.active = v.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
        if s.tabs.is_empty() {
            return None;
        }
        s.active = s.active.min(s.tabs.len() - 1);
        Some(s)
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut text = format!("# Вкладки Violet\nactive = {}\n", self.active);
        for t in &self.tabs {
            text.push_str(&format!("tab = {}\t{}\n", clean(&t.url), clean(&t.title)));
        }
        let _ = std::fs::write(p, text);
    }

    pub fn clear() {
        if let Some(p) = path() {
            let _ = std::fs::remove_file(p);
        }
    }
}
