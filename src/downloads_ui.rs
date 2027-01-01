//! Окно загрузок: модальная панель поверх размытого браузера,
//! по стилю, физике и пиксельной привязке единая с «Параметрами», «Историей»,
//! «Расширениями», «Паролями» и «Cookie». Открывается по `Ctrl + J`, кнопкой
//! на панели инструментов, кликом по индикатору загрузки или из «Параметры → Общие».

use std::time::Duration;

use glyphon::FontSystem;

use crate::downloads::{
    DownloadCategory, DownloadEntry, DownloadState, DownloadStore, Sha256State, compact_path,
    format_eta, format_files_count, format_speed, normalize_download_url,
};
use crate::gfx::{Quad, Text};
use crate::history::{format_day_heading, now_unix_secs, unix_to_local_datetime};
use crate::i18n::{self, Lang};
use crate::panel::{
    ChromeCfg, ChromeGeom, Font, ICON_CLEAR, Lay, MenuKind, Panel, Place, Q, R, TL, anim_id, vcut,
};
use crate::settings::HistoryDisplayScope;
use crate::theme::{self, Rgba, mix, with_alpha};
use crate::updater::format_bytes;

const SECTION_COUNT: usize = 6;
const SEC_ALL: usize = 0;
const SEC_ACTIVE: usize = 1;
const SEC_DOCS: usize = 2;
const SEC_IMAGES: usize = 3;
const SEC_MEDIA: usize = 4;
const SEC_ARCHIVES_APPS: usize = 5;

fn section_titles(lang: Lang) -> [&'static str; SECTION_COUNT] {
    lang.pick(
        ["Все загрузки", "Активные", "Документы", "Изображения", "Медиа", "Архивы и ПО"],
        ["All downloads", "Active", "Documents", "Images", "Media", "Archives & apps"],
    )
}

const ICON_ADD: &str = "\u{E710}";
const ICON_FOLDER: &str = "\u{E8B7}";
const ICON_TRASH: &str = "\u{E74D}";
const ICON_PAUSE: &str = "\u{E769}";
const ICON_RESUME: &str = "\u{E768}";
const ICON_RETRY: &str = "\u{E72C}";
const ICON_INFO: &str = "\u{E946}";
const ICON_COPY: &str = "\u{E8C8}";
const ICON_LINK: &str = "\u{E71B}";
const ICON_HASH: &str = "\u{E9D5}";
const ICON_OPEN_EXT: &str = "\u{E8A7}";

const ROW_BASE_H: f32 = 64.0;
const ROW_ACTIVE_H: f32 = 74.0;
const DETAILS_EXTRA_H: f32 = 104.0;
const GROUP_HEAD_H: f32 = 26.0;
const GROUP_GAP: f32 = 14.0;
const URL_INPUT_MAX: usize = 1024;

const CARD_BG: Rgba = [1.0, 1.0, 1.0, 0.028];
const CARD_BORDER: Rgba = [1.0, 1.0, 1.0, 0.06];
const DIVIDER: Rgba = [1.0, 1.0, 1.0, 0.05];
const GOOD_GREEN: Rgba = [0.40, 0.84, 0.58, 1.0];
const WARN_AMBER: Rgba = [0.95, 0.74, 0.34, 1.0];
const ERR_RED: Rgba = [0.96, 0.42, 0.48, 1.0];

