//! Общая основа для модальных меню («Параметры», «Расширения», «Пароли», «Cookie»):
//! прямоугольная панель по центру поверх размытого браузера, боковая колонка с поиском,
//! разделами и переходом в другие меню, прокручиваемый список и раскладка с привязкой
//! к физическим пикселям.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use glyphon::FontSystem;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::gfx::{Label, Quad, Text};
use crate::hotkeys::{self, Action};
use crate::i18n::Lang;
use crate::theme::{self, Rgba, mix, with_alpha};

/// x, y, w, h — логические пиксели
pub type R = [f32; 4];

pub fn contains(r: R, p: (f32, f32)) -> bool {
    p.0 >= r[0] && p.0 < r[0] + r[2] && p.1 >= r[1] && p.1 < r[1] + r[3]
}

/// Пересечение по вертикали с полосой [top, bottom)
pub fn vcut(r: R, top: f32, bottom: f32) -> R {
    let y0 = r[1].max(top);
    let y1 = (r[1] + r[3]).min(bottom);
    [r[0], y0, r[2], (y1 - y0).max(0.0)]
}

/// Для поиска: без регистра, «ё» = «е»
pub fn norm(s: &str) -> String {
    s.to_lowercase().replace('ё', "е")
}

pub fn anim_id(kind: u64, a: u64, b: u64) -> u64 {
    (kind << 48) | ((a & 0xFF_FFFF) << 24) | (b & 0xFF_FFFF)
}

pub const SIDE: f32 = 214.0;
pub const BASE_HEIGHT: f32 = 540.0;
pub const RADIUS: f32 = 14.0;
/// Появление/исчезание окна — пружина (ω, 1/с): 95% пути примерно за 200 мс.
/// Трогается плавно, с нулевой скорости: первый кадр почти не отличается от страницы,
/// а не прыгает сразу на десятую часть пути, как экспонента.
pub const SHOW_OMEGA: f32 = 24.0;
/// Ниже этого значения окно считается закрытым
pub const HIDDEN: f32 = 0.02;
pub const QUERY_MAX: usize = 64;
/// Шаг прокрутки колёсиком, логические пиксели
pub const WHEEL_STEP: f32 = 60.0;

pub const ICON_SEARCH: &str = "\u{E721}";
pub const ICON_CLEAR: &str = "\u{E711}";
pub const ICON_SETTINGS: &str = "\u{E713}";
pub const ICON_HISTORY: &str = "\u{E81C}";
pub const ICON_DOWNLOADS: &str = "\u{E896}";
pub const ICON_EXTENSIONS: &str = "\u{EA86}";
pub const ICON_PASSWORDS: &str = "\u{E8D7}";
pub const ICON_COOKIES: &str = "\u{EA18}";

/// Модальное окно браузера (общий список для переключения между окнами из боковой колонки).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuKind {
    Settings,
    History,
    Downloads,
    Extensions,
    Passwords,
    Cookies,
}

impl MenuKind {
    pub const ALL: [MenuKind; 6] = [
        MenuKind::Settings,
        MenuKind::History,
        MenuKind::Downloads,
        MenuKind::Extensions,
        MenuKind::Passwords,
        MenuKind::Cookies,
    ];

    pub const fn title(self, lang: Lang) -> &'static str {
        match self {
            MenuKind::Settings => lang.pick("Параметры", "Settings"),
            MenuKind::History => lang.pick("История", "History"),
            MenuKind::Downloads => lang.pick("Загрузки", "Downloads"),
            MenuKind::Extensions => lang.pick("Расширения", "Extensions"),
            MenuKind::Passwords => lang.pick("Пароли", "Passwords"),
            MenuKind::Cookies => lang.pick("Cookie", "Cookies"),
        }
    }

    pub const fn icon(self) -> &'static str {
        match self {
            MenuKind::Settings => ICON_SETTINGS,
            MenuKind::History => ICON_HISTORY,
            MenuKind::Downloads => ICON_DOWNLOADS,
            MenuKind::Extensions => ICON_EXTENSIONS,
            MenuKind::Passwords => ICON_PASSWORDS,
            MenuKind::Cookies => ICON_COOKIES,
        }
    }

    pub const fn action(self) -> Action {
        match self {
            MenuKind::Settings => Action::Settings,
            MenuKind::History => Action::History,
            MenuKind::Downloads => Action::Downloads,
            MenuKind::Extensions => Action::Extensions,
            MenuKind::Passwords => Action::Passwords,
            MenuKind::Cookies => Action::Cookies,
        }
    }

    pub fn shortcut(self) -> String {
        hotkeys::primary_key(self.action()).unwrap_or_default()
    }

    pub fn shortcut_compact(self) -> String {
        hotkeys::primary_key_compact(self.action()).unwrap_or_default()
    }

    pub fn close_hint(self, lang: Lang) -> String {
        let sc = self.shortcut();
        let chosen = if !sc.is_empty() && sc.chars().count() <= 11 {
            Some(sc)
        } else {
            let compact = self.shortcut_compact();
            if !compact.is_empty() && compact.chars().count() <= 12 { Some(compact) } else { None }
        };
        match chosen {
            Some(key) => match lang {
                Lang::Ru => format!("{key}  или  Esc — закрыть"),
                Lang::En => format!("{key}  or  Esc — close"),
            },
            None => lang.pick("Esc — закрыть", "Esc — close").into(),
        }
    }
}

// ─── Привязка к пикселям ───
//
// Окно появляется с увеличением (94 % → 100 %). Если просто умножать координаты,
// тонкая рамка каждый кадр попадает между пикселями экрана и выглядит то чёткой линией,
// то размытой в две: рамки мерцают. Поэтому раскладка — дерево опор. Углы панели встают
// в целые пиксели, каждая опора отстоит от своей родительской на целое число пикселей,
// а элементы — на целое число пикселей от своей опоры. Края и линии всегда ровно по
// пикселям. Смещения при увеличении только растут: блоки расходятся от центра по пикселю,
// не дёргаясь туда-обратно, а зазоры внутри блока не скачут — всё в нём отсчитано от
// одной опоры. То, что плавно ездит (метка раздела, «таблетка» выбора, бегунок
// переключателя), стоит между двумя опорами и пикселей не держится, но в покое попадает
// ровно на опору.

#[derive(Clone, Copy)]
pub enum Rule {
    /// Угол панели: ближайший пиксель к своему месту при текущем увеличении
    Root,
    /// x — от опоры `.0`, y — от опоры `.1`; смещение округляется до пикселя
    From(usize, usize),
    /// Между опорами `.0` и `.1`, доля `.2`; `.3` — тоже встать в целый пиксель
    Between(usize, usize, f32, bool),
    /// Опора `.0`, сдвинутая вправо на `.1` физических пикселей: ширина надписи
    /// (текст вместе с панелью не масштабируется)
    Shift(usize, f32),
}

/// Опора раскладки: точка (логические px) и правило, по которому она встаёт в пиксели
#[derive(Clone, Copy)]
pub struct Anchor {
    pub x: f32,
    pub y: f32,
    pub rule: Rule,
}

/// Корневые опоры: левый верхний и правый нижний углы панели
pub const TL: usize = 0;
pub const BR: usize = 1;

/// Прямоугольник (логические px): левый и верхний края — от опоры `at`, правый и
/// нижний — от опор `fx`/`fy` (без них — левый/верхний край плюс размер)
#[derive(Clone, Copy)]
pub struct Place {
    pub r: R,
    pub at: usize,
    pub fx: Option<usize>,
    pub fy: Option<usize>,
}

