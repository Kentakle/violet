//! Всплывающее контекстное окно доступного обновления Violet.
//!
//! Показывается поверх чёткого снимка страницы в правом верхнем углу под панелью
//! инструментов (без размытия и затемнения экрана), в едином стиле с `PageInfoUi`:
//! плавная пружина появления, привязка всех рамок к физическим пикселям, живой прогресс
//! скачивания и кнопки «Пропустить это обновление» / «Загрузить».

use glyphon::FontSystem;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::browser;
use crate::gfx::{Label, Quad, Text};
use crate::i18n::Lang;
use crate::panel::{
    Anchor, BR, El, Font, HIDDEN, ICON_CLEAR, ICON_SETTINGS, Lay, Place, Q, R, Rule, SHOW_OMEGA,
    TL, anim_id, contains,
};
use crate::theme::{self, Rgba, mix, with_alpha};
use crate::updater::{CURRENT_VERSION, UpdatePhase, UpdateState, format_bytes};

const POPUP_W: f32 = 396.0;
const POPUP_RADIUS: f32 = 12.0;
const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.032];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.07];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.065];
const ERR_RED: Rgba = [0.96, 0.42, 0.48, 1.0];

const ICON_DOWNLOAD: &str = "\u{E896}";
const ICON_WARN: &str = "\u{E7BA}";
const ICON_CHEVRON: &str = "\u{E76C}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpdateHit {
    None,
    Outside,
    Panel,
    Close,
    Skip,
    Download,
    Cancel,
    OpenSettings,
}

