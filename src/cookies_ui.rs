//! Окно управления cookie: модальная панель поверх размытого браузера,
//! по стилю, физике и пиксельной привязке единая с «Параметрами», «Расширениями» и «Паролями».
//! Открывается по `Ctrl + ;`, кнопкой щита на панели инструментов или из «Параметры → Приватность».

use std::time::Duration;

use glyphon::FontSystem;

use crate::anim::FAST;
use crate::cookies::{
    CookieItem, CookieKey, CookiePolicy, CookieStore, SameSiteKind, extract_host, fnv1a_24,
    normalize_domain, now_unix_secs, site_rule_domain,
};
use crate::gfx::{Quad, Text};
use crate::i18n::{self, Lang};
use crate::panel::{
    ChromeCfg, ChromeGeom, Font, ICON_CLEAR, Lay, ListGeom, MenuKind, Panel, Place, Q, R, SIDE, TL, anim_id,
    norm, vcut,
};
use crate::theme::{self, Rgba, mix, with_alpha};

const SECTION_COUNT: usize = 4;

fn section_titles(lang: Lang) -> [&'static str; SECTION_COUNT] {
    lang.pick(
        ["Этот сайт", "Все сайты", "Правила", "Очистка"],
        ["This site", "All sites", "Rules", "Cleanup"],
    )
}

const ICON_ADD: &str = "\u{E710}";
const ICON_REFRESH: &str = "\u{E72C}";
const ICON_COPY: &str = "\u{E8C8}";
const ICON_EDIT: &str = "\u{E70F}";
const ICON_TRASH: &str = "\u{E74D}";
const ICON_PIN: &str = "\u{E718}";
const ICON_CHEVRON_RIGHT: &str = "\u{E76C}";
const ICON_IMPORT: &str = "\u{E896}";
const ICON_EXPORT: &str = "\u{E898}";

const ROW_H: f32 = 66.0;
const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.028];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.06];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.05];
const GOOD_GREEN: Rgba = [0.40, 0.84, 0.58, 1.0];
const WARN_AMBER: Rgba = [0.95, 0.74, 0.34, 1.0];
const ERR_RED: Rgba = [0.96, 0.42, 0.48, 1.0];