impl Place {
    pub fn new(r: R, at: usize) -> Self {
        Self { r, at, fx: None, fy: None }
    }
    pub fn far(self, fx: usize, fy: usize) -> Self {
        Self { fx: Some(fx), fy: Some(fy), ..self }
    }
    pub fn far_x(self, fx: usize) -> Self {
        Self { fx: Some(fx), ..self }
    }
    pub fn far_y(self, fy: usize) -> Self {
        Self { fy: Some(fy), ..self }
    }
}

/// Скруглённый прямоугольник
pub struct Q {
    pub p: Place,
    pub c: Rgba,
    /// Конечный цвет горизонтального градиента (если `None` — сплошная заливка `c`)
    pub c1: Option<Rgba>,
    pub radius: f32,
    pub border: Option<(f32, Rgba)>,
    /// Видимая полоса по вертикали: верх и низ — y опор
    pub vclip: Option<(usize, usize)>,
}

impl Q {
    pub fn new(p: Place, c: Rgba, radius: f32) -> Self {
        Self { p, c, c1: None, radius, border: None, vclip: None }
    }
    pub fn gradient_to(mut self, c1: Rgba) -> Self {
        self.c1 = Some(c1);
        self
    }
    pub fn border(mut self, w: f32, c: Rgba) -> Self {
        self.border = Some((w, c));
        self
    }
    pub fn vclip(mut self, v: Option<(usize, usize)>) -> Self {
        self.vclip = v;
        self
    }
}

pub enum El<H> {
    Quad(Q),
    /// Надпись: точка `p` от опоры `at`. По x это левый край, середина или правый край
    /// надписи (`ax` = 0, 0.5, 1), по y — середина строки.
    Text { label: usize, at: usize, p: (f32, f32), ax: f32, clip: Place, c: Rgba },
    Hit { r: R, hit: H },
}

/// Раскладка кадра: элементы и опоры
pub struct Lay<H> {
    pub els: Vec<El<H>>,
    pub an: Vec<Anchor>,
}

impl<H> Lay<H> {
    /// Опора в точке (x, y): x отсчитывается от опоры `xp`, y — от `yp`
    pub fn pin(&mut self, xp: usize, yp: usize, x: f32, y: f32) -> usize {
        self.an.push(Anchor { x, y, rule: Rule::From(xp, yp) });
        self.an.len() - 1
    }

    /// Опора между `a` и `b` (доля `t`); `snap` — встать в целый пиксель
    pub fn tween(&mut self, a: usize, b: usize, t: f32, snap: bool) -> usize {
        let (pa, pb) = (self.an[a], self.an[b]);
        let (x, y) = (pa.x + (pb.x - pa.x) * t, pa.y + (pb.y - pa.y) * t);
        self.an.push(Anchor { x, y, rule: Rule::Between(a, b, t, snap) });
        self.an.len() - 1
    }

    /// Опора `p`, сдвинутая вправо на ширину надписи `w` (физ. px; `scale` — масштаб экрана)
    pub fn shift(&mut self, p: usize, w: f32, scale: f32) -> usize {
        let pa = self.an[p];
        self.an.push(Anchor { x: pa.x + w / scale, y: pa.y, rule: Rule::Shift(p, w) });
        self.an.len() - 1
    }

    pub fn x(&self, a: usize) -> f32 {
        self.an[a].x
    }

    pub fn y(&self, a: usize) -> f32 {
        self.an[a].y
    }

    pub fn quad(&mut self, q: Q) {
        self.els.push(El::Quad(q));
    }

    pub fn text(&mut self, label: usize, at: usize, p: (f32, f32), ax: f32, clip: Place, c: Rgba) {
        self.els.push(El::Text { label, at, p, ax, clip, c });
    }

    pub fn hit(&mut self, r: R, hit: H) {
        self.els.push(El::Hit { r, hit });
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Normal,
    Bold,
    Icon,
}

/// Кэш отрендеренных однострочных подписей с поиском за O(1) без выделения `String` при попадании.
#[derive(Default)]
pub struct LabelCache {
    items: Vec<Label>,
    index: HashMap<(u32, Font), HashMap<String, usize>>,
}

impl LabelCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_or_insert(
        &mut self,
        fs: &mut FontSystem,
        text: &str,
        size: f32,
        font: Font,
        scale: f32,
    ) -> usize {
        let key = (size.to_bits(), font);
        let i = if let Some(&i) = self.index.get(&key).and_then(|m| m.get(text)) {
            i
        } else {
            let l = match font {
                Font::Normal => Label::new(fs, size),
                Font::Bold => Label::bold(fs, size),
                Font::Icon => Label::icon(fs, size, text, scale),
            };
            let idx = self.items.len();
            self.items.push(l);
            self.index.entry(key).or_default().insert(text.to_string(), idx);
            idx
        };
        self.items[i].set(fs, text, scale);
        i
    }

    pub fn get(&self, idx: usize) -> &Label {
        &self.items[idx]
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.index.clear();
    }
}

/// Описание «обвязки» панели (заголовок, поиск, разделы, переход в другие меню, подсказка)
pub struct ChromeCfg<'a, H> {
    pub current: MenuKind,
    pub lang: Lang,
    pub title: &'a str,
    pub search_placeholder: &'a str,
    pub search_results_title: &'a str,
    pub sections: &'a [&'a str],
    /// Необязательные счётчики справа от названий разделов
    pub badges: Option<&'a [usize]>,
    pub hint: &'a str,
    pub outside: H,
    pub panel: H,
    pub search_box: H,
    pub clear_search: H,
    pub section_hit: fn(usize) -> H,
    pub switch_hit: fn(MenuKind) -> H,
}

/// Геометрия и опоры правой части панели после отрисовки «обвязки»
#[derive(Clone, Copy)]
pub struct ChromeGeom {
    pub mx: f32,
    pub my: f32,
    pub mw: f32,
    pub mh: f32,
    pub cx: f32,
    pub cw: f32,
    pub right: f32,
    pub fade: f32,
    pub dy: f32,
    pub ca: usize,
    pub rg: usize,
}

/// Геометрия прокручиваемого списка
#[derive(Clone, Copy)]
pub struct ListGeom {
    pub top: f32,
    pub bottom: f32,
    pub first_y: f32,
    pub l_top: usize,
    pub l_bot: usize,
    pub l_origin: usize,
    pub clip: Place,
    pub vc: Option<(usize, usize)>,
}

impl ListGeom {
    /// Область обрезки текста: по X — `[x, x + w]` (левый край от `xa`, правый — от `fx`, если задан),
    /// по Y — строго видимая полоса списка `[self.top, self.bottom]`.
    pub fn text_clip<H>(&self, l: &mut Lay<H>, x: f32, w: f32, xa: usize, fx: Option<usize>) -> Place {
        let tl = l.pin(xa, self.l_top, x, self.top);
        let p = Place::new([x, self.top, w, self.bottom - self.top], tl).far_y(self.l_bot);
        match fx {
            Some(r) => p.far_x(r),
            None => p,
        }
    }

