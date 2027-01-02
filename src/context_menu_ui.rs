//! Всплывающее контекстное меню Violet (для ПКМ внутри страницы и ПКМ по верхним вкладкам).
//!
//! Рисуется на GPU поверх чёткого снимка страницы (без размытия и затемнения экрана),
//! с привязкой к физическим пикселям, плавной пружиной появления, поддержкой
//! пользовательской плотности, скругления, иконок, горячих клавиш, разделителей,
//! подменю 1-го уровня и полной клавиатурной навигации.

use std::collections::HashMap;

use glyphon::FontSystem;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::context_menu::{
    ContextMenuScope, ContextMenuStyle, RuntimeMenuAction, RuntimeMenuEntry,
};
use crate::gfx::{Quad, Text};
use crate::panel::{
    Anchor, BR, El, Font, HIDDEN, LabelCache, Lay, Place, Q, R, Rule, SHOW_OMEGA, TL, anim_id,
    contains, vcut,
};
use crate::sound_booster::{
    NORMAL_MARK_POS, VOLUME_DEFAULT, clamp_volume, format_volume, slider_to_volume,
    volume_accent_color, volume_icon_glyph, volume_to_slider,
};
use crate::theme::{self, Rgba, mix, with_alpha};

const MENU_MIN_W: f32 = 196.0;
const VOLUME_MENU_MIN_W: f32 = 236.0;
const MENU_MAX_W: f32 = 340.0;
const SUBMENU_GAP: f32 = 4.0;
const MARGIN: f32 = 8.0;
const DIVIDER_COLOR: Rgba = [1.0, 1.0, 1.0, 0.08];
const PANEL_BORDER: Rgba = [1.0, 1.0, 1.0, 0.10];
const VOLUME_CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.032];
const VOLUME_CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.07];
const GOOD_GREEN: Rgba = [0.40, 0.84, 0.58, 1.0];
const ICON_CHECK: &str = "\u{E73E}";
const ICON_SUBMENU: &str = "\u{E76C}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ContextMenuHit {
    None,
    Outside,
    Panel,
    Item(usize),
    SubItem(usize, usize),
    /// Кнопка динамика/подпись в объединённой строке звука — выключить или включить звук
    VolumeMute(usize),
    /// Ползунок громкости (0–600%) в объединённой строке звука
    VolumeSlider(usize),
    /// Кнопка процента громкости справа — сброс к 100%
    VolumeReset(usize),
}

impl ContextMenuHit {
    pub fn clickable(self) -> bool {
        matches!(
            self,
            ContextMenuHit::Item(_)
                | ContextMenuHit::SubItem(_, _)
                | ContextMenuHit::VolumeMute(_)
                | ContextMenuHit::VolumeSlider(_)
                | ContextMenuHit::VolumeReset(_)
        )
    }
}

pub struct ContextMenuUi {
    open: bool,
    show: Spring,
    scope: ContextMenuScope,
    /// Идентификатор отложенного запроса WebView2 (если открыто меню страницы)
    page_req_id: Option<u64>,
    style: ContextMenuStyle,
    anchor: (f32, f32),
    entries: Vec<RuntimeMenuEntry>,
    hover: ContextMenuHit,
    pressed: Option<ContextMenuHit>,
    /// Индекс объединённой строки звука, чей ползунок сейчас перетаскивает пользователь
    pub volume_dragging: Option<usize>,
    /// Геометрия дорожки ползунка для каждой строки `Volume` (индекс -> `[x, y, w, h]`)
    volume_tracks: HashMap<usize, R>,
    /// Активный индекс при клавиатурной навигации по основному списку
    kbd_idx: Option<usize>,
    /// Открытое подменю (индекс родительского элемента в `entries`)
    open_submenu: Option<usize>,
    /// Активный индекс при клавиатурной навигации по подменю
    kbd_sub_idx: Option<usize>,
    scroll: Anim,
    scroll_max: f32,
    scroll_rect: R,
    labels: LabelCache,
    anims: HashMap<u64, Anim>,
    els: Vec<El<ContextMenuHit>>,
    anchors: Vec<Anchor>,
    /// Границы всех нарисованных панелей (основная + подменю) в логических px
    content_bounds: R,
    busy: bool,
    scale: f32,
    win: (f32, f32),
}

impl ContextMenuUi {
    pub fn new() -> Self {
        Self {
            open: false,
            show: Spring::new(0.0, SHOW_OMEGA).with_eps(0.003),
            scope: ContextMenuScope::Tab,
            page_req_id: None,
            style: ContextMenuStyle::default(),
            anchor: (0.0, 0.0),
            entries: Vec::new(),
            hover: ContextMenuHit::None,
            pressed: None,
            volume_dragging: None,
            volume_tracks: HashMap::new(),
            kbd_idx: None,
            open_submenu: None,
            kbd_sub_idx: None,
            scroll: Anim::new(0.0, NORMAL),
            scroll_max: 0.0,
            scroll_rect: [0.0; 4],
            labels: LabelCache::new(),
            anims: HashMap::new(),
            els: Vec::new(),
            anchors: Vec::new(),
            content_bounds: [0.0; 4],
            busy: false,
            scale: 1.0,
            win: (0.0, 0.0),
        }
    }

    pub fn open_menu(
        &mut self,
        scope: ContextMenuScope,
        page_req_id: Option<u64>,
        anchor: (f32, f32),
        style: ContextMenuStyle,
        entries: Vec<RuntimeMenuEntry>,
        from_show: Option<f32>,
    ) {
        self.open = true;
        self.scope = scope;
        self.page_req_id = page_req_id;
        self.anchor = anchor;
        self.style = style;
        self.entries = entries;
        self.hover = ContextMenuHit::None;
        self.pressed = None;
        self.volume_dragging = None;
        self.volume_tracks.clear();
        self.kbd_idx = None;
        self.open_submenu = None;
        self.kbd_sub_idx = None;
        self.scroll.snap(0.0);
        self.scroll_max = 0.0;
        self.anims.clear();
        if let Some(v) = from_show {
            self.show.snap(v);
        } else {
            self.show.snap(0.0);
        }
        self.show.target = 1.0;
    }

