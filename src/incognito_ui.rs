//! Всплывающая карточка статуса режима инкогнито: привязывается к значку «Инкогнито»
//! справа от адресной строки, показывает число открытых приватных вкладок, активные
//! меры приватности и кнопки «Новое окно инкогнито» / «Закрыть инкогнито».

use glyphon::FontSystem;

use crate::anim::{Anim, FAST, Spring};
use crate::gfx::{Label, Quad, Text};
use crate::hotkeys::{self, Action};
use crate::i18n::Lang;
use crate::panel::{
    Anchor, BR, El, Font, HIDDEN, ICON_CLEAR, Lay, Place, Q, R, Rule, SHOW_OMEGA, TL, anim_id,
    contains,
};
use crate::settings::TrackingPrevention;
use crate::theme::{self, Rgba, mix, with_alpha};

const POPUP_W: f32 = 332.0;
const POPUP_RADIUS: f32 = 12.0;
const ICON_INCOGNITO: &str = "\u{E727}";
const ICON_NEW_WIN: &str = "\u{E8A7}";
const ICON_CLOSE_WIN: &str = "\u{E8BB}";
const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.032];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.07];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.065];
const GOOD_GREEN: Rgba = [0.40, 0.84, 0.58, 1.0];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IncognitoHit {
    None,
    Outside,
    Panel,
    Close,
    NewIncognitoWindow,
    CloseIncognitoWindow,
}