fn category_color(cat: DownloadCategory) -> Rgba {
    match cat {
        DownloadCategory::Documents => [0.36, 0.66, 1.0, 1.0],
        DownloadCategory::Images => [0.30, 0.85, 0.91, 1.0],
        DownloadCategory::Media => [0.92, 0.41, 0.60, 1.0],
        DownloadCategory::Archives => [0.95, 0.74, 0.34, 1.0],
        DownloadCategory::Programs => [0.38, 0.84, 0.58, 1.0],
        DownloadCategory::Other => theme::ACCENT,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DownloadsInputTarget {
    Search,
    AddUrl,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DownloadsHit {
    None,
    Outside,
    Panel,
    Section(usize),
    SwitchMenu(MenuKind),
    SearchBox,
    ClearSearch,
    CloseNotice,
    // Шапка
    ToggleAddUrl,
    OpenDownloadsDir,
    ClearFinished,
    // Панель «Скачать по ссылке»
    UrlInput,
    UrlStart,
    UrlClose,
    // Полоса сводки / фильтра
    PauseAll,
    ResumeAll,
    ToggleShowAll,
    OpenDownloadSettings,
    RemoveMissing,
    // Карточка загрузки (id записи)
    OpenFile(u64),
    Pause(u64),
    Resume(u64),
    Cancel(u64),
    Retry(u64),
    ShowInFolder(u64),
    ToggleDetails(u64),
    RemoveEntry(u64),
    // Детали карточки
    CopyUrl(u64),
    CopyPath(u64),
    OpenSourcePage(u64),
    ComputeOrCopySha256(u64),
    TrashFile(u64),
}

impl DownloadsHit {
    pub fn clickable(self) -> bool {
        !matches!(self, DownloadsHit::None | DownloadsHit::Outside | DownloadsHit::Panel)
    }

    pub fn is_text_input(self) -> bool {
        matches!(self, DownloadsHit::SearchBox | DownloadsHit::UrlInput)
    }
}

/// Команда высокого уровня для `main.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadsAction {
    None,
    ClearNotice,
    SetError(String),
    StartUrlDownload(String),
    OpenDownloadsDir,
    ClearFinished,
    RemoveMissing,
    PauseAll,
    ResumeAll,
    OpenDownloadSettings,
    OpenFile(u64),
    Pause(u64),
    Resume(u64),
    Cancel(u64),
    Retry(u64),
    ShowInFolder(u64),
    RemoveEntry(u64),
    CopyText { text: String, notice: String },
    OpenSourceUrl(String),
    ComputeSha256(u64),
    TrashFile(u64),
    SwitchMenu(MenuKind),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ConfirmOp {
    ClearFinished,
    TrashFile(u64),
}

pub struct DownloadsUi {
    p: Panel<DownloadsHit>,
    pub focus: DownloadsInputTarget,
    /// Открыта ли строка «Скачать по прямой ссылке»
    pub add_url_open: bool,
    pub url_input: String,
    /// ID записи с раскрытой панелью «Подробнее»
    pub expanded_id: Option<u64>,
    /// Временное снятие фильтра «Только сегодняшние / последние N» до закрытия окна
    pub show_all_override: bool,
    confirm: Option<ConfirmOp>,
    /// Фаза бегущего блика для загрузок с неизвестным размером
    indeterminate_phase: f32,
}

impl DownloadsUi {
    pub fn new() -> Self {
        Self {
            p: Panel::new(DownloadsHit::None),
            focus: DownloadsInputTarget::Search,
            add_url_open: false,
            url_input: String::new(),
            expanded_id: None,
            show_all_override: false,
            confirm: None,
            indeterminate_phase: 0.0,
        }
    }

    pub fn is_open(&self) -> bool {
        self.p.open
    }

    pub fn section(&self) -> usize {
        self.p.section
    }

    pub fn hover(&self) -> DownloadsHit {
        self.p.hover
    }

    pub fn set_hover(&mut self, h: DownloadsHit) {
        self.p.hover = h;
    }

    pub fn set_pressed(&mut self, h: Option<DownloadsHit>) {
        self.p.pressed = h;
    }

    pub fn take_pressed(&mut self) -> Option<DownloadsHit> {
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
        self.confirm = None;
        self.expanded_id = None;
        self.show_all_override = false;
        self.add_url_open = false;
        self.p.snap_closed();
    }

    pub fn open(&mut self, remember: Duration, from_show: Option<f32>) {
        self.confirm = None;
        self.show_all_override = false;
        self.add_url_open = false;
        self.focus = DownloadsInputTarget::Search;
        self.p.open(remember, from_show, DownloadsHit::None);
    }

    pub fn close(&mut self) {
        self.confirm = None;
        self.p.close(DownloadsHit::None);
    }

    pub fn select_section(&mut self, i: usize) {
        self.confirm = None;
        self.expanded_id = None;
        self.p.select_section(i, SECTION_COUNT);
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
            DownloadsInputTarget::Search => self.p.type_text(&clean),
            DownloadsInputTarget::AddUrl => {
                let rem = URL_INPUT_MAX.saturating_sub(self.url_input.chars().count());
                self.url_input.extend(clean.chars().take(rem));
            }
        }
    }

    pub fn backspace(&mut self, word: bool) {
        self.confirm = None;
        match self.focus {
            DownloadsInputTarget::Search => self.p.backspace(word),
            DownloadsInputTarget::AddUrl => {
                if word {
                    let t = self.url_input.trim_end().len();
                    self.url_input
                        .truncate(self.url_input[..t].rfind(['/', ' ', '?', '&']).map_or(0, |i| i + 1));
                } else {
                    self.url_input.pop();
                }
            }
        }
    }

    pub fn cycle_focus(&mut self, _reverse: bool) {
        if self.add_url_open {
            self.focus = match self.focus {
                DownloadsInputTarget::Search => DownloadsInputTarget::AddUrl,
                DownloadsInputTarget::AddUrl => DownloadsInputTarget::Search,
            };
        } else {
            self.focus = DownloadsInputTarget::Search;
        }
    }

    pub fn scroll_by(&mut self, d: f32) {
        self.p.scroll_by(d);
    }

    pub fn scroll_at(&mut self, p: (f32, f32), d: f32) -> bool {
        self.p.scroll_at(p, d)
    }

    pub fn hit(&self, p: (f32, f32)) -> DownloadsHit {
        self.p.hit(p, DownloadsHit::None)
    }

    pub fn in_section_nav_mode(&self) -> bool {
        !self.p.searching() && !self.add_url_open
    }

    pub fn handle_escape(&mut self) {
        if self.add_url_open && self.focus == DownloadsInputTarget::AddUrl {
            if !self.url_input.is_empty() {
                self.url_input.clear();
            } else {
                self.add_url_open = false;
                self.focus = DownloadsInputTarget::Search;
            }
        } else if self.p.searching() {
            self.set_query("");
        } else if self.confirm.is_some() {
            self.confirm = None;
        } else if self.add_url_open {
            self.add_url_open = false;
            self.focus = DownloadsInputTarget::Search;
        } else if self.expanded_id.is_some() {
            self.expanded_id = None;
        } else {
            self.close();
        }
    }

    pub fn handle_enter(&mut self, store: &DownloadStore, lang: Lang) -> DownloadsAction {
        if self.add_url_open && self.focus == DownloadsInputTarget::AddUrl {
            return self.submit_add_url(lang);
        }
        if self.p.searching() {
            let matches = store.search_indices(self.p.query(), lang);
            if let Some(&idx) = matches.first()
                && let Some(entry) = store.entries.get(idx)
                && entry.can_open_file()
            {
                return DownloadsAction::OpenFile(entry.id);
            }
        }
        DownloadsAction::None
    }

    fn submit_add_url(&mut self, lang: Lang) -> DownloadsAction {
        let Some(url) = normalize_download_url(&self.url_input) else {
            return DownloadsAction::SetError(
                lang.pick(
                    "Введите корректную ссылку http:// или https://",
                    "Enter a valid http:// or https:// URL",
                )
                .into(),
            );
        };
        self.url_input.clear();
        self.add_url_open = false;
        self.focus = DownloadsInputTarget::Search;
        DownloadsAction::StartUrlDownload(url)
    }

    pub fn apply_hit(&mut self, hit: DownloadsHit, store: &DownloadStore, lang: Lang) -> DownloadsAction {
        let keeps_confirm = matches!(hit, DownloadsHit::ClearFinished | DownloadsHit::TrashFile(_));
        if !keeps_confirm {
            self.confirm = None;
        }

        match hit {
            DownloadsHit::SwitchMenu(kind) => DownloadsAction::SwitchMenu(kind),
            DownloadsHit::Section(i) => {
                self.set_query("");
                self.select_section(i);
                DownloadsAction::None
            }
            DownloadsHit::SearchBox => {
                self.focus = DownloadsInputTarget::Search;
                DownloadsAction::None
            }
            DownloadsHit::ClearSearch => {
                self.set_query("");
                self.focus = DownloadsInputTarget::Search;
                DownloadsAction::None
            }
            DownloadsHit::CloseNotice => DownloadsAction::ClearNotice,
            DownloadsHit::ToggleAddUrl => {
                self.add_url_open = !self.add_url_open;
                self.focus = if self.add_url_open {
                    DownloadsInputTarget::AddUrl
                } else {
                    DownloadsInputTarget::Search
                };
                DownloadsAction::None
            }
            DownloadsHit::UrlInput => {
                self.focus = DownloadsInputTarget::AddUrl;
                DownloadsAction::None
            }
            DownloadsHit::UrlClose => {
                self.add_url_open = false;
                self.focus = DownloadsInputTarget::Search;
                DownloadsAction::None
            }
            DownloadsHit::UrlStart => self.submit_add_url(lang),
            DownloadsHit::OpenDownloadsDir => DownloadsAction::OpenDownloadsDir,
            DownloadsHit::ClearFinished => {
                if self.confirm == Some(ConfirmOp::ClearFinished) {
                    self.confirm = None;
                    self.expanded_id = None;
                    DownloadsAction::ClearFinished
                } else {
                    self.confirm = Some(ConfirmOp::ClearFinished);
                    DownloadsAction::None
                }
            }
            DownloadsHit::PauseAll => DownloadsAction::PauseAll,
            DownloadsHit::ResumeAll => DownloadsAction::ResumeAll,
            DownloadsHit::ToggleShowAll => {
                self.show_all_override = !self.show_all_override;
                self.p.scroll.snap(0.0);
                DownloadsAction::None
            }
            DownloadsHit::OpenDownloadSettings => DownloadsAction::OpenDownloadSettings,
            DownloadsHit::RemoveMissing => DownloadsAction::RemoveMissing,
            DownloadsHit::OpenFile(id) => DownloadsAction::OpenFile(id),
            DownloadsHit::Pause(id) => DownloadsAction::Pause(id),
            DownloadsHit::Resume(id) => DownloadsAction::Resume(id),
            DownloadsHit::Cancel(id) => DownloadsAction::Cancel(id),
            DownloadsHit::Retry(id) => DownloadsAction::Retry(id),
            DownloadsHit::ShowInFolder(id) => DownloadsAction::ShowInFolder(id),
            DownloadsHit::ToggleDetails(id) => {
                self.expanded_id = if self.expanded_id == Some(id) { None } else { Some(id) };
                DownloadsAction::None
            }
            DownloadsHit::RemoveEntry(id) => {
                if self.expanded_id == Some(id) {
                    self.expanded_id = None;
                }
                DownloadsAction::RemoveEntry(id)
            }
            DownloadsHit::CopyUrl(id) => {
                if let Some(e) = store.find(id) {
                    DownloadsAction::CopyText {
                        text: e.url.clone(),
                        notice: lang.pick("Ссылка загрузки скопирована", "Download URL copied").into(),
                    }
                } else {
                    DownloadsAction::None
                }
            }
            DownloadsHit::CopyPath(id) => {
                if let Some(e) = store.find(id) {
                    DownloadsAction::CopyText {
                        text: e.file_path.to_string_lossy().into_owned(),
                        notice: lang.pick("Путь к файлу скопирован", "File path copied").into(),
                    }
                } else {
                    DownloadsAction::None
                }
            }
            DownloadsHit::OpenSourcePage(id) => {
                if let Some(e) = store.find(id) {
                    let target = if !e.source_url.is_empty() { &e.source_url } else { &e.url };
                    if !target.is_empty() {
                        return DownloadsAction::OpenSourceUrl(target.to_string());
                    }
                }
                DownloadsAction::None
            }
            DownloadsHit::ComputeOrCopySha256(id) => {
                if let Some(e) = store.find(id) {
                    if let Some(Sha256State::Ready(hash)) = &e.sha256 {
                        return DownloadsAction::CopyText {
                            text: hash.clone(),
                            notice: lang.pick("SHA-256 скопирован в буфер обмена", "SHA-256 copied to clipboard")
                                .into(),
                        };
                    }
                    if matches!(e.sha256, Some(Sha256State::Computing)) {
                        return DownloadsAction::None;
                    }
                    return DownloadsAction::ComputeSha256(id);
                }
                DownloadsAction::None
            }
            DownloadsHit::TrashFile(id) => {
                if self.confirm == Some(ConfirmOp::TrashFile(id)) {
                    self.confirm = None;
                    DownloadsAction::TrashFile(id)
                } else {
                    self.confirm = Some(ConfirmOp::TrashFile(id));
                    DownloadsAction::None
                }
            }
            DownloadsHit::None | DownloadsHit::Outside | DownloadsHit::Panel => DownloadsAction::None,
        }
    }

    /// Пересчитывает раскладку кадра. Возвращает `true`, если идут анимации или активные загрузки.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        fs: &mut FontSystem,
        scale: f32,
        dt: f32,
        store: &DownloadStore,
        display_scope: HistoryDisplayScope,
        display_limit: u32,
        lang: Lang,
        win: (f32, f32),
    ) -> bool {
        if !self.p.begin_frame(scale, dt, win) {
            return false;
        }
        self.p.set_search_caret(self.focus == DownloadsInputTarget::Search);

        let now = now_unix_secs();
        let filter_configured = display_scope == HistoryDisplayScope::TodayOnly || display_limit > 0;
        let effective_scope = if self.show_all_override {
            HistoryDisplayScope::All
        } else {
            display_scope
        };
        let effective_limit = if self.show_all_override { 0 } else { display_limit };
        let base_visible = store.visible_indices(effective_scope, effective_limit, now);
        let hidden_by_filter = store.entries.len().saturating_sub(base_visible.len());

        // Счётчики разделов (относительно текущего видимого набора)
        let mut counts = [0usize; SECTION_COUNT];
        counts[SEC_ALL] = base_visible.len();
        for &idx in &base_visible {
            let e = &store.entries[idx];
            if e.is_active() {
                counts[SEC_ACTIVE] += 1;
            }
            match e.category() {
                DownloadCategory::Documents => counts[SEC_DOCS] += 1,
                DownloadCategory::Images => counts[SEC_IMAGES] += 1,
                DownloadCategory::Media => counts[SEC_MEDIA] += 1,
                DownloadCategory::Archives | DownloadCategory::Programs => counts[SEC_ARCHIVES_APPS] += 1,
                DownloadCategory::Other => {}
            }
        }

        let summary = store.summary();
        let has_indeterminate = store
            .entries
            .iter()
            .any(|e| e.state == DownloadState::InProgress && e.progress().is_none());
        if has_indeterminate {
            self.indeterminate_phase = (self.indeterminate_phase + dt * 0.9).fract();
            self.p.busy = true;
        }

        let titles = section_titles(lang);
        let hint = MenuKind::Downloads.close_hint(lang);
        let cfg = ChromeCfg {
            current: MenuKind::Downloads,
            lang,
            title: MenuKind::Downloads.title(lang),
            search_placeholder: lang.pick("Поиск загрузок…", "Search downloads…"),
            search_results_title: i18n::search_results_title(lang),
            sections: &titles,
            badges: Some(&counts),
            hint: &hint,
            outside: DownloadsHit::Outside,
            panel: DownloadsHit::Panel,
            search_box: DownloadsHit::SearchBox,
            clear_search: DownloadsHit::ClearSearch,
            section_hit: DownloadsHit::Section,
            switch_hit: DownloadsHit::SwitchMenu,
        };

        // Заранее измеряем кнопки шапки справа, чтобы заголовок не пересекался с ними
        let add_txt = lang.pick("По ссылке", "From URL");
        let add_lab = self.p.label(fs, add_txt, 12.0, false);
        let add_w = (self.p.text_w(add_lab) + 32.0).max(86.0);
        let folder_w = 32.0;
        let has_finished = store.finished_count() > 0;
        let confirming_clear = self.confirm == Some(ConfirmOp::ClearFinished);
        let clear_txt = if confirming_clear {
            lang.pick("Точно?", "Sure?")
        } else {
            lang.pick("Очистить", "Clear")
        };
        let clear_lab = self.p.label(fs, clear_txt, 12.0, confirming_clear);
        let clear_w = if has_finished {
            (self.p.text_w(clear_lab) + 20.0).max(66.0)
        } else {
            0.0
        };

        let mw = (win.0 - 48.0).clamp(320.0, 820.0);
        let mx = (win.0 - mw) * 0.5;
        let right_edge = mx + mw - 26.0;
        let mut header_btns_w = add_w + 6.0 + folder_w;
        if has_finished {
            header_btns_w += 6.0 + clear_w;
        }
        let head_right_limit = Some(right_edge - header_btns_w - 10.0);

        let (mut l, g) = self.p.draw_chrome(fs, dt, &cfg, head_right_limit);
        let fa = |c: Rgba| with_alpha(c, g.fade);

        // ── Кнопки шапки (справа налево: Очистить, Папка, + По ссылке) ──
        {
            let bh = 30.0;
            let by = g.my + 34.0 - bh * 0.5 + g.dy;
            let mid = by + bh * 0.5;
            let mut rx = g.right;

            if has_finished {
                let bx = rx - clear_w;
                let br: R = [bx, by, clear_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, rx, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(70, 0, 0), DownloadsHit::ClearFinished, dt);
                let (bg, brd, tc) = if confirming_clear {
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
                l.text(clear_lab, ba, (bx + clear_w * 0.5, mid), 0.5, bplace, fa(tc));
                l.hit(br, DownloadsHit::ClearFinished);
                rx = bx - 6.0;
            }

            // Кнопка «Открыть папку загрузок»
            {
                let bx = rx - folder_w;
                let br: R = [bx, by, folder_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, rx, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(70, 1, 0), DownloadsHit::OpenDownloadsDir, dt);
                l.quad(
                    Q::new(bplace, fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv)), 8.0)
                        .border(1.0, fa(CARD_BORDER)),
                );
                let ic = self.p.label_of(fs, ICON_FOLDER, 13.0, Font::Icon);
                l.text(ic, ba, (bx + folder_w * 0.5, mid), 0.5, bplace, fa(mix(theme::TEXT_DIM, theme::TEXT, hv)));
                l.hit(br, DownloadsHit::OpenDownloadsDir);
                rx = bx - 6.0;
            }

            // Кнопка «+ По ссылке»
            {
                let bx = rx - add_w;
                let br: R = [bx, by, add_w, bh];
                let ba = l.pin(g.rg, TL, br[0], br[1]);
                let b_br = l.pin(g.rg, ba, rx, br[1] + bh);
                let bplace = Place::new(br, ba).far(b_br, b_br);
                let hv = self.p.hover_anim(anim_id(70, 2, 0), DownloadsHit::ToggleAddUrl, dt);
                let (bg, brd, tc) = if self.add_url_open {
                    (
                        mix(with_alpha(theme::ACCENT_DIM, 0.55), with_alpha(theme::ACCENT_DIM, 0.80), hv),
                        with_alpha(theme::ACCENT, 0.65),
                        theme::TEXT,
                    )
                } else {
                    (
                        mix(theme::FIELD_BG, theme::TAB_HOVER, hv),
                        mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.45), hv),
                        mix(theme::TEXT_DIM, theme::TEXT, 0.4 + 0.6 * hv),
                    )
                };
                l.quad(Q::new(bplace, fa(bg), 8.0).border(1.0, fa(brd)));
                let ic = self.p.label_of(fs, ICON_ADD, 11.0, Font::Icon);
                l.text(ic, ba, (bx + 11.0, mid), 0.0, bplace, fa(mix(theme::ACCENT, theme::TEXT, hv * 0.3)));
                l.text(add_lab, ba, (bx + 25.0, mid), 0.0, bplace, fa(tc));
                l.hit(br, DownloadsHit::ToggleAddUrl);
            }
        }

        let mut list_top = g.my + 58.0;

        // ── Панель «Скачать по прямой ссылке» ──
        if self.add_url_open {
            let ph = 36.0;
            let py = list_top + g.dy;
            let close_w = 28.0;
            let dl_txt = lang.pick("Скачать", "Download");
            let dl_lab = self.p.label(fs, dl_txt, 12.0, true);
            let dl_w = (self.p.text_w(dl_lab) + 22.0).max(78.0);
            let inp_w = (g.cw - dl_w - close_w - 12.0).max(120.0);

            let ir: R = [g.cx, py, inp_w, ph];
            let ia = l.pin(g.ca, TL, ir[0], ir[1]);
            let ibr = l.pin(g.rg, ia, ir[0] + ir[2], ir[1] + ph);
            let iplace = Place::new(ir, ia).far(ibr, ibr);
            let focused = self.focus == DownloadsInputTarget::AddUrl;
            let hv = self.p.hover_anim(anim_id(71, 0, 0), DownloadsHit::UrlInput, dt);
            let brd = if focused {
                theme::ACCENT
            } else {
                mix(CARD_BORDER, with_alpha(theme::ACCENT, 0.5), hv)
            };
            l.quad(
                Q::new(iplace, fa(if focused { theme::FIELD_BG_FOCUS } else { theme::FIELD_BG }), 8.0)
                    .border(1.0, fa(brd)),
            );
            let mid = py + ph * 0.5;
            let lic = self.p.label_of(fs, ICON_LINK, 12.5, Font::Icon);
            l.text(lic, ia, (ir[0] + 10.0, mid), 0.0, iplace, fa(theme::TEXT_FAINT));

            let tx = ir[0] + 30.0;
            let tw = (ir[2] - 38.0).max(30.0);
            let tclip = Place::new([tx, py, tw, ph], ia).far(ibr, ibr);
            if self.url_input.is_empty() {
                let ph_lab = self.p.label(
                    fs,
                    lang.pick("Вставьте прямую ссылку (https://…)", "Paste direct download URL (https://…)"),
                    12.0,
                    false,
                );
                l.text(ph_lab, ia, (tx, mid), 0.0, tclip, fa(theme::TEXT_FAINT));
                if focused {
                    l.quad(Q::new(
                        Place::new([tx + 1.0, mid - 8.0, 1.5, 16.0], ia),
                        fa(with_alpha(theme::ACCENT, 0.85)),
                        0.75,
                    ));
                }
            } else {
                let txt = self.url_input.clone();
                let ul = self.p.label(fs, &txt, 12.0, false);
                let uw = self.p.text_w(ul);
                if uw <= tw - 4.0 {
                    l.text(ul, ia, (tx, mid), 0.0, tclip, fa(theme::TEXT));
                    if focused {
                        l.quad(Q::new(
                            Place::new([tx + uw + 1.0, mid - 8.0, 1.5, 16.0], ia),
                            fa(with_alpha(theme::ACCENT, 0.85)),
                            0.75,
                        ));
                    }
                } else {
                    let end = tx + tw - 3.0;
                    l.text(ul, ibr, (end, mid), 1.0, tclip, fa(theme::TEXT));
                    if focused {
                        l.quad(Q::new(
                            Place::new([end + 1.0, mid - 8.0, 1.5, 16.0], ibr),
                            fa(with_alpha(theme::ACCENT, 0.85)),
                            0.75,
                        ));
                    }
                }
            }
            l.hit(ir, DownloadsHit::UrlInput);

            // Кнопка «Скачать»
            let dr: R = [ir[0] + ir[2] + 6.0, py, dl_w, ph];
            let da = l.pin(g.rg, TL, dr[0], dr[1]);
            let dbr = l.pin(g.rg, da, dr[0] + dr[2], dr[1] + ph);
            let dplace = Place::new(dr, da).far(dbr, dbr);
            let dhv = self.p.hover_anim(anim_id(71, 1, 0), DownloadsHit::UrlStart, dt);
            l.quad(
                Q::new(
                    dplace,
                    fa(mix(with_alpha(theme::ACCENT, 0.85), theme::ACCENT, dhv)),
                    8.0,
                ),
            );
            l.text(dl_lab, da, (dr[0] + dl_w * 0.5, mid), 0.5, dplace, fa([1.0; 4]));
            l.hit(dr, DownloadsHit::UrlStart);

            // Крестик закрытия панели URL
            let cr: R = [g.right - close_w, py + 4.0, close_w, 28.0];
            let ca = l.pin(g.rg, TL, cr[0], cr[1]);
            let chv = self.p.hover_anim(anim_id(71, 2, 0), DownloadsHit::UrlClose, dt);
            if chv > 0.001 {
                l.quad(Q::new(Place::new(cr, ca), fa(with_alpha(theme::HOVER, chv * 1.5)), 7.0));
            }
            let x = self.p.label_of(fs, ICON_CLEAR, 9.5, Font::Icon);
            l.text(x, ca, (cr[0] + close_w * 0.5, mid), 0.5, Place::new(cr, ca), fa(mix(theme::TEXT_DIM, theme::TEXT, chv)));
            l.hit(cr, DownloadsHit::UrlClose);

            list_top += ph + 8.0;
        }

        // ── Плашка уведомления (ошибка/подтверждение) ──
        if let Some((msg, is_err)) = &store.notice {
            let nh = 34.0;
            let ny = list_top + g.dy;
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
            let hv = self.p.hover_anim(anim_id(72, 0, 0), DownloadsHit::CloseNotice, dt);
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
            l.hit(cr, DownloadsHit::CloseNotice);
            list_top += nh + 8.0;
        }

        // ── Сводная полоса: активные загрузки ИЛИ фильтр истории ИЛИ отсутствующие файлы ──
        let missing_count = store.missing_files_count();
        let show_active_bar = summary.active_count > 0;
        let show_filter_bar = !show_active_bar && !self.p.searching() && filter_configured;
        let show_missing_bar = !show_active_bar && !show_filter_bar && !self.p.searching() && missing_count > 0;

        if show_active_bar {
            let bh = 34.0;
            let by = list_top + g.dy;
            let br: R = [g.cx, by, g.cw, bh];
            let ba = l.pin(g.ca, TL, br[0], br[1]);
            let bbr = l.pin(g.rg, ba, g.right, br[1] + bh);
            let bplace = Place::new(br, ba).far(bbr, bbr);
            l.quad(
                Q::new(bplace, fa(with_alpha(theme::ACCENT_DIM, 0.28)), 8.0)
                    .border(1.0, fa(with_alpha(theme::ACCENT, 0.34))),
            );
            let mid = by + bh * 0.5;
            let mut rx = g.right - 6.0;

            if summary.paused_count > 0 {
                let txt = lang.pick("Продолжить все", "Resume all");
                let lab = self.p.label(fs, txt, 11.5, false);
                let bw = self.p.text_w(lab) + 18.0;
                let r: R = [rx - bw, by + 5.0, bw, 24.0];
                let a = l.pin(g.rg, ba, r[0], r[1]);
                let hv = self.p.hover_anim(anim_id(73, 1, 0), DownloadsHit::ResumeAll, dt);
                l.quad(
                    Q::new(Place::new(r, a), fa(mix(with_alpha(GOOD_GREEN, 0.16), with_alpha(GOOD_GREEN, 0.30), hv)), 6.0)
                        .border(1.0, fa(with_alpha(GOOD_GREEN, 0.45))),
                );
                l.text(lab, a, (r[0] + bw * 0.5, mid), 0.5, Place::new(r, a), fa(theme::TEXT));
                l.hit(r, DownloadsHit::ResumeAll);
                rx -= bw + 6.0;
            }
            if summary.in_progress_count > 0 {
                let txt = lang.pick("Пауза всем", "Pause all");
                let lab = self.p.label(fs, txt, 11.5, false);
                let bw = self.p.text_w(lab) + 18.0;
                let r: R = [rx - bw, by + 5.0, bw, 24.0];
                let a = l.pin(g.rg, ba, r[0], r[1]);
                let hv = self.p.hover_anim(anim_id(73, 2, 0), DownloadsHit::PauseAll, dt);
                l.quad(
                    Q::new(Place::new(r, a), fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv)), 6.0)
                        .border(1.0, fa(CARD_BORDER)),
                );
                l.text(lab, a, (r[0] + bw * 0.5, mid), 0.5, Place::new(r, a), fa(theme::TEXT));
                l.hit(r, DownloadsHit::PauseAll);
                rx -= bw + 6.0;
            }

            let spd = format_speed(summary.total_speed_bps, lang);
            let pct_part = summary.progress.map(|p| format!("{}%", (p * 100.0).round() as u32));
            let label_str = match (pct_part, spd.is_empty()) {
                (Some(pct), false) => match lang {
                    Lang::Ru => format!("Активных: {} · {pct} · {spd}", summary.active_count),
                    Lang::En => format!("Active: {} · {pct} · {spd}", summary.active_count),
                },
                (Some(pct), true) => match lang {
                    Lang::Ru => format!("Активных: {} · {pct}", summary.active_count),
                    Lang::En => format!("Active: {} · {pct}", summary.active_count),
                },
                (None, false) => match lang {
                    Lang::Ru => format!("Активных: {} · {spd}", summary.active_count),
                    Lang::En => format!("Active: {} · {spd}", summary.active_count),
                },
                (None, true) => match lang {
                    Lang::Ru => format!("Активных загрузок: {}", summary.active_count),
                    Lang::En => format!("Active downloads: {}", summary.active_count),
                },
            };
            let sl = self.p.label(fs, &label_str, 12.0, false);
            let tw = (rx - 8.0 - (g.cx + 12.0)).max(40.0);
            l.text(sl, ba, (g.cx + 12.0, mid), 0.0, Place::new([g.cx + 12.0, by, tw, bh], ba), fa(theme::TEXT));
            list_top += bh + 8.0;
        } else if show_filter_bar {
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
            let chv = self.p.hover_anim(anim_id(73, 3, 0), DownloadsHit::OpenDownloadSettings, dt);
            l.quad(
                Q::new(Place::new(cr, ca), fa(mix(theme::FIELD_BG, theme::TAB_HOVER, chv)), 6.0)
                    .border(1.0, fa(CARD_BORDER)),
            );
            l.text(cfg_lab, ca, (cr[0] + cfg_w * 0.5, mid), 0.5, Place::new(cr, ca), fa(theme::TEXT_DIM));
            l.hit(cr, DownloadsHit::OpenDownloadSettings);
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
                let thv = self.p.hover_anim(anim_id(73, 4, 0), DownloadsHit::ToggleShowAll, dt);
                l.quad(
                    Q::new(
                        Place::new(tr, ta),
                        fa(mix(with_alpha(theme::ACCENT_DIM, 0.35), with_alpha(theme::ACCENT_DIM, 0.65), thv)),
                        6.0,
                    )
                    .border(1.0, fa(with_alpha(theme::ACCENT, 0.40))),
                );
                l.text(tog_lab, ta, (tr[0] + tog_w * 0.5, mid), 0.5, Place::new(tr, ta), fa(theme::TEXT));
                l.hit(tr, DownloadsHit::ToggleShowAll);
                rx -= tog_w + 6.0;
            }

            let desc = format_filter_summary(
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
        } else if show_missing_bar {
            let bh = 32.0;
            let by = list_top + g.dy;
            let br: R = [g.cx, by, g.cw, bh];
            let ba = l.pin(g.ca, TL, br[0], br[1]);
            let bbr = l.pin(g.rg, ba, g.right, br[1] + bh);
            let bplace = Place::new(br, ba).far(bbr, bbr);
            l.quad(Q::new(bplace, fa(CARD_BG), 8.0).border(1.0, fa(CARD_BORDER)));
            let mid = by + bh * 0.5;
            let btn_txt = lang.pick("Убрать отсутствующие", "Remove missing");
            let btn_lab = self.p.label(fs, btn_txt, 11.5, false);
            let bw = self.p.text_w(btn_lab) + 18.0;
            let r: R = [g.right - bw - 5.0, by + 4.0, bw, 24.0];
            let a = l.pin(g.rg, ba, r[0], r[1]);
            let hv = self.p.hover_anim(anim_id(73, 5, 0), DownloadsHit::RemoveMissing, dt);
            l.quad(
                Q::new(Place::new(r, a), fa(mix(theme::FIELD_BG, theme::TAB_HOVER, hv)), 6.0)
                    .border(1.0, fa(CARD_BORDER)),
            );
            l.text(btn_lab, a, (r[0] + bw * 0.5, mid), 0.5, Place::new(r, a), fa(theme::TEXT));
            l.hit(r, DownloadsHit::RemoveMissing);

            let info = match lang {
                Lang::Ru => format!("Удалённых с диска файлов в списке: {missing_count}"),
                Lang::En => format!("Missing files in list: {missing_count}"),
            };
            let il = self.p.label(fs, &info, 11.5, false);
            let tw = (r[0] - 8.0 - (g.cx + 12.0)).max(40.0);
            l.text(il, ba, (g.cx + 12.0, mid), 0.0, Place::new([g.cx + 12.0, by, tw, bh], ba), fa(theme::TEXT_DIM));
            list_top += bh + 8.0;
        }

        // ── Выбор индексов для текущего раздела или поиска ──
        let indices: Vec<usize> = if self.p.searching() {
            store.search_indices(self.p.query(), lang)
        } else {
            base_visible
                .into_iter()
                .filter(|&idx| {
                    let e = &store.entries[idx];
                    match self.p.section {
                        SEC_ALL => true,
                        SEC_ACTIVE => e.is_active(),
                        SEC_DOCS => e.category() == DownloadCategory::Documents,
                        SEC_IMAGES => e.category() == DownloadCategory::Images,
                        SEC_MEDIA => e.category() == DownloadCategory::Media,
                        SEC_ARCHIVES_APPS => {
                            matches!(e.category(), DownloadCategory::Archives | DownloadCategory::Programs)
                        }
                        _ => true,
                    }
                })
                .collect()
        };

        self.draw_downloads_list(
            fs,
            &mut l,
            &g,
            list_top,
            store,
            &indices,
            hidden_by_filter,
            now,
            lang,
            dt,
        );

        self.p.finish_frame(l)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_downloads_list(
        &mut self,
        fs: &mut FontSystem,
        l: &mut Lay<DownloadsHit>,
        g: &ChromeGeom,
        list_top: f32,
        store: &DownloadStore,
        indices: &[usize],
        hidden_by_filter: usize,
        now: i64,
        lang: Lang,
        dt: f32,
    ) {
        let today = unix_to_local_datetime(now);
        struct DayGroup {
            heading: String,
            items: Vec<(usize, String)>,
            total_bytes: u64,
        }
        let mut day_groups: Vec<DayGroup> = Vec::new();
        let mut last_key: Option<(i32, u32, u32)> = None;
        for &idx in indices {
            let e = &store.entries[idx];
            let dt_local = unix_to_local_datetime(e.timestamp());
            let dk = dt_local.date_key();
            if last_key != Some(dk) {
                last_key = Some(dk);
                day_groups.push(DayGroup {
                    heading: format_day_heading(dt_local, today, lang),
                    items: Vec::new(),
                    total_bytes: 0,
                });
            }
            if let Some(grp) = day_groups.last_mut() {
                if e.state == DownloadState::Completed {
                    grp.total_bytes = grp.total_bytes.saturating_add(e.total_bytes.unwrap_or(e.received_bytes));
                }
                grp.items.push((idx, dt_local.format_hm()));
            }
        }

        let row_height = |e: &DownloadEntry, expanded: Option<u64>| -> f32 {
            let base = if e.is_active() { ROW_ACTIVE_H } else { ROW_BASE_H };
            if expanded == Some(e.id) {
                base + DETAILS_EXTRA_H
            } else {
                base
            }
        };

        let total_h: f32 = if day_groups.is_empty() {
            96.0
        } else {
            let sum: f32 = day_groups
                .iter()
                .map(|dg| {
                    let cards: f32 = dg
                        .items
                        .iter()
                        .map(|&(idx, _)| row_height(&store.entries[idx], self.expanded_id))
                        .sum();
                    GROUP_HEAD_H + cards
                })
                .sum();
            sum + GROUP_GAP * day_groups.len().saturating_sub(1) as f32 + 14.0
        };

        let lg = self.p.setup_list(l, g, list_top, total_h, dt);
        let fa = |c: Rgba| with_alpha(c, g.fade);
        let fill = |p: Place, c: Rgba, radius: f32| Q::new(p, c, radius).vclip(lg.vc);
        let cut = |r: R| vcut(r, lg.top, lg.bottom);
        let mut y = lg.first_y + g.dy - self.p.scroll.value;

        if day_groups.is_empty() {
            let (head, sub): (String, Option<String>) = if self.p.searching() {
                (i18n::no_results(lang, self.p.query().trim()), None)
            } else if self.p.section == SEC_ACTIVE {
                (
                    lang.pick("Нет активных загрузок", "No active downloads").into(),
                    Some(
                        lang.pick(
                            "Скачиваемые сейчас файлы и паузы появятся здесь",
                            "Currently downloading and paused files will appear here",
                        )
                        .into(),
                    ),
                )
            } else if hidden_by_filter > 0 && self.p.section == SEC_ALL {
                (
                    lang.pick("За сегодня загрузок пока нет", "No downloads today yet").into(),
                    Some(match lang {
                        Lang::Ru => format!(
                            "В истории сохранено ещё {} — нажмите «Показать все» выше",
                            format_files_count(hidden_by_filter, lang)
                        ),
                        Lang::En => format!(
                            "{} saved earlier — click \"Show all\" above",
                            format_files_count(hidden_by_filter, lang)
                        ),
                    }),
                )
            } else {
                (
                    lang.pick("Список загрузок пока пуст", "No downloads yet").into(),
                    Some(
                        lang.pick(
                            "Скачанные файлы с сайтов и по кнопке «По ссылке» появятся здесь",
                            "Downloaded files from websites or \"From URL\" will appear here",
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
            let card_h: f32 = dg
                .items
                .iter()
                .map(|&(idx, _)| row_height(&store.entries[idx], self.expanded_id))
                .sum();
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
                let right_meta = if dg.total_bytes > 0 {
                    format!("{} · {}", format_files_count(dg.items.len(), lang), format_bytes(dg.total_bytes, lang))
                } else {
                    format_files_count(dg.items.len(), lang)
                };
                let cl = self.p.label(fs, &right_meta, 11.5, false);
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
            let mut ry = y;
            for (ri, (entry_idx, hm)) in dg.items.iter().enumerate() {
                let entry = &store.entries[*entry_idx];
                let expanded = self.expanded_id == Some(entry.id);
                let head_h = if entry.is_active() { ROW_ACTIVE_H } else { ROW_BASE_H };
                let rh = head_h + if expanded { DETAILS_EXTRA_H } else { 0.0 };

                if ry >= lg.bottom {
                    break;
                }
                if ry + rh <= lg.top {
                    ry += rh;
                    continue;
                }

                let key = entry.anim_key();
                let ra = l.pin(ca, lg.l_top, g.cx, ry);
                let rr = l.pin(cbr, ra, g.right, ry);

                if ri + 1 < n_items {
                    l.quad(fill(
                        Place::new([g.cx + 12.0, ry + rh - 0.5, g.cw - 24.0, 1.0], ra).far_x(rr),
                        fa(DIVIDER),
                        0.0,
                    ));
                }

                let mid = ry + if entry.is_active() { 30.0 } else { head_h * 0.5 };
                let can_open = entry.can_open_file();
                let open_hit = DownloadsHit::OpenFile(entry.id);
                let row_hv = if can_open {
                    self.p.hover_anim(anim_id(74, key, 0), open_hit, dt)
                } else {
                    0.0
                };
                if row_hv > 0.001 {
                    let hr: R = [g.cx + 4.0, ry + 4.0, g.cw - 8.0, head_h - 8.0];
                    let ha = l.pin(ra, ra, hr[0], hr[1]);
                    let hbr = l.pin(rr, ha, hr[0] + hr[2], hr[1] + hr[3]);
                    l.quad(fill(Place::new(hr, ha).far(hbr, hbr), fa(with_alpha(theme::HOVER, row_hv * 1.15)), 7.0));
                }

                // ── Иконка категории файла слева ──
                let cat = entry.category();
                let badge_col = match &entry.state {
                    DownloadState::Failed(_) => ERR_RED,
                    DownloadState::Paused => WARN_AMBER,
                    DownloadState::Cancelled => theme::TEXT_FAINT,
                    DownloadState::Completed if !entry.file_exists => theme::TEXT_FAINT,
                    _ => category_color(cat),
                };
                let bs = 36.0;
                let br: R = [g.cx + 12.0, mid - bs * 0.5, bs, bs];
                let ba = l.pin(ra, ra, br[0], br[1]);
                l.quad(
                    fill(Place::new(br, ba), fa(with_alpha(badge_col, 0.14)), 9.0)
                        .border(1.0, fa(with_alpha(badge_col, 0.28))),
                );
                let cat_ic = self.p.label_of(fs, cat.icon(), 16.0, Font::Icon);
                l.text(cat_ic, ba, (br[0] + bs * 0.5, mid), 0.5, lg.clip, fa(badge_col));

                // ── Кнопки действий справа ──
                let btn_s = 28.0;
                let mut rx = g.right - 10.0;

                if entry.is_active() {
                    // Отмена
                    rx -= btn_s;
                    let cancel_hit = DownloadsHit::Cancel(entry.id);
                    let hv = self.p.hover_anim(anim_id(74, key, 1), cancel_hit, dt);
                    let r: R = [rx, mid - btn_s * 0.5, btn_s, btn_s];
                    let a = l.pin(rr, ra, r[0], r[1]);
                    if hv > 0.001 {
                        l.quad(fill(Place::new(r, a), fa(with_alpha(theme::CLOSE_RED, 0.24 * hv)), 7.0));
                    }
                    let ic = self.p.label_of(fs, ICON_CLEAR, 10.5, Font::Icon);
                    l.text(
                        ic,
                        a,
                        (r[0] + btn_s * 0.5, mid),
                        0.5,
                        lg.clip,
                        fa(mix(theme::TEXT_FAINT, [1.0, 0.58, 0.62, 1.0], hv)),
                    );
                    l.hit(cut(r), cancel_hit);
                    rx -= 4.0;

                    // Пауза или Продолжить
                    if entry.state == DownloadState::InProgress || entry.can_resume {
                        rx -= btn_s;
                        let (hit, icon_gl, accent_c) = if entry.state == DownloadState::InProgress {
                            (DownloadsHit::Pause(entry.id), ICON_PAUSE, theme::TEXT)
                        } else {
                            (DownloadsHit::Resume(entry.id), ICON_RESUME, GOOD_GREEN)
                        };
                        let hv = self.p.hover_anim(anim_id(74, key, 2), hit, dt);
                        let r: R = [rx, mid - btn_s * 0.5, btn_s, btn_s];
                        let a = l.pin(rr, ra, r[0], r[1]);
                        if hv > 0.001 {
                            l.quad(fill(Place::new(r, a), fa(with_alpha(theme::HOVER, hv * 1.5)), 7.0));
                        }
                        let ic = self.p.label_of(fs, icon_gl, 12.0, Font::Icon);
                        l.text(
                            ic,
                            a,
                            (r[0] + btn_s * 0.5, mid),
                            0.5,
                            lg.clip,
                            fa(mix(theme::TEXT_DIM, accent_c, 0.35 + 0.65 * hv)),
                        );
                        l.hit(cut(r), hit);
                        rx -= 4.0;
                    }
                } else {
                    // Удалить запись из списка
                    rx -= btn_s;
                    let rem_hit = DownloadsHit::RemoveEntry(entry.id);
                    let hv = self.p.hover_anim(anim_id(74, key, 1), rem_hit, dt);
                    let r: R = [rx, mid - btn_s * 0.5, btn_s, btn_s];
                    let a = l.pin(rr, ra, r[0], r[1]);
                    if hv > 0.001 {
                        l.quad(fill(Place::new(r, a), fa(with_alpha(theme::CLOSE_RED, 0.22 * hv)), 7.0));
                    }
                    let ic = self.p.label_of(fs, ICON_CLEAR, 10.5, Font::Icon);
                    l.text(
                        ic,
                        a,
                        (r[0] + btn_s * 0.5, mid),
                        0.5,
                        lg.clip,
                        fa(mix(theme::TEXT_FAINT, [1.0, 0.58, 0.62, 1.0], hv)),
                    );
                    l.hit(cut(r), rem_hit);
                    rx -= 4.0;

                    // Подробнее (ⓘ)
                    rx -= btn_s;
                    let det_hit = DownloadsHit::ToggleDetails(entry.id);
                    let hv = self.p.hover_anim(anim_id(74, key, 2), det_hit, dt);
                    let r: R = [rx, mid - btn_s * 0.5, btn_s, btn_s];
                    let a = l.pin(rr, ra, r[0], r[1]);
                    let bg_a = if expanded { 0.45 } else { 0.0 };
                    if hv > 0.001 || expanded {
                        let bg = if expanded {
                            with_alpha(theme::ACCENT_DIM, bg_a + 0.2 * hv)
                        } else {
                            with_alpha(theme::HOVER, hv * 1.5)
                        };
                        l.quad(fill(Place::new(r, a), fa(bg), 7.0));
                    }
                    let ic = self.p.label_of(fs, ICON_INFO, 12.5, Font::Icon);
                    let ic_col = if expanded {
                        theme::ACCENT
                    } else {
                        mix(theme::TEXT_FAINT, theme::TEXT, hv)
                    };
                    l.text(ic, a, (r[0] + btn_s * 0.5, mid), 0.5, lg.clip, fa(ic_col));
                    l.hit(cut(r), det_hit);
                    rx -= 4.0;

                    // Показать в папке ИЛИ Повторить загрузку
                    if entry.state == DownloadState::Completed && entry.file_exists {
                        rx -= btn_s;
                        let sh_hit = DownloadsHit::ShowInFolder(entry.id);
                        let hv = self.p.hover_anim(anim_id(74, key, 3), sh_hit, dt);
                        let r: R = [rx, mid - btn_s * 0.5, btn_s, btn_s];
                        let a = l.pin(rr, ra, r[0], r[1]);
                        if hv > 0.001 {
                            l.quad(fill(Place::new(r, a), fa(with_alpha(theme::HOVER, hv * 1.5)), 7.0));
                        }
                        let ic = self.p.label_of(fs, ICON_FOLDER, 12.5, Font::Icon);
                        l.text(
                            ic,
                            a,
                            (r[0] + btn_s * 0.5, mid),
                            0.5,
                            lg.clip,
                            fa(mix(theme::TEXT_FAINT, theme::TEXT, hv)),
                        );
                        l.hit(cut(r), sh_hit);
                        rx -= 4.0;
                    } else if entry.can_retry() {
                        rx -= btn_s;
                        let rt_hit = DownloadsHit::Retry(entry.id);
                        let hv = self.p.hover_anim(anim_id(74, key, 3), rt_hit, dt);
                        let r: R = [rx, mid - btn_s * 0.5, btn_s, btn_s];
                        let a = l.pin(rr, ra, r[0], r[1]);
                        if hv > 0.001 {
                            l.quad(fill(Place::new(r, a), fa(with_alpha(theme::ACCENT_DIM, 0.55 * hv)), 7.0));
                        }
                        let ic = self.p.label_of(fs, ICON_RETRY, 12.0, Font::Icon);
                        l.text(
                            ic,
                            a,
                            (r[0] + btn_s * 0.5, mid),
                            0.5,
                            lg.clip,
                            fa(mix(theme::TEXT_DIM, theme::ACCENT, hv)),
                        );
                        l.hit(cut(r), rt_hit);
                        rx -= 4.0;
                    }
                }

                // Клик по основной области завершённого файла открывает его
                if can_open {
                    let open_r: R = [g.cx + 4.0, ry + 2.0, (rx - 4.0 - (g.cx + 4.0)).max(40.0), head_h - 4.0];
                    l.hit(cut(open_r), open_hit);
                }

                // ── Тексты строки: имя файла и подстрока статуса ──
                let text_x = g.cx + 58.0;
                let text_w = (rx - 6.0 - text_x).max(60.0);
                let tclip = lg.text_clip(l, text_x, text_w, ra, None);

                let name_color = match &entry.state {
                    DownloadState::Completed if !entry.file_exists => theme::TEXT_DIM,
                    DownloadState::Cancelled => theme::TEXT_DIM,
                    _ => mix(theme::TEXT, [1.0; 4], row_hv * 0.25),
                };
                let name_str = truncate_str(&entry.file_name, 96);
                let name_l = self.p.label(fs, &name_str, 13.0, entry.is_active());
                l.text(name_l, ra, (text_x, mid - 9.5), 0.0, tclip, fa(name_color));

                let (sub_str, sub_col) = format_entry_subtitle(entry, hm, lang);
                let sub_str = truncate_str(&sub_str, 120);
                let sub_l = self.p.label(fs, &sub_str, 11.5, false);
                l.text(sub_l, ra, (text_x, mid + 10.5), 0.0, tclip, fa(sub_col));

                // ── Полоса прогресса для активных загрузок ──
                if entry.is_active() {
                    let bar_y = ry + head_h - 11.0;
                    let bar_w = (g.right - 14.0 - text_x).max(60.0);
                    let bar_h = 4.0;
                    let bar_r: R = [text_x, bar_y, bar_w, bar_h];
                    let bar_a = l.pin(ra, ra, bar_r[0], bar_r[1]);
                    let bar_br = l.pin(rr, bar_a, bar_r[0] + bar_r[2], bar_r[1] + bar_h);
                    l.quad(fill(Place::new(bar_r, bar_a).far(bar_br, bar_br), fa([1.0, 1.0, 1.0, 0.09]), 2.0));

                    let fill_col = if entry.state == DownloadState::Paused {
                        WARN_AMBER
                    } else {
                        theme::ACCENT
                    };
                    if let Some(p) = entry.progress() {
                        let fw = (bar_w * p).max(if p > 0.0 { 6.0 } else { 0.0 });
                        if fw > 0.5 {
                            l.quad(fill(Place::new([text_x, bar_y, fw, bar_h], bar_a), fa(fill_col), 2.0));
                        }
                    } else {
                        // Неопределённый прогресс — плавно бегущий сегмент
                        let seg_w = (bar_w * 0.28).max(28.0);
                        let span = (bar_w - seg_w).max(0.0);
                        let sx = text_x + span * (0.5 - 0.5 * (self.indeterminate_phase * std::f32::consts::TAU).cos());
                        let sa = l.pin(bar_a, bar_a, sx, bar_y);
                        l.quad(fill(Place::new([sx, bar_y, seg_w, bar_h], sa), fa(fill_col), 2.0));
                    }
                }

                // ── Раскрытая панель «Подробнее» (путь, URL, SHA-256, Корзина) ──
                if expanded {
                    let dy0 = ry + head_h + 2.0;
                    let dh = DETAILS_EXTRA_H - 10.0;
                    let dr: R = [g.cx + 12.0, dy0, g.cw - 24.0, dh];
                    let da = l.pin(ra, ra, dr[0], dr[1]);
                    let dbr = l.pin(rr, da, dr[0] + dr[2], dr[1] + dr[3]);
                    l.quad(
                        fill(Place::new(dr, da).far(dbr, dbr), fa([0.0, 0.0, 0.0, 0.18]), 8.0)
                            .border(1.0, fa([1.0, 1.0, 1.0, 0.05])),
                    );

                    let ix = dr[0] + 10.0;
                    let iw = (dr[2] - 20.0).max(60.0);
                    let dclip = lg.text_clip(l, ix, iw, da, Some(dbr));

                    // Строка 1: путь
                    let path_txt = format!(
                        "{}: {}",
                        lang.pick("Путь", "Path"),
                        compact_path(&entry.file_path.to_string_lossy(), 74)
                    );
                    let pl = self.p.label(fs, &path_txt, 11.0, false);
                    l.text(pl, da, (ix, dy0 + 14.0), 0.0, dclip, fa(theme::TEXT_DIM));

                    // Строка 2: ссылка или SHA-256
                    let line2 = match &entry.sha256 {
                        Some(Sha256State::Computing) => {
                            lang.pick("SHA-256: вычисление…", "SHA-256: computing…").to_string()
                        }
                        Some(Sha256State::Ready(h)) => format!("SHA-256: {h}"),
                        Some(Sha256State::Error(e)) => format!("SHA-256: {e}"),
                        None => format!(
                            "{}: {}",
                            lang.pick("Ссылка", "URL"),
                            truncate_str(&entry.url, 76)
                        ),
                    };
                    let l2_col = match &entry.sha256 {
                        Some(Sha256State::Ready(_)) => GOOD_GREEN,
                        Some(Sha256State::Error(_)) => ERR_RED,
                        _ => theme::TEXT_FAINT,
                    };
                    let l2 = self.p.label(fs, &line2, 11.0, false);
                    l.text(l2, da, (ix, dy0 + 34.0), 0.0, dclip, fa(l2_col));

                    // Ряд кнопок действий внутри «Подробнее»
                    let mut bx = ix;
                    let by = dy0 + 54.0;
                    let bh = 26.0;
                    let bmid = by + bh * 0.5;
                    let max_x = dr[0] + dr[2] - 10.0;

                    let mut draw_chip = |ui: &mut Self,
                                         fs: &mut FontSystem,
                                         l: &mut Lay<DownloadsHit>,
                                         icon: &'static str,
                                         text: &'static str,
                                         hit: DownloadsHit,
                                         slot: u64,
                                         danger: bool| {
                        let lab = ui.p.label(fs, text, 11.0, danger);
                        let w = ui.p.text_w(lab) + 28.0;
                        if bx + w > max_x {
                            return;
                        }
                        let r: R = [bx, by, w, bh];
                        let a = l.pin(da, da, r[0], r[1]);
                        let hv = ui.p.hover_anim(anim_id(75, key, slot), hit, dt);
                        let (bg, brd, tc) = if danger {
                            (
                                mix(with_alpha(theme::CLOSE_RED, 0.22), with_alpha(theme::CLOSE_RED, 0.38), hv),
                                with_alpha(theme::CLOSE_RED, 0.55),
                                [1.0, 0.85, 0.87, 1.0],
                            )
                        } else {
                            (
                                mix(theme::FIELD_BG, theme::TAB_HOVER, hv),
                                CARD_BORDER,
                                mix(theme::TEXT_DIM, theme::TEXT, 0.35 + 0.65 * hv),
                            )
                        };
                        l.quad(fill(Place::new(r, a), fa(bg), 6.0).border(1.0, fa(brd)));
                        let ic = ui.p.label_of(fs, icon, 11.0, Font::Icon);
                        l.text(ic, a, (bx + 9.0, bmid), 0.0, lg.clip, fa(tc));
                        l.text(lab, a, (bx + 23.0, bmid), 0.0, lg.clip, fa(tc));
                        l.hit(cut(r), hit);
                        bx += w + 6.0;
                    };

                    if !entry.url.is_empty() {
                        draw_chip(
                            self,
                            fs,
                            l,
                            ICON_COPY,
                            lang.pick("Ссылка", "Copy URL"),
                            DownloadsHit::CopyUrl(entry.id),
                            1,
                            false,
                        );
                    }
                    draw_chip(
                        self,
                        fs,
                        l,
                        ICON_FOLDER,
                        lang.pick("Путь", "Copy path"),
                        DownloadsHit::CopyPath(entry.id),
                        2,
                        false,
                    );
                    if !entry.source_url.is_empty() || entry.url.starts_with("http") {
                        draw_chip(
                            self,
                            fs,
                            l,
                            ICON_OPEN_EXT,
                            lang.pick("Сайт", "Source"),
                            DownloadsHit::OpenSourcePage(entry.id),
                            3,
                            false,
                        );
                    }
                    if entry.can_open_file() {
                        let sha_txt = match &entry.sha256 {
                            Some(Sha256State::Ready(_)) => lang.pick("Коп. SHA-256", "Copy SHA-256"),
                            Some(Sha256State::Computing) => lang.pick("SHA-256…", "SHA-256…"),
                            _ => "SHA-256",
                        };
                        draw_chip(
                            self,
                            fs,
                            l,
                            ICON_HASH,
                            sha_txt,
                            DownloadsHit::ComputeOrCopySha256(entry.id),
                            4,
                            false,
                        );
                        let confirming_trash = self.confirm == Some(ConfirmOp::TrashFile(entry.id));
                        let trash_txt = if confirming_trash {
                            lang.pick("Точно в корзину?", "Confirm trash?")
                        } else {
                            lang.pick("В корзину", "Trash file")
                        };
                        draw_chip(
                            self,
                            fs,
                            l,
                            ICON_TRASH,
                            trash_txt,
                            DownloadsHit::TrashFile(entry.id),
                            5,
                            confirming_trash,
                        );
                    }
                }

                ry += rh;
            }
            y += card_h;
        }

        self.p.draw_scrollbar(l, g, &lg);
    }

    pub fn build<'a>(&'a self, bg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) -> [u32; 4] {
        self.p.build(bg, texts)
    }
}

fn format_entry_subtitle(entry: &DownloadEntry, hm: &str, lang: Lang) -> (String, Rgba) {
    let dom = entry.domain();
    match &entry.state {
        DownloadState::InProgress => {
            let mut parts: Vec<String> = Vec::with_capacity(4);
            let rec = format_bytes(entry.received_bytes, lang);
            if let Some(tot) = entry.total_bytes
                && tot > 0
            {
                let pct = ((entry.received_bytes as f64 / tot as f64) * 100.0).clamp(0.0, 100.0).round() as u32;
                parts.push(match lang {
                    Lang::Ru => format!("{rec} из {} ({pct}%)", format_bytes(tot, lang)),
                    Lang::En => format!("{rec} of {} ({pct}%)", format_bytes(tot, lang)),
                });
            } else {
                parts.push(rec);
            }
            let spd = format_speed(entry.speed_bps, lang);
            if !spd.is_empty() {
                parts.push(spd);
            }
            if let Some(eta) = entry.eta_secs {
                parts.push(format_eta(eta, lang));
            }
            if !dom.is_empty() {
                parts.push(dom);
            }
            (parts.join(" · "), theme::TEXT_DIM)
        }
        DownloadState::Paused => {
            let rec = format_bytes(entry.received_bytes, lang);
            let size_part = if let Some(tot) = entry.total_bytes
                && tot > 0
            {
                match lang {
                    Lang::Ru => format!("{rec} из {}", format_bytes(tot, lang)),
                    Lang::En => format!("{rec} of {}", format_bytes(tot, lang)),
                }
            } else {
                rec
            };
            let s = match lang {
                Lang::Ru => format!("На паузе · {size_part}"),
                Lang::En => format!("Paused · {size_part}"),
            };
            (s, WARN_AMBER)
        }
        DownloadState::Completed => {
            let mut parts: Vec<String> = Vec::with_capacity(3);
            if !entry.file_exists {
                parts.push(lang.pick("Файл не найден", "File missing").into());
            } else {
                let sz = entry.total_bytes.unwrap_or(entry.received_bytes);
                if sz > 0 {
                    parts.push(format_bytes(sz, lang));
                }
            }
            if !dom.is_empty() {
                parts.push(dom);
            }
            parts.push(hm.to_string());
            let col = if entry.file_exists { theme::TEXT_DIM } else { theme::TEXT_FAINT };
            (parts.join(" · "), col)
        }
        DownloadState::Cancelled => {
            let mut parts = vec![lang.pick("Отменено", "Cancelled").to_string()];
            if !dom.is_empty() {
                parts.push(dom);
            }
            parts.push(hm.to_string());
            (parts.join(" · "), theme::TEXT_FAINT)
        }
        DownloadState::Failed(err) => {
            let mut parts = vec![err.clone()];
            if !dom.is_empty() {
                parts.push(dom);
            }
            parts.push(hm.to_string());
            (parts.join(" · "), ERR_RED)
        }
    }
}

fn format_filter_summary(
    scope: HistoryDisplayScope,
    limit: u32,
    overridden: bool,
    hidden: usize,
    total: usize,
    lang: Lang,
) -> String {
    if overridden {
        return match lang {
            Lang::Ru => format!("Показаны все загрузки ({total})"),
            Lang::En => format!("Showing all downloads ({total})"),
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

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::downloads::{DownloadBackend, DownloadEntry};
    use crate::gfx;

    fn sample_store() -> DownloadStore {
        let mut store = DownloadStore::empty();
        let now = now_unix_secs();
        store.insert_entry(DownloadEntry {
            id: 0,
            url: "https://github.com/org/repo/releases/app.exe".into(),
            source_url: "https://github.com/org/repo".into(),
            file_path: PathBuf::from(r"C:\Downloads\app.exe"),
            file_name: "app.exe".into(),
            mime_type: "application/octet-stream".into(),
            total_bytes: Some(50_000_000),
            received_bytes: 20_000_000,
            started_at: now - 10,
            finished_at: None,
            state: DownloadState::InProgress,
            can_resume: true,
            backend: DownloadBackend::WebView,
            speed_bps: 3_500_000.0,
            eta_secs: Some(9),
            file_exists: false,
            sha256: None,
            last_sample_at: None,
            last_sample_bytes: 0,
        });
        store.insert_entry(DownloadEntry {
            id: 0,
            url: "https://example.com/guide.pdf".into(),
            source_url: "https://example.com".into(),
            file_path: PathBuf::from(r"C:\Downloads\guide.pdf"),
            file_name: "guide.pdf".into(),
            mime_type: "application/pdf".into(),
            total_bytes: Some(2_400_000),
            received_bytes: 2_400_000,
            started_at: now - 120,
            finished_at: Some(now - 100),
            state: DownloadState::Completed,
            can_resume: false,
            backend: DownloadBackend::Historical,
            speed_bps: 0.0,
            eta_secs: None,
            file_exists: true,
            sha256: None,
            last_sample_at: None,
            last_sample_bytes: 0,
        });
        store
    }

    #[test]
    fn downloads_ui_renders_all_sections_menu_switcher_and_details_cleanly() {
        let mut fs = gfx::make_font_system();
        let store = sample_store();
        let win = (1280.0, 800.0);

        for lang in Lang::ALL {
            let mut ui = DownloadsUi::new();
            ui.open(Duration::from_secs(60), Some(1.0));

            for sec in 0..SECTION_COUNT {
                ui.select_section(sec);
                ui.update(&mut fs, 1.0, 0.016, &store, HistoryDisplayScope::All, 0, lang, win);
                let mut bg = Vec::new();
                let mut texts = Vec::new();
                let bounds = ui.build(&mut bg, &mut texts);
                assert!(bounds[2] > 0 && bounds[3] > 0);
                for t in &texts {
                    assert!(
                        t.x + t.label.width() <= t.clip[2] + 1.5,
                        "text clipped in downloads section {sec} ({lang:?}): {:?} right={:.1} > clip={:.1}",
                        t.label.text(),
                        t.x + t.label.width(),
                        t.clip[2]
                    );
                }
            }

            // Боковой переключатель меню содержит все остальные окна кроме Downloads
            ui.select_section(SEC_ALL);
            ui.update(&mut fs, 1.0, 0.016, &store, HistoryDisplayScope::All, 0, lang, win);
            let mut switched = Vec::new();
            for y in (450..660).step_by(4) {
                if let DownloadsHit::SwitchMenu(k) = ui.hit((300.0, y as f32))
                    && !switched.contains(&k)
                {
                    switched.push(k);
                }
            }
            let expected: Vec<MenuKind> = MenuKind::ALL.into_iter().filter(|&k| k != MenuKind::Downloads).collect();
            assert_eq!(switched, expected, "menu switcher mismatch in DownloadsUi ({lang:?})");

            // Раскрываем панель «По ссылке» и карточку «Подробнее» (с фильтром «Только сегодняшние · посл. 10»)
            let completed_id = store.entries[0].id;
            ui.add_url_open = true;
            ui.expanded_id = Some(completed_id);
            ui.update(&mut fs, 1.0, 0.016, &store, HistoryDisplayScope::TodayOnly, 10, lang, win);
            let mut bg = Vec::new();
            let mut texts = Vec::new();
            let bounds = ui.build(&mut bg, &mut texts);
            assert!(bounds[2] > 0 && bounds[3] > 0);
            for t in &texts {
                assert!(
                    t.x + t.label.width() <= t.clip[2] + 1.5,
                    "text clipped in expanded downloads ({lang:?}): {:?} right={:.1} > clip={:.1}",
                    t.label.text(),
                    t.x + t.label.width(),
                    t.clip[2]
                );
            }
        }
    }

    #[test]
    fn add_url_submit_validates_and_emits_action() {
        let mut ui = DownloadsUi::new();
        ui.add_url_open = true;
        ui.focus = DownloadsInputTarget::AddUrl;
        ui.type_text("not a url");
        let store = DownloadStore::empty();
        assert!(matches!(ui.handle_enter(&store, Lang::Ru), DownloadsAction::SetError(_)));

        ui.url_input.clear();
        ui.type_text("example.com/archive.zip");
        assert_eq!(
            ui.handle_enter(&store, Lang::Ru),
            DownloadsAction::StartUrlDownload("https://example.com/archive.zip".into())
        );
        assert!(!ui.add_url_open);
    }
}
