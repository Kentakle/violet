//! Всплывающая карточка «Усилитель звука»: независимый ползунок громкости (0–600%)
//! для активной или выбранной вкладки, быстрые пресеты, отключение звука и список
//! остальных вкладок со звуком или изменённой громкостью.
//!
//! Привязывается к кнопке усилителя звука в адресной строке или к значку звука на вкладке,
//! рисуется поверх живой страницы без размытия и задержек.

use std::collections::HashMap;

use glyphon::FontSystem;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::gfx::{Quad, Text};
use crate::i18n::Lang;
use crate::panel::{
    Anchor, BR, El, Font, HIDDEN, ICON_CLEAR, ICON_SETTINGS, LabelCache, Lay, Place, Q, R, Rule,
    SHOW_OMEGA, TL, anim_id, contains, vcut,
};
use crate::sound_booster::{
    NORMAL_MARK_POS, VOLUME_DEFAULT, VOLUME_MAX, VOLUME_PRESETS, clamp_volume, format_volume,
    slider_to_volume, volume_to_slider,
};
use crate::theme::{self, Rgba, mix, with_alpha};

const POPUP_W: f32 = 348.0;
const POPUP_RADIUS: f32 = 12.0;
const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.032];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.07];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.065];
const BOOST_WARN: Rgba = [0.97, 0.68, 0.34, 1.0];
const GOOD_GREEN: Rgba = [0.40, 0.84, 0.58, 1.0];
const ERR_RED: Rgba = [0.96, 0.42, 0.48, 1.0];

const ICON_VOL_HIGH: &str = "\u{E767}";
const ICON_VOL_LOW: &str = "\u{E993}";
const ICON_VOL_MUTE: &str = "\u{E74F}";
const ICON_RESET: &str = "\u{E7A7}";

const OTHER_ROW_H: f32 = 58.0;
const OTHER_LIST_MAX_H: f32 = 196.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SoundHit {
    None,
    Outside,
    Panel,
    Close,
    Slider(u64),
    ToggleMute(u64),
    Reset(u64),
    Preset(u64, u32),
    SelectTab(u64),
    UnmuteSite(u64),
    ResetAll,
    OpenSettings,
}