    pub fn take_page_req_id(&mut self) -> Option<u64> {
        self.page_req_id.take()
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

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.hover = ContextMenuHit::None;
            self.pressed = None;
            self.volume_dragging = None;
            self.kbd_idx = None;
            self.open_submenu = None;
            self.kbd_sub_idx = None;
        }
    }

    pub fn snap_closed(&mut self) {
        self.open = false;
        self.show.snap(0.0);
        self.page_req_id = None;
        self.entries.clear();
        self.anims.clear();
        self.els.clear();
        self.anchors.clear();
        self.hover = ContextMenuHit::None;
        self.pressed = None;
        self.volume_dragging = None;
        self.volume_tracks.clear();
        self.kbd_idx = None;
        self.open_submenu = None;
        self.kbd_sub_idx = None;
        self.scroll.snap(0.0);
        self.scroll_max = 0.0;
        self.scroll_rect = [0.0; 4];
        self.content_bounds = [0.0; 4];
        if self.labels.len() > 256 {
            self.labels.clear();
        }
    }

    pub fn hover(&self) -> ContextMenuHit {
        self.hover
    }

    pub fn set_hover(&mut self, h: ContextMenuHit) {
        if self.hover == h {
            return;
        }
        self.hover = h;
        match h {
            ContextMenuHit::Item(idx) => {
                self.kbd_idx = None;
                self.kbd_sub_idx = None;
                let has_sub = matches!(
                    self.entries.get(idx),
                    Some(RuntimeMenuEntry::Item(it)) if it.enabled && !it.children.is_empty()
                );
                self.open_submenu = if has_sub { Some(idx) } else { None };
            }
            ContextMenuHit::SubItem(parent_idx, _) => {
                self.kbd_sub_idx = None;
                self.open_submenu = Some(parent_idx);
            }
            ContextMenuHit::VolumeMute(_)
            | ContextMenuHit::VolumeSlider(_)
            | ContextMenuHit::VolumeReset(_) => {
                self.kbd_idx = None;
                self.kbd_sub_idx = None;
                self.open_submenu = None;
            }
            ContextMenuHit::Panel => {}
            ContextMenuHit::Outside | ContextMenuHit::None => {}
        }
    }

    pub fn set_pressed(&mut self, h: Option<ContextMenuHit>) {
        self.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<ContextMenuHit> {
        self.pressed.take()
    }

    pub fn hit(&self, p: (f32, f32)) -> ContextMenuHit {
        if !self.open {
            return ContextMenuHit::None;
        }
        self.els
            .iter()
            .rev()
            .find_map(|e| match e {
                El::Hit { r, hit } if contains(*r, p) => Some(*hit),
                _ => None,
            })
            .unwrap_or(ContextMenuHit::None)
    }

    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        if !self.open || self.scroll_max <= 0.5 || !contains(self.scroll_rect, p) {
            return false;
        }
        let t = (self.scroll.target + d).clamp(0.0, self.scroll_max);
        if (t - self.scroll.target).abs() > 1e-4 {
            self.scroll.set(t);
            true
        } else {
            false
        }
    }

    /// Возвращает действие по клику на пункт меню (если пункт активен и не является подменю).
    pub fn action_for_hit(&self, hit: ContextMenuHit) -> Option<RuntimeMenuAction> {
        match hit {
            ContextMenuHit::Item(idx) => match self.entries.get(idx) {
                Some(RuntimeMenuEntry::Item(it)) if it.enabled && it.children.is_empty() => {
                    (!matches!(it.action, RuntimeMenuAction::None)).then(|| it.action.clone())
                }
                _ => None,
            },
            ContextMenuHit::SubItem(pidx, cidx) => match self.entries.get(pidx) {
                Some(RuntimeMenuEntry::Item(parent)) => match parent.children.get(cidx) {
                    Some(RuntimeMenuEntry::Item(it)) if it.enabled => {
                        (!matches!(it.action, RuntimeMenuAction::None)).then(|| it.action.clone())
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// ID вкладки для объединённой строки звука по индексу `idx`.
    pub fn volume_row_tab_id(&self, idx: usize) -> Option<u64> {
        match self.entries.get(idx) {
            Some(RuntimeMenuEntry::Volume(row)) => Some(row.tab_id),
            _ => None,
        }
    }

    /// Возвращает `(tab_id, volume_pct)` по X-координате курсора на ползунке строки `idx`.
    pub fn volume_at_x(&self, idx: usize, x: f32) -> Option<(u64, u32)> {
        let tab_id = self.volume_row_tab_id(idx)?;
        let r = self.volume_tracks.get(&idx)?;
        if r[2] <= 1.0 {
            return None;
        }
        let t = ((x - r[0]) / r[2]).clamp(0.0, 1.0);
        Some((tab_id, slider_to_volume(t, true)))
    }

    /// Живое обновление состояния объединённой строки звука без закрытия меню.
    pub fn update_volume_state(&mut self, tab_id: u64, volume: u32, site_muted: bool) {
        let vol = clamp_volume(volume);
        for e in &mut self.entries {
            if let RuntimeMenuEntry::Volume(row) = e
                && row.tab_id == tab_id
            {
                row.volume = vol;
                row.site_muted = site_muted;
            }
        }
    }

    /// Если в открытом меню наведена или выбрана с клавиатуры строка звука — возвращает `(idx, tab_id, volume)`.
    pub fn active_volume_row(&self) -> Option<(usize, u64, u32)> {
        let idx = self.volume_dragging.or(self.kbd_idx).or_else(|| match self.hover {
            ContextMenuHit::VolumeMute(i)
            | ContextMenuHit::VolumeSlider(i)
            | ContextMenuHit::VolumeReset(i) => Some(i),
            _ => None,
        })?;
        match self.entries.get(idx) {
            Some(RuntimeMenuEntry::Volume(row)) => Some((idx, row.tab_id, row.volume)),
            _ => None,
        }
    }

    /// Если в открытом меню есть строка звука (даже если курсор в другом месте панели) —
    /// возвращает её `(idx, tab_id, volume)` для быстрых клавиш `M`/`0`/`R`.
    pub fn first_volume_row(&self) -> Option<(usize, u64, u32)> {
        self.entries.iter().enumerate().find_map(|(idx, e)| match e {
            RuntimeMenuEntry::Volume(row) => Some((idx, row.tab_id, row.volume)),
            _ => None,
        })
    }

    // ─────────── Клавиатурная навигация ───────────

    fn enabled_indices(entries: &[RuntimeMenuEntry]) -> Vec<usize> {
        entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                RuntimeMenuEntry::Item(it) if it.enabled => Some(i),
                RuntimeMenuEntry::Volume(_) => Some(i),
                _ => None,
            })
            .collect()
    }

    pub fn move_selection(&mut self, delta: i32) -> bool {
        if !self.open {
            return false;
        }
        if let (Some(pidx), Some(cur_sub)) = (self.open_submenu, self.kbd_sub_idx)
            && let Some(RuntimeMenuEntry::Item(parent)) = self.entries.get(pidx)
        {
            let ids = Self::enabled_indices(&parent.children);
            if ids.is_empty() {
                return false;
            }
            let pos = ids.iter().position(|&i| i == cur_sub).unwrap_or(0) as i32;
            let next = ids[(pos + delta).rem_euclid(ids.len() as i32) as usize];
            self.kbd_sub_idx = Some(next);
            self.hover = ContextMenuHit::SubItem(pidx, next);
            return true;
        }

        let ids = Self::enabled_indices(&self.entries);
        if ids.is_empty() {
            return false;
        }
        let cur = self.kbd_idx.or_else(|| match self.hover {
            ContextMenuHit::Item(i)
            | ContextMenuHit::VolumeMute(i)
            | ContextMenuHit::VolumeSlider(i)
            | ContextMenuHit::VolumeReset(i) => Some(i),
            _ => None,
        });
        let next = match cur.and_then(|c| ids.iter().position(|&i| i == c)) {
            Some(pos) => ids[(pos as i32 + delta).rem_euclid(ids.len() as i32) as usize],
            None => {
                if delta >= 0 {
                    ids[0]
                } else {
                    *ids.last().unwrap()
                }
            }
        };
        self.kbd_idx = Some(next);
        self.kbd_sub_idx = None;
        self.open_submenu = None;
        self.hover = match self.entries.get(next) {
            Some(RuntimeMenuEntry::Volume(_)) => ContextMenuHit::VolumeSlider(next),
            _ => ContextMenuHit::Item(next),
        };
        true
    }

    pub fn open_selected_submenu(&mut self) -> bool {
        let Some(idx) = self.kbd_idx.or_else(|| match self.hover {
            ContextMenuHit::Item(i) => Some(i),
            _ => None,
        }) else {
            return false;
        };
        let Some(RuntimeMenuEntry::Item(parent)) = self.entries.get(idx) else {
            return false;
        };
        if !parent.enabled || parent.children.is_empty() {
            return false;
        }
        let ids = Self::enabled_indices(&parent.children);
        let first = ids.first().copied();
        self.open_submenu = Some(idx);
        self.kbd_idx = Some(idx);
        self.kbd_sub_idx = first;
        if let Some(c) = first {
            self.hover = ContextMenuHit::SubItem(idx, c);
        }
        true
    }

    pub fn close_submenu(&mut self) -> bool {
        if let Some(pidx) = self.open_submenu.take() {
            self.kbd_sub_idx = None;
            self.kbd_idx = Some(pidx);
            self.hover = ContextMenuHit::Item(pidx);
            true
        } else {
            false
        }
    }

    pub fn activate_selected(&mut self) -> Option<RuntimeMenuAction> {
        if let (Some(pidx), Some(cidx)) = (self.open_submenu, self.kbd_sub_idx) {
            return self.action_for_hit(ContextMenuHit::SubItem(pidx, cidx));
        }
        let idx = self.kbd_idx.or_else(|| match self.hover {
            ContextMenuHit::Item(i) => Some(i),
            _ => None,
        })?;
        if let Some(RuntimeMenuEntry::Item(it)) = self.entries.get(idx)
            && it.enabled
            && !it.children.is_empty()
        {
            self.open_selected_submenu();
            return None;
        }
        self.action_for_hit(ContextMenuHit::Item(idx))
    }

    // ─────────── Кэш подписей и анимаций ───────────

    fn label_of(&mut self, fs: &mut FontSystem, text: &str, size: f32, font: Font) -> usize {
        self.labels.get_or_insert(fs, text, size, font, self.scale)
    }

    fn text_w(&self, label: usize) -> f32 {
        self.labels.get(label).width() / self.scale
    }

    fn fit_label(&mut self, fs: &mut FontSystem, text: &str, size: f32, max_w: f32) -> usize {
        let lab = self.label_of(fs, text, size, Font::Normal);
        if self.text_w(lab) <= max_w {
            return lab;
        }
        let chars: Vec<char> = text.chars().collect();
        let mut lo = 0usize;
        let mut hi = chars.len();
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let mut s: String = chars[..mid].iter().collect();
            s.push('…');
            let l = self.label_of(fs, &s, size, Font::Normal);
            if self.text_w(l) <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut s: String = chars[..lo].iter().collect();
        s.push('…');
        self.label_of(fs, &s, size, Font::Normal)
    }

    fn anim(&mut self, id: u64, target: f32, rate: f32, dt: f32) -> f32 {
        let a = self.anims.entry(id).or_insert_with(|| Anim::new(target, rate));
        a.set(target);
        self.busy |= a.step(dt);
        a.value
    }

    fn measure_menu(&mut self, fs: &mut FontSystem, entries: &[RuntimeMenuEntry], max_w_limit: f32) -> (f32, f32) {
        let st = self.style;
        let row_h = st.density.row_height();
        let div_h = st.density.divider_height();
        let pad_x = st.density.pad_x();
        let pad_y = st.density.pad_y();
        let font_sz = st.density.font_size();
        let sc_sz = (font_sz - 1.5).max(10.5);

        let any_checked = entries
            .iter()
            .any(|e| matches!(e, RuntimeMenuEntry::Item(it) if it.checked));
        let left_slot = if st.show_icons || any_checked { 24.0 } else { 0.0 };

        let mut max_row_w = MENU_MIN_W;
        let mut total_h = pad_y * 2.0;

        for e in entries {
            match e {
                RuntimeMenuEntry::Separator => total_h += div_h,
                RuntimeMenuEntry::Volume(_) => {
                    total_h += row_h + 22.0;
                    max_row_w = max_row_w.max(VOLUME_MENU_MIN_W);
                }
                RuntimeMenuEntry::Item(it) => {
                    total_h += row_h;
                    let lab = self.label_of(fs, &it.label, font_sz, Font::Normal);
                    let mut rw = pad_x * 2.0 + 8.0 + left_slot + self.text_w(lab);
                    if !it.children.is_empty() {
                        rw += 22.0;
                    } else if st.show_shortcuts && !it.shortcut.is_empty() {
                        let sl = self.label_of(fs, &it.shortcut, sc_sz, Font::Normal);
                        rw += 20.0 + self.text_w(sl);
                    }
                    max_row_w = max_row_w.max(rw);
                }
            }
        }
        let w = max_row_w.clamp(MENU_MIN_W.min(max_w_limit), max_w_limit.min(MENU_MAX_W));
        (w, total_h)
    }

    // ─────────── Раскладка кадра ───────────

    pub fn update(&mut self, fs: &mut FontSystem, scale: f32, dt: f32, win: (f32, f32)) -> bool {
        self.busy = false;
        self.scale = scale;
        self.win = win;
        self.show.target = if self.open { 1.0 } else { 0.0 };
        self.busy |= self.show.step(dt);
        self.volume_tracks.clear();
        if !self.visible() || self.entries.is_empty() {
            self.els.clear();
            self.anchors.clear();
            self.scroll_rect = [0.0; 4];
            self.content_bounds = [0.0; 4];
            return self.busy;
        }

        let (ww, wh) = win;
        let entries_snapshot = self.entries.clone();
        let max_w_limit = (ww - MARGIN * 2.0).max(160.0);
        let (pw, natural_h) = self.measure_menu(fs, &entries_snapshot, max_w_limit);
        let max_h = (wh - MARGIN * 2.0).max(80.0);
        let ph = natural_h.min(max_h);
        self.scroll_max = (natural_h - ph).max(0.0);
        if self.scroll.target > self.scroll_max {
            self.scroll.set(self.scroll_max);
        }
        self.busy |= self.scroll.step(dt);
        let sy = self.scroll.value;

        // Умное позиционирование: открываем вправо-вниз от курсора, при нехватке места переворачиваем
        let mut px = self.anchor.0;
        if px + pw > ww - MARGIN {
            px = (self.anchor.0 - pw).max(MARGIN);
        }
        px = px.clamp(MARGIN, (ww - pw - MARGIN).max(MARGIN));

        let mut py = self.anchor.1;
        if py + ph > wh - MARGIN {
            py = (self.anchor.1 - ph).max(MARGIN);
        }
        py = py.clamp(MARGIN, (wh - ph - MARGIN).max(MARGIN));

        let panel: R = [px, py, pw, ph];
        self.scroll_rect = panel;
        let radius = self.style.corner_radius as f32;

        let mut l = Lay { els: Vec::with_capacity(128), an: Vec::with_capacity(96) };
        l.an.push(Anchor { x: px, y: py, rule: Rule::Root }); // TL
        l.an.push(Anchor { x: px + pw, y: py + ph, rule: Rule::Root }); // BR

        l.hit([0.0, 0.0, ww, wh], ContextMenuHit::Outside);
        l.hit(panel, ContextMenuHit::Panel);

        // Тень и подложка основной панели
        Self::draw_panel_chrome(&mut l, panel, TL, BR, radius);

        let pad_y = self.style.density.pad_y();
        let clip_top = py + pad_y;
        let clip_bot = py + ph - pad_y;
        let c_top = l.pin(TL, TL, px, clip_top);
        let c_bot = l.pin(BR, BR, px + pw, clip_bot);

        let mut submenu_row_y: Option<f32> = None;
        self.draw_entries(
            fs,
            &mut l,
            &entries_snapshot,
            panel,
            TL,
            BR,
            (c_top, c_bot),
            (clip_top, clip_bot),
            sy,
            dt,
            None,
            &mut submenu_row_y,
        );

        let mut min_x = px;
        let mut min_y = py;
        let mut max_x = px + pw;
        let mut max_y = py + ph;

        // Подменю 1-го уровня (если раскрыт пункт с `children`)
        if let (Some(pidx), Some(row_y)) = (self.open_submenu, submenu_row_y)
            && let Some(RuntimeMenuEntry::Item(parent)) = entries_snapshot.get(pidx)
            && !parent.children.is_empty()
        {
            let (sw, snat_h) = self.measure_menu(fs, &parent.children, max_w_limit);
            let sh = snat_h.min(max_h);
            let sx = if px + pw + SUBMENU_GAP + sw <= ww - MARGIN {
                px + pw + SUBMENU_GAP
            } else {
                (px - SUBMENU_GAP - sw).max(MARGIN)
            };
            let sy_sub = (row_y - pad_y).clamp(MARGIN, (wh - sh - MARGIN).max(MARGIN));
            let sub_rect: R = [sx, sy_sub, sw, sh];
            let s_tl = l.an.len();
            l.an.push(Anchor { x: sx, y: sy_sub, rule: Rule::Root });
            let s_br = l.an.len();
            l.an.push(Anchor { x: sx + sw, y: sy_sub + sh, rule: Rule::Root });

            l.hit(sub_rect, ContextMenuHit::Panel);
            Self::draw_panel_chrome(&mut l, sub_rect, s_tl, s_br, radius);

            let sc_top = sy_sub + pad_y;
            let sc_bot = sy_sub + sh - pad_y;
            let s_ct = l.pin(s_tl, s_tl, sx, sc_top);
            let s_cb = l.pin(s_br, s_br, sx + sw, sc_bot);
            let mut dummy = None;
            self.draw_entries(
                fs,
                &mut l,
                &parent.children,
                sub_rect,
                s_tl,
                s_br,
                (s_ct, s_cb),
                (sc_top, sc_bot),
                0.0,
                dt,
                Some(pidx),
                &mut dummy,
            );

            min_x = min_x.min(sx);
            min_y = min_y.min(sy_sub);
            max_x = max_x.max(sx + sw);
            max_y = max_y.max(sy_sub + sh);
        }

        self.content_bounds = [min_x, min_y, max_x - min_x, max_y - min_y];
        self.els = l.els;
        self.anchors = l.an;
        self.busy
    }

    fn draw_panel_chrome(l: &mut Lay<ContextMenuHit>, rect: R, tl: usize, br: usize, radius: f32) {
        let [px, py, pw, ph] = rect;
        for i in 1..=4 {
            let e = 4.0 * i as f32;
            let r: R = [px - e, py - e + 4.0, pw + 2.0 * e, ph + 2.0 * e];
            l.quad(Q::new(
                Place::new(r, tl).far(br, br),
                [0.0, 0.0, 0.0, 0.11 / i as f32],
                radius + e,
            ));
        }
        l.quad(
            Q::new(Place::new(rect, tl).far(br, br), theme::TOOLBAR_BG, radius).border(1.0, PANEL_BORDER),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_entries(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<ContextMenuHit>,
        entries: &[RuntimeMenuEntry],
        panel: R,
        tl: usize,
        br: usize,
        vclip_an: (usize, usize),
        clip_y: (f32, f32),
        scroll_y: f32,
        dt: f32,
        parent_idx: Option<usize>,
        out_submenu_y: &mut Option<f32>,
    ) {
        let st = self.style;
        let [px, py, pw, _] = panel;
        let row_h = st.density.row_height();
        let div_h = st.density.divider_height();
        let pad_x = st.density.pad_x();
        let pad_y = st.density.pad_y();
        let font_sz = st.density.font_size();
        let icon_sz = st.density.icon_size();
        let sc_sz = (font_sz - 1.5).max(10.5);
        let item_radius = (st.corner_radius as f32 - 3.0).clamp(3.0, 8.0);
        let any_checked = entries
            .iter()
            .any(|e| matches!(e, RuntimeMenuEntry::Item(it) if it.checked));
        let left_slot = if st.show_icons || any_checked { 24.0 } else { 0.0 };

        let mut y = py + pad_y - scroll_y;
        let (ct, cb) = clip_y;

        for (idx, entry) in entries.iter().enumerate() {
            match entry {
                RuntimeMenuEntry::Separator => {
                    let mid = y + div_h * 0.5;
                    if mid >= ct - 2.0 && mid <= cb + 2.0 {
                        let da = l.pin(tl, tl, px + pad_x, mid);
                        let d_br = l.pin(br, da, px + pw - pad_x, mid + 1.0);
                        l.quad(
                            Q::new(
                                Place::new([px + pad_x, mid, pw - pad_x * 2.0, 1.0], da).far(d_br, d_br),
                                DIVIDER_COLOR,
                                0.0,
                            )
                            .vclip(Some(vclip_an)),
                        );
                    }
                    y += div_h;
                }
                RuntimeMenuEntry::Volume(row) => {
                    let vh = row_h + 22.0;
                    let ry = y;
                    y += vh;
                    if ry + vh < ct || ry > cb {
                        continue;
                    }
                    let rx = px + 6.0;
                    let rw = (pw - 12.0).max(40.0);
                    let card_r: R = [rx, ry + 2.0, rw, vh - 4.0];
                    let ca = l.pin(tl, tl, card_r[0], card_r[1]);
                    let c_br = l.pin(br, ca, card_r[0] + card_r[2], card_r[1] + card_r[3]);

                    let vol = clamp_volume(row.volume);
                    let muted = row.site_muted || vol == 0;
                    let accent_col = volume_accent_color(vol, row.site_muted);
                    let row_focused = self.volume_dragging == Some(idx)
                        || matches!(
                            self.hover,
                            ContextMenuHit::VolumeMute(i)
                                | ContextMenuHit::VolumeSlider(i)
                                | ContextMenuHit::VolumeReset(i)
                            if i == idx
                        );
                    let f_hv = self.anim(anim_id(3, idx as u64, 0), row_focused as u8 as f32, FAST, dt);

                    l.quad(
                        Q::new(
                            Place::new(card_r, ca).far(c_br, c_br),
                            mix(VOLUME_CARD_BG, [1.0, 1.0, 1.0, 0.055], f_hv),
                            item_radius,
                        )
                        .border(1.0, mix(VOLUME_CARD_BORDER, with_alpha(accent_col, 0.42), f_hv))
                        .vclip(Some(vclip_an)),
                    );

                    // Верхняя часть единого поля: кнопка мута (иконка + подпись) слева и процент справа
                    let top_y = card_r[1] + 4.0;
                    let top_h = 20.0;
                    let top_mid = top_y + top_h * 0.5;

                    let pct_str = format_volume(vol);
                    let pct_lab = self.label_of(fs, &pct_str, (font_sz - 0.5).max(11.0), Font::Bold);
                    let pct_w = self.text_w(pct_lab);
                    let resettable = vol != VOLUME_DEFAULT || row.site_muted;
                    let pct_pill_w = (pct_w + 12.0).max(38.0);
                    let pct_r: R = [card_r[0] + card_r[2] - pct_pill_w - 4.0, top_y, pct_pill_w, top_h];
                    let pct_hv = if resettable {
                        self.anim(
                            anim_id(3, idx as u64, 2),
                            (self.hover == ContextMenuHit::VolumeReset(idx)) as u8 as f32,
                            FAST,
                            dt,
                        )
                    } else {
                        0.0
                    };
                    if pct_hv > 0.001 {
                        let pa = l.pin(c_br, ca, pct_r[0], pct_r[1]);
                        l.quad(
                            Q::new(Place::new(pct_r, pa), with_alpha(theme::HOVER, pct_hv * 1.45), 5.0)
                                .vclip(Some(vclip_an)),
                        );
                    }
                    let pct_col = if muted {
                        theme::TEXT_DIM
                    } else if vol > VOLUME_DEFAULT {
                        accent_col
                    } else {
                        mix(theme::TEXT_DIM, theme::TEXT, 0.55 + f_hv * 0.45)
                    };
                    let pct_clip_a = l.pin(c_br, vclip_an.0, pct_r[0], ct);
                    let pct_clip = Place::new([pct_r[0], ct, pct_r[2] + 1.0, (cb - ct).max(0.0)], pct_clip_a)
                        .far_y(vclip_an.1);
                    l.text(
                        pct_lab,
                        c_br,
                        (pct_r[0] + pct_r[2] * 0.5, top_mid),
                        0.5,
                        pct_clip,
                        pct_col,
                    );
                    if resettable {
                        l.hit(vcut(pct_r, ct, cb), ContextMenuHit::VolumeReset(idx));
                    }

                    // Кнопка выключения/включения звука (иконка динамика + подпись «Звук» / «Без звука»)
                    let mute_x = card_r[0] + 4.0;
                    let mute_max_w = (pct_r[0] - 4.0 - mute_x).max(48.0);
                    let mute_text = if muted { &row.label_muted } else { &row.label_on };
                    let mute_label_max = (mute_max_w - 28.0).max(20.0);
                    let mute_lab = self.fit_label(fs, mute_text, (font_sz - 0.5).max(11.0), mute_label_max);
                    let mute_w = (26.0 + self.text_w(mute_lab) + 8.0).min(mute_max_w);
                    let mute_r: R = [mute_x, top_y, mute_w, top_h];
                    let ma = l.pin(ca, ca, mute_r[0], mute_r[1]);
                    let m_hv = self.anim(
                        anim_id(3, idx as u64, 1),
                        (self.hover == ContextMenuHit::VolumeMute(idx)) as u8 as f32,
                        FAST,
                        dt,
                    );
                    if m_hv > 0.001 || muted {
                        let bg_c = if muted {
                            mix(with_alpha(accent_col, 0.14), with_alpha(accent_col, 0.28), m_hv)
                        } else {
                            with_alpha(theme::HOVER, m_hv * 1.45)
                        };
                        l.quad(Q::new(Place::new(mute_r, ma), bg_c, 5.0).vclip(Some(vclip_an)));
                    }
                    let ic = self.label_of(fs, volume_icon_glyph(vol, row.site_muted), (icon_sz - 0.5).max(11.5), Font::Icon);
                    let ic_col = if muted {
                        accent_col
                    } else if row.audible {
                        mix(GOOD_GREEN, theme::TEXT, m_hv * 0.35)
                    } else if vol > VOLUME_DEFAULT {
                        accent_col
                    } else {
                        mix(theme::TEXT_DIM, theme::TEXT, m_hv)
                    };
                    let ic_clip = Place::new([mute_x, ct, 24.0, (cb - ct).max(0.0)], ma).far_y(vclip_an.1);
                    l.text(ic, ma, (mute_x + 12.0, top_mid), 0.5, ic_clip, ic_col);

                    let ml_x = mute_x + 23.0;
                    let ml_clip_a = l.pin(ma, vclip_an.0, ml_x, ct);
                    let ml_clip = Place::new([ml_x, ct, (mute_x + mute_w - ml_x).max(4.0), (cb - ct).max(0.0)], ml_clip_a)
                        .far_y(vclip_an.1);
                    l.text(
                        mute_lab,
                        ma,
                        (ml_x, top_mid),
                        0.0,
                        ml_clip,
                        if muted {
                            mix(accent_col, theme::TEXT, 0.35 + m_hv * 0.45)
                        } else {
                            mix(theme::TEXT, [1.0; 4], m_hv * 0.2)
                        },
                    );
                    l.hit(vcut(mute_r, ct, cb), ContextMenuHit::VolumeMute(idx));

                    // Нижняя часть единого поля: ползунок громкости (0%–600%, метка 100%)
                    let track_x = card_r[0] + 10.0;
                    let track_w = (card_r[2] - 20.0).max(60.0);
                    let track_h = 5.0;
                    let track_y = card_r[1] + card_r[3] - 12.5;
                    let track_r: R = [track_x, track_y, track_w, track_h];
                    self.volume_tracks.insert(idx, track_r);

                    let ta = l.pin(ca, ca, track_x, track_y);
                    let tb = l.pin(c_br, ta, track_x + track_w, track_y + track_h);
                    let s_active = self.volume_dragging == Some(idx) || self.hover == ContextMenuHit::VolumeSlider(idx);
                    let s_hv = self.anim(anim_id(3, idx as u64, 3), s_active as u8 as f32, FAST, dt);

                    l.quad(
                        Q::new(Place::new(track_r, ta).far(tb, tb), [1.0, 1.0, 1.0, 0.12], track_h * 0.5)
                            .vclip(Some(vclip_an)),
                    );

                    // Вертикальная отметка 100% на дорожке
                    let mark_x = track_x + track_w * NORMAL_MARK_POS;
                    let mta = l.pin(ta, ta, mark_x - 0.75, track_y - 2.5);
                    l.quad(
                        Q::new(
                            Place::new([mark_x - 0.75, track_y - 2.5, 1.5, track_h + 5.0], mta),
                            with_alpha(theme::TEXT, 0.34),
                            0.75,
                        )
                        .vclip(Some(vclip_an)),
                    );

                    let fill_w = (track_w * volume_to_slider(vol)).max(0.0);
                    if fill_w > 0.5 {
                        let fa = l.pin(ta, ta, track_x + fill_w, track_y + track_h);
                        l.quad(
                            Q::new(
                                Place::new([track_x, track_y, fill_w, track_h], ta).far(fa, tb),
                                accent_col,
                                track_h * 0.5,
                            )
                            .vclip(Some(vclip_an)),
                        );
                    }

                    let knob_cx = track_x + fill_w;
                    let knob_cy = track_y + track_h * 0.5;
                    let knob_r = 6.0 + s_hv * 1.2;
                    if s_hv > 0.01 {
                        let gr = knob_r + 3.0;
                        let ga = l.pin(ta, ta, knob_cx - gr, knob_cy - gr);
                        l.quad(
                            Q::new(
                                Place::new([knob_cx - gr, knob_cy - gr, gr * 2.0, gr * 2.0], ga),
                                with_alpha(accent_col, 0.24 * s_hv),
                                gr,
                            )
                            .vclip(Some(vclip_an)),
                        );
                    }
                    let ka = l.pin(ta, ta, knob_cx - knob_r, knob_cy - knob_r);
                    l.quad(
                        Q::new(
                            Place::new([knob_cx - knob_r, knob_cy - knob_r, knob_r * 2.0, knob_r * 2.0], ka),
                            mix(theme::TEXT, [1.0; 4], s_hv),
                            knob_r,
                        )
                        .border(1.5, accent_col)
                        .vclip(Some(vclip_an)),
                    );

                    let slider_hit_r: R = [card_r[0] + 2.0, top_y + top_h, card_r[2] - 4.0, (card_r[1] + card_r[3] - (top_y + top_h)).max(16.0)];
                    l.hit(vcut(slider_hit_r, ct, cb), ContextMenuHit::VolumeSlider(idx));
                }
                RuntimeMenuEntry::Item(it) => {
                    let ry = y;
                    y += row_h;
                    if parent_idx.is_none() && self.open_submenu == Some(idx) {
                        *out_submenu_y = Some(ry);
                    }
                    if ry + row_h < ct || ry > cb {
                        continue;
                    }
                    let rx = px + 4.0;
                    let rw = (pw - 8.0).max(20.0);
                    let r: R = [rx, ry, rw, row_h];
                    let mid = ry + row_h * 0.5;
                    let ra = l.pin(tl, tl, rx, ry);
                    let r_br = l.pin(br, ra, rx + rw, ry + row_h);

                    let hit = match parent_idx {
                        None => ContextMenuHit::Item(idx),
                        Some(p) => ContextMenuHit::SubItem(p, idx),
                    };
                    let is_hovered = it.enabled
                        && (self.hover == hit
                            || (parent_idx.is_none() && self.open_submenu == Some(idx)));
                    let aid = match parent_idx {
                        None => anim_id(1, idx as u64, 0),
                        Some(p) => anim_id(2, p as u64, idx as u64),
                    };
                    let hv = self.anim(aid, is_hovered as u8 as f32, FAST, dt);

                    if hv > 0.001 {
                        let bg = if it.danger {
                            with_alpha(theme::CLOSE_RED, 0.24 * hv)
                        } else {
                            with_alpha(theme::ACCENT_DIM, 0.62 * hv)
                        };
                        l.quad(
                            Q::new(Place::new(r, ra).far(r_br, r_br), bg, item_radius).vclip(Some(vclip_an)),
                        );
                    }

                    // Иконка или галочка слева
                    let text_x = rx + pad_x + left_slot;
                    if left_slot > 0.0 {
                        let glyph = if it.checked {
                            ICON_CHECK
                        } else if st.show_icons && !it.icon.is_empty() {
                            it.icon
                        } else {
                            ""
                        };
                        if !glyph.is_empty() {
                            let ic = self.label_of(fs, glyph, icon_sz, Font::Icon);
                            let ic_col = if !it.enabled {
                                if it.checked {
                                    with_alpha(theme::ACCENT, 0.58)
                                } else {
                                    with_alpha(theme::TEXT_FAINT, 0.55)
                                }
                            } else if it.checked {
                                theme::ACCENT
                            } else if it.danger {
                                mix(theme::TEXT_DIM, [1.0, 0.78, 0.80, 1.0], hv)
                            } else {
                                mix(theme::TEXT_DIM, theme::TEXT, hv)
                            };
                            let ic_clip = Place::new([rx + pad_x - 2.0, ct, 22.0, (cb - ct).max(0.0)], ra)
                                .far_y(vclip_an.1);
                            l.text(ic, ra, (rx + pad_x + 8.0, mid), 0.5, ic_clip, ic_col);
                        }
                    }

                    // Правая часть: стрелка подменю или горячая клавиша
                    let mut right_edge = rx + rw - pad_x;
                    if !it.children.is_empty() {
                        let ch = self.label_of(fs, ICON_SUBMENU, 9.5, Font::Icon);
                        let ch_col = if it.enabled {
                            mix(theme::TEXT_FAINT, theme::TEXT, hv)
                        } else {
                            with_alpha(theme::TEXT_FAINT, 0.45)
                        };
                        let ch_clip = Place::new([right_edge - 16.0, ct, 18.0, (cb - ct).max(0.0)], r_br)
                            .far_y(vclip_an.1);
                        l.text(ch, r_br, (right_edge - 4.0, mid), 0.5, ch_clip, ch_col);
                        right_edge -= 18.0;
                    } else if st.show_shortcuts && !it.shortcut.is_empty() {
                        let sl = self.label_of(fs, &it.shortcut, sc_sz, Font::Normal);
                        let sw = self.text_w(sl);
                        let sc_col = if !it.enabled {
                            with_alpha(theme::TEXT_FAINT, 0.45)
                        } else if it.danger {
                            mix(theme::TEXT_FAINT, [1.0, 0.78, 0.80, 0.85], hv)
                        } else {
                            mix(theme::TEXT_FAINT, theme::TEXT_DIM, hv)
                        };
                        let sc_clip = Place::new([right_edge - sw - 2.0, ct, sw + 4.0, (cb - ct).max(0.0)], r_br)
                            .far_y(vclip_an.1);
                        l.text(sl, r_br, (right_edge, mid), 1.0, sc_clip, sc_col);
                        right_edge -= sw + 14.0;
                    }

                    // Подпись пункта (с безопасным усечением многоточием)
                    let avail_w = (right_edge - text_x).max(24.0);
                    let lab = self.fit_label(fs, &it.label, font_sz, avail_w);
                    let tc = if !it.enabled {
                        with_alpha(theme::TEXT_FAINT, 0.65)
                    } else if it.danger {
                        mix(theme::TEXT, [1.0, 0.84, 0.86, 1.0], hv)
                    } else {
                        mix(theme::TEXT, [1.0; 4], hv * 0.18)
                    };
                    let lab_clip_a = l.pin(ra, vclip_an.0, text_x, ct);
                    let lab_clip = Place::new([text_x, ct, avail_w + 1.0, (cb - ct).max(0.0)], lab_clip_a)
                        .far_y(vclip_an.1);
                    l.text(lab, ra, (text_x, mid), 0.0, lab_clip, tc);

                    if it.enabled {
                        l.hit(vcut(r, ct, cb), hit);
                    }
                }
            }
        }
    }

    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        if !self.visible() || self.anchors.len() < 2 {
            return [0; 4];
        }
        let s = self.scale;
        let alpha = self.alpha();
        let slide_y = -(1.0 - alpha) * 6.0;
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

        let [bx, by, bw, bh] = self.content_bounds;
        let m = 24.0;
        let x0 = ((bx - m) * s).floor().max(0.0);
        let y0 = (((by + slide_y).min(by) - m) * s).floor().max(0.0);
        let x1 = ((bx + bw + m) * s).ceil().min((ww * s).round());
        let y1 = ((by + bh + m) * s).ceil().min((wh * s).round());
        [x0 as u32, y0 as u32, (x1 - x0).max(0.0) as u32, (y1 - y0).max(0.0) as u32]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_menu::{ContextMenuDensity, PageNativeAction, RuntimeMenuItem, TabMenuCtx, build_tab_menu};
    use crate::gfx;
    use crate::i18n::Lang;
    use crate::settings::Settings;
    use crate::speed_dial::PinStatus;

    #[test]
    fn renders_all_densities_without_text_clipping_and_exposes_hits() {
        let mut fs = gfx::make_font_system();
        let mut ui = ContextMenuUi::new();

        for lang in Lang::ALL {
            for density in ContextMenuDensity::ALL {
                let mut s = Settings { lang, ..Settings::default() };
                s.tab_menu_style.density = density;
                let ctx = TabMenuCtx {
                    tab_id: 3,
                    url: "https://example.com",
                    is_home: false,
                    is_loading: false,
                    is_muted: false,
                    is_audible: true,
                    tab_volume: 180,
                    has_origin: true,
                    can_pin_home: true,
                    pin_status: PinStatus::NotPinned,
                    open_idx: 1,
                    open_count: 3,
                    has_closed_tabs: true,
                };
                let entries = build_tab_menu(&ctx, &s);
                ui.open_menu(ContextMenuScope::Tab, None, (220.0, 42.0), s.tab_menu_style, entries, Some(1.0));
                ui.update(&mut fs, 1.0, 0.016, (1280.0, 800.0));
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                let bounds = ui.build(&mut bg, &mut texts);
                assert!(bounds[2] > 0 && bounds[3] > 0);
                assert!(!bg.is_empty());
                assert!(!texts.is_empty());
                for t in &texts {
                    let right = t.x + t.label.width();
                    assert!(
                        right <= t.clip[2] + 1.5,
                        "text clipped in ContextMenuUi ({lang:?}, {density:?}): right={right:.1} > clip={:.1}",
                        t.clip[2]
                    );
                }
                assert_eq!(ui.hit((10.0, 10.0)), ContextMenuHit::Outside);
                assert!(matches!(ui.hit((260.0, 62.0)), ContextMenuHit::Item(0)));

                // Объединённое поле звука и громкости должно быть кликабельно (мут, ползунок, сброс)
                let mut hits = Vec::new();
                for y in (42..380).step_by(4) {
                    for x in (220..480).step_by(4) {
                        let h = ui.hit((x as f32, y as f32));
                        if h.clickable() && !hits.contains(&h) {
                            hits.push(h);
                        }
                    }
                }
                let vol_idx = hits
                    .iter()
                    .find_map(|h| match *h {
                        ContextMenuHit::VolumeSlider(i) => Some(i),
                        _ => None,
                    })
                    .expect("VolumeSlider hit missing in tab context menu");
                assert!(hits.contains(&ContextMenuHit::VolumeMute(vol_idx)), "VolumeMute hit missing");
                assert!(hits.contains(&ContextMenuHit::VolumeReset(vol_idx)), "VolumeReset hit missing when vol != 100");
                let tr = ui.volume_tracks[&vol_idx];
                assert_eq!(ui.volume_at_x(vol_idx, tr[0]), Some((3, 0)));
                assert_eq!(ui.volume_at_x(vol_idx, tr[0] + tr[2] * NORMAL_MARK_POS), Some((3, 100)));
                assert_eq!(ui.volume_at_x(vol_idx, tr[0] + tr[2]), Some((3, 600)));
            }
        }
    }

    #[test]
    fn keyboard_navigation_and_submenu_work() {
        let mut fs = gfx::make_font_system();
        let mut ui = ContextMenuUi::new();
        let entries = vec![
            RuntimeMenuEntry::Item(RuntimeMenuItem {
                label: "Disabled".into(),
                icon: "\u{E72B}",
                shortcut: String::new(),
                enabled: false,
                checked: false,
                danger: false,
                action: RuntimeMenuAction::Page(PageNativeAction::Reload),
                children: Vec::new(),
            }),
            RuntimeMenuEntry::Separator,
            RuntimeMenuEntry::Item(RuntimeMenuItem {
                label: "Extensions".into(),
                icon: "\u{EA86}",
                shortcut: String::new(),
                enabled: true,
                checked: false,
                danger: false,
                action: RuntimeMenuAction::None,
                children: vec![RuntimeMenuEntry::Item(RuntimeMenuItem {
                    label: "Child Action".into(),
                    icon: "",
                    shortcut: String::new(),
                    enabled: true,
                    checked: false,
                    danger: false,
                    action: RuntimeMenuAction::WebViewCommand { req_id: 9, command_id: 77 },
                    children: Vec::new(),
                })],
            }),
        ];

        ui.open_menu(ContextMenuScope::Page, Some(9), (400.0, 200.0), ContextMenuStyle::default(), entries, Some(1.0));
        assert!(ui.move_selection(1));
        assert_eq!(ui.hover(), ContextMenuHit::Item(2));
        assert!(ui.open_selected_submenu());
        assert_eq!(ui.hover(), ContextMenuHit::SubItem(2, 0));

        ui.update(&mut fs, 1.0, 0.016, (1280.0, 800.0));
        let mut bg = Vec::new();
        let mut texts = Vec::new();
        let bounds = ui.build(&mut bg, &mut texts);
        assert!(bounds[2] > 300, "bounds should expand to cover open submenu: {bounds:?}");

        assert_eq!(
            ui.activate_selected(),
            Some(RuntimeMenuAction::WebViewCommand { req_id: 9, command_id: 77 })
        );
        assert!(ui.close_submenu());
        assert_eq!(ui.hover(), ContextMenuHit::Item(2));
    }
}