    /// Пересекает прямоугольник `r` по вертикали с видимой полосой списка `[self.top, self.bottom]`.
    /// Возвращает `None`, если прямоугольник целиком вне видимой области.
    pub fn clip_rect<H>(
        &self,
        l: &mut Lay<H>,
        r: R,
        at: usize,
        fx: Option<usize>,
        fy: Option<usize>,
    ) -> Option<Place> {
        let cv = vcut(r, self.top, self.bottom);
        if cv[3] <= 0.0 {
            return None;
        }
        let top_a = if r[1] < self.top { self.l_top } else { at };
        let tl = l.pin(at, top_a, cv[0], cv[1]);
        let mut p = Place::new(cv, tl);
        if let Some(rx) = fx {
            p = p.far_x(rx);
        }
        if r[1] + r[3] > self.bottom {
            p = p.far_y(self.l_bot);
        } else if let Some(by) = fy {
            p = p.far_y(by);
        }
        Some(p)
    }
}

/// Общее состояние модального окна (появление, поиск, разделы, прокрутка, кэши)
pub struct Panel<H> {
    pub open: bool,
    show: Spring,
    /// Целевая максимальная высота панели (логические px; по умолчанию `BASE_HEIGHT`)
    max_height: f32,
    /// Плавное изменение высоты панели при смене настройки на лету
    height: Option<Spring>,
    /// Высота окна на прошлом кадре (чтобы ресайз окна браузера не запаздывал за пружиной)
    prev_win_h: f32,
    /// Показывать ли каретку в боковом поле поиска
    search_caret: bool,
    pub section: usize,
    query: String,
    content: Anim,
    pub scroll: Anim,
    pub scroll_max: f32,
    /// Прокрутка левой боковой колонки (независимо от правой части)
    pub side_scroll: Anim,
    pub side_scroll_max: f32,
    /// Области левой и правой частей панели последнего кадра (логические px)
    side_rect: R,
    content_rect: R,
    reveal_section: bool,
    closed_at: Option<Instant>,
    pub hover: H,
    pub pressed: Option<H>,
    labels: LabelCache,
    anims: HashMap<u64, Anim>,
    els: Vec<El<H>>,
    hits: Vec<(R, H)>,
    anchors: Vec<Anchor>,
    pub busy: bool,
    pub scale: f32,
    pub win: (f32, f32),
}

impl<H: Copy + PartialEq> Panel<H> {
    pub fn new(none: H) -> Self {
        Self {
            open: false,
            show: Spring::new(0.0, SHOW_OMEGA).with_eps(0.003),
            max_height: BASE_HEIGHT,
            height: None,
            prev_win_h: 0.0,
            search_caret: true,
            section: 0,
            query: String::new(),
            content: Anim::new(1.0, NORMAL),
            scroll: Anim::new(0.0, NORMAL),
            scroll_max: 0.0,
            side_scroll: Anim::new(0.0, NORMAL),
            side_scroll_max: 0.0,
            side_rect: [0.0; 4],
            content_rect: [0.0; 4],
            reveal_section: false,
            closed_at: None,
            hover: none,
            pressed: None,
            labels: LabelCache::new(),
            anims: HashMap::new(),
            els: Vec::new(),
            hits: Vec::new(),
            anchors: Vec::new(),
            busy: false,
            scale: 1.0,
            win: (0.0, 0.0),
        }
    }

    /// Окно на экране (открыто или ещё исчезает)
    pub fn visible(&self) -> bool {
        self.open || self.show.value > HIDDEN
    }

    pub fn blur(&self) -> f32 {
        self.alpha()
    }

    /// Непрозрачность окна целиком (появление/исчезание)
    pub fn alpha(&self) -> f32 {
        // Пружина, развёрнутая на полпути, может чуть выйти за 0..1
        self.show.value.clamp(0.0, 1.0)
    }

    pub fn show_value(&self) -> f32 {
        self.show.value
    }

    /// Затемнение браузера позади окна
    pub fn dim(&self) -> Rgba {
        [0.05, 0.04, 0.07, 0.30 * self.alpha()]
    }

    /// Закрывание доиграло — пора вернуть страницу
    pub fn finished_closing(&self) -> bool {
        !self.open && self.show.value <= HIDDEN
    }

    /// Задаёт максимальную высоту панели (логические px, не ниже 220).
    pub fn set_max_height(&mut self, max_h: f32) {
        self.max_height = max_h.max(220.0);
    }

    /// Включает или скрывает каретку в боковом поле поиска (когда фокус перешёл в другое поле ввода).
    pub fn set_search_caret(&mut self, show: bool) {
        self.search_caret = show;
    }

    pub fn snap_closed(&mut self) {
        self.show.snap(0.0);
        self.height = None;
        self.anims.clear();
        if self.labels.len() > 256 {
            self.labels.clear();
        }
    }

    /// Полностью очищает кэш отрендеренных строк (для удаления возможных секретов из памяти).
    pub fn clear_labels(&mut self) {
        self.labels.clear();
    }

    pub fn open(&mut self, remember: Duration, from_show: Option<f32>, none: H) {
        let recent = self.closed_at.is_some_and(|t| t.elapsed() < remember);
        if !recent {
            self.section = 0;
        }
        self.open = true;
        self.query.clear();
        self.side_scroll.snap(0.0);
        self.reveal_section = recent && self.section > 0;
        if let Some(v) = from_show {
            self.show.snap(v);
            self.refade();
        } else {
            self.content.snap(1.0);
            self.scroll.snap(0.0);
        }
        self.hover = none;
        self.pressed = None;
    }

    pub fn close(&mut self, none: H) {
        if self.open {
            self.open = false;
            self.closed_at = Some(Instant::now());
            self.pressed = None;
            self.hover = none;
        }
    }