const FIELD_MAX: usize = 256;
const VALUE_MAX: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CookieInputTarget {
    Search,
    EditName,
    EditValue,
    EditDomain,
    EditPath,
    RuleDomain,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CookieHit {
    None,
    Outside,
    Panel,
    Section(usize),
    SwitchMenu(MenuKind),
    SearchBox,
    ClearSearch,
    CloseNotice,
    // Шапка
    AddNew,
    Refresh,
    Back,
    // Поля ввода
    Input(CookieInputTarget),
    // Карточка политики текущего/открытого сайта
    SitePolicy(Option<CookiePolicy>),
    ClearSiteCookies,
    // Строки cookie (индекс в CookieStore::items)
    CopyCookie(usize),
    EditCookie(usize),
    DeleteCookie(usize),
    // Строки доменов в «Все сайты» (индекс в CookiesUi::domain_cache)
    OpenDomain(usize),
    ToggleProtectDomain(usize),
    DeleteDomain(usize),
    // Форма добавления/редактирования cookie
    EditExpiry(usize),
    EditToggleSecure,
    EditToggleHttpOnly,
    EditSameSite(SameSiteKind),
    EditSave,
    // Раздел «Правила»
    RuleFillCurrent,
    RuleNewPolicy(CookiePolicy),
    RuleAdd,
    RuleSetPolicy(usize, CookiePolicy),
    RuleDelete(usize),
    // Раздел «Очистка»
    ClearLastHour,
    ClearLast24h,
    ClearUnprotected,
    DeleteAllCookies,
    ClearCookiesAndStorage,
    ExportSiteJson,
    ExportAllJson,
    ImportJson,
}

impl CookieHit {
    pub fn clickable(self) -> bool {
        !matches!(self, CookieHit::None | CookieHit::Outside | CookieHit::Panel)
    }

    pub fn is_text_input(self) -> bool {
        matches!(self, CookieHit::SearchBox | CookieHit::Input(_))
    }
}

/// Команда высокого уровня для `main.rs`.
#[derive(Clone, Debug)]
pub enum CookieAction {
    None,
    ClearNotice,
    SetError(String),
    Refresh,
    SaveCookie {
        old_key: Option<CookieKey>,
        item: CookieItem,
    },
    CopyValue(usize),
    DeleteCookie(CookieKey),
    DeleteDomain {
        domain: String,
        include_parents: bool,
    },
    SetDomainPolicy {
        domain: String,
        policy: Option<CookiePolicy>,
    },
    ClearLastHour,
    ClearLast24h,
    ClearUnprotected,
    DeleteAll,
    ClearStorage,
    ExportSite,
    ExportAll,
    ImportJson,
    SwitchMenu(MenuKind),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConfirmOp {
    Cookie(CookieKey),
    Domain(String),
    ActiveSite,
    ClearLastHour,
    ClearLast24h,
    ClearUnprotected,
    DeleteAll,
    ClearStorage,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExpiryPreset {
    KeepExisting,
    Session,
    Day1,
    Days7,
    Days30,
    Year1,
}

impl ExpiryPreset {
    fn label(self, lang: Lang) -> &'static str {
        match self {
            ExpiryPreset::KeepExisting => lang.pick("Оставить", "Keep"),
            ExpiryPreset::Session => lang.pick("Сессия", "Session"),
            ExpiryPreset::Day1 => lang.pick("1 день", "1 day"),
            ExpiryPreset::Days7 => lang.pick("7 дней", "7 days"),
            ExpiryPreset::Days30 => lang.pick("30 дней", "30 days"),
            ExpiryPreset::Year1 => lang.pick("1 год", "1 year"),
        }
    }

    fn resolve(self, original: Option<i64>) -> Option<i64> {
        let now = now_unix_secs();
        match self {
            ExpiryPreset::KeepExisting => original,
            ExpiryPreset::Session => None,
            ExpiryPreset::Day1 => Some(now + 86_400),
            ExpiryPreset::Days7 => Some(now + 7 * 86_400),
            ExpiryPreset::Days30 => Some(now + 30 * 86_400),
            ExpiryPreset::Year1 => Some(now + 365 * 86_400),
        }
    }
}

#[derive(Default)]
pub struct CookieEditForm {
    pub active: bool,
    pub old_key: Option<CookieKey>,
    pub orig_expires: Option<i64>,
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expiry: Option<ExpiryPreset>,
    pub is_secure: bool,
    pub is_http_only: bool,
    pub same_site: SameSiteKind,
}

impl CookieEditForm {
    pub fn clear(&mut self) {
        self.active = false;
        self.old_key = None;
        self.orig_expires = None;
        self.name.clear();
        self.value.clear();
        self.domain.clear();
        self.path.clear();
        self.expiry = None;
        self.is_secure = true;
        self.is_http_only = false;
        self.same_site = SameSiteKind::Lax;
    }

    fn presets(&self) -> Vec<ExpiryPreset> {
        if self.old_key.is_some() && self.orig_expires.is_some() {
            vec![
                ExpiryPreset::KeepExisting,
                ExpiryPreset::Session,
                ExpiryPreset::Day1,
                ExpiryPreset::Days7,
                ExpiryPreset::Days30,
                ExpiryPreset::Year1,
            ]
        } else {
            vec![
                ExpiryPreset::Session,
                ExpiryPreset::Day1,
                ExpiryPreset::Days7,
                ExpiryPreset::Days30,
                ExpiryPreset::Year1,
            ]
        }
    }

    fn active_preset(&self) -> ExpiryPreset {
        self.expiry.unwrap_or(ExpiryPreset::Session)
    }
}

pub struct CookiesUi {
    p: Panel<CookieHit>,
    pub focus: CookieInputTarget,
    /// Домен, открытый из «Все сайты» для детального просмотра его cookie
    pub selected_domain: Option<String>,
    /// Форма создания / редактирования одного cookie
    pub edit: CookieEditForm,
    /// Поле ввода домена и политика для добавления правила в разделе «Правила»
    pub rule_domain: String,
    pub rule_policy: CookiePolicy,
    /// Подтверждение разрушительного действия в 2 клика
    pub confirm: Option<ConfirmOp>,
    /// Кэш доменов последнего кадра для маппинга `CookieHit::*(usize)`
    domain_cache: Vec<String>,
}

impl CookiesUi {
    pub fn new() -> Self {
        Self {
            p: Panel::new(CookieHit::None),
            focus: CookieInputTarget::Search,
            selected_domain: None,
            edit: CookieEditForm::default(),
            rule_domain: String::new(),
            rule_policy: CookiePolicy::Protect,
            confirm: None,
            domain_cache: Vec::new(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.p.open
    }

    pub fn section(&self) -> usize {
        self.p.section
    }

    pub fn hover(&self) -> CookieHit {
        self.p.hover
    }

    pub fn set_hover(&mut self, h: CookieHit) {
        self.p.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<CookieHit>) {
        self.p.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<CookieHit> {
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
        self.edit.clear();
        self.selected_domain = None;
        self.confirm = None;
        self.p.snap_closed();
    }

    pub fn open(&mut self, active_url: &str, remember: Duration, from_show: Option<f32>) {
        self.edit.clear();
        self.selected_domain = None;
        self.confirm = None;
        self.p.open(remember, from_show, CookieHit::None);
        // Если активная вкладка — домашняя страница, по умолчанию показываем «Все сайты»
        if extract_host(active_url).is_none() && self.p.section == 0 {
            self.p.section = 1;
        }
        self.focus = if self.p.section == 2 {
            CookieInputTarget::RuleDomain
        } else {
            CookieInputTarget::Search
        };
    }

    /// Открывает менеджер cookie сразу на разделе «Этот сайт» (для перехода из сведений о странице),
    /// игнорируя память последнего открытого раздела.
    pub fn open_for_site(&mut self, active_url: &str, from_show: Option<f32>) {
        self.open(active_url, Duration::ZERO, from_show);
    }

    pub fn close(&mut self) {
        self.p.close(CookieHit::None);
        self.confirm = None;
    }

    pub fn select_section(&mut self, i: usize) {
        self.edit.clear();
        self.selected_domain = None;
        self.confirm = None;
        self.p.select_section(i, SECTION_COUNT);
        self.focus = if self.p.section == 2 {
            CookieInputTarget::RuleDomain
        } else {
            CookieInputTarget::Search
        };
    }

    pub fn set_query(&mut self, q: &str) {
        self.confirm = None;
        self.p.set_query(q);
    }

    pub fn scroll_by(&mut self, d: f32) {
        self.p.scroll_by(d);
    }

    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        self.p.scroll_at(p, d)
    }

    pub fn hit(&self, p: (f32, f32)) -> CookieHit {
        self.p.hit(p, CookieHit::None)
    }

    pub fn start_add(&mut self, default_domain: Option<String>) {
        self.edit.clear();
        self.edit.active = true;
        self.edit.domain = default_domain.unwrap_or_default();
        self.edit.path = "/".to_string();
        self.edit.expiry = Some(ExpiryPreset::Days30);
        self.edit.is_secure = true;
        self.edit.is_http_only = false;
        self.edit.same_site = SameSiteKind::Lax;
        self.confirm = None;
        self.focus = CookieInputTarget::EditName;
        self.p.refade();
    }

    pub fn start_edit(&mut self, item: &CookieItem) {
        self.edit.clear();
        self.edit.active = true;
        self.edit.old_key = Some(item.key());
        self.edit.orig_expires = item.expires;
        self.edit.name = item.name.clone();
        self.edit.value = item.value.clone();
        self.edit.domain = item.domain.clone();
        self.edit.path = item.path.clone();
        self.edit.expiry = Some(if item.expires.is_some() {
            ExpiryPreset::KeepExisting
        } else {
            ExpiryPreset::Session
        });
        self.edit.is_secure = item.is_secure;
        self.edit.is_http_only = item.is_http_only;
        self.edit.same_site = item.same_site;
        self.confirm = None;
        self.focus = CookieInputTarget::EditValue;
        self.p.refade();
    }

    // ─────────── Ввод с клавиатуры ───────────

    pub fn type_text(&mut self, text: &str) {
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        self.confirm = None;
        match self.focus {
            CookieInputTarget::Search => self.p.type_text(&clean),
            CookieInputTarget::EditName => push_capped(&mut self.edit.name, &clean, FIELD_MAX),
            CookieInputTarget::EditValue => push_capped(&mut self.edit.value, &clean, VALUE_MAX),
            CookieInputTarget::EditDomain => push_capped(&mut self.edit.domain, &clean, FIELD_MAX),
            CookieInputTarget::EditPath => push_capped(&mut self.edit.path, &clean, FIELD_MAX),
            CookieInputTarget::RuleDomain => push_capped(&mut self.rule_domain, &clean, FIELD_MAX),
        }
    }

    pub fn backspace(&mut self, word: bool) {
        self.confirm = None;
        match self.focus {
            CookieInputTarget::Search => self.p.backspace(word),
            CookieInputTarget::EditName => pop_str(&mut self.edit.name, word),
            CookieInputTarget::EditValue => pop_str(&mut self.edit.value, word),
            CookieInputTarget::EditDomain => pop_str(&mut self.edit.domain, word),
            CookieInputTarget::EditPath => pop_str(&mut self.edit.path, word),
            CookieInputTarget::RuleDomain => pop_str(&mut self.rule_domain, word),
        }
    }

    pub fn cycle_focus(&mut self, reverse: bool) {
        let list: &[CookieInputTarget] = if self.edit.active {
            &[
                CookieInputTarget::EditName,
                CookieInputTarget::EditValue,
                CookieInputTarget::EditDomain,
                CookieInputTarget::EditPath,
            ]
        } else if self.p.section == 2 && !self.p.searching() {
            &[CookieInputTarget::RuleDomain, CookieInputTarget::Search]
        } else {
            &[CookieInputTarget::Search]
        };
        let pos = list.iter().position(|&t| t == self.focus);
        self.focus = match pos {
            Some(i) if reverse => list[(i + list.len() - 1) % list.len()],
            Some(i) => list[(i + 1) % list.len()],
            None => list[0],
        };
    }

    pub fn handle_escape(&mut self) {
        if self.p.searching() && self.focus == CookieInputTarget::Search {
            self.set_query("");
        } else if self.edit.active {
            self.edit.clear();
            self.focus = CookieInputTarget::Search;
            self.p.refade();
        } else if self.selected_domain.is_some() {
            self.selected_domain = None;
            self.confirm = None;
            self.p.refade();
        } else if self.confirm.is_some() {
            self.confirm = None;
        } else {
            self.close();
        }
    }

    pub fn handle_enter(&mut self, lang: Lang) -> CookieAction {
        if self.edit.active {
            return self.submit_edit(lang);
        }
        if self.p.section == 2 && self.focus == CookieInputTarget::RuleDomain {
            return self.submit_rule(lang);
        }
        CookieAction::None
    }

    pub fn in_section_nav_mode(&self) -> bool {
        !self.edit.active
            && self.selected_domain.is_none()
            && self.focus == CookieInputTarget::Search
            && !self.p.searching()
    }

    // ─────────── Обработка кликов ───────────

    pub fn apply_hit(&mut self, hit: CookieHit, store: &CookieStore, active_url: &str, lang: Lang) -> CookieAction {
        if store.busy && !matches!(hit, CookieHit::CloseNotice | CookieHit::SwitchMenu(_)) {
            return CookieAction::None;
        }
        // Сброс подтверждения при клике по любому несовпадающему элементу
        let keeps_confirm = matches!(
            hit,
            CookieHit::DeleteCookie(_)
                | CookieHit::DeleteDomain(_)
                | CookieHit::ClearSiteCookies
                | CookieHit::ClearLastHour
                | CookieHit::ClearLast24h
                | CookieHit::ClearUnprotected
                | CookieHit::DeleteAllCookies
                | CookieHit::ClearCookiesAndStorage
        );
        if !keeps_confirm {
            self.confirm = None;
        }

        match hit {
            CookieHit::SwitchMenu(kind) => CookieAction::SwitchMenu(kind),
            CookieHit::Section(i) => {
                self.set_query("");
                self.select_section(i);
                CookieAction::None
            }
            CookieHit::SearchBox => {
                self.focus = CookieInputTarget::Search;
                CookieAction::None
            }
            CookieHit::ClearSearch => {
                self.set_query("");
                self.focus = CookieInputTarget::Search;
                CookieAction::None
            }
            CookieHit::CloseNotice => CookieAction::ClearNotice,
            CookieHit::Input(t) => {
                self.focus = t;
                CookieAction::None
            }
            CookieHit::Refresh => CookieAction::Refresh,
            CookieHit::AddNew => {
                let dom = self
                    .selected_domain
                    .clone()
                    .or_else(|| extract_host(active_url));
                self.start_add(dom);
                CookieAction::ClearNotice
            }
            CookieHit::Back => {
                if self.edit.active {
                    self.edit.clear();
                    self.focus = CookieInputTarget::Search;
                } else {
                    self.selected_domain = None;
                }
                self.confirm = None;
                self.p.refade();
                CookieAction::None
            }
            CookieHit::SitePolicy(policy) => {
                let target = self.current_site_rule_domain(active_url);
                if let Some(domain) = target {
                    CookieAction::SetDomainPolicy { domain, policy }
                } else {
                    CookieAction::None
                }
            }
            CookieHit::ClearSiteCookies => {
                let Some(domain) = self.current_site_host(active_url) else {
                    return CookieAction::None;
                };
                if self.confirm != Some(ConfirmOp::ActiveSite) {
                    self.confirm = Some(ConfirmOp::ActiveSite);
                    CookieAction::None
                } else {
                    self.confirm = None;
                    let include_parents = self.selected_domain.is_none();
                    CookieAction::DeleteDomain { domain, include_parents }
                }
            }
            CookieHit::CopyCookie(idx) => {
                if idx < store.items.len() {
                    CookieAction::CopyValue(idx)
                } else {
                    CookieAction::None
                }
            }
            CookieHit::EditCookie(idx) => {
                if let Some(item) = store.items.get(idx) {
                    self.start_edit(item);
                }
                CookieAction::ClearNotice
            }
            CookieHit::DeleteCookie(idx) => {
                let Some(item) = store.items.get(idx) else {
                    return CookieAction::None;
                };
                let key = item.key();
                if self.confirm.as_ref() != Some(&ConfirmOp::Cookie(key.clone())) {
                    self.confirm = Some(ConfirmOp::Cookie(key));
                    CookieAction::None
                } else {
                    self.confirm = None;
                    CookieAction::DeleteCookie(key)
                }
            }
            CookieHit::OpenDomain(idx) => {
                if let Some(dom) = self.domain_cache.get(idx).cloned() {
                    self.selected_domain = Some(dom);
                    self.confirm = None;
                    self.p.refade();
                }
                CookieAction::None
            }
            CookieHit::ToggleProtectDomain(idx) => {
                let Some(dom) = self.domain_cache.get(idx).cloned() else {
                    return CookieAction::None;
                };
                let next = if store.rules.exact_policy(&dom) == Some(CookiePolicy::Protect) {
                    None
                } else {
                    Some(CookiePolicy::Protect)
                };
                CookieAction::SetDomainPolicy { domain: dom, policy: next }
            }
            CookieHit::DeleteDomain(idx) => {
                let Some(dom) = self.domain_cache.get(idx).cloned() else {
                    return CookieAction::None;
                };
                if self.confirm.as_ref() != Some(&ConfirmOp::Domain(dom.clone())) {
                    self.confirm = Some(ConfirmOp::Domain(dom));
                    CookieAction::None
                } else {
                    self.confirm = None;
                    CookieAction::DeleteDomain { domain: dom, include_parents: false }
                }
            }
            CookieHit::EditExpiry(idx) => {
                let presets = self.edit.presets();
                if let Some(&p) = presets.get(idx) {
                    self.edit.expiry = Some(p);
                }
                CookieAction::None
            }
            CookieHit::EditToggleSecure => {
                if self.edit.same_site == SameSiteKind::None && self.edit.is_secure {
                    // SameSite=None требует Secure: переключим SameSite на Lax, чтобы выключение было осознанным
                    self.edit.same_site = SameSiteKind::Lax;
                }
                self.edit.is_secure = !self.edit.is_secure;
                CookieAction::None
            }
            CookieHit::EditToggleHttpOnly => {
                self.edit.is_http_only = !self.edit.is_http_only;
                CookieAction::None
            }
            CookieHit::EditSameSite(ss) => {
                self.edit.same_site = ss;
                if ss == SameSiteKind::None {
                    self.edit.is_secure = true;
                }
                CookieAction::None
            }
            CookieHit::EditSave => self.submit_edit(lang),
            CookieHit::RuleFillCurrent => {
                if let Some(host) = extract_host(active_url) {
                    self.rule_domain = host;
                    self.focus = CookieInputTarget::RuleDomain;
                }
                CookieAction::None
            }
            CookieHit::RuleNewPolicy(pol) => {
                self.rule_policy = pol;
                CookieAction::None
            }
            CookieHit::RuleAdd => self.submit_rule(lang),
            CookieHit::RuleSetPolicy(idx, pol) => {
                if let Some(r) = store.rules.entries.get(idx) {
                    CookieAction::SetDomainPolicy {
                        domain: r.domain.clone(),
                        policy: Some(pol),
                    }
                } else {
                    CookieAction::None
                }
            }
            CookieHit::RuleDelete(idx) => {
                if let Some(r) = store.rules.entries.get(idx) {
                    CookieAction::SetDomainPolicy {
                        domain: r.domain.clone(),
                        policy: None,
                    }
                } else {
                    CookieAction::None
                }
            }
            CookieHit::ClearLastHour => self.two_click(ConfirmOp::ClearLastHour, CookieAction::ClearLastHour),
            CookieHit::ClearLast24h => self.two_click(ConfirmOp::ClearLast24h, CookieAction::ClearLast24h),
            CookieHit::ClearUnprotected => {
                self.two_click(ConfirmOp::ClearUnprotected, CookieAction::ClearUnprotected)
            }
            CookieHit::DeleteAllCookies => self.two_click(ConfirmOp::DeleteAll, CookieAction::DeleteAll),
            CookieHit::ClearCookiesAndStorage => self.two_click(ConfirmOp::ClearStorage, CookieAction::ClearStorage),
            CookieHit::ExportSiteJson => CookieAction::ExportSite,
            CookieHit::ExportAllJson => CookieAction::ExportAll,
            CookieHit::ImportJson => CookieAction::ImportJson,
            _ => CookieAction::None,
        }
    }

    fn two_click(&mut self, op: ConfirmOp, action: CookieAction) -> CookieAction {
        if self.confirm.as_ref() != Some(&op) {
            self.confirm = Some(op);
            CookieAction::None
        } else {
            self.confirm = None;
            action
        }
    }

    fn current_site_host(&self, active_url: &str) -> Option<String> {
        if let Some(dom) = &self.selected_domain {
            Some(dom.clone())
        } else if self.p.section == 0 {
            extract_host(active_url)
        } else {
            None
        }
    }

    fn current_site_rule_domain(&self, active_url: &str) -> Option<String> {
        if let Some(dom) = &self.selected_domain {
            Some(dom.clone())
        } else if self.p.section == 0 {
            extract_host(active_url).map(|h| site_rule_domain(&h))
        } else {
            None
        }
    }

    fn submit_edit(&mut self, lang: Lang) -> CookieAction {
        let name = self.edit.name.trim().to_string();
        if name.is_empty() || name.contains(['=', ';', '\r', '\n']) {
            return CookieAction::SetError(
                lang.pick("Введите корректное имя cookie (без «=» и «;»)", "Enter a valid cookie name (no '=' or ';')")
                    .into(),
            );
        }
        let raw_dom = self.edit.domain.trim();
        let leading_dot = raw_dom.starts_with('.');
        let norm_dom = normalize_domain(raw_dom);
        if norm_dom.is_empty() || norm_dom.contains(char::is_whitespace) {
            return CookieAction::SetError(
                lang.pick("Укажите домен (например, example.com)", "Enter a domain (e.g. example.com)").into(),
            );
        }
        let domain = if leading_dot { format!(".{norm_dom}") } else { norm_dom };
        let path_trim = self.edit.path.trim();
        let path = if path_trim.is_empty() {
            "/".to_string()
        } else if path_trim.starts_with('/') {
            path_trim.to_string()
        } else {
            format!("/{path_trim}")
        };
        let expires = self.edit.active_preset().resolve(self.edit.orig_expires);
        let same_site = self.edit.same_site;
        let is_secure = self.edit.is_secure || same_site == SameSiteKind::None;
        let item = CookieItem {
            name,
            value: self.edit.value.clone(),
            domain,
            path,
            expires,
            is_secure,
            is_http_only: self.edit.is_http_only,
            same_site,
        };
        let old_key = self.edit.old_key.clone();
        self.edit.clear();
        self.focus = CookieInputTarget::Search;
        self.p.refade();
        CookieAction::SaveCookie { old_key, item }
    }

    fn submit_rule(&mut self, lang: Lang) -> CookieAction {
        let dom = normalize_domain(&self.rule_domain);
        if dom.is_empty() || dom.contains(char::is_whitespace) || !dom.contains('.') && dom != "localhost" {
            return CookieAction::SetError(
                lang.pick("Введите корректный домен (например, example.com)", "Enter a valid domain (e.g. example.com)")
                    .into(),
            );
        }
        let policy = self.rule_policy;
        self.rule_domain.clear();
        CookieAction::SetDomainPolicy { domain: dom, policy: Some(policy) }
    }

    // ─────────── Отрисовка кадра ───────────

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        fs: &mut FontSystem,
        scale: f32,
        dt: f32,
        store: &CookieStore,
        active_url: &str,
        clear_on_exit: bool,
        lang: Lang,
        win: (f32, f32),
    ) -> bool {
        if !self.p.begin_frame(scale, dt, win) {
            return self.p.busy;
        }

        let site_count = store.for_url(active_url).len();
        let groups = store.domain_groups();
        let sites_count = groups.len();
        let rules_count = store.rules.entries.len();
        let badges = [site_count, sites_count, rules_count, 0];

        // Заранее рассчитываем кнопки в шапке
        let mw = (win.0 - 48.0).clamp(320.0, 820.0);
        let mx = (win.0 - mw) * 0.5;
        let cw = mw - SIDE - 56.0;
        let right = mx + SIDE + 30.0 + cw;

        let add_text = if cw >= 380.0 { lang.pick("Добавить", "Add") } else { "+" };
        let add_lab = self.p.label(fs, add_text, 12.5, false);
        let add_w = (self.p.text_w(add_lab) + 34.0).min(cw * 0.34);
        let ref_w = 32.0;
        let back_lab = self.p.label(fs, lang.pick("Назад", "Back"), 12.5, false);
        let back_w = self.p.text_w(back_lab) + 24.0;

        let head_right_limit = if self.edit.active {
            Some(right - back_w - 12.0)
        } else if self.selected_domain.is_some() && !self.p.searching() {
            Some(right - back_w - add_w - 20.0)
        } else {
            Some(right - add_w - ref_w - 20.0)
        };

        let sections = section_titles(lang);
        let hint = MenuKind::Cookies.close_hint(lang);
        let cfg = ChromeCfg {
            current: MenuKind::Cookies,
            lang,
            title: lang.pick("Cookie", "Cookies"),
            search_placeholder: lang.pick("Поиск cookie и сайтов", "Search cookies & sites"),
            search_results_title: i18n::search_results_title(lang),
            sections: &sections,
            badges: Some(&badges),
            hint: &hint,
            outside: CookieHit::Outside,
            panel: CookieHit::Panel,
            search_box: CookieHit::SearchBox,
            clear_search: CookieHit::ClearSearch,
            section_hit: CookieHit::Section,
            switch_hit: CookieHit::SwitchMenu,
        };
        let (mut l, g) = self.p.draw_chrome(fs, dt, &cfg, head_right_limit);
        let fa = |c: Rgba| with_alpha(c, g.fade);

        // ── Кнопки в шапке ──
        {
            let bh = 30.0;
            let by = g.my + 34.0 - bh * 0.5 + g.dy;
            let mid = by + bh * 0.5;
            if self.edit.active {
                let bx = g.right - back_w;
                let br: R = [bx, by, back_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, g.right, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(30, 0, 0), CookieHit::Back, dt);
                l.quad(Q::new(bplace, fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv)), 8.0).border(1.0, fa(CARD_BORDER)));
                l.text(back_lab, ba, (bx + back_w * 0.5, mid), 0.5, bplace, fa(theme::TEXT));
                l.hit(br, CookieHit::Back);
            } else if self.selected_domain.is_some() && !self.p.searching() {
                // Назад (справа) + Добавить
                let bx = g.right - back_w;
                let br: R = [bx, by, back_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, g.right, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(30, 0, 0), CookieHit::Back, dt);
                l.quad(Q::new(bplace, fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv)), 8.0).border(1.0, fa(CARD_BORDER)));
                l.text(back_lab, ba, (bx + back_w * 0.5, mid), 0.5, bplace, fa(theme::TEXT));
                l.hit(br, CookieHit::Back);

                let ax = bx - 8.0 - add_w;
                let ar: R = [ax, by, add_w, bh];
                let aa = l.pin(g.rg, TL, ar[0], ar[1]);
                let a_br = l.pin(g.rg, aa, ax + add_w, ar[1] + bh);
                let aplace = Place::new(ar, aa).far(a_br, a_br);
                let ahv = self.p.hover_anim(anim_id(30, 2, 0), CookieHit::AddNew, dt);
                let abg = mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.90), ahv);
                let abrd = mix(with_alpha(theme::ACCENT, 0.35), with_alpha(theme::ACCENT, 0.72), ahv);
                l.quad(Q::new(aplace, fa(abg), 8.0).border(1.0, fa(abrd)));
                let aic = self.p.label_of(fs, ICON_ADD, 11.0, Font::Icon);
                l.text(aic, aa, (ax + 11.0, mid), 0.0, aplace, fa(mix(theme::ACCENT, [1.0; 4], ahv * 0.35)));
                l.text(add_lab, aa, (ax + 27.0, mid), 0.0, aplace, fa(mix(theme::TEXT, [1.0; 4], ahv * 0.35)));
                l.hit(ar, CookieHit::AddNew);
            } else {
                // Обновить (справа) + Добавить
                let rx = g.right - ref_w;
                let rr: R = [rx, by, ref_w, bh];
                let ra = l.pin(g.rg, TL, rr[0], rr[1]);
                let r_br = l.pin(g.rg, ra, g.right, rr[1] + bh);
                let rplace = Place::new(rr, ra).far(r_br, r_br);
                let rhv = self.p.hover_anim(anim_id(30, 1, 0), CookieHit::Refresh, dt);
                l.quad(
                    Q::new(rplace, fa(mix(theme::FIELD_BG, with_alpha(theme::ACCENT_DIM, 0.55), rhv)), 8.0)
                        .border(1.0, fa(mix(CARD_BORDER, theme::ACCENT, rhv * 0.5))),
                );
                let ric = self.p.label_of(fs, ICON_REFRESH, 12.0, Font::Icon);
                l.text(ric, ra, (rx + ref_w * 0.5, mid), 0.5, rplace, fa(mix(theme::TEXT_DIM, theme::TEXT, rhv)));
                l.hit(rr, CookieHit::Refresh);

                let ax = rx - 8.0 - add_w;
                let ar: R = [ax, by, add_w, bh];
                let aa = l.pin(g.rg, TL, ar[0], ar[1]);
                let a_br = l.pin(g.rg, aa, ax + add_w, ar[1] + bh);
                let aplace = Place::new(ar, aa).far(a_br, a_br);
                let ahv = self.p.hover_anim(anim_id(30, 2, 0), CookieHit::AddNew, dt);
                let abg = mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.90), ahv);
                let abrd = mix(with_alpha(theme::ACCENT, 0.35), with_alpha(theme::ACCENT, 0.72), ahv);
                l.quad(Q::new(aplace, fa(abg), 8.0).border(1.0, fa(abrd)));
                let aic = self.p.label_of(fs, ICON_ADD, 11.0, Font::Icon);
                l.text(aic, aa, (ax + 11.0, mid), 0.0, aplace, fa(mix(theme::ACCENT, [1.0; 4], ahv * 0.35)));
                l.text(add_lab, aa, (ax + 27.0, mid), 0.0, aplace, fa(mix(theme::TEXT, [1.0; 4], ahv * 0.35)));
                l.hit(ar, CookieHit::AddNew);
            }
        }

        // ── Плашка уведомления / статуса ──
        let mut list_top = g.my + 58.0;
        let active_notice: Option<(String, bool, bool)> = if store.busy {
            Some((
                store
                    .busy_label
                    .clone()
                    .unwrap_or_else(|| lang.pick("Обработка cookie…", "Processing cookies…").into()),
                false,
                false,
            ))
        } else if let Some(msg) = &store.unsupported {
            Some((msg.clone(), true, false))
        } else {
            store.notice.as_ref().map(|(m, e)| (m.clone(), *e, true))
        };
        if let Some((msg, is_err, dismissible)) = active_notice {
            let nh = 34.0;
            let ny = g.my + 58.0 + g.dy;
            let nr: R = [g.cx, ny, g.cw, nh];
            let na = l.pin(g.ca, TL, nr[0], nr[1]);
            let n_br = l.pin(g.rg, na, g.right, nr[1] + nh);
            let nplace = Place::new(nr, na).far(n_br, n_br);
            let (bg, border, tc) = if is_err {
                (with_alpha(theme::CLOSE_RED, 0.16), with_alpha(theme::CLOSE_RED, 0.48), [1.0, 0.78, 0.80, 1.0])
            } else {
                (with_alpha(theme::ACCENT_DIM, 0.34), with_alpha(theme::ACCENT, 0.42), theme::TEXT)
            };
            l.quad(Q::new(nplace, fa(bg), 8.0).border(1.0, fa(border)));
            let text_clip = Place::new([g.cx + 12.0, ny, (g.cw - 44.0).max(40.0), nh], na).far(n_br, n_br);
            let ml = self.p.label(fs, &msg, 12.0, false);
            l.text(ml, na, (g.cx + 12.0, ny + nh * 0.5), 0.0, text_clip, fa(tc));
            if dismissible {
                let cr: R = [g.right - 28.0, ny + 5.0, 24.0, 24.0];
                let ca = l.pin(g.rg, na, cr[0], cr[1]);
                let hv = self.p.hover_anim(anim_id(31, 0, 0), CookieHit::CloseNotice, dt);
                if hv > 0.001 {
                    l.quad(Q::new(Place::new(cr, ca), fa(with_alpha(theme::HOVER, hv * 1.5)), 6.0));
                }
                let x = self.p.label_of(fs, ICON_CLEAR, 9.0, Font::Icon);
                l.text(x, ca, (cr[0] + 12.0, cr[1] + 12.0), 0.5, Place::new(cr, ca), fa(mix(theme::TEXT_DIM, theme::TEXT, hv)));
                l.hit(cr, CookieHit::CloseNotice);
            }
            list_top = g.my + 100.0;
        }

        // ── Основное содержимое ──
        if self.edit.active {
            self.draw_edit_form(fs, &mut l, &g, list_top, lang, dt);
        } else if self.p.searching() {
            self.draw_search_results(fs, &mut l, &g, list_top, store, lang, dt);
        } else {
            match self.p.section {
                0 => self.draw_this_site(fs, &mut l, &g, list_top, store, active_url, lang, dt),
                1 => {
                    if let Some(dom) = self.selected_domain.clone() {
                        self.draw_domain_detail(fs, &mut l, &g, list_top, store, &dom, lang, dt);
                    } else {
                        self.draw_all_sites(fs, &mut l, &g, list_top, &groups, lang, dt);
                    }
                }
                2 => self.draw_rules(fs, &mut l, &g, list_top, store, active_url, lang, dt),
                3 => self.draw_cleanup(fs, &mut l, &g, list_top, store, active_url, clear_on_exit, lang, dt),
                _ => {}
            }
        }

        self.p.finish_frame(l)
    }

    // ─────────── Раздел 0: Этот сайт ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_this_site(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &CookieStore,
        active_url: &str,
        lang: Lang,
        dt: f32,
    ) {
        let Some(host) = extract_host(active_url) else {
            let lg = self.p.setup_list(l, g, list_top, 120.0, dt);
            let msg = self.p.label(
                fs,
                lang.pick("Откройте сайт, чтобы просматривать и менять его cookie", "Open a website to view and manage its cookies"),
                13.0,
                false,
            );
            l.text(msg, lg.l_origin, (g.cx, lg.first_y + 24.0 + g.dy), 0.0, lg.clip, with_alpha(theme::TEXT_DIM, g.fade));
            return;
        };

        let indices: Vec<usize> = store
            .items
            .iter()
            .enumerate()
            .filter(|(_, c)| c.matches_host(&host))
            .map(|(i, _)| i)
            .collect();

        self.draw_site_with_cookies(fs, l, g, list_top, store, &host, &indices, lang, dt);
    }

    // ─────────── Детальный просмотр домена (из «Все сайты») ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_domain_detail(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &CookieStore,
        dom: &str,
        lang: Lang,
        dt: f32,
    ) {
        let indices: Vec<usize> = store
            .items
            .iter()
            .enumerate()
            .filter(|(_, c)| c.norm_domain() == dom)
            .map(|(i, _)| i)
            .collect();
        self.draw_site_with_cookies(fs, l, g, list_top, store, dom, &indices, lang, dt);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_site_with_cookies(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &CookieStore,
        host: &str,
        indices: &[usize],
        lang: Lang,
        dt: f32,
    ) {
        let header_card_h = 122.0;
        let list_h = if indices.is_empty() { 64.0 } else { indices.len() as f32 * ROW_H };
        let total = header_card_h + 14.0 + list_h + 14.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);

        let y0 = lg.first_y + g.dy - self.p.scroll.value;

        // ── Верхняя карточка домена и его правила ──
        if y0 + header_card_h > lg.top && y0 < lg.bottom {
            let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
            let cbr = l.pin(g.rg, ca, g.right, y0 + header_card_h);
            l.quad(fill(Place::new([g.cx, y0, g.cw, header_card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let ix = g.cx + 14.0;
            let ir = g.right - 14.0;

            // Кнопка «Очистить сайт» справа вверху
            let confirming = self.confirm == Some(ConfirmOp::ActiveSite);
            let clear_txt = if confirming {
                lang.pick("Точно удалить?", "Confirm clear?")
            } else {
                lang.pick("Очистить сайт", "Clear site")
            };
            let clear_lab = self.p.label(fs, clear_txt, 12.0, confirming);
            let clear_w = (self.p.text_w(clear_lab) + 20.0).min(150.0);
            let clear_r: R = [ir - clear_w, y0 + 12.0, clear_w, 28.0];
            if !indices.is_empty() {
                let cl_a = l.pin(cbr, ca, clear_r[0], clear_r[1]);
                let hv = self.p.hover_anim(anim_id(32, 0, 0), CookieHit::ClearSiteCookies, dt);
                let (bg, brd, tc) = if confirming {
                    (
                        mix(with_alpha(theme::CLOSE_RED, 0.28), with_alpha(theme::CLOSE_RED, 0.44), hv),
                        with_alpha(theme::CLOSE_RED, 0.72),
                        [1.0, 0.85, 0.87, 1.0],
                    )
                } else {
                    (
                        mix(theme::FIELD_BG, with_alpha(theme::CLOSE_RED, 0.20), hv),
                        mix(CARD_BORDER, with_alpha(theme::CLOSE_RED, 0.55), hv),
                        mix(theme::TEXT_DIM, [1.0, 0.82, 0.84, 1.0], hv),
                    )
                };
                l.quad(fill(Place::new(clear_r, cl_a), fa(bg), 7.0).border(1.0, fa(brd)));
                l.text(clear_lab, cl_a, (clear_r[0] + clear_w * 0.5, clear_r[1] + 14.0), 0.5, lg.clip, fa(tc));
                l.hit(cut(clear_r), CookieHit::ClearSiteCookies);
            }

            let title_clip_w = if indices.is_empty() { g.cw - 28.0 } else { (clear_r[0] - 10.0 - ix).max(60.0) };
            let title_clip = Place::new([ix, lg.top, title_clip_w, lg.bottom - lg.top], ca).far_y(lg.l_bot);
            let dom_lab = self.p.label(fs, host, 14.5, true);
            l.text(dom_lab, ca, (ix, y0 + 21.0), 0.0, title_clip, fa(theme::TEXT));

            let count_txt = match lang {
                Lang::Ru => format!("Cookie: {}", indices.len()),
                Lang::En => format!("Cookies: {}", indices.len()),
            };
            let cnt_lab = self.p.label(fs, &count_txt, 12.0, false);
            l.text(cnt_lab, ca, (ix, y0 + 40.0), 0.0, title_clip, fa(theme::TEXT_DIM));

            // 4-позиционный переключатель политики домена
            let rule_dom = if self.selected_domain.is_some() {
                host.to_string()
            } else {
                site_rule_domain(host)
            };
            let cur_pol = store.rules.exact_policy(&rule_dom);
            let inherited = if cur_pol.is_none() { store.rules.policy_for_domain(&rule_dom) } else { None };
            let opts: [(Option<CookiePolicy>, &str); 4] = [
                (None, lang.pick("Обычно", "Default")),
                (Some(CookiePolicy::Protect), CookiePolicy::Protect.label(lang)),
                (Some(CookiePolicy::ClearOnExit), CookiePolicy::ClearOnExit.label(lang)),
                (Some(CookiePolicy::Block), CookiePolicy::Block.label(lang)),
            ];
            let py = y0 + 58.0;
            let ph = 28.0;
            let mut px = ix;
            for (oi, (pol, label)) in opts.into_iter().enumerate() {
                let lab = self.p.label(fs, label, 12.0, cur_pol == pol);
                let pw = self.p.text_w(lab) + 18.0;
                if px + pw > ir {
                    break;
                }
                let r: R = [px, py, pw, ph];
                let pa = l.pin(ca, ca, px, py);
                let hit = CookieHit::SitePolicy(pol);
                let hv = self.p.hover_anim(anim_id(33, oi as u64, 0), hit, dt);
                let active = cur_pol == pol;
                let accent = policy_color(pol);
                let (bg, brd, tc) = if active {
                    (with_alpha(accent, 0.24), with_alpha(accent, 0.65), theme::TEXT)
                } else {
                    (
                        mix(theme::FIELD_BG, theme::TAB_HOVER, hv),
                        mix(CARD_BORDER, with_alpha(accent, 0.45), hv),
                        mix(theme::TEXT_DIM, theme::TEXT, hv),
                    )
                };
                l.quad(fill(Place::new(r, pa), fa(bg), 7.0).border(1.0, fa(brd)));
                l.text(lab, pa, (px + pw * 0.5, py + ph * 0.5), 0.5, lg.clip, fa(tc));
                l.hit(cut(r), hit);
                px += pw + 6.0;
            }
            if let Some(inh) = inherited
                && px + 60.0 < ir
            {
                let tag = match lang {
                    Lang::Ru => format!("наследуется: {}", inh.badge(lang)),
                    Lang::En => format!("inherited: {}", inh.badge(lang)),
                };
                let tl = self.p.label(fs, &tag, 11.5, false);
                l.text(tl, cbr, (ir, py + ph * 0.5), 1.0, lg.clip, fa(policy_color(Some(inh))));
            }

            // Строка пояснения: реагирует на наведение на кнопки политики/очистки, а в покое объясняет текущее правило
            let (hint_text, hint_color) = match self.p.hover {
                CookieHit::ClearSiteCookies => (
                    lang.pick(
                        "Удалит все cookie этого сайта — потребуется повторный вход",
                        "Deletes all cookies for this site — you will be signed out",
                    )
                    .to_string(),
                    mix(theme::TEXT_DIM, ERR_RED, 0.75),
                ),
                CookieHit::SitePolicy(hovered_pol) => (
                    site_policy_desc(hovered_pol, false, lang),
                    mix(theme::TEXT_DIM, policy_color(hovered_pol), 0.55),
                ),
                _ => {
                    let effective = cur_pol.or(inherited);
                    let is_inh = cur_pol.is_none() && inherited.is_some();
                    (site_policy_desc(effective, is_inh, lang), theme::TEXT_DIM)
                }
            };
            let hint_clip = Place::new([ix, lg.top, (g.cw - 28.0).max(60.0), lg.bottom - lg.top], ca).far_y(lg.l_bot);
            let hlab = self.p.label(fs, &hint_text, 11.5, false);
            l.text(hlab, ca, (ix, y0 + 104.0), 0.0, hint_clip, fa(hint_color));
        }

        let cy = y0 + header_card_h + 14.0;
        if store.loading && store.items.is_empty() {
            let lab = self.p.label(fs, lang.pick("Загрузка cookie…", "Loading cookies…"), 13.0, false);
            l.text(lab, lg.l_origin, (g.cx, cy + 16.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        } else if indices.is_empty() {
            let lab = self.p.label(
                fs,
                lang.pick("Для этого сайта нет сохранённых cookie", "No cookies stored for this site"),
                13.0,
                false,
            );
            l.text(lab, lg.l_origin, (g.cx, cy + 16.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        } else {
            self.draw_cookie_rows_card(fs, l, g, &lg, store, indices, cy, false, lang, dt);
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Поиск по всем cookie ───────────

    fn draw_search_results(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &CookieStore,
        lang: Lang,
        dt: f32,
    ) {
        let words: Vec<String> = norm(self.p.query()).split_whitespace().map(String::from).collect();
        let indices: Vec<usize> = store
            .items
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                let hay = norm(&format!("{} {} {} {}", c.name, c.domain, c.value, c.path));
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .map(|(i, _)| i)
            .collect();

        let total = if indices.is_empty() { 80.0 } else { indices.len() as f32 * ROW_H + 14.0 };
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let y0 = lg.first_y + g.dy - self.p.scroll.value;

        if indices.is_empty() {
            let msg = i18n::no_results(lang, self.p.query().trim());
            let lab = self.p.label(fs, &msg, 13.0, false);
            l.text(lab, lg.l_origin, (g.cx, y0 + 20.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        } else {
            self.draw_cookie_rows_card(fs, l, g, &lg, store, &indices, y0, true, lang, dt);
        }
        self.p.draw_scrollbar(l, g, &lg);
    }

    /// Рисует сгруппированную карточку строк индивидуальных cookie.
    #[allow(clippy::too_many_arguments)]
    fn draw_cookie_rows_card(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        lg: &ListGeom,
        store: &CookieStore,
        indices: &[usize],
        card_y: f32,
        show_domain_prominently: bool,
        lang: Lang,
        dt: f32,
    ) {
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);
        let card_h = indices.len() as f32 * ROW_H;

        let card_a = l.pin(g.ca, lg.l_top, g.cx, card_y);
        let card_br = l.pin(g.rg, card_a, g.right, card_y + card_h);
        if card_y < lg.bottom && card_y + card_h > lg.top {
            l.quad(
                fill(Place::new([g.cx, card_y, g.cw, card_h], card_a).far(card_br, card_br), fa(CARD_BG), 10.0)
                    .border(1.0, fa(CARD_BORDER)),
            );
        }

        let inner_x = g.cx + 14.0;
        let inner_right = g.right - 14.0;
        let inner_w = (g.cw - 28.0).max(80.0);
        let inner_origin = l.pin(g.ca, lg.l_top, inner_x, lg.top);

        let mut ry = card_y;
        let mut row_prev = card_a;
        for (ri, &item_idx) in indices.iter().enumerate() {
            let item = &store.items[item_idx];
            if ry >= lg.bottom {
                break;
            }
            if ry + ROW_H <= lg.top {
                ry += ROW_H;
                continue;
            }
            let mid = ry + ROW_H * 0.5;
            let ra = l.pin(card_a, row_prev, inner_x, ry);
            let rr = l.pin(card_br, ra, inner_right, ry);
            row_prev = ra;

            if ri + 1 < indices.len() {
                l.quad(fill(Place::new([inner_x, ry + ROW_H - 0.5, inner_w, 1.0], ra).far_x(rr), fa(DIVIDER), 0.0));
            }

            let key = item.key();
            let ak = key.anim_key();
            let confirming = self.confirm.as_ref() == Some(&ConfirmOp::Cookie(key));

            // Кнопки справа: [Копировать] [Изменить] [Удалить]
            let mut rx = inner_right;
            let bh = 28.0;
            let by = mid - bh * 0.5;

            if confirming {
                let dlab = self.p.label(fs, lang.pick("Удалить?", "Delete?"), 12.0, true);
                let dw = self.p.text_w(dlab) + 18.0;
                rx -= dw;
                let da = l.pin(rr, ra, rx, by);
                let dhv = self.p.hover_anim(anim_id(35, ak, 2), CookieHit::DeleteCookie(item_idx), dt);
                let dbg = mix(with_alpha(theme::CLOSE_RED, 0.28), with_alpha(theme::CLOSE_RED, 0.45), dhv);
                l.quad(fill(Place::new([rx, by, dw, bh], da), fa(dbg), 7.0).border(1.0, fa(with_alpha(theme::CLOSE_RED, 0.72))));
                l.text(dlab, da, (rx + dw * 0.5, mid), 0.5, lg.clip, fa([1.0, 0.85, 0.87, 1.0]));
                l.hit(cut([rx, by, dw, bh]), CookieHit::DeleteCookie(item_idx));
                rx -= 6.0;
            } else {
                rx = self.draw_icon_btn(
                    fs,
                    l,
                    lg,
                    ra,
                    rr,
                    rx,
                    mid,
                    ICON_TRASH,
                    CookieHit::DeleteCookie(item_idx),
                    anim_id(35, ak, 2),
                    true,
                    g.fade,
                    dt,
                );
            }
            rx = self.draw_icon_btn(
                fs,
                l,
                lg,
                ra,
                rr,
                rx,
                mid,
                ICON_EDIT,
                CookieHit::EditCookie(item_idx),
                anim_id(35, ak, 1),
                false,
                g.fade,
                dt,
            );
            rx = self.draw_icon_btn(
                fs,
                l,
                lg,
                ra,
                rr,
                rx,
                mid,
                ICON_COPY,
                CookieHit::CopyCookie(item_idx),
                anim_id(35, ak, 0),
                false,
                g.fade,
                dt,
            );

            // Текст слева: имя + флаги (1-я строка), значение + домен/путь + срок (2-я строка)
            let text_w = (rx - 8.0 - inner_x).max(60.0);
            let tclip = Place::new([inner_x, lg.top, text_w, lg.bottom - lg.top], inner_origin).far_y(lg.l_bot);

            let name_lab = self.p.label(fs, &item.name, 13.5, true);
            l.text(name_lab, ra, (inner_x, mid - 10.5), 0.0, tclip, fa(theme::TEXT));

            // Компактные бейджи флагов правее имени, если хватает места
            let mut bx = inner_x + self.p.text_w(name_lab) + 8.0;
            let badge_limit = rx - 10.0;
            let mut badges: Vec<(&str, Rgba)> = Vec::with_capacity(3);
            if item.is_secure {
                badges.push(("Secure", GOOD_GREEN));
            }
            if item.is_http_only {
                badges.push(("HttpOnly", theme::ACCENT));
            }
            if item.same_site != SameSiteKind::Lax {
                badges.push((item.same_site.label(), WARN_AMBER));
            }
            for (bt, bc) in badges {
                let bl = self.p.label(fs, bt, 10.5, false);
                let bw = self.p.text_w(bl) + 10.0;
                if bx + bw > badge_limit {
                    break;
                }
                let ba = l.pin(ra, ra, bx, mid - 18.5);
                l.quad(fill(Place::new([bx, mid - 18.5, bw, 16.0], ba), fa(with_alpha(bc, 0.16)), 5.0));
                l.text(bl, ba, (bx + bw * 0.5, mid - 10.5), 0.5, tclip, fa(bc));
                bx += bw + 4.0;
            }

            let val_preview = truncate_preview(&item.value, 48);
            let exp = item.format_expiry(lang);
            let sub = if show_domain_prominently {
                format!("{} · {} · {}", item.norm_domain(), exp, val_preview)
            } else {
                format!("{}{} · {} · {}", item.domain, item.path, exp, val_preview)
            };
            let sub_lab = self.p.label(fs, &sub, 12.0, false);
            l.text(sub_lab, ra, (inner_x, mid + 11.0), 0.0, tclip, fa(theme::TEXT_DIM));

            ry += ROW_H;
        }
    }

    // ─────────── Раздел 1: Все сайты ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_all_sites(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        list_top: f32,
        groups: &[crate::cookies::DomainGroup],
        lang: Lang,
        dt: f32,
    ) {
        self.domain_cache = groups.iter().map(|d| d.domain.clone()).collect();
        let hint_h = 24.0;
        let total = if groups.is_empty() { 80.0 } else { hint_h + groups.len() as f32 * ROW_H + 14.0 };
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);
        let y0 = lg.first_y + g.dy - self.p.scroll.value;

        if groups.is_empty() {
            let lab = self.p.label(
                fs,
                lang.pick("В профиле нет сохранённых cookie", "No cookies stored in this profile"),
                13.0,
                false,
            );
            l.text(lab, lg.l_origin, (g.cx, y0 + 20.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
            return;
        }

        // Контекстная строка-подсказка над списком доменов (реагирует на ховер по кнопкам)
        let (bar_text, bar_color) = match self.p.hover {
            CookieHit::ToggleProtectDomain(gi) => {
                let already = groups.get(gi).is_some_and(|gr| gr.policy == Some(CookiePolicy::Protect));
                if already {
                    (
                        lang.pick(
                            "Снять «Не удалять» — вернуть обычное поведение для сайта",
                            "Unpin — restore default cookie behavior for this site",
                        ),
                        mix(theme::TEXT_DIM, theme::TEXT, 0.5),
                    )
                } else {
                    (
                        lang.pick(
                            "Не удалять — закрепить сайт, чтобы не терять вход при очистке и выходе",
                            "Keep — pin this site so cleanup and exit won't sign you out",
                        ),
                        mix(theme::TEXT_DIM, GOOD_GREEN, 0.65),
                    )
                }
            }
            CookieHit::DeleteDomain(_) => (
                lang.pick(
                    "Удалить все cookie этого домена (подтверждение в 2 клика)",
                    "Delete all cookies for this domain (2-click confirmation)",
                ),
                mix(theme::TEXT_DIM, ERR_RED, 0.75),
            ),
            _ => (
                lang.pick(
                    "Нажмите на сайт для просмотра cookie · булавка — не удалять при очистке",
                    "Click a site to inspect cookies · pin — keep during cleanup & exit",
                ),
                theme::TEXT_DIM,
            ),
        };
        if y0 + hint_h > lg.top && y0 < lg.bottom {
            let ha = l.pin(g.ca, lg.l_top, g.cx, y0);
            let hlab = self.p.label(fs, bar_text, 11.5, false);
            l.text(hlab, ha, (g.cx + 2.0, y0 + 8.0), 0.0, lg.clip, fa(bar_color));
        }

        let card_y = y0 + hint_h;
        let card_h = groups.len() as f32 * ROW_H;
        let card_a = l.pin(g.ca, lg.l_top, g.cx, card_y);
        let card_br = l.pin(g.rg, card_a, g.right, card_y + card_h);
        if card_y < lg.bottom && card_y + card_h > lg.top {
            l.quad(
                fill(Place::new([g.cx, card_y, g.cw, card_h], card_a).far(card_br, card_br), fa(CARD_BG), 10.0)
                    .border(1.0, fa(CARD_BORDER)),
            );
        }

        let inner_x = g.cx + 14.0;
        let inner_right = g.right - 14.0;
        let inner_w = (g.cw - 28.0).max(80.0);
        let inner_origin = l.pin(g.ca, lg.l_top, inner_x, lg.top);

        let mut ry = card_y;
        let mut row_prev = card_a;
        for (gi, grp) in groups.iter().enumerate() {
            if ry >= lg.bottom {
                break;
            }
            if ry + ROW_H <= lg.top {
                ry += ROW_H;
                continue;
            }
            let mid = ry + ROW_H * 0.5;
            let ra = l.pin(card_a, row_prev, inner_x, ry);
            let rr = l.pin(card_br, ra, inner_right, ry);
            row_prev = ra;

            let ak = fnv1a_24(&[grp.domain.as_bytes()]);
            let open_hit = CookieHit::OpenDomain(gi);
            let row_hv = self.p.hover_anim(anim_id(36, ak, 0), open_hit, dt);
            if row_hv > 0.001 {
                l.quad(fill(Place::new([g.cx + 4.0, ry + 3.0, g.cw - 8.0, ROW_H - 6.0], ra).far_x(card_br), fa(with_alpha(theme::HOVER, row_hv)), 8.0));
            }
            if gi + 1 < groups.len() {
                l.quad(fill(Place::new([inner_x, ry + ROW_H - 0.5, inner_w, 1.0], ra).far_x(rr), fa(DIVIDER), 0.0));
            }

            let confirming = self.confirm.as_ref() == Some(&ConfirmOp::Domain(grp.domain.clone()));
            let mut rx = inner_right;
            let bh = 28.0;
            let by = mid - bh * 0.5;

            // Шеврон «открыть»
            let chev = self.p.label_of(fs, ICON_CHEVRON_RIGHT, 11.0, Font::Icon);
            rx -= 18.0;
            l.text(chev, rr, (rx + 9.0, mid), 0.5, lg.clip, fa(mix(theme::TEXT_FAINT, theme::TEXT, row_hv)));
            rx -= 4.0;

            // Кнопка удаления всех cookie домена
            if confirming {
                let dlab = self.p.label(fs, lang.pick("Удалить?", "Delete?"), 12.0, true);
                let dw = self.p.text_w(dlab) + 18.0;
                rx -= dw;
                let da = l.pin(rr, ra, rx, by);
                let dhv = self.p.hover_anim(anim_id(36, ak, 2), CookieHit::DeleteDomain(gi), dt);
                let dbg = mix(with_alpha(theme::CLOSE_RED, 0.28), with_alpha(theme::CLOSE_RED, 0.45), dhv);
                l.quad(fill(Place::new([rx, by, dw, bh], da), fa(dbg), 7.0).border(1.0, fa(with_alpha(theme::CLOSE_RED, 0.72))));
                l.text(dlab, da, (rx + dw * 0.5, mid), 0.5, lg.clip, fa([1.0, 0.85, 0.87, 1.0]));
                l.hit(cut([rx, by, dw, bh]), CookieHit::DeleteDomain(gi));
                rx -= 6.0;
            } else {
                rx = self.draw_icon_btn(
                    fs,
                    l,
                    &lg,
                    ra,
                    rr,
                    rx,
                    mid,
                    ICON_TRASH,
                    CookieHit::DeleteDomain(gi),
                    anim_id(36, ak, 2),
                    true,
                    g.fade,
                    dt,
                );
            }

            // Быстрая булавка «Не удалять» (сохранять вход на этом сайте)
            let is_prot = grp.policy == Some(CookiePolicy::Protect);
            let sw = 28.0;
            rx -= sw;
            let sa = l.pin(rr, ra, rx, by);
            let shv = self.p.hover_anim(anim_id(36, ak, 1), CookieHit::ToggleProtectDomain(gi), dt);
            if shv > 0.001 || is_prot {
                let bg = if is_prot {
                    with_alpha(GOOD_GREEN, 0.18 + 0.12 * shv)
                } else {
                    with_alpha(theme::HOVER, shv * 1.5)
                };
                l.quad(fill(Place::new([rx, by, sw, bh], sa), fa(bg), 7.0));
            }
            let sic = self.p.label_of(fs, ICON_PIN, 12.5, Font::Icon);
            let sc = if is_prot { GOOD_GREEN } else { mix(theme::TEXT_DIM, theme::TEXT, shv) };
            l.text(sic, sa, (rx + sw * 0.5, mid), 0.5, lg.clip, fa(sc));
            l.hit(cut([rx, by, sw, bh]), CookieHit::ToggleProtectDomain(gi));
            rx -= 6.0;

            // Кликабельная область слева открывает детальную страницу домена
            l.hit(cut([g.cx, ry, (rx - g.cx).max(40.0), ROW_H]), open_hit);

            let text_w = (rx - 8.0 - inner_x).max(60.0);
            let tclip = Place::new([inner_x, lg.top, text_w, lg.bottom - lg.top], inner_origin).far_y(lg.l_bot);
            let dlab = self.p.label(fs, &grp.domain, 13.5, true);
            l.text(dlab, ra, (inner_x, mid - 10.0), 0.0, tclip, fa(theme::TEXT));

            if let Some(pol) = grp.policy {
                let bx = inner_x + self.p.text_w(dlab) + 8.0;
                let pl = self.p.label(fs, pol.badge(lang), 10.5, false);
                let pw = self.p.text_w(pl) + 12.0;
                if bx + pw < rx - 6.0 {
                    let pc = policy_color(Some(pol));
                    let pa = l.pin(ra, ra, bx, mid - 18.0);
                    l.quad(fill(Place::new([bx, mid - 18.0, pw, 16.0], pa), fa(with_alpha(pc, 0.18)), 5.0));
                    l.text(pl, pa, (bx + pw * 0.5, mid - 10.0), 0.5, tclip, fa(pc));
                }
            }

            let sub = match lang {
                Lang::Ru => format!(
                    "{} cookie · {} сеанс. · {} пост.",
                    grp.total, grp.session_count, grp.persistent_count
                ),
                Lang::En => format!(
                    "{} cookies · {} session · {} persistent",
                    grp.total, grp.session_count, grp.persistent_count
                ),
            };
            let slab = self.p.label(fs, &sub, 12.0, false);
            l.text(slab, ra, (inner_x, mid + 11.0), 0.0, tclip, fa(theme::TEXT_DIM));

            ry += ROW_H;
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Раздел 2: Правила доменов ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_rules(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &CookieStore,
        active_url: &str,
        lang: Lang,
        dt: f32,
    ) {
        let form_h = 176.0;
        let rh = 62.0;
        let rules_h = if store.rules.entries.is_empty() {
            58.0
        } else {
            store.rules.entries.len() as f32 * rh
        };
        let total = form_h + 16.0 + 24.0 + rules_h + 16.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);
        let y0 = lg.first_y + g.dy - self.p.scroll.value;

        // ── Карточка добавления правила ──
        if y0 + form_h > lg.top && y0 < lg.bottom {
            let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
            let cbr = l.pin(g.rg, ca, g.right, y0 + form_h);
            l.quad(fill(Place::new([g.cx, y0, g.cw, form_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let ix = g.cx + 14.0;
            let iw = g.cw - 28.0;
            let title = self.p.label(fs, lang.pick("Правила исключений для сайтов", "Per-site cookie rules"), 13.5, true);
            l.text(title, ca, (ix, y0 + 21.0), 0.0, lg.clip, fa(theme::TEXT));
            let intro = self.p.label(
                fs,
                lang.pick(
                    "Задайте, какие сайты не стирать при очистке, удалять при выходе или блокировать",
                    "Choose which sites to keep during cleanup, erase on exit, or block",
                ),
                11.5,
                false,
            );
            l.text(intro, ca, (ix, y0 + 40.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

            let active_host = extract_host(active_url);
            let fill_btn_w = if active_host.is_some() {
                let fl = self.p.label(fs, lang.pick("Текущий сайт", "Current site"), 12.0, false);
                self.p.text_w(fl) + 18.0
            } else {
                0.0
            };
            let input_w = if fill_btn_w > 0.0 { (iw - fill_btn_w - 8.0).max(120.0) } else { iw };
            let rule_val = self.rule_domain.clone();
            self.draw_input(
                fs,
                l,
                g,
                &lg,
                ca,
                [ix, y0 + 58.0, input_w, 34.0],
                CookieInputTarget::RuleDomain,
                lang.pick("Домен, например github.com", "Domain, e.g. github.com"),
                &rule_val,
                dt,
            );
            if active_host.is_some() {
                let fx = ix + input_w + 8.0;
                self.draw_secondary_button(
                    fs,
                    l,
                    &lg,
                    ca,
                    [fx, y0 + 58.0, fill_btn_w, 34.0],
                    lang.pick("Текущий сайт", "Current site"),
                    CookieHit::RuleFillCurrent,
                    anim_id(37, 0, 0),
                    g.fade,
                    dt,
                );
            }

            // Выбор политики + кнопка «Добавить»
            let py = y0 + 102.0;
            let mut px = ix;
            for (pi, pol) in CookiePolicy::ALL.into_iter().enumerate() {
                let active = self.rule_policy == pol;
                let lab = self.p.label(fs, pol.label(lang), 12.0, active);
                let pw = self.p.text_w(lab) + 18.0;
                let r: R = [px, py, pw, 30.0];
                let pa = l.pin(ca, ca, px, py);
                let hit = CookieHit::RuleNewPolicy(pol);
                let hv = self.p.hover_anim(anim_id(37, 1, pi as u64), hit, dt);
                let pc = policy_color(Some(pol));
                let (bg, brd, tc) = if active {
                    (with_alpha(pc, 0.24), with_alpha(pc, 0.65), theme::TEXT)
                } else {
                    (mix(theme::FIELD_BG, theme::TAB_HOVER, hv), mix(CARD_BORDER, with_alpha(pc, 0.45), hv), mix(theme::TEXT_DIM, theme::TEXT, hv))
                };
                l.quad(fill(Place::new(r, pa), fa(bg), 7.0).border(1.0, fa(brd)));
                l.text(lab, pa, (px + pw * 0.5, py + 15.0), 0.5, lg.clip, fa(tc));
                l.hit(cut(r), hit);
                px += pw + 6.0;
            }

            let add_txt = lang.pick("Добавить", "Add rule");
            let add_lab = self.p.label(fs, add_txt, 12.5, true);
            let add_w = (self.p.text_w(add_lab) + 26.0).max(96.0);
            let add_x = (g.right - 14.0 - add_w).max(px + 6.0);
            self.draw_primary_button(
                fs,
                l,
                &lg,
                ca,
                [add_x, py, add_w, 30.0],
                add_txt,
                CookieHit::RuleAdd,
                true,
                anim_id(37, 2, 0),
                g.fade,
                dt,
            );

            // Пояснение реагирует на ховер по кнопкам политики, иначе описывает выбранный режим
            let (shown_pol, is_hover) = match self.p.hover {
                CookieHit::RuleNewPolicy(pol) | CookieHit::RuleSetPolicy(_, pol) => (pol, true),
                _ => (self.rule_policy, false),
            };
            let hint_color = if is_hover {
                mix(theme::TEXT_DIM, policy_color(Some(shown_pol)), 0.55)
            } else {
                theme::TEXT_DIM
            };
            let hl = self.p.label(fs, shown_pol.description(lang), 11.5, false);
            l.text(hl, ca, (ix, y0 + 154.0), 0.0, lg.clip, fa(hint_color));
        }

        // ── Список действующих правил ──
        let head_y = y0 + form_h + 16.0;
        let head_a = l.pin(g.ca, lg.l_top, g.cx, head_y);
        let head_lab = self.p.label(fs, lang.pick("Активные правила", "Active rules"), 11.5, true);
        l.text(head_lab, head_a, (g.cx + 2.0, head_y + 9.0), 0.0, lg.clip, fa(mix(theme::TEXT_DIM, theme::ACCENT, 0.25)));

        let list_y = head_y + 24.0;
        if store.rules.entries.is_empty() {
            let empty = self.p.label(
                fs,
                lang.pick("Правил пока нет — добавьте домен выше или выберите правило в «Этот сайт»", "No rules yet — add a domain above or set one in \"This site\""),
                12.5,
                false,
            );
            l.text(empty, head_a, (g.cx, list_y + 18.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        } else {
            let card_h = store.rules.entries.len() as f32 * rh;
            let ca = l.pin(g.ca, head_a, g.cx, list_y);
            let cbr = l.pin(g.rg, ca, g.right, list_y + card_h);
            l.quad(fill(Place::new([g.cx, list_y, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let ix = g.cx + 14.0;
            let ir = g.right - 14.0;
            let iw = (g.cw - 28.0).max(80.0);
            let inner_origin = l.pin(g.ca, lg.l_top, ix, lg.top);

            let mut ry = list_y;
            let mut row_prev = ca;
            for (ri, rule) in store.rules.entries.iter().enumerate() {
                if ry >= lg.bottom {
                    break;
                }
                if ry + rh <= lg.top {
                    ry += rh;
                    continue;
                }
                let mid = ry + rh * 0.5;
                let ra = l.pin(ca, row_prev, ix, ry);
                let rr = l.pin(cbr, ra, ir, ry);
                row_prev = ra;

                if ri + 1 < store.rules.entries.len() {
                    l.quad(fill(Place::new([ix, ry + rh - 0.5, iw, 1.0], ra).far_x(rr), fa(DIVIDER), 0.0));
                }

                let ak = fnv1a_24(&[rule.domain.as_bytes()]);
                let mut rx = self.draw_icon_btn(
                    fs,
                    l,
                    &lg,
                    ra,
                    rr,
                    ir,
                    mid,
                    ICON_TRASH,
                    CookieHit::RuleDelete(ri),
                    anim_id(38, ak, 9),
                    true,
                    g.fade,
                    dt,
                );
                rx -= 2.0;

                // Быстрое переключение политики прямо в строке
                for (pi, pol) in CookiePolicy::ALL.into_iter().rev().enumerate() {
                    let active = rule.policy == pol;
                    let pl = self.p.label(fs, pol.short_label(lang), 11.5, active);
                    let pw = self.p.text_w(pl) + 14.0;
                    rx -= pw;
                    let pa = l.pin(rr, ra, rx, mid - 12.0);
                    let hit = CookieHit::RuleSetPolicy(ri, pol);
                    let hv = self.p.hover_anim(anim_id(38, ak, pi as u64), hit, dt);
                    let pc = policy_color(Some(pol));
                    let (bg, brd, tc) = if active {
                        (with_alpha(pc, 0.24), with_alpha(pc, 0.65), theme::TEXT)
                    } else {
                        (mix(theme::FIELD_BG, theme::TAB_HOVER, hv), CARD_BORDER, mix(theme::TEXT_DIM, theme::TEXT, hv))
                    };
                    l.quad(fill(Place::new([rx, mid - 12.0, pw, 24.0], pa), fa(bg), 6.0).border(1.0, fa(brd)));
                    l.text(pl, pa, (rx + pw * 0.5, mid), 0.5, lg.clip, fa(tc));
                    l.hit(cut([rx, mid - 12.0, pw, 24.0]), hit);
                    rx -= 4.0;
                }

                let text_w = (rx - 8.0 - ix).max(60.0);
                let tclip = Place::new([ix, lg.top, text_w, lg.bottom - lg.top], inner_origin).far_y(lg.l_bot);
                let dl = self.p.label(fs, &rule.domain, 13.5, true);
                let sl = self.p.label(fs, rule.policy.short_desc(lang), 11.5, false);
                l.text(dl, ra, (ix, mid - 9.0), 0.0, tclip, fa(theme::TEXT));
                l.text(sl, ra, (ix, mid + 10.0), 0.0, tclip, fa(theme::TEXT_DIM));

                ry += rh;
            }
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Раздел 3: Очистка и экспорт/импорт ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_cleanup(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &CookieStore,
        active_url: &str,
        clear_on_exit: bool,
        lang: Lang,
        dt: f32,
    ) {
        let stats_h = 84.0;
        let clear_h = 286.0;
        let io_h = 128.0;
        let total = stats_h + 14.0 + clear_h + 14.0 + io_h + 16.0;
        let lg = self.p.setup_list(l, g, list_top, total, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);

        let st = store.stats();
        let mut y = lg.first_y + g.dy - self.p.scroll.value;

        // ── Карточка 1: Сводка ──
        if y + stats_h > lg.top && y < lg.bottom {
            let ca = l.pin(g.ca, lg.l_top, g.cx, y);
            let cbr = l.pin(g.rg, ca, g.right, y + stats_h);
            l.quad(fill(Place::new([g.cx, y, g.cw, stats_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let ix = g.cx + 14.0;
            let summary = match lang {
                Lang::Ru => format!(
                    "Всего cookie: {}  ·  Сайтов: {}  ·  Сеансовых: {}  ·  Закреплённых: {}",
                    st.total_cookies, st.total_sites, st.session_cookies, st.protected_cookies
                ),
                Lang::En => format!(
                    "Total cookies: {}  ·  Sites: {}  ·  Session: {}  ·  Kept: {}",
                    st.total_cookies, st.total_sites, st.session_cookies, st.protected_cookies
                ),
            };
            let sl = self.p.label(fs, &summary, 13.0, true);
            l.text(sl, ca, (ix, y + 28.0), 0.0, lg.clip, fa(theme::TEXT));

            let exit_status = if clear_on_exit {
                lang.pick(
                    "Очистка при выходе включена · сайты «Не удалять» сохраняются",
                    "Clear on exit is enabled · sites marked Keep stay signed in",
                )
            } else {
                lang.pick(
                    "Очистка при выходе выключена (можно включить в Параметры → Приватность)",
                    "Clear on exit is off (can be enabled in Settings → Privacy)",
                )
            };
            let el = self.p.label(fs, exit_status, 12.0, false);
            l.text(el, ca, (ix, y + 54.0), 0.0, lg.clip, fa(if clear_on_exit { GOOD_GREEN } else { theme::TEXT_DIM }));
        }
        y += stats_h + 14.0;

        // ── Карточка 2: Быстрая очистка ──
        if y + clear_h > lg.top && y < lg.bottom {
            let ca = l.pin(g.ca, lg.l_top, g.cx, y);
            let cbr = l.pin(g.rg, ca, g.right, y + clear_h);
            l.quad(fill(Place::new([g.cx, y, g.cw, clear_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let ix = g.cx + 14.0;
            let ir = g.right - 14.0;
            let iw = (g.cw - 28.0).max(80.0);

            let rows: [(ConfirmOp, CookieHit, &str, &str, &str, bool); 5] = [
                (
                    ConfirmOp::ClearLastHour,
                    CookieHit::ClearLastHour,
                    lang.pick("За последний час", "Last hour"),
                    lang.pick("Удалить cookie, созданные за последние 60 минут", "Remove cookies created in the last 60 minutes"),
                    lang.pick("Очистить", "Clear"),
                    false,
                ),
                (
                    ConfirmOp::ClearLast24h,
                    CookieHit::ClearLast24h,
                    lang.pick("За последние 24 часа", "Last 24 hours"),
                    lang.pick("Удалить cookie за прошедшие сутки", "Remove cookies from the past day"),
                    lang.pick("Очистить", "Clear"),
                    false,
                ),
                (
                    ConfirmOp::ClearUnprotected,
                    CookieHit::ClearUnprotected,
                    lang.pick("Все, кроме «Не удалять»", "All except kept"),
                    lang.pick("Удалить cookie, кроме закреплённых в «Правилах»", "Delete cookies except sites marked Keep in Rules"),
                    lang.pick("Удалить", "Clear"),
                    false,
                ),
                (
                    ConfirmOp::DeleteAll,
                    CookieHit::DeleteAllCookies,
                    lang.pick("Все cookie профиля", "All profile cookies"),
                    lang.pick("Удалить все cookie без исключений (выход со всех сайтов)", "Delete every cookie without exceptions (signs out everywhere)"),
                    lang.pick("Удалить все", "Delete all"),
                    true,
                ),
                (
                    ConfirmOp::ClearStorage,
                    CookieHit::ClearCookiesAndStorage,
                    lang.pick("Cookie и хранилище сайтов", "Cookies & site storage"),
                    lang.pick("Очистить cookie, LocalStorage, IndexedDB и кэш сайтов", "Clear cookies, LocalStorage, IndexedDB, and site cache"),
                    lang.pick("Очистить всё", "Clear all"),
                    true,
                ),
            ];

            let rh = 56.0;
            let mut ry = y + 3.0;
            for (ri, (op, hit, title, sub, btn_lbl, danger)) in rows.into_iter().enumerate() {
                if ri > 0 {
                    l.quad(fill(Place::new([ix, ry, iw, 1.0], ca).far_x(cbr), fa(DIVIDER), 0.0));
                }
                let mid = ry + rh * 0.5;
                let confirming = self.confirm.as_ref() == Some(&op);
                let text = if confirming {
                    lang.pick("Подтвердить?", "Confirm?")
                } else {
                    btn_lbl
                };
                let bl = self.p.label(fs, text, 12.0, confirming || danger);
                let bw = (self.p.text_w(bl) + 22.0).max(96.0);
                let br: R = [ir - bw, mid - 14.0, bw, 28.0];
                let ba = l.pin(cbr, ca, br[0], br[1]);
                if confirming || danger {
                    self.draw_danger_button(
                        fs,
                        l,
                        &lg,
                        ba,
                        br,
                        text,
                        hit,
                        confirming,
                        anim_id(39, ri as u64, 0),
                        g.fade,
                        dt,
                    );
                } else {
                    self.draw_secondary_button(
                        fs,
                        l,
                        &lg,
                        ba,
                        br,
                        text,
                        hit,
                        anim_id(39, ri as u64, 0),
                        g.fade,
                        dt,
                    );
                }
                let text_w = (br[0] - 12.0 - ix).max(60.0);
                let tclip = Place::new([ix, lg.top, text_w, lg.bottom - lg.top], ca).far_y(lg.l_bot);
                let tl = self.p.label(fs, title, 13.0, false);
                let sl = self.p.label(fs, sub, 11.5, false);
                l.text(tl, ca, (ix, mid - 9.0), 0.0, tclip, fa(theme::TEXT));
                l.text(sl, ca, (ix, mid + 10.0), 0.0, tclip, fa(theme::TEXT_DIM));
                ry += rh;
            }
        }
        y += clear_h + 14.0;

        // ── Карточка 3: Экспорт и импорт JSON ──
        if y + io_h > lg.top && y < lg.bottom {
            let ca = l.pin(g.ca, lg.l_top, g.cx, y);
            let cbr = l.pin(g.rg, ca, g.right, y + io_h);
            l.quad(fill(Place::new([g.cx, y, g.cw, io_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

            let ix = g.cx + 14.0;
            let h1 = self.p.label(fs, lang.pick("Экспорт и импорт (JSON)", "Export & import (JSON)"), 13.5, true);
            l.text(h1, ca, (ix, y + 24.0), 0.0, lg.clip, fa(theme::TEXT));
            let sub = self.p.label(
                fs,
                lang.pick(
                    "Совместим с Cookie-Editor и EditThisCookie. Храните файл в безопасности",
                    "Compatible with Cookie-Editor & EditThisCookie. Keep exported files safe",
                ),
                11.5,
                false,
            );
            l.text(sub, ca, (ix, y + 46.0), 0.0, lg.clip, fa(theme::TEXT_DIM));

            let by = y + 74.0;
            let mut bx = ix;
            let has_site = extract_host(active_url).is_some() && !store.for_url(active_url).is_empty();

            if has_site {
                let txt = lang.pick("Экспорт сайта", "Export site");
                let lw = self.p.label(fs, txt, 12.5, false);
                let bw = self.p.text_w(lw) + 40.0;
                self.draw_icon_text_button(
                    fs,
                    l,
                    &lg,
                    ca,
                    [bx, by, bw, 34.0],
                    ICON_EXPORT,
                    txt,
                    CookieHit::ExportSiteJson,
                    anim_id(40, 0, 0),
                    g.fade,
                    dt,
                );
                bx += bw + 8.0;
            }
            {
                let txt = lang.pick("Экспорт всех", "Export all");
                let lw = self.p.label(fs, txt, 12.5, false);
                let bw = self.p.text_w(lw) + 40.0;
                self.draw_icon_text_button(
                    fs,
                    l,
                    &lg,
                    ca,
                    [bx, by, bw, 34.0],
                    ICON_EXPORT,
                    txt,
                    CookieHit::ExportAllJson,
                    anim_id(40, 1, 0),
                    g.fade,
                    dt,
                );
                bx += bw + 8.0;
            }
            {
                let txt = lang.pick("Импорт JSON", "Import JSON");
                let lw = self.p.label(fs, txt, 12.5, false);
                let bw = self.p.text_w(lw) + 40.0;
                self.draw_icon_text_button(
                    fs,
                    l,
                    &lg,
                    ca,
                    [bx, by, bw, 34.0],
                    ICON_IMPORT,
                    txt,
                    CookieHit::ImportJson,
                    anim_id(40, 2, 0),
                    g.fade,
                    dt,
                );
            }
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Форма добавления / редактирования cookie ───────────

    fn draw_edit_form(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        list_top: f32,
        lang: Lang,
        dt: f32,
    ) {
        let card_h = 408.0;
        let lg = self.p.setup_list(l, g, list_top, card_h + 16.0, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);
        let y0 = lg.first_y + g.dy - self.p.scroll.value;

        let ca = l.pin(g.ca, lg.l_top, g.cx, y0);
        let cbr = l.pin(g.rg, ca, g.right, y0 + card_h);
        l.quad(fill(Place::new([g.cx, y0, g.cw, card_h], ca).far(cbr, cbr), fa(CARD_BG), 10.0).border(1.0, fa(CARD_BORDER)));

        let ix = g.cx + 16.0;
        let iw = g.cw - 32.0;

        let head = if self.edit.old_key.is_some() {
            lang.pick("Редактирование cookie", "Edit cookie")
        } else {
            lang.pick("Новый cookie", "New cookie")
        };
        let hl = self.p.label(fs, head, 14.5, true);
        l.text(hl, ca, (ix, y0 + 24.0), 0.0, lg.clip, fa(theme::TEXT));

        let name_v = self.edit.name.clone();
        let val_v = self.edit.value.clone();
        let dom_v = self.edit.domain.clone();
        let path_v = self.edit.path.clone();

        // Имя
        let l_name = self.p.label(fs, lang.pick("Имя", "Name"), 11.5, false);
        l.text(l_name, ca, (ix, y0 + 48.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        self.draw_input(
            fs,
            l,
            g,
            &lg,
            ca,
            [ix, y0 + 58.0, iw, 32.0],
            CookieInputTarget::EditName,
            lang.pick("Например, session_id", "e.g. session_id"),
            &name_v,
            dt,
        );

        // Значение
        let l_val = self.p.label(fs, lang.pick("Значение", "Value"), 11.5, false);
        l.text(l_val, ca, (ix, y0 + 104.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        self.draw_input(
            fs,
            l,
            g,
            &lg,
            ca,
            [ix, y0 + 114.0, iw, 32.0],
            CookieInputTarget::EditValue,
            lang.pick("Значение cookie", "Cookie value"),
            &val_v,
            dt,
        );

        // Домен и путь в одной строке
        let dom_w = (iw * 0.64).max(140.0);
        let path_x = ix + dom_w + 10.0;
        let path_w = (iw - dom_w - 10.0).max(70.0);
        let l_dom = self.p.label(fs, lang.pick("Домен", "Domain"), 11.5, false);
        let l_path = self.p.label(fs, lang.pick("Путь", "Path"), 11.5, false);
        l.text(l_dom, ca, (ix, y0 + 160.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        l.text(l_path, ca, (path_x, y0 + 160.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        self.draw_input(
            fs,
            l,
            g,
            &lg,
            ca,
            [ix, y0 + 170.0, dom_w, 32.0],
            CookieInputTarget::EditDomain,
            "example.com",
            &dom_v,
            dt,
        );
        self.draw_input(
            fs,
            l,
            g,
            &lg,
            ca,
            [path_x, y0 + 170.0, path_w, 32.0],
            CookieInputTarget::EditPath,
            "/",
            &path_v,
            dt,
        );

        // Срок действия (пресеты)
        let l_exp = self.p.label(fs, lang.pick("Срок действия", "Expiration"), 11.5, false);
        l.text(l_exp, ca, (ix, y0 + 218.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        let presets = self.edit.presets();
        let active_preset = self.edit.active_preset();
        let mut px = ix;
        let py = y0 + 230.0;
        for (i, preset) in presets.iter().enumerate() {
            let active = *preset == active_preset;
            let pl = self.p.label(fs, preset.label(lang), 12.0, active);
            let pw = self.p.text_w(pl) + 16.0;
            let pa = l.pin(ca, ca, px, py);
            let hit = CookieHit::EditExpiry(i);
            let hv = self.p.hover_anim(anim_id(41, i as u64, 0), hit, dt);
            let (bg, brd, tc) = if active {
                (with_alpha(theme::ACCENT_DIM, 0.72), with_alpha(theme::ACCENT, 0.65), theme::TEXT)
            } else {
                (mix(theme::FIELD_BG, theme::TAB_HOVER, hv), CARD_BORDER, mix(theme::TEXT_DIM, theme::TEXT, hv))
            };
            l.quad(fill(Place::new([px, py, pw, 28.0], pa), fa(bg), 7.0).border(1.0, fa(brd)));
            l.text(pl, pa, (px + pw * 0.5, py + 14.0), 0.5, lg.clip, fa(tc));
            l.hit(cut([px, py, pw, 28.0]), hit);
            px += pw + 6.0;
        }

        // Флаги: Secure, HttpOnly, SameSite
        let l_fl = self.p.label(fs, lang.pick("Флаги безопасности и SameSite", "Security flags & SameSite"), 11.5, false);
        l.text(l_fl, ca, (ix, y0 + 276.0), 0.0, lg.clip, fa(theme::TEXT_DIM));
        let fy = y0 + 288.0;
        let mut fx = ix;
        for (idx, (label, on, hit, col)) in [
            ("Secure", self.edit.is_secure, CookieHit::EditToggleSecure, GOOD_GREEN),
            ("HttpOnly", self.edit.is_http_only, CookieHit::EditToggleHttpOnly, theme::ACCENT),
        ]
        .into_iter()
        .enumerate()
        {
            let lab = self.p.label(fs, label, 12.0, on);
            let w = self.p.text_w(lab) + 22.0;
            let fa_p = l.pin(ca, ca, fx, fy);
            let hv = self.p.hover_anim(anim_id(42, idx as u64, 0), hit, dt);
            let (bg, brd, tc) = if on {
                (with_alpha(col, 0.24), with_alpha(col, 0.65), theme::TEXT)
            } else {
                (mix(theme::FIELD_BG, theme::TAB_HOVER, hv), CARD_BORDER, mix(theme::TEXT_DIM, theme::TEXT, hv))
            };
            l.quad(fill(Place::new([fx, fy, w, 28.0], fa_p), fa(bg), 7.0).border(1.0, fa(brd)));
            l.text(lab, fa_p, (fx + w * 0.5, fy + 14.0), 0.5, lg.clip, fa(tc));
            l.hit(cut([fx, fy, w, 28.0]), hit);
            fx += w + 8.0;
        }
        fx += 6.0;
        for (si, ss) in SameSiteKind::ALL.into_iter().enumerate() {
            let on = self.edit.same_site == ss;
            let txt = format!("SameSite={}", ss.label());
            let lab = self.p.label(fs, &txt, 11.5, on);
            let w = self.p.text_w(lab) + 16.0;
            if fx + w > ix + iw {
                break;
            }
            let sa = l.pin(ca, ca, fx, fy);
            let hit = CookieHit::EditSameSite(ss);
            let hv = self.p.hover_anim(anim_id(42, 10 + si as u64, 0), hit, dt);
            let (bg, brd, tc) = if on {
                (with_alpha(theme::ACCENT_DIM, 0.72), with_alpha(theme::ACCENT, 0.65), theme::TEXT)
            } else {
                (mix(theme::FIELD_BG, theme::TAB_HOVER, hv), CARD_BORDER, mix(theme::TEXT_DIM, theme::TEXT, hv))
            };
            l.quad(fill(Place::new([fx, fy, w, 28.0], sa), fa(bg), 7.0).border(1.0, fa(brd)));
            l.text(lab, sa, (fx + w * 0.5, fy + 14.0), 0.5, lg.clip, fa(tc));
            l.hit(cut([fx, fy, w, 28.0]), hit);
            fx += w + 5.0;
        }

        // Кнопки Сохранить / Отмена
        let save_txt = lang.pick("Сохранить cookie", "Save cookie");
        let save_w = 160.0;
        self.draw_primary_button(
            fs,
            l,
            &lg,
            ca,
            [ix, y0 + 344.0, save_w, 36.0],
            save_txt,
            CookieHit::EditSave,
            true,
            anim_id(43, 0, 0),
            g.fade,
            dt,
        );
        self.draw_secondary_button(
            fs,
            l,
            &lg,
            ca,
            [ix + save_w + 10.0, y0 + 344.0, 108.0, 36.0],
            lang.pick("Отмена", "Cancel"),
            CookieHit::Back,
            anim_id(43, 1, 0),
            g.fade,
            dt,
        );

        self.p.draw_scrollbar(l, g, &lg);
    }

    // ─────────── Вспомогательные примитивы ───────────

    #[allow(clippy::too_many_arguments)]
    fn draw_icon_btn(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        lg: &ListGeom,
        ra: usize,
        rr: usize,
        x_right: f32,
        mid: f32,
        glyph: &str,
        hit: CookieHit,
        aid: u64,
        danger: bool,
        fade: f32,
        dt: f32,
    ) -> f32 {
        let fa = |c: Rgba| with_alpha(c, fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);
        let b = 28.0;
        let x = x_right - b;
        let y = mid - b * 0.5;
        let a = l.pin(rr, ra, x, y);
        let hv = self.p.hover_anim(aid, hit, dt);
        if hv > 0.001 {
            let bg = if danger {
                with_alpha(theme::CLOSE_RED, 0.24 * hv)
            } else {
                with_alpha(theme::HOVER, hv * 1.5)
            };
            l.quad(fill(Place::new([x, y, b, b], a), fa(bg), 7.0));
        }
        let ic = self.p.label_of(fs, glyph, 12.5, Font::Icon);
        let c = if danger {
            mix(theme::TEXT_DIM, ERR_RED, hv)
        } else {
            mix(theme::TEXT_DIM, theme::TEXT, hv)
        };
        l.text(ic, a, (x + b * 0.5, mid), 0.5, lg.clip, fa(c));
        l.hit(cut([x, y, b, b]), hit);
        x - 4.0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_input(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        g: &ChromeGeom,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        target: CookieInputTarget,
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
        let hit = CookieHit::Input(target);
        let hv = self.p.hover_anim(anim_id(50, target as u64, 0), hit, dt);
        let act = self.p.anim(anim_id(50, target as u64, 1), focused as u8 as f32, FAST, dt);
        let bg = mix(theme::FIELD_BG, theme::FIELD_BG_FOCUS, act);
        let border = mix(mix(CARD_BORDER, with_alpha(theme::ACCENT_DIM, 0.7), hv), theme::ACCENT, act * 0.75);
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
                    l.quad(fill(Place::new([tx, mid - 7.5, 1.5, 15.0], a), fa(with_alpha(theme::ACCENT, 0.9)), 0.75));
                }
            } else {
                let vl = self.p.label(fs, value, 12.5, false);
                let vw_log = self.p.text_w(vl);
                if tx + vw_log <= text_end {
                    let qa = l.pin(a, a, tx, mid);
                    l.text(vl, qa, (tx, mid), 0.0, tclip, fa(theme::TEXT));
                    if focused {
                        let caret = l.shift(qa, vw_log * self.p.scale, self.p.scale);
                        l.quad(fill(Place::new([l.x(caret) + 1.0, mid - 7.5, 1.5, 15.0], caret), fa(with_alpha(theme::ACCENT, 0.9)), 0.75));
                    }
                } else {
                    let qa = l.pin(br, a, text_end, mid);
                    l.text(vl, qa, (text_end, mid), 1.0, tclip, fa(theme::TEXT));
                    if focused {
                        l.quad(fill(Place::new([text_end + 1.0, mid - 7.5, 1.5, 15.0], qa), fa(with_alpha(theme::ACCENT, 0.9)), 0.75));
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_primary_button(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        text: &str,
        hit: CookieHit,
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
        l: &mut Lay<CookieHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        text: &str,
        hit: CookieHit,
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
        l.text(lab, a, (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5), 0.5, lg.clip, fa(mix(theme::TEXT_DIM, theme::TEXT, 0.5 + 0.5 * hv)));
        l.hit(cut(r), hit);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_danger_button(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        text: &str,
        hit: CookieHit,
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

    #[allow(clippy::too_many_arguments)]
    fn draw_icon_text_button(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<CookieHit>,
        lg: &ListGeom,
        parent_a: usize,
        r: R,
        glyph: &str,
        text: &str,
        hit: CookieHit,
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
        let border = mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.5), hv);
        l.quad(fill(Place::new(r, a), fa(bg), 8.0).border(1.0, fa(border)));
        let mid = r[1] + r[3] * 0.5;
        let ic = self.p.label_of(fs, glyph, 12.0, Font::Icon);
        let lab = self.p.label(fs, text, 12.5, false);
        l.text(ic, a, (r[0] + 12.0, mid), 0.0, lg.clip, fa(mix(theme::ACCENT, [1.0; 4], hv * 0.3)));
        l.text(lab, a, (r[0] + 30.0, mid), 0.0, lg.clip, fa(mix(theme::TEXT_DIM, theme::TEXT, 0.5 + 0.5 * hv)));
        l.hit(cut(r), hit);
    }

    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        self.p.build(bg, texts)
    }
}

fn policy_color(policy: Option<CookiePolicy>) -> Rgba {
    match policy {
        None => theme::ACCENT,
        Some(CookiePolicy::Protect) => GOOD_GREEN,
        Some(CookiePolicy::ClearOnExit) => WARN_AMBER,
        Some(CookiePolicy::Block) => ERR_RED,
    }
}

fn site_policy_desc(policy: Option<CookiePolicy>, inherited: bool, lang: Lang) -> String {
    let base = match policy {
        None => lang.pick(
            "Обычное хранение — подчиняется общим настройкам приватности",
            "Default storage — follows global privacy settings",
        ),
        Some(pol) => pol.description(lang),
    };
    if inherited {
        match lang {
            Lang::Ru => format!("По правилу домена · {base}"),
            Lang::En => format!("Inherited rule · {base}"),
        }
    } else {
        base.to_string()
    }
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for ch in s.chars() {
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(if ch.is_control() { ' ' } else { ch });
        count += 1;
    }
    if out.is_empty() {
        "\"\"".to_string()
    } else {
        out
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
    use crate::cookies::CookieRules;
    use crate::gfx;

    fn sample_store() -> CookieStore {
        let mut store = CookieStore {
            items: Vec::new(),
            rules: CookieRules::parse("github.com = protect\ntracker.example = block\n"),
            loading: false,
            busy: false,
            busy_label: None,
            unsupported: None,
            notice: None,
        };
        store.apply_loaded(vec![
            CookieItem {
                name: "user_session".into(),
                value: "abcdef123456".into(),
                domain: ".github.com".into(),
                path: "/".into(),
                expires: Some(1_900_000_000),
                is_secure: true,
                is_http_only: true,
                same_site: SameSiteKind::Lax,
            },
            CookieItem {
                name: "theme".into(),
                value: "dark".into(),
                domain: "violet.app".into(),
                path: "/".into(),
                expires: None,
                is_secure: false,
                is_http_only: false,
                same_site: SameSiteKind::Strict,
            },
        ]);
        store
    }

    #[test]
    fn sidebar_titles_fit_and_all_sections_render_cleanly() {
        let mut fs = gfx::make_font_system();
        let mut ui = CookiesUi::new();
        let store = sample_store();
        let max_side_w = SIDE - 48.0;

        for lang in Lang::ALL {
            for title in section_titles(lang) {
                let lab = ui.p.label(&mut fs, title, 13.5, false);
                let w = ui.p.text_w(lab);
                assert!(w <= max_side_w, "cookie section {title:?} ({lang:?}) too wide: {w:.1} > {max_side_w:.1}");
            }

            ui.open("https://github.com/org/repo", Duration::from_secs(60), Some(1.0));
            for sec in 0..SECTION_COUNT {
                ui.select_section(sec);
                ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com/org/repo", false, lang, (1280.0, 800.0));
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                let bounds = ui.build(&mut bg, &mut texts);
                assert!(bounds[2] > 0 && bounds[3] > 0, "empty bounds for section {sec} ({lang:?})");
                assert!(!bg.is_empty());
                assert!(!texts.is_empty());

                if sec == 0 {
                    let mut seen_pols = [false; 4];
                    for y in (160..420).step_by(6) {
                        for x in (450..1040).step_by(12) {
                            match ui.hit((x as f32, y as f32)) {
                                CookieHit::SitePolicy(None) => seen_pols[0] = true,
                                CookieHit::SitePolicy(Some(CookiePolicy::Protect)) => seen_pols[1] = true,
                                CookieHit::SitePolicy(Some(CookiePolicy::ClearOnExit)) => seen_pols[2] = true,
                                CookieHit::SitePolicy(Some(CookiePolicy::Block)) => seen_pols[3] = true,
                                _ => {}
                            }
                        }
                    }
                    assert!(seen_pols.iter().all(|&b| b), "not all SitePolicy buttons fit ({lang:?}): {seen_pols:?}");
                }
            }

            // Проверяем форму добавления и живой поиск, плюс доступность всех ключевых элементов
            ui.start_add(Some("github.com".into()));
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com/org/repo", false, lang, (1280.0, 800.0));
            let mut found_save = false;
            let mut found_ss_none = false;
            for y in (160..680).step_by(6) {
                for x in (450..1040).step_by(12) {
                    match ui.hit((x as f32, y as f32)) {
                        CookieHit::EditSave => found_save = true,
                        CookieHit::EditSameSite(SameSiteKind::None) => found_ss_none = true,
                        _ => {}
                    }
                }
            }
            assert!(found_save, "EditSave not reachable ({lang:?})");
            assert!(found_ss_none, "EditSameSite(None) not reachable ({lang:?})");
            ui.handle_escape();
            assert!(!ui.edit.active);

            ui.set_query("session");
            ui.update(&mut fs, 1.0, 0.016, &store, "https://github.com/org/repo", false, lang, (1280.0, 800.0));
            ui.set_query("");

            // В боковой колонке доступны переходы в остальные модальные окна
            let mut switched = Vec::new();
            for y in (450..660).step_by(4) {
                if let CookieHit::SwitchMenu(k) = ui.hit((300.0, y as f32))
                    && !switched.contains(&k)
                {
                    switched.push(k);
                }
            }
            assert_eq!(
                switched,
                vec![
                    MenuKind::Settings,
                    MenuKind::History,
                    MenuKind::Downloads,
                    MenuKind::Extensions,
                    MenuKind::Passwords
                ]
            );
            assert!(matches!(
                ui.apply_hit(CookieHit::SwitchMenu(MenuKind::Settings), &store, "https://github.com", lang),
                CookieAction::SwitchMenu(MenuKind::Settings)
            ));
        }
    }

    #[test]
    fn edit_form_two_click_delete_and_rule_submission_work() {
        let store = sample_store();
        let mut ui = CookiesUi::new();
        ui.open("https://github.com", Duration::from_secs(60), Some(1.0));

        // 2-кликовое удаление cookie
        let act1 = ui.apply_hit(CookieHit::DeleteCookie(0), &store, "https://github.com", Lang::Ru);
        assert!(matches!(act1, CookieAction::None));
        assert!(ui.confirm.is_some());
        let act2 = ui.apply_hit(CookieHit::DeleteCookie(0), &store, "https://github.com", Lang::Ru);
        assert!(matches!(act2, CookieAction::DeleteCookie(_)));
        assert!(ui.confirm.is_none());

        // Добавление cookie с SameSite=None автоматически ставит Secure=true
        ui.start_add(Some("example.com".into()));
        ui.type_text("tok");
        ui.cycle_focus(false);
        ui.type_text("secret");
        ui.apply_hit(CookieHit::EditSameSite(SameSiteKind::None), &store, "https://github.com", Lang::En);
        assert!(ui.edit.is_secure);
        match ui.apply_hit(CookieHit::EditSave, &store, "https://github.com", Lang::En) {
            CookieAction::SaveCookie { old_key, item } => {
                assert!(old_key.is_none());
                assert_eq!(item.name, "tok");
                assert_eq!(item.value, "secret");
                assert_eq!(item.domain, "example.com");
                assert_eq!(item.same_site, SameSiteKind::None);
                assert!(item.is_secure);
            }
            other => panic!("expected SaveCookie, got {other:?}"),
        }

        // Добавление правила домена
        ui.select_section(2);
        ui.type_text("https://Sub.Example.org/page");
        ui.apply_hit(CookieHit::RuleNewPolicy(CookiePolicy::ClearOnExit), &store, "https://github.com", Lang::Ru);
        match ui.handle_enter(Lang::Ru) {
            CookieAction::SetDomainPolicy { domain, policy } => {
                assert_eq!(domain, "sub.example.org");
                assert_eq!(policy, Some(CookiePolicy::ClearOnExit));
            }
            other => panic!("expected SetDomainPolicy, got {other:?}"),
        }
    }

    #[test]
    fn scrolled_cookie_edit_inputs_stay_clipped_within_list_viewport() {
        let mut fs = gfx::make_font_system();
        let mut ui = CookiesUi::new();
        let store = sample_store();
        let win: (f32, f32) = (900.0, 360.0);
        let scale = 1.25f32;
        let mw = (win.0 - 48.0).clamp(320.0, 820.0);
        let mh = (win.1 - 48.0).clamp(220.0, 540.0);
        let mx = (win.0 - mw) * 0.5;
        let my = (win.1 - mh) * 0.5;
        let side_right_px = ((mx + SIDE) * scale).round();
        let list_top_px = ((my + 58.0) * scale).round();
        let list_bot_px = ((my + mh - 10.0) * scale).round();
        let header_bot_px = ((my + 56.0) * scale).round();

        ui.open("https://github.com", Duration::from_secs(60), Some(1.0));
        ui.start_add(Some("github.com".into()));
        ui.edit.name = "session_id".into();
        ui.edit.value = "abcdef123456".into();
        ui.update(&mut fs, scale, 0.016, &store, "https://github.com", false, Lang::Ru, win);
        assert!(ui.p.scroll_max > 80.0);
        for scroll in [0.0f32, 45.0, 100.0, ui.p.scroll_max] {
            ui.p.scroll.snap(scroll);
            ui.update(&mut fs, scale, 0.016, &store, "https://github.com", false, Lang::Ru, win);
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            ui.build(&mut bg, &mut texts);
            for t in &texts {
                if t.clip[0] >= side_right_px - 1.0 && t.clip[3] > header_bot_px + 1.0 {
                    assert!(
                        t.clip[1] >= list_top_px - 1.0 && t.clip[3] <= list_bot_px + 1.0,
                        "cookie edit scroll={scroll}: text {:?} clip {:?} outside [{list_top_px}, {list_bot_px}]",
                        t.label.text(),
                        t.clip
                    );
                }
            }
        }
    }
}
