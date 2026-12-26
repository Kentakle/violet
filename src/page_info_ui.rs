//! Всплывающая карточка «Сведения о странице» и нативный запрос разрешений сайта.
//!
//! Привязывается к кнопке замка в левой части адресной строки, рисуется поверх чёткого
//! снимка страницы (без размытия и затемнения экрана), с единой палитрой Violet,
//! плавной пружиной появления и привязкой всех рамок к физическим пикселям.

use glyphon::FontSystem;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::cookies::{CookiePolicy, CookieStore};
use crate::gfx::{Label, Quad, Text};
use crate::i18n::Lang;
use crate::panel::{
    Anchor, BR, El, Font, HIDDEN, ICON_CLEAR, ICON_COOKIES, ICON_SETTINGS, Lay, Place, Q, R, Rule,
    SHOW_OMEGA, TL, anim_id, contains, vcut,
};
use crate::site_permissions::{
    ConnectionSecurity, PendingPermissionRequest, PermState, SitePermission, SitePermissions,
    display_site_name, extract_origin,
};
use crate::theme::{self, Rgba, mix, with_alpha};

const POPUP_W: f32 = 344.0;
const POPUP_RADIUS: f32 = 12.0;
const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.032];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.07];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.065];
const GOOD_GREEN: Rgba = [0.40, 0.84, 0.58, 1.0];
const WARN_AMBER: Rgba = [0.95, 0.74, 0.34, 1.0];
const ERR_RED: Rgba = [0.96, 0.42, 0.48, 1.0];

const ICON_LOCK: &str = "\u{E72E}";
const ICON_WARN: &str = "\u{E7BA}";
const ICON_INFO: &str = "\u{E946}";
const ICON_BACK: &str = "\u{E72B}";
const ICON_CHEVRON: &str = "\u{E76C}";
const ICON_OPEN_EXT: &str = "\u{E8A7}";
const ICON_RESET: &str = "\u{E7A7}";
const ICON_RELOAD: &str = "\u{E72C}";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PageInfoView {
    /// Главная карточка «Сведения о странице»
    #[default]
    Main,
    /// Всплывающий запрос разрешения от сайта («Разрешить / Блокировать»)
    Prompt,
    /// Подробности подключения (HTTPS / HTTP / сертификат)
    Connection,
    /// Все 13 разрешений для открытого сайта
    SiteSettings,
    /// Список всех сайтов с изменёнными разрешениями
    AllSites,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PageInfoHit {
    None,
    Outside,
    Panel,
    Close,
    Back,
    OpenConnection,
    OpenMainFromPrompt,
    TogglePerm(SitePermission),
    SetPerm(SitePermission, PermState),
    ResetAll,
    ReloadTab,
    OpenCookies,
    OpenSiteSettings,
    OpenAllSites,
    OpenPrivacySettings,
    ResetListedSite(usize),
    AllowPending(u64),
    DenyPending(u64),
    DismissPending(u64),
}

impl PageInfoHit {
    pub fn clickable(self) -> bool {
        !matches!(self, PageInfoHit::None | PageInfoHit::Outside | PageInfoHit::Panel)
    }
}

/// Действие высокого уровня для `main.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageInfoAction {
    None,
    Close,
    SetPermission { origin: String, perm: SitePermission, state: PermState },
    ResetOrigin(String),
    ReloadTab,
    OpenCookiesForSite,
    OpenPrivacySettings,
    ResolvePending { id: u64, allow: bool },
    DismissPending(u64),
}

/// Входные данные активной вкладки для отрисовки карточки.
pub struct PageInfoCtx<'a> {
    pub url: &'a str,
    pub security: &'a ConnectionSecurity,
    pub perms: &'a SitePermissions,
    pub cookies: &'a CookieStore,
    pub pending: Option<&'a PendingPermissionRequest>,
    pub pending_count: usize,
    pub lang: Lang,
    pub anchor: (f32, f32),
    pub win: (f32, f32),
}

pub struct PageInfoUi {
    open: bool,
    show: Spring,
    pub view: PageInfoView,
    /// Откуда пришли в `AllSites` (чтобы кнопка «Назад» возвращала туда же)
    all_sites_return: Option<PageInfoView>,
    content: Anim,
    scroll: Anim,
    scroll_max: f32,
    scroll_rect: R,
    pub needs_reload: bool,
    pub hover: PageInfoHit,
    pub pressed: Option<PageInfoHit>,
    labels: Vec<(String, f32, Font, Label)>,
    anims: Vec<(u64, Anim)>,
    els: Vec<El<PageInfoHit>>,
    anchors: Vec<Anchor>,
    listed_sites: Vec<String>,
    busy: bool,
    scale: f32,
    win: (f32, f32),
}

impl PageInfoUi {
    pub fn new() -> Self {
        Self {
            open: false,
            show: Spring::new(0.0, SHOW_OMEGA).with_eps(0.003),
            view: PageInfoView::Main,
            all_sites_return: None,
            content: Anim::new(1.0, NORMAL),
            scroll: Anim::new(0.0, NORMAL),
            scroll_max: 0.0,
            scroll_rect: [0.0; 4],
            needs_reload: false,
            hover: PageInfoHit::None,
            pressed: None,
            labels: Vec::new(),
            anims: Vec::new(),
            els: Vec::new(),
            anchors: Vec::new(),
            listed_sites: Vec::new(),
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
        self.needs_reload = false;
        self.hover = PageInfoHit::None;
        self.pressed = None;
        if self.labels.len() > 256 {
            self.labels.clear();
        }
    }

    pub fn open_view(&mut self, view: PageInfoView, from_show: Option<f32>) {
        self.open = true;
        self.view = view;
        self.all_sites_return = None;
        self.needs_reload = false;
        self.scroll.snap(0.0);
        self.scroll_max = 0.0;
        self.hover = PageInfoHit::None;
        self.pressed = None;
        if let Some(v) = from_show {
            self.show.snap(v);
            self.refade();
        } else {
            self.content.snap(1.0);
        }
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.hover = PageInfoHit::None;
            self.pressed = None;
        }
    }

    pub fn set_view(&mut self, view: PageInfoView) {
        if self.view != view {
            if view == PageInfoView::AllSites {
                self.all_sites_return = Some(self.view);
            }
            self.view = view;
            self.refade();
        }
    }

    fn refade(&mut self) {
        self.content.snap(0.0);
        self.content.set(1.0);
        self.scroll.snap(0.0);
    }

    pub fn hover(&self) -> PageInfoHit {
        self.hover
    }