impl SoundHit {
    pub fn clickable(self) -> bool {
        !matches!(self, SoundHit::None | SoundHit::Outside | SoundHit::Panel)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SoundAction {
    None,
    Close,
    SetVolume(u64, u32),
    ToggleMute(u64),
    ResetTab(u64),
    SelectTab(u64),
    UnmuteSite(u64),
    ResetAll,
    OpenSettings,
}

#[derive(Clone, Debug)]
pub struct SoundTabInfo {
    pub id: u64,
    pub title: String,
    pub volume: u32,
    pub audible: bool,
    pub site_muted: bool,
    pub active: bool,
}

pub struct SoundBoosterCtx {
    pub target_id: u64,
    pub tabs: Vec<SoundTabInfo>,
    pub lang: Lang,
    pub anchor: (f32, f32),
    /// Выравнивать правый край карточки по `anchor.0` (для кнопки справа в адресной строке).
    /// Если `false` — центрировать/привязывать под значком звука конкретной вкладки.
    pub align_right: bool,
    pub win: (f32, f32),
}

pub struct SoundBoosterUi {
    open: bool,
    show: Spring,
    pub hover: SoundHit,
    pub pressed: Option<SoundHit>,
    /// ID вкладки, чей ползунок сейчас перетаскивает пользователь.
    pub dragging: Option<u64>,
    scroll: Anim,
    scroll_max: f32,
    scroll_rect: R,
    track_rects: HashMap<u64, R>,
    labels: LabelCache,
    anims: HashMap<u64, Anim>,
    els: Vec<El<SoundHit>>,
    anchors: Vec<Anchor>,
    busy: bool,
    scale: f32,
    win: (f32, f32),
}

impl SoundBoosterUi {
    pub fn new() -> Self {
        Self {
            open: false,
            show: Spring::new(0.0, SHOW_OMEGA).with_eps(0.003),
            hover: SoundHit::None,
            pressed: None,
            dragging: None,
            scroll: Anim::new(0.0, NORMAL),
            scroll_max: 0.0,
            scroll_rect: [0.0; 4],
            track_rects: HashMap::new(),
            labels: LabelCache::new(),
            anims: HashMap::new(),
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
        self.hover = SoundHit::None;
        self.pressed = None;
        self.dragging = None;
        self.scroll.snap(0.0);
        self.scroll_max = 0.0;
        self.track_rects.clear();
        if self.labels.len() > 256 {
            self.labels.clear();
        }
    }

    pub fn open(&mut self, from_show: Option<f32>) {
        self.open = true;
        self.hover = SoundHit::None;
        self.pressed = None;
        self.dragging = None;
        self.scroll.snap(0.0);
        self.scroll_max = 0.0;
        if let Some(v) = from_show {
            self.show.snap(v);
        }
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.hover = SoundHit::None;
            self.pressed = None;
            self.dragging = None;
        }
    }

    pub fn hover(&self) -> SoundHit {
        self.hover
    }

    pub fn set_hover(&mut self, h: SoundHit) {
        self.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<SoundHit>) {
        self.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<SoundHit> {
        self.pressed.take()
    }

    pub fn hit(&self, p: (f32, f32)) -> SoundHit {
        if !self.open {
            return SoundHit::None;
        }
        self.els
            .iter()
            .rev()
            .find_map(|e| match e {
                El::Hit { r, hit } if contains(*r, p) => Some(*hit),
                _ => None,
            })
            .unwrap_or(SoundHit::None)
    }

    /// Нормализованное значение ползунка (`0.0..=1.0`) по координате X курсора.
    pub fn track_value(&self, tab_id: u64, x: f32) -> Option<f32> {
        let r = self.track_rects.get(&tab_id)?;
        if r[2] <= 1.0 {
            return None;
        }
        Some(((x - r[0]) / r[2]).clamp(0.0, 1.0))
    }

    /// Процент громкости (`0..=600`) для перетаскивания ползунка по координате X курсора.
    pub fn volume_at_x(&self, tab_id: u64, x: f32) -> Option<u32> {
        self.track_value(tab_id, x).map(|t| slider_to_volume(t, true))
    }

    /// Прокрутка списка остальных вкладок колёсиком, если курсор внутри прокручиваемой области.
    pub fn scroll_other_list(&mut self, p: (f32, f32), dy: f32) -> bool {
        if !self.open || self.scroll_max <= 0.5 || !contains(self.scroll_rect, p) {
            return false;
        }
        let next = (self.scroll.target + dy).clamp(0.0, self.scroll_max);
        let changed = (next - self.scroll.target).abs() > 0.1;
        self.scroll.set(next);
        changed
    }

    pub fn apply_hit(&mut self, hit: SoundHit) -> SoundAction {
        match hit {
            SoundHit::Close | SoundHit::Outside => {
                self.close();
                SoundAction::Close
            }
            SoundHit::ToggleMute(id) => SoundAction::ToggleMute(id),
            SoundHit::Reset(id) => SoundAction::ResetTab(id),
            SoundHit::Preset(id, pct) => SoundAction::SetVolume(id, clamp_volume(pct)),
            SoundHit::SelectTab(id) => {
                self.close();
                SoundAction::SelectTab(id)
            }
            SoundHit::UnmuteSite(id) => SoundAction::UnmuteSite(id),
            SoundHit::ResetAll => SoundAction::ResetAll,
            SoundHit::OpenSettings => {
                self.close();
                SoundAction::OpenSettings
            }
            SoundHit::None | SoundHit::Panel | SoundHit::Slider(_) => SoundAction::None,
        }
    }

    fn label_of(&mut self, fs: &mut FontSystem, text: &str, size: f32, font: Font) -> usize {
        self.labels.get_or_insert(fs, text, size, font, self.scale)
    }

    fn label(&mut self, fs: &mut FontSystem, text: &str, size: f32, bold: bool) -> usize {
        self.label_of(fs, text, size, if bold { Font::Bold } else { Font::Normal })
    }

    fn text_w(&self, idx: usize) -> f32 {
        self.labels.get(idx).width() / self.scale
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
        let a = self.anims.entry(id).or_insert_with(|| Anim::new(target, rate));
        a.set(target);
        self.busy |= a.step(dt);
        a.value
    }

    fn hover_anim(&mut self, id: u64, hit: SoundHit, dt: f32) -> f32 {
        let t = if self.hover == hit { 1.0 } else { 0.0 };
        self.anim(id, t, FAST, dt)
    }

    pub fn update(&mut self, fs: &mut FontSystem, scale: f32, dt: f32, ctx: &SoundBoosterCtx) -> bool {
        self.busy = false;
        self.scale = scale;
        self.win = ctx.win;
        self.show.target = if self.open { 1.0 } else { 0.0 };
        self.busy |= self.show.step(dt);
        self.track_rects.clear();
        self.scroll_rect = [0.0; 4];
        if !self.visible() {
            self.els.clear();
            self.anchors.clear();
            return self.busy;
        }

        let target = ctx
            .tabs
            .iter()
            .find(|t| t.id == ctx.target_id)
            .or_else(|| ctx.tabs.iter().find(|t| t.active))
            .or_else(|| ctx.tabs.first());
        let Some(target) = target else {
            self.els.clear();
            self.anchors.clear();
            return self.busy;
        };

        let others: Vec<&SoundTabInfo> = ctx
            .tabs
            .iter()
            .filter(|t| t.id != target.id && (t.audible || t.volume != VOLUME_DEFAULT || t.site_muted))
            .collect();
        let any_modified = ctx.tabs.iter().filter(|t| t.volume != VOLUME_DEFAULT).count() > 1;

        let (ww, wh) = ctx.win;
        let lang = ctx.lang;
        let pw = POPUP_W.min((ww - 24.0).max(280.0));

        let head_h = 60.0;
        let site_mute_h = if target.site_muted { 44.0 } else { 0.0 };
        let main_card_h = 152.0;
        let other_list_content_h = others.len() as f32 * OTHER_ROW_H;
        let other_list_h = if others.is_empty() {
            0.0
        } else {
            other_list_content_h.min(OTHER_LIST_MAX_H)
        };
        let other_sec_h = if others.is_empty() { 0.0 } else { 26.0 + other_list_h + 6.0 };
        let footer_h = 44.0;

        let ph = (head_h + 10.0 + site_mute_h + main_card_h + other_sec_h + footer_h)
            .min((wh - 24.0).max(240.0));

        self.scroll_max = (other_list_content_h - other_list_h).max(0.0);
        if self.scroll.target > self.scroll_max {
            self.scroll.set(self.scroll_max);
        }
        self.busy |= self.scroll.step(dt);
        let scroll_y = self.scroll.value;

        let raw_px = if ctx.align_right {
            ctx.anchor.0 - pw
        } else {
            ctx.anchor.0 - pw * 0.35
        };
        let px = raw_px.clamp(12.0, (ww - pw - 12.0).max(12.0));
        let py = ctx.anchor.1.clamp(12.0, (wh - ph - 12.0).max(12.0));
        let panel: R = [px, py, pw, ph];

        let mut l = Lay { els: Vec::with_capacity(96), an: Vec::with_capacity(96) };
        l.an.push(Anchor { x: px, y: py, rule: Rule::Root }); // TL
        l.an.push(Anchor { x: px + pw, y: py + ph, rule: Rule::Root }); // BR
        let panel_clip = Place::new(panel, TL).far(BR, BR);

        l.hit([0.0, 0.0, ww, wh], SoundHit::Outside);
        l.hit(panel, SoundHit::Panel);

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

        // Корпус карточки
        l.quad(
            Q::new(panel_clip, theme::TOOLBAR_BG, POPUP_RADIUS)
                .border(1.0, with_alpha(theme::TEXT, 0.11)),
        );

        let vol = clamp_volume(target.volume);
        let accent_col = volume_accent_color(vol, target.site_muted);

        // ── Шапка ──
        let badge_r: R = [px + 14.0, py + 14.0, 34.0, 34.0];
        let ba = l.pin(TL, TL, badge_r[0], badge_r[1]);
        let b_br = l.pin(ba, ba, badge_r[0] + badge_r[2], badge_r[1] + badge_r[3]);
        l.quad(
            Q::new(Place::new(badge_r, ba).far(b_br, b_br), with_alpha(accent_col, 0.16), 9.0)
                .border(1.0, with_alpha(accent_col, 0.36)),
        );
        let head_ic = self.label_of(fs, volume_icon_glyph(vol, target.site_muted), 15.0, Font::Icon);
        l.text(head_ic, ba, (badge_r[0] + 17.0, badge_r[1] + 17.0), 0.5, panel_clip, accent_col);

        let close_r: R = [px + pw - 36.0, py + 14.0, 24.0, 24.0];
        let ca = l.pin(BR, TL, close_r[0], close_r[1]);
        let c_hv = self.hover_anim(anim_id(1, 0, 0), SoundHit::Close, dt);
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
        l.hit(close_r, SoundHit::Close);

        let text_x = px + 58.0;
        let head_max_w = (close_r[0] - 8.0 - text_x).max(60.0);
        let title_lab = self.fit_label(
            fs,
            lang.pick("Усилитель звука", "Sound booster"),
            14.5,
            true,
            head_max_w,
        );
        l.text(title_lab, TL, (text_x, py + 23.0), 0.0, panel_clip, theme::TEXT);

        let status_prefix = if target.site_muted {
            lang.pick("Сайт заглушён · ", "Site muted · ")
        } else if vol == 0 {
            lang.pick("Без звука · ", "Muted · ")
        } else if target.audible {
            lang.pick("Играет · ", "Playing · ")
        } else {
            ""
        };
        let sub_text = if target.title.trim().is_empty() {
            lang.pick("Текущая вкладка", "Current tab").to_string()
        } else {
            format!("{status_prefix}{}", target.title.trim())
        };
        let sub_col = if target.site_muted {
            ERR_RED
        } else if target.audible && vol > 0 {
            GOOD_GREEN
        } else {
            theme::TEXT_DIM
        };
        let sub_lab = self.fit_label(fs, &sub_text, 11.5, false, head_max_w);
        l.text(sub_lab, TL, (text_x, py + 41.0), 0.0, panel_clip, sub_col);

        let div1_a = l.pin(TL, TL, px + 12.0, py + head_h);
        let div1_b = l.pin(BR, div1_a, px + pw - 12.0, py + head_h + 1.0);
        l.quad(Q::new(
            Place::new([px + 12.0, py + head_h, pw - 24.0, 1.0], div1_a).far(div1_b, div1_b),
            DIVIDER,
            0.0,
        ));

        let mut cur_y = py + head_h + 10.0;

        // ── Предупреждение, если сайт заглушён в разрешениях ──
        if target.site_muted {
            let warn_r: R = [px + 14.0, cur_y, pw - 28.0, 34.0];
            let wa = l.pin(TL, TL, warn_r[0], warn_r[1]);
            let wb = l.pin(BR, wa, warn_r[0] + warn_r[2], warn_r[1] + warn_r[3]);
            l.quad(
                Q::new(Place::new(warn_r, wa).far(wb, wb), with_alpha(ERR_RED, 0.14), 8.0)
                    .border(1.0, with_alpha(ERR_RED, 0.36)),
            );

            let unmute_lab = self.label(fs, lang.pick("Включить", "Unmute"), 11.5, true);
            let unmute_w = (self.text_w(unmute_lab) + 18.0).clamp(62.0, 108.0);
            let unmute_r: R = [warn_r[0] + warn_r[2] - unmute_w - 5.0, warn_r[1] + 5.0, unmute_w, 24.0];
            let ua = l.pin(wb, wa, unmute_r[0], unmute_r[1]);
            let u_hv = self.hover_anim(anim_id(1, 2, target.id), SoundHit::UnmuteSite(target.id), dt);
            l.quad(
                Q::new(
                    Place::new(unmute_r, ua),
                    mix(with_alpha(ERR_RED, 0.28), with_alpha(ERR_RED, 0.45), u_hv),
                    6.0,
                ),
            );
            l.text(
                unmute_lab,
                ua,
                (unmute_r[0] + unmute_r[2] * 0.5, unmute_r[1] + unmute_r[3] * 0.5),
                0.5,
                panel_clip,
                theme::TEXT,
            );
            l.hit(unmute_r, SoundHit::UnmuteSite(target.id));

            let msg_max_w = (unmute_r[0] - 8.0 - (warn_r[0] + 10.0)).max(60.0);
            let msg_lab = self.fit_label(
                fs,
                lang.pick("Звук сайта отключён", "Site sound is muted"),
                11.5,
                false,
                msg_max_w,
            );
            l.text(msg_lab, wa, (warn_r[0] + 10.0, warn_r[1] + 17.0), 0.0, panel_clip, [1.0, 0.80, 0.82, 1.0]);

            cur_y += site_mute_h;
        }

        // ── Основная карточка ползунка громкости ──
        let card_r: R = [px + 14.0, cur_y, pw - 28.0, main_card_h - 8.0];
        let card_a = l.pin(TL, TL, card_r[0], card_r[1]);
        let card_b = l.pin(BR, card_a, card_r[0] + card_r[2], card_r[1] + card_r[3]);
        l.quad(Q::new(Place::new(card_r, card_a).far(card_b, card_b), CARD_BG, 10.0).border(1.0, CARD_BORDER));

        // Верхняя строка: кнопка мута, крупный процент, кнопка сброса к 100%
        let mute_r: R = [card_r[0] + 12.0, card_r[1] + 12.0, 32.0, 32.0];
        let ma = l.pin(card_a, card_a, mute_r[0], mute_r[1]);
        let m_hv = self.hover_anim(anim_id(2, 1, target.id), SoundHit::ToggleMute(target.id), dt);
        let mute_bg = if vol == 0 {
            mix(with_alpha(ERR_RED, 0.20), with_alpha(ERR_RED, 0.34), m_hv)
        } else {
            mix([1.0, 1.0, 1.0, 0.05], [1.0, 1.0, 1.0, 0.12], m_hv)
        };
        l.quad(
            Q::new(Place::new(mute_r, ma), mute_bg, 8.0)
                .border(1.0, if vol == 0 { with_alpha(ERR_RED, 0.42) } else { CARD_BORDER }),
        );
        let mute_ic = self.label_of(fs, volume_icon_glyph(vol, false), 14.0, Font::Icon);
        l.text(
            mute_ic,
            ma,
            (mute_r[0] + 16.0, mute_r[1] + 16.0),
            0.5,
            panel_clip,
            if vol == 0 { ERR_RED } else { mix(theme::TEXT_DIM, theme::TEXT, m_hv) },
        );
        l.hit(mute_r, SoundHit::ToggleMute(target.id));

        // Крупный процент громкости
        let pct_str = format_volume(vol);
        let pct_lab = self.label(fs, &pct_str, 21.0, true);
        let pct_col = if vol == 0 {
            theme::TEXT_DIM
        } else if vol > 300 {
            BOOST_WARN
        } else if vol > VOLUME_DEFAULT {
            theme::ACCENT
        } else {
            theme::TEXT
        };
        l.text(pct_lab, card_a, (mute_r[0] + 44.0, mute_r[1] + 15.0), 0.0, panel_clip, pct_col);

        let tag_str = if vol == 0 {
            lang.pick("Тишина", "Silent")
        } else if vol == VOLUME_DEFAULT {
            lang.pick("Обычная", "Normal")
        } else if vol < VOLUME_DEFAULT {
            lang.pick("Тише", "Reduced")
        } else {
            lang.pick("Усиление", "Boosted")
        };
        let pct_w = self.text_w(pct_lab);
        let reset_lab = self.label(fs, lang.pick("Сброс", "Reset"), 11.5, false);
        let reset_w = (self.text_w(reset_lab) + 30.0).clamp(66.0, 96.0);
        let reset_r: R = [card_r[0] + card_r[2] - reset_w - 12.0, card_r[1] + 15.0, reset_w, 26.0];
        let tag_x = mute_r[0] + 44.0 + pct_w + 8.0;
        let tag_max = (reset_r[0] - 8.0 - tag_x).max(0.0);
        if tag_max > 28.0 {
            let tag_lab = self.fit_label(fs, tag_str, 11.0, false, tag_max);
            l.text(tag_lab, card_a, (tag_x, mute_r[1] + 17.0), 0.0, panel_clip, theme::TEXT_FAINT);
        }

        // Кнопка «Сброс» (активна, когда громкость != 100%)
        let ra = l.pin(card_b, card_a, reset_r[0], reset_r[1]);
        let can_reset = vol != VOLUME_DEFAULT;
        let r_hv = if can_reset {
            self.hover_anim(anim_id(2, 2, target.id), SoundHit::Reset(target.id), dt)
        } else {
            0.0
        };
        l.quad(
            Q::new(
                Place::new(reset_r, ra),
                if can_reset {
                    mix([1.0, 1.0, 1.0, 0.055], with_alpha(theme::ACCENT_DIM, 0.55), r_hv)
                } else {
                    [1.0, 1.0, 1.0, 0.025]
                },
                7.0,
            )
            .border(
                1.0,
                if can_reset {
                    mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.55), r_hv)
                } else {
                    [1.0, 1.0, 1.0, 0.035]
                },
            ),
        );
        let reset_ic = self.label_of(fs, ICON_RESET, 11.0, Font::Icon);
        let r_col = if can_reset {
            mix(theme::TEXT_DIM, theme::TEXT, r_hv)
        } else {
            theme::TEXT_FAINT
        };
        l.text(reset_ic, ra, (reset_r[0] + 14.0, reset_r[1] + 13.0), 0.5, panel_clip, r_col);
        l.text(reset_lab, ra, (reset_r[0] + 24.0, reset_r[1] + 13.0), 0.0, panel_clip, r_col);
        if can_reset {
            l.hit(reset_r, SoundHit::Reset(target.id));
        }

        // ── Ползунок громкости (0%–600%, с отметкой 100%) ──
        let track_x = card_r[0] + 14.0;
        let track_w = (card_r[2] - 28.0).max(80.0);
        let track_y = card_r[1] + 64.0;
        let track_h = 6.0;
        let track_r: R = [track_x, track_y, track_w, track_h];
        let hit_r: R = [track_x - 6.0, track_y - 12.0, track_w + 12.0, track_h + 24.0];
        self.track_rects.insert(target.id, track_r);

        let ta = l.pin(card_a, card_a, track_x, track_y);
        let tb = l.pin(card_b, ta, track_x + track_w, track_y + track_h);
        let s_hv = self.hover_anim(
            anim_id(3, 0, target.id),
            SoundHit::Slider(target.id),
            dt,
        );
        let active_drag = self.dragging == Some(target.id);
        let k_glow = if active_drag { 1.0 } else { s_hv };

        // Фон дорожки
        l.quad(Q::new(
            Place::new(track_r, ta).far(tb, tb),
            [1.0, 1.0, 1.0, 0.11],
            track_h * 0.5,
        ));

        // Метка 100% на дорожке
        let mark_x = track_x + track_w * NORMAL_MARK_POS;
        let ma_tick = l.pin(ta, ta, mark_x - 0.75, track_y - 3.0);
        l.quad(Q::new(
            Place::new([mark_x - 0.75, track_y - 3.0, 1.5, track_h + 6.0], ma_tick),
            with_alpha(theme::TEXT, 0.32),
            0.75,
        ));

        // Заполненная часть дорожки
        let norm = volume_to_slider(vol);
        let fill_w = (track_w * norm).max(0.0);
        if fill_w > 0.5 {
            let fa = l.pin(ta, ta, track_x + fill_w, track_y + track_h);
            l.quad(Q::new(
                Place::new([track_x, track_y, fill_w, track_h], ta).far(fa, tb),
                accent_col,
                track_h * 0.5,
            ));
        }

        // Бегунок
        let knob_cx = track_x + fill_w;
        let knob_cy = track_y + track_h * 0.5;
        let knob_r = 7.5 + k_glow * 1.3;
        if k_glow > 0.01 {
            let gr = knob_r + 4.0;
            let ga = l.pin(ta, ta, knob_cx - gr, knob_cy - gr);
            l.quad(Q::new(
                Place::new([knob_cx - gr, knob_cy - gr, gr * 2.0, gr * 2.0], ga),
                with_alpha(accent_col, 0.24 * k_glow),
                gr,
            ));
        }
        let ka = l.pin(ta, ta, knob_cx - knob_r, knob_cy - knob_r);
        l.quad(
            Q::new(
                Place::new([knob_cx - knob_r, knob_cy - knob_r, knob_r * 2.0, knob_r * 2.0], ka),
                mix(theme::TEXT, [1.0; 4], k_glow),
                knob_r,
            )
            .border(2.0, accent_col),
        );
        l.hit(hit_r, SoundHit::Slider(target.id));

        // Подписи шкалы (0%, 100%, 600%)
        let scale_y = track_y + 18.0;
        let l0 = self.label(fs, "0%", 10.0, false);
        let l100 = self.label(fs, "100%", 10.0, vol == VOLUME_DEFAULT);
        let l600 = self.label(fs, "600%", 10.0, vol == VOLUME_MAX);
        l.text(l0, card_a, (track_x, scale_y), 0.0, panel_clip, theme::TEXT_FAINT);
        l.text(
            l100,
            card_a,
            (mark_x, scale_y),
            0.5,
            panel_clip,
            if vol == VOLUME_DEFAULT { theme::TEXT_DIM } else { theme::TEXT_FAINT },
        );
        l.text(l600, card_b, (track_x + track_w, scale_y), 1.0, panel_clip, theme::TEXT_FAINT);

        // ── Быстрые пресеты громкости ──
        let preset_y = card_r[1] + 104.0;
        let preset_h = 28.0;
        let gap = 5.0;
        let n_presets = VOLUME_PRESETS.len() as f32;
        let pill_w = ((card_r[2] - 24.0 - gap * (n_presets - 1.0)) / n_presets).max(32.0);
        for (idx, &pct) in VOLUME_PRESETS.iter().enumerate() {
            let rx = card_r[0] + 12.0 + idx as f32 * (pill_w + gap);
            let pr: R = [rx, preset_y, pill_w, preset_h];
            let pa = l.pin(card_a, card_a, pr[0], pr[1]);
            let hit = SoundHit::Preset(target.id, pct);
            let p_hv = self.hover_anim(anim_id(4, idx as u64, target.id), hit, dt);
            let selected = vol == pct;
            let p_accent = if pct > 300 { BOOST_WARN } else { theme::ACCENT };
            let bg_c = if selected {
                with_alpha(p_accent, 0.24)
            } else {
                mix([1.0, 1.0, 1.0, 0.04], [1.0, 1.0, 1.0, 0.10], p_hv)
            };
            let bd_c = if selected {
                with_alpha(p_accent, 0.70)
            } else {
                mix(CARD_BORDER, with_alpha(theme::TEXT, 0.18), p_hv)
            };
            l.quad(Q::new(Place::new(pr, pa), bg_c, 7.0).border(1.0, bd_c));
            let plab = self.label(fs, &format_volume(pct), 11.0, selected);
            l.text(
                plab,
                pa,
                (pr[0] + pr[2] * 0.5, pr[1] + pr[3] * 0.5),
                0.5,
                panel_clip,
                if selected { theme::TEXT } else { mix(theme::TEXT_DIM, theme::TEXT, p_hv) },
            );
            l.hit(pr, hit);
        }

        cur_y += main_card_h;

        // ── Остальные вкладки со звуком или изменённой громкостью ──
        if !others.is_empty() {
            let sec_lab = self.label(
                fs,
                lang.pick("Другие вкладки", "Other tabs"),
                11.5,
                true,
            );
            l.text(sec_lab, TL, (px + 16.0, cur_y + 10.0), 0.0, panel_clip, theme::TEXT_DIM);

            let list_top = cur_y + 24.0;
            let list_r: R = [px + 14.0, list_top, pw - 28.0, other_list_h];
            self.scroll_rect = list_r;
            let list_a = l.pin(TL, TL, list_r[0], list_r[1]);
            let list_b = l.pin(BR, list_a, list_r[0] + list_r[2], list_r[1] + list_r[3]);
            let list_clip = Place::new(list_r, list_a).far(list_b, list_b);

            for (idx, ot) in others.iter().enumerate() {
                let row_y = list_top + idx as f32 * OTHER_ROW_H - scroll_y;
                if row_y + OTHER_ROW_H < list_top - 4.0 || row_y > list_top + other_list_h + 4.0 {
                    continue;
                }
                let rr: R = [list_r[0], row_y, list_r[2], OTHER_ROW_H - 6.0];
                let ra = l.pin(list_a, list_a, rr[0], rr[1]);
                let rb = l.pin(list_b, ra, rr[0] + rr[2], rr[1] + rr[3]);
                l.quad(Q::new(Place::new(rr, ra).far(rb, rb), CARD_BG, 8.0).border(1.0, CARD_BORDER));

                let ovol = clamp_volume(ot.volume);
                let ocol = volume_accent_color(ovol, ot.site_muted);

                // Верхняя мини-строка: кликабельное название вкладки + процент
                let title_hit_r = vcut([rr[0] + 6.0, rr[1] + 4.0, rr[2] - 62.0, 20.0], list_top, list_top + other_list_h);
                let t_hv = self.hover_anim(anim_id(5, 0, ot.id), SoundHit::SelectTab(ot.id), dt);
                let mut tx = rr[0] + 10.0;
                if ot.audible && ovol > 0 && !ot.site_muted {
                    let da = l.pin(ra, ra, tx, rr[1] + 11.5);
                    l.quad(Q::new(Place::new([tx, rr[1] + 11.5, 5.0, 5.0], da), GOOD_GREEN, 2.5));
                    tx += 10.0;
                }
                let title_max_w = (rr[0] + rr[2] - 60.0 - tx).max(40.0);
                let ot_title = if ot.title.trim().is_empty() {
                    lang.pick("Вкладка", "Tab")
                } else {
                    ot.title.trim()
                };
                let ot_lab = self.fit_label(fs, ot_title, 11.5, false, title_max_w);
                l.text(
                    ot_lab,
                    ra,
                    (tx, rr[1] + 14.0),
                    0.0,
                    list_clip,
                    mix(theme::TEXT_DIM, theme::TEXT, 0.4 + t_hv * 0.6),
                );
                if title_hit_r[3] > 2.0 {
                    l.hit(title_hit_r, SoundHit::SelectTab(ot.id));
                }

                let opct = self.label(fs, &format_volume(ovol), 11.5, ovol != VOLUME_DEFAULT);
                l.text(
                    opct,
                    rb,
                    (rr[0] + rr[2] - 10.0, rr[1] + 14.0),
                    1.0,
                    list_clip,
                    if ovol > VOLUME_DEFAULT { ocol } else { theme::TEXT_DIM },
                );

                // Нижняя мини-строка: кнопка мута + мини-ползунок
                let om_r: R = [rr[0] + 8.0, rr[1] + 27.0, 20.0, 20.0];
                let om_hit = vcut(om_r, list_top, list_top + other_list_h);
                let om_a = l.pin(ra, ra, om_r[0], om_r[1]);
                let om_hv = self.hover_anim(anim_id(5, 1, ot.id), SoundHit::ToggleMute(ot.id), dt);
                if om_hv > 0.01 {
                    l.quad(Q::new(Place::new(om_r, om_a), with_alpha(theme::HOVER, om_hv * 1.3), 5.0));
                }
                let om_ic = self.label_of(fs, volume_icon_glyph(ovol, ot.site_muted), 11.5, Font::Icon);
                l.text(
                    om_ic,
                    om_a,
                    (om_r[0] + 10.0, om_r[1] + 10.0),
                    0.5,
                    list_clip,
                    if ovol == 0 || ot.site_muted { ERR_RED } else { mix(theme::TEXT_DIM, theme::TEXT, om_hv) },
                );
                if om_hit[3] > 2.0 {
                    l.hit(om_hit, SoundHit::ToggleMute(ot.id));
                }

                let otr_x = rr[0] + 34.0;
                let otr_w = (rr[2] - 46.0).max(50.0);
                let otr_y = rr[1] + 35.0;
                let otr_h = 4.0;
                let otr: R = [otr_x, otr_y, otr_w, otr_h];
                self.track_rects.insert(ot.id, otr);
                let ota = l.pin(ra, ra, otr_x, otr_y);
                let otb = l.pin(rb, ota, otr_x + otr_w, otr_y + otr_h);
                l.quad(Q::new(Place::new(otr, ota).far(otb, otb), [1.0, 1.0, 1.0, 0.11], 2.0));

                let omark = otr_x + otr_w * NORMAL_MARK_POS;
                let oma = l.pin(ota, ota, omark - 0.5, otr_y - 2.0);
                l.quad(Q::new(Place::new([omark - 0.5, otr_y - 2.0, 1.0, otr_h + 4.0], oma), with_alpha(theme::TEXT, 0.28), 0.5));

                let ofill = (otr_w * volume_to_slider(ovol)).max(0.0);
                if ofill > 0.5 {
                    let ofa = l.pin(ota, ota, otr_x + ofill, otr_y + otr_h);
                    l.quad(Q::new(Place::new([otr_x, otr_y, ofill, otr_h], ota).far(ofa, otb), ocol, 2.0));
                }
                let ok_r = if self.dragging == Some(ot.id) || self.hover == SoundHit::Slider(ot.id) {
                    6.5
                } else {
                    5.5
                };
                let oka = l.pin(ota, ota, otr_x + ofill - ok_r, otr_y + otr_h * 0.5 - ok_r);
                l.quad(
                    Q::new(
                        Place::new([otr_x + ofill - ok_r, otr_y + otr_h * 0.5 - ok_r, ok_r * 2.0, ok_r * 2.0], oka),
                        theme::TEXT,
                        ok_r,
                    )
                    .border(1.5, ocol),
                );
                let ohit = vcut([otr_x - 4.0, otr_y - 9.0, otr_w + 8.0, otr_h + 18.0], list_top, list_top + other_list_h);
                if ohit[3] > 2.0 {
                    l.hit(ohit, SoundHit::Slider(ot.id));
                }
            }
        }

        // ── Подвал: Настройки звука и (если нужно) «Сбросить все» ──
        let foot_y = py + ph - footer_h;
        let div2_a = l.pin(TL, BR, px + 12.0, foot_y);
        let div2_b = l.pin(BR, div2_a, px + pw - 12.0, foot_y + 1.0);
        l.quad(Q::new(
            Place::new([px + 12.0, foot_y, pw - 24.0, 1.0], div2_a).far(div2_b, div2_b),
            DIVIDER,
            0.0,
        ));

        let set_lab = self.label(fs, lang.pick("Настройки звука", "Sound settings"), 12.0, false);
        let set_w = (self.text_w(set_lab) + 32.0).clamp(110.0, pw - 120.0);
        let set_r: R = [px + 12.0, foot_y + 8.0, set_w, 28.0];
        let sa = l.pin(TL, BR, set_r[0], set_r[1]);
        let s_hv = self.hover_anim(anim_id(6, 0, 0), SoundHit::OpenSettings, dt);
        if s_hv > 0.001 {
            l.quad(Q::new(Place::new(set_r, sa), with_alpha(theme::HOVER, s_hv * 1.4), 7.0));
        }
        let set_ic = self.label_of(fs, ICON_SETTINGS, 12.0, Font::Icon);
        let s_col = mix(theme::TEXT_DIM, theme::TEXT, s_hv);
        l.text(set_ic, sa, (set_r[0] + 14.0, set_r[1] + 14.0), 0.5, panel_clip, s_col);
        l.text(set_lab, sa, (set_r[0] + 26.0, set_r[1] + 14.0), 0.0, panel_clip, s_col);
        l.hit(set_r, SoundHit::OpenSettings);

        if any_modified {
            let ra_lab = self.label(fs, lang.pick("Сбросить все", "Reset all"), 11.5, false);
            let ra_w = (self.text_w(ra_lab) + 18.0).clamp(72.0, 118.0);
            let ra_r: R = [px + pw - ra_w - 12.0, foot_y + 8.0, ra_w, 28.0];
            let raa = l.pin(BR, BR, ra_r[0], ra_r[1]);
            let ra_hv = self.hover_anim(anim_id(6, 1, 0), SoundHit::ResetAll, dt);
            if ra_hv > 0.001 {
                l.quad(Q::new(Place::new(ra_r, raa), with_alpha(theme::HOVER, ra_hv * 1.4), 7.0));
            }
            l.text(
                ra_lab,
                raa,
                (ra_r[0] + ra_r[2] * 0.5, ra_r[1] + 14.0),
                0.5,
                panel_clip,
                mix(theme::TEXT_DIM, theme::ACCENT, ra_hv),
            );
            l.hit(ra_r, SoundHit::ResetAll);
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
                    bg.push(quad);
                }
                El::Text { label, at, p, ax, clip, c } => {
                    let l = self.labels.get(*label);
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

pub fn volume_icon_glyph(vol: u32, site_muted: bool) -> &'static str {
    if site_muted || vol == 0 {
        ICON_VOL_MUTE
    } else if vol <= 50 {
        ICON_VOL_LOW
    } else {
        ICON_VOL_HIGH
    }
}

pub fn volume_accent_color(vol: u32, site_muted: bool) -> Rgba {
    if site_muted || vol == 0 {
        ERR_RED
    } else if vol > 300 {
        BOOST_WARN
    } else {
        theme::ACCENT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx;

    #[test]
    fn sound_booster_popover_renders_all_controls_without_clipping() {
        let mut fs = gfx::make_font_system();
        let mut ui = SoundBoosterUi::new();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            ui.snap_closed();
            ui.open(Some(1.0));
            let ctx = SoundBoosterCtx {
                target_id: 1,
                tabs: vec![
                    SoundTabInfo {
                        id: 1,
                        title: "YouTube — Lo-Fi Hip Hop Radio".into(),
                        volume: 240,
                        audible: true,
                        site_muted: true,
                        active: true,
                    },
                    SoundTabInfo {
                        id: 2,
                        title: "Twitch — Stream".into(),
                        volume: 60,
                        audible: true,
                        site_muted: false,
                        active: false,
                    },
                ],
                lang,
                anchor: (1200.0, 86.0),
                align_right: true,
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
                    "text clipped in SoundBoosterUi ({lang:?}): {:?} right={} > clip={}",
                    t.label.text(),
                    t.x + t.label.width(),
                    t.clip[2]
                );
            }

            let mut hits = Vec::new();
            for y in (80..520).step_by(6) {
                for x in (820..1220).step_by(6) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            assert!(hits.contains(&SoundHit::Slider(1)), "main slider missing ({lang:?})");
            assert!(hits.contains(&SoundHit::ToggleMute(1)), "mute button missing ({lang:?})");
            assert!(hits.contains(&SoundHit::Reset(1)), "reset button missing ({lang:?})");
            assert!(hits.contains(&SoundHit::UnmuteSite(1)), "unmute site button missing ({lang:?})");
            assert!(hits.contains(&SoundHit::Slider(2)), "other tab slider missing ({lang:?})");
            assert!(hits.contains(&SoundHit::SelectTab(2)), "other tab select missing ({lang:?})");
            assert!(hits.contains(&SoundHit::ResetAll), "reset all missing ({lang:?})");
            assert!(hits.contains(&SoundHit::OpenSettings), "open settings missing ({lang:?})");
            for &preset in &VOLUME_PRESETS {
                assert!(
                    hits.contains(&SoundHit::Preset(1, preset)),
                    "preset {preset}% missing ({lang:?})"
                );
            }

            // Проверка пересчёта позиции ползунка по X
            let r = ui.track_rects[&1];
            assert_eq!(ui.volume_at_x(1, r[0]), Some(0));
            assert_eq!(ui.volume_at_x(1, r[0] + r[2] * NORMAL_MARK_POS), Some(100));
            assert_eq!(ui.volume_at_x(1, r[0] + r[2]), Some(600));
        }
    }
}
