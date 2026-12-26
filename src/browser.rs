//! Состояние интерфейса: вкладки, адресная строка, кнопки.
//! Раскладка в логических пикселях (×scale → физические при отрисовке).

use std::time::Instant;

use glyphon::FontSystem;
use winit::window::ResizeDirection;
use wry::WebView;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::gfx::{Label, Quad, Text};
use crate::settings::ToolbarButton;
use crate::site_permissions::{CertErrorInfo, ConnectionSecurity};
use crate::theme::{self, Rgba, mix, with_alpha};

pub const STRIP_H: f32 = 38.0;
pub const TOOLBAR_H: f32 = 44.0;
pub const TOP_H: f32 = STRIP_H + TOOLBAR_H;
/// Отступ вокруг страницы, когда окно не развёрнуто — за него можно тянуть размер окна
pub const PAD: f32 = 5.0;

const CTRL_W: f32 = 46.0;
const TAB_X0: f32 = 8.0;
const TAB_Y: f32 = 5.0;
const TAB_H: f32 = 28.0;
const TAB_GAP: f32 = 4.0;
const TAB_MAX: f32 = 224.0;
const TAB_MIN: f32 = 44.0;
const NEW_BTN: f32 = 28.0;
const NAV_BTN: f32 = 32.0;
const FIELD_X: f32 = 8.0 + 3.0 * (NAV_BTN + 4.0) + 6.0;
const FIELD_PAD: f32 = 14.0;
/// Метка активной вкладки: полуширина и скорости краёв (ω пружин, 1/с).
/// Передний (по ходу движения) край быстрее заднего.
const IND_HALF: f32 = 16.0;
const IND_LEAD: f32 = 28.0;
const IND_TRAIL: f32 = 18.0;
/// Пружина ширины и зазора вкладок (ω, 1/с): плавный разгон и остановка без рывков.
const TAB_OMEGA: f32 = 26.0;
const TAB_WIDTH_EPS: f32 = 0.05;
const TAB_OPEN_EPS: f32 = 0.0005;
const TAB_FADE_W: f32 = 18.0;
/// Доля ширины плитки вкладки для верхней центральной линии подсветки угасания
pub const TAB_TRACE_WIDTH_FRAC: f32 = 0.95;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Btn {
    Back = 0,
    Forward,
    Reload,
    NewTab,
    Min,
    Max,
    Close,
}
const BTN_COUNT: usize = 7;
const ALL_BTNS: [Btn; BTN_COUNT] = [
    Btn::Back,
    Btn::Forward,
    Btn::Reload,
    Btn::NewTab,
    Btn::Min,
    Btn::Max,
    Btn::Close,
];

/// Иконка безопасности/сведений о странице в левой части адресной строки.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SiteIconKind {
    #[default]
    Internal,
    Secure,
    Insecure,
    CertError,
    LocalFile,
}