    pub fn select_section(&mut self, i: usize, count: usize) {
        let i = i.min(count.saturating_sub(1));
        if i != self.section {
            self.section = i;
            self.reveal_section = true;
            self.refade();
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    pub fn set_query(&mut self, q: &str) {
        let q: String = q.chars().filter(|c| !c.is_control()).take(QUERY_MAX).collect();
        if q == self.query {
            return;
        }
        let was = self.searching();
        self.query = q;
        self.scroll.snap(0.0);
        // Плавно — только при входе в поиск и выходе из него, а не на каждую букву
        if was != self.searching() {
            self.refade();
        }
    }

    pub fn type_text(&mut self, text: &str) {
        let q = format!("{}{}", self.query, text);
        self.set_query(&q);
    }

    pub fn backspace(&mut self, word: bool) {
        let mut q = self.query.clone();
        if word {
            let t = q.trim_end().len();
            q.truncate(q[..t].rfind(' ').map_or(0, |i| i + 1));
        } else {
            q.pop();
        }
        self.set_query(&q);
    }

    pub fn refade(&mut self) {
        self.content.snap(0.0);
        self.content.set(1.0);
        self.scroll.snap(0.0);
    }

    /// Прокрутка правой части (списка содержимого)
    pub fn scroll_by(&mut self, d: f32) -> bool {
        let t = (self.scroll.target + d).clamp(0.0, self.scroll_max);
        if (t - self.scroll.target).abs() > 1e-4 {
            self.scroll.set(t);
            true
        } else {
            false
        }
    }

    /// Прокрутка левой боковой колонки
    pub fn scroll_side_by(&mut self, d: f32) -> bool {
        let t = (self.side_scroll.target + d).clamp(0.0, self.side_scroll_max);
        if (t - self.side_scroll.target).abs() > 1e-4 {
            self.side_scroll.set(t);
            true
        } else {
            false
        }
    }

    /// Прокрутка колёсиком по положению курсора:
    /// над левой частью прокручивается боковая колонка, над правой — список содержимого,
    /// вне панели прокрутка игнорируется.
    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        if !self.open {
            return false;
        }
        if contains(self.side_rect, p) {
            self.scroll_side_by(d)
        } else if contains(self.content_rect, p) {
            self.scroll_by(d)
        } else {
            false
        }
    }

    /// Что под курсором (по раскладке последнего кадра — ровно то, что видно)
    pub fn hit(&self, p: (f32, f32), none: H) -> H {
        if !self.open {
            return none;
        }
        self.hits
            .iter()
            .rev()
            .find_map(|&(r, hit)| contains(r, p).then_some(hit))
            .unwrap_or(none)
    }

    pub fn label_of(&mut self, fs: &mut FontSystem, text: &str, size: f32, font: Font) -> usize {
        self.labels.get_or_insert(fs, text, size, font, self.scale)
    }

    pub fn label(&mut self, fs: &mut FontSystem, text: &str, size: f32, bold: bool) -> usize {
        self.label_of(fs, text, size, if bold { Font::Bold } else { Font::Normal })
    }

    /// Ширина надписи в логических пикселях
    pub fn text_w(&self, label: usize) -> f32 {
        self.labels.get(label).width() / self.scale
    }

    /// Текущее значение анимации по ключу, если она уже заведена.
    pub fn anim_value(&self, id: u64) -> Option<f32> {
        self.anims.get(&id).map(|a| a.value)
    }

    /// Мгновенно выставляет существующую анимацию в `value` (или создаёт её с этим значением).
    pub fn snap_anim(&mut self, id: u64, value: f32) {
        self.anims
            .entry(id)
            .and_modify(|a| a.snap(value))
            .or_insert_with(|| Anim::new(value, NORMAL));
    }

    /// Анимация, привязанная к элементу. Новая начинает сразу с цели (без «влёта»).
    pub fn anim(&mut self, id: u64, target: f32, rate: f32, dt: f32) -> f32 {
        let a = self.anims.entry(id).or_insert_with(|| Anim::new(target, rate));
        a.set(target);
        self.busy |= a.step(dt);
        a.value
    }

    pub fn hover_anim(&mut self, id: u64, hit: H, dt: f32) -> f32 {
        let t = if self.hover == hit { 1.0 } else { 0.0 };
        self.anim(id, t, FAST, dt)
    }

    /// Шаг общих анимаций; возвращает `false`, если окно полностью скрыто и раскладка не нужна.
    pub fn begin_frame(&mut self, scale: f32, dt: f32, win: (f32, f32)) -> bool {
        self.busy = false;
        self.scale = scale;
        self.win = win;
        self.show.target = if self.open { 1.0 } else { 0.0 };
        self.busy |= self.show.step(dt);
        self.busy |= self.content.step(dt);
        if !self.visible() {
            self.els.clear();
            self.hits.clear();
            self.anchors.clear();
            self.side_rect = [0.0; 4];
            self.content_rect = [0.0; 4];
            return false;
        }
        true
    }

    /// Рисует тень, панель, боковую колонку (заголовок, поиск, разделы, подсказку) и заголовок контента.
    pub fn draw_chrome(
        &mut self,
        fs: &mut FontSystem,
        dt: f32,
        cfg: &ChromeCfg<'_, H>,
        head_clip_right: Option<f32>,
    ) -> (Lay<H>, ChromeGeom) {
        let scale = self.scale;
        let (ww, wh) = self.win;
        let mw = (ww - 48.0).clamp(320.0, 820.0);
        let avail_h = (wh - 48.0).max(220.0);
        let target_mh = (wh - 48.0).clamp(220.0, self.max_height.max(220.0));
        let mh = match &mut self.height {
            Some(h) if (wh - self.prev_win_h).abs() <= 0.5 => {
                h.target = target_mh;
                self.busy |= h.step(dt);
                h.value.clamp(220.0, avail_h)
            }
            _ => {
                self.height = Some(Spring::new(target_mh, SHOW_OMEGA));
                target_mh
            }
        };
        self.prev_win_h = wh;
        let (mx, my) = ((ww - mw) * 0.5, (wh - mh) * 0.5);
        let panel: R = [mx, my, mw, mh];
        let side_w = SIDE.min(mw);
        self.side_rect = [mx, my, side_w, mh];
        self.content_rect = [mx + side_w, my, (mw - side_w).max(0.0), mh];
        let searching = self.searching();
        let mut l = Lay { els: Vec::with_capacity(160), an: Vec::with_capacity(128) };
        l.an.push(Anchor { x: mx, y: my, rule: Rule::Root }); // TL
        l.an.push(Anchor { x: mx + mw, y: my + mh, rule: Rule::Root }); // BR

        l.hit([0.0, 0.0, ww, wh], cfg.outside);
        l.hit(panel, cfg.panel);

        // Мягкая тень
        for i in 1..=4 {
            let e = 5.0 * i as f32;
            let r: R = [mx - e, my - e + 6.0, mw + 2.0 * e, mh + 2.0 * e];
            l.quad(Q::new(Place::new(r, TL).far(BR, BR), [0.0, 0.0, 0.0, 0.10 / i as f32], RADIUS + e));
        }
        // Панель
        l.quad(Q::new(Place::new(panel, TL).far(BR, BR), theme::TOOLBAR_BG, RADIUS).border(1.0, [1.0, 1.0, 1.0, 0.07]));
        // Боковая колонка (правые углы — прямые). Правый край у обеих частей — от одной опоры.
        let side_r = l.pin(TL, TL, mx + SIDE + 1.0, my);
        let side = |r: R| Place::new(r, TL).far(side_r, BR);
        l.quad(Q::new(side([mx + 1.0, my + 1.0, SIDE, mh - 2.0]), theme::STRIP_BG, RADIUS - 1.0));
        l.quad(Q::new(side([mx + SIDE - RADIUS, my + 1.0, RADIUS + 1.0, mh - 2.0]), theme::STRIP_BG, 0.0));
        let side_clip = side([mx, my, SIDE + 1.0, mh]);

        let title = self.label(fs, cfg.title, 16.0, true);
        l.text(title, TL, (mx + 22.0, my + 32.0), 0.0, side_clip, theme::TEXT);

        // ── Поиск ──
        {
            let fr: R = [mx + 12.0, my + 54.0, SIDE - 24.0, 32.0];
            let f = l.pin(TL, TL, fr[0], fr[1]);
            let f_br = l.pin(side_r, f, fr[0] + fr[2], fr[1] + fr[3]);
            let field = Place::new(fr, f).far(f_br, f_br);
            let fmid = fr[1] + fr[3] * 0.5;
            let hv = self.hover_anim(anim_id(9, 0, 0), cfg.search_box, dt);
            let act = self.anim(anim_id(9, 0, 1), searching as u8 as f32, FAST, dt);
            let border = mix(with_alpha(theme::ACCENT_DIM, 0.45 + 0.35 * hv), theme::ACCENT_DIM, act);
            l.quad(Q::new(field, mix(theme::FIELD_BG, theme::FIELD_BG_FOCUS, act), 8.0).border(1.0, border));
            l.hit(fr, cfg.search_box);
            let icon = self.label_of(fs, ICON_SEARCH, 13.0, Font::Icon);
            l.text(icon, f, (fr[0] + 11.0, fmid), 0.0, field, mix(theme::TEXT_FAINT, theme::ACCENT, act));
            let tx = fr[0] + 32.0;
            let clear_w = if searching { 26.0 } else { 0.0 };
            let text_r: R = [tx, fr[1], fr[2] - 32.0 - 8.0 - clear_w, fr[3]];
            let text_clip = Place::new(text_r, f).far(f_br, f_br);
            let text_end = text_r[0] + text_r[2] - 2.0;
            if self.query.is_empty() {
                let ph = self.label(fs, cfg.search_placeholder, 12.5, false);
                l.text(ph, f, (tx, fmid), 0.0, text_clip, theme::TEXT_FAINT);
            }
            let ql = self.label(fs, &self.query.clone(), 12.5, false);
            let qw = if self.query.is_empty() { 0.0 } else { self.labels.get(ql).width() };
            let caret = if tx + qw / scale <= text_end {
                let qa = l.pin(f, f, tx, fmid);
                if !self.query.is_empty() {
                    l.text(ql, qa, (tx, fmid), 0.0, text_clip, theme::TEXT);
                }
                l.shift(qa, qw, scale)
            } else {
                let qa = l.pin(f_br, f, text_end, fmid);
                l.text(ql, qa, (text_end, fmid), 1.0, text_clip, theme::TEXT);
                qa
            };
            if self.search_caret {
                l.quad(Q::new(
                    Place::new([l.x(caret) + 1.0, fmid - 8.0, 1.5, 16.0], caret),
                    with_alpha(theme::ACCENT, 0.85),
                    0.75,
                ));
            }
            if searching {
                let cr: R = [fr[0] + fr[2] - 28.0, fr[1] + 4.0, 24.0, 24.0];
                let ca = l.pin(f_br, f, cr[0], cr[1]);
                let hv = self.hover_anim(anim_id(9, 1, 0), cfg.clear_search, dt);
                if hv > 0.001 {
                    l.quad(Q::new(Place::new(cr, ca), with_alpha(theme::HOVER, hv * 1.5), 6.0));
                }
                let x = self.label_of(fs, ICON_CLEAR, 9.0, Font::Icon);
                let mid = (cr[0] + cr[2] * 0.5, cr[1] + cr[3] * 0.5);
                l.text(x, ca, mid, 0.5, Place::new(cr, ca), mix(theme::TEXT_DIM, theme::TEXT, hv));
                l.hit(cr, cfg.clear_search);
            }
        }

        // ── Прокручиваемая область боковой колонки (разделы + переходы в другие окна) ──
        let item_h = if cfg.sections.len() >= 7 {
            32.0
        } else if cfg.sections.len() == 6 {
            34.0
        } else {
            36.0
        };
        let step = item_h + 2.0;
        let side_top = my + 92.0;
        let side_first_y = my + 98.0;
        let side_bottom = (my + mh - 38.0).max(side_top);
        let side_l_top = l.pin(TL, TL, mx, side_top);
        let side_l_bot = l.pin(side_r, BR, mx + SIDE + 1.0, side_bottom);
        let side_list_clip =
            Place::new([mx, side_top, SIDE + 1.0, side_bottom - side_top], side_l_top).far(side_l_bot, side_l_bot);
        let side_vc = Some((side_l_top, side_l_bot));

        let sections_h = if cfg.sections.is_empty() { 0.0 } else { cfg.sections.len() as f32 * step - 2.0 };
        let sections_bottom = side_first_y + sections_h;
        let nav_h = 27.0;
        let nav_step = nav_h + 2.0;
        let nav_count = MenuKind::ALL.len().saturating_sub(1);
        let nav_block_h = if nav_count == 0 { 0.0 } else { nav_count as f32 * nav_step - 2.0 };
        let nav_bottom_pinned = my + mh - 42.0;
        let nav_top_pinned = nav_bottom_pinned - nav_block_h;
        let nav_gap = if cfg.sections.len() >= 7 { 14.0 } else { 18.0 };
        let nav_top_flow = if cfg.sections.is_empty() { side_first_y + 10.0 } else { sections_bottom + nav_gap };
        let nav_top_base = nav_top_pinned.max(nav_top_flow);
        let div_y_base = nav_top_base - (nav_gap * 0.5).min(9.0);
        let content_bottom =
            if nav_count > 0 { nav_top_base + nav_block_h + 4.0 } else { sections_bottom + 4.0 };

        self.side_scroll_max = (content_bottom - side_bottom).max(0.0);
        if self.side_scroll.target > self.side_scroll_max {
            self.side_scroll.set(self.side_scroll_max);
        }
        if self.reveal_section {
            self.reveal_section = false;
            if self.section < cfg.sections.len() {
                let item_top = self.section as f32 * step;
                let item_bot = item_top + item_h;
                let view_h = (side_bottom - side_first_y).max(0.0);
                let cur = self.side_scroll.target;
                let next = if item_top < cur {
                    item_top
                } else if item_bot > cur + view_h {
                    (item_bot + 4.0 - view_h).max(0.0)
                } else {
                    cur
                };
                self.side_scroll.set(next.clamp(0.0, self.side_scroll_max));
            }
        }
        self.busy |= self.side_scroll.step(dt);
        let side_scroll = self.side_scroll.value;

        // ── Разделы ──
        let mut items: Vec<(usize, usize)> = Vec::with_capacity(cfg.sections.len());
        for (i, name) in cfg.sections.iter().enumerate() {
            let r: R = [mx + 10.0, side_first_y + i as f32 * step - side_scroll, SIDE - 20.0, item_h];
            let above = items.last().map_or(side_l_top, |&(a, _)| a);
            let a = l.pin(TL, above, r[0], r[1]);
            let b = l.pin(side_r, a, r[0] + r[2], r[1] + r[3]);
            items.push((a, b));
            let hit = (cfg.section_hit)(i);
            let hv = self.hover_anim(anim_id(1, i as u64, 0), hit, dt);
            let on = i == self.section && !searching;
            let act = self.anim(anim_id(2, i as u64, 0), on as u8 as f32, FAST, dt);
            if r[1] + r[3] <= side_top || r[1] >= side_bottom {
                continue;
            }
            let bg = mix(with_alpha(theme::HOVER, hv), with_alpha(theme::ACCENT_DIM, 0.45), act);
            if bg[3] > 0.001 {
                l.quad(Q::new(Place::new(r, a).far(b, b), bg, 8.0).vclip(side_vc));
            }
            let lab = self.label(fs, name, 13.5, false);
            let c = mix(theme::TEXT_DIM, theme::TEXT, act.max(hv * 0.7));
            l.text(lab, a, (r[0] + 16.0, r[1] + item_h * 0.5), 0.0, side_list_clip, c);
            if let Some(badges) = cfg.badges
                && let Some(&n) = badges.get(i)
                && n > 0
            {
                let txt = n.to_string();
                let bl = self.label(fs, &txt, 11.5, false);
                let bc = mix(theme::TEXT_FAINT, theme::TEXT_DIM, act.max(hv * 0.7));
                l.text(bl, b, (r[0] + r[2] - 12.0, r[1] + item_h * 0.5), 1.0, side_list_clip, bc);
            }
            let hr = vcut(r, side_top, side_bottom);
            if hr[3] > 0.0 {
                l.hit(hr, hit);
            }
        }
        // Скользящая метка активного раздела
        let ind = self.anim(anim_id(3, 0, 0), self.section as f32 * step, NORMAL, dt);
        let ind_a = self.anim(anim_id(3, 1, 0), (!searching) as u8 as f32, FAST, dt);
        if ind_a > 0.001 && !items.is_empty() {
            let last = items.len() - 1;
            let pos = (ind / step).clamp(0.0, last as f32);
            let lo = (pos.floor() as usize).min(last);
            let hi = (lo + 1).min(last);
            let t = pos - lo as f32;
            let top = l.tween(items[lo].0, items[hi].0, t, false);
            let bottom = l.tween(items[lo].1, items[hi].1, t, false);
            let r: R = [mx + 10.0, l.y(top) + 10.0, 3.0, item_h - 20.0];
            if r[1] + r[3] > side_top && r[1] < side_bottom {
                l.quad(
                    Q::new(Place::new(r, top).far_y(bottom), with_alpha(theme::ACCENT, ind_a), 1.5).vclip(side_vc),
                );
            }
        }

        // ── Переход в другие модальные окна (внизу боковой колонки) ──
        if nav_count > 0 {
            let div_y = div_y_base - side_scroll;
            let nav_top = nav_top_base - side_scroll;
            let div_y_parent = if self.side_scroll_max > 0.0 {
                items.last().map_or(side_l_top, |&(a, _)| a)
            } else {
                BR
            };
            let div_a = l.pin(TL, div_y_parent, mx + 12.0, div_y);
            let div_b = l.pin(side_r, div_a, mx + SIDE - 12.0, div_y + 1.0);
            if div_y + 1.0 > side_top && div_y < side_bottom {
                l.quad(
                    Q::new(
                        Place::new([mx + 12.0, div_y, SIDE - 24.0, 1.0], div_a).far(div_b, div_b),
                        [1.0, 1.0, 1.0, 0.06],
                        0.0,
                    )
                    .vclip(side_vc),
                );
            }
            let mut nav_prev = div_a;
            for (idx, kind) in MenuKind::ALL.into_iter().filter(|&k| k != cfg.current).enumerate() {
                let r: R = [mx + 10.0, nav_top + idx as f32 * nav_step, SIDE - 20.0, nav_h];
                let a = l.pin(TL, nav_prev, r[0], r[1]);
                let b = l.pin(side_r, a, r[0] + r[2], r[1] + r[3]);
                nav_prev = a;
                let hit = (cfg.switch_hit)(kind);
                let hv = self.hover_anim(anim_id(90, kind as u64, 0), hit, dt);
                if r[1] + r[3] <= side_top || r[1] >= side_bottom {
                    continue;
                }
                if hv > 0.001 {
                    l.quad(Q::new(Place::new(r, a).far(b, b), with_alpha(theme::HOVER, hv), 8.0).vclip(side_vc));
                }
                let mid = r[1] + nav_h * 0.5;
                let ic = self.label_of(fs, kind.icon(), 12.5, Font::Icon);
                l.text(ic, a, (r[0] + 19.0, mid), 0.5, side_list_clip, mix(theme::TEXT_FAINT, theme::ACCENT, hv));
                let lab = self.label(fs, kind.title(cfg.lang), 12.5, false);
                let lw = self.text_w(lab);
                l.text(lab, a, (r[0] + 34.0, mid), 0.0, side_list_clip, mix(theme::TEXT_DIM, theme::TEXT, hv));
                let sc = kind.shortcut();
                if !sc.is_empty() {
                    let avail = (r[2] - 12.0) - (34.0 + lw + 8.0);
                    let mut scl = self.label(fs, &sc, 11.0, false);
                    let mut sw = self.text_w(scl);
                    if sw > avail {
                        let compact = kind.shortcut_compact();
                        scl = self.label(fs, &compact, 11.0, false);
                        sw = self.text_w(scl);
                    }
                    if sw <= avail {
                        l.text(
                            scl,
                            b,
                            (r[0] + r[2] - 12.0, mid),
                            1.0,
                            side_list_clip,
                            mix(theme::TEXT_FAINT, theme::TEXT_DIM, hv),
                        );
                    }
                }
                let hr = vcut(r, side_top, side_bottom);
                if hr[3] > 0.0 {
                    l.hit(hr, hit);
                }
            }
        }

        let hint = self.label(fs, cfg.hint, 11.5, false);
        let bottom_left = l.pin(TL, BR, mx, my + mh);
        l.text(hint, bottom_left, (mx + 22.0, my + mh - 22.0), 0.0, side_clip, theme::TEXT_FAINT);

        // ── Правая часть: опоры и заголовок ──
        let fade = self.content.value;
        let dy = (1.0 - fade) * 10.0;
        let cx = mx + SIDE + 30.0;
        let cw = mw - SIDE - 56.0;
        let right = cx + cw;
        let ca = l.pin(TL, TL, cx, my);
        let rg = l.pin(BR, BR, right, my + mh);
        let content_tl = l.pin(TL, TL, mx + SIDE, my);
        let clip_all = Place::new([mx + SIDE, my, mw - SIDE, mh], content_tl).far(BR, BR);

        let head_text = if searching { cfg.search_results_title } else { cfg.sections[self.section] };
        let head = self.label(fs, head_text, 19.0, true);
        let head_clip = match head_clip_right {
            Some(r) => {
                let hr = l.pin(BR, TL, r, my);
                Place::new([cx, my, (r - cx).max(40.0), 56.0], ca).far_x(hr)
            }
            None => clip_all,
        };
        l.text(head, ca, (cx, my + 34.0 + dy), 0.0, head_clip, with_alpha(theme::TEXT, fade));

        let geom = ChromeGeom { mx, my, mw, mh, cx, cw, right, fade, dy, ca, rg };
        (l, geom)
    }

    /// Создаёт опоры прокручиваемой области списка и обновляет прокрутку
    pub fn setup_list(
        &mut self,
        l: &mut Lay<H>,
        g: &ChromeGeom,
        top: f32,
        total_h: f32,
        dt: f32,
    ) -> ListGeom {
        let bottom = g.my + g.mh - 10.0;
        let first_y = top + 6.0;
        let l_top = l.pin(TL, TL, g.mx + SIDE, top);
        let l_bot = l.pin(BR, BR, g.mx + g.mw, bottom);
        let clip = Place::new([g.mx + SIDE, top, g.mw - SIDE, bottom - top], l_top).far(l_bot, l_bot);
        let l_origin = l.pin(g.ca, l_top, g.cx, top);

        self.scroll_max = (total_h - (bottom - first_y)).max(0.0);
        if self.scroll.target > self.scroll_max {
            self.scroll.set(self.scroll_max);
        }
        self.busy |= self.scroll.step(dt);

        ListGeom { top, bottom, first_y, l_top, l_bot, l_origin, clip, vc: Some((l_top, l_bot)) }
    }

    /// Рисует переключатель (42×24), выровненный по правому краю `x_right` и центру `mid`
    #[allow(clippy::too_many_arguments)]
    pub fn draw_toggle(
        &mut self,
        l: &mut Lay<H>,
        anim_kind: u64,
        key: u64,
        on: bool,
        hit: H,
        hit_rect: R,
        x_right: f32,
        mid: f32,
        ra: usize,
        rr: usize,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, fade);
        l.hit(hit_rect, hit);
        let t = self.anim(anim_id(anim_kind, key, 0), on as u8 as f32, NORMAL, dt);
        let hv = self.hover_anim(anim_id(anim_kind, key, 1), hit, dt);
        let (tw, th) = (42.0, 24.0);
        let tr: R = [x_right - tw, mid - th * 0.5, tw, th];
        let ta = l.pin(rr, ra, tr[0], tr[1]);
        let t_br = l.pin(rr, ta, x_right, tr[1] + th);
        let off = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
        let on_c = mix(theme::ACCENT, theme::TEXT, hv * 0.15);
        l.quad(
            Q::new(Place::new(tr, ta).far(t_br, t_br), fa(mix(off, on_c, t)), th * 0.5)
                .border(1.0, fa(with_alpha(theme::ACCENT_DIM, 1.0 - t)))
                .vclip(vc),
        );
        // Бегунок ездит между крайними положениями, в покое стоит ровно в одном из них
        let k = 16.0;
        let ky = mid - k * 0.5;
        let k_off = l.pin(ta, ta, tr[0] + 4.0, ky);
        let k_on = l.pin(t_br, ta, x_right - 4.0 - k, ky);
        let kn = l.tween(k_off, k_on, t, false);
        let knob = Place::new([l.x(kn), ky, k, k], kn);
        l.quad(Q::new(knob, fa(mix(theme::TEXT_DIM, [1.0, 1.0, 1.0, 1.0], t)), k * 0.5).vclip(vc));
    }

