//! Окно истории посещений: модальная панель поверх размытого браузера,
//! по стилю, физике и пиксельной привязке единая с «Параметрами», «Расширениями»,
//! «Паролями» и «Cookie». Открывается по `Ctrl + H`, кнопкой на панели инструментов
//! или из «Параметры → Приватность».

use std::time::Duration;

use glyphon::FontSystem;

use crate::anim::FAST;
use crate::browser;
use crate::gfx::{Quad, Text};
use crate::history::{
    ClearRange, HistoryStore, SiteGroup, format_day_heading, format_pages_count, format_short_when,
    format_visits_count, normalize_exclusion_domain, now_unix_secs, unix_to_local_datetime,
};
use crate::hotkeys::{self, Action};
use crate::i18n::{self, Lang};
use crate::panel::{
    ChromeCfg, ChromeGeom, Font, ICON_CLEAR, Lay, ListGeom, MenuKind, Panel, Place, Q, R, SIDE, TL,
    anim_id, vcut,
};
use crate::settings::HistoryDisplayScope;
use crate::theme::{self, Rgba, mix, with_alpha};

const SECTION_COUNT: usize = 5;
const SEC_ALL: usize = 0;
const SEC_CLOSED: usize = 1;
const SEC_SITES: usize = 2;
const SEC_EXCLUSIONS: usize = 3;
const SEC_CLEANUP: usize = 4;

fn section_titles(lang: Lang) -> [&'static str; SECTION_COUNT] {
    lang.pick(
        ["Вся история", "Закрытые", "По сайтам", "Исключения", "Очистка"],
        ["All history", "Closed tabs", "By site", "Exclusions", "Cleanup"],
    )
}

const ICON_COPY: &str = "\u{E8C8}";
const ICON_TRASH: &str = "\u{E74D}";
const ICON_CHEVRON_RIGHT: &str = "\u{E76C}";
const ICON_CHECK: &str = "\u{E73E}";

