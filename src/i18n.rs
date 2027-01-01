//! Локализация интерфейса Violet: русский и английский языки.

use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(test)]
const HOME_HTML_TEMPLATE: &str = include_str!("home.html");

/// Язык интерфейса браузера.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Lang {
    #[default]
    Ru,
    En,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::Ru, Lang::En];

    /// Самоназвание языка (одинаково при любом активном языке интерфейса, чтобы пользователь
    /// всегда мог узнать и вернуть нужный язык).
    pub const fn name(self) -> &'static str {
        match self {
            Lang::Ru => "Русский",
            Lang::En => "English",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Lang::Ru => "ru",
            Lang::En => "en",
        }
    }

    pub const fn bcp47(self) -> &'static str {
        match self {
            Lang::Ru => "ru-RU",
            Lang::En => "en-US",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "ru" => Some(Lang::Ru),
            "en" => Some(Lang::En),
            _ => None,
        }
    }

    /// Возвращает значение для текущего языка.
    pub const fn pick<T: Copy>(self, ru: T, en: T) -> T {
        match self {
            Lang::Ru => ru,
            Lang::En => en,
        }
    }
}

/// Текущий язык интерфейса для фоновых коллбэков (например, перехват загрузок `.crx`),
/// которым не передаётся `&Settings` напрямую.
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set_current(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::Ru,
    }
}

pub const fn tab_home(lang: Lang) -> &'static str {
    lang.pick("Главная", "Home")
}

pub const fn tab_incognito(lang: Lang) -> &'static str {
    lang.pick("Инкогнито", "Incognito")
}

pub const fn tab_loading(lang: Lang) -> &'static str {
    lang.pick("Загрузка…", "Loading…")
}

pub const fn search_results_title(lang: Lang) -> &'static str {
    lang.pick("Результаты поиска", "Search results")
}

pub fn no_results(lang: Lang, query: &str) -> String {
    match lang {
        Lang::Ru => format!("Ничего не нашлось по запросу «{query}»"),
        Lang::En => format!("No results for \"{query}\""),
    }
}

/// HTML встроенной домашней страницы для выбранного языка (базовая заглушка без состояния).
#[cfg(test)]
pub fn home_html(lang: Lang) -> String {
    let fallback_state = format!(
        "{{\"lang\":\"{}\",\"settings\":{{}},\"palette\":[],\"has_unlocked\":false,\"items\":[],\"open_tabs\":[]}}",
        lang.key()
    );
    HOME_HTML_TEMPLATE
        .replace("{{LANG}}", lang.key())
        .replace("{{TITLE}}", tab_home(lang))
        .replace("{{IPC_TOKEN}}", "\"\"")
        .replace("{{INITIAL_STATE}}", &fallback_state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_keys_and_names_roundtrip() {
        for lang in Lang::ALL {
            assert_eq!(Lang::from_key(lang.key()), Some(lang));
            assert!(!lang.name().is_empty());
            assert!(!lang.bcp47().is_empty());
        }
        assert_eq!(Lang::from_key("fr"), None);
    }

    #[test]
    fn home_html_renders_both_languages_without_placeholders() {
        let ru = home_html(Lang::Ru);
        assert!(!ru.contains("{{"));
        assert!(ru.contains(r#"<html lang="ru">"#));
        assert!(ru.contains("<title>Главная</title>"));
        assert!(!ru.contains("class=\"hint\""));

        let en = home_html(Lang::En);
        assert!(!en.contains("{{"));
        assert!(en.contains(r#"<html lang="en">"#));
        assert!(en.contains("<title>Home</title>"));
        assert!(!en.contains("class=\"hint\""));
    }
}