    /// Полоса прокрутки, если список не влезает
    pub fn draw_scrollbar(&self, l: &mut Lay<H>, g: &ChromeGeom, lg: &ListGeom) {
        if self.scroll_max > 0.5 {
            let track_h = lg.bottom - lg.top - 8.0;
            let view = lg.bottom - lg.first_y;
            let bar_h = (track_h * view / (view + self.scroll_max)).max(24.0);
            let by = lg.top + 4.0 + (track_h - bar_h) * (self.scroll.value / self.scroll_max).clamp(0.0, 1.0);
            let bar = l.pin(BR, lg.l_top, g.mx + g.mw - 8.0, by);
            l.quad(Q::new(Place::new([g.mx + g.mw - 8.0, by, 3.0, bar_h], bar), with_alpha([1.0, 1.0, 1.0, 0.12], g.fade), 1.5));
        }
    }

    pub fn finish_frame(&mut self, l: Lay<H>) -> bool {
        self.hits.clear();
        for e in &l.els {
            if let El::Hit { r, hit } = *e {
                self.hits.push((r, hit));
            }
        }
        self.els = l.els;
        self.anchors = l.an;
        self.busy
    }

    /// Квадраты и текст слоя меню — с увеличением появления (см. «Привязка к пикселям»).
    /// Прозрачности появления здесь нет: слой ложится на экран целиком, с `alpha()`.
    /// Возвращает область слоя — панель с тенью (физ. пиксели: x, y, ширина, высота).
    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        if !self.visible() || self.anchors.len() < 2 {
            return [0; 4];
        }
        let s = self.scale;
        let k = 0.94 + 0.06 * self.alpha();
        let ks = k * s;
        let (ww, wh) = self.win;
        let (ccx, ccy) = (ww * 0.5, wh * 0.5);
        let an = &self.anchors;
        // Опоры → физические пиксели. Родительская опора всегда раньше дочерней.
        let mut ph: Vec<(f32, f32)> = Vec::with_capacity(an.len());
        for a in an {
            let p = match a.rule {
                Rule::Root => (((ccx + (a.x - ccx) * k) * s).round(), ((ccy + (a.y - ccy) * k) * s).round()),
                Rule::From(xp, yp) => (
                    ph[xp].0 + ((a.x - an[xp].x) * ks).round(),
                    ph[yp].1 + ((a.y - an[yp].y) * ks).round(),
                ),
                Rule::Between(p0, p1, t, snap) => {
                    let x = ph[p0].0 + (ph[p1].0 - ph[p0].0) * t;
                    let y = ph[p0].1 + (ph[p1].1 - ph[p0].1) * t;
                    if snap { (x.round(), y.round()) } else { (x, y) }
                }
                Rule::Shift(p, dx) => (ph[p].0 + dx.round(), ph[p].1),
            };
            ph.push(p);
        }
        // Прямоугольник → левый, верхний, правый и нижний края (физ. пиксели)
        let edges = |p: &Place| {
            let (a, pa) = (an[p.at], ph[p.at]);
            let x0 = pa.0 + ((p.r[0] - a.x) * ks).round();
            let y0 = pa.1 + ((p.r[1] - a.y) * ks).round();
            let x1 = match p.fx {
                Some(f) => ph[f].0 + ((p.r[0] + p.r[2] - an[f].x) * ks).round(),
                None => x0 + (p.r[2] * ks).round(),
            };
            let y1 = match p.fy {
                Some(f) => ph[f].1 + ((p.r[1] + p.r[3] - an[f].y) * ks).round(),
                None => y0 + (p.r[3] * ks).round(),
            };
            [x0, y0, x1.max(x0), y1.max(y0)]
        };
        for e in &self.els {
            match e {
                El::Quad(q) => {
                    let [x0, y0, x1, y1] = edges(&q.p);
                    let mut quad = Quad::new([x0, y0, x1 - x0, y1 - y0], q.c, q.radius * ks);
                    if let Some(c1) = q.c1 {
                        quad.color1 = c1;
                    }
                    if let Some((w, c)) = q.border {
                        // Рамка — целое число пикселей, и пока панель растёт, тоже
                        quad = quad.with_border((w * s).round().max(1.0), c);
                    }
                    if let Some((top, bottom)) = q.vclip {
                        // Видны ровно строки пикселей между опорами — как и у текста
                        quad = quad.with_vclip(ph[top].1 - 0.5, ph[bottom].1 + 0.5);
                    }
                    bg.push(quad);
                }
                El::Text { label, at, p, ax, clip, c } => {
                    let l = self.labels.get(*label);
                    let (a, pa) = (an[*at], ph[*at]);
                    let x = pa.0 + ((p.0 - a.x) * ks).round() - (ax * l.width()).round();
                    let cy = pa.1 + ((p.1 - a.y) * ks).round();
                    texts.push(Text { label: l, x, y: cy - l.line_h() * 0.5, clip: edges(clip), color: *c });
                }
                El::Hit { .. } => {}
            }
        }
        // Область слоя: панель с тенью (она выступает до 26 px) в полный размер.
        // Пока панель растёт, она меньше и целиком внутри.
        let m = 32.0;
        let x0 = ((an[TL].x - m) * s).floor().max(0.0);
        let y0 = ((an[TL].y - m) * s).floor().max(0.0);
        let x1 = ((an[BR].x + m) * s).ceil().min((ww * s).round());
        let y1 = ((an[BR].y + m) * s).ceil().min((wh * s).round());
        [x0 as u32, y0 as u32, (x1 - x0).max(0.0) as u32, (y1 - y0).max(0.0) as u32]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum TestHit {
        None,
        Outside,
        Panel,
        Search,
        Clear,
        Section(usize),
        Switch(MenuKind),
    }