    pub fn set_hover(&mut self, h: PageInfoHit) {
        self.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<PageInfoHit>) {
        self.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<PageInfoHit> {
        self.pressed.take()
    }

    pub fn hit(&self, p: (f32, f32)) -> PageInfoHit {
        if !self.open {
            return PageInfoHit::None;
        }
        self.els
            .iter()
            .rev()
            .find_map(|e| match e {
                El::Hit { r, hit } if contains(*r, p) => Some(*hit),
                _ => None,
            })
            .unwrap_or(PageInfoHit::None)
    }

    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        if !self.open || !contains(self.scroll_rect, p) {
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

    /// Обработка Esc: возврат на шаг назад или закрытие карточки (в режиме Prompt — отмена запроса).
    pub fn handle_escape(&mut self, pending_id: Option<u64>) -> PageInfoAction {
        match self.view {
            PageInfoView::Prompt => {
                if let Some(id) = pending_id {
                    PageInfoAction::DismissPending(id)
                } else {
                    self.close();
                    PageInfoAction::Close
                }
            }
            PageInfoView::Connection | PageInfoView::SiteSettings => {
                self.set_view(PageInfoView::Main);
                PageInfoAction::None
            }
            PageInfoView::AllSites => {
                if let Some(back) = self.all_sites_return.take() {
                    self.set_view(back);
                    PageInfoAction::None
                } else {
                    self.close();
                    PageInfoAction::Close
                }
            }
            PageInfoView::Main => {
                self.close();
                PageInfoAction::Close
            }
        }
    }

    pub fn apply_hit(
        &mut self,
        hit: PageInfoHit,
        url: &str,
        perms: &SitePermissions,
    ) -> PageInfoAction {
        match hit {
            PageInfoHit::Close => {
                self.close();
                PageInfoAction::Close
            }
            PageInfoHit::Back => {
                match self.view {
                    PageInfoView::Connection | PageInfoView::SiteSettings => {
                        self.set_view(PageInfoView::Main);
                    }
                    PageInfoView::AllSites => {
                        let back = self.all_sites_return.take().unwrap_or(PageInfoView::Main);
                        self.set_view(back);
                    }
                    PageInfoView::Main | PageInfoView::Prompt => {}
                }
                PageInfoAction::None
            }
            PageInfoHit::OpenConnection => {
                self.set_view(PageInfoView::Connection);
                PageInfoAction::None
            }
            PageInfoHit::OpenMainFromPrompt => {
                self.set_view(PageInfoView::Main);
                PageInfoAction::None
            }
            PageInfoHit::TogglePerm(perm) => {
                let Some(origin) = extract_origin(url) else {
                    return PageInfoAction::None;
                };
                let cur = perms.get(&origin, perm);
                let next = cur.toggled(perm);
                if perm != SitePermission::Sound {
                    self.needs_reload = true;
                }
                PageInfoAction::SetPermission { origin, perm, state: next }
            }
            PageInfoHit::SetPerm(perm, state) => {
                let Some(origin) = extract_origin(url) else {
                    return PageInfoAction::None;
                };
                if perms.get(&origin, perm) == state {
                    return PageInfoAction::None;
                }
                if perm != SitePermission::Sound {
                    self.needs_reload = true;
                }
                PageInfoAction::SetPermission { origin, perm, state }
            }
            PageInfoHit::ResetAll => {
                let Some(origin) = extract_origin(url) else {
                    return PageInfoAction::None;
                };
                if !perms.has_custom(&origin) {
                    return PageInfoAction::None;
                }
                self.needs_reload = true;
                PageInfoAction::ResetOrigin(origin)
            }
            PageInfoHit::ResetListedSite(idx) => {
                let Some(origin) = self.listed_sites.get(idx).cloned() else {
                    return PageInfoAction::None;
                };
                if extract_origin(url).as_deref() == Some(origin.as_str()) {
                    self.needs_reload = true;
                }
                PageInfoAction::ResetOrigin(origin)
            }
            PageInfoHit::ReloadTab => {
                self.needs_reload = false;
                self.close();
                PageInfoAction::ReloadTab
            }
            PageInfoHit::OpenCookies => PageInfoAction::OpenCookiesForSite,
            PageInfoHit::OpenSiteSettings => {
                if extract_origin(url).is_some() {
                    self.set_view(PageInfoView::SiteSettings);
                } else {
                    self.set_view(PageInfoView::AllSites);
                }
                PageInfoAction::None
            }
            PageInfoHit::OpenAllSites => {
                self.set_view(PageInfoView::AllSites);
                PageInfoAction::None
            }
            PageInfoHit::OpenPrivacySettings => PageInfoAction::OpenPrivacySettings,
            PageInfoHit::AllowPending(id) => PageInfoAction::ResolvePending { id, allow: true },
            PageInfoHit::DenyPending(id) => PageInfoAction::ResolvePending { id, allow: false },
            PageInfoHit::DismissPending(id) => PageInfoAction::DismissPending(id),
            PageInfoHit::None | PageInfoHit::Outside | PageInfoHit::Panel => PageInfoAction::None,
        }
    }

    // ─────────── Вспомогательные кэши меток и анимаций ───────────

    fn label_of(&mut self, fs: &mut FontSystem, text: &str, size: f32, font: Font) -> usize {
        let scale = self.scale;
        let i = match self
            .labels
            .iter()
            .position(|(t, s, f, _)| t == text && *s == size && *f == font)
        {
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

    fn hover_anim(&mut self, id: u64, hit: PageInfoHit, dt: f32) -> f32 {
        let t = if self.hover == hit { 1.0 } else { 0.0 };
        self.anim(id, t, FAST, dt)
    }

    /// Переносит длинный текст на несколько строк так, чтобы каждая помещалась в `max_w`.
    fn wrap_lines(&mut self, fs: &mut FontSystem, text: &str, size: f32, max_w: f32) -> Vec<usize> {
        let mut out = Vec::new();
        let mut cur = String::new();
        for word in text.split_whitespace() {
            let cand = if cur.is_empty() {
                word.to_string()
            } else {
                format!("{cur} {word}")
            };
            let lab = self.label(fs, &cand, size, false);
            if self.text_w(lab) <= max_w || cur.is_empty() {
                cur = cand;
            } else {
                out.push(self.label(fs, &cur, size, false));
                cur = word.to_string();
            }
        }
        if !cur.is_empty() {
            out.push(self.label(fs, &cur, size, false));
        }
        out
    }

    /// Обрезает строку многоточием, если она длиннее `max_w`.
    fn fit_label(&mut self, fs: &mut FontSystem, text: &str, size: f32, bold: bool, max_w: f32) -> usize {
        let lab = self.label(fs, text, size, bold);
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
            let l = self.label(fs, &s, size, bold);
            if self.text_w(l) <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut s: String = chars[..lo].iter().collect();
        s.push('…');
        self.label(fs, &s, size, bold)
    }

    // ─────────── Раскладка кадра ───────────

    pub fn update(&mut self, fs: &mut FontSystem, scale: f32, dt: f32, ctx: &PageInfoCtx<'_>) -> bool {
        self.busy = false;
        self.scale = scale;
        self.win = ctx.win;
        self.show.target = if self.open { 1.0 } else { 0.0 };
        self.busy |= self.show.step(dt);
        self.busy |= self.content.step(dt);
        if !self.visible() {
            self.els.clear();
            self.anchors.clear();
            self.scroll_rect = [0.0; 4];
            self.listed_sites.clear();
            return self.busy;
        }

        // Если были в режиме Prompt, но очередь запросов уже пуста — переходим в Main
        if self.view == PageInfoView::Prompt && ctx.pending.is_none() {
            self.view = PageInfoView::Main;
        }

        let lang = ctx.lang;
        let origin = extract_origin(ctx.url);
        let site_name = display_site_name(ctx.url, lang);
        let (ww, wh) = ctx.win;
        let pw = POPUP_W.min((ww - 16.0).max(240.0));
        let px = ctx.anchor.0.clamp(8.0, (ww - pw - 8.0).max(8.0));
        let py = ctx.anchor.1.clamp(8.0, (wh - 120.0).max(8.0));
        let max_h = (wh - py - 12.0).min(560.0).max(160.0);

        let header_h = 46.0;
        let pad_bottom = 8.0;

        // Вычисляем естественную высоту прокручиваемого тела и (опционально) нижней секции
        let (body_h, footer_h) = self.measure_heights(fs, pw, ctx, origin.as_deref());
        let natural_h = header_h + body_h + footer_h + pad_bottom;
        let ph = natural_h.min(max_h);

        let panel: R = [px, py, pw, ph];
        let mut l = Lay { els: Vec::with_capacity(140), an: Vec::with_capacity(96) };
        l.an.push(Anchor { x: px, y: py, rule: Rule::Root }); // TL
        l.an.push(Anchor { x: px + pw, y: py + ph, rule: Rule::Root }); // BR

        l.hit([0.0, 0.0, ww, wh], PageInfoHit::Outside);
        l.hit(panel, PageInfoHit::Panel);

        // Мягкая тень вокруг всплывающей карточки
        for i in 1..=4 {
            let e = 4.5 * i as f32;
            let r: R = [px - e, py - e + 5.0, pw + 2.0 * e, ph + 2.0 * e];
            l.quad(Q::new(
                Place::new(r, TL).far(BR, BR),
                [0.0, 0.0, 0.0, 0.11 / i as f32],
                POPUP_RADIUS + e,
            ));
        }
        // Основа карточки
        l.quad(
            Q::new(Place::new(panel, TL).far(BR, BR), theme::TOOLBAR_BG, POPUP_RADIUS)
                .border(1.0, [1.0, 1.0, 1.0, 0.09]),
        );

        let fade = self.content.value;
        let dy = (1.0 - fade) * 5.0;
        let fa = |c: Rgba| with_alpha(c, fade);
        let right = px + pw;

        // ── Шапка карточки ──
        let show_back = match self.view {
            PageInfoView::Connection | PageInfoView::SiteSettings => true,
            PageInfoView::AllSites => self.all_sites_return.is_some(),
            PageInfoView::Main | PageInfoView::Prompt => false,
        };
        let close_r: R = [right - 36.0, py + 9.0, 28.0, 28.0];
        let close_a = l.pin(BR, TL, close_r[0], close_r[1]);
        let close_hit = match (self.view, ctx.pending) {
            (PageInfoView::Prompt, Some(req)) => PageInfoHit::DismissPending(req.id),
            _ => PageInfoHit::Close,
        };
        let close_hv = self.hover_anim(anim_id(1, 0, 0), close_hit, dt);
        if close_hv > 0.001 {
            l.quad(Q::new(Place::new(close_r, close_a), with_alpha(theme::HOVER, close_hv * 1.5), 7.0));
        }
        let ic_x = self.label_of(fs, ICON_CLEAR, 10.5, Font::Icon);
        l.text(
            ic_x,
            close_a,
            (close_r[0] + 14.0, close_r[1] + 14.0),
            0.5,
            Place::new(close_r, close_a),
            mix(theme::TEXT_DIM, theme::TEXT, close_hv),
        );
        l.hit(close_r, close_hit);

        let title_left = if show_back {
            let br: R = [px + 8.0, py + 9.0, 28.0, 28.0];
            let ba = l.pin(TL, TL, br[0], br[1]);
            let bhv = self.hover_anim(anim_id(1, 1, 0), PageInfoHit::Back, dt);
            if bhv > 0.001 {
                l.quad(Q::new(Place::new(br, ba), with_alpha(theme::HOVER, bhv * 1.5), 7.0));
            }
            let ic_b = self.label_of(fs, ICON_BACK, 12.0, Font::Icon);
            l.text(
                ic_b,
                ba,
                (br[0] + 14.0, br[1] + 14.0),
                0.5,
                Place::new(br, ba),
                mix(theme::TEXT_DIM, theme::TEXT, bhv),
            );
            l.hit(br, PageInfoHit::Back);
            px + 42.0
        } else {
            px + 16.0
        };
        let head_title = match self.view {
            PageInfoView::Main => site_name.clone(),
            PageInfoView::Prompt => ctx
                .pending
                .map(|r| r.site_name.clone())
                .unwrap_or_else(|| site_name.clone()),
            PageInfoView::Connection => lang.pick("Подключение", "Connection").to_string(),
            PageInfoView::SiteSettings => site_name.clone(),
            PageInfoView::AllSites => lang.pick("Разрешения сайтов", "Site permissions").to_string(),
        };
        let title_max_w = (close_r[0] - 8.0 - title_left).max(40.0);
        let title_lab = self.fit_label(fs, &head_title, 15.0, true, title_max_w);
        let head_a = l.pin(TL, TL, title_left, py);
        let head_clip = Place::new([title_left, py, title_max_w, header_h], head_a);
        l.text(title_lab, head_a, (title_left, py + header_h * 0.5), 0.0, head_clip, theme::TEXT);

        // ── Прокручиваемая область тела ──
        let body_top = py + header_h;
        let body_bottom = (py + ph - footer_h - pad_bottom).max(body_top);
        let view_h = (body_bottom - body_top).max(0.0);
        self.scroll_rect = [px, body_top, pw, view_h];
        self.scroll_max = (body_h - view_h).max(0.0);
        if self.scroll.target > self.scroll_max {
            self.scroll.set(self.scroll_max);
        }
        self.busy |= self.scroll.step(dt);
        let scroll = self.scroll.value;

        let b_top = l.pin(TL, TL, px, body_top);
        let b_bot = l.pin(BR, BR, right, body_bottom);
        let body_clip = Place::new([px, body_top, pw, view_h], b_top).far(b_bot, b_bot);
        let vc = Some((b_top, b_bot));

        let mut y = body_top - scroll + dy;

        match self.view {
            PageInfoView::Prompt => {
                if let Some(req) = ctx.pending {
                    self.draw_prompt_view(fs, &mut l, px, pw, &mut y, body_top, body_bottom, body_clip, vc, fade, dt, ctx, req);
                }
            }
            PageInfoView::Main => {
                self.draw_main_view(
                    fs,
                    &mut l,
                    px,
                    pw,
                    &mut y,
                    body_top,
                    body_bottom,
                    body_clip,
                    vc,
                    fade,
                    dt,
                    ctx,
                    origin.as_deref(),
                );
            }
            PageInfoView::Connection => {
                self.draw_connection_view(
                    fs,
                    &mut l,
                    px,
                    pw,
                    &mut y,
                    body_top,
                    body_bottom,
                    body_clip,
                    vc,
                    fade,
                    ctx,
                    &site_name,
                    origin.as_deref(),
                );
            }
            PageInfoView::SiteSettings => {
                self.draw_site_settings_view(
                    fs,
                    &mut l,
                    px,
                    pw,
                    &mut y,
                    body_top,
                    body_bottom,
                    body_clip,
                    vc,
                    fade,
                    dt,
                    ctx,
                    origin.as_deref(),
                );
            }
            PageInfoView::AllSites => {
                self.draw_all_sites_view(
                    fs,
                    &mut l,
                    px,
                    pw,
                    &mut y,
                    body_top,
                    body_bottom,
                    body_clip,
                    vc,
                    fade,
                    dt,
                    ctx,
                );
            }
        }

        // Тонкая полоса прокрутки, если список не влез по высоте
        if self.scroll_max > 0.5 && view_h > 32.0 {
            let track_h = view_h - 8.0;
            let bar_h = (track_h * view_h / (view_h + self.scroll_max)).max(22.0);
            let by = body_top + 4.0 + (track_h - bar_h) * (scroll / self.scroll_max).clamp(0.0, 1.0);
            let ba = l.pin(BR, b_top, right - 5.0, by);
            l.quad(Q::new(
                Place::new([right - 5.0, by, 2.5, bar_h], ba),
                fa([1.0, 1.0, 1.0, 0.16]),
                1.25,
            ));
        }

        // ── Фиксированная нижняя секция (cookie / настройки сайтов / приватность) ──
        if footer_h > 0.5 {
            let fy0 = py + ph - footer_h - pad_bottom;
            self.draw_footer(fs, &mut l, px, pw, fy0, fade, dt, ctx, origin.as_deref());
        }

        self.els = l.els;
        self.anchors = l.an;
        self.busy
    }

    fn measure_heights(
        &mut self,
        fs: &mut FontSystem,
        pw: f32,
        ctx: &PageInfoCtx<'_>,
        origin: Option<&str>,
    ) -> (f32, f32) {
        let lang = ctx.lang;
        match self.view {
            PageInfoView::Prompt => {
                // Подзаголовок + карточка разрешения + кнопки + разделитель + ссылка «Сведения о странице»
                (176.0, 0.0)
            }
            PageInfoView::Main => {
                let mut body = 0.0;
                if ctx.pending.is_some() {
                    body += 86.0;
                }
                // Строка «Подключение защищено» + разделитель
                body += 40.0 + 9.0;
                if let Some(orig) = origin {
                    let vis = ctx.perms.visible_for_origin(orig);
                    body += vis.len() as f32 * 48.0;
                    if self.needs_reload {
                        body += 44.0;
                    }
                    // Кнопка «Сбросить все разрешения»
                    body += 42.0;
                } else {
                    body += 52.0;
                }
                // Футер: разделитель (9) + «Файлы cookie и данные сайтов» (48 или 42) + «Настройки сайтов» (40)
                let cookie_h = if origin.is_some() { 48.0 } else { 42.0 };
                let footer = 9.0 + cookie_h + 40.0;
                (body, footer)
            }
            PageInfoView::Connection => {
                let text_w = (pw - 56.0).max(120.0);
                let desc_lines = self.wrap_lines(fs, ctx.security.description(lang), 12.0, text_w).len();
                let card_h = 46.0 + desc_lines as f32 * 17.0 + 12.0;
                let mut rows = 2usize; // Сайт + Протокол
                if origin.is_some() {
                    rows += 1; // Источник
                }
                if let ConnectionSecurity::CertError(err) = ctx.security {
                    rows += 1; // Код ошибки
                    if err.subject.is_some() {
                        rows += 1;
                    }
                    if err.issuer.is_some() {
                        rows += 1;
                    }
                }
                let meta_h = rows as f32 * 42.0 + 4.0;
                (card_h + 12.0 + meta_h + 4.0, 0.0)
            }
            PageInfoView::SiteSettings => {
                let body = SitePermission::ALL.len() as f32 * 44.0 + 6.0;
                let mut footer = 9.0 + 40.0; // разделитель + «Параметры приватности»
                if self.needs_reload {
                    footer += 44.0;
                }
                if origin.is_some_and(|o| ctx.perms.has_custom(o)) {
                    footer += 38.0;
                }
                if !ctx.perms.customized_sites().is_empty() {
                    footer += 38.0;
                }
                (body, footer)
            }
            PageInfoView::AllSites => {
                let count = ctx.perms.customized_sites().len();
                let body = if count == 0 { 88.0 } else { count as f32 * 50.0 + 8.0 };
                let footer = 9.0 + 40.0; // разделитель + «Параметры приватности»
                (body, footer)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_prompt_view(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: &mut f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
        ctx: &PageInfoCtx<'_>,
        req: &PendingPermissionRequest,
    ) {
        let lang = ctx.lang;
        let fa = |c: Rgba| with_alpha(c, fade);
        let x0 = px + 16.0;
        let cw = pw - 32.0;

        // Подзаголовок («Запрашивает разрешение» + счётчик, если запросов несколько)
        let sub_txt = if ctx.pending_count > 1 {
            match lang {
                Lang::Ru => format!("Запрашивает разрешение (1 из {})", ctx.pending_count),
                Lang::En => format!("Wants permission (1 of {})", ctx.pending_count),
            }
        } else {
            lang.pick("Запрашивает разрешение", "Wants permission").to_string()
        };
        let sa = l.pin(TL, TL, x0, *y);
        let sub_lab = self.fit_label(fs, &sub_txt, 12.0, false, cw);
        l.text(sub_lab, sa, (x0, *y + 8.0), 0.0, clip, fa(theme::TEXT_DIM));
        *y += 24.0;

        // Карточка запрашиваемого разрешения
        let cr: R = [x0, *y, cw, 54.0];
        let ca = l.pin(TL, TL, cr[0], cr[1]);
        let cb = l.pin(BR, ca, cr[0] + cr[2], cr[1] + cr[3]);
        l.quad(
            Q::new(Place::new(cr, ca).far(cb, cb), fa(CARD_BG), 10.0)
                .border(1.0, fa(with_alpha(theme::ACCENT, 0.35)))
                .vclip(vc),
        );
        let chip: R = [cr[0] + 10.0, cr[1] + 11.0, 32.0, 32.0];
        let chip_a = l.pin(ca, ca, chip[0], chip[1]);
        l.quad(Q::new(Place::new(chip, chip_a), fa(with_alpha(theme::ACCENT_DIM, 0.55)), 8.0).vclip(vc));
        let ic = self.label_of(fs, req.kind.icon(PermState::Allow), 15.0, Font::Icon);
        l.text(ic, chip_a, (chip[0] + 16.0, chip[1] + 16.0), 0.5, clip, fa(theme::ACCENT));

        let tx = chip[0] + chip[2] + 11.0;
        let tw = (cr[0] + cr[2] - 12.0 - tx).max(40.0);
        let verb = self.fit_label(fs, req.kind.request_verb(lang), 13.5, false, tw);
        l.text(verb, ca, (tx, cr[1] + 19.0), 0.0, clip, fa(theme::TEXT));
        let kind_hint = self.fit_label(
            fs,
            lang.pick("Выбор сохранится для этого сайта", "Choice will be saved for this site"),
            11.0,
            false,
            tw,
        );
        l.text(kind_hint, ca, (tx, cr[1] + 36.0), 0.0, clip, fa(theme::TEXT_DIM));
        *y += 66.0;

        // Кнопки «Разрешить» и «Блокировать»
        let gap = 8.0;
        let bw = (cw - gap) * 0.5;
        let bh = 34.0;
        let allow_r: R = [x0, *y, bw, bh];
        let deny_r: R = [x0 + bw + gap, *y, bw, bh];

        let allow_hit = PageInfoHit::AllowPending(req.id);
        let ahv = self.hover_anim(anim_id(40, req.id & 0xFF_FFFF, 0), allow_hit, dt);
        let aa = l.pin(TL, TL, allow_r[0], allow_r[1]);
        let ab = l.pin(TL, aa, allow_r[0] + allow_r[2], allow_r[1] + allow_r[3]);
        l.quad(
            Q::new(
                Place::new(allow_r, aa).far(ab, ab),
                fa(mix(with_alpha(theme::ACCENT_DIM, 0.82), theme::ACCENT, ahv * 0.55)),
                8.0,
            )
            .border(1.0, fa(with_alpha(theme::ACCENT, 0.55 + 0.35 * ahv)))
            .vclip(vc),
        );
        let alab = self.label(fs, lang.pick("Разрешить", "Allow"), 13.0, true);
        l.text(alab, aa, (allow_r[0] + bw * 0.5, allow_r[1] + bh * 0.5), 0.5, clip, fa([1.0, 1.0, 1.0, 0.96]));
        let ahr = vcut(allow_r, top, bottom);
        if ahr[3] > 0.0 {
            l.hit(ahr, allow_hit);
        }

        let deny_hit = PageInfoHit::DenyPending(req.id);
        let dhv = self.hover_anim(anim_id(40, req.id & 0xFF_FFFF, 1), deny_hit, dt);
        let da = l.pin(TL, TL, deny_r[0], deny_r[1]);
        let db = l.pin(BR, da, deny_r[0] + deny_r[2], deny_r[1] + deny_r[3]);
        l.quad(
            Q::new(
                Place::new(deny_r, da).far(db, db),
                fa(mix(theme::FIELD_BG, with_alpha(theme::CLOSE_RED, 0.25), dhv)),
                8.0,
            )
            .border(1.0, fa(mix(CARD_BORDER, with_alpha(ERR_RED, 0.65), dhv)))
            .vclip(vc),
        );
        let dlab = self.label(fs, lang.pick("Блокировать", "Block"), 13.0, false);
        l.text(dlab, da, (deny_r[0] + bw * 0.5, deny_r[1] + bh * 0.5), 0.5, clip, fa(mix(theme::TEXT, [1.0, 0.85, 0.87, 1.0], dhv)));
        let dhr = vcut(deny_r, top, bottom);
        if dhr[3] > 0.0 {
            l.hit(dhr, deny_hit);
        }
        *y += bh + 12.0;

        // Разделитель и переход к полным сведениям о странице
        self.draw_divider(l, px, pw, *y, vc, fade);
        *y += 8.0;
        self.draw_nav_row(
            fs,
            l,
            px,
            pw,
            *y,
            34.0,
            top,
            bottom,
            clip,
            vc,
            fade,
            dt,
            anim_id(41, 0, 0),
            PageInfoHit::OpenMainFromPrompt,
            security_icon(ctx.security),
            security_color(ctx.security),
            lang.pick("Все сведения о странице", "All page info"),
            None,
            ICON_CHEVRON,
        );
        *y += 34.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_main_view(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: &mut f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
        ctx: &PageInfoCtx<'_>,
        origin: Option<&str>,
    ) {
        let lang = ctx.lang;
        let fa = |c: Rgba| with_alpha(c, fade);

        // Если для вкладки висит активный запрос разрешения — показываем его сверху
        if let Some(req) = ctx.pending {
            let x0 = px + 12.0;
            let cw = pw - 24.0;
            let r: R = [x0, *y, cw, 78.0];
            if r[1] + r[3] > top && r[1] < bottom {
                let ra = l.pin(TL, TL, r[0], r[1]);
                let rb = l.pin(BR, ra, r[0] + r[2], r[1] + r[3]);
                l.quad(
                    Q::new(Place::new(r, ra).far(rb, rb), fa(with_alpha(theme::ACCENT_DIM, 0.25)), 9.0)
                        .border(1.0, fa(with_alpha(theme::ACCENT, 0.38)))
                        .vclip(vc),
                );
                let ic = self.label_of(fs, req.kind.icon(PermState::Allow), 13.5, Font::Icon);
                l.text(ic, ra, (r[0] + 18.0, r[1] + 21.0), 0.5, clip, fa(theme::ACCENT));
                let title = match lang {
                    Lang::Ru => format!("Запрос: {}", req.kind.title(lang)),
                    Lang::En => format!("Requested: {}", req.kind.title(lang)),
                };
                let tl = self.fit_label(fs, &title, 12.5, true, cw - 42.0);
                l.text(tl, ra, (r[0] + 34.0, r[1] + 21.0), 0.0, clip, fa(theme::TEXT));

                let bw = (cw - 24.0 - 8.0) * 0.5;
                let bh = 28.0;
                let by = r[1] + 40.0;
                let ar: R = [r[0] + 12.0, by, bw, bh];
                let dr: R = [r[0] + 12.0 + bw + 8.0, by, bw, bh];
                let ah = PageInfoHit::AllowPending(req.id);
                let dh = PageInfoHit::DenyPending(req.id);
                let ahv = self.hover_anim(anim_id(42, req.id & 0xFF_FFFF, 0), ah, dt);
                let dhv = self.hover_anim(anim_id(42, req.id & 0xFF_FFFF, 1), dh, dt);
                let aa = l.pin(ra, ra, ar[0], ar[1]);
                l.quad(
                    Q::new(
                        Place::new(ar, aa),
                        fa(mix(with_alpha(theme::ACCENT_DIM, 0.80), theme::ACCENT, ahv * 0.5)),
                        7.0,
                    )
                    .vclip(vc),
                );
                let al = self.label(fs, lang.pick("Разрешить", "Allow"), 12.0, true);
                l.text(al, aa, (ar[0] + bw * 0.5, ar[1] + bh * 0.5), 0.5, clip, fa([1.0; 4]));
                let ahr = vcut(ar, top, bottom);
                if ahr[3] > 0.0 {
                    l.hit(ahr, ah);
                }

                let da = l.pin(ra, ra, dr[0], dr[1]);
                l.quad(
                    Q::new(
                        Place::new(dr, da),
                        fa(mix(theme::FIELD_BG, with_alpha(theme::CLOSE_RED, 0.28), dhv)),
                        7.0,
                    )
                    .border(1.0, fa(CARD_BORDER))
                    .vclip(vc),
                );
                let dl = self.label(fs, lang.pick("Блокировать", "Block"), 12.0, false);
                l.text(dl, da, (dr[0] + bw * 0.5, dr[1] + bh * 0.5), 0.5, clip, fa(theme::TEXT));
                let dhr = vcut(dr, top, bottom);
                if dhr[3] > 0.0 {
                    l.hit(dhr, dh);
                }
            }
            *y += 86.0;
        }

        // Строка «Подключение защищено»
        let sec_col = security_color(ctx.security);
        let sec_text_col = match ctx.security {
            ConnectionSecurity::InsecureHttp => WARN_AMBER,
            ConnectionSecurity::CertError(_) => ERR_RED,
            _ => theme::TEXT,
        };
        self.draw_nav_row_colored(
            fs,
            l,
            px,
            pw,
            *y,
            40.0,
            top,
            bottom,
            clip,
            vc,
            fade,
            dt,
            anim_id(2, 0, 0),
            PageInfoHit::OpenConnection,
            security_icon(ctx.security),
            sec_col,
            ctx.security.title(lang),
            sec_text_col,
            None,
            ICON_CHEVRON,
        );
        *y += 40.0;

        // Разделитель
        self.draw_divider(l, px, pw, *y + 4.0, vc, fade);
        *y += 9.0;

        if let Some(orig) = origin {
            let visible = ctx.perms.visible_for_origin(orig);
            for perm in visible {
                let state = ctx.perms.get(orig, perm);
                self.draw_perm_toggle_row(
                    fs,
                    l,
                    px,
                    pw,
                    *y,
                    48.0,
                    top,
                    bottom,
                    clip,
                    vc,
                    fade,
                    dt,
                    perm,
                    state,
                    lang,
                );
                *y += 48.0;
            }

            if self.needs_reload {
                self.draw_reload_bar(fs, l, px, pw, *y + 4.0, top, bottom, clip, vc, fade, dt, lang);
                *y += 44.0;
            }

            // Кнопка «Сбросить все разрешения»
            let has_custom = ctx.perms.has_custom(orig);
            let br: R = [px + 12.0, *y + 4.0, pw - 24.0, 34.0];
            if br[1] + br[3] > top && br[1] < bottom {
                let ba = l.pin(TL, TL, br[0], br[1]);
                let bb = l.pin(BR, ba, br[0] + br[2], br[1] + br[3]);
                let hv = if has_custom {
                    self.hover_anim(anim_id(3, 0, 0), PageInfoHit::ResetAll, dt)
                } else {
                    0.0
                };
                if has_custom {
                    l.quad(
                        Q::new(
                            Place::new(br, ba).far(bb, bb),
                            fa(mix(CARD_BG, with_alpha(theme::HOVER, 1.8), hv)),
                            8.0,
                        )
                        .border(1.0, fa(mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.8), hv)))
                        .vclip(vc),
                    );
                }
                let txt = lang.pick("Сбросить все разрешения", "Reset all permissions");
                let lab = self.label(fs, txt, 12.5, false);
                let col = if has_custom {
                    mix(theme::TEXT, [1.0; 4], hv * 0.25)
                } else {
                    theme::TEXT_FAINT
                };
                l.text(lab, ba, (br[0] + br[2] * 0.5, br[1] + br[3] * 0.5), 0.5, clip, fa(col));
                if has_custom {
                    let hr = vcut(br, top, bottom);
                    if hr[3] > 0.0 {
                        l.hit(hr, PageInfoHit::ResetAll);
                    }
                }
            }
            *y += 42.0;
        } else {
            // Домашняя страница или локальный файл: пояснение вместо переключателей веб-разрешений
            let info = match ctx.security {
                ConnectionSecurity::LocalFile => lang.pick(
                    "Локальные файлы не используют сетевые разрешения.",
                    "Local files do not use website permissions.",
                ),
                _ => lang.pick(
                    "Откройте любой сайт, чтобы управлять его разрешениями и cookie.",
                    "Open any website to manage its permissions and cookies.",
                ),
            };
            let lines = self.wrap_lines(fs, info, 12.0, pw - 36.0);
            let mut ly = *y + 12.0;
            let a = l.pin(TL, TL, px + 18.0, ly);
            for lab in lines {
                l.text(lab, a, (px + 18.0, ly + 8.0), 0.0, clip, fa(theme::TEXT_DIM));
                ly += 17.0;
            }
            *y += 52.0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_connection_view(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: &mut f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        ctx: &PageInfoCtx<'_>,
        site_name: &str,
        origin: Option<&str>,
    ) {
        let lang = ctx.lang;
        let fa = |c: Rgba| with_alpha(c, fade);
        let x0 = px + 14.0;
        let cw = pw - 28.0;

        let desc_lines = self.wrap_lines(fs, ctx.security.description(lang), 12.0, cw - 28.0);
        let card_h = 46.0 + desc_lines.len() as f32 * 17.0 + 12.0;
        let cr: R = [x0, *y, cw, card_h];
        if cr[1] + cr[3] > top && cr[1] < bottom {
            let ca = l.pin(TL, TL, cr[0], cr[1]);
            let cb = l.pin(BR, ca, cr[0] + cr[2], cr[1] + cr[3]);
            let (bg, brd, col) = match ctx.security {
                ConnectionSecurity::Secure => (
                    with_alpha(GOOD_GREEN, 0.10),
                    with_alpha(GOOD_GREEN, 0.30),
                    GOOD_GREEN,
                ),
                ConnectionSecurity::InsecureHttp => (
                    with_alpha(WARN_AMBER, 0.11),
                    with_alpha(WARN_AMBER, 0.35),
                    WARN_AMBER,
                ),
                ConnectionSecurity::CertError(_) => (
                    with_alpha(ERR_RED, 0.12),
                    with_alpha(ERR_RED, 0.40),
                    ERR_RED,
                ),
                _ => (CARD_BG, CARD_BORDER, theme::TEXT_DIM),
            };
            l.quad(Q::new(Place::new(cr, ca).far(cb, cb), fa(bg), 10.0).border(1.0, fa(brd)).vclip(vc));
            let ic = self.label_of(fs, security_icon(ctx.security), 15.0, Font::Icon);
            l.text(ic, ca, (cr[0] + 20.0, cr[1] + 23.0), 0.5, clip, fa(col));
            let tl = self.fit_label(fs, ctx.security.title(lang), 13.5, true, cw - 48.0);
            l.text(tl, ca, (cr[0] + 36.0, cr[1] + 23.0), 0.0, clip, fa(theme::TEXT));

            let mut ly = cr[1] + 46.0;
            for lab in desc_lines {
                l.text(lab, ca, (cr[0] + 14.0, ly + 6.0), 0.0, clip, fa(theme::TEXT_DIM));
                ly += 17.0;
            }
        }
        *y += card_h + 12.0;

        // Таблица сведений
        let mut rows: Vec<(&str, String)> = vec![
            (lang.pick("Сайт", "Site"), site_name.to_string()),
            (lang.pick("Протокол", "Protocol"), ctx.security.protocol_label(lang).to_string()),
        ];
        if let Some(orig) = origin {
            rows.push((lang.pick("Источник", "Origin"), orig.to_string()));
        }
        if let ConnectionSecurity::CertError(err) = ctx.security {
            rows.push((lang.pick("Код ошибки", "Error code"), err.status.clone()));
            if let Some(subj) = &err.subject {
                rows.push((lang.pick("Сертификат", "Certificate"), subj.clone()));
            }
            if let Some(iss) = &err.issuer {
                rows.push((lang.pick("Издатель", "Issuer"), iss.clone()));
            }
        }

        let row_h = 42.0;
        let box_h = rows.len() as f32 * row_h;
        let mr: R = [x0, *y, cw, box_h];
        let ma = l.pin(TL, TL, mr[0], mr[1]);
        let mb = l.pin(BR, ma, mr[0] + mr[2], mr[1] + mr[3]);
        if mr[1] + mr[3] > top && mr[1] < bottom {
            l.quad(
                Q::new(Place::new(mr, ma).far(mb, mb), fa(CARD_BG), 10.0)
                    .border(1.0, fa(CARD_BORDER))
                    .vclip(vc),
            );
        }
        for (i, (k, v)) in rows.into_iter().enumerate() {
            let ry = mr[1] + i as f32 * row_h;
            if i > 0 && ry > top && ry < bottom {
                let da = l.pin(ma, ma, mr[0] + 12.0, ry);
                let db = l.pin(mb, da, mr[0] + mr[2] - 12.0, ry + 1.0);
                l.quad(Q::new(Place::new([mr[0] + 12.0, ry, mr[2] - 24.0, 1.0], da).far(db, db), fa(DIVIDER), 0.0).vclip(vc));
            }
            if ry + row_h > top && ry < bottom {
                let kl = self.label(fs, k, 11.0, false);
                l.text(kl, ma, (mr[0] + 14.0, ry + 13.0), 0.0, clip, fa(theme::TEXT_DIM));
                let vl = self.fit_label(fs, &v, 12.5, false, cw - 28.0);
                l.text(vl, ma, (mr[0] + 14.0, ry + 29.0), 0.0, clip, fa(theme::TEXT));
            }
        }
        *y += box_h + 4.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_site_settings_view(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: &mut f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
        ctx: &PageInfoCtx<'_>,
        origin: Option<&str>,
    ) {
        let lang = ctx.lang;
        let fa = |c: Rgba| with_alpha(c, fade);
        let seg_w = 138.0;
        let seg_h = 26.0;
        let seg_x = px + pw - 14.0 - seg_w;

        for perm in SitePermission::ALL {
            let state = origin.map_or(PermState::Default, |o| ctx.perms.get(o, perm));
            let ry = *y;
            let rh = 44.0;
            if ry + rh > top && ry < bottom {
                let ra = l.pin(TL, TL, px, ry);
                let rr = l.pin(BR, ra, px + pw, ry + rh);
                let mid = ry + rh * 0.5;

                let ic_col = perm_icon_color(state);
                let ic = self.label_of(fs, perm.icon(state), 13.5, Font::Icon);
                l.text(ic, ra, (px + 22.0, mid), 0.5, clip, fa(ic_col));

                let name_max_w = (seg_x - 8.0 - (px + 38.0)).max(50.0);
                let nl = self.fit_label(fs, perm.title(lang), 12.5, false, name_max_w);
                l.text(nl, ra, (px + 38.0, mid), 0.0, clip, fa(theme::TEXT));

                // 3-позиционный сегментный выбор: Авто | Разр. | Блок.
                let sr: R = [seg_x, mid - seg_h * 0.5, seg_w, seg_h];
                let sa = l.pin(rr, ra, sr[0], sr[1]);
                let sb = l.pin(rr, sa, sr[0] + sr[2], sr[1] + sr[3]);
                l.quad(
                    Q::new(Place::new(sr, sa).far(sb, sb), fa(theme::FIELD_BG), 7.0)
                        .border(1.0, fa(CARD_BORDER))
                        .vclip(vc),
                );
                let cell_w = (seg_w - 4.0) / 3.0;
                for (idx, st) in PermState::ALL.into_iter().enumerate() {
                    let cr: R = [sr[0] + 2.0 + idx as f32 * cell_w, sr[1] + 2.0, cell_w, seg_h - 4.0];
                    let ca = l.pin(sa, sa, cr[0], cr[1]);
                    let hit = PageInfoHit::SetPerm(perm, st);
                    let active = state == st;
                    let hv = self.hover_anim(anim_id(30, perm as u64, idx as u64), hit, dt);
                    let fill = if active {
                        match st {
                            PermState::Default => with_alpha(theme::HOVER, 2.2),
                            PermState::Allow => with_alpha(theme::ACCENT_DIM, 0.90),
                            PermState::Deny => with_alpha(theme::CLOSE_RED, 0.42),
                        }
                    } else if hv > 0.001 {
                        with_alpha(theme::HOVER, hv * 1.2)
                    } else {
                        [0.0; 4]
                    };
                    if fill[3] > 0.001 {
                        l.quad(Q::new(Place::new(cr, ca), fa(fill), 5.0).vclip(vc));
                    }
                    let tc = if active {
                        match st {
                            PermState::Deny => [1.0, 0.86, 0.88, 1.0],
                            _ => theme::TEXT,
                        }
                    } else {
                        mix(theme::TEXT_DIM, theme::TEXT, hv * 0.7)
                    };
                    let sl = self.label(fs, st.short_label(lang), 10.5, active);
                    l.text(sl, ca, (cr[0] + cr[2] * 0.5, cr[1] + cr[3] * 0.5), 0.5, clip, fa(tc));
                    let hr = vcut(cr, top, bottom);
                    if hr[3] > 0.0 {
                        l.hit(hr, hit);
                    }
                }
            }
            *y += rh;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_all_sites_view(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: &mut f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
        ctx: &PageInfoCtx<'_>,
    ) {
        let lang = ctx.lang;
        let fa = |c: Rgba| with_alpha(c, fade);
        let sites = ctx.perms.customized_sites();
        self.listed_sites = sites.iter().map(|(o, _)| o.clone()).collect();

        if sites.is_empty() {
            let msg = lang.pick(
                "Нет сайтов с изменёнными разрешениями",
                "No sites with custom permissions yet",
            );
            let lines = self.wrap_lines(fs, msg, 12.5, pw - 40.0);
            let mut ly = *y + 28.0;
            let a = l.pin(TL, TL, px + pw * 0.5, ly);
            for lab in lines {
                l.text(lab, a, (px + pw * 0.5, ly), 0.5, clip, fa(theme::TEXT_DIM));
                ly += 18.0;
            }
            *y += 88.0;
            return;
        }

        for (idx, (orig, count)) in sites.into_iter().enumerate() {
            let ry = *y;
            let rh = 50.0;
            if ry + rh > top && ry < bottom {
                let r: R = [px + 10.0, ry + 2.0, pw - 20.0, rh - 4.0];
                let ra = l.pin(TL, TL, r[0], r[1]);
                let rb = l.pin(BR, ra, r[0] + r[2], r[1] + r[3]);
                l.quad(
                    Q::new(Place::new(r, ra).far(rb, rb), fa(CARD_BG), 8.0)
                        .border(1.0, fa(CARD_BORDER))
                        .vclip(vc),
                );
                let btn_w = 78.0;
                let btn_h = 26.0;
                let btn_r: R = [r[0] + r[2] - btn_w - 8.0, r[1] + (r[3] - btn_h) * 0.5, btn_w, btn_h];
                let hit = PageInfoHit::ResetListedSite(idx);
                let hv = self.hover_anim(anim_id(35, idx as u64, 0), hit, dt);
                let ba = l.pin(rb, ra, btn_r[0], btn_r[1]);
                l.quad(
                    Q::new(
                        Place::new(btn_r, ba),
                        fa(mix(theme::FIELD_BG, with_alpha(theme::CLOSE_RED, 0.28), hv)),
                        6.0,
                    )
                    .border(1.0, fa(mix(CARD_BORDER, with_alpha(ERR_RED, 0.6), hv)))
                    .vclip(vc),
                );
                let bl = self.label(fs, lang.pick("Сбросить", "Reset"), 11.5, false);
                l.text(
                    bl,
                    ba,
                    (btn_r[0] + btn_w * 0.5, btn_r[1] + btn_h * 0.5),
                    0.5,
                    clip,
                    fa(mix(theme::TEXT_DIM, [1.0, 0.86, 0.88, 1.0], hv)),
                );
                let hr = vcut(btn_r, top, bottom);
                if hr[3] > 0.0 {
                    l.hit(hr, hit);
                }

                let text_w = (btn_r[0] - 10.0 - (r[0] + 12.0)).max(60.0);
                let name = display_site_name(&orig, lang);
                let nl = self.fit_label(fs, &name, 13.0, false, text_w);
                l.text(nl, ra, (r[0] + 12.0, r[1] + 15.0), 0.0, clip, fa(theme::TEXT));
                let sub = format_perm_count(count, lang);
                let sl = self.fit_label(fs, &sub, 11.0, false, text_w);
                l.text(sl, ra, (r[0] + 12.0, r[1] + 32.0), 0.0, clip, fa(theme::TEXT_DIM));
            }
            *y += rh;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_footer(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        mut y: f32,
        fade: f32,
        dt: f32,
        ctx: &PageInfoCtx<'_>,
        origin: Option<&str>,
    ) {
        let lang = ctx.lang;
        let fa = |c: Rgba| with_alpha(c, fade);
        let f_top = l.pin(TL, BR, px, y);
        let f_clip = Place::new([px, y, pw, 220.0], f_top).far(BR, BR);

        self.draw_divider_at(l, f_top, px, pw, y + 4.0, fade);
        y += 9.0;

        match self.view {
            PageInfoView::Main => {
                let cookie_sub = origin.map(|_| format_cookie_summary(ctx.cookies, ctx.url, lang));
                let cookie_h = if cookie_sub.is_some() { 48.0 } else { 42.0 };
                self.draw_nav_row(
                    fs,
                    l,
                    px,
                    pw,
                    y,
                    cookie_h,
                    y,
                    y + cookie_h,
                    f_clip,
                    None,
                    fade,
                    dt,
                    anim_id(4, 0, 0),
                    PageInfoHit::OpenCookies,
                    ICON_COOKIES,
                    theme::TEXT_DIM,
                    lang.pick("Файлы cookie и данные сайтов", "Cookies and site data"),
                    cookie_sub.as_deref(),
                    ICON_CHEVRON,
                );
                y += cookie_h;

                self.draw_nav_row(
                    fs,
                    l,
                    px,
                    pw,
                    y,
                    40.0,
                    y,
                    y + 40.0,
                    f_clip,
                    None,
                    fade,
                    dt,
                    anim_id(4, 1, 0),
                    PageInfoHit::OpenSiteSettings,
                    ICON_SETTINGS,
                    theme::TEXT_DIM,
                    lang.pick("Настройки сайтов", "Site settings"),
                    None,
                    ICON_OPEN_EXT,
                );
            }
            PageInfoView::SiteSettings => {
                if self.needs_reload {
                    self.draw_reload_bar(fs, l, px, pw, y + 2.0, y, y + 42.0, f_clip, None, fade, dt, lang);
                    y += 44.0;
                }
                if origin.is_some_and(|o| ctx.perms.has_custom(o)) {
                    let br: R = [px + 12.0, y + 2.0, pw - 24.0, 32.0];
                    let ba = l.pin(TL, BR, br[0], br[1]);
                    let bb = l.pin(BR, ba, br[0] + br[2], br[1] + br[3]);
                    let hv = self.hover_anim(anim_id(4, 2, 0), PageInfoHit::ResetAll, dt);
                    l.quad(
                        Q::new(
                            Place::new(br, ba).far(bb, bb),
                            fa(mix(CARD_BG, with_alpha(theme::HOVER, 1.8), hv)),
                            8.0,
                        )
                        .border(1.0, fa(mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.8), hv))),
                    );
                    let ic = self.label_of(fs, ICON_RESET, 11.5, Font::Icon);
                    let txt = self.label(fs, lang.pick("Сбросить все разрешения", "Reset all permissions"), 12.0, false);
                    let total_w = self.text_w(ic) + 6.0 + self.text_w(txt);
                    let sx = br[0] + (br[2] - total_w) * 0.5;
                    let mid = br[1] + br[3] * 0.5;
                    l.text(ic, ba, (sx + self.text_w(ic) * 0.5, mid), 0.5, f_clip, fa(mix(theme::TEXT_DIM, theme::TEXT, hv)));
                    l.text(txt, ba, (sx + self.text_w(ic) + 6.0, mid), 0.0, f_clip, fa(mix(theme::TEXT, [1.0; 4], hv * 0.2)));
                    l.hit(br, PageInfoHit::ResetAll);
                    y += 38.0;
                }
                let sites_n = ctx.perms.customized_sites().len();
                if sites_n > 0 {
                    let title = match lang {
                        Lang::Ru => format!("Все сайты с разрешениями ({sites_n})"),
                        Lang::En => format!("All sites with permissions ({sites_n})"),
                    };
                    self.draw_nav_row(
                        fs,
                        l,
                        px,
                        pw,
                        y,
                        38.0,
                        y,
                        y + 38.0,
                        f_clip,
                        None,
                        fade,
                        dt,
                        anim_id(4, 3, 0),
                        PageInfoHit::OpenAllSites,
                        ICON_INFO,
                        theme::TEXT_DIM,
                        &title,
                        None,
                        ICON_CHEVRON,
                    );
                    y += 38.0;
                }
                self.draw_nav_row(
                    fs,
                    l,
                    px,
                    pw,
                    y,
                    40.0,
                    y,
                    y + 40.0,
                    f_clip,
                    None,
                    fade,
                    dt,
                    anim_id(4, 4, 0),
                    PageInfoHit::OpenPrivacySettings,
                    ICON_SETTINGS,
                    theme::TEXT_DIM,
                    lang.pick("Параметры приватности", "Privacy settings"),
                    None,
                    ICON_OPEN_EXT,
                );
            }
            PageInfoView::AllSites => {
                self.draw_nav_row(
                    fs,
                    l,
                    px,
                    pw,
                    y,
                    40.0,
                    y,
                    y + 40.0,
                    f_clip,
                    None,
                    fade,
                    dt,
                    anim_id(4, 5, 0),
                    PageInfoHit::OpenPrivacySettings,
                    ICON_SETTINGS,
                    theme::TEXT_DIM,
                    lang.pick("Параметры приватности", "Privacy settings"),
                    None,
                    ICON_OPEN_EXT,
                );
            }
            PageInfoView::Prompt | PageInfoView::Connection => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_perm_toggle_row(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: f32,
        h: f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
        perm: SitePermission,
        state: PermState,
        lang: Lang,
    ) {
        let hit = PageInfoHit::TogglePerm(perm);
        let on = state.is_toggle_on(perm);
        let t = self.anim(anim_id(10, perm as u64, 0), on as u8 as f32, NORMAL, dt);
        let hv = self.hover_anim(anim_id(10, perm as u64, 1), hit, dt);
        if y + h <= top || y >= bottom {
            return;
        }
        let fa = |c: Rgba| with_alpha(c, fade);
        let r: R = [px + 6.0, y + 1.0, pw - 12.0, h - 2.0];
        let ra = l.pin(TL, TL, r[0], r[1]);
        let rb = l.pin(BR, ra, r[0] + r[2], r[1] + r[3]);
        if hv > 0.001 {
            l.quad(Q::new(Place::new(r, ra).far(rb, rb), fa(with_alpha(theme::HOVER, hv * 1.15)), 8.0).vclip(vc));
        }

        let mid = r[1] + r[3] * 0.5;
        let ic = self.label_of(fs, perm.icon(state), 14.0, Font::Icon);
        l.text(ic, ra, (px + 22.0, mid), 0.5, clip, fa(perm_icon_color(state)));

        let toggle_w = 40.0;
        let toggle_h = 22.0;
        let toggle_right = px + pw - 16.0;
        let text_max_w = (toggle_right - toggle_w - 12.0 - (px + 42.0)).max(60.0);

        let title = self.fit_label(fs, perm.title(lang), 13.5, false, text_max_w);
        l.text(title, ra, (px + 42.0, r[1] + 15.0), 0.0, clip, fa(theme::TEXT));

        let sub_txt = state.subtitle(perm, lang);
        let sub_col = match state {
            PermState::Allow => mix(theme::ACCENT, theme::TEXT, 0.25),
            PermState::Deny => WARN_AMBER,
            PermState::Default => theme::TEXT_DIM,
        };
        let sub = self.fit_label(fs, sub_txt, 11.5, false, text_max_w);
        l.text(sub, ra, (px + 42.0, r[1] + 32.0), 0.0, clip, fa(sub_col));

        // Переключатель Violet (40×22)
        let tr: R = [toggle_right - toggle_w, mid - toggle_h * 0.5, toggle_w, toggle_h];
        let ta = l.pin(rb, ra, tr[0], tr[1]);
        let tb = l.pin(rb, ta, toggle_right, tr[1] + toggle_h);
        let off = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
        let on_c = mix(theme::ACCENT, theme::TEXT, hv * 0.12);
        l.quad(
            Q::new(Place::new(tr, ta).far(tb, tb), fa(mix(off, on_c, t)), toggle_h * 0.5)
                .border(1.0, fa(with_alpha(theme::ACCENT_DIM, 1.0 - t)))
                .vclip(vc),
        );
        let k = 14.0;
        let ky = mid - k * 0.5;
        let k_off = l.pin(ta, ta, tr[0] + 4.0, ky);
        let k_on = l.pin(tb, ta, toggle_right - 4.0 - k, ky);
        let kn = l.tween(k_off, k_on, t, false);
        l.quad(
            Q::new(Place::new([l.x(kn), ky, k, k], kn), fa(mix(theme::TEXT_DIM, [1.0; 4], t)), k * 0.5)
                .vclip(vc),
        );

        let hr = vcut(r, top, bottom);
        if hr[3] > 0.0 {
            l.hit(hr, hit);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_reload_bar(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
        lang: Lang,
    ) {
        let r: R = [px + 12.0, y, pw - 24.0, 36.0];
        if r[1] + r[3] <= top || r[1] >= bottom {
            return;
        }
        let fa = |c: Rgba| with_alpha(c, fade);
        let ra = l.pin(TL, TL, r[0], r[1]);
        let rb = l.pin(BR, ra, r[0] + r[2], r[1] + r[3]);
        l.quad(
            Q::new(Place::new(r, ra).far(rb, rb), fa(with_alpha(theme::ACCENT_DIM, 0.28)), 8.0)
                .border(1.0, fa(with_alpha(theme::ACCENT, 0.35)))
                .vclip(vc),
        );
        let btn_lab = self.label(fs, lang.pick("Обновить", "Reload"), 11.5, true);
        let bw = self.text_w(btn_lab) + 28.0;
        let bh = 24.0;
        let br: R = [r[0] + r[2] - bw - 6.0, r[1] + 6.0, bw, bh];
        let ba = l.pin(rb, ra, br[0], br[1]);
        let hv = self.hover_anim(anim_id(12, 0, 0), PageInfoHit::ReloadTab, dt);
        l.quad(
            Q::new(
                Place::new(br, ba),
                fa(mix(with_alpha(theme::ACCENT_DIM, 0.78), theme::ACCENT, hv * 0.5)),
                6.0,
            )
            .vclip(vc),
        );
        let ic = self.label_of(fs, ICON_RELOAD, 10.5, Font::Icon);
        l.text(ic, ba, (br[0] + 12.0, br[1] + bh * 0.5), 0.5, clip, fa([1.0; 4]));
        l.text(btn_lab, ba, (br[0] + 22.0, br[1] + bh * 0.5), 0.0, clip, fa([1.0; 4]));
        let hr = vcut(br, top, bottom);
        if hr[3] > 0.0 {
            l.hit(hr, PageInfoHit::ReloadTab);
        }

        let tw = (br[0] - 8.0 - (r[0] + 10.0)).max(60.0);
        let msg = self.fit_label(
            fs,
            lang.pick("Обновите, чтобы применить", "Reload to apply changes"),
            11.5,
            false,
            tw,
        );
        l.text(msg, ra, (r[0] + 10.0, r[1] + r[3] * 0.5), 0.0, clip, fa(theme::TEXT));
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_nav_row(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: f32,
        h: f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
        anim_key: u64,
        hit: PageInfoHit,
        left_icon: &str,
        left_color: Rgba,
        title: &str,
        sub: Option<&str>,
        right_icon: &str,
    ) {
        self.draw_nav_row_colored(
            fs,
            l,
            px,
            pw,
            y,
            h,
            top,
            bottom,
            clip,
            vc,
            fade,
            dt,
            anim_key,
            hit,
            left_icon,
            left_color,
            title,
            theme::TEXT,
            sub,
            right_icon,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_nav_row_colored(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: f32,
        h: f32,
        top: f32,
        bottom: f32,
        clip: Place,
        vc: Option<(usize, usize)>,
        fade: f32,
        dt: f32,
        anim_key: u64,
        hit: PageInfoHit,
        left_icon: &str,
        left_color: Rgba,
        title: &str,
        title_color: Rgba,
        sub: Option<&str>,
        right_icon: &str,
    ) {
        let hv = self.hover_anim(anim_key, hit, dt);
        if y + h <= top || y >= bottom {
            return;
        }
        let fa = |c: Rgba| with_alpha(c, fade);
        let r: R = [px + 6.0, y + 1.0, pw - 12.0, h - 2.0];
        let ra = l.pin(TL, TL, r[0], r[1]);
        let rb = l.pin(BR, ra, r[0] + r[2], r[1] + r[3]);
        if hv > 0.001 {
            l.quad(
                Q::new(Place::new(r, ra).far(rb, rb), fa(with_alpha(theme::HOVER, hv * 1.25)), 8.0)
                    .vclip(vc),
            );
        }
        let mid = r[1] + r[3] * 0.5;
        let li = self.label_of(fs, left_icon, 14.0, Font::Icon);
        l.text(li, ra, (px + 22.0, mid), 0.5, clip, fa(mix(left_color, theme::TEXT, hv * 0.35)));

        let ri = self.label_of(fs, right_icon, 11.0, Font::Icon);
        l.text(ri, rb, (px + pw - 20.0, mid), 0.5, clip, fa(mix(theme::TEXT_FAINT, theme::TEXT_DIM, hv)));

        let text_w = (px + pw - 34.0 - (px + 42.0)).max(60.0);
        if let Some(sub_txt) = sub {
            let tl = self.fit_label(fs, title, 13.0, false, text_w);
            l.text(tl, ra, (px + 42.0, r[1] + 15.0), 0.0, clip, fa(title_color));
            let sl = self.fit_label(fs, sub_txt, 11.0, false, text_w);
            l.text(sl, ra, (px + 42.0, r[1] + 32.0), 0.0, clip, fa(theme::TEXT_DIM));
        } else {
            let tl = self.fit_label(fs, title, 13.0, false, text_w);
            l.text(tl, ra, (px + 42.0, mid), 0.0, clip, fa(title_color));
        }

        let hr = vcut(r, top, bottom);
        if hr[3] > 0.0 {
            l.hit(hr, hit);
        }
    }

    fn draw_divider(
        &self,
        l: &mut Lay<PageInfoHit>,
        px: f32,
        pw: f32,
        y: f32,
        vc: Option<(usize, usize)>,
        fade: f32,
    ) {
        let a = l.pin(TL, TL, px + 10.0, y);
        let b = l.pin(BR, a, px + pw - 10.0, y + 1.0);
        l.quad(
            Q::new(Place::new([px + 10.0, y, pw - 20.0, 1.0], a).far(b, b), with_alpha(DIVIDER, fade), 0.0)
                .vclip(vc),
        );
    }

    fn draw_divider_at(
        &self,
        l: &mut Lay<PageInfoHit>,
        yp: usize,
        px: f32,
        pw: f32,
        y: f32,
        fade: f32,
    ) {
        let a = l.pin(TL, yp, px + 10.0, y);
        let b = l.pin(BR, a, px + pw - 10.0, y + 1.0);
        l.quad(Q::new(
            Place::new([px + 10.0, y, pw - 20.0, 1.0], a).far(b, b),
            with_alpha(DIVIDER, fade),
            0.0,
        ));
    }

    /// Преобразует раскладку в физические пиксели и возвращает область слоя с тенью.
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

fn security_icon(sec: &ConnectionSecurity) -> &'static str {
    match sec {
        ConnectionSecurity::Secure => ICON_LOCK,
        ConnectionSecurity::InsecureHttp | ConnectionSecurity::CertError(_) => ICON_WARN,
        ConnectionSecurity::LocalFile | ConnectionSecurity::Internal => ICON_INFO,
    }
}

fn security_color(sec: &ConnectionSecurity) -> Rgba {
    match sec {
        ConnectionSecurity::Secure => GOOD_GREEN,
        ConnectionSecurity::InsecureHttp => WARN_AMBER,
        ConnectionSecurity::CertError(_) => ERR_RED,
        ConnectionSecurity::LocalFile | ConnectionSecurity::Internal => theme::TEXT_DIM,
    }
}

fn perm_icon_color(state: PermState) -> Rgba {
    match state {
        PermState::Allow => theme::ACCENT,
        PermState::Deny => WARN_AMBER,
        PermState::Default => theme::TEXT_DIM,
    }
}

fn ru_plural<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let m100 = n % 100;
    let m10 = n % 10;
    if (11..=14).contains(&m100) {
        many
    } else if m10 == 1 {
        one
    } else if (2..=4).contains(&m10) {
        few
    } else {
        many
    }
}

fn format_perm_count(n: usize, lang: Lang) -> String {
    match lang {
        Lang::Ru => format!("{n} {}", ru_plural(n, "разрешение", "разрешения", "разрешений")),
        Lang::En => {
            if n == 1 {
                "1 permission".to_string()
            } else {
                format!("{n} permissions")
            }
        }
    }
}

fn format_cookie_summary(store: &CookieStore, url: &str, lang: Lang) -> String {
    let policy: Option<CookiePolicy> =
        crate::cookies::extract_host(url).and_then(|h| store.rules.policy_for_domain(&h));
    let count = store.for_url(url).len();
    let base = if store.loading && store.items.is_empty() {
        lang.pick("Загрузка cookie…", "Loading cookies…").to_string()
    } else if count > 0 {
        match lang {
            Lang::Ru => format!("{count} {}", ru_plural(count, "файл cookie", "файла cookie", "файлов cookie")),
            Lang::En => {
                if count == 1 {
                    "1 cookie".to_string()
                } else {
                    format!("{count} cookies")
                }
            }
        }
    } else if !store.items.is_empty() {
        lang.pick("Нет cookie для этого сайта", "No cookies for this site").to_string()
    } else {
        lang.pick("Настройки cookie этого сайта", "Cookie settings for this site").to_string()
    };
    match policy {
        Some(pol) => format!("{base} · {}", pol.badge(lang)),
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx;
    use crate::site_permissions::CertErrorInfo;

    #[test]
    fn all_page_info_and_permission_icons_render_non_empty() {
        let mut fs = gfx::make_font_system();
        let fixed_icons = [
            ICON_LOCK,
            ICON_WARN,
            ICON_INFO,
            ICON_BACK,
            ICON_CHEVRON,
            ICON_OPEN_EXT,
            ICON_RESET,
            ICON_RELOAD,
            ICON_CLEAR,
            ICON_COOKIES,
            ICON_SETTINGS,
        ];
        for ic in fixed_icons {
            let l = Label::icon(&mut fs, 14.0, ic, 1.0);
            assert!(l.width() > 0.5, "icon {:?} rendered with zero width", ic);
        }
        for perm in SitePermission::ALL {
            for state in PermState::ALL {
                let ic = perm.icon(state);
                let l = Label::icon(&mut fs, 14.0, ic, 1.0);
                assert!(l.width() > 0.5, "permission {:?} icon {:?} rendered with zero width", perm, ic);
            }
        }
    }

    #[test]
    fn all_views_render_without_text_clipping_and_expose_hits() {
        let mut fs = gfx::make_font_system();
        let mut ui = PageInfoUi::new();
        let mut perms = SitePermissions::empty();
        perms.set_in_memory("https://www.youtube.com", SitePermission::Notifications, PermState::Allow);
        perms.set_in_memory("https://www.youtube.com", SitePermission::Sound, PermState::Deny);
        let cookies = CookieStore::new();
        let url = "https://www.youtube.com/watch?v=123";
        let req = PendingPermissionRequest {
            id: 42,
            tab_id: 1,
            origin: "https://www.youtube.com".into(),
            site_name: "youtube.com".into(),
            kind: SitePermission::Microphone,
            is_user_initiated: true,
        };

        let collect_hits = |ui: &PageInfoUi| -> Vec<PageInfoHit> {
            let mut hits = Vec::new();
            for y in (80..700).step_by(4) {
                for x in (110..480).step_by(6) {
                    let h = ui.hit((x as f32, y as f32));
                    if h.clickable() && !hits.contains(&h) {
                        hits.push(h);
                    }
                }
            }
            hits
        };

        for lang in Lang::ALL {
            for view in [
                PageInfoView::Main,
                PageInfoView::Prompt,
                PageInfoView::Connection,
                PageInfoView::SiteSettings,
                PageInfoView::AllSites,
            ] {
                ui.open_view(view, Some(1.0));
                if view == PageInfoView::Main {
                    ui.needs_reload = true;
                }
                let sec = if view == PageInfoView::Connection {
                    ConnectionSecurity::CertError(CertErrorInfo {
                        host: "www.youtube.com".into(),
                        status: "CERT_EXPIRED".into(),
                        subject: Some("CN=youtube.com".into()),
                        issuer: Some("CN=Test CA".into()),
                    })
                } else {
                    ConnectionSecurity::Secure
                };
                let ctx = PageInfoCtx {
                    url,
                    security: &sec,
                    perms: &perms,
                    cookies: &cookies,
                    pending: (view == PageInfoView::Prompt).then_some(&req),
                    pending_count: usize::from(view == PageInfoView::Prompt),
                    lang,
                    anchor: (122.0, 80.0),
                    win: (1280.0, 800.0),
                };
                ui.update(&mut fs, 1.0, 0.016, &ctx);
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                let bounds = ui.build(&mut bg, &mut texts);
                assert!(bounds[2] > 200 && bounds[3] > 100);
                for t in &texts {
                    assert!(
                        t.x + t.label.width() <= t.clip[2] + 1.5,
                        "clipped text in {view:?} ({lang:?}): right={} > clip={}",
                        t.x + t.label.width(),
                        t.clip[2]
                    );
                }
                let hits = collect_hits(&ui);
                match view {
                    PageInfoView::Main => {
                        assert!(hits.contains(&PageInfoHit::OpenConnection));
                        assert!(hits.contains(&PageInfoHit::TogglePerm(SitePermission::Notifications)));
                        assert!(hits.contains(&PageInfoHit::TogglePerm(SitePermission::Microphone)));
                        assert!(hits.contains(&PageInfoHit::TogglePerm(SitePermission::Sound)));
                        assert!(hits.contains(&PageInfoHit::ResetAll));
                        assert!(hits.contains(&PageInfoHit::ReloadTab));
                        assert!(hits.contains(&PageInfoHit::OpenCookies));
                        assert!(hits.contains(&PageInfoHit::OpenSiteSettings));
                    }
                    PageInfoView::Prompt => {
                        assert!(hits.contains(&PageInfoHit::AllowPending(42)));
                        assert!(hits.contains(&PageInfoHit::DenyPending(42)));
                        assert!(hits.contains(&PageInfoHit::DismissPending(42)));
                        assert!(hits.contains(&PageInfoHit::OpenMainFromPrompt));
                    }
                    PageInfoView::Connection => {
                        assert!(hits.contains(&PageInfoHit::Back));
                        assert!(hits.contains(&PageInfoHit::Close));
                    }
                    PageInfoView::SiteSettings => {
                        assert!(hits.contains(&PageInfoHit::Back));
                        assert!(hits.contains(&PageInfoHit::SetPerm(SitePermission::Notifications, PermState::Allow)));
                        assert!(hits.contains(&PageInfoHit::OpenAllSites));
                        assert!(hits.contains(&PageInfoHit::OpenPrivacySettings));
                        assert!(ui.scroll_max > 0.5, "SiteSettings should scroll cleanly");
                        assert!(ui.scroll_at((200.0, 200.0), 120.0));
                    }
                    PageInfoView::AllSites => {
                        assert!(hits.contains(&PageInfoHit::ResetListedSite(0)));
                        assert!(hits.contains(&PageInfoHit::OpenPrivacySettings));
                    }
                }
            }
        }
    }

    #[test]
    fn toggle_reset_cookies_and_escape_actions_work() {
        let mut ui = PageInfoUi::new();
        let mut perms = SitePermissions::empty();
        let url = "https://www.youtube.com/watch?v=1";

        ui.open_view(PageInfoView::Main, Some(1.0));
        assert_eq!(
            ui.apply_hit(PageInfoHit::TogglePerm(SitePermission::Microphone), url, &perms),
            PageInfoAction::SetPermission {
                origin: "https://www.youtube.com".into(),
                perm: SitePermission::Microphone,
                state: PermState::Allow,
            }
        );
        assert!(ui.needs_reload);

        perms.set_in_memory("https://www.youtube.com", SitePermission::Microphone, PermState::Allow);
        assert_eq!(
            ui.apply_hit(PageInfoHit::ResetAll, url, &perms),
            PageInfoAction::ResetOrigin("https://www.youtube.com".into())
        );

        assert_eq!(
            ui.apply_hit(PageInfoHit::OpenCookies, url, &perms),
            PageInfoAction::OpenCookiesForSite
        );

        // Переход в Connection → Esc возвращает в Main → Esc закрывает
        ui.apply_hit(PageInfoHit::OpenConnection, url, &perms);
        assert_eq!(ui.view, PageInfoView::Connection);
        assert_eq!(ui.handle_escape(None), PageInfoAction::None);
        assert_eq!(ui.view, PageInfoView::Main);
        assert_eq!(ui.handle_escape(None), PageInfoAction::Close);
        assert!(!ui.is_open());
    }
}