impl SiteIconKind {
    pub fn from_security(sec: &ConnectionSecurity) -> Self {
        match sec {
            ConnectionSecurity::Secure => SiteIconKind::Secure,
            ConnectionSecurity::InsecureHttp => SiteIconKind::Insecure,
            ConnectionSecurity::CertError(_) => SiteIconKind::CertError,
            ConnectionSecurity::LocalFile => SiteIconKind::LocalFile,
            ConnectionSecurity::Internal => SiteIconKind::Internal,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Nothing,
    Caption,
    Resize(ResizeDirection),
    Tab(u64),
    TabClose(u64),
    Button(Btn),
    ToolbarButton(ToolbarButton),
    SiteInfo,
    Address,
    SavePromptAccept,
    SavePromptDismiss,
}

/// Действие средней кнопки мыши (срабатывает при отпускании на том же элементе)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MiddleAction {
    CloseTab(u64),
    NewTab,
}

impl Hit {
    /// Действие средней кнопки мыши: по вкладке — закрыть, по пустому месту полосы — новая вкладка
    pub fn middle_action(self) -> Option<MiddleAction> {
        match self {
            Self::Tab(id) | Self::TabClose(id) => Some(MiddleAction::CloseTab(id)),
            Self::Caption => Some(MiddleAction::NewTab),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct R {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}
impl R {
    fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
    fn px(&self, s: f32) -> [f32; 4] {
        [self.x * s, self.y * s, self.w * s, self.h * s]
    }
}

/// Состояние первичного показа вкладки: пока внутренние окна WebView2
/// (`Chrome_WidgetWin_1`, `Intermediate D3D Window`) не примут размер страницы,
/// контейнер обрезан пустым `SetWindowRgn` (оставаясь `WS_VISIBLE`, чтобы
/// Chromium полноценно инициализировал и переразмерил D3D-поверхность за кадром).
#[derive(Default)]
pub struct TabReveal {
    /// Вкладка прошла первичную инициализацию и уже была показана
    pub ready: bool,
    /// Контейнер `WRY_WEBVIEW` сейчас обрезан пустым регионом `SetWindowRgn`
    pub clipped: bool,
    /// Ждать завершения загрузки встроенной «Главной» перед снятием обрезки
    pub wait_load: bool,
    /// Момент начала активного ожидания показа (для отсчёта таймаута)
    pub since: Option<Instant>,
    /// Отложенный возврат полной ширины после 1px-толчка `Intermediate D3D Window`
    pub nudge_restore_at: Option<Instant>,
    /// Время последнего завершения 1px-толчка (пауза между попытками и стабилизация кадра)
    pub last_nudge: Option<Instant>,
    /// Число выполненных попыток 1px-толчка
    pub nudge_count: u8,
    /// Если при снятии обрезки `Intermediate D3D Window` ещё не появился (холодный старт GPU),
    /// недолго присматриваем за ним, чтобы переразмерить при позднем появлении в половинном размере
    pub watch_d3d_until: Option<Instant>,
}

pub struct Tab {
    pub id: u64,
    pub webview: WebView,
    pub title: String,
    pub url: String,
    pub loading: bool,
    label: Label,
    width: Spring,
    /// Присутствие вкладки (0..1): плавно растит/схлопывает зазор и прозрачность,
    /// независимо от изменения `target_w` при открытии/закрытии других вкладок
    open: Spring,
    /// Плавное резервирование места под кнопку закрытия (0..1); при закрытии замораживается
    close_slot: Anim,
    hover: Anim,
    close_hover: Anim,
    active: Anim,
    /// Интенсивность верхней подсветки угасающей вкладки (0..1)
    trace: Anim,
    pub closing: bool,
    /// Восстановленная вкладка ещё не загружена: адрес откроется при первом переходе на неё
    /// (пустой — «Главная»)
    pub pending: Option<String>,
    /// Ошибка TLS-сертификата на этой вкладке (сбрасывается при переходе на другой хост)
    pub cert_error: Option<CertErrorInfo>,
    pub reveal: TabReveal,
    x: f32,
}

/// Метка активной вкладки.
/// Края держатся за саму вкладку: поехала вкладка (раскладка, размер окна) — метка
/// едет с ней кадр в кадр. Переход на другую вкладку — это смещения краёв на пружинах,
/// гаснущие к нулю. Передний край быстрее заднего: метка вытягивается по ходу движения
/// и подтягивается следом — сплошная полоска, а не быстро летящий короткий штрих,
/// который глаз видит «двоящимся».
struct Indicator {
    /// Вкладка, за которую держится метка (0 — ещё ни за какую)
    tab: u64,
    /// Гасит догоняющее движение самой вкладки (её раскладка ещё анимируется), чтобы
    /// переход шёл прямо туда, где вкладка окажется. Та же пружина (`TAB_OMEGA`), что и раскладка.
    settle: Spring,
    /// Смещения левого и правого края от их мест под вкладкой
    left: Spring,
    right: Spring,
    half: Anim,
    /// Края в последнем кадре, логические пиксели
    edges: (f32, f32),
}

/// Адресная строка
pub struct Field {
    pub text: String,
    pub cursor: usize,
    pub all_selected: bool,
    pub focused: bool,
    focus: Anim,
    hover: Anim,
    label: Label,
    scroll: f32,
    pub blink_epoch: std::time::Instant,
}

impl Field {
    pub fn focus_with(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.text.len();
        self.all_selected = true;
        self.focused = true;
        self.blink_epoch = std::time::Instant::now();
    }
    pub fn blur(&mut self) {
        self.focused = false;
        self.all_selected = false;
    }
    pub fn insert(&mut self, s: &str) {
        if self.all_selected {
            self.text.clear();
            self.cursor = 0;
            self.all_selected = false;
        }
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
        self.blink_epoch = std::time::Instant::now();
    }
    pub fn backspace(&mut self, word: bool) {
        if self.all_selected {
            self.text.clear();
            self.cursor = 0;
            self.all_selected = false;
            return;
        }
        let start = if word { self.word_left() } else { self.prev_char() };
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.blink_epoch = std::time::Instant::now();
    }
    pub fn delete(&mut self) {
        if self.all_selected {
            self.backspace(false);
            return;
        }
        if self.cursor < self.text.len() {
            let end = self.next_char();
            self.text.replace_range(self.cursor..end, "");
        }
        self.blink_epoch = std::time::Instant::now();
    }
    pub fn move_to(&mut self, i: usize) {
        self.all_selected = false;
        self.cursor = i.min(self.text.len());
        self.blink_epoch = std::time::Instant::now();
    }
    pub fn prev_char(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(i, _)| i)
    }
    pub fn next_char(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }
    pub fn word_left(&self) -> usize {
        let t = &self.text[..self.cursor];
        let trimmed = t.trim_end_matches(|c: char| !c.is_alphanumeric());
        trimmed.rfind(|c: char| !c.is_alphanumeric()).map_or(0, |i| i + 1)
    }
    pub fn word_right(&self) -> usize {
        let t = &self.text[self.cursor..];
        let skip = t.len() - t.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let rest = &t[skip..];
        self.cursor + skip + rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len())
    }
}

pub struct Browser {
    pub tabs: Vec<Tab>,
    /// WebView закрытых вкладок: уничтожаем после завершения анимаций, чтобы синхронный
    /// COM/Win32 `Drop` не вызывал микрофриз в конце закрытия вкладки.
    retired: Vec<WebView>,
    pub active: u64,
    /// История посещения открытых вкладок (от самой недавней в начале к старым)
    visit_history: Vec<u64>,
    pub tab_traces_enabled: bool,
    pub tab_trace_limit: usize,
    pub tab_trace_color: Rgba,
    next_id: u64,
    pub field: Field,
    btn_hover: [Anim; BTN_COUNT],
    btn_press: [Anim; BTN_COUNT],
    /// Настраиваемые кнопки справа от адресной строки в порядке отображения (по умолчанию — пусто)
    pub toolbar_buttons: Vec<ToolbarButton>,
    tb_hover: [Anim; ToolbarButton::COUNT],
    tb_press: [Anim; ToolbarButton::COUNT],
    pub pressed: Option<Hit>,
    pub middle_pressed: Option<MiddleAction>,
    pub hover: Hit,
    /// Метка активной вкладки
    ind: Indicator,
    load_vis: Anim,
    /// Полоса вкладок (ширины, зазоры, метка) ещё в движении
    strip_busy: bool,
    /// Идут конечные анимации интерфейса (без учёта бесконечного блика загрузки страницы)
    ui_busy: bool,
    // Иконки
    ic_back: Label,
    ic_fwd: Label,
    ic_reload: Label,
    ic_add: Label,
    tb_icons: [Label; ToolbarButton::COUNT],
    ic_min: Label,
    ic_max: Label,
    ic_restore: Label,
    ic_close: Label,
    ic_tab_close: Label,
    ic_lock: Label,
    ic_warn: Label,
    ic_info: Label,
    /// Кнопка сведений о странице (замок в левой части адресной строки)
    pub site_icon: SiteIconKind,
    pub site_perms_active: bool,
    pub site_perm_pending: bool,
    pub site_info_open: bool,
    site_info_hover: Anim,
    site_info_press: Anim,
    /// Индикатор на кнопке паролей: есть совпадения для открытого сайта
    pub passwords_matched: bool,
    /// Хранилище разблокировано
    pub passwords_unlocked: bool,
    /// Нативная плашка «Сохранить / Обновить пароль» в панели инструментов
    save_prompt_text: Option<String>,
    save_prompt_label: Label,
    save_prompt_hover: Anim,
    save_dismiss_hover: Anim,
    scale: f32,
    pub maximized: bool,
    /// Логический размер окна
    pub size: (f32, f32),
    /// Подсказка в пустой адресной строке (зависит от поисковика)
    pub placeholder: String,
}

/// Как показывать URL в неактивной адресной строке
pub fn display_url(url: &str) -> &str {
    let u = url.strip_prefix("https://").unwrap_or(url);
    let u = u.strip_prefix("www.").unwrap_or(u);
    u.strip_suffix('/').unwrap_or(u)
}

/// Домашняя страница не показывает адрес
pub fn is_home(url: &str) -> bool {
    url.is_empty() || url.starts_with("about:") || url.starts_with("data:")
}

impl Browser {
    pub fn new(fs: &mut FontSystem, scale: f32) -> Self {
        let s = scale;
        Self {
            tabs: Vec::new(),
            retired: Vec::new(),
            active: 0,
            visit_history: Vec::new(),
            tab_traces_enabled: true,
            tab_trace_limit: crate::settings::TAB_TRACE_DEFAULT_LIMIT as usize,
            tab_trace_color: theme::ACCENT,
            next_id: 1,
            field: Field {
                text: String::new(),
                cursor: 0,
                all_selected: false,
                focused: false,
                focus: Anim::new(0.0, FAST),
                hover: Anim::new(0.0, FAST),
                label: Label::new(fs, 13.5),
                scroll: 0.0,
                blink_epoch: std::time::Instant::now(),
            },
            btn_hover: [Anim::new(0.0, FAST); BTN_COUNT],
            btn_press: [Anim::new(0.0, FAST * 1.5); BTN_COUNT],
            toolbar_buttons: Vec::new(),
            tb_hover: [Anim::new(0.0, FAST); ToolbarButton::COUNT],
            tb_press: [Anim::new(0.0, FAST * 1.5); ToolbarButton::COUNT],
            pressed: None,
            middle_pressed: None,
            hover: Hit::Nothing,
            ind: Indicator {
                tab: 0,
                settle: Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS),
                left: Spring::new(0.0, IND_LEAD),
                right: Spring::new(0.0, IND_LEAD),
                half: Anim::new(IND_HALF, NORMAL),
                edges: (0.0, 0.0),
            },
            load_vis: Anim::new(0.0, 8.0),
            strip_busy: false,
            ui_busy: false,
            ic_back: Label::icon(fs, 14.0, "\u{E72B}", s),
            ic_fwd: Label::icon(fs, 14.0, "\u{E72A}", s),
            ic_reload: Label::icon(fs, 13.0, "\u{E72C}", s),
            ic_add: Label::icon(fs, 12.0, "\u{E710}", s),
            tb_icons: std::array::from_fn(|i| {
                let b = ToolbarButton::ALL[i];
                Label::icon(fs, b.icon_size(), b.icon(), s)
            }),
            ic_min: Label::icon(fs, 10.0, "\u{E921}", s),
            ic_max: Label::icon(fs, 10.0, "\u{E922}", s),
            ic_restore: Label::icon(fs, 10.0, "\u{E923}", s),
            ic_close: Label::icon(fs, 10.0, "\u{E8BB}", s),
            ic_tab_close: Label::icon(fs, 8.0, "\u{E8BB}", s),
            ic_lock: Label::icon(fs, 13.0, "\u{E72E}", s),
            ic_warn: Label::icon(fs, 13.0, "\u{E7BA}", s),
            ic_info: Label::icon(fs, 13.0, "\u{E946}", s),
            site_icon: SiteIconKind::Internal,
            site_perms_active: false,
            site_perm_pending: false,
            site_info_open: false,
            site_info_hover: Anim::new(0.0, FAST),
            site_info_press: Anim::new(0.0, FAST * 1.5),
            passwords_matched: false,
            passwords_unlocked: false,
            save_prompt_text: None,
            save_prompt_label: Label::new(fs, 12.0),
            save_prompt_hover: Anim::new(0.0, FAST),
            save_dismiss_hover: Anim::new(0.0, FAST),
            scale,
            maximized: false,
            size: (1280.0, 800.0),
            placeholder: String::new(),
        }
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_tab(&mut self, fs: &mut FontSystem, id: u64, webview: WebView, title: &str) {
        let mut label = Label::new(fs, 12.5);
        label.set(fs, title, self.scale);
        let x = self.tabs_end();
        let open_count = self.tabs.iter().filter(|t| !t.closing).count() + 1;
        let close_slot = if self.tab_target_w_for(open_count) > 72.0 { 1.0 } else { 0.0 };
        self.tabs.push(Tab {
            id,
            webview,
            title: title.to_string(),
            url: String::new(),
            loading: false,
            label,
            width: Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS),
            open: Spring::new(0.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS),
            close_slot: Anim::new(close_slot, FAST),
            hover: Anim::new(0.0, FAST),
            close_hover: Anim::new(0.0, FAST),
            active: Anim::new(0.0, FAST),
            trace: Anim::new(0.0, NORMAL),
            closing: false,
            pending: None,
            cert_error: None,
            reveal: TabReveal::default(),
            x,
        });
    }

    pub fn strip_busy(&self) -> bool {
        self.strip_busy
    }

    pub fn ui_busy(&self) -> bool {
        self.ui_busy
    }

    pub fn has_retired(&self) -> bool {
        !self.retired.is_empty()
    }

    pub fn drop_retired(&mut self) {
        self.retired.clear();
    }

    pub fn press_middle(&mut self, hit: Hit) {
        self.middle_pressed = hit.middle_action();
    }