impl UpdateHit {
    pub fn clickable(self) -> bool {
        !matches!(self, UpdateHit::None | UpdateHit::Outside | UpdateHit::Panel)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpdateUiAction {
    None,
    Close,
    Skip,
    Download,
    Cancel,
    OpenSettings,
}

pub struct UpdateUi {
    open: bool,
    show: Spring,
    pub hover: UpdateHit,
    pub pressed: Option<UpdateHit>,
    labels: Vec<(String, f32, Font, Label)>,
    anims: Vec<(u64, Anim)>,
    els: Vec<El<UpdateHit>>,
    anchors: Vec<Anchor>,
    busy: bool,
    scale: f32,
    win: (f32, f32),
}

impl UpdateUi {
    pub fn new() -> Self {
        Self {
            open: false,
            show: Spring::new(0.0, SHOW_OMEGA).with_eps(0.003),
            hover: UpdateHit::None,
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

    pub fn open(&mut self, from_show: Option<f32>) {
        self.open = true;
        self.hover = UpdateHit::None;
        self.pressed = None;
        if let Some(v) = from_show {
            self.show.snap(v);
        } else {
            self.show.snap(0.0);
        }
        self.show.target = 1.0;
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.hover = UpdateHit::None;
            self.pressed = None;
        }
    }

    pub fn snap_closed(&mut self) {
        self.open = false;
        self.show.snap(0.0);
        self.anims.clear();
        self.els.clear();
        self.anchors.clear();
        self.hover = UpdateHit::None;
        self.pressed = None;
        if self.labels.len() > 128 {
            self.labels.clear();
        }
    }

    pub fn hover(&self) -> UpdateHit {
        self.hover
    }

    pub fn set_hover(&mut self, h: UpdateHit) {
        self.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<UpdateHit>) {
        self.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<UpdateHit> {
        self.pressed.take()
    }

    pub fn hit(&self, p: (f32, f32)) -> UpdateHit {
        if !self.open {
            return UpdateHit::None;
        }
        self.els
            .iter()
            .rev()
            .find_map(|e| match e {
                El::Hit { r, hit } if contains(*r, p) => Some(*hit),
                _ => None,
            })
            .unwrap_or(UpdateHit::None)
    }

    pub fn action_for_hit(&self, hit: UpdateHit) -> UpdateUiAction {
        match hit {
            UpdateHit::Close | UpdateHit::Outside => UpdateUiAction::Close,
            UpdateHit::Skip => UpdateUiAction::Skip,
            UpdateHit::Download => UpdateUiAction::Download,
            UpdateHit::Cancel => UpdateUiAction::Cancel,
            UpdateHit::OpenSettings => UpdateUiAction::OpenSettings,
            UpdateHit::None | UpdateHit::Panel => UpdateUiAction::None,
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

    fn text_w(&self, label: usize) -> f32 {
        self.labels[label].3.width() / self.scale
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

    fn hover_anim(&mut self, id: u64, hit: UpdateHit, dt: f32) -> f32 {
        let t = if self.hover == hit { 1.0 } else { 0.0 };
        self.anim(id, t, FAST, dt)
    }

    fn wrap_lines(&mut self, fs: &mut FontSystem, text: &str, size: f32, max_w: f32, max_lines: usize) -> Vec<String> {
        let mut out = Vec::new();
        for para in text.lines() {
            let para = para.trim();
            if para.is_empty() {
                continue;
            }
            let mut cur = String::new();
            for word in para.split_whitespace() {
                if out.len() >= max_lines {
                    break;
                }
                let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
                let l = self.label(fs, &cand, size, false);
                if self.text_w(l) <= max_w || cur.is_empty() {
                    cur = cand;
                } else {
                    out.push(cur);
                    cur = word.to_string();
                }
            }
            if !cur.is_empty() && out.len() < max_lines {
                out.push(cur);
            }
            if out.len() >= max_lines {
                break;
            }
        }
        // Если последняя строка всё же шире max_w (например, длинный URL) — аккуратно обрезаем с «…»
        for line in &mut out {
            let l = self.label(fs, line, size, false);
            if self.text_w(l) > max_w {
                let chars: Vec<char> = line.chars().collect();
                let mut lo = 0usize;
                let mut hi = chars.len();
                while lo < hi {
                    let mid = (lo + hi).div_ceil(2);
                    let mut s: String = chars[..mid].iter().collect();
                    s.push('…');
                    let cand = self.label(fs, &s, size, false);
                    if self.text_w(cand) <= max_w {
                        lo = mid;
                    } else {
                        hi = mid - 1;
                    }
                }
                let mut s: String = chars[..lo].iter().collect();
                s.push('…');
                *line = s;
            }
        }
        out
    }

    pub fn update(
        &mut self,
        fs: &mut FontSystem,
        scale: f32,
        dt: f32,
        state: &UpdateState,
        lang: Lang,
        win: (f32, f32),
    ) -> bool {
        self.busy = false;
        self.scale = scale;
        self.win = win;
        self.show.target = if self.open { 1.0 } else { 0.0 };
        self.busy |= self.show.step(dt);
        if !self.visible() {
            self.els.clear();
            self.anchors.clear();
            return self.busy;
        }

        let (ww, wh) = win;
        let pw = POPUP_W.min((ww - 24.0).max(300.0));
        let pad_x = 16.0;
        let inner_w = pw - pad_x * 2.0;

        // Готовим тексты и измеряем высоту карточки заранее
        let is_err = matches!(state.phase, UpdatePhase::Error(_));
        let is_downloading = matches!(state.phase, UpdatePhase::Downloading { .. });
        let is_installing = matches!(state.phase, UpdatePhase::Installing);

        let title_str = if is_installing {
            lang.pick("Установка обновления", "Installing update")
        } else if is_downloading {
            lang.pick("Загрузка обновления", "Downloading update")
        } else if is_err {
            lang.pick("Ошибка обновления", "Update failed")
        } else {
            lang.pick("Доступно обновление", "Update available")
        };

        let subtitle_str = match &state.available {
            Some(rel) => {
                let mut s = format!("v{CURRENT_VERSION} → {}", rel.version.v_string());
                if rel.asset_size > 0 {
                    s.push_str("  ·  ");
                    s.push_str(&format_bytes(rel.asset_size, lang));
                }
                s
            }
            None => format!("Violet v{CURRENT_VERSION}"),
        };

        let default_desc = lang.pick(
            "Вышла новая версия Violet. Обновление установится автоматически, а открытые вкладки сохранятся.",
            "A new version of Violet is available. It will install automatically and restore your open tabs.",
        );

        let body_lines: Vec<String> = match &state.phase {
            UpdatePhase::Error(msg) => self.wrap_lines(fs, msg, 12.0, inner_w - 20.0, 4),
            UpdatePhase::Installing => self.wrap_lines(
                fs,
                lang.pick(
                    "Проверяем целостность файла и перезапускаем Violet…",
                    "Verifying package integrity and restarting Violet…",
                ),
                12.0,
                inner_w - 20.0,
                3,
            ),
            UpdatePhase::Downloading { .. } => Vec::new(),
            _ => {
                let raw = state
                    .available
                    .as_ref()
                    .filter(|r| !r.notes.is_empty())
                    .map(|r| r.notes.as_str())
                    .unwrap_or(default_desc);
                self.wrap_lines(fs, raw, 12.0, inner_w - 20.0, 4)
            }
        };

        let header_h = 62.0;
        let line_h = 17.0;
        let body_box_h = if is_downloading {
            58.0
        } else {
            (18.0 + body_lines.len().max(1) as f32 * line_h).max(46.0)
        };
        let buttons_h = if is_installing { 0.0 } else { 34.0 };
        let footer_h = if is_installing { 0.0 } else { 38.0 };

        let mut ph = header_h + 1.0 + 12.0 + body_box_h + 14.0;
        if buttons_h > 0.0 {
            ph += buttons_h + 12.0;
        }
        if footer_h > 0.0 {
            ph += 1.0 + footer_h;
        } else {
            ph += 4.0;
        }
        ph = ph.min((wh - browser::TOP_H - 20.0).max(180.0));

        let px = (ww - pw - 14.0).max(12.0);
        let py = (browser::TOP_H + 8.0).min((wh - ph - 12.0).max(12.0));
        let panel: R = [px, py, pw, ph];

        let mut l = Lay { els: Vec::with_capacity(64), an: Vec::with_capacity(48) };
        l.an.push(Anchor { x: px, y: py, rule: Rule::Root }); // TL
        l.an.push(Anchor { x: px + pw, y: py + ph, rule: Rule::Root }); // BR

        l.hit([0.0, 0.0, ww, wh], UpdateHit::Outside);
        l.hit(panel, UpdateHit::Panel);

        // Тень и подложка карточки
        for i in 1..=4 {
            let e = 4.0 * i as f32;
            let r: R = [px - e, py - e + 5.0, pw + 2.0 * e, ph + 2.0 * e];
            l.quad(Q::new(Place::new(r, TL).far(BR, BR), [0.0, 0.0, 0.0, 0.11 / i as f32], POPUP_RADIUS + e));
        }
        l.quad(
            Q::new(Place::new(panel, TL).far(BR, BR), theme::TOOLBAR_BG, POPUP_RADIUS)
                .border(1.0, [1.0, 1.0, 1.0, 0.09]),
        );

        let full_clip = Place::new(panel, TL).far(BR, BR);

        // ── Шапка карточки ──
        let badge_r: R = [px + pad_x, py + 15.0, 32.0, 32.0];
        let badge_a = l.pin(TL, TL, badge_r[0], badge_r[1]);
        let (badge_bg, badge_brd, icon_glyph, icon_col) = if is_err {
            (with_alpha(ERR_RED, 0.16), with_alpha(ERR_RED, 0.42), ICON_WARN, ERR_RED)
        } else {
            (
                with_alpha(theme::ACCENT_DIM, 0.48),
                with_alpha(theme::ACCENT, 0.48),
                ICON_DOWNLOAD,
                theme::ACCENT,
            )
        };
        l.quad(Q::new(Place::new(badge_r, badge_a), badge_bg, 9.0).border(1.0, badge_brd));
        let ic_lab = self.label_of(fs, icon_glyph, 14.5, Font::Icon);
        l.text(ic_lab, badge_a, (badge_r[0] + 16.0, badge_r[1] + 16.0), 0.5, full_clip, icon_col);

        let close_r: R = [px + pw - pad_x - 24.0, py + 14.0, 24.0, 24.0];
        let close_a = l.pin(BR, TL, close_r[0], close_r[1]);
        if !is_installing {
            let chv = self.hover_anim(anim_id(1, 0, 0), UpdateHit::Close, dt);
            if chv > 0.001 {
                l.quad(Q::new(Place::new(close_r, close_a), with_alpha(theme::HOVER, chv * 1.5), 6.0));
            }
            let x_lab = self.label_of(fs, ICON_CLEAR, 9.5, Font::Icon);
            l.text(
                x_lab,
                close_a,
                (close_r[0] + 12.0, close_r[1] + 12.0),
                0.5,
                Place::new(close_r, close_a),
                mix(theme::TEXT_DIM, theme::TEXT, chv),
            );
            l.hit(close_r, UpdateHit::Close);
        }

        let tx = badge_r[0] + badge_r[2] + 12.0;
        let tw = (close_r[0] - tx - 8.0).max(80.0);
        let t_a = l.pin(TL, TL, tx, py + 14.0);
        let t_clip = Place::new([tx, py + 10.0, tw, 46.0], t_a);
        let title_lab = self.label(fs, title_str, 14.0, true);
        l.text(title_lab, t_a, (tx, py + 23.0), 0.0, t_clip, theme::TEXT);
        let sub_lab = self.label(fs, &subtitle_str, 11.5, false);
        let sub_col = if is_err { ERR_RED } else { mix(theme::TEXT_DIM, theme::ACCENT, 0.35) };
        l.text(sub_lab, t_a, (tx, py + 41.0), 0.0, t_clip, sub_col);

        // Разделитель под шапкой
        let div1_y = py + header_h;
        let div1_a = l.pin(TL, TL, px + 10.0, div1_y);
        let div1_b = l.pin(BR, div1_a, px + pw - 10.0, div1_y + 1.0);
        l.quad(Q::new(Place::new([px + 10.0, div1_y, pw - 20.0, 1.0], div1_a).far(div1_b, div1_b), DIVIDER, 0.0));

        // ── Основное содержимое (описание / прогресс / ошибка) ──
        let box_y = div1_y + 13.0;
        let box_r: R = [px + pad_x, box_y, inner_w, body_box_h];
        let box_a = l.pin(TL, div1_a, box_r[0], box_r[1]);
        let box_br = l.pin(BR, box_a, box_r[0] + box_r[2], box_r[1] + box_r[3]);
        let box_place = Place::new(box_r, box_a).far(box_br, box_br);
        let (box_bg, box_brd) = if is_err {
            (with_alpha(ERR_RED, 0.10), with_alpha(ERR_RED, 0.38))
        } else {
            (CARD_BG, CARD_BORDER)
        };
        l.quad(Q::new(box_place, box_bg, 9.0).border(1.0, box_brd));

        match &state.phase {
            UpdatePhase::Downloading { downloaded, total } => {
                let frac = if *total > 0 {
                    (*downloaded as f32 / *total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let smooth_frac = self.anim(anim_id(2, 0, 0), frac, NORMAL, dt);
                let left_txt = if *total > 0 {
                    let pct = (frac * 100.0).round() as u32;
                    match lang {
                        Lang::Ru => format!("Загрузка… {pct}%"),
                        Lang::En => format!("Downloading… {pct}%"),
                    }
                } else {
                    lang.pick("Подготовка загрузки…", "Preparing download…").to_string()
                };
                let right_txt = if *total > 0 {
                    format!("{} / {}", format_bytes(*downloaded, lang), format_bytes(*total, lang))
                } else if *downloaded > 0 {
                    format_bytes(*downloaded, lang)
                } else {
                    String::new()
                };

                let ll = self.label(fs, &left_txt, 12.0, false);
                l.text(ll, box_a, (box_r[0] + 12.0, box_r[1] + 20.0), 0.0, box_place, theme::TEXT);
                if !right_txt.is_empty() {
                    let rl = self.label(fs, &right_txt, 11.5, false);
                    l.text(rl, box_br, (box_r[0] + box_r[2] - 12.0, box_r[1] + 20.0), 1.0, box_place, theme::TEXT_DIM);
                }

                // Полоса прогресса
                let track_r: R = [box_r[0] + 12.0, box_r[1] + 38.0, (box_r[2] - 24.0).max(40.0), 6.0];
                let ta = l.pin(box_a, box_a, track_r[0], track_r[1]);
                let tb = l.pin(box_br, ta, track_r[0] + track_r[2], track_r[1] + track_r[3]);
                l.quad(Q::new(Place::new(track_r, ta).far(tb, tb), theme::FIELD_BG, 3.0));
                if smooth_frac > 0.005 {
                    let fill_w = (track_r[2] * smooth_frac).max(6.0).min(track_r[2]);
                    let end = l.tween(ta, tb, (fill_w / track_r[2]).clamp(0.0, 1.0), true);
                    l.quad(Q::new(
                        Place::new([track_r[0], track_r[1], fill_w, track_r[3]], ta).far(end, tb),
                        theme::ACCENT,
                        3.0,
                    ));
                }
            }
            _ => {
                let text_col = if is_err { [1.0, 0.80, 0.82, 1.0] } else { theme::TEXT_DIM };
                let text_clip = Place::new([box_r[0] + 10.0, box_r[1] + 6.0, box_r[2] - 20.0, box_r[3] - 12.0], box_a)
                    .far(box_br, box_br);
                for (i, line) in body_lines.iter().enumerate() {
                    let ll = self.label(fs, line, 12.0, false);
                    let ly = box_r[1] + 17.0 + i as f32 * line_h;
                    l.text(ll, box_a, (box_r[0] + 10.0, ly), 0.0, text_clip, text_col);
                }
            }
        }

        // ── Кнопки действий ──
        let mut cursor_y = box_y + body_box_h + 14.0;
        if !is_installing {
            let btn_h = buttons_h;
            let gap = 10.0;
            if is_downloading {
                let cancel_txt = lang.pick("Отмена", "Cancel");
                let cl = self.label(fs, cancel_txt, 12.5, false);
                let bw = (self.text_w(cl) + 32.0).clamp(96.0, inner_w);
                let bx = px + pw - pad_x - bw;
                let br: R = [bx, cursor_y, bw, btn_h];
                let ba = l.pin(BR, box_br, br[0], br[1]);
                let b_br = l.pin(BR, ba, br[0] + br[2], br[1] + br[3]);
                let hv = self.hover_anim(anim_id(3, 0, 0), UpdateHit::Cancel, dt);
                let bg = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
                let brd = mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.85), hv);
                let bp = Place::new(br, ba).far(b_br, b_br);
                l.quad(Q::new(bp, bg, 8.0).border(1.0, brd));
                l.text(cl, ba, (bx + bw * 0.5, cursor_y + btn_h * 0.5), 0.5, bp, mix(theme::TEXT_DIM, theme::TEXT, hv));
                l.hit(br, UpdateHit::Cancel);
            } else if is_err {
                let close_txt = lang.pick("Закрыть", "Close");
                let retry_txt = lang.pick("Повторить", "Retry");
                let cl = self.label(fs, close_txt, 12.5, false);
                let rl = self.label(fs, retry_txt, 12.5, false);
                let w_each = ((inner_w - gap) * 0.5).max(80.0);

                // Левая: Закрыть
                let r1: R = [px + pad_x, cursor_y, w_each, btn_h];
                let a1 = l.pin(TL, box_br, r1[0], r1[1]);
                let b1 = l.pin(TL, a1, r1[0] + r1[2], r1[1] + r1[3]);
                let hv1 = self.hover_anim(anim_id(3, 1, 0), UpdateHit::Close, dt);
                let p1 = Place::new(r1, a1).far(b1, b1);
                l.quad(
                    Q::new(p1, mix(theme::FIELD_BG, theme::TAB_HOVER, hv1), 8.0)
                        .border(1.0, mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.85), hv1)),
                );
                l.text(cl, a1, (r1[0] + r1[2] * 0.5, cursor_y + btn_h * 0.5), 0.5, p1, mix(theme::TEXT_DIM, theme::TEXT, hv1));
                l.hit(r1, UpdateHit::Close);

                // Правая: Повторить
                let r2: R = [px + pad_x + w_each + gap, cursor_y, inner_w - w_each - gap, btn_h];
                let a2 = l.pin(BR, box_br, r2[0], r2[1]);
                let b2 = l.pin(BR, a2, r2[0] + r2[2], r2[1] + r2[3]);
                let hv2 = self.hover_anim(anim_id(3, 2, 0), UpdateHit::Download, dt);
                let p2 = Place::new(r2, a2).far(b2, b2);
                l.quad(
                    Q::new(
                        p2,
                        mix(with_alpha(theme::ACCENT_DIM, 0.62), with_alpha(theme::ACCENT_DIM, 0.96), hv2),
                        8.0,
                    )
                    .border(1.0, mix(with_alpha(theme::ACCENT, 0.45), with_alpha(theme::ACCENT, 0.82), hv2)),
                );
                l.text(rl, a2, (r2[0] + r2[2] * 0.5, cursor_y + btn_h * 0.5), 0.5, p2, mix(theme::TEXT, [1.0; 4], hv2 * 0.35));
                l.hit(r2, UpdateHit::Download);
            } else {
                // Основной режим: «Пропустить это обновление» и «Загрузить»
                let skip_txt = lang.pick("Пропустить это обновление", "Skip this update");
                let dl_txt = lang.pick("Загрузить", "Download");
                let sl = self.label(fs, skip_txt, 12.5, false);
                let dl = self.label(fs, dl_txt, 12.5, true);

                let dl_min = (self.text_w(dl) + 32.0).max(106.0);
                let skip_min = self.text_w(sl) + 26.0;
                let dl_w = dl_min.min((inner_w - gap - skip_min).max(96.0)).max(96.0);
                let skip_w = (inner_w - gap - dl_w).max(110.0);

                // Левая: Пропустить это обновление
                let r1: R = [px + pad_x, cursor_y, skip_w, btn_h];
                let a1 = l.pin(TL, box_br, r1[0], r1[1]);
                let b1 = l.pin(TL, a1, r1[0] + r1[2], r1[1] + r1[3]);
                let hv1 = self.hover_anim(anim_id(3, 3, 0), UpdateHit::Skip, dt);
                let p1 = Place::new(r1, a1).far(b1, b1);
                l.quad(
                    Q::new(p1, mix(theme::FIELD_BG, theme::TAB_HOVER, hv1), 8.0)
                        .border(1.0, mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.85), hv1)),
                );
                l.text(
                    sl,
                    a1,
                    (r1[0] + r1[2] * 0.5, cursor_y + btn_h * 0.5),
                    0.5,
                    p1,
                    mix(theme::TEXT_DIM, theme::TEXT, hv1),
                );
                l.hit(r1, UpdateHit::Skip);

                // Правая: Загрузить
                let r2: R = [px + pad_x + skip_w + gap, cursor_y, dl_w, btn_h];
                let a2 = l.pin(BR, box_br, r2[0], r2[1]);
                let b2 = l.pin(BR, a2, r2[0] + r2[2], r2[1] + r2[3]);
                let hv2 = self.hover_anim(anim_id(3, 4, 0), UpdateHit::Download, dt);
                let p2 = Place::new(r2, a2).far(b2, b2);
                l.quad(
                    Q::new(
                        p2,
                        mix(with_alpha(theme::ACCENT_DIM, 0.65), with_alpha(theme::ACCENT_DIM, 0.98), hv2),
                        8.0,
                    )
                    .border(1.0, mix(with_alpha(theme::ACCENT, 0.48), with_alpha(theme::ACCENT, 0.88), hv2)),
                );
                l.text(
                    dl,
                    a2,
                    (r2[0] + r2[2] * 0.5, cursor_y + btn_h * 0.5),
                    0.5,
                    p2,
                    mix(theme::TEXT, [1.0; 4], hv2 * 0.35),
                );
                l.hit(r2, UpdateHit::Download);
            }
            cursor_y += btn_h + 12.0;

            // Разделитель перед футером
            let div2_a = l.pin(TL, box_br, px + 10.0, cursor_y);
            let div2_b = l.pin(BR, div2_a, px + pw - 10.0, cursor_y + 1.0);
            l.quad(Q::new(Place::new([px + 10.0, cursor_y, pw - 20.0, 1.0], div2_a).far(div2_b, div2_b), DIVIDER, 0.0));
            cursor_y += 5.0;

            // Нижняя кнопка перехода в «Параметры → О браузере»
            let fr: R = [px + 8.0, cursor_y, pw - 16.0, 30.0];
            let fa_a = l.pin(TL, div2_a, fr[0], fr[1]);
            let fb_a = l.pin(BR, fa_a, fr[0] + fr[2], fr[1] + fr[3]);
            let fhv = self.hover_anim(anim_id(4, 0, 0), UpdateHit::OpenSettings, dt);
            let fp = Place::new(fr, fa_a).far(fb_a, fb_a);
            if fhv > 0.001 {
                l.quad(Q::new(fp, with_alpha(theme::HOVER, fhv * 1.4), 7.0));
            }
            let fmid = fr[1] + fr[3] * 0.5;
            let gear = self.label_of(fs, ICON_SETTINGS, 12.0, Font::Icon);
            l.text(gear, fa_a, (fr[0] + 16.0, fmid), 0.5, fp, mix(theme::TEXT_FAINT, theme::ACCENT, fhv));
            let ftext = lang.pick("Настройки обновлений", "Update settings");
            let fl = self.label(fs, ftext, 12.0, false);
            l.text(fl, fa_a, (fr[0] + 32.0, fmid), 0.0, fp, mix(theme::TEXT_DIM, theme::TEXT, fhv));
            let chev = self.label_of(fs, ICON_CHEVRON, 10.0, Font::Icon);
            l.text(chev, fb_a, (fr[0] + fr[2] - 14.0, fmid), 0.5, fp, mix(theme::TEXT_FAINT, theme::TEXT_DIM, fhv));
            l.hit(fr, UpdateHit::OpenSettings);
        }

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
                    if let Some((top, bottom)) = q.vclip {
                        quad = quad.with_vclip(ph[top].1 - 0.5, ph[bottom].1 + 0.5);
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

        let m = 28.0;
        let x0 = ((an[TL].x - m) * s).floor().max(0.0);
        let y0 = (((an[TL].y + slide_y).min(an[TL].y) - m) * s).floor().max(0.0);
        let x1 = ((an[BR].x + m) * s).ceil().min((ww * s).round());
        let y1 = ((an[BR].y + m) * s).ceil().min((wh * s).round());
        [x0 as u32, y0 as u32, (x1 - x0).max(0.0) as u32, (y1 - y0).max(0.0) as u32]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx;
    use crate::updater::{RELEASES_PAGE_URL, ReleaseInfo, Version};

    fn sample_release() -> ReleaseInfo {
        ReleaseInfo {
            version: Version { major: 0, minor: 4, patch: 0 },
            tag: "v0.4.0".into(),
            name: "Violet v0.4.0".into(),
            notes: "• Автоматическая проверка обновлений через GitHub\n• Улучшена стабильность".into(),
            html_url: RELEASES_PAGE_URL.into(),
            asset_name: "violet.exe".into(),
            asset_url: "https://github.com/Kentakle/violet/releases/download/v0.4.0/violet.exe".into(),
            asset_size: 5 * 1024 * 1024,
            sha256_url: None,
            expected_sha256: None,
        }
    }

    #[test]
    fn update_popup_renders_all_phases_without_clipping_and_exposes_buttons() {
        let mut fs = gfx::make_font_system();
        let mut ui = UpdateUi::new();
        let win = (1280.0, 800.0);

        let phases = [
            UpdatePhase::Available,
            UpdatePhase::Downloading { downloaded: 2 * 1024 * 1024, total: 5 * 1024 * 1024 },
            UpdatePhase::Installing,
            UpdatePhase::Error("Не удалось подключиться к GitHub".into()),
        ];

        for lang in Lang::ALL {
            for phase in &phases {
                let st = UpdateState {
                    phase: phase.clone(),
                    available: Some(sample_release()),
                    popup_dismissed_session: false,
                };
                ui.open(Some(1.0));
                ui.update(&mut fs, 1.0, 0.016, &st, lang, win);
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                let bounds = ui.build(&mut bg, &mut texts);
                assert!(bounds[2] > 280 && bounds[3] > 120);
                for t in &texts {
                    assert!(
                        t.x + t.label.width() <= t.clip[2] + 1.5,
                        "clipped text in UpdateUi {phase:?} ({lang:?}): {:?} right={} > clip={}",
                        t.label.text(),
                        t.x + t.label.width(),
                        t.clip[2]
                    );
                }

                let mut hits = Vec::new();
                for y in (70..450).step_by(4) {
                    for x in (850..1270).step_by(6) {
                        let h = ui.hit((x as f32, y as f32));
                        if h.clickable() && !hits.contains(&h) {
                            hits.push(h);
                        }
                    }
                }
                match phase {
                    UpdatePhase::Available => {
                        assert!(hits.contains(&UpdateHit::Skip), "Skip button missing ({lang:?})");
                        assert!(hits.contains(&UpdateHit::Download), "Download button missing ({lang:?})");
                        assert!(hits.contains(&UpdateHit::Close), "Close button missing ({lang:?})");
                        assert!(hits.contains(&UpdateHit::OpenSettings), "Settings link missing ({lang:?})");
                    }
                    UpdatePhase::Downloading { .. } => {
                        assert!(hits.contains(&UpdateHit::Cancel), "Cancel button missing ({lang:?})");
                    }
                    UpdatePhase::Error(_) => {
                        assert!(hits.contains(&UpdateHit::Download), "Retry button missing ({lang:?})");
                        assert!(hits.contains(&UpdateHit::Close), "Close button missing ({lang:?})");
                    }
                    UpdatePhase::Installing => {}
                    _ => {}
                }
            }
        }
    }
}
