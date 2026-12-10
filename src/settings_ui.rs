//! Окно параметров: прямоугольная панель по центру поверх размытого браузера.
//!
//! Устроено в «немедленном» стиле: каждый кадр `update` заново раскладывает
//! элементы (это дёшево), анимации привязаны к элементам по id и создаются сами.
//! Поэтому новый параметр — это одна строка в `section_rows` + обработка в main.rs (`apply_ui`).
//! Поиск находит параметр автоматически: по названию, подписи, разделу и вариантам.

use std::time::{Duration, Instant};

use glyphon::FontSystem;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::gfx::{Label, Quad, Text};
use crate::hotkeys::{self, Action};
use crate::settings::{AnimSpeed, REMEMBER_MAX, Search, Settings};
use crate::theme::{self, Rgba, mix, with_alpha};

pub const SECTIONS: [&str; 3] = ["Общие", "Производительность", "Горячие клавиши"];

/// Какой параметр меняет элемент управления
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Search,
    Remember,
    SaveMemory,
    AnimSpeed,
    BackdropBlur,
    RestoreTabs,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UiHit {
    None,
    /// Мимо панели — закрыть
    Outside,
    /// По панели, но не по элементу
    Panel,
    Section(usize),
    Choice(Field, usize),
    Toggle(Field),
    Step(Field, i32),
    Slider(Field),
    /// Поле поиска
    SearchBox,
    /// Крестик «очистить поиск»
    ClearSearch,
}

impl UiHit {
    pub fn clickable(self) -> bool {
        !matches!(self, UiHit::None | UiHit::Outside | UiHit::Panel)
    }
}

// ─────────── Содержимое разделов ───────────