    pub fn release_middle(&mut self, hit: Hit) -> Option<MiddleAction> {
        let pressed = self.middle_pressed.take()?;
        (hit.middle_action() == Some(pressed)).then_some(pressed)
    }

    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }
    pub fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tab(self.active)
    }
    pub fn open_ids(&self) -> Vec<u64> {
        self.tabs.iter().filter(|t| !t.closing).map(|t| t.id).collect()
    }

    /// Обновляет параметры механики угасания вкладок (вкл/выкл, максимум, цвет)
    pub fn set_tab_trace_config(&mut self, enabled: bool, limit: u32, color: u32) {
        self.tab_traces_enabled = enabled;
        self.tab_trace_limit = limit as usize;
        self.tab_trace_color = theme::from_rgb(color);
    }

    /// Обновляет набор и порядок настраиваемых кнопок справа от адресной строки
    pub fn set_toolbar_buttons(&mut self, buttons: &[ToolbarButton]) {
        self.toolbar_buttons.clear();
        for &b in buttons {
            if !self.toolbar_buttons.contains(&b) {
                self.toolbar_buttons.push(b);
            }
        }
        if let Hit::ToolbarButton(b) = self.hover
            && !self.toolbar_buttons.contains(&b)
        {
            self.hover = Hit::Nothing;
        }
        if let Some(Hit::ToolbarButton(b)) = self.pressed
            && !self.toolbar_buttons.contains(&b)
        {
            self.pressed = None;
        }
        for tb in ToolbarButton::ALL {
            if !self.toolbar_buttons.contains(&tb) {
                let i = tb.index();
                self.tb_hover[i].snap(0.0);
                self.tb_press[i].snap(0.0);
            }
        }
    }

    /// Делает вкладку активной и переносит её в начало истории посещений (MRU)
    pub fn record_active_tab(&mut self, id: u64) {
        self.active = id;
        if self.visit_history.first().copied() != Some(id) {
            self.visit_history.retain(|&x| x != id);
            self.visit_history.insert(0, id);
        }
    }

    /// Удаляет закрытую вкладку из истории угасания, чтобы она не занимала слот следа
    pub fn forget_tab_trace(&mut self, id: u64) {
        self.visit_history.retain(|&x| x != id);
    }

    /// Целевая интенсивность подсветки угасания для вкладки (0.0 — не подсвечивается)
    #[cfg(test)]
    pub fn tab_trace_target(&self, id: u64, closing: bool) -> f32 {
        trace_target_for(
            &self.visit_history,
            self.active,
            self.tab_traces_enabled,
            self.tab_trace_limit,
            id,
            closing,
        )
    }

    pub fn set_scale(&mut self, fs: &mut FontSystem, scale: f32) {
        self.scale = scale;
        for l in [
            &mut self.ic_back,
            &mut self.ic_fwd,
            &mut self.ic_reload,
            &mut self.ic_add,
            &mut self.ic_min,
            &mut self.ic_max,
            &mut self.ic_restore,
            &mut self.ic_close,
            &mut self.ic_tab_close,
            &mut self.ic_lock,
            &mut self.ic_warn,
            &mut self.ic_info,
        ] {
            let t = l.text().to_string();
            l.set(fs, &t, scale);
        }
        for l in &mut self.tb_icons {
            let t = l.text().to_string();
            l.set(fs, &t, scale);
        }
        for t in &mut self.tabs {
            t.label.set(fs, &t.title, scale);
        }
        if let Some(txt) = &self.save_prompt_text {
            self.save_prompt_label.set(fs, txt, scale);
        }
    }

    pub fn set_save_prompt(&mut self, fs: &mut FontSystem, text: Option<String>) {
        if self.save_prompt_text == text {
            return;
        }
        if let Some(t) = &text {
            self.save_prompt_label.set(fs, t, self.scale);
        }
        self.save_prompt_text = text;
    }

    pub fn set_title(&mut self, fs: &mut FontSystem, id: u64, title: &str) {
        let scale = self.scale;
        if let Some(t) = self.tab_mut(id) {
            t.title = title.to_string();
            t.label.set(fs, title, scale);
        }
    }

    // ─────────── Геометрия ───────────

    fn tab_target_w_for(&self, count: usize) -> f32 {
        let n = count.max(1) as f32;
        let avail = self.size.0 - TAB_X0 - 3.0 * CTRL_W - NEW_BTN - 24.0;
        (avail / n - TAB_GAP).clamp(TAB_MIN, TAB_MAX)
    }

    fn tab_target_w(&self) -> f32 {
        let n = self.tabs.iter().filter(|t| !t.closing).count();
        self.tab_target_w_for(n)
    }

    /// Правый край полосы вкладок (включая зазор после последней вкладки) — точка для кнопки «+».
    /// Непрерывен при открытии и полном схлопывании крайней правой вкладки.
    fn tabs_end(&self) -> f32 {
        self.tabs.last().map_or(TAB_X0, |t| t.x + tab_slot_advance(t.width.value, t.open.value))
    }

    fn btn_rect(&self, b: Btn) -> R {
        let w = self.size.0;
        let ny = STRIP_H + (TOOLBAR_H - NAV_BTN) * 0.5;
        match b {
            Btn::Back => R { x: 8.0, y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::Forward => R { x: 8.0 + NAV_BTN + 4.0, y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::Reload => R { x: 8.0 + 2.0 * (NAV_BTN + 4.0), y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::NewTab => R { x: self.tabs_end(), y: TAB_Y, w: NEW_BTN, h: TAB_H },
            Btn::Min => R { x: w - 3.0 * CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
            Btn::Max => R { x: w - 2.0 * CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
            Btn::Close => R { x: w - CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
        }
    }

    fn toolbar_btn_rect(&self, pos: usize) -> R {
        let n = self.toolbar_buttons.len();
        let ny = STRIP_H + (TOOLBAR_H - NAV_BTN) * 0.5;
        let step = NAV_BTN + 4.0;
        let total_w = n as f32 * NAV_BTN + n.saturating_sub(1) as f32 * 4.0;
        let x0 = self.size.0 - 8.0 - total_w;
        R { x: x0 + pos as f32 * step, y: ny, w: NAV_BTN, h: NAV_BTN }
    }

    /// Правый край области адресной строки (и плашки сохранения пароля)
    fn right_area_limit(&self) -> f32 {
        if self.toolbar_buttons.is_empty() {
            self.size.0 - 8.0
        } else {
            self.toolbar_btn_rect(0).x - 6.0
        }
    }

    fn save_prompt_rects(&self) -> Option<(R, R)> {
        self.save_prompt_text.as_ref()?;
        let limit = self.right_area_limit();
        let h = 28.0;
        let y = STRIP_H + (TOOLBAR_H - h) * 0.5;
        let dismiss_w = 24.0;
        let label_w = (self.save_prompt_label.width() / self.scale).clamp(64.0, 210.0);
        let accept_w = label_w + 20.0;
        let total_w = accept_w + dismiss_w + 2.0;
        let max_avail = (limit - FIELD_X - 140.0).max(0.0);
        if total_w > max_avail {
            return None;
        }
        let x0 = limit - total_w;
        Some((
            R { x: x0, y, w: accept_w, h },
            R { x: x0 + accept_w + 2.0, y, w: dismiss_w, h },
        ))
    }

    fn field_rect(&self) -> R {
        let h = 32.0;
        let right = match self.save_prompt_rects() {
            Some((acc, _)) => acc.x - 6.0,
            None => self.right_area_limit(),
        };
        R { x: FIELD_X, y: STRIP_H + (TOOLBAR_H - h) * 0.5, w: (right - FIELD_X).max(80.0), h }
    }

    /// Кнопка сведений о странице (замок/предупреждение/инфо) в левой части адресной строки.
    fn site_info_rect(&self) -> R {
        let fr = self.field_rect();
        R { x: fr.x + 4.0, y: fr.y + 4.0, w: 26.0, h: fr.h - 8.0 }
    }

    /// Левый край текста внутри адресной строки (после кнопки сведений о странице).
    fn field_text_left(&self) -> f32 {
        self.field_rect().x + 36.0
    }

    /// Точка привязки всплывающего окна «Сведения о странице» (x, y в логических пикселях).
    pub fn site_info_anchor(&self) -> (f32, f32) {
        let fr = self.field_rect();
        (fr.x, fr.y + fr.h + 4.0)
    }

    fn tab_rect(t: &Tab) -> R {
        R { x: t.x, y: TAB_Y, w: t.width.value.max(0.0), h: TAB_H }
    }

    /// Зона, где вкладка ловит курсор. Шире самой вкладки: по высоте — вся полоса,
    /// а у развёрнутого окна — до самого верхнего пикселя экрана (и первая вкладка —
    /// до левого края), чтобы можно было с размаху «упереть» мышь в край.
    fn tab_hit_rect(&self, t: &Tab, first: bool) -> R {
        // У обычного окна верхние пиксели — растягивание окна
        let top = if self.maximized { 0.0 } else { 4.0 };
        let mut x = t.x - TAB_GAP * 0.5;
        if first && self.maximized {
            x = 0.0;
        }
        let right = t.x + t.width.value + TAB_GAP * 0.5;
        R { x, y: top, w: right - x, h: STRIP_H - top }
    }

    fn tab_close_rect_for(r: R) -> R {
        R { x: r.x + r.w - 26.0, y: r.y + 4.0, w: 20.0, h: 20.0 }
    }

    fn tab_close_rect(t: &Tab) -> R {
        Self::tab_close_rect_for(Self::tab_rect(t))
    }

    fn new_tab_hit_rect(&self) -> R {
        let r = self.btn_rect(Btn::NewTab);
        // Как и вкладки — на всю высоту полосы
        let top = if self.maximized { 0.0 } else { 4.0 };
        R { x: r.x - TAB_GAP * 0.5, y: top, w: r.w + TAB_GAP, h: STRIP_H - top }
    }

    /// Область страницы (логические пиксели): x, y, w, h
    pub fn page_rect(&self) -> (f32, f32, f32, f32) {
        let p = if self.maximized { 0.0 } else { PAD };
        let (w, h) = self.size;
        (p, TOP_H, (w - 2.0 * p).max(1.0), (h - TOP_H - p).max(1.0))
    }

    pub fn hit(&self, p: (f32, f32)) -> Hit {
        let (w, h) = self.size;
        if p.0 < 0.0 || p.1 < 0.0 || p.0 >= w || p.1 >= h {
            return Hit::Nothing;
        }
        if !self.maximized {
            let e = PAD;
            let c = 14.0; // зона угла
            let (l, r, t, b) = (p.0 < e, p.0 >= w - e, p.1 < 4.0, p.1 >= h - e);
            let (lc, rc, tc, bc) = (p.0 < c, p.0 >= w - c, p.1 < c, p.1 >= h - c);
            use ResizeDirection::*;
            let dir = if (t && lc) || (l && tc) {
                Some(NorthWest)
            } else if (t && rc) || (r && tc) {
                Some(NorthEast)
            } else if (b && lc) || (l && bc) {
                Some(SouthWest)
            } else if (b && rc) || (r && bc) {
                Some(SouthEast)
            } else if t {
                Some(North)
            } else if b {
                Some(South)
            } else if l {
                Some(West)
            } else if r {
                Some(East)
            } else {
                None
            };
            if let Some(d) = dir {
                return Hit::Resize(d);
            }
        }
        for b in ALL_BTNS {
            let r = if b == Btn::NewTab { self.new_tab_hit_rect() } else { self.btn_rect(b) };
            if r.contains(p) {
                return Hit::Button(b);
            }
        }
        for (pos, &tb) in self.toolbar_buttons.iter().enumerate() {
            if self.toolbar_btn_rect(pos).contains(p) {
                return Hit::ToolbarButton(tb);
            }
        }
        if let Some((acc, dis)) = self.save_prompt_rects() {
            if acc.contains(p) {
                return Hit::SavePromptAccept;
            }
            if dis.contains(p) {
                return Hit::SavePromptDismiss;
            }
        }
        if self.site_info_rect().contains(p) {
            return Hit::SiteInfo;
        }
        if self.field_rect().contains(p) {
            return Hit::Address;
        }
        for (i, t) in self.tabs.iter().filter(|t| !t.closing).enumerate() {
            if self.tab_hit_rect(t, i == 0).contains(p) {
                if self.close_visible(t) && Self::tab_close_rect(t).contains(p) {
                    return Hit::TabClose(t.id);
                }
                return Hit::Tab(t.id);
            }
        }
        // Пустое пространство полосы вкладок — справа от «+» до кнопок окна
        let nr = self.new_tab_hit_rect();
        if p.1 < STRIP_H && p.0 >= nr.x + nr.w && p.0 < w - 3.0 * CTRL_W {
            return Hit::Caption;
        }
        Hit::Nothing
    }

    fn close_visible(&self, t: &Tab) -> bool {
        !t.closing && (t.width.value > 72.0 || (t.id == self.active && t.width.value > 32.0))
    }

    // ─────────── Анимации ───────────

    /// Двигает все анимации на dt. Возвращает true, если нужен ещё кадр.
    pub fn step(&mut self, dt: f32) -> bool {
        let mut busy = false;
        let mut strip_busy = false;
        let target_w = self.tab_target_w();
        let active = self.active;
        let hover = self.hover;
        let pressed = self.pressed;
        let trace_enabled = self.tab_traces_enabled;
        let trace_limit = self.tab_trace_limit;

        // 1. Шаг анимаций вкладок
        for t in &mut self.tabs {
            t.width.target = if t.closing { 0.0 } else { target_w };
            t.open.target = if t.closing { 0.0 } else { 1.0 };
            if !t.closing {
                t.close_slot.set(if target_w > 72.0 || t.id == active { 1.0 } else { 0.0 });
            }
            t.hover.set(if !t.closing && matches!(hover, Hit::Tab(id) | Hit::TabClose(id) if id == t.id) { 1.0 } else { 0.0 });
            t.close_hover.set(if !t.closing && hover == Hit::TabClose(t.id) { 1.0 } else { 0.0 });
            t.active.set(if t.id == active && !t.closing { 1.0 } else { 0.0 });
            t.trace.set(trace_target_for(&self.visit_history, active, trace_enabled, trace_limit, t.id, t.closing));
            let w_busy = t.width.step(dt);
            let o_busy = t.open.step(dt);
            let c_busy = t.close_slot.step(dt);
            strip_busy |= w_busy || o_busy || c_busy;
            busy |= w_busy || o_busy || c_busy;
            busy |= t.hover.step(dt);
            busy |= t.close_hover.step(dt);
            busy |= t.active.step(dt);
            busy |= t.trace.step(dt);
        }
        // 2. Убираем закрытые вкладки только после полного схлопывания в ноль — без скачка.
        //    WebView откладываем в `retired`, чтобы не тормозить кадр синхронным Close/DestroyWindow.
        let mut idx = 0;
        while idx < self.tabs.len() {
            let t = &self.tabs[idx];
            if t.closing
                && t.width.value == 0.0
                && t.width.velocity == 0.0
                && t.open.value == 0.0
                && t.open.velocity == 0.0
            {
                let tab = self.tabs.remove(idx);
                self.retired.push(tab.webview);
            } else {
                idx += 1;
            }
        }
        // 3. Раскладка позиций X по актуальному списку вкладок
        let mut x = TAB_X0;
        for t in &mut self.tabs {
            t.x = x;
            x += tab_slot_advance(t.width.value, t.open.value);
        }

        let ind_busy = self.step_indicator(dt, target_w);
        strip_busy |= ind_busy;
        busy |= ind_busy;

        for b in ALL_BTNS {
            let i = b as usize;
            self.btn_hover[i].set(if hover == Hit::Button(b) { 1.0 } else { 0.0 });
            self.btn_press[i].set(if pressed == Some(Hit::Button(b)) && hover == Hit::Button(b) { 1.0 } else { 0.0 });
            busy |= self.btn_hover[i].step(dt);
            busy |= self.btn_press[i].step(dt);
        }
        for tb in ToolbarButton::ALL {
            let i = tb.index();
            let visible = self.toolbar_buttons.contains(&tb);
            let is_hv = visible && hover == Hit::ToolbarButton(tb);
            let is_pr = visible && pressed == Some(Hit::ToolbarButton(tb)) && is_hv;
            self.tb_hover[i].set(if is_hv { 1.0 } else { 0.0 });
            self.tb_press[i].set(if is_pr { 1.0 } else { 0.0 });
            busy |= self.tb_hover[i].step(dt);
            busy |= self.tb_press[i].step(dt);
        }

        self.field.focus.set(if self.field.focused { 1.0 } else { 0.0 });
        self.field.hover.set(if matches!(hover, Hit::Address | Hit::SiteInfo) { 1.0 } else { 0.0 });
        self.site_info_hover.set(if hover == Hit::SiteInfo { 1.0 } else { 0.0 });
        self.site_info_press.set(if pressed == Some(Hit::SiteInfo) && hover == Hit::SiteInfo { 1.0 } else { 0.0 });
        self.save_prompt_hover.set(if hover == Hit::SavePromptAccept { 1.0 } else { 0.0 });
        self.save_dismiss_hover.set(if hover == Hit::SavePromptDismiss { 1.0 } else { 0.0 });
        busy |= self.field.focus.step(dt);
        busy |= self.field.hover.step(dt);
        busy |= self.site_info_hover.step(dt);
        busy |= self.site_info_press.step(dt);
        busy |= self.save_prompt_hover.step(dt);
        busy |= self.save_dismiss_hover.step(dt);

        // «Главная» — встроенная страница, открывается мгновенно: полоса загрузки ей ни к чему
        let loading = self.active_tab().is_some_and(|t| t.loading && !is_home(&t.url));
        self.load_vis.set(if loading { 1.0 } else { 0.0 });
        busy |= self.load_vis.step(dt);

        self.strip_busy = strip_busy;
        self.ui_busy = busy;

        busy |= self.load_vis.value > 0.001; // полоса загрузки бежит непрерывно

        busy
    }

    /// Шаг метки активной вкладки (см. `Indicator`); раскладка вкладок на этот кадр уже
    /// посчитана. Возвращает true, если нужен ещё кадр.
    fn step_indicator(&mut self, dt: f32, target_w: f32) -> bool {
        let active = self.active;
        let mut open = self.tabs.iter().filter(|t| !t.closing).enumerate();
        let Some((i, t)) = open.find(|(_, t)| t.id == active) else { return false };
        // Центр вкладки сейчас, его текущая скорость и итоговое положение
        let live = t.x + t.width.value.max(0.0) * 0.5;
        let mut live_vel = 0.0;
        for tab in &self.tabs {
            if tab.id == active {
                live_vel += tab.width.velocity * 0.5;
                break;
            }
            live_vel += tab.width.velocity + TAB_GAP * tab.open.velocity;
        }
        let goal = TAB_X0 + i as f32 * (target_w + TAB_GAP) + target_w * 0.5;
        let ind = &mut self.ind;
        let mut busy = false;
        ind.half.set(((target_w - 24.0) * 0.5).clamp(0.0, IND_HALF));
        if ind.tab == 0 {
            // Первая вкладка — метка сразу на месте, без «полёта» из угла
            ind.half.snap(ind.half.target);
            ind.settle.snap(0.0);
            ind.left.snap(0.0);
            ind.right.snap(0.0);
        } else {
            busy |= ind.half.step(dt);
            if ind.tab != t.id {
                // Переход: метка продолжает с того места и с той скоростью, где была
                let (l0, r0) = ind.edges;
                let h = ind.half.value;
                // Компенсация раскладки начнёт гаснуть со следующего кадра с точно противоположной
                // скоростью — вместе с пружинами вкладок `live + settle` остаётся ровно на `goal`
                ind.settle.value = goal - live;
                ind.settle.velocity = -live_vel;
                ind.settle.target = 0.0;
                ind.left.value = l0 - (goal - h);
                ind.right.value = r0 - (goal + h);
                let rightward = goal > (l0 + r0) * 0.5;
                ind.left.omega = if rightward { IND_TRAIL } else { IND_LEAD };
                ind.right.omega = if rightward { IND_LEAD } else { IND_TRAIL };
                busy = true;
            } else {
                busy |= ind.settle.step(dt);
            }
        }
        ind.tab = t.id;
        busy |= ind.left.step(dt);
        busy |= ind.right.step(dt);
        let c = live + ind.settle.value;
        let h = ind.half.value;
        ind.edges = (c - h + ind.left.value, c + h + ind.right.value);
        busy
    }

    /// Обновляет текст адресной строки (вне фокуса — адрес активной вкладки)
    pub fn sync_field_label(&mut self, fs: &mut FontSystem) {
        let s = self.scale;
        let text: String = if self.field.focused {
            self.field.text.clone()
        } else {
            match self.active_tab() {
                Some(t) if !is_home(&t.url) => display_url(&t.url).to_string(),
                _ => String::new(),
            }
        };
        self.field.label.set(fs, &text, s);
        // Горизонтальная прокрутка, чтобы курсор был виден
        let fr = self.field_rect();
        let text_left = self.field_text_left();
        let inner = (fr.x + fr.w - FIELD_PAD - text_left).max(16.0) * s;
        if self.field.focused {
            let cx = self.field.label.caret_x(self.field.cursor);
            if cx - self.field.scroll > inner {
                self.field.scroll = cx - inner;
            } else if cx < self.field.scroll {
                self.field.scroll = cx;
            }
            let max_scroll = (self.field.label.width() - inner).max(0.0);
            self.field.scroll = self.field.scroll.clamp(0.0, max_scroll);
        } else {
            self.field.scroll = 0.0;
        }
    }

    /// Индекс символа в поле по координате клика
    pub fn field_index_at(&self, x: f32) -> usize {
        let s = self.scale;
        let local = (x - self.field_text_left()) * s + self.field.scroll;
        self.field.label.index_at(local)
    }

    pub fn caret_visible(&self) -> bool {
        self.field.focused && (self.field.blink_epoch.elapsed().as_millis() / 530) % 2 == 0
    }

    // ─────────── Отрисовка ───────────

    pub fn build<'a>(&'a self, time: f32, bg: &mut Vec<Quad>, fg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) {
        let s = self.scale;
        let (w, h) = self.size;

        // Панель инструментов (и рамка вокруг страницы)
        bg.push(Quad::new(R { x: 0.0, y: STRIP_H, w, h: h - STRIP_H }.px(s), theme::TOOLBAR_BG, 0.0));
        // Подложка области страницы (видна, пока новая вкладка WebView2 встаёт в размер)
        let (px, py, pw, ph) = self.page_rect();
        bg.push(Quad::new(R { x: px, y: py, w: pw, h: ph }.px(s), theme::PAGE_BG, 0.0));

        // Вкладки
        for t in &self.tabs {
            self.build_tab(
                TabVisual {
                    r: Self::tab_rect(t),
                    vis: t.open.value.clamp(0.0, 1.0),
                    hover: t.hover.value,
                    active: t.active.value,
                    close_slot: t.close_slot.value,
                    close_hover: t.close_hover.value,
                    trace: t.trace.value,
                    label: &t.label,
                },
                bg,
                fg,
                texts,
            );
        }

        // Метка активной вкладки. По вертикали — ровно по пикселям экрана (иначе
        // двухпиксельная полоска расплывается на три полупрозрачных ряда), по горизонтали
        // края сглажены: едет плавно, с долями пикселя.
        let (l, r) = self.ind.edges;
        if r - l > 0.5 {
            let y = ((TAB_Y + TAB_H - 3.0) * s).round();
            let h = (2.0 * s).round().max(1.0);
            fg.push(Quad::new([l * s, y, (r - l) * s, h], theme::ACCENT, h * 0.5));
        }

        // Кнопки
        for b in ALL_BTNS {
            let r = self.btn_rect(b);
            let i = b as usize;
            let hv = self.btn_hover[i].value;
            let pr = self.btn_press[i].value;
            let (radius, hover_c) = match b {
                Btn::Close => (0.0, theme::CLOSE_RED),
                Btn::Min | Btn::Max => (0.0, theme::HOVER),
                _ => (8.0, theme::HOVER),
            };
            if hv > 0.001 {
                let c = mix(with_alpha(hover_c, hv), theme::PRESS, pr * 0.6);
                bg.push(Quad::new(r.px(s), c, radius * s));
            }
            let icon = match b {
                Btn::Back => &self.ic_back,
                Btn::Forward => &self.ic_fwd,
                Btn::Reload => &self.ic_reload,
                Btn::NewTab => &self.ic_add,
                Btn::Min => &self.ic_min,
                Btn::Max if self.maximized => &self.ic_restore,
                Btn::Max => &self.ic_max,
                Btn::Close => &self.ic_close,
            };
            let ic = if b == Btn::Close {
                mix(theme::TEXT_DIM, [1.0; 4], hv)
            } else {
                mix(theme::TEXT_DIM, theme::TEXT, hv)
            };
            self.icon(icon, r, ic, texts);
        }

        // Настраиваемые кнопки справа от адресной строки
        for (pos, &tb) in self.toolbar_buttons.iter().enumerate() {
            let r = self.toolbar_btn_rect(pos);
            let i = tb.index();
            let hv = self.tb_hover[i].value;
            let pr = self.tb_press[i].value;
            if hv > 0.001 {
                let c = mix(with_alpha(theme::HOVER, hv), theme::PRESS, pr * 0.6);
                bg.push(Quad::new(r.px(s), c, 8.0 * s));
            }
            let (ic, dot) = match tb {
                ToolbarButton::Passwords if self.passwords_matched || self.save_prompt_text.is_some() => {
                    (mix(theme::ACCENT, [1.0; 4], hv * 0.35), true)
                }
                ToolbarButton::Passwords if self.passwords_unlocked => {
                    (mix(theme::TEXT, [1.0; 4], hv * 0.3), false)
                }
                ToolbarButton::SitePermissions if self.site_perm_pending => {
                    (mix(theme::ACCENT, [1.0; 4], hv * 0.35), true)
                }
                ToolbarButton::SitePermissions if self.site_perms_active => {
                    (mix(theme::TEXT, [1.0; 4], hv * 0.3), true)
                }
                _ => (mix(theme::TEXT_DIM, theme::TEXT, hv), false),
            };
            self.icon(&self.tb_icons[i], r, ic, texts);
            if dot {
                let d = 5.0;
                fg.push(Quad::new(
                    R { x: r.x + r.w - 8.0, y: r.y + 5.0, w: d, h: d }.px(s),
                    theme::ACCENT,
                    d * 0.5 * s,
                ));
            }
        }

        // Нативная плашка «Сохранить / Обновить пароль» в панели инструментов
        if let Some((acc, dis)) = self.save_prompt_rects() {
            let ahv = self.save_prompt_hover.value;
            let abg = mix(with_alpha(theme::ACCENT_DIM, 0.58), with_alpha(theme::ACCENT_DIM, 0.92), ahv);
            let abrd = mix(with_alpha(theme::ACCENT, 0.42), with_alpha(theme::ACCENT, 0.80), ahv);
            bg.push(Quad::new(acc.px(s), abg, 8.0 * s).with_border(1.0 * s, abrd));
            let lx = (acc.x + acc.w * 0.5) * s - self.save_prompt_label.width() * 0.5;
            let ly = (acc.y + acc.h * 0.5) * s - self.save_prompt_label.line_h() * 0.5;
            texts.push(Text {
                label: &self.save_prompt_label,
                x: lx,
                y: ly,
                clip: acc.px(s).into_clip(),
                color: mix(theme::TEXT, [1.0; 4], ahv * 0.3),
            });

            let dhv = self.save_dismiss_hover.value;
            let dbg = mix(theme::FIELD_BG, with_alpha(theme::HOVER, 1.6), dhv);
            bg.push(Quad::new(dis.px(s), dbg, 8.0 * s).with_border(1.0 * s, [1.0, 1.0, 1.0, 0.08]));
            self.icon(&self.ic_tab_close, dis, mix(theme::TEXT_DIM, theme::TEXT, dhv), texts);
        }

        // Адресная строка
        let f = &self.field;
        let fr = self.field_rect();
        let fbg = mix(mix(theme::FIELD_BG, theme::TAB_HOVER, f.hover.value * 0.5), theme::FIELD_BG_FOCUS, f.focus.value);
        let border = mix(with_alpha(theme::ACCENT_DIM, 0.0), theme::ACCENT_DIM, f.focus.value);
        bg.push(Quad::new(fr.px(s), fbg, 10.0 * s).with_border(1.0 * s, border));

        // Кнопка сведений о странице (замок / предупреждение / инфо) внутри адресной строки слева
        {
            let sr = self.site_info_rect();
            let hv = self.site_info_hover.value;
            let pr = self.site_info_press.value;
            if self.site_perm_pending {
                let c = mix(with_alpha(theme::ACCENT_DIM, 0.58), with_alpha(theme::ACCENT_DIM, 0.90), hv);
                bg.push(
                    Quad::new(sr.px(s), c, 7.0 * s)
                        .with_border(1.0 * s, with_alpha(theme::ACCENT, 0.65)),
                );
            } else if self.site_info_open {
                bg.push(Quad::new(sr.px(s), with_alpha(theme::ACCENT_DIM, 0.50), 7.0 * s));
            } else if hv > 0.001 {
                let c = mix(with_alpha(theme::HOVER, hv * 1.45), theme::PRESS, pr * 0.6);
                bg.push(Quad::new(sr.px(s), c, 7.0 * s));
            }
            let (ic_lab, ic_col) = match self.site_icon {
                SiteIconKind::Secure => {
                    let base = if self.site_perm_pending || self.site_info_open {
                        theme::ACCENT
                    } else {
                        theme::TEXT_DIM
                    };
                    (&self.ic_lock, mix(base, theme::TEXT, hv * 0.7))
                }
                SiteIconKind::Insecure => (
                    &self.ic_warn,
                    mix([0.95, 0.74, 0.34, 1.0], [1.0, 0.86, 0.55, 1.0], hv),
                ),
                SiteIconKind::CertError => (
                    &self.ic_warn,
                    mix([0.96, 0.42, 0.48, 1.0], [1.0, 0.65, 0.68, 1.0], hv),
                ),
                SiteIconKind::Internal | SiteIconKind::LocalFile => {
                    let base = if self.site_info_open { theme::ACCENT } else { theme::TEXT_FAINT };
                    (&self.ic_info, mix(base, theme::TEXT_DIM, hv))
                }
            };
            self.icon(ic_lab, sr, ic_col, texts);
            if self.site_perms_active || self.site_perm_pending {
                let d = 4.5;
                fg.push(Quad::new(
                    R { x: sr.x + sr.w - 6.0, y: sr.y + 2.5, w: d, h: d }.px(s),
                    theme::ACCENT,
                    d * 0.5 * s,
                ));
            }
        }

        let text_left = self.field_text_left();
        let text_x = text_left * s - f.scroll;
        let lh = f.label.line_h();
        let ty = (fr.y + fr.h * 0.5) * s - lh * 0.5;
        let clip = [(text_left - 2.0) * s, fr.y * s, (fr.x + fr.w - FIELD_PAD + 2.0) * s, (fr.y + fr.h) * s];
        let placeholder = !f.focused && self.active_tab().is_none_or(|t| is_home(&t.url));
        if f.focused && f.all_selected && !f.text.is_empty() {
            let sw = f.label.width();
            bg.push(Quad::new([text_x - 1.0 * s, ty + lh * 0.12, sw + 2.0 * s, lh * 0.8], theme::ACCENT_DIM, 3.0 * s));
        }
        texts.push(Text {
            label: &f.label,
            x: text_x,
            y: ty,
            clip,
            color: if placeholder { theme::TEXT_FAINT } else { theme::TEXT },
        });
        if self.caret_visible() && !f.all_selected {
            let cx = text_x + f.label.caret_x(f.cursor);
            fg.push(Quad::new([cx.round(), ty + lh * 0.15, (1.5 * s).max(1.0), lh * 0.7], theme::ACCENT, 0.5 * s));
        }

        // Полоса загрузки: мягкий бегущий блик по нижнему краю панели
        let lv = self.load_vis.value;
        if lv > 0.001 {
            let (px, _, pw, _) = self.page_rect();
            let y = TOP_H - 2.0;
            let seg = pw * 0.35;
            let pos = px - seg + ((time * 0.75) % 1.0) * (pw + seg);
            let c = with_alpha(theme::ACCENT, lv);
            let c0 = with_alpha(theme::ACCENT, 0.0);
            let x0 = pos.max(px);
            let mid = pos + seg * 0.5;
            let x1 = (pos + seg).min(px + pw);
            if mid > x0 {
                fg.push(Quad::gradient(R { x: x0, y, w: mid - x0, h: 2.0 }.px(s), c0, c));
            }
            if x1 > mid {
                fg.push(Quad::gradient(R { x: mid, y, w: x1 - mid, h: 2.0 }.px(s), c, c0));
            }
        }
    }

    fn build_tab<'a>(&'a self, tv: TabVisual<'a>, bg: &mut Vec<Quad>, fg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) {
        let s = self.scale;
        let r = tv.r;
        if r.w < 0.25 {
            return;
        }
        let vis = tv.vis.clamp(0.0, 1.0);
        let (bg_c, under) = tab_bg_colors(tv.hover, tv.active, vis);
        if bg_c[3] > 0.001 {
            bg.push(Quad::new(r.px(s), bg_c, 8.0 * s));
        }

        let right_pad = 10.0 + 20.0 * tv.close_slot;
        let tx = r.x + 12.0;
        let text_right = r.x + r.w - right_pad;
        let avail_w = text_right - tx;
        if avail_w > 0.5 {
            let text_a = vis * (avail_w / 10.0).clamp(0.0, 1.0);
            if text_a > 0.001 {
                let lh = tv.label.line_h();
                let ty = (r.y + r.h * 0.5) * s - lh * 0.5;
                let tc = mix(theme::TEXT_DIM, theme::TEXT, tv.active.max(tv.hover * 0.6));
                texts.push(Text {
                    label: tv.label,
                    x: tx * s,
                    y: ty,
                    clip: [tx * s, r.y * s, text_right * s, (r.y + r.h) * s],
                    color: with_alpha(tc, text_a),
                });
                // Затухание текста у правого края — строго внутри [tx, text_right]
                if let Some((fr, fade_a)) = tab_text_fade(r, tx, text_right, tv.label.width() / s) {
                    fg.push(Quad::gradient(
                        fr.px(s),
                        [under[0], under[1], under[2], 0.0],
                        [under[0], under[1], under[2], fade_a],
                    ));
                }
            }
        }

        let close_fit = tab_close_fit(r.w) * tv.close_slot * vis;
        if close_fit > 0.001 {
            let cr = Self::tab_close_rect_for(r);
            let hover_a = tv.close_hover * close_fit;
            if hover_a > 0.001 {
                fg.push(Quad::new(cr.px(s), with_alpha(theme::HOVER, hover_a * 1.4), 6.0 * s));
            }
            let ca = tv.active.max(tv.hover) * close_fit;
            if ca > 0.001 {
                self.icon(
                    &self.ic_tab_close,
                    cr,
                    with_alpha(mix(theme::TEXT_DIM, theme::TEXT, tv.close_hover), ca),
                    texts,
                );
            }
        }

        // Последовательное угасание недавних вкладок: верхняя центральная линия 95% ширины плитки.
        // Рисуем в конце вкладки — поверх градиента затухания длинного заголовка и ховера крестика,
        // чтобы градиент не прорезал линию пополам.
        let trace_a = tv.trace * vis;
        if trace_a > 0.001
            && let Some(tr) = tab_trace_rect(r)
        {
            let y = (tr.y * s).round();
            let h = (tr.h * s).round().max(1.0);
            fg.push(Quad::new(
                [tr.x * s, y, tr.w * s, h],
                with_alpha(self.tab_trace_color, trace_a),
                h * 0.5,
            ));
        }
    }

    fn icon<'a>(&self, label: &'a Label, r: R, color: Rgba, texts: &mut Vec<Text<'a>>) {
        let s = self.scale;
        let x = (r.x + r.w * 0.5) * s - label.width() * 0.5;
        let y = (r.y + r.h * 0.5) * s - label.line_h() * 0.5;
        texts.push(Text { label, x, y, clip: r.px(s).into_clip(), color });
    }
}

struct TabVisual<'a> {
    r: R,
    vis: f32,
    hover: f32,
    active: f32,
    close_slot: f32,
    close_hover: f32,
    trace: f32,
    label: &'a Label,
}

/// Непрозрачность подсветки угасающей вкладки по её позиции `rank` (0 — самая недавняя)
/// при максимальном количестве `limit`. При `rank >= limit` возвращает `0.0`.
pub fn tab_trace_alpha(rank: usize, limit: usize) -> f32 {
    if limit == 0 || rank >= limit {
        return 0.0;
    }
    let frac = (limit - rank) as f32 / limit as f32;
    (0.08 + 0.87 * frac.powf(1.25)).clamp(0.0, 1.0)
}

fn trace_target_for(history: &[u64], active: u64, enabled: bool, limit: usize, id: u64, closing: bool) -> f32 {
    if !enabled || closing || id == active || limit == 0 {
        return 0.0;
    }
    let mut rank = 0usize;
    for &hid in history {
        if hid == active {
            continue;
        }
        if hid == id {
            return tab_trace_alpha(rank, limit);
        }
        rank += 1;
        if rank >= limit {
            break;
        }
    }
    0.0
}

/// Прямоугольник верхней центральной линии подсветки угасающей вкладки (95% ширины плитки).
fn tab_trace_rect(r: R) -> Option<R> {
    let w = r.w * TAB_TRACE_WIDTH_FRAC;
    if w <= 0.5 {
        return None;
    }
    Some(R {
        x: r.x + (r.w - w) * 0.5,
        y: r.y + 2.0,
        w,
        h: 2.0,
    })
}

/// Шаг по X, который занимает вкладка вместе со своим зазором справа.
fn tab_slot_advance(w: f32, open: f32) -> f32 {
    w.max(0.0) + TAB_GAP * open.clamp(0.0, 1.0)
}

/// Цвет фона вкладки (для `bg`-квадрата) и точный итоговый непрозрачный цвет под текстом
/// (для градиента затухания заголовка), с учётом текущей прозрачности `vis`.
fn tab_bg_colors(hover: f32, active: f32, vis: f32) -> (Rgba, Rgba) {
    let h = hover.clamp(0.0, 1.0);
    let a = active.clamp(0.0, 1.0);
    let bg_a = h + (1.0 - h) * a;
    let bg_rgb = if bg_a > 0.001 {
        mix(theme::TAB_HOVER, theme::TOOLBAR_BG, a / bg_a)
    } else {
        theme::TOOLBAR_BG
    };
    let eff_a = bg_a * vis.clamp(0.0, 1.0);
    let quad = with_alpha(bg_rgb, eff_a);
    let under = if eff_a > 0.001 { mix(theme::STRIP_BG, bg_rgb, eff_a) } else { theme::STRIP_BG };
    (quad, under)
}

/// Прямоугольник и максимальная непрозрачность градиента затухания заголовка вкладки.
/// Всегда лежит строго внутри `[tx, text_right]` и никогда не заезжает на соседние вкладки.
fn tab_text_fade(r: R, tx: f32, text_right: f32, label_w: f32) -> Option<(R, f32)> {
    let avail_w = text_right - tx;
    if avail_w <= 0.5 {
        return None;
    }
    let overflow = label_w - avail_w;
    if overflow <= 0.0 {
        return None;
    }
    let fw = avail_w.min(TAB_FADE_W);
    let fade_a = (overflow / 10.0).min(1.0);
    Some((R { x: text_right - fw, y: r.y + 2.0, w: fw, h: r.h - 4.0 }, fade_a))
}

/// Плавное проявление/затухание кнопки закрытия, чтобы она не выходила за левый край узкой вкладки.
fn tab_close_fit(w: f32) -> f32 {
    ((w - 28.0) / 16.0).clamp(0.0, 1.0)
}

trait IntoClip {
    fn into_clip(self) -> [f32; 4];
}
impl IntoClip for [f32; 4] {
    fn into_clip(self) -> [f32; 4] {
        [self[0], self[1], self[0] + self[2], self[1] + self[3]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx;

    #[test]
    fn middle_action_maps_tabs_and_empty_strip() {
        assert_eq!(Hit::Tab(7).middle_action(), Some(MiddleAction::CloseTab(7)));
        assert_eq!(Hit::TabClose(7).middle_action(), Some(MiddleAction::CloseTab(7)));
        assert_eq!(Hit::Caption.middle_action(), Some(MiddleAction::NewTab));
        assert_eq!(Hit::Button(Btn::NewTab).middle_action(), None);
        assert_eq!(Hit::Button(Btn::Close).middle_action(), None);
        assert_eq!(Hit::Address.middle_action(), None);
        assert_eq!(Hit::Nothing.middle_action(), None);
        assert_eq!(Hit::Resize(ResizeDirection::North).middle_action(), None);
    }

    #[test]
    fn middle_click_triggers_only_on_matching_release() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);

        // Отпускание без нажатия ничего не делает
        assert_eq!(b.release_middle(Hit::Caption), None);
        assert_eq!(b.release_middle(Hit::Tab(1)), None);

        // Пустое пространство: нажали и отпустили там же → новая вкладка
        b.press_middle(Hit::Caption);
        assert_eq!(b.release_middle(Hit::Caption), Some(MiddleAction::NewTab));
        // Повторное отпускание уже пустое
        assert_eq!(b.release_middle(Hit::Caption), None);

        // Пустое пространство → увели курсор на вкладку / панель → отмена
        b.press_middle(Hit::Caption);
        assert_eq!(b.release_middle(Hit::Tab(1)), None);
        assert_eq!(b.release_middle(Hit::Caption), None);

        // Вкладка: нажали на теле, отпустили на крестике той же вкладки (и наоборот) → закрыть
        b.press_middle(Hit::Tab(5));
        assert_eq!(b.release_middle(Hit::TabClose(5)), Some(MiddleAction::CloseTab(5)));
        b.press_middle(Hit::TabClose(5));
        assert_eq!(b.release_middle(Hit::Tab(5)), Some(MiddleAction::CloseTab(5)));

        // Вкладка → увели на другую вкладку или пустое место → отмена
        b.press_middle(Hit::Tab(5));
        assert_eq!(b.release_middle(Hit::Tab(6)), None);
        b.press_middle(Hit::Tab(5));
        assert_eq!(b.release_middle(Hit::Caption), None);

        // Нажали вне вкладок и пустого места, отпустили на вкладке/пустом месте → отмена
        b.press_middle(Hit::Address);
        assert_eq!(b.release_middle(Hit::Caption), None);
        b.press_middle(Hit::Nothing);
        assert_eq!(b.release_middle(Hit::Tab(1)), None);
    }

    #[test]
    fn hit_bounds_and_empty_strip_geometry() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        b.size = (1280.0, 800.0);

        // За пределами окна всегда Nothing (в том числе в развёрнутом режиме при CursorLeft)
        assert_eq!(b.hit((-1.0, -1.0)), Hit::Nothing);
        assert_eq!(b.hit((1280.0, 20.0)), Hit::Nothing);
        assert_eq!(b.hit((500.0, -5.0)), Hit::Nothing);

        // Обычное окно: верхние 4px — растягивание, ниже в пустой полосе — Caption
        assert_eq!(b.hit((500.0, 1.0)), Hit::Resize(ResizeDirection::North));
        assert_eq!(b.hit((500.0, 19.0)), Hit::Caption);
        // Полоска в 2px под кнопками окна — не Caption
        assert_eq!(b.hit((1200.0, STRIP_H - 1.0)), Hit::Nothing);
        // Ниже полосы вкладок — не Caption
        assert_eq!(b.hit((500.0, STRIP_H + 1.0)), Hit::Nothing);

        // Развёрнутое окно: верхний край пустой полосы тоже Caption, а (-1, -1) — Nothing
        b.maximized = true;
        assert_eq!(b.hit((-1.0, -1.0)), Hit::Nothing);
        assert_eq!(b.hit((500.0, 0.0)), Hit::Caption);
        assert_eq!(b.hit((1200.0, STRIP_H - 1.0)), Hit::Nothing);

        // В левой части адресной строки — кнопка «Сведения о странице», правее — текст адреса
        let sr = b.site_info_rect();
        assert_eq!(b.hit((sr.x + sr.w * 0.5, sr.y + sr.h * 0.5)), Hit::SiteInfo);
        assert_eq!(b.hit((b.field_text_left() + 20.0, sr.y + sr.h * 0.5)), Hit::Address);
        let (ax, ay) = b.site_info_anchor();
        assert_eq!(ax, b.field_rect().x);
        assert!(ay >= TOP_H - 4.0);

        // По умолчанию справа от адресной строки нет кнопок — адресная строка тянется до правого отступа
        let fr = b.field_rect();
        assert!(b.toolbar_buttons.is_empty());
        assert!((b.size.0 - 8.0 - (fr.x + fr.w)).abs() < 1e-4);
        assert_eq!(b.hit((fr.x + fr.w - 4.0, fr.y + fr.h * 0.5)), Hit::Address);

        // При добавлении кнопок они выстраиваются справа в заданном порядке, а адресная строка уступает им место
        b.set_toolbar_buttons(&[ToolbarButton::Cookies, ToolbarButton::Passwords, ToolbarButton::Settings]);
        let fr2 = b.field_rect();
        let r0 = b.toolbar_btn_rect(0);
        let r1 = b.toolbar_btn_rect(1);
        let r2 = b.toolbar_btn_rect(2);
        assert!((r0.x - (fr2.x + fr2.w) - 6.0).abs() < 1e-4);
        assert!((r1.x - (r0.x + r0.w) - 4.0).abs() < 1e-4);
        assert!((r2.x - (r1.x + r1.w) - 4.0).abs() < 1e-4);
        assert!((b.size.0 - 8.0 - (r2.x + r2.w)).abs() < 1e-4);
        assert_eq!(b.hit((r0.x + r0.w * 0.5, r0.y + r0.h * 0.5)), Hit::ToolbarButton(ToolbarButton::Cookies));
        assert_eq!(b.hit((r1.x + r1.w * 0.5, r1.y + r1.h * 0.5)), Hit::ToolbarButton(ToolbarButton::Passwords));
        assert_eq!(b.hit((r2.x + r2.w * 0.5, r2.y + r2.h * 0.5)), Hit::ToolbarButton(ToolbarButton::Settings));

        // Плашка сохранения пароля корректно работает как с кнопками, так и без них
        b.set_save_prompt(&mut fs, Some("Сохранить · example.com".into()));
        let (acc_with, dis_with) = b.save_prompt_rects().unwrap();
        assert!((r0.x - 6.0 - (dis_with.x + dis_with.w)).abs() < 1e-4);
        assert!((acc_with.x - 6.0 - (b.field_rect().x + b.field_rect().w)).abs() < 1e-4);

        b.set_toolbar_buttons(&[]);
        let (acc_empty, dis_empty) = b.save_prompt_rects().unwrap();
        assert!((b.size.0 - 8.0 - (dis_empty.x + dis_empty.w)).abs() < 1e-4);
        assert!((acc_empty.x - 6.0 - (b.field_rect().x + b.field_rect().w)).abs() < 1e-4);

        // Все иконки настраиваемых кнопок панели непустые
        for tb in ToolbarButton::ALL {
            let ic = &b.tb_icons[tb.index()];
            assert!(ic.width() > 0.0 && ic.line_h() > 0.0, "empty icon for {tb:?}");
        }
    }

    #[test]
    fn build_draws_page_bg_quad_matching_page_rect() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.25);
        b.size = (1280.0, 800.0);
        b.maximized = true;
        let mut bg = Vec::new();
        let mut fg = Vec::new();
        let mut texts = Vec::new();
        b.build(0.0, &mut bg, &mut fg, &mut texts);
        let (px, py, pw, ph) = b.page_rect();
        let expected = [px * 1.25, py * 1.25, pw * 1.25, ph * 1.25];
        assert!(bg.iter().any(|q| q.color0 == theme::PAGE_BG && q.rect == expected));
    }

    #[test]
    fn tab_text_fade_never_bleeds_outside_tab_bounds() {
        let tab_x = 236.0;
        for close_slot in [0.0_f32, 0.5, 1.0] {
            let right_pad = 10.0 + 20.0 * close_slot;
            for step in 0..=450 {
                let w = step as f32 * 0.5;
                let r = R { x: tab_x, y: TAB_Y, w, h: TAB_H };
                let tx = r.x + 12.0;
                let text_right = r.x + r.w - right_pad;
                if let Some((fr, fade_a)) = tab_text_fade(r, tx, text_right, 260.0) {
                    assert!(fr.x >= tx - 1e-4, "fade left {} < tx {} at w={}", fr.x, tx, w);
                    assert!(fr.x >= r.x + 8.0, "fade overlaps left corner/tab at w={}: {}", w, fr.x);
                    assert!(fr.x + fr.w <= text_right + 1e-4, "fade right exceeds text_right at w={}", w);
                    assert!(fr.x + fr.w <= r.x + r.w - 8.0, "fade overlaps right corner at w={}", w);
                    assert!(fr.w > 0.0 && fr.w <= TAB_FADE_W + 1e-4);
                    assert!(fade_a > 0.0 && fade_a <= 1.0);
                }
            }
        }
        // Если текст влезает — градиент не рисуется
        let r = R { x: tab_x, y: TAB_Y, w: 224.0, h: TAB_H };
        assert!(tab_text_fade(r, r.x + 12.0, r.x + r.w - 30.0, 100.0).is_none());
        // Плавное нарастание прозрачности при малом переполнении
        let (_, a_small) = tab_text_fade(r, r.x + 12.0, r.x + r.w - 30.0, 184.0).unwrap();
        let (_, a_full) = tab_text_fade(r, r.x + 12.0, r.x + r.w - 30.0, 220.0).unwrap();
        assert!(a_small < 0.5 && (a_full - 1.0).abs() < 1e-5);
    }

    #[test]
    fn tab_close_button_fades_out_before_crossing_left_edge() {
        for step in 0..=450 {
            let w = step as f32 * 0.5;
            let fit = tab_close_fit(w);
            assert!((0.0..=1.0).contains(&fit));
            if fit > 0.0 {
                // Левый край кнопки закрытия (x + w - 26) всегда строго внутри вкладки
                assert!(w - 26.0 > 2.0, "close button too close to left edge at w={}", w);
            }
        }
        assert_eq!(tab_close_fit(28.0), 0.0);
        assert_eq!(tab_close_fit(TAB_MIN), 1.0);
        assert_eq!(tab_close_fit(TAB_MAX), 1.0);
    }

    #[test]
    fn tab_bg_under_matches_composited_background() {
        for hover in [0.0_f32, 0.4, 1.0] {
            for active in [0.0_f32, 0.5, 1.0] {
                for vis in [0.0_f32, 0.25, 0.7, 1.0] {
                    let (quad, under) = tab_bg_colors(hover, active, vis);
                    let a = if quad[3] > 0.001 { quad[3] } else { 0.0 };
                    for ch in 0..3 {
                        let composited = theme::STRIP_BG[ch] * (1.0 - a) + quad[ch] * a;
                        assert!(
                            (under[ch] - composited).abs() < 1e-4,
                            "mismatch ch={ch} h={hover} a={active} vis={vis}: under={} comp={}",
                            under[ch],
                            composited
                        );
                    }
                    assert!((under[3] - 1.0).abs() < 1e-5);
                }
            }
        }
    }

    #[test]
    fn closing_rightmost_tab_has_no_end_jump_for_new_tab_button() {
        let dt = 1.0 / 160.0;
        let tab0_end = TAB_X0 + tab_slot_advance(TAB_MAX, 1.0);
        let mut w = Spring::new(TAB_MAX, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        let mut open = Spring::new(1.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS);
        w.target = 0.0;
        open.target = 0.0;

        let mut prev_plus_x = tab0_end + tab_slot_advance(w.value, open.value);
        for _ in 0..200 {
            let wb = w.step(dt);
            let ob = open.step(dt);
            let plus_x = tab0_end + tab_slot_advance(w.value, open.value);
            assert!(plus_x <= prev_plus_x + 1e-4, "plus moved backwards: {} -> {}", prev_plus_x, plus_x);
            let step_dx = prev_plus_x - plus_x;
            // При удалении закрытой вкладки не должно быть скачка в конце
            if !wb && !ob {
                assert!(step_dx < 0.15, "end jump too large: {step_dx}");
                assert!((plus_x - tab0_end).abs() < 1e-4);
                return;
            }
            prev_plus_x = plus_x;
        }
        panic!("closing spring did not settle in time");
    }

    #[test]
    fn closing_tab_in_full_strip_keeps_new_tab_button_stationary() {
        let dt = 1.0 / 160.0;
        let avail = 1280.0 - TAB_X0 - 3.0 * CTRL_W - NEW_BTN - 24.0;
        let w8 = (avail / 8.0 - TAB_GAP).clamp(TAB_MIN, TAB_MAX);
        let w7 = (avail / 7.0 - TAB_GAP).clamp(TAB_MIN, TAB_MAX);
        let expected_end = TAB_X0 + 8.0 * (w8 + TAB_GAP);

        let mut open_tabs: Vec<Spring> = (0..7)
            .map(|_| {
                let mut s = Spring::new(w8, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
                s.target = w7;
                s
            })
            .collect();
        let mut closing_w = Spring::new(w8, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        let mut closing_o = Spring::new(1.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS);
        closing_w.target = 0.0;
        closing_o.target = 0.0;

        for frame in 0..160 {
            let mut x = TAB_X0;
            for t in &mut open_tabs {
                t.step(dt);
                x += tab_slot_advance(t.value, 1.0);
            }
            closing_w.step(dt);
            closing_o.step(dt);
            x += tab_slot_advance(closing_w.value, closing_o.value);
            assert!(
                (x - expected_end).abs() < 0.35,
                "frame {frame}: strip end drifted from {expected_end} to {x}"
            );
        }
    }

    #[test]
    fn indicator_settle_spring_cancels_tab_layout_motion() {
        let dt = 1.0 / 160.0;
        // Закрываем вкладку 0, активной становится вкладка 1 — её цель x = TAB_X0 + TAB_MAX/2
        let mut w0 = Spring::new(TAB_MAX, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        let mut o0 = Spring::new(1.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS);
        w0.target = 0.0;
        o0.target = 0.0;
        let goal = TAB_X0 + TAB_MAX * 0.5;

        // Первый кадр: вкладки шагнули, `settle` подхватывает (goal - live) и -live_vel
        w0.step(dt);
        o0.step(dt);
        let live0 = TAB_X0 + tab_slot_advance(w0.value, o0.value) + TAB_MAX * 0.5;
        let live_vel0 = w0.velocity + TAB_GAP * o0.velocity;
        let mut settle = Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        settle.value = goal - live0;
        settle.velocity = -live_vel0;
        settle.target = 0.0;

        for frame in 0..160 {
            if frame > 0 {
                w0.step(dt);
                o0.step(dt);
                settle.step(dt);
            }
            let live = TAB_X0 + tab_slot_advance(w0.value, o0.value) + TAB_MAX * 0.5;
            let c = live + settle.value;
            assert!(
                (c - goal).abs() < 0.15,
                "frame {frame}: compensated indicator center drifted from {goal} to {c}"
            );
        }
    }

    #[test]
    fn tab_trace_history_fades_sequentially_and_respects_limit_and_toggle() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        assert!(b.tab_traces_enabled);
        assert_eq!(b.tab_trace_limit, 5);

        // Прокликиваем 7 вкладок подряд: 1 -> 2 -> 3 -> 4 -> 5 -> 6 -> 7
        for id in 1..=7 {
            b.record_active_tab(id);
        }
        // Активная вкладка 7 не имеет верхней угасающей подсветки
        assert_eq!(b.tab_trace_target(7, false), 0.0);
        // 5 последних неактивных (6, 5, 4, 3, 2) строго убывают по яркости
        let alphas: Vec<f32> = (2..=6).rev().map(|id| b.tab_trace_target(id, false)).collect();
        for w in alphas.windows(2) {
            assert!(w[0] > w[1] && w[1] > 0.0, "expected strictly decreasing trace alphas, got {alphas:?}");
        }
        // 6-я по давности (вкладка 1) уже полностью угасла
        assert_eq!(b.tab_trace_target(1, false), 0.0);

        // Повторный клик по уже активной вкладке 7 ничего не сдвигает
        b.record_active_tab(7);
        assert_eq!(b.tab_trace_target(6, false), alphas[0]);
        assert_eq!(b.tab_trace_target(1, false), 0.0);

        // Переход на вкладку 3: 7 становится самой яркой, 3 становится активной (0.0)
        b.record_active_tab(3);
        assert_eq!(b.tab_trace_target(3, false), 0.0);
        assert_eq!(b.tab_trace_target(7, false), tab_trace_alpha(0, 5));
        assert_eq!(b.tab_trace_target(6, false), tab_trace_alpha(1, 5));
        assert_eq!(b.tab_trace_target(5, false), tab_trace_alpha(2, 5));
        assert_eq!(b.tab_trace_target(4, false), tab_trace_alpha(3, 5));
        assert_eq!(b.tab_trace_target(2, false), tab_trace_alpha(4, 5));

        // Закрытие вкладки 6 освобождает слот следа
        b.forget_tab_trace(6);
        assert_eq!(b.tab_trace_target(6, true), 0.0);
        assert_eq!(b.tab_trace_target(5, false), tab_trace_alpha(1, 5));
        assert_eq!(b.tab_trace_target(1, false), tab_trace_alpha(4, 5));

        // Уменьшение лимита до 2 оставляет подсветку только у двух последних
        b.set_tab_trace_config(true, 2, 0x4CD8E8);
        assert!(b.tab_trace_target(7, false) > b.tab_trace_target(5, false));
        assert!(b.tab_trace_target(5, false) > 0.0);
        assert_eq!(b.tab_trace_target(4, false), 0.0);

        // Выключение механики гасит все следы
        b.set_tab_trace_config(false, 5, 0x4CD8E8);
        for id in 1..=7 {
            assert_eq!(b.tab_trace_target(id, false), 0.0);
        }
    }

    #[test]
    fn tab_trace_rect_is_centered_top_95_percent_line() {
        for w in [TAB_MIN, 100.0, 160.0, TAB_MAX] {
            let r = R { x: 40.0, y: TAB_Y, w, h: TAB_H };
            let tr = tab_trace_rect(r).expect("trace rect");
            assert!((tr.w - w * 0.95).abs() < 1e-4, "width mismatch for w={w}: {}", tr.w);
            let tab_center = r.x + r.w * 0.5;
            let line_center = tr.x + tr.w * 0.5;
            assert!((tab_center - line_center).abs() < 1e-4, "not centered for w={w}");
            assert!((tr.y - (TAB_Y + 2.0)).abs() < 1e-4, "must sit 2px below top of tab tile");
            assert!(tr.x > r.x && tr.x + tr.w < r.x + r.w);
        }
        assert!(tab_trace_rect(R { x: 0.0, y: TAB_Y, w: 0.5, h: TAB_H }).is_none());
    }

    #[test]
    fn tab_trace_line_draws_above_long_title_text_fade() {
        let mut fs = gfx::make_font_system();
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let b = Browser::new(&mut fs, scale);
            let mut label = Label::new(&mut fs, 12.5);
            label.set(&mut fs, "FACE – БУРГЕР (BURGER) Lyrics | Genius Lyrics Very Long Page Title", scale);

            let r = R { x: 236.0, y: TAB_Y, w: TAB_MAX, h: TAB_H };
            let trace_a = tab_trace_alpha(0, 5);
            let expected_color = with_alpha(b.tab_trace_color, trace_a);

            for (hover, close_hover) in [(0.0, 0.0), (1.0, 1.0)] {
                let mut bg = Vec::new();
                let mut fg = Vec::new();
                let mut texts = Vec::new();
                b.build_tab(
                    TabVisual {
                        r,
                        vis: 1.0,
                        hover,
                        active: 0.0,
                        close_slot: 1.0,
                        close_hover,
                        trace: trace_a,
                        label: &label,
                    },
                    &mut bg,
                    &mut fg,
                    &mut texts,
                );

                let fade_idx = fg
                    .iter()
                    .position(|q| q.color0 != q.color1)
                    .expect("long tab title must emit text fade gradient");
                let trace_indices: Vec<usize> = fg
                    .iter()
                    .enumerate()
                    .filter_map(|(i, q)| (q.color0 == expected_color && q.color1 == expected_color).then_some(i))
                    .collect();
                assert_eq!(trace_indices.len(), 1, "expected a single top trace line quad");
                assert!(
                    trace_indices[0] > fade_idx,
                    "top trace line (idx {}) must be drawn after text fade (idx {}) at scale={scale}",
                    trace_indices[0],
                    fade_idx,
                );
                assert_eq!(
                    trace_indices[0],
                    fg.len() - 1,
                    "top trace line must be the topmost fg quad of the tab",
                );
            }
        }
    }
}