    #[test]
    fn menu_switcher_labels_and_shortcuts_fit_without_overlap() {
        let mut fs = gfx::make_font_system();
        let mut panel = Panel::new(TestHit::None);
        panel.open(Duration::from_secs(60), Some(1.0), TestHit::None);
        let row_w = SIDE - 20.0;

        for lang in Lang::ALL {
            for kind in MenuKind::ALL {
                let lab = panel.label(&mut fs, kind.title(lang), 12.5, false);
                let lw = panel.text_w(lab);
                let sc = kind.shortcut();
                assert!(!sc.is_empty(), "missing shortcut for {kind:?}");
                let scl = panel.label(&mut fs, &sc, 11.0, false);
                let sw = panel.text_w(scl);
                let label_right = 34.0 + lw;
                let shortcut_left = row_w - 12.0 - sw;
                assert!(
                    label_right + 12.0 <= shortcut_left,
                    "menu switcher row {kind:?} ({lang:?}) cramped: label_right={label_right:.1}, shortcut_left={shortcut_left:.1}"
                );
            }
        }
    }

    #[test]
    fn menu_switcher_exposes_other_menus_and_hides_on_tiny_window() {
        let mut fs = gfx::make_font_system();
        let mut panel = Panel::new(TestHit::None);
        panel.open(Duration::from_secs(60), Some(1.0), TestHit::None);
        let sections = ["A", "B", "C", "D", "E"];

        for current in MenuKind::ALL {
            assert!(panel.begin_frame(1.0, 0.016, (1280.0, 800.0)));
            let cfg = ChromeCfg {
                current,
                lang: Lang::Ru,
                title: current.title(Lang::Ru),
                search_placeholder: "Search",
                search_results_title: "Results",
                sections: &sections,
                badges: None,
                hint: "Esc",
                outside: TestHit::Outside,
                panel: TestHit::Panel,
                search_box: TestHit::Search,
                clear_search: TestHit::Clear,
                section_hit: TestHit::Section,
                switch_hit: TestHit::Switch,
            };
            let (l, _) = panel.draw_chrome(&mut fs, 0.016, &cfg, None);
            panel.finish_frame(l);

            let mut found = Vec::new();
            for y in (450..660).step_by(4) {
                if let TestHit::Switch(k) = panel.hit((300.0, y as f32), TestHit::None)
                    && !found.contains(&k)
                {
                    found.push(k);
                }
            }
            let expected: Vec<MenuKind> = MenuKind::ALL.into_iter().filter(|&k| k != current).collect();
            assert_eq!(found, expected, "wrong switcher items for {current:?}");
        }

        // На минимальной высоте окна переключатель не перекрывает разделы (скрывается)
        assert!(panel.begin_frame(1.0, 0.016, (560.0, 320.0)));
        let cfg = ChromeCfg {
            current: MenuKind::Settings,
            lang: Lang::Ru,
            title: "Параметры",
            search_placeholder: "Поиск",
            search_results_title: "Результаты",
            sections: &sections,
            badges: None,
            hint: "Esc",
            outside: TestHit::Outside,
            panel: TestHit::Panel,
            search_box: TestHit::Search,
            clear_search: TestHit::Clear,
            section_hit: TestHit::Section,
            switch_hit: TestHit::Switch,
        };
        let (l, _) = panel.draw_chrome(&mut fs, 0.016, &cfg, None);
        panel.finish_frame(l);
        for y in (20..310).step_by(4) {
            assert!(
                !matches!(panel.hit((100.0, y as f32), TestHit::None), TestHit::Switch(_)),
                "switcher should hide when window is too short (hit at y={y})"
            );
        }
    }