impl IncognitoHit {
    pub fn clickable(self) -> bool {
        !matches!(self, IncognitoHit::None | IncognitoHit::Outside | IncognitoHit::Panel)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IncognitoAction {
    None,
    ClosePopover,
    NewIncognitoWindow,
    CloseIncognitoWindow,
}

pub struct IncognitoCtx {
    pub open_tabs: usize,
    pub tracking: TrackingPrevention,
    pub lang: Lang,
    pub anchor: (f32, f32),
    pub win: (f32, f32),
}

pub struct IncognitoUi {
    open: bool,
    show: Spring,
    pub hover: IncognitoHit,
    pub pressed: Option<IncognitoHit>,
    labels: Vec<(String, f32, Font, Label)>,
    anims: Vec<(u64, Anim)>,
    els: Vec<El<IncognitoHit>>,
    anchors: Vec<Anchor>,
    busy: bool,
    scale: f32,
    win: (f32, f32),
}

impl IncognitoUi {
    pub fn new() -> Self {
        Self {
            open: false,
            show: Spring::new(0.0, SHOW_OMEGA).with_eps(0.003),
            hover: IncognitoHit::None,
            pressed: None,
            labels: Vec::new(),
            anims: Vec::new(),
            els: Vec::new(),
            anchors: Vec::new(),
            busy: false,
            scale: 1.0,
            win: (0.0, 0.0),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn visible(&self) -> bool {
        self.open || self.show.value > HIDDEN
    }

    pub fn alpha(&self) -> f32 {
        self.show.value.clamp(0.0, 1.0)
    }

    pub fn finished_closing(&self) -> bool {
        !self.open && self.show.value <= HIDDEN
    }

    pub fn snap_closed(&mut self) {
        self.open = false;
        self.show.snap(0.0);
        self.anims.clear();
        self.hover = IncognitoHit::None;
        self.pressed = None;
        if self.labels.len() > 128 {
            self.labels.clear();
        }
    }

    pub fn open(&mut self, from_show: Option<f32>) {
        self.open = true;
        self.hover = IncognitoHit::None;
        self.pressed = None;
        if let Some(v) = from_show {
            self.show.snap(v);
        }
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.hover = IncognitoHit::None;
            self.pressed = None;
        }
    }

    pub fn hover(&self) -> IncognitoHit {
        self.hover
    }

    pub fn set_hover(&mut self, h: IncognitoHit) {
        self.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<IncognitoHit>) {
        self.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<IncognitoHit> {
        self.pressed.take()
    }

    pub fn hit(&self, p: (f32, f32)) -> IncognitoHit {
        if !self.open {
            return IncognitoHit::None;
        }
        self.els
            .iter()
            .rev()
            .find_map(|e| match e {
                El::Hit { r, hit } if contains(*r, p) => Some(*hit),
                _ => None,
            })
            .unwrap_or(IncognitoHit::None)
    }

    pub fn apply_hit(&mut self, hit: IncognitoHit) -> IncognitoAction {
        match hit {
            IncognitoHit::Close | IncognitoHit::Outside => {
                self.close();
                IncognitoAction::ClosePopover
            }
            IncognitoHit::NewIncognitoWindow => {
                self.close();
                IncognitoAction::NewIncognitoWindow
            }
            IncognitoHit::CloseIncognitoWindow => {
                self.close();
                IncognitoAction::CloseIncognitoWindow
            }
            IncognitoHit::None | IncognitoHit::Panel => IncognitoAction::None,
        }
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

    fn text_w(&self, idx: usize) -> f32 {
        self.labels[idx].3.width() / self.scale
    }

    fn fit_label(&mut self, fs: &mut FontSystem, text: &str, size: f32, bold: bool, max_w: f32) -> usize {
        let full = self.label(fs, text, size, bold);
        if self.text_w(full) <= max_w {
            return full;
        }
        let chars: Vec<char> = text.chars().collect();
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let cand = format!("{}…", chars[..mid].iter().collect::<String>());
            let l = self.label(fs, &cand, size, bold);
            if self.text_w(l) <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let cand = format!("{}…", chars[..lo].iter().collect::<String>());
        self.label(fs, &cand, size, bold)
    }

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

    fn hover_anim(&mut self, id: u64, hit: IncognitoHit, dt: f32) -> f32 {
        let t = if self.hover == hit { 1.0 } else { 0.0 };
        self.anim(id, t, FAST, dt)
    }

    pub fn update(&mut self, fs: &mut FontSystem, scale: f32, dt: f32, ctx: &IncognitoCtx) -> bool {
        self.busy = false;
        self.scale = scale;
        self.win = ctx.win;
        self.show.target = if self.open { 1.0 } else { 0.0 };
        self.busy |= self.show.step(dt);
        if !self.visible() {
            self.els.clear();
            self.anchors.clear();
            return self.busy;
        }

        let (ww, wh) = ctx.win;
        let lang = ctx.lang;
        let pw = POPUP_W.min((ww - 24.0).max(260.0));
        let ph: f32 = 282.0;
        // Правый край выравниваем по правому краю значка «Инкогнито»
        let px = (ctx.anchor.0 - pw).clamp(12.0, (ww - pw - 12.0).max(12.0));
        let py = ctx.anchor.1.clamp(12.0, (wh - ph - 12.0).max(12.0));
        let panel: R = [px, py, pw, ph];

        let mut l = Lay { els: Vec::with_capacity(64), an: Vec::with_capacity(64) };
        l.an.push(Anchor { x: px, y: py, rule: Rule::Root }); // TL
        l.an.push(Anchor { x: px + pw, y: py + ph, rule: Rule::Root }); // BR
        let panel_clip = Place::new(panel, TL).far(BR, BR);

        l.hit([0.0, 0.0, ww, wh], IncognitoHit::Outside);
        l.hit(panel, IncognitoHit::Panel);

        // Тень
        for i in 1..=4 {
            let e = 4.0 * i as f32;
            let r: R = [px - e, py - e + 5.0, pw + 2.0 * e, ph + 2.0 * e];
            l.quad(Q::new(
                Place::new(r, TL).far(BR, BR),
                [0.0, 0.0, 0.0, 0.12 / i as f32],
                POPUP_RADIUS + e,
            ));
        }

        // Корпус карточки в стелс-палитре инкогнито
        l.quad(
            Q::new(panel_clip, theme::INCOGNITO_TOOLBAR_BG, POPUP_RADIUS)
                .border(1.0, with_alpha(theme::INCOGNITO_ACCENT, 0.28)),
        );

        // ── Шапка ──
        let badge_r: R = [px + 14.0, py + 14.0, 34.0, 34.0];
        let ba = l.pin(TL, TL, badge_r[0], badge_r[1]);
        let b_br = l.pin(ba, ba, badge_r[0] + badge_r[2], badge_r[1] + badge_r[3]);
        l.quad(
            Q::new(Place::new(badge_r, ba).far(b_br, b_br), with_alpha(theme::INCOGNITO_ACCENT_DIM, 0.55), 9.0)
                .border(1.0, with_alpha(theme::INCOGNITO_ACCENT, 0.42)),
        );
        let ic = self.label_of(fs, ICON_INCOGNITO, 15.0, Font::Icon);
        l.text(ic, ba, (badge_r[0] + 17.0, badge_r[1] + 17.0), 0.5, panel_clip, theme::INCOGNITO_ACCENT);

        let close_r: R = [px + pw - 36.0, py + 14.0, 24.0, 24.0];
        let ca = l.pin(BR, TL, close_r[0], close_r[1]);
        let c_hv = self.hover_anim(anim_id(1, 0, 0), IncognitoHit::Close, dt);
        if c_hv > 0.001 {
            l.quad(Q::new(Place::new(close_r, ca), with_alpha(theme::HOVER, c_hv * 1.4), 6.0));
        }
        let close_ic = self.label_of(fs, ICON_CLEAR, 10.0, Font::Icon);
        l.text(
            close_ic,
            ca,
            (close_r[0] + 12.0, close_r[1] + 12.0),
            0.5,
            panel_clip,
            mix(theme::TEXT_DIM, theme::TEXT, c_hv),
        );
        l.hit(close_r, IncognitoHit::Close);

        let text_x = px + 58.0;
        let head_max_w = (close_r[0] - 8.0 - text_x).max(60.0);
        let title = self.fit_label(
            fs,
            lang.pick("Режим инкогнито", "Incognito mode"),
            14.5,
            true,
            head_max_w,
        );
        l.text(title, TL, (text_x, py + 23.0), 0.0, panel_clip, theme::TEXT);

        let tabs_sub = format_open_tabs(ctx.open_tabs, lang);
        let sub = self.fit_label(fs, &tabs_sub, 11.5, false, head_max_w);
        l.text(sub, TL, (text_x, py + 41.0), 0.0, panel_clip, theme::INCOGNITO_ACCENT);

        // Разделитель под шапкой
        let div1_a = l.pin(TL, TL, px + 12.0, py + 60.0);
        let div1_b = l.pin(BR, div1_a, px + pw - 12.0, py + 61.0);
        l.quad(Q::new(Place::new([px + 12.0, py + 60.0, pw - 24.0, 1.0], div1_a).far(div1_b, div1_b), DIVIDER, 0.0));

        // ── Карточка активных мер приватности ──
        let card_r: R = [px + 14.0, py + 72.0, pw - 28.0, 108.0];
        let card_a = l.pin(TL, TL, card_r[0], card_r[1]);
        let card_b = l.pin(BR, card_a, card_r[0] + card_r[2], card_r[1] + card_r[3]);
        l.quad(Q::new(Place::new(card_r, card_a).far(card_b, card_b), CARD_BG, 9.0).border(1.0, CARD_BORDER));

        let tracking_line = match lang {
            Lang::Ru => format!("Защита от трекинга: {}", ctx.tracking.name(lang)),
            Lang::En => format!("Tracking prevention: {}", ctx.tracking.name(lang)),
        };
        let bullets: [(&str, Rgba); 4] = [
            (
                lang.pick("История и закрытые вкладки не пишутся", "History & closed tabs aren't saved"),
                theme::INCOGNITO_ACCENT,
            ),
            (
                lang.pick("Cookie и кэш сотрутся при закрытии", "Cookies & cache erase on close"),
                theme::INCOGNITO_ACCENT,
            ),
            (
                lang.pick("Расширения и захват паролей выключены", "Extensions & password capture off"),
                theme::INCOGNITO_ACCENT,
            ),
            (&tracking_line, GOOD_GREEN),
        ];
        let bullet_max_w = (card_r[2] - 32.0).max(80.0);
        for (idx, (line, dot_col)) in bullets.iter().enumerate() {
            let row_y = card_r[1] + 17.0 + idx as f32 * 24.0;
            let da = l.pin(card_a, card_a, card_r[0] + 12.0, row_y - 2.5);
            l.quad(Q::new(Place::new([card_r[0] + 12.0, row_y - 2.5, 5.0, 5.0], da), *dot_col, 2.5));
            let lab = self.fit_label(fs, line, 12.0, false, bullet_max_w);
            l.text(lab, card_a, (card_r[0] + 24.0, row_y), 0.0, panel_clip, theme::TEXT_DIM);
        }

        // ── Кнопки действий ──
        let btn_x = px + 14.0;
        let btn_w = pw - 28.0;
        let btn_h = 36.0;

        // 1. Новое окно инкогнито
        let new_r: R = [btn_x, py + 192.0, btn_w, btn_h];
        let na = l.pin(TL, TL, new_r[0], new_r[1]);
        let nb = l.pin(BR, na, new_r[0] + new_r[2], new_r[1] + new_r[3]);
        let n_hv = self.hover_anim(anim_id(2, 0, 0), IncognitoHit::NewIncognitoWindow, dt);
        l.quad(
            Q::new(
                Place::new(new_r, na).far(nb, nb),
                mix(CARD_BG, with_alpha(theme::INCOGNITO_ACCENT_DIM, 0.55), n_hv),
                8.0,
            )
            .border(1.0, mix(CARD_BORDER, with_alpha(theme::INCOGNITO_ACCENT, 0.65), n_hv)),
        );
        let new_ic = self.label_of(fs, ICON_NEW_WIN, 13.0, Font::Icon);
        l.text(
            new_ic,
            na,
            (new_r[0] + 18.0, new_r[1] + btn_h * 0.5),
            0.5,
            panel_clip,
            mix(theme::TEXT_DIM, theme::TEXT, n_hv),
        );
        let sc = hotkeys::primary_key(Action::NewIncognito).unwrap_or_default();
        let sc_w = if sc.is_empty() {
            0.0
        } else {
            let sc_lab = self.label(fs, &sc, 11.0, false);
            let w = self.text_w(sc_lab);
            l.text(
                sc_lab,
                nb,
                (new_r[0] + new_r[2] - 12.0, new_r[1] + btn_h * 0.5),
                1.0,
                panel_clip,
                theme::TEXT_FAINT,
            );
            w + 14.0
        };
        let new_max_w = (btn_w - 44.0 - sc_w).max(60.0);
        let new_lab = self.fit_label(
            fs,
            lang.pick("Новое окно инкогнито", "New incognito window"),
            12.5,
            false,
            new_max_w,
        );
        l.text(
            new_lab,
            na,
            (new_r[0] + 34.0, new_r[1] + btn_h * 0.5),
            0.0,
            panel_clip,
            mix(theme::TEXT, [1.0; 4], n_hv * 0.2),
        );
        l.hit(new_r, IncognitoHit::NewIncognitoWindow);

        // 2. Закрыть окно инкогнито (красная акцентная кнопка)
        let exit_r: R = [btn_x, py + 234.0, btn_w, btn_h];
        let ea = l.pin(TL, TL, exit_r[0], exit_r[1]);
        let eb = l.pin(BR, ea, exit_r[0] + exit_r[2], exit_r[1] + exit_r[3]);
        let e_hv = self.hover_anim(anim_id(2, 1, 0), IncognitoHit::CloseIncognitoWindow, dt);
        l.quad(
            Q::new(
                Place::new(exit_r, ea).far(eb, eb),
                mix(with_alpha(theme::CLOSE_RED, 0.20), with_alpha(theme::CLOSE_RED, 0.36), e_hv),
                8.0,
            )
            .border(1.0, mix(with_alpha(theme::CLOSE_RED, 0.44), with_alpha(theme::CLOSE_RED, 0.78), e_hv)),
        );
        let exit_ic = self.label_of(fs, ICON_CLOSE_WIN, 11.0, Font::Icon);
        l.text(
            exit_ic,
            ea,
            (exit_r[0] + 18.0, exit_r[1] + btn_h * 0.5),
            0.5,
            panel_clip,
            [1.0, 0.78, 0.82, 1.0],
        );
        let exit_lab = self.fit_label(
            fs,
            lang.pick("Закрыть окно инкогнито", "Close incognito window"),
            12.5,
            true,
            (btn_w - 46.0).max(60.0),
        );
        l.text(
            exit_lab,
            ea,
            (exit_r[0] + 34.0, exit_r[1] + btn_h * 0.5),
            0.0,
            panel_clip,
            mix([1.0, 0.84, 0.87, 1.0], [1.0; 4], e_hv * 0.5),
        );
        l.hit(exit_r, IncognitoHit::CloseIncognitoWindow);

        self.els = l.els;
        self.anchors = l.an;
        self.busy
    }

    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        if !self.visible() || self.anchors.len() < 2 {
            return [0; 4];
        }
        let s = self.scale;
        let alpha = self.alpha();
        let slide_y = -(1.0 - alpha) * 8.0;
        let (ww, wh) = self.win;
        let an = &self.anchors;
        let mut ph: Vec<(f32, f32)> = Vec::with_capacity(an.len());
        for a in an {
            let p = match a.rule {
                Rule::Root => ((a.x * s).round(), ((a.y + slide_y) * s).round()),
                Rule::From(xp, yp) => (
                    ph[xp].0 + ((a.x - an[xp].x) * s).round(),
                    ph[yp].1 + ((a.y - an[yp].y) * s).round(),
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

        let edges = |p: &Place| {
            let (a, pa) = (an[p.at], ph[p.at]);
            let x0 = pa.0 + ((p.r[0] - a.x) * s).round();
            let y0 = pa.1 + ((p.r[1] - a.y) * s).round();
            let x1 = match p.fx {
                Some(f) => ph[f].0 + ((p.r[0] + p.r[2] - an[f].x) * s).round(),
                None => x0 + (p.r[2] * s).round(),
            };
            let y1 = match p.fy {
                Some(f) => ph[f].1 + ((p.r[1] + p.r[3] - an[f].y) * s).round(),
                None => y0 + (p.r[3] * s).round(),
            };
            [x0, y0, x1.max(x0), y1.max(y0)]
        };

        for e in &self.els {
            match e {
                El::Quad(q) => {
                    let [x0, y0, x1, y1] = edges(&q.p);
                    let mut quad = Quad::new([x0, y0, x1 - x0, y1 - y0], q.c, q.radius * s);
                    if let Some((w, c)) = q.border {
                        quad = quad.with_border((w * s).round().max(1.0), c);
                    }
                    bg.push(quad);
                }
                El::Text { label, at, p, ax, clip, c } => {
                    let l = &self.labels[*label].3;
                    let (a, pa) = (an[*at], ph[*at]);
                    let x = pa.0 + ((p.0 - a.x) * s).round() - (ax * l.width()).round();
                    let cy = pa.1 + ((p.1 - a.y) * s).round();
                    texts.push(Text {
                        label: l,
                        x,
                        y: cy - l.line_h() * 0.5,
                        clip: edges(clip),
                        color: *c,
                    });
                }
                El::Hit { .. } => {}
            }
        }

        let m = 24.0;
        let x0 = ((an[TL].x - m) * s).floor().max(0.0);
        let y0 = (((an[TL].y + slide_y).min(an[TL].y) - m) * s).floor().max(0.0);
        let x1 = ((an[BR].x + m) * s).ceil().min((ww * s).round());
        let y1 = ((an[BR].y + m) * s).ceil().min((wh * s).round());
        [x0 as u32, y0 as u32, (x1 - x0).max(0.0) as u32, (y1 - y0).max(0.0) as u32]
    }
}

fn format_open_tabs(count: usize, lang: Lang) -> String {
    let n = count.max(1);
    match lang {
        Lang::Ru => {
            let m10 = n % 10;
            let m100 = n % 100;
            let word = if m10 == 1 && m100 != 11 {
                "вкладка"
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                "вкладки"
            } else {
                "вкладок"
            };
            format!("Открыто: {n} {word}")
        }
        Lang::En => {
            if n == 1 {
                "1 private tab open".into()
            } else {
                format!("{n} private tabs open")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx;

    #[test]
    fn incognito_popover_renders_without_clipping_and_exposes_actions() {
        let mut fs = gfx::make_font_system();
        let mut ui = IncognitoUi::new();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            ui.snap_closed();
            ui.open(Some(1.0));
            let ctx = IncognitoCtx {
                open_tabs: 3,
                tracking: TrackingPrevention::Strict,
                lang,
                anchor: (1240.0, 86.0),
                win,
            };
            ui.update(&mut fs, 1.0, 0.016, &ctx);
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            let bounds = ui.build(&mut bg, &mut texts);
            assert!(bounds[2] > 200 && bounds[3] > 200);
            for t in &texts {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.5,
                    "text clipped in IncognitoUi ({lang:?}): {:?} right={} > clip={}",
                    t.label.text(),
                    t.x + t.label.width(),
                    t.clip[2]
                );
            }

            let mut hits = Vec::new();
            for y in (86..390).step_by(6) {
                for x in (900..1260).step_by(8) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            assert!(hits.contains(&IncognitoHit::Close), "Close missing ({lang:?})");
            assert!(
                hits.contains(&IncognitoHit::NewIncognitoWindow),
                "NewIncognitoWindow missing ({lang:?})"
            );
            assert!(
                hits.contains(&IncognitoHit::CloseIncognitoWindow),
                "CloseIncognitoWindow missing ({lang:?})"
            );
        }
    }
}
