//! Состояние интерфейса: вкладки, адресная строка, кнопки.
//! Раскладка в логических пикселях (×scale → физические при отрисовке).

use glyphon::FontSystem;
use winit::window::ResizeDirection;
use wry::WebView;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::gfx::{Label, Quad, Text};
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
const ALL_BTNS: [Btn; BTN_COUNT] =
    [Btn::Back, Btn::Forward, Btn::Reload, Btn::NewTab, Btn::Min, Btn::Max, Btn::Close];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Nothing,
    Caption,
    Resize(ResizeDirection),
    Tab(u64),
    TabClose(u64),
    Button(Btn),
    Address,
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

pub struct Tab {
    pub id: u64,
    pub webview: WebView,
    pub title: String,
    pub url: String,
    pub loading: bool,
    label: Label,
    width: Anim,
    hover: Anim,
    close_hover: Anim,
    active: Anim,
    pub closing: bool,
    /// Восстановленная вкладка ещё не загружена: адрес откроется при первом переходе на неё
    /// (пустой — «Главная»)
    pub pending: Option<String>,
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
    /// переход шёл прямо туда, где вкладка окажется. Затухает так же, как раскладка.
    settle: Anim,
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
    pub active: u64,
    next_id: u64,
    pub field: Field,
    btn_hover: [Anim; BTN_COUNT],
    btn_press: [Anim; BTN_COUNT],
    pub pressed: Option<Hit>,
    pub hover: Hit,
    /// Метка активной вкладки
    ind: Indicator,
    load_vis: Anim,
    // Иконки
    ic_back: Label,
    ic_fwd: Label,
    ic_reload: Label,
    ic_add: Label,
    ic_min: Label,
    ic_max: Label,
    ic_restore: Label,
    ic_close: Label,
    ic_tab_close: Label,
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
            active: 0,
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
            pressed: None,
            hover: Hit::Nothing,
            ind: Indicator {
                tab: 0,
                settle: Anim::new(0.0, NORMAL),
                left: Spring::new(0.0, IND_LEAD),
                right: Spring::new(0.0, IND_LEAD),
                half: Anim::new(IND_HALF, NORMAL),
                edges: (0.0, 0.0),
            },
            load_vis: Anim::new(0.0, 8.0),
            ic_back: Label::icon(fs, 14.0, "\u{E72B}", s),
            ic_fwd: Label::icon(fs, 14.0, "\u{E72A}", s),
            ic_reload: Label::icon(fs, 13.0, "\u{E72C}", s),
            ic_add: Label::icon(fs, 12.0, "\u{E710}", s),
            ic_min: Label::icon(fs, 10.0, "\u{E921}", s),
            ic_max: Label::icon(fs, 10.0, "\u{E922}", s),
            ic_restore: Label::icon(fs, 10.0, "\u{E923}", s),
            ic_close: Label::icon(fs, 10.0, "\u{E8BB}", s),
            ic_tab_close: Label::icon(fs, 8.0, "\u{E8BB}", s),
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
        self.tabs.push(Tab {
            id,
            webview,
            title: title.to_string(),
            url: String::new(),
            loading: false,
            label,
            width: Anim::new(0.0, NORMAL),
            hover: Anim::new(0.0, FAST),
            close_hover: Anim::new(0.0, FAST),
            active: Anim::new(0.0, FAST),
            closing: false,
            pending: None,
            x: 0.0,
        });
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
        ] {
            let t = l.text().to_string();
            l.set(fs, &t, scale);
        }
        for t in &mut self.tabs {
            t.label.set(fs, &t.title, scale);
        }
    }

    pub fn set_title(&mut self, fs: &mut FontSystem, id: u64, title: &str) {
        let scale = self.scale;
        if let Some(t) = self.tab_mut(id) {
            t.title = title.to_string();
            t.label.set(fs, title, scale);
        }
    }

    // ─────────── Геометрия ───────────

    fn tab_target_w(&self) -> f32 {
        let n = self.tabs.iter().filter(|t| !t.closing).count().max(1) as f32;
        let avail = self.size.0 - TAB_X0 - 3.0 * CTRL_W - NEW_BTN - 24.0;
        (avail / n - TAB_GAP).clamp(TAB_MIN, TAB_MAX)
    }

    fn btn_rect(&self, b: Btn) -> R {
        let w = self.size.0;
        let ny = STRIP_H + (TOOLBAR_H - NAV_BTN) * 0.5;
        match b {
            Btn::Back => R { x: 8.0, y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::Forward => R { x: 8.0 + NAV_BTN + 4.0, y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::Reload => R { x: 8.0 + 2.0 * (NAV_BTN + 4.0), y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::NewTab => {
                let end = self.tabs.last().map_or(TAB_X0, |t| t.x + t.width.value);
                R { x: end + TAB_GAP, y: TAB_Y, w: NEW_BTN, h: TAB_H }
            }
            Btn::Min => R { x: w - 3.0 * CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
            Btn::Max => R { x: w - 2.0 * CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
            Btn::Close => R { x: w - CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
        }
    }

    fn field_rect(&self) -> R {
        let h = 32.0;
        R { x: FIELD_X, y: STRIP_H + (TOOLBAR_H - h) * 0.5, w: self.size.0 - FIELD_X - 10.0, h }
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

    fn tab_close_rect(t: &Tab) -> R {
        R { x: t.x + t.width.value - 26.0, y: TAB_Y + 4.0, w: 20.0, h: 20.0 }
    }

    /// Область страницы (логические пиксели): x, y, w, h
    pub fn page_rect(&self) -> (f32, f32, f32, f32) {
        let p = if self.maximized { 0.0 } else { PAD };
        let (w, h) = self.size;
        (p, TOP_H, (w - 2.0 * p).max(1.0), (h - TOP_H - p).max(1.0))
    }

    pub fn hit(&self, p: (f32, f32)) -> Hit {
        let (w, h) = self.size;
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
            let mut r = self.btn_rect(b);
            if b == Btn::NewTab {
                // Как и вкладки — на всю высоту полосы
                let top = if self.maximized { 0.0 } else { 4.0 };
                r = R { x: r.x - TAB_GAP * 0.5, y: top, w: r.w + TAB_GAP, h: STRIP_H - top };
            }
            if r.contains(p) {
                return Hit::Button(b);
            }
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
        if p.1 < STRIP_H {
            return Hit::Caption;
        }
        Hit::Nothing
    }

    fn close_visible(&self, t: &Tab) -> bool {
        t.width.value > 72.0 || t.id == self.active
    }

    // ─────────── Анимации ───────────

    /// Двигает все анимации на dt. Возвращает true, если нужен ещё кадр.
    pub fn step(&mut self, dt: f32) -> bool {
        let mut busy = false;
        let target_w = self.tab_target_w();
        let hover = self.hover;
        let pressed = self.pressed;

        // Вкладки: ширина и раскладка (позиции — накопительная сумма текущих ширин)
        let mut x = TAB_X0;
        for t in &mut self.tabs {
            t.width.set(if t.closing { 0.0 } else { target_w });
            t.hover.set(if !t.closing && matches!(hover, Hit::Tab(id) | Hit::TabClose(id) if id == t.id) { 1.0 } else { 0.0 });
            t.close_hover.set(if hover == Hit::TabClose(t.id) { 1.0 } else { 0.0 });
            t.active.set(if t.id == self.active && !t.closing { 1.0 } else { 0.0 });
            busy |= t.width.step(dt);
            busy |= t.hover.step(dt);
            busy |= t.close_hover.step(dt);
            busy |= t.active.step(dt);
            t.x = x;
            let w = t.width.value;
            // Зазор появляется и исчезает вместе с вкладкой, пропорционально её ширине:
            // так раскладка затухает ровно по экспоненте, и метка гасит её точно
            x += w + TAB_GAP * (w / target_w).min(1.0);
        }
        // Удаляем закрытые вкладки, когда они схлопнулись
        self.tabs.retain(|t| !(t.closing && t.width.value < 0.5));

        busy |= self.step_indicator(dt, target_w);

        for b in ALL_BTNS {
            let i = b as usize;
            self.btn_hover[i].set(if hover == Hit::Button(b) { 1.0 } else { 0.0 });
            self.btn_press[i].set(if pressed == Some(Hit::Button(b)) && hover == Hit::Button(b) { 1.0 } else { 0.0 });
            busy |= self.btn_hover[i].step(dt);
            busy |= self.btn_press[i].step(dt);
        }

        self.field.focus.set(if self.field.focused { 1.0 } else { 0.0 });
        self.field.hover.set(if hover == Hit::Address { 1.0 } else { 0.0 });
        busy |= self.field.focus.step(dt);
        busy |= self.field.hover.step(dt);

        // «Главная» — встроенная страница, открывается мгновенно: полоса загрузки ей ни к чему
        let loading = self.active_tab().is_some_and(|t| t.loading && !is_home(&t.url));
        self.load_vis.set(if loading { 1.0 } else { 0.0 });
        busy |= self.load_vis.step(dt);
        busy |= self.load_vis.value > 0.001; // полоса загрузки бежит непрерывно

        busy
    }

    /// Шаг метки активной вкладки (см. `Indicator`); раскладка вкладок на этот кадр уже
    /// посчитана. Возвращает true, если нужен ещё кадр.
    fn step_indicator(&mut self, dt: f32, target_w: f32) -> bool {
        let active = self.active;
        let mut open = self.tabs.iter().filter(|t| !t.closing).enumerate();
        let Some((i, t)) = open.find(|(_, t)| t.id == active) else { return false };
        // Центр вкладки сейчас и там, где он окажется, когда раскладка доедет
        let live = t.x + t.width.value * 0.5;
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
                // Компенсация раскладки начнёт гаснуть со следующего кадра — вместе с ней
                ind.settle.snap(goal - live);
                ind.settle.set(0.0);
                ind.left.value = l0 - (goal - h);
                ind.right.value = r0 - (goal + h);
                let rightward = goal > (l0 + r0) * 0.5;
                ind.left.omega = if rightward { IND_TRAIL } else { IND_LEAD };
                ind.right.omega = if rightward { IND_LEAD } else { IND_TRAIL };
                busy = true;
            } else if ind.settle.value != 0.0 {
                ind.settle.step(dt);
                // Десятые доли пикселя глазу не видны — не рисуем кадры ради них
                if ind.settle.value.abs() < 0.1 {
                    ind.settle.snap(0.0);
                }
                busy = true;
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
        let inner = (fr.w - 2.0 * FIELD_PAD) * s;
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
        let fr = self.field_rect();
        let s = self.scale;
        let local = (x - fr.x - FIELD_PAD) * s + self.field.scroll;
        self.field.label.index_at(local)
    }

    pub fn caret_visible(&self) -> bool {
        self.field.focused && (self.field.blink_epoch.elapsed().as_millis() / 530) % 2 == 0
    }

    // ─────────── Отрисовка ───────────

    pub fn build<'a>(&'a self, time: f32, bg: &mut Vec<Quad>, fg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) {
        let s = self.scale;
        let (w, h) = self.size;
        let target_w = self.tab_target_w();

        // Панель инструментов (и рамка вокруг страницы)
        bg.push(Quad::new(R { x: 0.0, y: STRIP_H, w, h: h - STRIP_H }.px(s), theme::TOOLBAR_BG, 0.0));

        // Вкладки
        for t in &self.tabs {
            let r = Self::tab_rect(t);
            if r.w < 1.0 {
                continue;
            }
            let vis = (t.width.value / target_w).clamp(0.0, 1.0);
            let hover_c = with_alpha(theme::TAB_HOVER, t.hover.value);
            let c = mix(hover_c, theme::TOOLBAR_BG, t.active.value);
            if c[3] > 0.001 {
                bg.push(Quad::new(r.px(s), with_alpha(c, vis), 8.0 * s));
            }
            // Непрозрачный цвет под текстом — для плавного «затухания» заголовка
            let under = mix(theme::STRIP_BG, [c[0], c[1], c[2], 1.0], c[3]);

            let show_close = self.close_visible(t);
            let text_right = r.x + r.w - if show_close { 30.0 } else { 10.0 };
            let tx = r.x + 12.0;
            let lh = t.label.line_h();
            let ty = (r.y + r.h * 0.5) * s - lh * 0.5;
            let tc = mix(theme::TEXT_DIM, theme::TEXT, t.active.value.max(t.hover.value * 0.6));
            texts.push(Text {
                label: &t.label,
                x: tx * s,
                y: ty,
                clip: [tx * s, r.y * s, text_right * s, (r.y + r.h) * s],
                color: with_alpha(tc, vis),
            });
            // Затухание текста у правого края
            if t.label.width() > (text_right - tx) * s {
                let fw = 18.0;
                fg.push(Quad::gradient(
                    R { x: text_right - fw, y: r.y + 2.0, w: fw, h: r.h - 4.0 }.px(s),
                    [under[0], under[1], under[2], 0.0],
                    under,
                ));
            }

            if show_close {
                let cr = Self::tab_close_rect(t);
                let a = t.active.value.max(t.hover.value) * vis;
                if t.close_hover.value > 0.001 {
                    fg.push(Quad::new(cr.px(s), with_alpha(theme::HOVER, t.close_hover.value * 1.4), 6.0 * s));
                }
                self.icon(&self.ic_tab_close, cr, with_alpha(mix(theme::TEXT_DIM, theme::TEXT, t.close_hover.value), a), texts);
            }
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
            let ic = if b == Btn::Close { mix(theme::TEXT_DIM, [1.0; 4], hv) } else { mix(theme::TEXT_DIM, theme::TEXT, hv) };
            self.icon(icon, r, ic, texts);
        }

        // Адресная строка
        let f = &self.field;
        let fr = self.field_rect();
        let fbg = mix(mix(theme::FIELD_BG, theme::TAB_HOVER, f.hover.value * 0.5), theme::FIELD_BG_FOCUS, f.focus.value);
        let border = mix(with_alpha(theme::ACCENT_DIM, 0.0), theme::ACCENT_DIM, f.focus.value);
        bg.push(Quad::new(fr.px(s), fbg, 10.0 * s).with_border(1.0 * s, border));

        let text_x = (fr.x + FIELD_PAD) * s - f.scroll;
        let lh = f.label.line_h();
        let ty = (fr.y + fr.h * 0.5) * s - lh * 0.5;
        let clip = [(fr.x + FIELD_PAD - 2.0) * s, fr.y * s, (fr.x + fr.w - FIELD_PAD + 2.0) * s, (fr.y + fr.h) * s];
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

    fn icon<'a>(&self, label: &'a Label, r: R, color: Rgba, texts: &mut Vec<Text<'a>>) {
        let s = self.scale;
        let x = (r.x + r.w * 0.5) * s - label.width() * 0.5;
        let y = (r.y + r.h * 0.5) * s - label.line_h() * 0.5;
        texts.push(Text { label, x, y, clip: r.px(s).into_clip(), color });
    }
}

trait IntoClip {
    fn into_clip(self) -> [f32; 4];
}
impl IntoClip for [f32; 4] {
    fn into_clip(self) -> [f32; 4] {
        [self[0], self[1], self[0] + self[2], self[1] + self[3]]
    }
}