    #[test]
    fn left_and_right_panes_scroll_independently_by_cursor() {
        let mut fs = gfx::make_font_system();
        let mut panel = Panel::new(TestHit::None);
        panel.open(Duration::from_secs(60), Some(1.0), TestHit::None);
        let sections = ["A", "B", "C", "D", "E"];
        let win = (800.0, 340.0);
        let cfg = ChromeCfg {
            current: MenuKind::Settings,
            lang: Lang::Ru,
            title: "Параметры",
            search_placeholder: "Поиск",
            search_results_title: "Результаты",
            sections: &sections,
            badges: None,
            hint: "Esc",
            outside: TestHit::Outside,
            panel: TestHit::Panel,
            search_box: TestHit::Search,
            clear_search: TestHit::Clear,
            section_hit: TestHit::Section,
            switch_hit: TestHit::Switch,
        };

        let render = |panel: &mut Panel<TestHit>, fs: &mut FontSystem, dt: f32| {
            assert!(panel.begin_frame(1.0, dt, win));
            let (mut l, g) = panel.draw_chrome(fs, dt, &cfg, None);
            let _ = panel.setup_list(&mut l, &g, g.my + 58.0, 800.0, dt);
            panel.finish_frame(l);
            g
        };

        let g = render(&mut panel, &mut fs, 0.016);
        assert!(panel.side_scroll_max > 10.0, "sidebar should overflow on short window");
        assert!(panel.scroll_max > 10.0, "content list should overflow");

        let outside_pos = (4.0, 4.0);
        let left_pos = (g.mx + SIDE * 0.5, g.my + g.mh * 0.5);
        let right_pos = (g.mx + SIDE + 80.0, g.my + g.mh * 0.5);

        // Вне панели прокрутка ничего не меняет
        assert!(!panel.scroll_at(outside_pos, 120.0));
        assert_eq!(panel.side_scroll.target, 0.0);
        assert_eq!(panel.scroll.target, 0.0);

        // Над левой частью прокручивается только боковая колонка
        assert!(panel.scroll_at(left_pos, 180.0));
        let left_target = panel.side_scroll.target;
        assert!(left_target > 0.0);
        assert_eq!(panel.scroll.target, 0.0);

        for _ in 0..40 {
            render(&mut panel, &mut fs, 0.05);
        }
        // После прокрутки боковой колонки вниз становятся доступны пункты перехода в другие окна,
        // а за пределами области прокрутки (в поиске и нижней подсказке) они не перехватывают клик
        let mut switched = Vec::new();
        for y in ((g.my + 92.0) as i32..(g.my + g.mh - 38.0) as i32).step_by(4) {
            if let TestHit::Switch(k) = panel.hit((left_pos.0, y as f32), TestHit::None)
                && !switched.contains(&k)
            {
                switched.push(k);
            }
        }
        assert_eq!(
            switched,
            vec![MenuKind::History, MenuKind::Downloads, MenuKind::Extensions, MenuKind::Passwords, MenuKind::Cookies]
        );
        assert_eq!(panel.hit((left_pos.0, g.my + 70.0), TestHit::None), TestHit::Search);
        assert_eq!(panel.hit((left_pos.0, g.my + g.mh - 20.0), TestHit::None), TestHit::Panel);

        // Над правой частью прокручивается только правый список, левая прокрутка не сдвигается
        assert!(panel.scroll_at(right_pos, 140.0));
        assert!(panel.scroll.target > 0.0);
        assert_eq!(panel.side_scroll.target, left_target);
    }

    #[test]
    fn label_cache_reuses_entries_by_text_size_and_font() {
        let mut fs = gfx::make_font_system();
        let mut cache = LabelCache::new();
        let a = cache.get_or_insert(&mut fs, "Адрес", 13.0, Font::Normal, 1.0);
        let b = cache.get_or_insert(&mut fs, "Адрес", 13.0, Font::Normal, 1.0);
        let c = cache.get_or_insert(&mut fs, "Адрес", 13.0, Font::Bold, 1.0);
        let d = cache.get_or_insert(&mut fs, "Адрес", 15.0, Font::Normal, 1.0);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(cache.len(), 3);
        cache.clear();
        assert_eq!(cache.len(), 0);
    }
}