enum Ctl {
    /// Варианты, выбранный
    Choice(Field, Vec<&'static str>, usize),
    Toggle(Field, bool),
    /// Значение, можно уменьшить, можно увеличить
    Step(Field, String, bool, bool),
    /// Ползунок: положение 0..1 и подпись значения
    Slider(Field, f32, String),
    /// Сочетания клавиш (только показ)
    Keys(Vec<&'static str>),
}

struct Row {
    title: &'static str,
    sub: Option<String>,
    ctl: Ctl,
}

fn section_rows(section: usize, s: &Settings) -> Vec<Row> {
    match section {
        0 => vec![
            Row {
                title: "Поисковая система",
                sub: Some("Куда отправлять запросы из адресной строки".into()),
                ctl: Ctl::Choice(
                    Field::Search,
                    Search::ALL.iter().map(|e| e.name()).collect(),
                    Search::ALL.iter().position(|&e| e == s.search).unwrap_or(0),
                ),
            },
            Row {
                title: "Размытие фона параметров",
                sub: Some("Насколько размыт браузер за этим окном".into()),
                ctl: Ctl::Slider(Field::BackdropBlur, s.backdrop_blur as f32 / 100.0, format!("{}%", s.backdrop_blur)),
            },
            Row {
                title: "Запоминать вкладки",
                sub: Some("При запуске открывать вкладки, оставшиеся с прошлого раза".into()),
                ctl: Ctl::Toggle(Field::RestoreTabs, s.restore_tabs),
            },
            Row {
                title: "Запоминать раздел параметров",
                sub: Some("Сколько помнить последний открытый раздел".into()),
                ctl: Ctl::Step(
                    Field::Remember,
                    if s.remember_minutes == 0 { "Не запоминать".into() } else { format!("{} мин", s.remember_minutes) },
                    s.remember_minutes > 0,
                    s.remember_minutes < REMEMBER_MAX,
                ),
            },
        ],
        1 => vec![
            Row {
                title: "Экономия памяти",
                sub: Some("Фоновые вкладки отдают память системе".into()),
                ctl: Ctl::Toggle(Field::SaveMemory, s.save_memory),
            },
            Row {
                title: "Скорость анимаций",
                sub: Some("Вкладки, кнопки, это окно".into()),
                ctl: Ctl::Choice(
                    Field::AnimSpeed,
                    AnimSpeed::ALL.iter().map(|e| e.name()).collect(),
                    AnimSpeed::ALL.iter().position(|&e| e == s.anim_speed).unwrap_or(1),
                ),
            },
        ],
        _ => Action::ALL
            .iter()
            .map(|&a| Row { title: a.title(), sub: None, ctl: Ctl::Keys(hotkeys::keys_for(a).collect()) })
            .collect(),
    }
}

/// Для поиска: без регистра, «ё» = «е»
fn norm(s: &str) -> String {
    s.to_lowercase().replace('ё', "е")
}

fn row_matches(section: usize, row: &Row, words: &[String]) -> bool {
    let mut hay = format!("{} {} {}", row.title, row.sub.as_deref().unwrap_or(""), SECTIONS[section]);
    match &row.ctl {
        Ctl::Choice(_, opts, _) => opts.iter().for_each(|o| {
            hay.push(' ');
            hay.push_str(o);
        }),
        Ctl::Keys(keys) => keys.iter().for_each(|k| {
            hay.push(' ');
            hay.push_str(k);
        }),
        _ => {}
    }
    let hay = norm(&hay);
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// Подходящие строки из всех разделов; в подписи — раздел, откуда строка
fn search_rows(query: &str, s: &Settings) -> Vec<Row> {
    let words: Vec<String> = norm(query).split_whitespace().map(String::from).collect();
    let mut out = Vec::new();
    for sec in 0..SECTIONS.len() {
        for mut row in section_rows(sec, s) {
            if row_matches(sec, &row, &words) {
                row.sub = Some(match row.sub {
                    Some(sub) => format!("{} · {}", SECTIONS[sec], sub),
                    None => SECTIONS[sec].to_string(),
                });
                out.push(row);
            }
        }
    }
    out
}

fn row_h(row: &Row) -> f32 {
    if row.sub.is_some() { 68.0 } else { 44.0 }
}

// ─────────── Раскладка ───────────

/// x, y, w, h — логические пиксели
type R = [f32; 4];

fn contains(r: R, p: (f32, f32)) -> bool {
    p.0 >= r[0] && p.0 < r[0] + r[2] && p.1 >= r[1] && p.1 < r[1] + r[3]
}

/// Пересечение по вертикали с полосой [top, bottom)
fn vcut(r: R, top: f32, bottom: f32) -> R {
    let y0 = r[1].max(top);
    let y1 = (r[1] + r[3]).min(bottom);
    [r[0], y0, r[2], (y1 - y0).max(0.0)]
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
enum Rule {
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
struct Anchor {
    x: f32,
    y: f32,
    rule: Rule,
}

/// Корневые опоры: левый верхний и правый нижний углы панели
const TL: usize = 0;
const BR: usize = 1;

/// Прямоугольник (логические px): левый и верхний края — от опоры `at`, правый и
/// нижний — от опор `fx`/`fy` (без них — левый/верхний край плюс размер)
#[derive(Clone, Copy)]
struct Place {
    r: R,
    at: usize,
    fx: Option<usize>,
    fy: Option<usize>,
}

impl Place {
    fn new(r: R, at: usize) -> Self {
        Self { r, at, fx: None, fy: None }
    }
    fn far(self, fx: usize, fy: usize) -> Self {
        Self { fx: Some(fx), fy: Some(fy), ..self }
    }
    fn far_x(self, fx: usize) -> Self {
        Self { fx: Some(fx), ..self }
    }
    fn far_y(self, fy: usize) -> Self {
        Self { fy: Some(fy), ..self }
    }
}

/// Скруглённый прямоугольник
struct Q {
    p: Place,
    c: Rgba,
    radius: f32,
    border: Option<(f32, Rgba)>,
    /// Видимая полоса по вертикали: верх и низ — y опор
    vclip: Option<(usize, usize)>,
}

impl Q {
    fn new(p: Place, c: Rgba, radius: f32) -> Self {
        Self { p, c, radius, border: None, vclip: None }
    }
    fn border(mut self, w: f32, c: Rgba) -> Self {
        self.border = Some((w, c));
        self
    }
    fn vclip(mut self, v: Option<(usize, usize)>) -> Self {
        self.vclip = v;
        self
    }
}

enum El {
    Quad(Q),
    /// Надпись: точка `p` от опоры `at`. По x это левый край, середина или правый край
    /// надписи (`ax` = 0, 0.5, 1), по y — середина строки.
    Text { label: usize, at: usize, p: (f32, f32), ax: f32, clip: Place, c: Rgba },
    Hit { r: R, hit: UiHit },
}

/// Раскладка кадра: элементы и опоры
struct Lay {
    els: Vec<El>,
    an: Vec<Anchor>,
}

impl Lay {
    /// Опора в точке (x, y): x отсчитывается от опоры `xp`, y — от `yp`
    fn pin(&mut self, xp: usize, yp: usize, x: f32, y: f32) -> usize {
        self.an.push(Anchor { x, y, rule: Rule::From(xp, yp) });
        self.an.len() - 1
    }

    /// Опора между `a` и `b` (доля `t`); `snap` — встать в целый пиксель
    fn tween(&mut self, a: usize, b: usize, t: f32, snap: bool) -> usize {
        let (pa, pb) = (self.an[a], self.an[b]);
        let (x, y) = (pa.x + (pb.x - pa.x) * t, pa.y + (pb.y - pa.y) * t);
        self.an.push(Anchor { x, y, rule: Rule::Between(a, b, t, snap) });
        self.an.len() - 1
    }

    /// Опора `p`, сдвинутая вправо на ширину надписи `w` (физ. px; `scale` — масштаб экрана)
    fn shift(&mut self, p: usize, w: f32, scale: f32) -> usize {
        let pa = self.an[p];
        self.an.push(Anchor { x: pa.x + w / scale, y: pa.y, rule: Rule::Shift(p, w) });
        self.an.len() - 1
    }

    fn x(&self, a: usize) -> f32 {
        self.an[a].x
    }

    fn y(&self, a: usize) -> f32 {
        self.an[a].y
    }

    fn quad(&mut self, q: Q) {
        self.els.push(El::Quad(q));
    }

    fn text(&mut self, label: usize, at: usize, p: (f32, f32), ax: f32, clip: Place, c: Rgba) {
        self.els.push(El::Text { label, at, p, ax, clip, c });
    }

    fn hit(&mut self, r: R, hit: UiHit) {
        self.els.push(El::Hit { r, hit });
    }
}

const SIDE: f32 = 214.0;
const RADIUS: f32 = 14.0;
/// Появление/исчезание окна — пружина (ω, 1/с): 95% пути примерно за 200 мс.
/// Трогается плавно, с нулевой скорости: первый кадр почти не отличается от страницы,
/// а не прыгает сразу на десятую часть пути, как экспонента.
const SHOW_OMEGA: f32 = 24.0;
/// Ниже этого значения окно считается закрытым
const HIDDEN: f32 = 0.02;
const QUERY_MAX: usize = 64;
/// Шаг прокрутки колёсиком, логические пиксели
pub const WHEEL_STEP: f32 = 60.0;

const ICON_SEARCH: &str = "\u{E721}";
const ICON_CLEAR: &str = "\u{E711}";

fn anim_id(kind: u64, a: u64, b: u64) -> u64 {
    (kind << 48) | (a << 24) | b
}

fn field_id(f: Field) -> u64 {
    f as u64
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Font {
    Normal,
    Bold,
    Icon,
}

pub struct SettingsUi {
    /// Куда идём: открыто или закрыто
    pub open: bool,
    /// 0 — закрыто, 1 — открыто (появление/исчезновение)
    show: Spring,
    pub section: usize,
    /// Строка поиска; непустая — вместо раздела показываются результаты
    query: String,
    /// Плавная смена содержимого при переключении раздела
    content: Anim,
    /// Прокрутка списка, логические пиксели
    scroll: Anim,
    scroll_max: f32,
    closed_at: Option<Instant>,
    pub hover: UiHit,
    pub pressed: Option<UiHit>,
    /// Тянем ползунок
    pub dragging: Option<Field>,
    /// Дорожки ползунков последнего кадра: поле, левый край, ширина
    tracks: Vec<(Field, f32, f32)>,
    labels: Vec<(String, f32, Font, Label)>,
    anims: Vec<(u64, Anim)>,
    els: Vec<El>,
    /// Опоры раскладки последнего кадра (см. «Привязка к пикселям»)
    anchors: Vec<Anchor>,
    busy: bool,
    scale: f32,
    win: (f32, f32),
}

impl SettingsUi {
    pub fn new() -> Self {
        Self {
            open: false,
            show: Spring::new(0.0, SHOW_OMEGA).with_eps(0.003),
            section: 0,
            query: String::new(),
            content: Anim::new(1.0, NORMAL),
            scroll: Anim::new(0.0, NORMAL),
            scroll_max: 0.0,
            closed_at: None,
            hover: UiHit::None,
            pressed: None,
            dragging: None,
            tracks: Vec::new(),
            labels: Vec::new(),
            anims: Vec::new(),
            els: Vec::new(),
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

    /// Затемнение браузера позади окна
    pub fn dim(&self) -> Rgba {
        [0.05, 0.04, 0.07, 0.30 * self.alpha()]
    }

    /// Закрывание доиграло — пора вернуть страницу
    pub fn finished_closing(&self) -> bool {
        !self.open && self.show.value <= HIDDEN
    }

    pub fn snap_closed(&mut self) {
        self.show.snap(0.0);
        self.anims.clear();
    }

    pub fn open(&mut self, remember: Duration) {
        let recent = self.closed_at.is_some_and(|t| t.elapsed() < remember);
        if !recent {
            self.section = 0;
        }
        self.open = true;
        self.query.clear();
        self.content.snap(1.0);
        self.scroll.snap(0.0);
        self.hover = UiHit::None;
        self.pressed = None;
        self.dragging = None;
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.closed_at = Some(Instant::now());
            self.pressed = None;
            self.dragging = None;
            self.hover = UiHit::None;
        }
    }

    pub fn select_section(&mut self, i: usize) {
        let i = i.min(SECTIONS.len() - 1);
        if i != self.section {
            self.section = i;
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

    fn refade(&mut self) {
        self.content.snap(0.0);
        self.content.set(1.0);
        self.scroll.snap(0.0);
    }

    pub fn scroll_by(&mut self, d: f32) {
        let t = (self.scroll.target + d).clamp(0.0, self.scroll_max);
        self.scroll.set(t);
    }

    /// Положение ползунка (0..1) под курсором по x
    pub fn slider_value(&self, field: Field, x: f32) -> Option<f32> {
        let &(_, x0, w) = self.tracks.iter().find(|(f, _, _)| *f == field)?;
        Some(((x - x0) / w).clamp(0.0, 1.0))
    }

    /// Что под курсором (по раскладке последнего кадра — ровно то, что видно)
    pub fn hit(&self, p: (f32, f32)) -> UiHit {
        if !self.open {
            return UiHit::None;
        }
        self.els
            .iter()
            .rev()
            .find_map(|e| match e {
                El::Hit { r, hit } if contains(*r, p) => Some(*hit),
                _ => None,
            })
            .unwrap_or(UiHit::None)
    }

    fn label_of(&mut self, fs: &mut FontSystem, text: &str, size: f32, font: Font) -> usize {
        let scale = self.scale;
        let i = match self.labels.iter().position(|(t, s, f, _)| t == text && *s == size && *f == font) {
            Some(i) => i,
            None => {
                let l = match font {
                    Font::Normal => Label::new(fs, size),
                    Font::Bold => Label::bold(fs, size),
                    Font::Icon => Label::icon(fs, size, text, scale),
                };
                self.labels.push((text.to_string(), size, font, l));
                self.labels.len() - 1
            }
        };
        self.labels[i].3.set(fs, text, scale);
        i
    }

    fn label(&mut self, fs: &mut FontSystem, text: &str, size: f32, bold: bool) -> usize {
        self.label_of(fs, text, size, if bold { Font::Bold } else { Font::Normal })
    }

    /// Ширина надписи в логических пикселях
    fn text_w(&self, label: usize) -> f32 {
        self.labels[label].3.width() / self.scale
    }

    /// Анимация, привязанная к элементу. Новая начинает сразу с цели (без «влёта»).
    fn anim(&mut self, id: u64, target: f32, rate: f32, dt: f32) -> f32 {
        let i = match self.anims.iter().position(|(k, _)| *k == id) {
            Some(i) => i,
            None => {
                self.anims.push((id, Anim::new(target, rate)));
                self.anims.len() - 1
            }
        };
        let a = &mut self.anims[i].1;
        a.set(target);
        self.busy |= a.step(dt);
        a.value
    }

    fn hover_anim(&mut self, id: u64, hit: UiHit, dt: f32) -> f32 {
        let t = if self.hover == hit { 1.0 } else { 0.0 };
        self.anim(id, t, FAST, dt)
    }

    /// Шаг анимаций и раскладка кадра. Возвращает true, если нужен ещё кадр.
    pub fn update(&mut self, fs: &mut FontSystem, scale: f32, dt: f32, st: &Settings, win: (f32, f32)) -> bool {
        self.busy = false;
        self.scale = scale;
        self.win = win;
        self.show.target = if self.open { 1.0 } else { 0.0 };
        self.busy |= self.show.step(dt);
        self.busy |= self.content.step(dt);
        if !self.visible() {
            self.els.clear();
            self.anchors.clear();
            self.tracks.clear();
            return self.busy;
        }

        let mut tracks = Vec::new();
        let (ww, wh) = win;
        let mw = (ww - 48.0).clamp(320.0, 820.0);
        let mh = (wh - 48.0).clamp(220.0, 540.0);
        let (mx, my) = ((ww - mw) * 0.5, (wh - mh) * 0.5);
        let panel: R = [mx, my, mw, mh];
        let searching = self.searching();
        let mut l = Lay { els: Vec::with_capacity(160), an: Vec::with_capacity(128) };
        l.an.push(Anchor { x: mx, y: my, rule: Rule::Root }); // TL
        l.an.push(Anchor { x: mx + mw, y: my + mh, rule: Rule::Root }); // BR

        l.hit([0.0, 0.0, ww, wh], UiHit::Outside);
        l.hit(panel, UiHit::Panel);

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

        let title = self.label(fs, "Параметры", 16.0, true);
        l.text(title, TL, (mx + 22.0, my + 32.0), 0.0, side_clip, theme::TEXT);

        // ── Поиск ──
        {
            let fr: R = [mx + 12.0, my + 54.0, SIDE - 24.0, 32.0];
            let f = l.pin(TL, TL, fr[0], fr[1]);
            let f_br = l.pin(side_r, f, fr[0] + fr[2], fr[1] + fr[3]);
            let field = Place::new(fr, f).far(f_br, f_br);
            let fmid = fr[1] + fr[3] * 0.5;
            let hv = self.hover_anim(anim_id(9, 0, 0), UiHit::SearchBox, dt);
            let act = self.anim(anim_id(9, 0, 1), searching as u8 as f32, FAST, dt);
            let border = mix(with_alpha(theme::ACCENT_DIM, 0.45 + 0.35 * hv), theme::ACCENT_DIM, act);
            l.quad(Q::new(field, mix(theme::FIELD_BG, theme::FIELD_BG_FOCUS, act), 8.0).border(1.0, border));
            l.hit(fr, UiHit::SearchBox);
            let icon = self.label_of(fs, ICON_SEARCH, 13.0, Font::Icon);
            l.text(icon, f, (fr[0] + 11.0, fmid), 0.0, field, mix(theme::TEXT_FAINT, theme::ACCENT, act));
            let tx = fr[0] + 32.0;
            let clear_w = if searching { 26.0 } else { 0.0 };
            let text_r: R = [tx, fr[1], fr[2] - 32.0 - 8.0 - clear_w, fr[3]];
            let text_clip = Place::new(text_r, f).far(f_br, f_br);
            let text_end = text_r[0] + text_r[2] - 2.0;
            if self.query.is_empty() {
                let ph = self.label(fs, "Поиск параметров", 12.5, false);
                l.text(ph, f, (tx, fmid), 0.0, text_clip, theme::TEXT_FAINT);
            }
            // Текст прижат влево; длинный — вправо, чтобы был виден конец (там, где курсор).
            // Курсор ввода стоит сразу за текстом: печать идёт сюда, как только открыты параметры.
            let ql = self.label(fs, &self.query.clone(), 12.5, false);
            let qw = if self.query.is_empty() { 0.0 } else { self.labels[ql].3.width() };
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
            l.quad(Q::new(
                Place::new([l.x(caret) + 1.0, fmid - 8.0, 1.5, 16.0], caret),
                with_alpha(theme::ACCENT, 0.85),
                0.75,
            ));
            if searching {
                let cr: R = [fr[0] + fr[2] - 28.0, fr[1] + 4.0, 24.0, 24.0];
                let ca = l.pin(f_br, f, cr[0], cr[1]);
                let hv = self.hover_anim(anim_id(9, 1, 0), UiHit::ClearSearch, dt);
                if hv > 0.001 {
                    l.quad(Q::new(Place::new(cr, ca), with_alpha(theme::HOVER, hv * 1.5), 6.0));
                }
                let x = self.label_of(fs, ICON_CLEAR, 9.0, Font::Icon);
                let mid = (cr[0] + cr[2] * 0.5, cr[1] + cr[3] * 0.5);
                l.text(x, ca, mid, 0.5, Place::new(cr, ca), mix(theme::TEXT_DIM, theme::TEXT, hv));
                l.hit(cr, UiHit::ClearSearch);
            }
        }

        // ── Разделы ──
        let item_h = 36.0;
        let step = item_h + 2.0;
        let items_y = my + 98.0;
        // Опоры пунктов: левый верхний и правый нижний углы; каждый пункт отсчитан от предыдущего
        let mut items: Vec<(usize, usize)> = Vec::with_capacity(SECTIONS.len());
        for (i, name) in SECTIONS.iter().enumerate() {
            let r: R = [mx + 10.0, items_y + i as f32 * step, SIDE - 20.0, item_h];
            let above = items.last().map_or(TL, |&(a, _)| a);
            let a = l.pin(TL, above, r[0], r[1]);
            let b = l.pin(side_r, a, r[0] + r[2], r[1] + r[3]);
            items.push((a, b));
            let hit = UiHit::Section(i);
            let hv = self.hover_anim(anim_id(1, i as u64, 0), hit, dt);
            let on = i == self.section && !searching;
            let act = self.anim(anim_id(2, i as u64, 0), on as u8 as f32, FAST, dt);
            let bg = mix(with_alpha(theme::HOVER, hv), with_alpha(theme::ACCENT_DIM, 0.45), act);
            if bg[3] > 0.001 {
                l.quad(Q::new(Place::new(r, a).far(b, b), bg, 8.0));
            }
            let lab = self.label(fs, name, 13.5, false);
            let c = mix(theme::TEXT_DIM, theme::TEXT, act.max(hv * 0.7));
            l.text(lab, a, (r[0] + 16.0, r[1] + item_h * 0.5), 0.0, side_clip, c);
            l.hit(r, hit);
        }
        // Скользящая метка активного раздела (позиция — смещение от первого пункта): едет
        // между опорами пунктов, в покое стоит ровно на своём. В поиске гаснет.
        let ind = self.anim(anim_id(3, 0, 0), self.section as f32 * step, NORMAL, dt);
        let ind_a = self.anim(anim_id(3, 1, 0), (!searching) as u8 as f32, FAST, dt);
        if ind_a > 0.001 {
            let last = items.len() - 1;
            let pos = (ind / step).clamp(0.0, last as f32);
            let lo = (pos.floor() as usize).min(last);
            let hi = (lo + 1).min(last);
            let t = pos - lo as f32;
            let top = l.tween(items[lo].0, items[hi].0, t, false);
            let bottom = l.tween(items[lo].1, items[hi].1, t, false);
            let r: R = [mx + 10.0, l.y(top) + 10.0, 3.0, item_h - 20.0];
            l.quad(Q::new(Place::new(r, top).far_y(bottom), with_alpha(theme::ACCENT, ind_a), 1.5));
        }

        let hint = self.label(fs, "Ctrl + ,  или  Esc — закрыть", 11.5, false);
        let bottom_left = l.pin(TL, BR, mx, my + mh);
        l.text(hint, bottom_left, (mx + 22.0, my + mh - 22.0), 0.0, side_clip, theme::TEXT_FAINT);

        // ── Содержимое раздела / результаты поиска ──
        let fade = self.content.value;
        let dy = (1.0 - fade) * 10.0;
        let cx = mx + SIDE + 30.0;
        let cw = mw - SIDE - 56.0;
        let right = cx + cw;
        let fa = |c: Rgba| with_alpha(c, fade);
        // Опоры содержимого: левый край текста — от левого угла панели,
        // правый край элементов управления — от правого
        let ca = l.pin(TL, TL, cx, my);
        let rg = l.pin(BR, BR, right, my + mh);

        let head_text = if searching { "Результаты поиска" } else { SECTIONS[self.section] };
        let head = self.label(fs, head_text, 19.0, true);
        let content_tl = l.pin(TL, TL, mx + SIDE, my);
        let clip_all = Place::new([mx + SIDE, my, mw - SIDE, mh], content_tl).far(BR, BR);
        l.text(head, ca, (cx, my + 34.0 + dy), 0.0, clip_all, fa(theme::TEXT));

        // Прокручиваемая область списка
        let list_top = my + 58.0;
        let list_bottom = my + mh - 10.0;
        let l_top = l.pin(TL, TL, mx + SIDE, list_top);
        let l_bot = l.pin(BR, BR, mx + mw, list_bottom);
        let clip = Place::new([mx + SIDE, list_top, mw - SIDE, list_bottom - list_top], l_top).far(l_bot, l_bot);
        let vc = Some((l_top, l_bot));
        // Начало списка: x — левый край текста, y — верх области
        let l_origin = l.pin(ca, l_top, cx, list_top);
        // Подпись не должна залезать под элемент управления
        let sub_r: R = [cx, list_top, (cw * 0.55).max(120.0), list_bottom - list_top];
        let sub_clip = Place::new(sub_r, l_origin).far_y(l_bot);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(vc);
        // Элементы управления кликабельны только в видимой части списка
        let cut = |r: R| vcut(r, list_top, list_bottom);

        let list = if searching { search_rows(&self.query, st) } else { section_rows(self.section, st) };
        let n = list.len();
        let first_y = my + 64.0;
        let total: f32 = list.iter().map(row_h).sum();
        self.scroll_max = (total - (list_bottom - first_y)).max(0.0);
        if self.scroll.target > self.scroll_max {
            self.scroll.set(self.scroll_max);
        }
        self.busy |= self.scroll.step(dt);

        if n == 0 {
            let q = format!("Ничего не нашлось по запросу «{}»", self.query.trim());
            let lab = self.label(fs, &q, 13.0, false);
            l.text(lab, l_origin, (cx, first_y + 22.0 + dy), 0.0, clip, fa(theme::TEXT_DIM));
        }

        let mut y = first_y + dy - self.scroll.value;
        // Опора предыдущей строки: строки отсчитываются одна от другой
        let mut prev: Option<usize> = None;
        for (ri, row) in list.into_iter().enumerate() {
            let h = row_h(&row);
            if y >= list_bottom {
                break;
            }
            if y + h <= list_top {
                y += h;
                continue; // прокручено выше видимой области
            }
            let mid = y + h * 0.5;
            // Опоры строки: левый верхний угол и правый край
            let ra = l.pin(ca, prev.unwrap_or(l_top), cx, y);
            let rr = l.pin(rg, ra, right, y);
            prev = Some(ra);

            let tl = self.label(fs, row.title, 13.5, false);
            if let Some(sub) = &row.sub {
                let sl = self.label(fs, sub, 12.0, false);
                l.text(tl, ra, (cx, mid - 10.0), 0.0, clip, fa(theme::TEXT));
                l.text(sl, ra, (cx, mid + 11.0), 0.0, sub_clip, fa(theme::TEXT_DIM));
            } else {
                l.text(tl, ra, (cx, mid), 0.0, clip, fa(theme::TEXT));
            }
            if ri + 1 < n {
                l.quad(fill(Place::new([cx, y + h - 0.5, cw, 1.0], ra).far_x(rr), fa([1.0, 1.0, 1.0, 0.05]), 0.0));
            }

            match row.ctl {
                Ctl::Choice(field, opts, sel) => {
                    let fid = field_id(field);
                    let labels: Vec<usize> = opts.iter().map(|o| self.label(fs, o, 12.5, false)).collect();
                    let widths: Vec<f32> = labels.iter().map(|&lab| self.text_w(lab) + 26.0).collect();
                    let total: f32 = widths.iter().sum::<f32>() + 6.0;
                    let x0 = right - total;
                    let sh = 32.0;
                    let (top, inner) = (mid - sh * 0.5, mid - sh * 0.5 + 3.0);
                    let g = l.pin(rr, ra, x0, top);
                    let g_br = l.pin(rr, g, right, top + sh);
                    l.quad(fill(Place::new([x0, top, total, sh], g).far(g_br, g_br), fa(theme::FIELD_BG), 9.0));
                    // Границы вариантов: смещение от левого края группы и опора.
                    // Последняя — от правого края, чтобы отступ справа был как слева.
                    let mut bounds: Vec<(f32, usize)> = Vec::with_capacity(widths.len() + 1);
                    let mut off = 3.0;
                    let mut b = l.pin(g, g, x0 + off, inner);
                    bounds.push((off, b));
                    for (i, &w) in widths.iter().enumerate() {
                        off += w;
                        let from = if i + 1 == widths.len() { rr } else { b };
                        b = l.pin(from, g, x0 + off, inner);
                        bounds.push((off, b));
                    }
                    // Смещение от левого края группы → опора между соседними границами
                    let between = |l: &mut Lay, v: f32| {
                        let i = bounds.windows(2).position(|w| v <= w[1].0).unwrap_or(bounds.len() - 2);
                        let ((o0, a0), (o1, a1)) = (bounds[i], bounds[i + 1]);
                        l.tween(a0, a1, ((v - o0) / (o1 - o0)).clamp(0.0, 1.0), false)
                    };
                    // Скользящая «таблетка» выбранного варианта (смещение от левого края группы)
                    let sel_x: f32 = 3.0 + widths[..sel].iter().sum::<f32>();
                    let px = self.anim(anim_id(4, fid, 0), sel_x, NORMAL, dt);
                    let pw = self.anim(anim_id(4, fid, 1), widths[sel], NORMAL, dt);
                    let (pl, pr) = (between(&mut l, px), between(&mut l, px + pw));
                    let pill: R = [x0 + px, inner, pw, sh - 6.0];
                    l.quad(fill(Place::new(pill, pl).far(pr, g_br), fa(theme::ACCENT_DIM), 7.0));
                    for (i, (&lab, &w)) in labels.iter().zip(&widths).enumerate() {
                        let (a, b) = (bounds[i].1, bounds[i + 1].1);
                        let ox = x0 + bounds[i].0;
                        let r: R = [ox, inner, w, sh - 6.0];
                        let hit = UiHit::Choice(field, i);
                        let hv = self.hover_anim(anim_id(5, fid, i as u64), hit, dt);
                        if i != sel && hv > 0.001 {
                            l.quad(fill(Place::new(r, a).far(b, g_br), fa(with_alpha(theme::HOVER, hv)), 7.0));
                        }
                        let c = if i == sel { theme::TEXT } else { mix(theme::TEXT_DIM, theme::TEXT, hv) };
                        l.text(lab, a, (ox + w * 0.5, mid), 0.5, clip, fa(c));
                        l.hit(cut(r), hit);
                    }
                }
                Ctl::Toggle(field, on) => {
                    let fid = field_id(field);
                    let hit = UiHit::Toggle(field);
                    // Вся строка кликабельна
                    l.hit(cut([cx - 8.0, y, cw + 16.0, h]), hit);
                    let t = self.anim(anim_id(6, fid, 0), on as u8 as f32, NORMAL, dt);
                    let hv = self.hover_anim(anim_id(6, fid, 1), hit, dt);
                    let (tw, th) = (42.0, 24.0);
                    let tr: R = [right - tw, mid - th * 0.5, tw, th];
                    let ta = l.pin(rr, ra, tr[0], tr[1]);
                    let t_br = l.pin(rr, ta, right, tr[1] + th);
                    let off = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
                    let on_c = mix(theme::ACCENT, theme::TEXT, hv * 0.15);
                    l.quad(
                        fill(Place::new(tr, ta).far(t_br, t_br), fa(mix(off, on_c, t)), th * 0.5)
                            .border(1.0, fa(with_alpha(theme::ACCENT_DIM, 1.0 - t))),
                    );
                    // Бегунок ездит между крайними положениями, в покое стоит ровно в одном из них
                    let k = 16.0;
                    let ky = mid - k * 0.5;
                    let k_off = l.pin(ta, ta, tr[0] + 4.0, ky);
                    let k_on = l.pin(t_br, ta, right - 4.0 - k, ky);
                    let kn = l.tween(k_off, k_on, t, false);
                    let knob = Place::new([l.x(kn), ky, k, k], kn);
                    l.quad(fill(knob, fa(mix(theme::TEXT_DIM, [1.0, 1.0, 1.0, 1.0], t)), k * 0.5));
                }
                Ctl::Step(field, value, can_dec, can_inc) => {
                    let fid = field_id(field);
                    let b = 30.0;
                    let vw = 120.0;
                    let top = mid - b * 0.5;
                    let plus: R = [right - b, top, b, b];
                    let minus: R = [right - 2.0 * b - vw, top, b, b];
                    let plus_a = l.pin(rr, ra, plus[0], top);
                    let minus_a = l.pin(rr, ra, minus[0], top);
                    for (r, a, d, enabled, glyph) in [(minus, minus_a, -1, can_dec, "−"), (plus, plus_a, 1, can_inc, "+")] {
                        let hit = UiHit::Step(field, d);
                        let hv = self.hover_anim(anim_id(7, fid, (d + 1) as u64), hit, dt);
                        let hv = if enabled { hv } else { 0.0 };
                        l.quad(fill(Place::new(r, a), fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv * 1.5)), 8.0));
                        let gl = self.label(fs, glyph, 16.0, false);
                        let c = if enabled { mix(theme::TEXT_DIM, theme::TEXT, hv) } else { theme::TEXT_FAINT };
                        l.text(gl, a, (r[0] + b * 0.5, mid - 1.0), 0.5, clip, fa(c));
                        if enabled {
                            l.hit(cut(r), hit);
                        }
                    }
                    let vl = self.label(fs, &value, 13.0, false);
                    l.text(vl, plus_a, (right - b - vw * 0.5, mid), 0.5, clip, fa(theme::TEXT));
                }
                Ctl::Slider(field, v, text) => {
                    let fid = field_id(field);
                    let hit = UiHit::Slider(field);
                    let vw = 46.0;
                    let tw = (cw * 0.42 - vw).clamp(110.0, 230.0);
                    let x0 = right - vw - tw;
                    let hv = self.hover_anim(anim_id(8, fid, 0), hit, dt);
                    let drag = self.anim(anim_id(8, fid, 1), (self.dragging == Some(field)) as u8 as f32, FAST, dt);
                    // Дорожка и заполненная часть; конец заполнения (он же центр ручки) — в целом пикселе
                    let th = 4.0;
                    let s0 = l.pin(rr, ra, x0, mid);
                    let s1 = l.pin(rr, ra, x0 + tw, mid);
                    let end = l.tween(s0, s1, v, true);
                    let track = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
                    l.quad(fill(Place::new([x0, mid - th * 0.5, tw, th], s0).far_x(s1), fa(track), th * 0.5));
                    if v > 0.0 {
                        let done: R = [x0, mid - th * 0.5, tw * v, th];
                        l.quad(fill(Place::new(done, s0).far_x(end), fa(theme::ACCENT), th * 0.5));
                    }
                    // Ручка: при наведении и перетаскивании чуть больше. Края — от центра
                    // в обе стороны поровну, чтобы она не съезжала на пиксель, пока растёт.
                    let kx = l.x(end);
                    let around = |d: f32| Place::new([kx - d * 0.5, mid - d * 0.5, d, d], end).far(end, end);
                    let k = 14.0 + 2.0 * hv + 2.0 * drag;
                    if drag > 0.001 {
                        let g = k + 10.0 * drag;
                        l.quad(fill(around(g), fa(with_alpha(theme::ACCENT, 0.18 * drag)), g * 0.5));
                    }
                    let knob = fa(mix(theme::TEXT, [1.0, 1.0, 1.0, 1.0], hv));
                    l.quad(fill(around(k), knob, k * 0.5).border(1.5, fa(theme::ACCENT)));
                    let vl = self.label(fs, &text, 13.0, false);
                    l.text(vl, rr, (right, mid), 1.0, clip, fa(theme::TEXT));
                    l.hit(cut([x0 - 10.0, mid - 15.0, tw + 20.0, 30.0]), hit);
                    tracks.push((field, x0, tw));
                }
                Ctl::Keys(keys) => {
                    // Справа налево; каждая клавиша — от правого края предыдущей
                    let mut x = right;
                    let mut edge = rr;
                    for k in keys.iter().rev() {
                        let lab = self.label(fs, k, 12.0, false);
                        let w = self.text_w(lab) + 20.0;
                        x -= w;
                        let ka = l.pin(edge, ra, x, mid - 13.0);
                        l.quad(
                            fill(Place::new([x, mid - 13.0, w, 26.0], ka).far_x(edge), fa(theme::FIELD_BG), 6.0)
                                .border(1.0, fa(with_alpha(theme::ACCENT_DIM, 0.6))),
                        );
                        l.text(lab, ka, (x + w * 0.5, mid), 0.5, clip, fa(theme::TEXT));
                        x -= 6.0;
                        edge = l.pin(ka, ra, x, mid);
                    }
                }
            }
            y += h;
        }

        // Полоса прокрутки, если список не влезает
        if self.scroll_max > 0.5 {
            let track_h = list_bottom - list_top - 8.0;
            let view = list_bottom - first_y;
            let bar_h = (track_h * view / (view + self.scroll_max)).max(24.0);
            let by = list_top + 4.0 + (track_h - bar_h) * (self.scroll.value / self.scroll_max).clamp(0.0, 1.0);
            let bar = l.pin(BR, l_top, mx + mw - 8.0, by);
            l.quad(Q::new(Place::new([mx + mw - 8.0, by, 3.0, bar_h], bar), fa([1.0, 1.0, 1.0, 0.12]), 1.5));
        }

        self.els = l.els;
        self.anchors = l.an;
        self.tracks = tracks;
        self.busy
    }

    /// Квадраты и текст слоя параметров — с увеличением появления (см. «Привязка к пикселям»).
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
                    let l = &self.labels[*label].3;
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