const ENTRY_ROW_H: f32 = 58.0;
const SITE_ROW_H: f32 = 60.0;
const GROUP_HEAD_H: f32 = 26.0;
const GROUP_GAP: f32 = 14.0;
const DOMAIN_MAX: usize = 256;
const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.028];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.06];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.05];
const WARN_AMBER: Rgba = [0.95, 0.74, 0.34, 1.0];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistoryInputTarget {
    Search,
    ExcludeDomain,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HistoryHit {
    None,
    Outside,
    Panel,
    Section(usize),
    SwitchMenu(MenuKind),
    SearchBox,
    ClearSearch,
    CloseNotice,
    EnableRecording,
    ToggleShowAll,
    // Кнопки шапки
    HeaderGoCleanup,
    HeaderClearClosed,
    Back,
    // Поле ввода
    Input(HistoryInputTarget),
    // Строки истории (id записи в HistoryStore::entries)
    OpenEntry(u64),
    CopyEntry(u64),
    DeleteEntry(u64),
    // Недавно закрытые вкладки (id в HistoryStore::closed_tabs)
    ReopenClosed(u64),
    CopyClosed(u64),
    RemoveClosed(u64),
    // По сайтам (индекс в HistoryUi::domain_cache)
    OpenDomain(usize),
    DeleteDomain(usize),
    DeleteSelectedDomain,
    ToggleExcludeSelectedDomain,
    // Исключения (индекс в HistoryUi::exclusion_cache)
    ExcludeFillCurrent,
    ExcludeTogglePurge,
    ExcludeAdd,
    PurgeExclusion(usize),
    RemoveExclusion(usize),
    // Очистка
    ClearRange(ClearRange),
    OpenPrivacySettings,
}

impl HistoryHit {
    pub fn clickable(self) -> bool {
        !matches!(self, HistoryHit::None | HistoryHit::Outside | HistoryHit::Panel)
    }

    pub fn is_text_input(self) -> bool {
        matches!(self, HistoryHit::SearchBox | HistoryHit::Input(_))
    }
}

/// Команда высокого уровня для `main.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryAction {
    None,
    ClearNotice,
    SetError(String),
    EnableRecording,
    OpenUrl { url: String, background: bool },
    CopyUrl(String),
    DeleteEntry(u64),
    ReopenClosed { id: u64, background: bool },
    RemoveClosed(u64),
    ClearClosed,
    DeleteDomain(String),
    AddExclusion { domain: String, purge_existing: bool },
    RemoveExclusion(String),
    PurgeExclusion(String),
    ClearRange(ClearRange),
    OpenPrivacySettings,
    SwitchMenu(MenuKind),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConfirmOp {
    ClearClosed,
    Domain(String),
    PurgeExclusion(String),
    ClearRange(ClearRange),
}

pub struct HistoryUi {
    p: Panel<HistoryHit>,
    pub focus: HistoryInputTarget,
    /// Домен, открытый из раздела «По сайтам» для детального просмотра.
    pub selected_domain: Option<String>,
    /// Поле ввода домена в разделе «Исключения».
    pub exclude_input: String,
    /// Флажок «Также удалить уже сохранённые записи» при добавлении исключения.
    pub exclude_purge_existing: bool,
    /// Подтверждение разрушительного действия в 2 клика.
    pub confirm: Option<ConfirmOp>,
    /// Временное снятие фильтра «Только сегодняшние / последние N» до закрытия окна.
    pub show_all_override: bool,
    /// Кэш доменов последнего кадра для маппинга `HistoryHit::*(usize)`.
    domain_cache: Vec<String>,
    /// Кэш исключений последнего кадра для маппинга `HistoryHit::*(usize)`.
    exclusion_cache: Vec<String>,
}

impl HistoryUi {
    pub fn new() -> Self {
        Self {
            p: Panel::new(HistoryHit::None),
            focus: HistoryInputTarget::Search,
            selected_domain: None,
            exclude_input: String::new(),
            exclude_purge_existing: false,
            confirm: None,
            show_all_override: false,
            domain_cache: Vec::new(),
            exclusion_cache: Vec::new(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.p.open
    }

    pub fn section(&self) -> usize {
        self.p.section
    }

    pub fn hover(&self) -> HistoryHit {
        self.p.hover
    }

    pub fn set_hover(&mut self, h: HistoryHit) {
        self.p.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<HistoryHit>) {
        self.p.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<HistoryHit> {
        self.p.pressed.take()
    }

    pub fn blur(&self) -> f32 {
        self.p.blur()
    }

    pub fn alpha(&self) -> f32 {
        self.p.alpha()
    }

    pub fn show_value(&self) -> f32 {
        self.p.show_value()
    }

    pub fn dim(&self) -> Rgba {
        self.p.dim()
    }

    pub fn finished_closing(&self) -> bool {
        self.p.finished_closing()
    }

    pub fn set_max_height(&mut self, max_h: f32) {
        self.p.set_max_height(max_h);
    }

    pub fn snap_closed(&mut self) {
        self.selected_domain = None;
        self.confirm = None;
        self.show_all_override = false;
        self.p.snap_closed();
    }

    pub fn open(&mut self, remember: Duration, from_show: Option<f32>) {
        self.selected_domain = None;
        self.confirm = None;
        self.show_all_override = false;
        self.p.open(remember, from_show, HistoryHit::None);
        self.focus = if self.p.section == SEC_EXCLUSIONS {
            HistoryInputTarget::ExcludeDomain
        } else {
            HistoryInputTarget::Search
        };
    }

    pub fn close(&mut self) {
        self.confirm = None;
        self.p.close(HistoryHit::None);
    }

    pub fn select_section(&mut self, i: usize) {
        self.selected_domain = None;
        self.confirm = None;
        self.p.select_section(i, SECTION_COUNT);
        self.focus = if self.p.section == SEC_EXCLUSIONS {
            HistoryInputTarget::ExcludeDomain
        } else {
            HistoryInputTarget::Search
        };
    }

    pub fn set_query(&mut self, q: &str) {
        self.confirm = None;
        self.p.set_query(q);
    }

    pub fn type_text(&mut self, text: &str) {
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        self.confirm = None;
        match self.focus {
            HistoryInputTarget::Search => self.p.type_text(&clean),
            HistoryInputTarget::ExcludeDomain => push_capped(&mut self.exclude_input, &clean, DOMAIN_MAX),
        }
    }

    pub fn backspace(&mut self, word: bool) {
        self.confirm = None;
        match self.focus {
            HistoryInputTarget::Search => self.p.backspace(word),
            HistoryInputTarget::ExcludeDomain => pop_str(&mut self.exclude_input, word),
        }
    }

    pub fn cycle_focus(&mut self, reverse: bool) {
        let list: &[HistoryInputTarget] = if self.p.section == SEC_EXCLUSIONS && !self.p.searching() {
            &[HistoryInputTarget::ExcludeDomain, HistoryInputTarget::Search]
        } else {
            &[HistoryInputTarget::Search]
        };
        let pos = list.iter().position(|&t| t == self.focus);
        self.focus = match pos {
            Some(i) if reverse => list[(i + list.len() - 1) % list.len()],
            Some(i) => list[(i + 1) % list.len()],
            None => list[0],
        };
    }

    pub fn scroll_by(&mut self, d: f32) {
        self.p.scroll_by(d);
    }

    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        self.p.scroll_at(p, d)
    }

    pub fn hit(&self, p: (f32, f32)) -> HistoryHit {
        self.p.hit(p, HistoryHit::None)
    }

    pub fn in_section_nav_mode(&self) -> bool {
        !self.p.searching()
            && self.selected_domain.is_none()
            && (self.focus == HistoryInputTarget::Search || self.exclude_input.is_empty())
    }

    pub fn handle_escape(&mut self) {
        if self.p.searching() && self.focus == HistoryInputTarget::Search {
            self.set_query("");
        } else if self.confirm.is_some() {
            self.confirm = None;
        } else if self.selected_domain.is_some() {
            self.selected_domain = None;
            self.p.refade();
        } else if self.focus == HistoryInputTarget::ExcludeDomain && !self.exclude_input.is_empty() {
            self.exclude_input.clear();
        } else {
            self.close();
        }
    }

    /// Enter: в разделе «Исключения» добавляет сайт; во время поиска открывает первую запись.
    pub fn handle_enter(&mut self, store: &HistoryStore, lang: Lang) -> HistoryAction {
        if self.p.section == SEC_EXCLUSIONS
            && !self.p.searching()
            && self.focus == HistoryInputTarget::ExcludeDomain
        {
            return self.submit_exclusion(lang);
        }
        if self.p.searching() {
            let matches = store.search_indices(self.p.query());
            if let Some(&idx) = matches.first()
                && let Some(entry) = store.entries.get(idx)
            {
                return HistoryAction::OpenUrl { url: entry.url.clone(), background: false };
            }
        }
        HistoryAction::None
    }

    fn submit_exclusion(&mut self, lang: Lang) -> HistoryAction {
        let Some(dom) = normalize_exclusion_domain(&self.exclude_input) else {
            return HistoryAction::SetError(
                lang.pick(
                    "Введите корректный домен (например, example.com)",
                    "Enter a valid domain (e.g. example.com)",
                )
                .into(),
            );
        };
        self.exclude_input.clear();
        HistoryAction::AddExclusion {
            domain: dom,
            purge_existing: self.exclude_purge_existing,
        }
    }

    /// Обработка клика средней кнопкой мыши (открыть в фоновой вкладке, не закрывая окно).
    pub fn apply_middle_hit(&mut self, hit: HistoryHit, store: &HistoryStore) -> HistoryAction {
        match hit {
            HistoryHit::OpenEntry(id) => store
                .entries
                .iter()
                .find(|e| e.id == id)
                .map_or(HistoryAction::None, |e| HistoryAction::OpenUrl {
                    url: e.url.clone(),
                    background: true,
                }),
            HistoryHit::ReopenClosed(id) => HistoryAction::ReopenClosed { id, background: true },
            _ => HistoryAction::None,
        }
    }

    /// Обработка клика левой кнопкой мыши.
    pub fn apply_hit(
        &mut self,
        hit: HistoryHit,
        store: &HistoryStore,
        active_url: &str,
        lang: Lang,
    ) -> HistoryAction {
        let keeps_confirm = matches!(
            hit,
            HistoryHit::HeaderClearClosed
                | HistoryHit::DeleteDomain(_)
                | HistoryHit::DeleteSelectedDomain
                | HistoryHit::PurgeExclusion(_)
                | HistoryHit::ClearRange(_)
        );
        if !keeps_confirm {
            self.confirm = None;
        }

        match hit {
            HistoryHit::SwitchMenu(kind) => HistoryAction::SwitchMenu(kind),
            HistoryHit::Section(i) => {
                self.set_query("");
                self.select_section(i);
                HistoryAction::None
            }
            HistoryHit::SearchBox => {
                self.focus = HistoryInputTarget::Search;
                HistoryAction::None
            }
            HistoryHit::ClearSearch => {
                self.set_query("");
                self.focus = HistoryInputTarget::Search;
                HistoryAction::None
            }
            HistoryHit::Input(target) => {
                self.focus = target;
                HistoryAction::None
            }
            HistoryHit::CloseNotice => HistoryAction::ClearNotice,
            HistoryHit::EnableRecording => HistoryAction::EnableRecording,
            HistoryHit::HeaderGoCleanup => {
                self.set_query("");
                self.select_section(SEC_CLEANUP);
                HistoryAction::None
            }
            HistoryHit::HeaderClearClosed => {
                if store.closed_tabs.is_empty() {
                    self.confirm = None;
                    return HistoryAction::None;
                }
                if self.confirm == Some(ConfirmOp::ClearClosed) {
                    self.confirm = None;
                    HistoryAction::ClearClosed
                } else {
                    self.confirm = Some(ConfirmOp::ClearClosed);
                    HistoryAction::None
                }
            }
            HistoryHit::Back => {
                self.selected_domain = None;
                self.confirm = None;
                self.p.refade();
                HistoryAction::None
            }
            HistoryHit::OpenEntry(id) => store
                .entries
                .iter()
                .find(|e| e.id == id)
                .map_or(HistoryAction::None, |e| HistoryAction::OpenUrl {
                    url: e.url.clone(),
                    background: false,
                }),
            HistoryHit::CopyEntry(id) => store
                .entries
                .iter()
                .find(|e| e.id == id)
                .map_or(HistoryAction::None, |e| HistoryAction::CopyUrl(e.url.clone())),
            HistoryHit::DeleteEntry(id) => HistoryAction::DeleteEntry(id),
            HistoryHit::ReopenClosed(id) => HistoryAction::ReopenClosed { id, background: false },
            HistoryHit::CopyClosed(id) => store
                .closed_tabs
                .iter()
                .find(|c| c.id == id)
                .map_or(HistoryAction::None, |c| HistoryAction::CopyUrl(c.url.clone())),
            HistoryHit::RemoveClosed(id) => HistoryAction::RemoveClosed(id),
            HistoryHit::OpenDomain(idx) => {
                if let Some(dom) = self.domain_cache.get(idx).cloned() {
                    self.selected_domain = Some(dom);
                    self.confirm = None;
                    self.p.refade();
                }
                HistoryAction::None
            }
            HistoryHit::DeleteDomain(idx) => {
                let Some(dom) = self.domain_cache.get(idx).cloned() else {
                    return HistoryAction::None;
                };
                let op = ConfirmOp::Domain(dom.clone());
                if self.confirm.as_ref() == Some(&op) {
                    self.confirm = None;
                    HistoryAction::DeleteDomain(dom)
                } else {
                    self.confirm = Some(op);
                    HistoryAction::None
                }
            }
            HistoryHit::DeleteSelectedDomain => {
                let Some(dom) = self.selected_domain.clone() else {
                    return HistoryAction::None;
                };
                let op = ConfirmOp::Domain(dom.clone());
                if self.confirm.as_ref() == Some(&op) {
                    self.confirm = None;
                    self.selected_domain = None;
                    self.p.refade();
                    HistoryAction::DeleteDomain(dom)
                } else {
                    self.confirm = Some(op);
                    HistoryAction::None
                }
            }
            HistoryHit::ToggleExcludeSelectedDomain => {
                let Some(dom) = self.selected_domain.clone() else {
                    return HistoryAction::None;
                };
                if dom == "file" {
                    return HistoryAction::None;
                }
                if let Some(rule) = store.matching_exclusion(&dom) {
                    HistoryAction::RemoveExclusion(rule.to_string())
                } else {
                    HistoryAction::AddExclusion { domain: dom, purge_existing: false }
                }
            }
            HistoryHit::ExcludeFillCurrent => {
                if let Some(dom) = normalize_exclusion_domain(active_url) {
                    self.exclude_input = dom;
                    self.focus = HistoryInputTarget::ExcludeDomain;
                }
                HistoryAction::None
            }
            HistoryHit::ExcludeTogglePurge => {
                self.exclude_purge_existing = !self.exclude_purge_existing;
                HistoryAction::None
            }
            HistoryHit::ExcludeAdd => self.submit_exclusion(lang),
            HistoryHit::PurgeExclusion(idx) => {
                let Some(dom) = self.exclusion_cache.get(idx).cloned() else {
                    return HistoryAction::None;
                };
                let op = ConfirmOp::PurgeExclusion(dom.clone());
                if self.confirm.as_ref() == Some(&op) {
                    self.confirm = None;
                    HistoryAction::PurgeExclusion(dom)
                } else {
                    self.confirm = Some(op);
                    HistoryAction::None
                }
            }
            HistoryHit::RemoveExclusion(idx) => {
                let Some(dom) = self.exclusion_cache.get(idx).cloned() else {
                    return HistoryAction::None;
                };
                HistoryAction::RemoveExclusion(dom)
            }
            HistoryHit::ClearRange(range) => {
                let op = ConfirmOp::ClearRange(range);
                if self.confirm.as_ref() == Some(&op) {
                    self.confirm = None;
                    HistoryAction::ClearRange(range)
                } else {
                    self.confirm = Some(op);
                    HistoryAction::None
                }
            }
            HistoryHit::OpenPrivacySettings => HistoryAction::OpenPrivacySettings,
            HistoryHit::ToggleShowAll => {
                self.show_all_override = !self.show_all_override;
                self.p.scroll.snap(0.0);
                HistoryAction::None
            }
            _ => HistoryAction::None,
        }
    }

    // ─────────── Отрисовка кадра ───────────

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        fs: &mut FontSystem,
        scale: f32,
        dt: f32,
        store: &HistoryStore,
        active_url: &str,
        save_history: bool,
        clear_on_exit: bool,
        display_scope: HistoryDisplayScope,
        display_limit: u32,
        lang: Lang,
        win: (f32, f32),
    ) -> bool {
        if !self.p.begin_frame(scale, dt, win) {
            return self.p.busy;
        }

        // Если выбранный домен полностью удалили — возвращаемся в список сайтов
        if let Some(dom) = &self.selected_domain
            && !store.entries.iter().any(|e| e.site_key() == *dom)
        {
            self.selected_domain = None;
        }

        let now = now_unix_secs();
        let filter_configured = display_scope == HistoryDisplayScope::TodayOnly || display_limit > 0;
        let effective_scope = if self.show_all_override {
            HistoryDisplayScope::All
        } else {
            display_scope
        };
        let effective_limit = if self.show_all_override { 0 } else { display_limit };
        let visible_all = store.visible_indices(effective_scope, effective_limit, now);
        let hidden_by_filter = store.entries.len().saturating_sub(visible_all.len());

        let groups = store.site_groups();
        let badges = [
            visible_all.len(),
            store.closed_tabs.len(),
            groups.len(),
            store.exclusions.len(),
            0,
        ];

        let mw = (win.0 - 48.0).clamp(320.0, 820.0);
        let mx = (win.0 - mw) * 0.5;
        let cw = mw - SIDE - 56.0;
        let right = mx + SIDE + 30.0 + cw;

        let searching = self.p.searching();
        let in_domain_detail = self.p.section == SEC_SITES && self.selected_domain.is_some() && !searching;

        let back_lab = self.p.label(fs, lang.pick("Назад", "Back"), 12.5, false);
        let back_w = self.p.text_w(back_lab) + 24.0;

        let go_cleanup_txt = if cw >= 360.0 {
            lang.pick("Очистить историю", "Clear history")
        } else {
            lang.pick("Очистить", "Clear")
        };
        let go_cleanup_lab = self.p.label(fs, go_cleanup_txt, 12.0, false);
        let go_cleanup_w = (self.p.text_w(go_cleanup_lab) + 34.0).min(cw * 0.45);

        let confirming_closed = self.confirm == Some(ConfirmOp::ClearClosed);
        let clear_closed_txt = if confirming_closed {
            lang.pick("Точно очистить?", "Confirm clear?")
        } else {
            lang.pick("Очистить список", "Clear list")
        };
        let clear_closed_lab = self.p.label(fs, clear_closed_txt, 12.0, confirming_closed);
        let clear_closed_w = (self.p.text_w(clear_closed_lab) + 22.0).min(cw * 0.45);

        let head_right_limit = if in_domain_detail {
            Some(right - back_w - 12.0)
        } else if !searching && self.p.section == SEC_ALL && !store.entries.is_empty() {
            Some(right - go_cleanup_w - 12.0)
        } else if !searching && self.p.section == SEC_CLOSED && !store.closed_tabs.is_empty() {
            Some(right - clear_closed_w - 12.0)
        } else {
            None
        };

        let sections = section_titles(lang);
        let hint = MenuKind::History.close_hint(lang);
        let cfg = ChromeCfg {
            current: MenuKind::History,
            lang,
            title: lang.pick("История", "History"),
            search_placeholder: lang.pick("Поиск по истории", "Search history"),
            search_results_title: i18n::search_results_title(lang),
            sections: &sections,
            badges: Some(&badges),
            hint: &hint,
            outside: HistoryHit::Outside,
            panel: HistoryHit::Panel,
            search_box: HistoryHit::SearchBox,
            clear_search: HistoryHit::ClearSearch,
            section_hit: HistoryHit::Section,
            switch_hit: HistoryHit::SwitchMenu,
        };
        let (mut l, g) = self.p.draw_chrome(fs, dt, &cfg, head_right_limit);
        let fa = |c: Rgba| with_alpha(c, g.fade);

        // ── Кнопки в шапке ──
        {
            let bh = 30.0;
            let by = g.my + 34.0 - bh * 0.5 + g.dy;
            let mid = by + bh * 0.5;
            if in_domain_detail {
                let bx = g.right - back_w;
                let br: R = [bx, by, back_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, g.right, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(50, 0, 0), HistoryHit::Back, dt);
                l.quad(
                    Q::new(bplace, fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv)), 8.0)
                        .border(1.0, fa(CARD_BORDER)),
                );
                l.text(back_lab, ba, (bx + back_w * 0.5, mid), 0.5, bplace, fa(theme::TEXT));
                l.hit(br, HistoryHit::Back);
            } else if !searching && self.p.section == SEC_ALL && !store.entries.is_empty() {
                let bx = g.right - go_cleanup_w;
                let br: R = [bx, by, go_cleanup_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, g.right, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(50, 1, 0), HistoryHit::HeaderGoCleanup, dt);
                let bg = mix(theme::FIELD_BG, with_alpha(theme::CLOSE_RED, 0.20), hv);
                let brd = mix(CARD_BORDER, with_alpha(theme::CLOSE_RED, 0.55), hv);
                let tc = mix(theme::TEXT_DIM, [1.0, 0.85, 0.87, 1.0], hv);
                l.quad(Q::new(bplace, fa(bg), 8.0).border(1.0, fa(brd)));
                let tic = self.p.label_of(fs, ICON_TRASH, 11.5, Font::Icon);
                l.text(tic, ba, (bx + 11.0, mid), 0.0, bplace, fa(tc));
                l.text(go_cleanup_lab, ba, (bx + 27.0, mid), 0.0, bplace, fa(tc));
                l.hit(br, HistoryHit::HeaderGoCleanup);
            } else if !searching && self.p.section == SEC_CLOSED && !store.closed_tabs.is_empty() {
                let bx = g.right - clear_closed_w;
                let br: R = [bx, by, clear_closed_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, g.right, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(50, 2, 0), HistoryHit::HeaderClearClosed, dt);
                let (bg, brd, tc) = if confirming_closed {
                    (
                        mix(with_alpha(theme::CLOSE_RED, 0.34), with_alpha(theme::CLOSE_RED, 0.52), hv),
                        with_alpha(theme::CLOSE_RED, 0.80),
                        [1.0, 0.90, 0.92, 1.0],
                    )
                } else {
                    (
                        mix(theme::FIELD_BG, with_alpha(theme::CLOSE_RED, 0.20), hv),
                        mix(CARD_BORDER, with_alpha(theme::CLOSE_RED, 0.55), hv),
                        mix(theme::TEXT_DIM, [1.0, 0.85, 0.87, 1.0], hv),
                    )
                };
                l.quad(Q::new(bplace, fa(bg), 8.0).border(1.0, fa(brd)));
                l.text(clear_closed_lab, ba, (bx + clear_closed_w * 0.5, mid), 0.5, bplace, fa(tc));
                l.hit(br, HistoryHit::HeaderClearClosed);
            }
        }

        // ── Плашка уведомления или предупреждения о выключенной записи ──
        let mut list_top = g.my + 58.0;
        if let Some((msg, is_err)) = &store.notice {
            let nh = 34.0;
            let ny = g.my + 58.0 + g.dy;
            let nr: R = [g.cx, ny, g.cw, nh];
            let na = l.pin(g.ca, TL, nr[0], nr[1]);
            let n_br = l.pin(g.rg, na, g.right, nr[1] + nh);
            let nplace = Place::new(nr, na).far(n_br, n_br);
            let (bg, border, tc) = if *is_err {
                (with_alpha(theme::CLOSE_RED, 0.16), with_alpha(theme::CLOSE_RED, 0.48), [1.0, 0.78, 0.80, 1.0])
            } else {
                (with_alpha(theme::ACCENT_DIM, 0.34), with_alpha(theme::ACCENT, 0.42), theme::TEXT)
            };
            l.quad(Q::new(nplace, fa(bg), 8.0).border(1.0, fa(border)));
            let text_clip = Place::new([g.cx + 12.0, ny, (g.cw - 44.0).max(40.0), nh], na).far(n_br, n_br);
            let ml = self.p.label(fs, msg, 12.0, false);
            l.text(ml, na, (g.cx + 12.0, ny + nh * 0.5), 0.0, text_clip, fa(tc));

            let cr: R = [g.right - 28.0, ny + 5.0, 24.0, 24.0];
            let ca = l.pin(g.rg, na, cr[0], cr[1]);
            let hv = self.p.hover_anim(anim_id(51, 0, 0), HistoryHit::CloseNotice, dt);
            if hv > 0.001 {
                l.quad(Q::new(Place::new(cr, ca), fa(with_alpha(theme::HOVER, hv * 1.5)), 6.0));
            }
            let x = self.p.label_of(fs, ICON_CLEAR, 9.0, Font::Icon);
            l.text(
                x,
                ca,
                (cr[0] + 12.0, cr[1] + 12.0),
                0.5,
                Place::new(cr, ca),
                fa(mix(theme::TEXT_DIM, theme::TEXT, hv)),
            );
            l.hit(cr, HistoryHit::CloseNotice);
            list_top = g.my + 100.0;
        } else if !save_history {
            let nh = 34.0;
            let ny = g.my + 58.0 + g.dy;
            let nr: R = [g.cx, ny, g.cw, nh];
            let na = l.pin(g.ca, TL, nr[0], nr[1]);
            let n_br = l.pin(g.rg, na, g.right, nr[1] + nh);
            let nplace = Place::new(nr, na).far(n_br, n_br);
            l.quad(
                Q::new(nplace, fa(with_alpha(WARN_AMBER, 0.12)), 8.0)
                    .border(1.0, fa(with_alpha(WARN_AMBER, 0.36))),
            );
            let btn_txt = lang.pick("Включить", "Enable");
            let btn_lab = self.p.label(fs, btn_txt, 11.5, true);
            let bw = (self.p.text_w(btn_lab) + 18.0).max(68.0);
            let br: R = [g.right - bw - 5.0, ny + 5.0, bw, 24.0];
            let ba = l.pin(g.rg, na, br[0], br[1]);
            let hv = self.p.hover_anim(anim_id(51, 1, 0), HistoryHit::EnableRecording, dt);
            l.quad(
                Q::new(
                    Place::new(br, ba),
                    fa(mix(with_alpha(WARN_AMBER, 0.20), with_alpha(WARN_AMBER, 0.36), hv)),
                    6.0,
                )
                .border(1.0, fa(with_alpha(WARN_AMBER, 0.55))),
            );
            l.text(btn_lab, ba, (br[0] + bw * 0.5, ny + nh * 0.5), 0.5, Place::new(br, ba), fa(theme::TEXT));
            l.hit(br, HistoryHit::EnableRecording);

            let msg = lang.pick(
                "Запись истории отключена в параметрах",
                "History recording is turned off in Settings",
            );
            let text_w = (br[0] - 10.0 - (g.cx + 12.0)).max(40.0);
            let text_clip = Place::new([g.cx + 12.0, ny, text_w, nh], na);
            let ml = self.p.label(fs, msg, 12.0, false);
            l.text(ml, na, (g.cx + 12.0, ny + nh * 0.5), 0.0, text_clip, fa([1.0, 0.90, 0.72, 1.0]));
            list_top = g.my + 100.0;
        }

        // ── Полоса активного фильтра отображения («Только сегодняшние» / «Последние N») ──
        if !searching && self.p.section == SEC_ALL && filter_configured {
            let bh = 32.0;
            let by = list_top + g.dy;
            let br: R = [g.cx, by, g.cw, bh];
            let ba = l.pin(g.ca, TL, br[0], br[1]);
            let bbr = l.pin(g.rg, ba, g.right, br[1] + bh);
            let bplace = Place::new(br, ba).far(bbr, bbr);
            l.quad(Q::new(bplace, fa(CARD_BG), 8.0).border(1.0, fa(CARD_BORDER)));
            let mid = by + bh * 0.5;
            let mut rx = g.right - 5.0;

            let cfg_txt = lang.pick("Настроить", "Settings");
            let cfg_lab = self.p.label(fs, cfg_txt, 11.5, false);
            let cfg_w = self.p.text_w(cfg_lab) + 16.0;
            let cr: R = [rx - cfg_w, by + 4.0, cfg_w, 24.0];
            let ca = l.pin(g.rg, ba, cr[0], cr[1]);
            let chv = self.p.hover_anim(anim_id(51, 2, 0), HistoryHit::OpenPrivacySettings, dt);
            l.quad(
                Q::new(Place::new(cr, ca), fa(mix(theme::FIELD_BG, theme::TAB_HOVER, chv)), 6.0)
                    .border(1.0, fa(CARD_BORDER)),
            );
            l.text(cfg_lab, ca, (cr[0] + cfg_w * 0.5, mid), 0.5, Place::new(cr, ca), fa(theme::TEXT_DIM));
            l.hit(cr, HistoryHit::OpenPrivacySettings);
            rx -= cfg_w + 5.0;

            if hidden_by_filter > 0 || self.show_all_override {
                let tog_txt = if self.show_all_override {
                    lang.pick("Вернуть фильтр", "Apply filter")
                } else {
                    lang.pick("Показать все", "Show all")
                };
                let tog_lab = self.p.label(fs, tog_txt, 11.5, false);
                let tog_w = self.p.text_w(tog_lab) + 16.0;
                let tr: R = [rx - tog_w, by + 4.0, tog_w, 24.0];
                let ta = l.pin(g.rg, ba, tr[0], tr[1]);
                let thv = self.p.hover_anim(anim_id(51, 3, 0), HistoryHit::ToggleShowAll, dt);
                l.quad(
                    Q::new(
                        Place::new(tr, ta),
                        fa(mix(with_alpha(theme::ACCENT_DIM, 0.35), with_alpha(theme::ACCENT_DIM, 0.65), thv)),
                        6.0,
                    )
                    .border(1.0, fa(with_alpha(theme::ACCENT, 0.40))),
                );
                l.text(tog_lab, ta, (tr[0] + tog_w * 0.5, mid), 0.5, Place::new(tr, ta), fa(theme::TEXT));
                l.hit(tr, HistoryHit::ToggleShowAll);
                rx -= tog_w + 6.0;
            }

            let desc = format_history_filter_summary(
                display_scope,
                display_limit,
                self.show_all_override,
                hidden_by_filter,
                store.entries.len(),
                lang,
            );
            let dl = self.p.label(fs, &desc, 11.5, false);
            let tw = (rx - 8.0 - (g.cx + 12.0)).max(40.0);
            l.text(dl, ba, (g.cx + 12.0, mid), 0.0, Place::new([g.cx + 12.0, by, tw, bh], ba), fa(theme::TEXT_DIM));
            list_top += bh + 8.0;
        }

        // ── Основное содержимое ──
        if searching {
            let indices = store.search_indices(self.p.query());
            self.draw_entries_grouped(fs, &mut l, &g, list_top, store, &indices, None, 0, now, lang, dt);
        } else {
            match self.p.section {
                SEC_ALL => {
                    self.draw_entries_grouped(
                        fs,
                        &mut l,
                        &g,
                        list_top,
                        store,
                        &visible_all,
                        None,
                        hidden_by_filter,
                        now,
                        lang,
                        dt,
                    );
                }
                SEC_CLOSED => self.draw_closed_tabs(fs, &mut l, &g, list_top, store, now, lang, dt),
                SEC_SITES => {
                    if let Some(dom) = self.selected_domain.clone() {
                        let indices = store.entries_for_domain(&dom);
                        self.draw_entries_grouped(
                            fs,
                            &mut l,
                            &g,
                            list_top,
                            store,
                            &indices,
                            Some(&dom),
                            0,
                            now,
                            lang,
                            dt,
                        );
                    } else {
                        self.draw_by_site(fs, &mut l, &g, list_top, store, &groups, now, lang, dt);
                    }
                }
                SEC_EXCLUSIONS => self.draw_exclusions(fs, &mut l, &g, list_top, store, active_url, lang, dt),
                SEC_CLEANUP => {
                    self.draw_cleanup(fs, &mut l, &g, list_top, store, save_history, clear_on_exit, now, lang, dt)
                }
                _ => {}
            }
        }

        self.p.finish_frame(l)
    }

    // ─────────── Раздел 0 / Поиск / Детали сайта: лента посещений по дням ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_entries_grouped(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &HistoryStore,
        indices: &[usize],
        domain_header: Option<&str>,
        hidden_by_filter: usize,
        now: i64,
        lang: Lang,
        dt: f32,
    ) {
        let today = unix_to_local_datetime(now);

        struct DayGroup {
            heading: String,
            items: Vec<(usize, String)>,
        }
        let mut day_groups: Vec<DayGroup> = Vec::new();
        let mut last_key: Option<(i32, u32, u32)> = None;
        for &idx in indices {
            let entry = &store.entries[idx];
            let dt_local = unix_to_local_datetime(entry.visited_at);
            let dk = dt_local.date_key();
            if last_key != Some(dk) {
                last_key = Some(dk);
                day_groups.push(DayGroup {
                    heading: format_day_heading(dt_local, today, lang),
                    items: Vec::new(),
                });
            }
            if let Some(grp) = day_groups.last_mut() {
                grp.items.push((idx, dt_local.format_hm()));
            }
        }

        let dom_card_h = if domain_header.is_some() { 68.0 } else { 0.0 };
        let dom_gap = if domain_header.is_some() { 14.0 } else { 0.0 };
        let groups_h: f32 = if day_groups.is_empty() {
            96.0
        } else {
            let sum: f32 = day_groups
                .iter()
                .map(|dg| GROUP_HEAD_H + dg.items.len() as f32 * ENTRY_ROW_H)
                .sum();
            sum + GROUP_GAP * day_groups.len().saturating_sub(1) as f32 + 14.0
        };
        let total = dom_card_h + dom_gap + groups_h;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        let mut y = lg.first_y + g.dy - self.p.scroll.value;

        // ── Верхняя карточка сайта (при просмотре конкретного домена из «По сайтам») ──
        if let Some(dom) = domain_header {
            if y + dom_card_h > lg.top && y < lg.bottom {
                let ca = l.pin(g.ca, lg.l_top, g.cx, y);
                let cbr = l.pin(g.rg, ca, g.right, y + dom_card_h);
                l.quad(
                    fill(Place::new([g.cx, y, g.cw, dom_card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0)
                        .border(1.0, fa(CARD_BORDER)),
                );
                let ix = g.cx + 14.0;
                let ir = g.right - 14.0;
                let confirming = self.confirm == Some(ConfirmOp::Domain(dom.to_string()));
                let del_txt = if confirming {
                    lang.pick("Точно удалить?", "Confirm delete?")
                } else {
                    lang.pick("Удалить сайт", "Delete site")
                };
                let del_lab = self.p.label(fs, del_txt, 12.0, confirming);
                let del_w = (self.p.text_w(del_lab) + 20.0).min(150.0);
                let del_r: R = [ir - del_w, y + (dom_card_h - 28.0) * 0.5, del_w, 28.0];
                self.draw_danger_button(
                    fs,
                    l,
                    &lg,
                    cbr,
                    del_r,
                    del_txt,
                    HistoryHit::DeleteSelectedDomain,
                    confirming,
                    anim_id(52, 0, 0),
                    g.fade,
                    dt,
                );

                // Кнопка быстрого добавления/удаления сайта из исключений истории
                let mut left_edge = del_r[0];
                if dom != "file" {
                    let excluded = store.is_domain_excluded(dom);
                    let ex_txt = if excluded {
                        lang.pick("Исключён", "Excluded")
                    } else {
                        lang.pick("Не сохранять", "Don't save")
                    };
                    let ex_lab = self.p.label(fs, ex_txt, 12.0, excluded);
                    let ex_w = (self.p.text_w(ex_lab) + 20.0).min(130.0);
                    let ex_r: R = [del_r[0] - 8.0 - ex_w, del_r[1], ex_w, 28.0];
                    if ex_r[0] > ix + 110.0 {
                        let ex_a = l.pin(cbr, ca, ex_r[0], ex_r[1]);
                        let hv = self.p.hover_anim(anim_id(52, 1, 0), HistoryHit::ToggleExcludeSelectedDomain, dt);
                        let (bg, brd, tc) = if excluded {
                            (
                                mix(with_alpha(WARN_AMBER, 0.22), with_alpha(WARN_AMBER, 0.36), hv),
                                with_alpha(WARN_AMBER, 0.65),
                                [1.0, 0.92, 0.76, 1.0],
                            )
                        } else {
                            (
                                mix(theme::FIELD_BG, theme::TAB_HOVER, hv),
                                mix(CARD_BORDER, with_alpha(WARN_AMBER, 0.5), hv),
                                mix(theme::TEXT_DIM, theme::TEXT, 0.5 + 0.5 * hv),
                            )
                        };
                        l.quad(fill(Place::new(ex_r, ex_a), fa(bg), 8.0).border(1.0, fa(brd)));
                        l.text(
                            ex_lab,
                            ex_a,
                            (ex_r[0] + ex_w * 0.5, ex_r[1] + 14.0),
                            0.5,
                            lg.clip,
                            fa(tc),
                        );
                        l.hit(cut(ex_r), HistoryHit::ToggleExcludeSelectedDomain);
                        left_edge = ex_r[0];
                    }
                }

                let disp_dom = if dom == "file" {
                    lang.pick("Локальные файлы", "Local files")
                } else {
                    dom
                };
                let tclip_w = (left_edge - 12.0 - ix).max(60.0);
                let tclip = Place::new([ix, lg.top, tclip_w, lg.bottom - lg.top], ca).far_y(lg.l_bot);
                let dl = self.p.label(fs, disp_dom, 14.5, true);
                let cnt = format_visits_count(indices.len(), lang);
                let cl = self.p.label(fs, &cnt, 12.0, false);
                l.text(dl, ca, (ix, y + 23.0), 0.0, tclip, fa(theme::TEXT));
                l.text(cl, ca, (ix, y + 44.0), 0.0, tclip, fa(theme::TEXT_DIM));
            }
            y += dom_card_h + dom_gap;
        }

        if day_groups.is_empty() {
            let (head, sub): (String, Option<String>) = if self.p.searching() {
                (i18n::no_results(lang, self.p.query().trim()), None)
            } else if hidden_by_filter > 0 {
                (
                    lang.pick("За сегодня посещений пока нет", "No visits today yet").into(),
                    Some(match lang {
                        Lang::Ru => format!(
                            "В истории сохранено ещё {} — нажмите «Показать все» выше",
                            format_visits_count(hidden_by_filter, lang)
                        ),
                        Lang::En => format!(
                            "{} saved earlier — click \"Show all\" above",
                            format_visits_count(hidden_by_filter, lang)
                        ),
                    }),
                )
            } else {
                (
                    lang.pick("История посещений пока пуста", "Your browsing history is empty").into(),
                    Some(
                        lang.pick(
                            "Сайты, которые вы откроете, появятся здесь",
                            "Pages you visit will appear here",
                        )
                        .into(),
                    ),
                )
            };
            let hl = self.p.label(fs, &head, 13.5, false);
            l.text(hl, lg.l_origin, (g.cx, y + 18.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
            if let Some(sub) = sub {
                let sl = self.p.label(fs, &sub, 12.0, false);
                l.text(sl, lg.l_origin, (g.cx, y + 40.0), 0.0, lg.clip, fa(theme::TEXT_FAINT));
            }
            return;
        }

        for (gi, dg) in day_groups.iter().enumerate() {
            if gi > 0 {
                y += GROUP_GAP;
            }
            let card_h = dg.items.len() as f32 * ENTRY_ROW_H;
            let block_h = GROUP_HEAD_H + card_h;
            if y >= lg.bottom {
                break;
            }
            if y + block_h <= lg.top {
                y += block_h;
                continue;
            }

            if y + GROUP_HEAD_H > lg.top && y < lg.bottom {
                let ha = l.pin(g.ca, lg.l_top, g.cx, y);
                let hr = l.pin(g.rg, ha, g.right, y);
                let hl = self.p.label(fs, &dg.heading, 12.5, true);
                let cnt_txt = format_pages_count(dg.items.len(), lang);
                let cl = self.p.label(fs, &cnt_txt, 11.5, false);
                l.text(hl, ha, (g.cx + 2.0, y + 10.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
                l.text(cl, hr, (g.right - 2.0, y + 10.0), 1.0, lg.clip, fa(theme::TEXT_FAINT));
            }
            y += GROUP_HEAD_H;

            let ca = l.pin(g.ca, lg.l_top, g.cx, y);
            let cbr = l.pin(g.rg, ca, g.right, y + card_h);
            l.quad(
                fill(Place::new([g.cx, y, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0)
                    .border(1.0, fa(CARD_BORDER)),
            );

            let n_items = dg.items.len();
            for (ri, (entry_idx, hm)) in dg.items.iter().enumerate() {
                let ry = y + ri as f32 * ENTRY_ROW_H;
                if ry >= lg.bottom {
                    break;
                }
                if ry + ENTRY_ROW_H <= lg.top {
                    continue;
                }
                let entry = &store.entries[*entry_idx];
                let key = entry.anim_key();
                let mid = ry + ENTRY_ROW_H * 0.5;
                let ra = l.pin(ca, lg.l_top, g.cx, ry);
                let rr = l.pin(cbr, ra, g.right, ry);

                if ri + 1 < n_items {
                    l.quad(fill(
                        Place::new([g.cx + 12.0, ry + ENTRY_ROW_H - 0.5, g.cw - 24.0, 1.0], ra).far_x(rr),
                        fa(DIVIDER),
                        0.0,
                    ));
                }

                let open_hit = HistoryHit::OpenEntry(entry.id);
                let row_hv = self.p.hover_anim(anim_id(53, key, 0), open_hit, dt);
                if row_hv > 0.001 {
                    let hr: R = [g.cx + 4.0, ry + 4.0, g.cw - 8.0, ENTRY_ROW_H - 8.0];
                    let ha = l.pin(ra, ra, hr[0], hr[1]);
                    let hbr = l.pin(rr, ha, hr[0] + hr[2], hr[1] + hr[3]);
                    l.quad(fill(Place::new(hr, ha).far(hbr, hbr), fa(with_alpha(theme::HOVER, row_hv * 1.15)), 7.0));
                }

                let btn_s = 28.0;
                let del_x = g.right - 10.0 - btn_s;
                let copy_x = del_x - 4.0 - btn_s;

                let del_hit = HistoryHit::DeleteEntry(entry.id);
                let del_hv = self.p.hover_anim(anim_id(53, key, 1), del_hit, dt);
                let del_r: R = [del_x, mid - btn_s * 0.5, btn_s, btn_s];
                let del_a = l.pin(rr, ra, del_r[0], del_r[1]);
                if del_hv > 0.001 {
                    l.quad(fill(Place::new(del_r, del_a), fa(with_alpha(theme::CLOSE_RED, 0.24 * del_hv)), 7.0));
                }
                let del_ic = self.p.label_of(fs, ICON_TRASH, 12.5, Font::Icon);
                l.text(
                    del_ic,
                    del_a,
                    (del_r[0] + btn_s * 0.5, mid),
                    0.5,
                    lg.clip,
                    fa(mix(theme::TEXT_FAINT, [1.0, 0.58, 0.62, 1.0], del_hv)),
                );
                l.hit(cut(del_r), del_hit);

                let copy_hit = HistoryHit::CopyEntry(entry.id);
                let copy_hv = self.p.hover_anim(anim_id(53, key, 2), copy_hit, dt);
                let copy_r: R = [copy_x, mid - btn_s * 0.5, btn_s, btn_s];
                let copy_a = l.pin(rr, ra, copy_r[0], copy_r[1]);
                if copy_hv > 0.001 {
                    l.quad(fill(Place::new(copy_r, copy_a), fa(with_alpha(theme::HOVER, copy_hv * 1.5)), 7.0));
                }
                let copy_ic = self.p.label_of(fs, ICON_COPY, 12.0, Font::Icon);
                l.text(
                    copy_ic,
                    copy_a,
                    (copy_r[0] + btn_s * 0.5, mid),
                    0.5,
                    lg.clip,
                    fa(mix(theme::TEXT_FAINT, theme::TEXT, copy_hv)),
                );
                l.hit(cut(copy_r), copy_hit);

                let open_r: R = [g.cx + 4.0, ry + 2.0, (copy_x - 6.0 - (g.cx + 4.0)).max(40.0), ENTRY_ROW_H - 4.0];
                l.hit(cut(open_r), open_hit);

                let time_x = g.cx + 14.0;
                let tl = self.p.label(fs, hm, 11.5, false);
                l.text(tl, ra, (time_x, mid), 0.0, lg.clip, fa(theme::TEXT_FAINT));

                let text_x = g.cx + 62.0;
                let text_w = (copy_x - 10.0 - text_x).max(60.0);
                let tclip = Place::new([text_x, lg.top, text_w, lg.bottom - lg.top], ra).far_y(lg.l_bot);
                let title_str = truncate_str(entry.display_title(), 120);
                let url_str = truncate_str(browser::display_url(&entry.url), 140);
                let title_l = self.p.label(fs, &title_str, 13.0, false);
                let url_l = self.p.label(fs, &url_str, 11.5, false);
                l.text(
                    title_l,
                    ra,
                    (text_x, mid - 9.5),
                    0.0,
                    tclip,
                    fa(mix(theme::TEXT, [1.0; 4], row_hv * 0.25)),
                );
                l.text(url_l, ra, (text_x, mid + 10.0), 0.0, tclip, fa(theme::TEXT_DIM));
            }
            y += card_h;
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Раздел 1: Недавно закрытые вкладки ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_closed_tabs(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &HistoryStore,
        now: i64,
        lang: Lang,
        dt: f32,
    ) {
        let reopen_key = hotkeys::primary_key(Action::ReopenTab);
        if store.closed_tabs.is_empty() {
            let lg = self.p.setup_list(l, g, list_top, 100.0, dt);
            let fa = |c: Rgba| with_alpha(c, g.fade);
            let head = self.p.label(
                fs,
                lang.pick("Нет недавно закрытых вкладок", "No recently closed tabs"),
                13.5,
                false,
            );
            let sub_txt = match (&reopen_key, lang) {
                (Some(k), Lang::Ru) => format!("Закрытые вкладки этого сеанса появятся здесь ({k})"),
                (Some(k), Lang::En) => format!("Tabs closed in this session appear here ({k})"),
                (None, Lang::Ru) => "Закрытые вкладки этого сеанса появятся здесь".to_string(),
                (None, Lang::En) => "Tabs closed in this session appear here".to_string(),
            };
            let sub = self.p.label(fs, &sub_txt, 12.0, false);
            l.text(head, lg.l_origin, (g.cx, lg.first_y + 18.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_DIM));
            l.text(sub, lg.l_origin, (g.cx, lg.first_y + 40.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_FAINT));
            return;
        }

        let hint_h = 26.0;
        let card_h = store.closed_tabs.len() as f32 * ENTRY_ROW_H;
        let total = hint_h + card_h + 14.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        let mut y = lg.first_y + g.dy - self.p.scroll.value;

        if y + hint_h > lg.top && y < lg.bottom {
            let ha = l.pin(g.ca, lg.l_top, g.cx, y);
            let hint_txt = match (&reopen_key, lang) {
                (Some(k), Lang::Ru) => format!("Нажмите, чтобы вернуть вкладку · быстро: {k}"),
                (Some(k), Lang::En) => format!("Click to reopen a tab · shortcut: {k}"),
                (None, Lang::Ru) => "Нажмите, чтобы вернуть закрытую вкладку".to_string(),
                (None, Lang::En) => "Click a row to reopen the closed tab".to_string(),
            };
            let hl = self.p.label(fs, &hint_txt, 12.0, false);
            l.text(hl, ha, (g.cx + 2.0, y + 10.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        }
        y += hint_h;

        let ca = l.pin(g.ca, lg.l_top, g.cx, y);
        let cbr = l.pin(g.rg, ca, g.right, y + card_h);
        l.quad(
            fill(Place::new([g.cx, y, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0)
                .border(1.0, fa(CARD_BORDER)),
        );

        let today = unix_to_local_datetime(now);
        let n = store.closed_tabs.len();
        for (ri, ct) in store.closed_tabs.iter().enumerate() {
            let ry = y + ri as f32 * ENTRY_ROW_H;
            if ry >= lg.bottom {
                break;
            }
            if ry + ENTRY_ROW_H <= lg.top {
                continue;
            }
            let key = ct.anim_key();
            let mid = ry + ENTRY_ROW_H * 0.5;
            let ra = l.pin(ca, lg.l_top, g.cx, ry);
            let rr = l.pin(cbr, ra, g.right, ry);

            if ri + 1 < n {
                l.quad(fill(
                    Place::new([g.cx + 12.0, ry + ENTRY_ROW_H - 0.5, g.cw - 24.0, 1.0], ra).far_x(rr),
                    fa(DIVIDER),
                    0.0,
                ));
            }

            let open_hit = HistoryHit::ReopenClosed(ct.id);
            let row_hv = self.p.hover_anim(anim_id(54, key, 0), open_hit, dt);
            if row_hv > 0.001 {
                let hr: R = [g.cx + 4.0, ry + 4.0, g.cw - 8.0, ENTRY_ROW_H - 8.0];
                let ha = l.pin(ra, ra, hr[0], hr[1]);
                let hbr = l.pin(rr, ha, hr[0] + hr[2], hr[1] + hr[3]);
                l.quad(fill(Place::new(hr, ha).far(hbr, hbr), fa(with_alpha(theme::HOVER, row_hv * 1.15)), 7.0));
            }

            let btn_s = 28.0;
            let rm_x = g.right - 10.0 - btn_s;
            let copy_x = rm_x - 4.0 - btn_s;

            let rm_hit = HistoryHit::RemoveClosed(ct.id);
            let rm_hv = self.p.hover_anim(anim_id(54, key, 1), rm_hit, dt);
            let rm_r: R = [rm_x, mid - btn_s * 0.5, btn_s, btn_s];
            let rm_a = l.pin(rr, ra, rm_r[0], rm_r[1]);
            if rm_hv > 0.001 {
                l.quad(fill(Place::new(rm_r, rm_a), fa(with_alpha(theme::CLOSE_RED, 0.24 * rm_hv)), 7.0));
            }
            let rm_ic = self.p.label_of(fs, ICON_CLEAR, 10.0, Font::Icon);
            l.text(
                rm_ic,
                rm_a,
                (rm_r[0] + btn_s * 0.5, mid),
                0.5,
                lg.clip,
                fa(mix(theme::TEXT_FAINT, [1.0, 0.58, 0.62, 1.0], rm_hv)),
            );
            l.hit(cut(rm_r), rm_hit);

            let copy_hit = HistoryHit::CopyClosed(ct.id);
            let copy_hv = self.p.hover_anim(anim_id(54, key, 2), copy_hit, dt);
            let copy_r: R = [copy_x, mid - btn_s * 0.5, btn_s, btn_s];
            let copy_a = l.pin(rr, ra, copy_r[0], copy_r[1]);
            if copy_hv > 0.001 {
                l.quad(fill(Place::new(copy_r, copy_a), fa(with_alpha(theme::HOVER, copy_hv * 1.5)), 7.0));
            }
            let copy_ic = self.p.label_of(fs, ICON_COPY, 12.0, Font::Icon);
            l.text(
                copy_ic,
                copy_a,
                (copy_r[0] + btn_s * 0.5, mid),
                0.5,
                lg.clip,
                fa(mix(theme::TEXT_FAINT, theme::TEXT, copy_hv)),
            );
            l.hit(cut(copy_r), copy_hit);

            let open_r: R = [g.cx + 4.0, ry + 2.0, (copy_x - 6.0 - (g.cx + 4.0)).max(40.0), ENTRY_ROW_H - 4.0];
            l.hit(cut(open_r), open_hit);

            let dt_local = unix_to_local_datetime(ct.closed_at);
            let hm = dt_local.format_hm();
            let tl = self.p.label(fs, &hm, 11.5, false);
            l.text(tl, ra, (g.cx + 14.0, mid), 0.0, lg.clip, fa(theme::TEXT_FAINT));

            let text_x = g.cx + 62.0;
            let text_w = (copy_x - 10.0 - text_x).max(60.0);
            let tclip = Place::new([text_x, lg.top, text_w, lg.bottom - lg.top], ra).far_y(lg.l_bot);
            let title_str = truncate_str(ct.display_title(), 120);
            let url_disp = truncate_str(browser::display_url(&ct.url), 120);
            let sub_str = if dt_local.date_key() == today.date_key() {
                url_disp
            } else {
                format!("{} · {url_disp}", format_short_when(dt_local, today, lang))
            };
            let title_l = self.p.label(fs, &title_str, 13.0, false);
            let url_l = self.p.label(fs, &sub_str, 11.5, false);
            l.text(
                title_l,
                ra,
                (text_x, mid - 9.5),
                0.0,
                tclip,
                fa(mix(theme::TEXT, [1.0; 4], row_hv * 0.25)),
            );
            l.text(url_l, ra, (text_x, mid + 10.0), 0.0, tclip, fa(theme::TEXT_DIM));
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Раздел 2: По сайтам ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_by_site(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &HistoryStore,
        groups: &[SiteGroup],
        now: i64,
        lang: Lang,
        dt: f32,
    ) {
        self.domain_cache = groups.iter().map(|sg| sg.domain.clone()).collect();

        if groups.is_empty() {
            let lg = self.p.setup_list(l, g, list_top, 100.0, dt);
            let fa = |c: Rgba| with_alpha(c, g.fade);
            let head = self.p.label(
                fs,
                lang.pick("Пока нет посещённых сайтов", "No visited sites yet"),
                13.5,
                false,
            );
            let sub = self.p.label(
                fs,
                lang.pick(
                    "Посещённые страницы будут сгруппированы по доменам",
                    "Visited pages will be grouped by domain here",
                ),
                12.0,
                false,
            );
            l.text(head, lg.l_origin, (g.cx, lg.first_y + 18.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_DIM));
            l.text(sub, lg.l_origin, (g.cx, lg.first_y + 40.0 + g.dy), 0.0, lg.clip, fa(theme::TEXT_FAINT));
            return;
        }

        let card_h = groups.len() as f32 * SITE_ROW_H;
        let lg = self.p.setup_list(l, g, list_top, card_h + 14.0, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        let y = lg.first_y + g.dy - self.p.scroll.value;
        let ca = l.pin(g.ca, lg.l_top, g.cx, y);
        let cbr = l.pin(g.rg, ca, g.right, y + card_h);
        l.quad(
            fill(Place::new([g.cx, y, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0)
                .border(1.0, fa(CARD_BORDER)),
        );

        let today = unix_to_local_datetime(now);
        let n = groups.len();
        for (idx, sg) in groups.iter().enumerate() {
            let ry = y + idx as f32 * SITE_ROW_H;
            if ry >= lg.bottom {
                break;
            }
            if ry + SITE_ROW_H <= lg.top {
                continue;
            }
            let key = sg.anim_key();
            let mid = ry + SITE_ROW_H * 0.5;
            let ra = l.pin(ca, lg.l_top, g.cx, ry);
            let rr = l.pin(cbr, ra, g.right, ry);

            if idx + 1 < n {
                l.quad(fill(
                    Place::new([g.cx + 12.0, ry + SITE_ROW_H - 0.5, g.cw - 24.0, 1.0], ra).far_x(rr),
                    fa(DIVIDER),
                    0.0,
                ));
            }

            let open_hit = HistoryHit::OpenDomain(idx);
            let row_hv = self.p.hover_anim(anim_id(55, key, 0), open_hit, dt);
            if row_hv > 0.001 {
                let hr: R = [g.cx + 4.0, ry + 4.0, g.cw - 8.0, SITE_ROW_H - 8.0];
                let ha = l.pin(ra, ra, hr[0], hr[1]);
                let hbr = l.pin(rr, ha, hr[0] + hr[2], hr[1] + hr[3]);
                l.quad(fill(Place::new(hr, ha).far(hbr, hbr), fa(with_alpha(theme::HOVER, row_hv * 1.15)), 7.0));
            }

            let chev_x = g.right - 22.0;
            let chev = self.p.label_of(fs, ICON_CHEVRON_RIGHT, 10.0, Font::Icon);
            l.text(
                chev,
                rr,
                (chev_x, mid),
                0.5,
                lg.clip,
                fa(mix(theme::TEXT_FAINT, theme::TEXT_DIM, row_hv)),
            );

            let confirming = self.confirm == Some(ConfirmOp::Domain(sg.domain.clone()));
            let del_hit = HistoryHit::DeleteDomain(idx);
            let del_hv = self.p.hover_anim(anim_id(55, key, 1 + confirming as u64), del_hit, dt);
            let del_left = if confirming {
                let cl = self.p.label(fs, lang.pick("Удалить?", "Delete?"), 12.0, true);
                let rw = self.p.text_w(cl) + 20.0;
                let rh = 28.0;
                let rx = chev_x - 16.0 - rw;
                let ry_b = mid - rh * 0.5;
                let r_a = l.pin(rr, ra, rx, ry_b);
                let bg = mix(with_alpha(theme::CLOSE_RED, 0.72), theme::CLOSE_RED, del_hv);
                l.quad(
                    fill(Place::new([rx, ry_b, rw, rh], r_a), fa(bg), 7.0)
                        .border(1.0, fa([1.0, 0.55, 0.60, 0.55])),
                );
                l.text(cl, r_a, (rx + rw * 0.5, mid), 0.5, lg.clip, fa([1.0; 4]));
                l.hit(cut([rx, ry_b, rw, rh]), del_hit);
                rx
            } else {
                let b = 28.0;
                let rx = chev_x - 16.0 - b;
                let ry_b = mid - b * 0.5;
                let r_a = l.pin(rr, ra, rx, ry_b);
                if del_hv > 0.001 {
                    l.quad(fill(Place::new([rx, ry_b, b, b], r_a), fa(with_alpha(theme::CLOSE_RED, 0.24 * del_hv)), 7.0));
                }
                let tr = self.p.label_of(fs, ICON_TRASH, 12.5, Font::Icon);
                l.text(
                    tr,
                    r_a,
                    (rx + b * 0.5, mid),
                    0.5,
                    lg.clip,
                    fa(mix(theme::TEXT_FAINT, [1.0, 0.58, 0.62, 1.0], del_hv)),
                );
                l.hit(cut([rx, ry_b, b, b]), del_hit);
                rx
            };

            let open_r: R = [g.cx + 4.0, ry + 2.0, (del_left - 6.0 - (g.cx + 4.0)).max(40.0), SITE_ROW_H - 4.0];
            l.hit(cut(open_r), open_hit);

            let ix = g.cx + 14.0;
            let text_w = (del_left - 10.0 - ix).max(60.0);
            let tclip = Place::new([ix, lg.top, text_w, lg.bottom - lg.top], ra).far_y(lg.l_bot);
            let dom_lab = self.p.label(fs, sg.display_name(lang), 13.5, true);
            l.text(dom_lab, ra, (ix, mid - 9.5), 0.0, tclip, fa(mix(theme::TEXT, [1.0; 4], row_hv * 0.25)));

            if sg.domain != "file" && store.is_domain_excluded(&sg.domain) {
                let bx = ix + self.p.text_w(dom_lab) + 8.0;
                let pl = self.p.label(fs, lang.pick("Исключён", "Excluded"), 10.5, false);
                let pw = self.p.text_w(pl) + 12.0;
                if bx + pw < del_left - 8.0 {
                    let pa = l.pin(ra, ra, bx, mid - 17.5);
                    l.quad(fill(Place::new([bx, mid - 17.5, pw, 16.0], pa), fa(with_alpha(WARN_AMBER, 0.18)), 5.0));
                    l.text(pl, pa, (bx + pw * 0.5, mid - 9.5), 0.5, tclip, fa(WARN_AMBER));
                }
            }

            let dt_local = unix_to_local_datetime(sg.last_visited);
            let sub_txt = format!(
                "{} · {}",
                format_visits_count(sg.visit_count, lang),
                format_short_when(dt_local, today, lang)
            );
            let sub_lab = self.p.label(fs, &sub_txt, 11.5, false);
            l.text(sub_lab, ra, (ix, mid + 10.0), 0.0, tclip, fa(theme::TEXT_DIM));
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Раздел 3: Исключения (сайты без сохранения истории) ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_exclusions(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &HistoryStore,
        active_url: &str,
        lang: Lang,
        dt: f32,
    ) {
        self.exclusion_cache = store.exclusions.clone();

        let form_h = 152.0;
        let list_h = if store.exclusions.is_empty() {
            64.0
        } else {
            store.exclusions.len() as f32 * SITE_ROW_H
        };
        let total = form_h + GROUP_GAP + GROUP_HEAD_H + list_h + 16.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        let mut y = lg.first_y + g.dy - self.p.scroll.value;

        // ── Карточка добавления сайта в исключения ──
        if y + form_h > lg.top && y < lg.bottom {
            let ca = l.pin(g.ca, lg.l_top, g.cx, y);
            let cbr = l.pin(g.rg, ca, g.right, y + form_h);
            l.quad(
                fill(Place::new([g.cx, y, g.cw, form_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0)
                    .border(1.0, fa(CARD_BORDER)),
            );

            let ix = g.cx + 14.0;
            let iw = g.cw - 28.0;
            let card_clip = Place::new([ix, lg.top, iw, lg.bottom - lg.top], ca).far_y(lg.l_bot);

            let h1 = self.p.label(
                fs,
                lang.pick("Не сохранять историю для сайта", "Don't save history for a site"),
                13.5,
                true,
            );
            l.text(h1, ca, (ix, y + 22.0), 0.0, card_clip, fa(theme::TEXT));
            let intro = self.p.label(
                fs,
                lang.pick(
                    "Посещения и закрытые вкладки этих сайтов (включая поддомены) не записываются",
                    "Visits and closed tabs on these sites (including subdomains) won't be recorded",
                ),
                11.5,
                false,
            );
            l.text(intro, ca, (ix, y + 41.0), 0.0, card_clip, fa(theme::TEXT_DIM));

            // Поле ввода домена + кнопка «Текущий сайт»
            let active_dom = normalize_exclusion_domain(active_url);
            let fill_btn_w = if active_dom.is_some() {
                let fl = self.p.label(fs, lang.pick("Текущий сайт", "Current site"), 12.0, false);
                self.p.text_w(fl) + 20.0
            } else {
                0.0
            };
            let input_w = if fill_btn_w > 0.0 {
                (iw - fill_btn_w - 8.0).max(120.0)
            } else {
                iw
            };
            let val = self.exclude_input.clone();
            self.draw_input(
                fs,
                l,
                g,
                &lg,
                ca,
                [ix, y + 60.0, input_w, 34.0],
                HistoryInputTarget::ExcludeDomain,
                lang.pick("Домен или адрес, например example.com", "Domain or URL, e.g. example.com"),
                &val,
                dt,
            );
            if active_dom.is_some() {
                let fx = ix + input_w + 8.0;
                self.draw_secondary_button(
                    fs,
                    l,
                    &lg,
                    ca,
                    [fx, y + 60.0, fill_btn_w, 34.0],
                    lang.pick("Текущий сайт", "Current site"),
                    HistoryHit::ExcludeFillCurrent,
                    anim_id(58, 0, 0),
                    g.fade,
                    dt,
                );
            }

            // Нижняя строка: чекбокс «Также удалить прежние записи» + кнопка «Добавить»
            let py = y + 106.0;
            let add_txt = lang.pick("Добавить", "Add site");
            let add_lab = self.p.label(fs, add_txt, 12.5, true);
            let add_w = (self.p.text_w(add_lab) + 28.0).max(96.0);
            let add_x = g.right - 14.0 - add_w;
            self.draw_primary_button(
                fs,
                l,
                &lg,
                cbr,
                [add_x, py, add_w, 30.0],
                add_txt,
                HistoryHit::ExcludeAdd,
                true,
                anim_id(58, 1, 0),
                g.fade,
                dt,
            );

            let chk_txt = lang.pick("Также удалить прежние записи", "Also delete existing visits");
            let chk_lab = self.p.label(fs, chk_txt, 12.0, false);
            let chk_box = 16.0;
            let chk_w = (chk_box + 8.0 + self.p.text_w(chk_lab) + 12.0).min((add_x - 10.0 - ix).max(80.0));
            let chk_r: R = [ix, py + 1.0, chk_w, 28.0];
            let chk_a = l.pin(ca, ca, chk_r[0], chk_r[1]);
            let chk_hv = self.p.hover_anim(anim_id(58, 2, 0), HistoryHit::ExcludeTogglePurge, dt);
            let on = self.exclude_purge_existing;
            let on_a = self.p.anim(anim_id(58, 2, 1), on as u8 as f32, FAST, dt);

            let bx_r: R = [ix, py + 7.0, chk_box, chk_box];
            let bx_a = l.pin(chk_a, chk_a, bx_r[0], bx_r[1]);
            let box_bg = mix(mix(theme::FIELD_BG, theme::TAB_HOVER, chk_hv), theme::ACCENT, on_a);
            let box_brd = mix(mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.5), chk_hv), theme::ACCENT, on_a);
            l.quad(fill(Place::new(bx_r, bx_a), fa(box_bg), 4.0).border(1.0, fa(box_brd)));
            if on_a > 0.05 {
                let ic = self.p.label_of(fs, ICON_CHECK, 9.5, Font::Icon);
                l.text(
                    ic,
                    bx_a,
                    (bx_r[0] + chk_box * 0.5, bx_r[1] + chk_box * 0.5),
                    0.5,
                    lg.clip,
                    fa(with_alpha([1.0; 4], on_a)),
                );
            }
            let chk_clip = Place::new(
                [ix + chk_box + 8.0, lg.top, (add_x - 10.0 - (ix + chk_box + 8.0)).max(40.0), lg.bottom - lg.top],
                chk_a,
            )
            .far_y(lg.l_bot);
            l.text(
                chk_lab,
                chk_a,
                (ix + chk_box + 8.0, py + 15.0),
                0.0,
                chk_clip,
                fa(mix(theme::TEXT_DIM, theme::TEXT, chk_hv.max(on_a * 0.7))),
            );
            l.hit(cut(chk_r), HistoryHit::ExcludeTogglePurge);
        }
        y += form_h + GROUP_GAP;

        // ── Заголовок списка исключений ──
        if y + GROUP_HEAD_H > lg.top && y < lg.bottom {
            let ha = l.pin(g.ca, lg.l_top, g.cx, y);
            let hr = l.pin(g.rg, ha, g.right, y);
            let hl = self.p.label(fs, lang.pick("Исключённые сайты", "Excluded sites"), 12.5, true);
            l.text(hl, ha, (g.cx + 2.0, y + 10.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
            if !store.exclusions.is_empty() {
                let cnt = store.exclusions.len().to_string();
                let cl = self.p.label(fs, &cnt, 11.5, false);
                l.text(cl, hr, (g.right - 2.0, y + 10.0), 1.0, lg.clip, fa(theme::TEXT_FAINT));
            }
        }
        y += GROUP_HEAD_H;

        // ── Список исключённых сайтов ──
        let ca = l.pin(g.ca, lg.l_top, g.cx, y);
        let cbr = l.pin(g.rg, ca, g.right, y + list_h);
        l.quad(
            fill(Place::new([g.cx, y, g.cw, list_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0)
                .border(1.0, fa(CARD_BORDER)),
        );

        if store.exclusions.is_empty() {
            if y + list_h > lg.top && y < lg.bottom {
                let ix = g.cx + 14.0;
                let tclip = Place::new([ix, lg.top, (g.cw - 28.0).max(60.0), lg.bottom - lg.top], ca).far_y(lg.l_bot);
                let h = self.p.label(fs, lang.pick("Список исключений пуст", "No excluded sites yet"), 13.0, false);
                let s = self.p.label(
                    fs,
                    lang.pick(
                        "Добавьте домен выше, чтобы браузер не сохранял его в истории",
                        "Add a domain above to keep it out of your browsing history",
                    ),
                    11.5,
                    false,
                );
                l.text(h, ca, (ix, y + 22.0), 0.0, tclip, fa(theme::TEXT_DIM));
                l.text(s, ca, (ix, y + 42.0), 0.0, tclip, fa(theme::TEXT_FAINT));
            }
        } else {
            let n = store.exclusions.len();
            for (idx, dom) in store.exclusions.iter().enumerate() {
                let ry = y + idx as f32 * SITE_ROW_H;
                if ry >= lg.bottom {
                    break;
                }
                if ry + SITE_ROW_H <= lg.top {
                    continue;
                }
                let mid = ry + SITE_ROW_H * 0.5;
                let ra = l.pin(ca, lg.l_top, g.cx, ry);
                let rr = l.pin(cbr, ra, g.right, ry);

                if idx + 1 < n {
                    l.quad(fill(
                        Place::new([g.cx + 12.0, ry + SITE_ROW_H - 0.5, g.cw - 24.0, 1.0], ra).far_x(rr),
                        fa(DIVIDER),
                        0.0,
                    ));
                }

                // Кнопка удаления из списка исключений (справа)
                let btn_s = 28.0;
                let rm_x = g.right - 12.0 - btn_s;
                let rm_r: R = [rm_x, mid - btn_s * 0.5, btn_s, btn_s];
                let rm_a = l.pin(rr, ra, rm_r[0], rm_r[1]);
                let rm_hit = HistoryHit::RemoveExclusion(idx);
                let rm_hv = self.p.hover_anim(anim_id(59, idx as u64, 0), rm_hit, dt);
                if rm_hv > 0.001 {
                    l.quad(fill(Place::new(rm_r, rm_a), fa(with_alpha(theme::CLOSE_RED, 0.24 * rm_hv)), 7.0));
                }
                let tr = self.p.label_of(fs, ICON_TRASH, 12.5, Font::Icon);
                l.text(
                    tr,
                    rm_a,
                    (rm_r[0] + btn_s * 0.5, mid),
                    0.5,
                    lg.clip,
                    fa(mix(theme::TEXT_DIM, [1.0, 0.58, 0.62, 1.0], rm_hv)),
                );
                l.hit(cut(rm_r), rm_hit);

                // Если в истории остались прежние записи этого сайта — кнопка их быстрой очистки
                let old_count = store.count_entries_matching_rule(dom);
                let mut left_edge = rm_x;
                if old_count > 0 {
                    let confirming = self.confirm == Some(ConfirmOp::PurgeExclusion(dom.clone()));
                    let ptxt = if confirming {
                        lang.pick("Точно удалить?", "Confirm?").to_string()
                    } else {
                        match lang {
                            Lang::Ru => format!("Очистить ({old_count})"),
                            Lang::En => format!("Clear ({old_count})"),
                        }
                    };
                    let plab = self.p.label(fs, &ptxt, 11.5, confirming);
                    let pw = (self.p.text_w(plab) + 18.0).min(130.0);
                    let pr: R = [rm_x - 8.0 - pw, mid - 13.0, pw, 26.0];
                    self.draw_danger_button(
                        fs,
                        l,
                        &lg,
                        rr,
                        pr,
                        &ptxt,
                        HistoryHit::PurgeExclusion(idx),
                        confirming,
                        anim_id(59, idx as u64, 1),
                        g.fade,
                        dt,
                    );
                    left_edge = pr[0];
                }

                let ix = g.cx + 14.0;
                let text_w = (left_edge - 12.0 - ix).max(60.0);
                let tclip = Place::new([ix, lg.top, text_w, lg.bottom - lg.top], ra).far_y(lg.l_bot);
                let dl = self.p.label(fs, dom, 13.5, true);
                let sub_txt = if old_count > 0 {
                    match lang {
                        Lang::Ru => format!("Новые не сохраняются · прежних записей: {old_count}"),
                        Lang::En => format!("New visits not saved · {old_count} earlier entries remain"),
                    }
                } else {
                    lang.pick(
                        "История и закрытые вкладки не сохраняются (включая поддомены)",
                        "Visits and closed tabs not saved (including subdomains)",
                    )
                    .to_string()
                };
                let sl = self.p.label(fs, &sub_txt, 11.5, false);
                l.text(dl, ra, (ix, mid - 9.5), 0.0, tclip, fa(theme::TEXT));
                l.text(sl, ra, (ix, mid + 10.0), 0.0, tclip, fa(theme::TEXT_DIM));
            }
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Раздел 4: Очистка и статистика ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_cleanup(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &HistoryStore,
        save_history: bool,
        clear_on_exit: bool,
        now: i64,
        lang: Lang,
        dt: f32,
    ) {
        let stats = store.stats(now);
        let stats_h = 90.0;
        let ranges = [
            ClearRange::LastHour,
            ClearRange::Last24Hours,
            ClearRange::Last7Days,
            ClearRange::Last30Days,
            ClearRange::AllTime,
        ];
        let row_h = 56.0;
        let clear_h = 44.0 + ranges.len() as f32 * row_h;
        let total = stats_h + 14.0 + clear_h + 14.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

        let mut y = lg.first_y + g.dy - self.p.scroll.value;

        // ── Карточка 1: Сводка ──
        if y + stats_h > lg.top && y < lg.bottom {
            let ca = l.pin(g.ca, lg.l_top, g.cx, y);
            let cbr = l.pin(g.rg, ca, g.right, y + stats_h);
            l.quad(
                fill(Place::new([g.cx, y, g.cw, stats_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0)
                    .border(1.0, fa(CARD_BORDER)),
            );

            let ix = g.cx + 14.0;
            let ir = g.right - 14.0;

            let set_txt = lang.pick("Параметры", "Settings");
            let set_lab = self.p.label(fs, set_txt, 12.0, false);
            let set_w = (self.p.text_w(set_lab) + 22.0).max(86.0);
            let set_r: R = [ir - set_w, y + 14.0, set_w, 28.0];
            self.draw_secondary_button(
                fs,
                l,
                &lg,
                cbr,
                set_r,
                set_txt,
                HistoryHit::OpenPrivacySettings,
                anim_id(56, 0, 0),
                g.fade,
                dt,
            );

            let tclip_w = (set_r[0] - 10.0 - ix).max(60.0);
            let tclip = Place::new([ix, lg.top, tclip_w, lg.bottom - lg.top], ca).far_y(lg.l_bot);
            let full_clip = Place::new([ix, lg.top, (g.cw - 28.0).max(60.0), lg.bottom - lg.top], ca).far_y(lg.l_bot);

            let h1 = self.p.label(fs, lang.pick("Сводка истории", "History summary"), 13.5, true);
            l.text(h1, ca, (ix, y + 23.0), 0.0, tclip, fa(theme::TEXT));

            let excl_n = store.exclusions.len();
            let line2 = match lang {
                Lang::Ru if excl_n > 0 => format!(
                    "Записей: {}  ·  Сайтов: {}  ·  Сегодня: {}  ·  Исключений: {excl_n}",
                    stats.total_visits, stats.unique_sites, stats.today_visits
                ),
                Lang::Ru => format!(
                    "Записей: {}  ·  Сайтов: {}  ·  Сегодня: {}",
                    stats.total_visits, stats.unique_sites, stats.today_visits
                ),
                Lang::En if excl_n > 0 => format!(
                    "Visits: {}  ·  Sites: {}  ·  Today: {}  ·  Excluded: {excl_n}",
                    stats.total_visits, stats.unique_sites, stats.today_visits
                ),
                Lang::En => format!(
                    "Visits: {}  ·  Sites: {}  ·  Today: {}",
                    stats.total_visits, stats.unique_sites, stats.today_visits
                ),
            };
            let l2 = self.p.label(fs, &line2, 12.0, false);
            l.text(l2, ca, (ix, y + 46.0), 0.0, full_clip, fa(theme::TEXT_DIM));

            let rec_s = if save_history {
                lang.pick("вкл.", "on")
            } else {
                lang.pick("выкл.", "off")
            };
            let exit_s = if clear_on_exit {
                lang.pick("вкл.", "on")
            } else {
                lang.pick("выкл.", "off")
            };
            let line3 = match lang {
                Lang::Ru => format!("Запись истории: {rec_s}  ·  Очистка при выходе: {exit_s}"),
                Lang::En => format!("History recording: {rec_s}  ·  Clear on exit: {exit_s}"),
            };
            let l3 = self.p.label(fs, &line3, 11.5, false);
            l.text(l3, ca, (ix, y + 68.0), 0.0, full_clip, fa(theme::TEXT_FAINT));
        }
        y += stats_h + 14.0;

        // ── Карточка 2: Очистить за период ──
        if y + clear_h > lg.top && y < lg.bottom {
            let ca = l.pin(g.ca, lg.l_top, g.cx, y);
            let cbr = l.pin(g.rg, ca, g.right, y + clear_h);
            l.quad(
                fill(Place::new([g.cx, y, g.cw, clear_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0)
                    .border(1.0, fa(CARD_BORDER)),
            );

            let ix = g.cx + 14.0;
            let ir = g.right - 14.0;
            let h1 = self.p.label(fs, lang.pick("Очистить историю", "Clear browsing history"), 13.5, true);
            l.text(h1, ca, (ix, y + 23.0), 0.0, lg.clip, fa(theme::TEXT));

            let mut ry = y + 44.0;
            for (ri, range) in ranges.into_iter().enumerate() {
                if ry >= lg.bottom {
                    break;
                }
                if ry + row_h <= lg.top {
                    ry += row_h;
                    continue;
                }
                let mid = ry + row_h * 0.5;
                l.quad(fill(
                    Place::new([g.cx + 12.0, ry, g.cw - 24.0, 1.0], ca).far_x(cbr),
                    fa(DIVIDER),
                    0.0,
                ));

                let confirming = self.confirm == Some(ConfirmOp::ClearRange(range));
                let danger = range == ClearRange::AllTime;
                let btn_txt = if confirming {
                    lang.pick("Точно удалить?", "Confirm clear?")
                } else {
                    lang.pick("Очистить", "Clear")
                };
                let bl = self.p.label(fs, btn_txt, 12.0, confirming || danger);
                let bw = (self.p.text_w(bl) + 22.0).max(96.0);
                let br: R = [ir - bw, mid - 14.0, bw, 28.0];
                let hit = HistoryHit::ClearRange(range);
                if confirming || danger {
                    self.draw_danger_button(
                        fs,
                        l,
                        &lg,
                        cbr,
                        br,
                        btn_txt,
                        hit,
                        confirming,
                        anim_id(57, ri as u64, 0),
                        g.fade,
                        dt,
                    );
                } else {
                    self.draw_secondary_button(
                        fs,
                        l,
                        &lg,
                        cbr,
                        br,
                        btn_txt,
                        hit,
                        anim_id(57, ri as u64, 0),
                        g.fade,
                        dt,
                    );
                }

                let text_w = (br[0] - 12.0 - ix).max(60.0);
                let tclip = Place::new([ix, lg.top, text_w, lg.bottom - lg.top], ca).far_y(lg.l_bot);
                let tl = self.p.label(fs, range.title(lang), 13.0, false);
                let sl = self.p.label(fs, range.subtitle(lang), 11.5, false);
                l.text(tl, ca, (ix, mid - 9.0), 0.0, tclip, fa(theme::TEXT));
                l.text(sl, ca, (ix, mid + 10.0), 0.0, tclip, fa(theme::TEXT_DIM));
                ry += row_h;
            }
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Вспомогательные элементы (поле ввода, кнопки) ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_input(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        g: &ChromeGeom,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        target: HistoryInputTarget,
        placeholder: &str,
        value: &str,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |rect: R| vcut(rect, lg.top, lg.bottom);

        let a = l.pin(parent_a, parent_a, r[0], r[1]);
        let br = l.pin(parent_a, a, r[0] + r[2], r[1] + r[3]);
        let place = Place::new(r, a).far(br, br);
        let focused = self.focus == target;
        let hit = HistoryHit::Input(target);
        let hv = self.p.hover_anim(anim_id(60, target as u64, 0), hit, dt);
        let act = self.p.anim(anim_id(60, target as u64, 1), focused as u8 as f32, FAST, dt);
        let bg = mix(theme::FIELD_BG, theme::FIELD_BG_FOCUS, act);
        let border = mix(
            mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.7), hv),
            theme::ACCENT,
            act * 0.75,
        );
        l.quad(fill(place, fa(bg), 8.0).border(1.0, fa(border)));
        l.hit(cut(r), hit);

        let mid = r[1] + r[3] * 0.5;
        let tx = r[0] + 10.0;
        let text_w = (r[2] - 20.0).max(20.0);
        let text_end = tx + text_w - 2.0;
        if let Some(tclip) = lg.clip_rect(l, [tx, r[1], text_w, r[3]], a, Some(br), Some(br)) {
            if value.is_empty() {
                let ph = self.p.label(fs, placeholder, 12.5, false);
                l.text(ph, a, (tx, mid), 0.0, tclip, fa(theme::TEXT_FAINT));
                if focused {
                    l.quad(fill(
                        Place::new([tx, mid - 7.5, 1.5, 15.0], a),
                        fa(with_alpha(theme::ACCENT, 0.9)),
                        0.75,
                    ));
                }
            } else {
                let vl = self.p.label(fs, value, 12.5, false);
                let vw_log = self.p.text_w(vl);
                if tx + vw_log <= text_end {
                    let qa = l.pin(a, a, tx, mid);
                    l.text(vl, qa, (tx, mid), 0.0, tclip, fa(theme::TEXT));
                    if focused {
                        let caret = l.shift(qa, vw_log * self.p.scale, self.p.scale);
                        l.quad(fill(
                            Place::new([l.x(caret) + 1.0, mid - 7.5, 1.5, 15.0], caret),
                            fa(with_alpha(theme::ACCENT, 0.9)),
                            0.75,
                        ));
                    }
                } else {
                    let qa = l.pin(br, a, text_end, mid);
                    l.text(vl, qa, (text_end, mid), 1.0, tclip, fa(theme::TEXT));
                    if focused {
                        l.quad(fill(
                            Place::new([text_end + 1.0, mid - 7.5, 1.5, 15.0], qa),
                            fa(with_alpha(theme::ACCENT, 0.9)),
                            0.75,
                        ));
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_primary_button(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        text: &str,
        hit: HistoryHit,
        enabled: bool,
        aid: u64,
        fade: f32,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |rect: R| vcut(rect, lg.top, lg.bottom);
        let a = l.pin(parent_a, parent_a, r[0], r[1]);
        let hv = if enabled { self.p.hover_anim(aid, hit, dt) } else { 0.0 };
        let (bg, border, tc) = if enabled {
            (
                mix(with_alpha(theme::ACCENT_DIM, 0.72), theme::ACCENT, hv * 0.45),
                mix(with_alpha(theme::ACCENT, 0.45), theme::ACCENT, hv * 0.8),
                mix(theme::TEXT, [1.0; 4], hv * 0.5),
            )
        } else {
            (theme::FIELD_BG, CARD_BORDER, theme::TEXT_FAINT)
        };
        l.quad(fill(Place::new(r, a), fa(bg), 8.0).border(1.0, fa(border)));
        let lab = self.p.label(fs, text, 12.5, true);
        l.text(lab, a, (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5), 0.5, lg.clip, fa(tc));
        if enabled {
            l.hit(cut(r), hit);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_secondary_button(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        text: &str,
        hit: HistoryHit,
        aid: u64,
        fade: f32,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |rect: R| vcut(rect, lg.top, lg.bottom);
        let a = l.pin(parent_a, parent_a, r[0], r[1]);
        let hv = self.p.hover_anim(aid, hit, dt);
        let bg = mix(theme::FIELD_BG, theme::TAB_HOVER, hv);
        let border = mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.45), hv);
        l.quad(fill(Place::new(r, a), fa(bg), 8.0).border(1.0, fa(border)));
        let lab = self.p.label(fs, text, 12.0, false);
        l.text(
            lab,
            a,
            (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5),
            0.5,
            lg.clip,
            fa(mix(theme::TEXT_DIM, theme::TEXT, 0.5 + 0.5 * hv)),
        );
        l.hit(cut(r), hit);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_danger_button(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<HistoryHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        text: &str,
        hit: HistoryHit,
        confirming: bool,
        aid: u64,
        fade: f32,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |rect: R| vcut(rect, lg.top, lg.bottom);
        let a = l.pin(parent_a, parent_a, r[0], r[1]);
        let hv = self.p.hover_anim(aid, hit, dt);
        let (bg, brd, tc) = if confirming {
            (
                mix(with_alpha(theme::CLOSE_RED, 0.34), with_alpha(theme::CLOSE_RED, 0.52), hv),
                with_alpha(theme::CLOSE_RED, 0.80),
                [1.0, 0.88, 0.90, 1.0],
            )
        } else {
            (
                mix(with_alpha(theme::CLOSE_RED, 0.14), with_alpha(theme::CLOSE_RED, 0.28), hv),
                mix(with_alpha(theme::CLOSE_RED, 0.38), with_alpha(theme::CLOSE_RED, 0.65), hv),
                mix([1.0, 0.78, 0.80, 1.0], [1.0, 0.92, 0.93, 1.0], hv),
            )
        };
        l.quad(fill(Place::new(r, a), fa(bg), 8.0).border(1.0, fa(brd)));
        let lab = self.p.label(fs, text, 12.0, confirming);
        l.text(lab, a, (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5), 0.5, lg.clip, fa(tc));
        l.hit(cut(r), hit);
    }

    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        self.p.build(bg, texts)
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    out
}

fn format_history_filter_summary(
    scope: HistoryDisplayScope,
    limit: u32,
    overridden: bool,
    hidden: usize,
    total: usize,
    lang: Lang,
) -> String {
    if overridden {
        return match lang {
            Lang::Ru => format!("Показана вся история ({total})"),
            Lang::En => format!("Showing all history ({total})"),
        };
    }
    let mut parts: Vec<String> = Vec::new();
    if scope == HistoryDisplayScope::TodayOnly {
        parts.push(lang.pick("Только сегодняшние", "Today only").into());
    }
    if limit > 0 {
        parts.push(match lang {
            Lang::Ru => format!("последние {limit}"),
            Lang::En => format!("last {limit}"),
        });
    }
    let base = parts.join(" · ");
    if hidden > 0 {
        match lang {
            Lang::Ru => format!("{base} (скрыто {hidden})"),
            Lang::En => format!("{base} ({hidden} hidden)"),
        }
    } else {
        base
    }
}

fn push_capped(dst: &mut String, text: &str, max_chars: usize) {
    let cur = dst.chars().count();
    if cur >= max_chars {
        return;
    }
    for ch in text.chars().take(max_chars - cur) {
        dst.push(ch);
    }
}

fn pop_str(dst: &mut String, word: bool) {
    if word {
        let t = dst.trim_end().len();
        dst.truncate(dst[..t].rfind(' ').map_or(0, |i| i + 1));
    } else {
        dst.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx;

    fn sample_store() -> HistoryStore {
        let mut store = HistoryStore::empty();
        let now = now_unix_secs();
        store.record_visit_at(1, "https://github.com/rust-lang/rust", Some("Rust Language"), now - 120);
        store.record_visit_at(1, "https://docs.rs/wgpu/latest/wgpu/", Some("wgpu - Rust"), now - 3_800);
        store.record_visit_at(2, "https://github.com/issues", Some("GitHub Issues"), now - 90_000);
        store.record_closed_tab_at("https://example.com/article", "Interesting Article", now - 60);
        let _ = store.add_exclusion("private.example", false);
        let _ = store.add_exclusion("github.com", false);
        store
    }

    #[test]
    fn sidebar_titles_fit_and_all_sections_render_cleanly() {
        let mut fs = gfx::make_font_system();
        let mut ui = HistoryUi::new();
        let store = sample_store();
        let max_side_w = SIDE - 48.0;
        let active_url = "https://news.ycombinator.com/item?id=1";

        for lang in Lang::ALL {
            for title in section_titles(lang) {
                let lab = ui.p.label(&mut fs, title, 13.5, false);
                let w = ui.p.text_w(lab);
                assert!(w <= max_side_w, "history section {title:?} ({lang:?}) too wide: {w:.1} > {max_side_w:.1}");
            }

            ui.open(Duration::from_secs(60), Some(1.0));
            let icon_l = ui.p.label_of(&mut fs, MenuKind::History.icon(), 13.5, Font::Icon);
            assert!(ui.p.text_w(icon_l) > 0.0, "history icon glyph rendered empty");

            for sec in 0..SECTION_COUNT {
                ui.select_section(sec);
                ui.update(
                    &mut fs,
                    1.0,
                    0.016,
                    &store,
                    active_url,
                    true,
                    false,
                    HistoryDisplayScope::All,
                    0,
                    lang,
                    (1280.0, 800.0),
                );
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                let bounds = ui.build(&mut bg, &mut texts);
                assert!(bounds[2] > 0 && bounds[3] > 0, "empty bounds for section {sec} ({lang:?})");
                assert!(!bg.is_empty());
                assert!(!texts.is_empty());
                for t in &texts {
                    let text_right = t.x + t.label.width();
                    let clip_right = t.clip[2];
                    assert!(
                        text_right <= clip_right + 1.0,
                        "text clipped in history section {sec} ({lang:?}): {:?} right={text_right:.1} > clip={clip_right:.1}",
                        t.label.text()
                    );
                }
            }

            // Фильтр «Только сегодняшние · последние 10» рендерится без обрезки и кнопка «Показать все» кликабельна
            ui.select_section(SEC_ALL);
            ui.update(
                &mut fs,
                1.0,
                0.016,
                &store,
                active_url,
                true,
                false,
                HistoryDisplayScope::TodayOnly,
                10,
                lang,
                (1280.0, 800.0),
            );
            let mut bg_f = Vec::new();
            let mut texts_f = Vec::new();
            ui.build(&mut bg_f, &mut texts_f);
            for t in &texts_f {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.0,
                    "text clipped in filtered history ({lang:?}): {:?}",
                    t.label.text()
                );
            }

            // Баннер при выключенной записи истории не обрезается и кнопка «Включить» кликабельна
            ui.select_section(SEC_ALL);
            ui.update(
                &mut fs,
                1.0,
                0.016,
                &store,
                active_url,
                false,
                false,
                HistoryDisplayScope::All,
                0,
                lang,
                (1280.0, 800.0),
            );
            let mut found_enable = false;
            for y in (180..240).step_by(4) {
                for x in (850..1040).step_by(10) {
                    if ui.hit((x as f32, y as f32)) == HistoryHit::EnableRecording {
                        found_enable = true;
                        break;
                    }
                }
                if found_enable {
                    break;
                }
            }
            assert!(found_enable, "EnableRecording button not clickable ({lang:?})");

            // Поиск, Enter и переходы в другие окна
            ui.set_query("wgpu");
            ui.update(
                &mut fs,
                1.0,
                0.016,
                &store,
                active_url,
                true,
                false,
                HistoryDisplayScope::All,
                0,
                lang,
                (1280.0, 800.0),
            );
            assert_eq!(
                ui.handle_enter(&store, lang),
                HistoryAction::OpenUrl { url: "https://docs.rs/wgpu/latest/wgpu/".into(), background: false }
            );
            ui.set_query("");

            // В боковой колонке доступны переходы во все остальные окна меню
            ui.select_section(SEC_ALL);
            ui.update(
                &mut fs,
                1.0,
                0.016,
                &store,
                active_url,
                true,
                false,
                HistoryDisplayScope::All,
                0,
                lang,
                (1280.0, 800.0),
            );
            let mut switched = Vec::new();
            for y in (450..660).step_by(4) {
                if let HistoryHit::SwitchMenu(k) = ui.hit((300.0, y as f32))
                    && !switched.contains(&k)
                {
                    switched.push(k);
                }
            }
            let expected: Vec<MenuKind> = MenuKind::ALL.into_iter().filter(|&k| k != MenuKind::History).collect();
            assert_eq!(switched, expected, "sidebar switcher mismatch in History ({lang:?})");
        }
    }

    #[test]
    fn interactive_flows_open_delete_domain_exclusions_and_two_click_cleanup() {
        let store = sample_store();
        let mut ui = HistoryUi::new();
        let active_url = "https://www.secret.example.org/login";
        ui.open(Duration::from_secs(60), Some(1.0));

        // Обычный и средний клик по записи
        let id0 = store.entries[0].id;
        assert_eq!(
            ui.apply_hit(HistoryHit::OpenEntry(id0), &store, active_url, Lang::Ru),
            HistoryAction::OpenUrl { url: store.entries[0].url.clone(), background: false }
        );
        assert_eq!(
            ui.apply_middle_hit(HistoryHit::OpenEntry(id0), &store),
            HistoryAction::OpenUrl { url: store.entries[0].url.clone(), background: true }
        );

        // Двухкликовое подтверждение очистки периода
        assert_eq!(
            ui.apply_hit(HistoryHit::ClearRange(ClearRange::LastHour), &store, active_url, Lang::Ru),
            HistoryAction::None
        );
        assert_eq!(ui.confirm, Some(ConfirmOp::ClearRange(ClearRange::LastHour)));
        assert_eq!(
            ui.apply_hit(HistoryHit::ClearRange(ClearRange::LastHour), &store, active_url, Lang::Ru),
            HistoryAction::ClearRange(ClearRange::LastHour)
        );
        assert!(ui.confirm.is_none());

        // Просмотр домена из «По сайтам», быстрое переключение исключения и возврат по Esc
        let mut fs = gfx::make_font_system();
        ui.select_section(SEC_SITES);
        ui.update(
            &mut fs,
            1.0,
            0.016,
            &store,
            active_url,
            true,
            false,
            HistoryDisplayScope::All,
            0,
            Lang::Ru,
            (1280.0, 800.0),
        );
        assert_eq!(ui.apply_hit(HistoryHit::OpenDomain(0), &store, active_url, Lang::Ru), HistoryAction::None);
        assert_eq!(ui.selected_domain.as_deref(), Some("github.com"));
        // github.com уже в списке исключений -> клик снимает исключение
        assert_eq!(
            ui.apply_hit(HistoryHit::ToggleExcludeSelectedDomain, &store, active_url, Lang::Ru),
            HistoryAction::RemoveExclusion("github.com".into())
        );
        ui.handle_escape();
        assert!(ui.selected_domain.is_none());
        assert!(ui.is_open());

        // Раздел «Исключения»: заполнение текущим сайтом, флажок удаления прежних и отправка по Enter
        ui.select_section(SEC_EXCLUSIONS);
        assert_eq!(ui.focus, HistoryInputTarget::ExcludeDomain);
        ui.update(
            &mut fs,
            1.0,
            0.016,
            &store,
            active_url,
            true,
            false,
            HistoryDisplayScope::All,
            0,
            Lang::Ru,
            (1280.0, 800.0),
        );
        assert_eq!(ui.apply_hit(HistoryHit::ExcludeFillCurrent, &store, active_url, Lang::Ru), HistoryAction::None);
        assert_eq!(ui.exclude_input, "secret.example.org");
        ui.apply_hit(HistoryHit::ExcludeTogglePurge, &store, active_url, Lang::Ru);
        assert!(ui.exclude_purge_existing);
        assert_eq!(
            ui.handle_enter(&store, Lang::Ru),
            HistoryAction::AddExclusion { domain: "secret.example.org".into(), purge_existing: true }
        );
        assert!(ui.exclude_input.is_empty());

        // Удаление исключения и 2-кликовая очистка оставшихся записей
        assert_eq!(
            ui.apply_hit(HistoryHit::PurgeExclusion(0), &store, active_url, Lang::Ru),
            HistoryAction::None
        );
        assert_eq!(
            ui.apply_hit(HistoryHit::PurgeExclusion(0), &store, active_url, Lang::Ru),
            HistoryAction::PurgeExclusion("github.com".into())
        );
        assert_eq!(
            ui.apply_hit(HistoryHit::RemoveExclusion(1), &store, active_url, Lang::Ru),
            HistoryAction::RemoveExclusion("private.example".into())
        );
    }

    #[test]
    fn scrolled_exclusions_input_stays_clipped_within_list_viewport() {
        let mut fs = gfx::make_font_system();
        let mut ui = HistoryUi::new();
        let mut store = sample_store();
        for i in 0..10 {
            let _ = store.add_exclusion(&format!("site{i}.example.com"), false);
        }
        let win: (f32, f32) = (900.0, 380.0);
        let scale = 1.25f32;
        let mw = (win.0 - 48.0).clamp(320.0, 820.0);
        let mh = (win.1 - 48.0).clamp(220.0, 540.0);
        let mx = (win.0 - mw) * 0.5;
        let my = (win.1 - mh) * 0.5;
        let side_right_px = ((mx + SIDE) * scale).round();
        let list_top_px = ((my + 58.0) * scale).round();
        let list_bot_px = ((my + mh - 10.0) * scale).round();

        ui.open(Duration::from_secs(60), Some(1.0));
        ui.select_section(SEC_EXCLUSIONS);
        ui.exclude_input = "example.org".into();
        ui.update(
            &mut fs,
            scale,
            0.016,
            &store,
            "https://example.org",
            true,
            false,
            HistoryDisplayScope::All,
            0,
            Lang::Ru,
            win,
        );
        assert!(ui.p.scroll_max > 80.0);
        for scroll in [0.0f32, 50.0, 90.0, 140.0, ui.p.scroll_max] {
            ui.p.scroll.snap(scroll);
            ui.update(
                &mut fs,
                scale,
                0.016,
                &store,
                "https://example.org",
                true,
                false,
                HistoryDisplayScope::All,
                0,
                Lang::Ru,
                win,
            );
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                let is_header_title = t.label.text() == section_titles(Lang::Ru)[SEC_EXCLUSIONS]
                    && t.y < list_top_px;
                if t.clip[0] >= side_right_px - 1.0 && !is_header_title {
                    assert!(
                        t.clip[1] >= list_top_px - 1.0 && t.clip[3] <= list_bot_px + 1.0,
                        "history exclusions scroll={scroll}: text {:?} clip {:?} outside [{list_top_px}, {list_bot_px}]",
                        t.label.text(),
                        t.clip
                    );
                }
            }
        }
    }
}
