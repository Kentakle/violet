//! Состояние интерфейса: вкладки, адресная строка, кнопки.
//! Раскладка в логических пикселях (×scale → физические при отрисовке).

use std::time::{Duration, Instant};

use glyphon::FontSystem;
use winit::window::ResizeDirection;
use wry::WebView;

use crate::anim::{Anim, FAST, NORMAL, Spring};
use crate::downloads::DownloadSummary;
use crate::gfx::{Label, Quad, Text};
use crate::settings::ToolbarButton;
use crate::site_permissions::{CertErrorInfo, ConnectionSecurity};
use crate::sound_booster::{VOLUME_DEFAULT, clamp_volume, format_volume};
use crate::theme::{self, Rgba, mix, with_alpha};

pub const STRIP_H: f32 = 38.0;
pub const TOOLBAR_H: f32 = 44.0;
pub const TOP_H: f32 = STRIP_H + TOOLBAR_H;
/// Отступ вокруг страницы, когда окно не развёрнуто — за него можно тянуть размер окна
pub const PAD: f32 = 5.0;

const CTRL_W: f32 = 46.0;
const TAB_X0: f32 = 8.0;
const TAB_Y: f32 = 5.0;
const TAB_H: f32 = 28.0;
const TAB_GAP: f32 = 4.0;
const TAB_MAX: f32 = 224.0;
const TAB_MIN: f32 = 44.0;
const NEW_BTN: f32 = 28.0;
const NAV_BTN: f32 = 32.0;
const FIELD_X: f32 = 8.0 + 3.0 * (NAV_BTN + 4.0) + 6.0;
const FIELD_PAD: f32 = 14.0;
/// Метка активной вкладки: полуширина и скорости краёв (ω пружин, 1/с).
/// Передний (по ходу движения) край быстрее заднего.
const IND_HALF: f32 = 16.0;
const IND_LEAD: f32 = 28.0;
const IND_TRAIL: f32 = 18.0;
/// Пружина ширины и зазора вкладок (ω, 1/с): плавный разгон и остановка без рывков.
const TAB_OMEGA: f32 = 26.0;
const TAB_WIDTH_EPS: f32 = 0.05;
const TAB_OPEN_EPS: f32 = 0.0005;
const TAB_FADE_W: f32 = 18.0;
/// Порог сдвига курсора (логические px), после которого нажатие на вкладку переходит в перетаскивание
const TAB_DRAG_THRESHOLD: f32 = 4.0;
/// Порог сдвига курсора (логические px), после которого зажатие на неактивной адресной строке
/// переходит из «выделить всё» в посимвольное выделение перетаскиванием
const FIELD_DRAG_THRESHOLD: f32 = 3.0;
/// Доля ширины соседней вкладки, за которую должен зайти край перетаскиваемой, чтобы поменять их местами
const TAB_SWAP_OVERLAP: f32 = 0.55;
/// Доля ширины плитки вкладки для верхней центральной линии подсветки угасания
pub const TAB_TRACE_WIDTH_FRAC: f32 = 0.95;
/// Максимум символов URL в неактивной адресной строке (с запасом шире 8K-экрана,
/// чтобы URL длиной в несколько килобайт не перегружали шейпинг текста и атлас глифов).
const UNFOCUSED_URL_MAX_CHARS: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Btn {
    Back = 0,
    Forward,
    Reload,
    NewTab,
    Min,
    Max,
    Close,
}
const BTN_COUNT: usize = 7;
const ALL_BTNS: [Btn; BTN_COUNT] = [
    Btn::Back,
    Btn::Forward,
    Btn::Reload,
    Btn::NewTab,
    Btn::Min,
    Btn::Max,
    Btn::Close,
];

/// Иконка безопасности/сведений о странице в левой части адресной строки.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SiteIconKind {
    #[default]
    Internal,
    Secure,
    Insecure,
    CertError,
    LocalFile,
}

impl SiteIconKind {
    pub fn from_security(sec: &ConnectionSecurity) -> Self {
        match sec {
            ConnectionSecurity::Secure => SiteIconKind::Secure,
            ConnectionSecurity::InsecureHttp => SiteIconKind::Insecure,
            ConnectionSecurity::CertError(_) => SiteIconKind::CertError,
            ConnectionSecurity::LocalFile => SiteIconKind::LocalFile,
            ConnectionSecurity::Internal => SiteIconKind::Internal,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Nothing,
    Caption,
    Resize(ResizeDirection),
    Tab(u64),
    TabClose(u64),
    TabAudio(u64),
    Button(Btn),
    ToolbarButton(ToolbarButton),
    SiteInfo,
    SoundBooster,
    Address,
    IncognitoBadge,
    SavePromptAccept,
    SavePromptDismiss,
    DownloadPill,
}

/// Действие средней кнопки мыши (срабатывает при отпускании на том же элементе)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MiddleAction {
    CloseTab(u64),
    NewTab,
}

impl Hit {
    /// Действие средней кнопки мыши: по вкладке — закрыть, по пустому месту полосы — новая вкладка
    pub fn middle_action(self) -> Option<MiddleAction> {
        match self {
            Self::Tab(id) | Self::TabClose(id) | Self::TabAudio(id) => Some(MiddleAction::CloseTab(id)),
            Self::Caption => Some(MiddleAction::NewTab),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct R {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}
impl R {
    fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
    fn px(&self, s: f32) -> [f32; 4] {
        [self.x * s, self.y * s, self.w * s, self.h * s]
    }
}

/// Единожды рассчитанная геометрия элементов адресной строки и прилегающих плашек
/// (чтобы `hit()` и `build()` не пересчитывали их по 6–7 раз на каждый `CursorMoved`).
#[derive(Clone, Copy)]
struct ToolbarLayout {
    incognito: Option<(R, bool)>,
    save_prompt: Option<(R, R)>,
    download_pill: Option<R>,
    field: R,
    site_info: R,
    sound_booster: Option<(R, bool)>,
}

/// Состояние первичного показа вкладки: пока внутренние окна WebView2
/// (`Chrome_WidgetWin_1`, `Intermediate D3D Window`) не примут размер страницы,
/// контейнер обрезан пустым `SetWindowRgn` (оставаясь `WS_VISIBLE`, чтобы
/// Chromium полноценно инициализировал и переразмерил D3D-поверхность за кадром).
#[derive(Default)]
pub struct TabReveal {
    /// Вкладка прошла первичную инициализацию и уже была показана
    pub ready: bool,
    /// Контейнер `WRY_WEBVIEW` сейчас обрезан пустым регионом `SetWindowRgn`
    pub clipped: bool,
    /// Ждать завершения загрузки встроенной «Главной» перед снятием обрезки
    pub wait_load: bool,
    /// Момент начала активного ожидания показа (для отсчёта таймаута)
    pub since: Option<Instant>,
    /// Отложенный возврат полной ширины после 1px-толчка `Intermediate D3D Window`
    pub nudge_restore_at: Option<Instant>,
    /// Время последнего завершения 1px-толчка (пауза между попытками и стабилизация кадра)
    pub last_nudge: Option<Instant>,
    /// Число выполненных попыток 1px-толчка
    pub nudge_count: u8,
    /// Если при снятии обрезки `Intermediate D3D Window` ещё не появился (холодный старт GPU),
    /// недолго присматриваем за ним, чтобы переразмерить при позднем появлении в половинном размере
    pub watch_d3d_until: Option<Instant>,
}

/// Задержка после `DOMContentLoaded`, в течение которой ещё ждём штатный `NavigationCompleted`
/// (`window.onload`). На быстрых сайтах `NavigationCompleted` приходит за доли секунды;
/// на тяжёлых сайтах с повисшими рекламными/сторонними `<iframe>` (как Genius и т.п.)
/// полоска загрузки не будет крутиться вечно — сама страница уже отрисована и интерактивна.
pub const DOM_READY_GRACE: Duration = Duration::from_millis(1200);

/// Страховочный таймаут ожидания `NavigationStarting` после программного `load_url` / `reload`:
/// WebView2 шлёт `NavigationStarting` практически мгновенно; если оно так и не пришло
/// (например, переход на тот же URL/якорь или внешнюю схему вроде `mailto:`),
/// сбрасываем индикатор, чтобы полоска не залипла навсегда.
pub const NAV_START_TIMEOUT: Duration = Duration::from_secs(3);

/// Состояние индикатора загрузки вкладки с отслеживанием `NavigationId` WebView2.
#[derive(Clone, Debug, Default)]
pub struct TabLoad {
    loading: bool,
    active_nav_id: Option<u64>,
    settled_nav_id: Option<u64>,
    pending_start_deadline: Option<Instant>,
    dom_ready_deadline: Option<Instant>,
}

impl TabLoad {
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Программный старт навигации (`load_url` / `reload`) до прихода `NavigationStarting`.
    pub fn begin_request(&mut self, now: Instant) {
        self.loading = true;
        self.active_nav_id = None;
        self.pending_start_deadline = Some(now + NAV_START_TIMEOUT);
        self.dom_ready_deadline = None;
    }

    /// WebView2 `NavigationStarting`: начинает новую навигацию или продолжает редирект с тем же `nav_id`.
    /// Возвращает `false`, если событие относится к уже завершённой/остановленной навигации.
    pub fn on_navigation_starting(&mut self, nav_id: u64) -> bool {
        if self.settled_nav_id == Some(nav_id) {
            return false;
        }
        self.active_nav_id = Some(nav_id);
        self.loading = true;
        self.pending_start_deadline = None;
        self.dom_ready_deadline = None;
        true
    }

    /// WebView2 `ContentLoading`: получен ответ сервера, начинается загрузка документа.
    pub fn on_content_loading(&mut self, nav_id: u64) -> bool {
        if self.settled_nav_id == Some(nav_id) {
            return false;
        }
        if self.active_nav_id.is_some_and(|cur| cur != nav_id) {
            return false;
        }
        self.active_nav_id = Some(nav_id);
        self.loading = true;
        self.pending_start_deadline = None;
        true
    }

    /// WebView2 `DOMContentLoaded`: HTML разобран и DOM готов — даём короткую грацию `DOM_READY_GRACE`
    /// на догрузку остальных ресурсов, после чего гасим индикатор даже при повисших `<iframe>`.
    pub fn on_dom_content_loaded(&mut self, nav_id: u64, now: Instant) -> bool {
        if self.settled_nav_id == Some(nav_id) {
            return false;
        }
        if self.active_nav_id.is_some_and(|cur| cur != nav_id) {
            return false;
        }
        self.active_nav_id = Some(nav_id);
        self.pending_start_deadline = None;
        if self.loading && self.dom_ready_deadline.is_none() {
            self.dom_ready_deadline = Some(now + DOM_READY_GRACE);
        }
        true
    }

    /// WebView2 `NavigationCompleted`: полная загрузка (`window.onload`) или отмена/ошибка.
    /// Игнорирует устаревшие завершения отменённых навигаций, если уже запущена более новая.
    pub fn on_navigation_completed(&mut self, nav_id: u64) -> bool {
        if self.active_nav_id.is_some_and(|cur| cur != nav_id) {
            return false;
        }
        self.active_nav_id = Some(nav_id);
        self.settled_nav_id = Some(nav_id);
        self.loading = false;
        self.pending_start_deadline = None;
        self.dom_ready_deadline = None;
        true
    }

    /// Ручная остановка загрузки пользователем (кнопка «Стоп» или `Esc`).
    pub fn stop(&mut self) {
        self.loading = false;
        self.pending_start_deadline = None;
        self.dom_ready_deadline = None;
        if let Some(id) = self.active_nav_id {
            self.settled_nav_id = Some(id);
        }
    }

    /// Полный сброс состояния (например, при переходе на встроенную «Главную»).
    pub fn reset_idle(&mut self) {
        self.loading = false;
        self.active_nav_id = None;
        self.settled_nav_id = None;
        self.pending_start_deadline = None;
        self.dom_ready_deadline = None;
    }

    /// Проверяет истечение таймеров (`DOMContentLoaded`-грация и таймаут старта).
    /// Возвращает `true`, если индикатор загрузки перешёл из `true` в `false`.
    pub fn poll_timers(&mut self, now: Instant) -> bool {
        if !self.loading {
            self.pending_start_deadline = None;
            self.dom_ready_deadline = None;
            return false;
        }
        if let Some(dl) = self.dom_ready_deadline
            && now >= dl
        {
            self.loading = false;
            self.dom_ready_deadline = None;
            self.pending_start_deadline = None;
            if let Some(id) = self.active_nav_id {
                self.settled_nav_id = Some(id);
            }
            return true;
        }
        if let Some(dl) = self.pending_start_deadline
            && now >= dl
        {
            self.loading = false;
            self.pending_start_deadline = None;
            return true;
        }
        false
    }

    /// Ближайший дедлайн таймеров этой вкладки (для `ControlFlow::WaitUntil`).
    pub fn next_deadline(&self) -> Option<Instant> {
        if !self.loading {
            return None;
        }
        match (self.dom_ready_deadline, self.pending_start_deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }
}

pub struct Tab {
    pub id: u64,
    pub webview: WebView,
    pub title: String,
    pub url: String,
    /// Черновик текста, набранного пользователем в адресной строке для этой вкладки
    /// (сохраняется при снятии фокуса кликом мимо строки, сбрасывается по Esc или переходу)
    pub url_draft: Option<String>,
    /// Громкость вкладки в процентах (`0..=600`, по умолчанию `100`)
    pub volume: u32,
    /// Последняя ненулевая громкость до нажатия «Выключить звук» (для возврата одним кликом)
    pub volume_before_mute: u32,
    /// Вкладка в данный момент воспроизводит звук
    pub audible: bool,
    /// Звук сайта этой вкладки отключён в «Разрешениях сайтов»
    pub site_muted: bool,
    pub load: TabLoad,
    label: Label,
    width: Spring,
    /// Присутствие вкладки (0..1): плавно растит/схлопывает зазор и прозрачность,
    /// независимо от изменения `target_w` при открытии/закрытии других вкладок
    open: Spring,
    /// Плавное резервирование места под кнопку закрытия (0..1); при закрытии замораживается
    close_slot: Anim,
    hover: Anim,
    close_hover: Anim,
    audio_hover: Anim,
    active: Anim,
    /// Интенсивность верхней подсветки угасающей вкладки (0..1)
    trace: Anim,
    pub closing: bool,
    /// Восстановленная вкладка ещё не загружена: адрес откроется при первом переходе на неё
    /// (пустой — «Главная»)
    pub pending: Option<String>,
    /// Ошибка TLS-сертификата на этой вкладке (сбрасывается при переходе на другой хост)
    pub cert_error: Option<CertErrorInfo>,
    pub reveal: TabReveal,
    /// Раскладная позиция слота X (логические px)
    x: f32,
    /// Визуальное смещение по X относительно слота `x` (для перетаскивания и плавного переезда)
    drag_offset: Spring,
    /// Плавное приподнимание перетаскиваемой вкладки (0..1)
    drag_lift: Anim,
}

impl Tab {
    fn visual_x(&self) -> f32 {
        self.x + self.drag_offset.value
    }
}

trait StripTab {
    fn id(&self) -> u64;
    fn closing(&self) -> bool;
    fn width_val(&self) -> f32;
    fn open_val(&self) -> f32;
    fn slot_x(&self) -> f32;
    fn set_slot_x(&mut self, x: f32);
    fn drag_offset(&self) -> &Spring;
    fn drag_offset_mut(&mut self) -> &mut Spring;
    fn visual_x(&self) -> f32 {
        self.slot_x() + self.drag_offset().value
    }
}

impl StripTab for Tab {
    fn id(&self) -> u64 {
        self.id
    }
    fn closing(&self) -> bool {
        self.closing
    }
    fn width_val(&self) -> f32 {
        self.width.value
    }
    fn open_val(&self) -> f32 {
        self.open.value
    }
    fn slot_x(&self) -> f32 {
        self.x
    }
    fn set_slot_x(&mut self, x: f32) {
        self.x = x;
    }
    fn drag_offset(&self) -> &Spring {
        &self.drag_offset
    }
    fn drag_offset_mut(&mut self) -> &mut Spring {
        &mut self.drag_offset
    }
}

/// Состояние перетаскивания вкладки в верхней полосе
#[derive(Clone, Copy, Debug)]
struct TabDrag {
    id: u64,
    /// Координата X курсора в момент нажатия (логические px)
    start_x: f32,
    /// Текущая координата X курсора (логические px)
    cursor_x: f32,
    /// Смещение точки захвата от левого края вкладки (логические px)
    grab_offset: f32,
    /// Исходный индекс среди открытых вкладок (для отмены по Esc)
    origin_open_idx: usize,
    /// Преодолён ли порог сдвига `TAB_DRAG_THRESHOLD`
    active: bool,
    /// Происходила ли перестановка вкладок во время перетаскивания
    reordered: bool,
}

/// Логический порядок вкладок в текущем сеансе (открытые + «следы» закрытых).
/// Позволяет возвращать закрытую вкладку точно между теми же вкладками, даже если
/// соседние вкладки тоже закрывались, возвращались в произвольном порядке или
/// другие вкладки перетаскивались / открывались заново.
#[derive(Default, Debug, Clone)]
pub struct TabOrder {
    slots: Vec<u64>,
}

impl TabOrder {
    pub fn push(&mut self, id: u64) {
        if !self.slots.contains(&id) {
            self.slots.push(id);
        }
    }

    /// Вставляет новую вкладку сразу после `after_id` и возвращает её индекс среди открытых.
    pub fn insert_after(&mut self, after_id: u64, new_id: u64, open_ids: &[u64]) -> usize {
        self.slots.retain(|&x| x != new_id);
        let open_idx = open_ids
            .iter()
            .position(|&x| x == after_id)
            .map_or(open_ids.len(), |i| i + 1);
        if let Some(pos) = self.slots.iter().position(|&x| x == after_id) {
            self.slots.insert(pos + 1, new_id);
        } else {
            self.insert_at_open_index(new_id, open_idx, open_ids);
        }
        open_idx
    }

    /// Вычисляет индекс среди текущих открытых вкладок `open_ids`, куда нужно вернуть
    /// закрытую вкладку `closed_tab_id`, и заменяет её след новым `new_id`.
    /// Если след не найден — использует запасной индекс `fallback_open_idx` (или конец полосы).
    pub fn reopen(
        &mut self,
        closed_tab_id: u64,
        fallback_open_idx: Option<usize>,
        new_id: u64,
        open_ids: &[u64],
    ) -> usize {
        self.slots.retain(|&x| x != new_id);
        if closed_tab_id != 0
            && !open_ids.contains(&closed_tab_id)
            && let Some(pos) = self.slots.iter().position(|&x| x == closed_tab_id)
        {
            let open_idx = self.slots[..pos]
                .iter()
                .filter(|id| open_ids.contains(id))
                .count();
            self.slots[pos] = new_id;
            return open_idx;
        }
        let open_idx = fallback_open_idx.map_or(open_ids.len(), |i| i.min(open_ids.len()));
        self.insert_at_open_index(new_id, open_idx, open_ids);
        open_idx
    }

    fn insert_at_open_index(&mut self, new_id: u64, open_idx: usize, open_ids: &[u64]) {
        if open_idx >= open_ids.len() {
            self.slots.push(new_id);
            return;
        }
        let right_open_id = open_ids[open_idx];
        if let Some(pos) = self.slots.iter().position(|&x| x == right_open_id) {
            self.slots.insert(pos, new_id);
        } else {
            self.slots.push(new_id);
        }
    }

    /// Синхронизирует `moved_id` после перестановки вкладок перетаскиванием.
    /// `open_ids` — актуальный порядок открытых вкладок после перестановки.
    pub fn on_tab_moved(&mut self, moved_id: u64, open_ids: &[u64]) {
        let Some(new_open_idx) = open_ids.iter().position(|&x| x == moved_id) else {
            return;
        };
        let Some(old_slot_pos) = self.slots.iter().position(|&x| x == moved_id) else {
            self.insert_at_open_index(moved_id, new_open_idx, open_ids);
            return;
        };
        let old_open_idx = self.slots[..old_slot_pos]
            .iter()
            .filter(|id| open_ids.contains(id))
            .count();
        if new_open_idx == old_open_idx {
            return;
        }
        self.slots.remove(old_slot_pos);
        if new_open_idx > old_open_idx {
            let left_open = open_ids[new_open_idx - 1];
            if let Some(pos) = self.slots.iter().position(|&x| x == left_open) {
                self.slots.insert(pos + 1, moved_id);
            } else {
                self.slots.push(moved_id);
            }
        } else {
            let right_open = open_ids[new_open_idx + 1];
            if let Some(pos) = self.slots.iter().position(|&x| x == right_open) {
                self.slots.insert(pos, moved_id);
            } else {
                self.slots.insert(0, moved_id);
            }
        }
    }

    /// Оставляет в порядке только открытые вкладки и те закрытые, которые ещё есть в истории.
    pub fn prune(&mut self, open_ids: &[u64], keep_closed_ids: &[u64]) {
        self.slots.retain(|id| open_ids.contains(id) || keep_closed_ids.contains(id));
    }
}

/// Метка активной вкладки.
/// Края держатся за саму вкладку: поехала вкладка (раскладка, размер окна) — метка
/// едет с ней кадр в кадр. Переход на другую вкладку — это смещения краёв на пружинах,
/// гаснущие к нулю. Передний край быстрее заднего: метка вытягивается по ходу движения
/// и подтягивается следом — сплошная полоска, а не быстро летящий короткий штрих,
/// который глаз видит «двоящимся».
struct Indicator {
    /// Вкладка, за которую держится метка (0 — ещё ни за какую)
    tab: u64,
    /// Гасит догоняющее движение самой вкладки (её раскладка ещё анимируется), чтобы
    /// переход шёл прямо туда, где вкладка окажется. Та же пружина (`TAB_OMEGA`), что и раскладка.
    settle: Spring,
    /// Смещения левого и правого края от их мест под вкладкой
    left: Spring,
    right: Spring,
    half: Anim,
    /// Края в последнем кадре, логические пиксели
    edges: (f32, f32),
}

/// Режим выделения текста мышкой в адресной строке
#[derive(Clone, Copy, Debug)]
enum FieldDragMode {
    /// Зажатие по неактивной строке: если отпустить без сдвига — остаётся «выделить всё»,
    /// если потянуть дальше порога — переходит в посимвольное выделение от `origin`
    UnfocusedPending { press_x: f32, origin: usize },
    /// Посимвольное выделение от `origin`
    Char { origin: usize },
    /// Выделение по словам (двойной клик + перетаскивание) вокруг слова `(anchor_start, anchor_end)`
    Word { anchor_start: usize, anchor_end: usize },
    /// Выделение всей строки (тройной клик)
    All,
}

#[derive(Clone, Copy, Debug)]
struct FieldDrag {
    mode: FieldDragMode,
    press_x: f32,
    moved: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Space,
    Punct,
}

fn char_class(c: char) -> CharClass {
    if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else if c.is_whitespace() {
        CharClass::Space
    } else {
        CharClass::Punct
    }
}

/// Адресная строка
pub struct Field {
    pub text: String,
    pub cursor: usize,
    /// Начало выделения (байтовый индекс). Если `anchor == cursor`, выделения нет.
    pub anchor: usize,
    pub focused: bool,
    /// Пользователь редактировал текст (или в поле открыт ранее сохранённый черновик)
    pub dirty: bool,
    focus: Anim,
    hover: Anim,
    label: Label,
    scroll: f32,
    /// Сохранять текущую прокрутку (например, при «выделить всё» на длинном URL, чтобы начало адреса не улетало за левый край)
    keep_scroll: bool,
    pub blink_epoch: std::time::Instant,
}

impl Field {
    fn clamp_boundary(&self, i: usize) -> usize {
        let mut idx = i.min(self.text.len());
        while idx > 0 && !self.text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    pub fn selection_range(&self) -> Option<std::ops::Range<usize>> {
        if self.anchor == self.cursor {
            None
        } else {
            Some(self.anchor.min(self.cursor)..self.anchor.max(self.cursor))
        }
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    pub fn selected_text(&self) -> &str {
        self.selection_range().map_or("", |r| &self.text[r])
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
        self.keep_scroll = true;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some(r) = self.selection_range() else {
            return false;
        };
        self.text.replace_range(r.clone(), "");
        self.cursor = r.start;
        self.anchor = r.start;
        self.dirty = true;
        self.keep_scroll = false;
        self.blink_epoch = std::time::Instant::now();
        true
    }

    #[cfg(test)]
    pub fn focus_with(&mut self, text: &str) {
        self.focus_with_dirty(text, false);
    }

    pub fn focus_with_dirty(&mut self, text: &str, dirty: bool) {
        self.text = text.to_string();
        self.anchor = 0;
        self.cursor = self.text.len();
        self.focused = true;
        self.dirty = dirty;
        self.scroll = 0.0;
        self.keep_scroll = true;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn blur(&mut self) {
        self.focused = false;
        self.dirty = false;
        self.anchor = self.cursor;
        self.keep_scroll = false;
    }

    pub fn insert(&mut self, s: &str) {
        let had_sel = self.delete_selection();
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        if !s.is_empty() || had_sel {
            self.dirty = true;
        }
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
        self.anchor = self.cursor;
        self.keep_scroll = false;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn backspace(&mut self, word: bool) {
        if self.delete_selection() {
            return;
        }
        let start = if word { self.word_left() } else { self.prev_char() };
        if start < self.cursor {
            self.text.replace_range(start..self.cursor, "");
            self.dirty = true;
        }
        self.cursor = start;
        self.anchor = start;
        self.keep_scroll = false;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn delete(&mut self, word: bool) {
        if self.delete_selection() {
            return;
        }
        if self.cursor < self.text.len() {
            let end = if word { self.word_right() } else { self.next_char() };
            self.text.replace_range(self.cursor..end, "");
            self.dirty = true;
        }
        self.anchor = self.cursor;
        self.keep_scroll = false;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn move_to(&mut self, i: usize) {
        let i = self.clamp_boundary(i);
        self.cursor = i;
        self.anchor = i;
        self.keep_scroll = false;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn extend_to(&mut self, i: usize) {
        let i = self.clamp_boundary(i);
        self.cursor = i;
        self.keep_scroll = false;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn select_range(&mut self, anchor: usize, cursor: usize) {
        self.anchor = self.clamp_boundary(anchor);
        self.cursor = self.clamp_boundary(cursor);
        self.keep_scroll = false;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn prev_char(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    pub fn next_char(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    pub fn word_left(&self) -> usize {
        let t = &self.text[..self.cursor];
        let trimmed = t.trim_end_matches(|c: char| !c.is_alphanumeric());
        trimmed
            .char_indices()
            .rev()
            .find(|&(_, c)| !c.is_alphanumeric())
            .map_or(0, |(i, c)| i + c.len_utf8())
    }

    pub fn word_right(&self) -> usize {
        let t = &self.text[self.cursor..];
        let skip = t.len() - t.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let rest = &t[skip..];
        self.cursor + skip + rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len())
    }

    /// Границы слова (или группы пробелов/знаков) вокруг байтового индекса `i` для двойного клика
    pub fn word_bounds_at(&self, i: usize) -> (usize, usize) {
        if self.text.is_empty() {
            return (0, 0);
        }
        let i = self.clamp_boundary(i);
        let pivot = if i < self.text.len() {
            i
        } else {
            self.text.char_indices().next_back().map_or(0, |(idx, _)| idx)
        };
        let Some(ch) = self.text[pivot..].chars().next() else {
            return (0, 0);
        };
        let class = char_class(ch);
        let start = self.text[..pivot]
            .char_indices()
            .rev()
            .find(|&(_, c)| char_class(c) != class)
            .map_or(0, |(idx, c)| idx + c.len_utf8());
        let end = pivot
            + self.text[pivot..]
                .char_indices()
                .find(|&(_, c)| char_class(c) != class)
                .map_or(self.text.len() - pivot, |(idx, _)| idx);
        (start, end)
    }
}

pub struct Browser {
    pub tabs: Vec<Tab>,
    /// WebView закрытых вкладок: уничтожаем после завершения анимаций, чтобы синхронный
    /// COM/Win32 `Drop` не вызывал микрофриз в конце закрытия вкладки.
    retired: Vec<WebView>,
    pub active: u64,
    /// История посещения открытых вкладок (от самой недавней в начале к старым)
    visit_history: Vec<u64>,
    /// Логический порядок открытых и недавно закрытых вкладок для возврата между теми же вкладками
    tab_order: TabOrder,
    pub tab_traces_enabled: bool,
    pub tab_trace_limit: usize,
    pub tab_trace_color: Rgba,
    next_id: u64,
    pub field: Field,
    btn_hover: [Anim; BTN_COUNT],
    btn_press: [Anim; BTN_COUNT],
    /// Настраиваемые кнопки справа от адресной строки в порядке отображения (по умолчанию — пусто)
    pub toolbar_buttons: Vec<ToolbarButton>,
    tb_hover: [Anim; ToolbarButton::COUNT],
    tb_press: [Anim; ToolbarButton::COUNT],
    pub pressed: Option<Hit>,
    pub middle_pressed: Option<MiddleAction>,
    pub hover: Hit,
    /// Активное или ожидающее порога перетаскивание верхней вкладки
    tab_drag: Option<TabDrag>,
    /// Активное выделение текста мышкой в адресной строке
    field_drag: Option<FieldDrag>,
    /// Вкладка, рисуемая поверх остальных (пока её тянут или пока она доезжает в свой слот)
    floating_tab: Option<u64>,
    /// Метка активной вкладки
    ind: Indicator,
    load_vis: Anim,
    /// Полоса вкладок (ширины, зазоры, метка) ещё в движении
    strip_busy: bool,
    /// Идут конечные анимации интерфейса (без учёта бесконечного блика загрузки страницы)
    ui_busy: bool,
    /// Приостанавливать фоновые циклические эффекты (блик загрузки/индикатор) под размытым модальным окном,
    /// чтобы не пересобирать пирамиду размытия на GPU на каждом кадре
    pub freeze_ambient: bool,
    // Иконки
    ic_back: Label,
    ic_fwd: Label,
    ic_reload: Label,
    ic_stop: Label,
    ic_add: Label,
    tb_icons: [Label; ToolbarButton::COUNT],
    ic_min: Label,
    ic_max: Label,
    ic_restore: Label,
    ic_close: Label,
    ic_tab_close: Label,
    ic_lock: Label,
    ic_warn: Label,
    ic_info: Label,
    ic_vol_high: Label,
    ic_vol_low: Label,
    ic_vol_mute: Label,
    ic_tab_vol_high: Label,
    ic_tab_vol_low: Label,
    ic_tab_vol_mute: Label,
    /// Кнопка усилителя звука справа внутри адресной строки
    pub sound_booster_enabled: bool,
    pub sound_booster_open: bool,
    sound_badge_text: String,
    sound_badge_label: Label,
    sound_booster_hover: Anim,
    sound_booster_press: Anim,
    /// Кнопка сведений о странице (замок в левой части адресной строки)
    pub site_icon: SiteIconKind,
    pub site_perms_active: bool,
    pub site_perm_pending: bool,
    pub site_info_open: bool,
    site_info_hover: Anim,
    site_info_press: Anim,
    /// Индикатор на кнопке паролей: есть совпадения для открытого сайта
    pub passwords_matched: bool,
    /// Хранилище разблокировано
    pub passwords_unlocked: bool,
    /// Нативная плашка «Сохранить / Обновить пароль» в панели инструментов
    save_prompt_text: Option<String>,
    save_prompt_label: Label,
    save_prompt_hover: Anim,
    save_dismiss_hover: Anim,
    /// Режим инкогнито: стелс-палитра и кликабельный значок «Инкогнито» на панели
    pub incognito: bool,
    pub incognito_info_open: bool,
    incognito_text: String,
    incognito_label: Label,
    incognito_icon: Label,
    incognito_hover: Anim,
    incognito_press: Anim,
    /// Состояние активных загрузок для индикатора на кнопке тулбара и временной пилюли
    pub downloads_active: usize,
    pub downloads_in_progress: usize,
    pub downloads_progress: Option<f32>,
    pub downloads_unseen: bool,
    download_pill_text: Option<String>,
    download_pill_label: Label,
    download_pill_icon: Label,
    download_pill_hover: Anim,
    download_indeterminate: f32,
    scale: f32,
    pub maximized: bool,
    /// Логический размер окна
    pub size: (f32, f32),
    /// Подсказка в пустой адресной строке (зависит от поисковика)
    pub placeholder: String,
}

/// Как показывать URL в неактивной адресной строке
pub fn display_url(url: &str) -> &str {
    let u = url.strip_prefix("https://").unwrap_or(url);
    let u = u.strip_prefix("www.").unwrap_or(u);
    u.strip_suffix('/').unwrap_or(u)
}

/// Домашняя страница не показывает адрес
pub fn is_home(url: &str) -> bool {
    url.is_empty() || url.starts_with("about:") || url.starts_with("data:")
}

/// Текст, который отображается в адресной строке вне фокуса:
/// набранный черновик пользователя, иначе адрес сайта (или пусто для «Главной»).
fn unfocused_field_display<'a>(url: &'a str, draft: Option<&'a str>) -> &'a str {
    if let Some(d) = draft
        && !d.is_empty()
    {
        clip_unfocused_url(d)
    } else if !is_home(url) {
        clip_unfocused_url(display_url(url))
    } else {
        ""
    }
}

/// Какой черновик сохранить при снятии фокуса с адресной строки.
/// Если пользователь не правил текст (`dirty == false`), прежний черновик не меняется.
fn draft_after_blur(prev_draft: Option<String>, text: &str, dirty: bool) -> Option<String> {
    if !dirty {
        prev_draft
    } else if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// Ограничивает длину отображаемого URL в неактивной адресной строке без выделений памяти.
fn clip_unfocused_url(url: &str) -> &str {
    match url.char_indices().nth(UNFOCUSED_URL_MAX_CHARS) {
        Some((byte_idx, _)) => &url[..byte_idx],
        None => url,
    }
}

impl Browser {
    pub fn new(fs: &mut FontSystem, scale: f32) -> Self {
        let s = scale;
        Self {
            tabs: Vec::new(),
            retired: Vec::new(),
            active: 0,
            visit_history: Vec::new(),
            tab_order: TabOrder::default(),
            tab_traces_enabled: true,
            tab_trace_limit: crate::settings::TAB_TRACE_DEFAULT_LIMIT as usize,
            tab_trace_color: theme::ACCENT,
            next_id: 1,
            field: Field {
                text: String::new(),
                cursor: 0,
                anchor: 0,
                focused: false,
                dirty: false,
                focus: Anim::new(0.0, FAST),
                hover: Anim::new(0.0, FAST),
                label: Label::new(fs, 13.5),
                scroll: 0.0,
                keep_scroll: false,
                blink_epoch: std::time::Instant::now(),
            },
            btn_hover: [Anim::new(0.0, FAST); BTN_COUNT],
            btn_press: [Anim::new(0.0, FAST * 1.5); BTN_COUNT],
            toolbar_buttons: Vec::new(),
            tb_hover: [Anim::new(0.0, FAST); ToolbarButton::COUNT],
            tb_press: [Anim::new(0.0, FAST * 1.5); ToolbarButton::COUNT],
            pressed: None,
            middle_pressed: None,
            hover: Hit::Nothing,
            tab_drag: None,
            field_drag: None,
            floating_tab: None,
            ind: Indicator {
                tab: 0,
                settle: Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS),
                left: Spring::new(0.0, IND_LEAD),
                right: Spring::new(0.0, IND_LEAD),
                half: Anim::new(IND_HALF, NORMAL),
                edges: (0.0, 0.0),
            },
            load_vis: Anim::new(0.0, 8.0),
            strip_busy: false,
            ui_busy: false,
            freeze_ambient: false,
            ic_back: Label::icon(fs, 14.0, "\u{E72B}", s),
            ic_fwd: Label::icon(fs, 14.0, "\u{E72A}", s),
            ic_reload: Label::icon(fs, 13.0, "\u{E72C}", s),
            ic_stop: Label::icon(fs, 12.0, "\u{E711}", s),
            ic_add: Label::icon(fs, 12.0, "\u{E710}", s),
            tb_icons: std::array::from_fn(|i| {
                let b = ToolbarButton::ALL[i];
                Label::icon(fs, b.icon_size(), b.icon(), s)
            }),
            ic_min: Label::icon(fs, 10.0, "\u{E921}", s),
            ic_max: Label::icon(fs, 10.0, "\u{E922}", s),
            ic_restore: Label::icon(fs, 10.0, "\u{E923}", s),
            ic_close: Label::icon(fs, 10.0, "\u{E8BB}", s),
            ic_tab_close: Label::icon(fs, 8.0, "\u{E8BB}", s),
            ic_lock: Label::icon(fs, 13.0, "\u{E72E}", s),
            ic_warn: Label::icon(fs, 13.0, "\u{E7BA}", s),
            ic_info: Label::icon(fs, 13.0, "\u{E946}", s),
            ic_vol_high: Label::icon(fs, 13.0, "\u{E767}", s),
            ic_vol_low: Label::icon(fs, 13.0, "\u{E993}", s),
            ic_vol_mute: Label::icon(fs, 13.0, "\u{E74F}", s),
            ic_tab_vol_high: Label::icon(fs, 11.0, "\u{E767}", s),
            ic_tab_vol_low: Label::icon(fs, 11.0, "\u{E993}", s),
            ic_tab_vol_mute: Label::icon(fs, 11.0, "\u{E74F}", s),
            sound_booster_enabled: true,
            sound_booster_open: false,
            sound_badge_text: String::new(),
            sound_badge_label: Label::bold(fs, 11.0),
            sound_booster_hover: Anim::new(0.0, FAST),
            sound_booster_press: Anim::new(0.0, FAST * 1.5),
            site_icon: SiteIconKind::Internal,
            site_perms_active: false,
            site_perm_pending: false,
            site_info_open: false,
            site_info_hover: Anim::new(0.0, FAST),
            site_info_press: Anim::new(0.0, FAST * 1.5),
            passwords_matched: false,
            passwords_unlocked: false,
            save_prompt_text: None,
            save_prompt_label: Label::new(fs, 12.0),
            save_prompt_hover: Anim::new(0.0, FAST),
            save_dismiss_hover: Anim::new(0.0, FAST),
            incognito: false,
            incognito_info_open: false,
            incognito_text: String::new(),
            incognito_label: Label::bold(fs, 12.0),
            incognito_icon: Label::icon(fs, 13.0, "\u{E727}", s),
            incognito_hover: Anim::new(0.0, FAST),
            incognito_press: Anim::new(0.0, FAST * 1.5),
            downloads_active: 0,
            downloads_in_progress: 0,
            downloads_progress: None,
            downloads_unseen: false,
            download_pill_text: None,
            download_pill_label: Label::new(fs, 12.0),
            download_pill_icon: Label::icon(fs, 12.5, "\u{E896}", s),
            download_pill_hover: Anim::new(0.0, FAST),
            download_indeterminate: 0.0,
            scale,
            maximized: false,
            size: (1280.0, 800.0),
            placeholder: String::new(),
        }
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_tab(&mut self, fs: &mut FontSystem, id: u64, webview: WebView, title: &str) {
        self.insert_tab_at_vec_idx(fs, self.tabs.len(), id, webview, title);
        self.tab_order.push(id);
    }

    /// Вставляет новую вкладку сразу справа от `after_id`.
    pub fn add_tab_after(
        &mut self,
        fs: &mut FontSystem,
        after_id: u64,
        id: u64,
        webview: WebView,
        title: &str,
    ) {
        let open_ids = self.open_ids();
        let open_idx = self.tab_order.insert_after(after_id, id, &open_ids);
        let vec_idx = vec_index_for_open_index_in(&self.tabs, open_idx);
        self.insert_tab_at_vec_idx(fs, vec_idx, id, webview, title);
    }

    /// Плавно сдвигает открытую вкладку на одну позицию влево (`delta < 0`) или вправо (`delta > 0`).
    pub fn move_tab_by(&mut self, id: u64, delta: i32) -> bool {
        let open_indices: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, t)| (!t.closing).then_some(i))
            .collect();
        let Some(pos) = open_indices.iter().position(|&i| self.tabs[i].id == id) else {
            return false;
        };
        let next = pos as isize + delta.signum() as isize;
        if next < 0 || next as usize >= open_indices.len() || next as usize == pos {
            return false;
        }
        swap_tabs_preserving_visual(&mut self.tabs, open_indices[pos], open_indices[next as usize]);
        let open_ids = self.open_ids();
        self.tab_order.on_tab_moved(id, &open_ids);
        true
    }

    /// Вставляет возвращённую закрытую вкладку между теми же вкладками, где она была до закрытия.
    pub fn add_reopened_tab(
        &mut self,
        fs: &mut FontSystem,
        id: u64,
        webview: WebView,
        title: &str,
        closed_tab_id: u64,
        fallback_open_idx: Option<usize>,
    ) {
        let open_ids = self.open_ids();
        let open_idx = self.tab_order.reopen(closed_tab_id, fallback_open_idx, id, &open_ids);
        let vec_idx = vec_index_for_open_index_in(&self.tabs, open_idx);
        self.insert_tab_at_vec_idx(fs, vec_idx, id, webview, title);
    }

    /// Синхронизирует сохранённые следы закрытых вкладок с актуальным списком `closed_tabs`.
    pub fn prune_tab_order(&mut self, keep_closed_tab_ids: &[u64]) {
        let open_ids = self.open_ids();
        self.tab_order.prune(&open_ids, keep_closed_tab_ids);
    }

    fn insert_tab_at_vec_idx(
        &mut self,
        fs: &mut FontSystem,
        vec_idx: usize,
        id: u64,
        webview: WebView,
        title: &str,
    ) {
        let mut label = Label::new(fs, 12.5);
        label.set(fs, title, self.scale);
        let open_count = self.tabs.iter().filter(|t| !t.closing).count() + 1;
        let close_slot = if self.tab_target_w_for(open_count) > 72.0 { 1.0 } else { 0.0 };
        let idx = vec_idx.min(self.tabs.len());
        self.tabs.insert(
            idx,
            Tab {
                id,
                webview,
                title: title.to_string(),
                url: String::new(),
                url_draft: None,
                volume: VOLUME_DEFAULT,
                volume_before_mute: VOLUME_DEFAULT,
                audible: false,
                site_muted: false,
                load: TabLoad::default(),
                label,
                width: Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS),
                open: Spring::new(0.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS),
                close_slot: Anim::new(close_slot, FAST),
                hover: Anim::new(0.0, FAST),
                close_hover: Anim::new(0.0, FAST),
                audio_hover: Anim::new(0.0, FAST),
                active: Anim::new(0.0, FAST),
                trace: Anim::new(0.0, NORMAL),
                closing: false,
                pending: None,
                cert_error: None,
                reveal: TabReveal::default(),
                x: TAB_X0,
                drag_offset: Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS),
                drag_lift: Anim::new(0.0, FAST),
            },
        );
        layout_tab_slots(&mut self.tabs);
    }

    pub fn has_tab_drag(&self) -> bool {
        self.tab_drag.is_some()
    }

    pub fn is_dragging_tab(&self) -> bool {
        self.tab_drag.is_some_and(|d| d.active)
    }

    pub fn dragging_tab_id(&self) -> Option<u64> {
        self.tab_drag.filter(|d| d.active).map(|d| d.id)
    }

    pub fn tab_drag_id(&self) -> Option<u64> {
        self.tab_drag.map(|d| d.id)
    }

    /// Начинает отслеживание перетаскивания вкладки после нажатия ЛКМ.
    /// Возвращает `false`, если перетаскивать нечего (вкладка одна или уже закрывается).
    pub fn begin_tab_drag(&mut self, id: u64, cursor_x: f32) -> bool {
        let mut open_count = 0usize;
        let mut found: Option<(usize, f32, f32)> = None;
        for t in &self.tabs {
            if t.closing {
                continue;
            }
            if t.id == id {
                found = Some((open_count, t.visual_x(), t.width.value.max(0.0)));
            }
            open_count += 1;
        }
        let Some((origin_open_idx, vis_x, width)) = found else {
            return false;
        };
        if open_count < 2 {
            return false;
        }
        let grab_offset = (cursor_x - vis_x).clamp(0.0, width);
        self.tab_drag = Some(TabDrag {
            id,
            start_x: cursor_x,
            cursor_x,
            grab_offset,
            origin_open_idx,
            active: false,
            reordered: false,
        });
        true
    }

    /// Обновляет позицию перетаскиваемой вкладки по координате X курсора.
    /// Возвращает `true`, если вкладка сдвинулась и нужна перерисовка.
    pub fn update_tab_drag(&mut self, cursor_x: f32) -> bool {
        let Some(mut drag) = self.tab_drag else {
            return false;
        };
        drag.cursor_x = cursor_x;
        if !drag.active {
            if (cursor_x - drag.start_x).abs() < TAB_DRAG_THRESHOLD {
                self.tab_drag = Some(drag);
                return false;
            }
            drag.active = true;
            self.floating_tab = Some(drag.id);
            self.hover = Hit::Tab(drag.id);
            self.pressed = None;
            self.middle_pressed = None;
        }
        if apply_drag_to_strip(&mut self.tabs, &mut drag) {
            self.tab_drag = Some(drag);
            self.floating_tab = Some(drag.id);
            self.hover = Hit::Tab(drag.id);
        } else {
            self.tab_drag = None;
            if drag.active && drag.reordered {
                let open_ids = self.open_ids();
                self.tab_order.on_tab_moved(drag.id, &open_ids);
            }
        }
        true
    }

    /// Завершает перетаскивание вкладки (при отпускании ЛКМ или потере фокуса).
    /// Возвращает `true`, если итоговый порядок открытых вкладок изменился.
    pub fn finish_tab_drag(&mut self) -> bool {
        let Some(drag) = self.tab_drag.take() else {
            return false;
        };
        if let Some(t) = self.tab_mut(drag.id) {
            t.drag_offset.target = 0.0;
        }
        if !drag.active || !drag.reordered {
            return false;
        }
        let open_ids = self.open_ids();
        self.tab_order.on_tab_moved(drag.id, &open_ids);
        let cur_open_idx = open_ids.iter().position(|&id| id == drag.id);
        cur_open_idx.is_some_and(|i| i != drag.origin_open_idx)
    }

    /// Отменяет перетаскивание по Esc и плавно возвращает вкладки на исходные места.
    /// Возвращает `true`, если перетаскивание было активно.
    pub fn cancel_tab_drag(&mut self) -> bool {
        let Some(drag) = self.tab_drag.take() else {
            return false;
        };
        if !drag.active {
            return false;
        }
        restore_dragged_tab_to_origin(&mut self.tabs, &drag);
        let open_ids = self.open_ids();
        self.tab_order.on_tab_moved(drag.id, &open_ids);
        true
    }

    pub fn strip_busy(&self) -> bool {
        self.strip_busy
    }

    pub fn ui_busy(&self) -> bool {
        self.ui_busy
    }

    pub fn has_retired(&self) -> bool {
        !self.retired.is_empty()
    }

    pub fn drop_retired(&mut self) {
        self.retired.clear();
    }

    pub fn press_middle(&mut self, hit: Hit) {
        self.middle_pressed = hit.middle_action();
    }

    pub fn release_middle(&mut self, hit: Hit) -> Option<MiddleAction> {
        let pressed = self.middle_pressed.take()?;
        (hit.middle_action() == Some(pressed)).then_some(pressed)
    }

    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }
    pub fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tab(self.active)
    }
    pub fn open_ids(&self) -> Vec<u64> {
        self.tabs.iter().filter(|t| !t.closing).map(|t| t.id).collect()
    }

    /// Обновляет параметры механики угасания вкладок (вкл/выкл, максимум, цвет)
    pub fn set_tab_trace_config(&mut self, enabled: bool, limit: u32, color: u32) {
        self.tab_traces_enabled = enabled;
        self.tab_trace_limit = limit as usize;
        self.tab_trace_color = theme::from_rgb(color);
    }

    /// Обновляет набор и порядок настраиваемых кнопок справа от адресной строки
    pub fn set_toolbar_buttons(&mut self, buttons: &[ToolbarButton]) {
        self.toolbar_buttons.clear();
        for &b in buttons {
            if !self.toolbar_buttons.contains(&b) {
                self.toolbar_buttons.push(b);
            }
        }
        if let Hit::ToolbarButton(b) = self.hover
            && !self.toolbar_buttons.contains(&b)
        {
            self.hover = Hit::Nothing;
        }
        if let Some(Hit::ToolbarButton(b)) = self.pressed
            && !self.toolbar_buttons.contains(&b)
        {
            self.pressed = None;
        }
        for tb in ToolbarButton::ALL {
            if !self.toolbar_buttons.contains(&tb) {
                let i = tb.index();
                self.tb_hover[i].snap(0.0);
                self.tb_press[i].snap(0.0);
            }
        }
    }

    /// Делает вкладку активной и переносит её в начало истории посещений (MRU)
    pub fn record_active_tab(&mut self, id: u64) {
        self.active = id;
        if self.visit_history.first().copied() != Some(id) {
            self.visit_history.retain(|&x| x != id);
            self.visit_history.insert(0, id);
        }
    }

    /// Удаляет закрытую вкладку из истории угасания, чтобы она не занимала слот следа
    pub fn forget_tab_trace(&mut self, id: u64) {
        self.visit_history.retain(|&x| x != id);
    }

    /// Целевая интенсивность подсветки угасания для вкладки (0.0 — не подсвечивается)
    #[cfg(test)]
    pub fn tab_trace_target(&self, id: u64, closing: bool) -> f32 {
        trace_target_for(
            &self.visit_history,
            self.active,
            self.tab_traces_enabled,
            self.tab_trace_limit,
            id,
            closing,
        )
    }

    /// Показываем ли индикатор загрузки (полоска и кнопка «Стоп») для активной вкладки.
    /// «Главная» — встроенная страница, открывается мгновенно: полоса загрузки ей ни к чему.
    pub fn active_loading(&self) -> bool {
        self.active_tab().is_some_and(|t| t.load.is_loading() && !is_home(&t.url))
    }

    /// Проверяет таймеры загрузки всех вкладок (`DOMContentLoaded`-грация и таймаут старта).
    /// Возвращает `true`, если хотя бы у одной вкладки сбросился индикатор загрузки.
    pub fn poll_load_timers(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for t in &mut self.tabs {
            if !t.closing && t.load.poll_timers(now) {
                changed = true;
            }
        }
        changed
    }

    /// Ближайший дедлайн таймеров загрузки среди всех вкладок (для `ControlFlow::WaitUntil`).
    pub fn next_load_timer(&self) -> Option<Instant> {
        self.tabs
            .iter()
            .filter(|t| !t.closing)
            .filter_map(|t| t.load.next_deadline())
            .min()
    }

    pub fn set_scale(&mut self, fs: &mut FontSystem, scale: f32) {
        self.scale = scale;
        for l in [
            &mut self.ic_back,
            &mut self.ic_fwd,
            &mut self.ic_reload,
            &mut self.ic_stop,
            &mut self.ic_add,
            &mut self.ic_min,
            &mut self.ic_max,
            &mut self.ic_restore,
            &mut self.ic_close,
            &mut self.ic_tab_close,
            &mut self.ic_lock,
            &mut self.ic_warn,
            &mut self.ic_info,
            &mut self.ic_vol_high,
            &mut self.ic_vol_low,
            &mut self.ic_vol_mute,
            &mut self.ic_tab_vol_high,
            &mut self.ic_tab_vol_low,
            &mut self.ic_tab_vol_mute,
        ] {
            let t = l.text().to_string();
            l.set(fs, &t, scale);
        }
        if !self.sound_badge_text.is_empty() {
            self.sound_badge_label.set(fs, &self.sound_badge_text, scale);
        }
        for l in &mut self.tb_icons {
            let t = l.text().to_string();
            l.set(fs, &t, scale);
        }
        for t in &mut self.tabs {
            t.label.set(fs, &t.title, scale);
        }
        if let Some(txt) = &self.save_prompt_text {
            self.save_prompt_label.set(fs, txt, scale);
        }
        self.incognito_icon.set(fs, "\u{E727}", scale);
        if !self.incognito_text.is_empty() {
            self.incognito_label.set(fs, &self.incognito_text, scale);
        }
        self.download_pill_icon.set(fs, "\u{E896}", scale);
        if let Some(txt) = &self.download_pill_text {
            self.download_pill_label.set(fs, txt, scale);
        }
    }

    /// Включает или выключает стелс-оформление окна инкогнито и обновляет подпись значка.
    pub fn set_incognito(&mut self, fs: &mut FontSystem, incognito: bool, lang: crate::i18n::Lang) {
        self.incognito = incognito;
        if incognito {
            self.set_incognito_lang(fs, lang);
        }
    }

    /// Обновляет локализованную подпись значка «Инкогнито» при смене языка.
    pub fn set_incognito_lang(&mut self, fs: &mut FontSystem, lang: crate::i18n::Lang) {
        let txt = crate::i18n::tab_incognito(lang);
        if self.incognito_text != txt {
            self.incognito_text = txt.to_string();
            self.incognito_label.set(fs, &self.incognito_text, self.scale);
        }
    }

    /// Текущая палитра «хрома» окна (обычная или стелс-инкогнито).
    pub fn chrome_palette(&self) -> theme::ChromePalette {
        theme::ChromePalette::for_mode(self.incognito)
    }

    /// Обновляет индикатор загрузок на кнопке тулбара и (если кнопка не закреплена) временную пилюлю.
    pub fn set_downloads_indicator(&mut self, fs: &mut FontSystem, sum: &DownloadSummary, lang: crate::i18n::Lang) {
        self.downloads_active = sum.active_count;
        self.downloads_in_progress = sum.in_progress_count;
        self.downloads_progress = sum.progress;
        self.downloads_unseen = sum.has_unseen_completed;

        let next_pill = if sum.active_count > 0 {
            if sum.in_progress_count == 0 {
                Some(lang.pick("Пауза", "Paused").to_string())
            } else if let Some(p) = sum.progress {
                let pct = (p * 100.0).round() as u32;
                if sum.active_count > 1 {
                    Some(format!("{pct}% ({})", sum.active_count))
                } else {
                    Some(format!("{pct}%"))
                }
            } else {
                Some(lang.pick("Загрузка…", "Downloading…").to_string())
            }
        } else if sum.recent_completed_name.is_some() {
            Some(lang.pick("Скачано", "Downloaded").to_string())
        } else {
            None
        };

        if self.download_pill_text != next_pill {
            if let Some(t) = &next_pill {
                self.download_pill_label.set(fs, t, self.scale);
            }
            self.download_pill_text = next_pill;
        }
    }

    pub fn set_save_prompt(&mut self, fs: &mut FontSystem, text: Option<String>) {
        if self.save_prompt_text == text {
            return;
        }
        if let Some(t) = &text {
            self.save_prompt_label.set(fs, t, self.scale);
        }
        self.save_prompt_text = text;
    }

    pub fn set_title(&mut self, fs: &mut FontSystem, id: u64, title: &str) {
        let scale = self.scale;
        if let Some(t) = self.tab_mut(id) {
            t.title = title.to_string();
            t.label.set(fs, title, scale);
        }
    }

    // ─────────── Геометрия ───────────

    fn tab_target_w_for(&self, count: usize) -> f32 {
        let n = count.max(1) as f32;
        let avail = self.size.0 - TAB_X0 - 3.0 * CTRL_W - NEW_BTN - 24.0;
        (avail / n - TAB_GAP).clamp(TAB_MIN, TAB_MAX)
    }

    fn tab_target_w(&self) -> f32 {
        let n = self.tabs.iter().filter(|t| !t.closing).count();
        self.tab_target_w_for(n)
    }

    /// Правый край полосы вкладок (включая зазор после последней вкладки) — точка для кнопки «+».
    /// Непрерывен при открытии и полном схлопывании крайней правой вкладки.
    fn tabs_end(&self) -> f32 {
        self.tabs.last().map_or(TAB_X0, |t| t.x + tab_slot_advance(t.width.value, t.open.value))
    }

    fn btn_rect(&self, b: Btn) -> R {
        let w = self.size.0;
        let ny = STRIP_H + (TOOLBAR_H - NAV_BTN) * 0.5;
        match b {
            Btn::Back => R { x: 8.0, y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::Forward => R { x: 8.0 + NAV_BTN + 4.0, y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::Reload => R { x: 8.0 + 2.0 * (NAV_BTN + 4.0), y: ny, w: NAV_BTN, h: NAV_BTN },
            Btn::NewTab => R { x: self.tabs_end(), y: TAB_Y, w: NEW_BTN, h: TAB_H },
            Btn::Min => R { x: w - 3.0 * CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
            Btn::Max => R { x: w - 2.0 * CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
            Btn::Close => R { x: w - CTRL_W, y: 0.0, w: CTRL_W, h: STRIP_H - 2.0 },
        }
    }

    fn toolbar_btn_rect(&self, pos: usize) -> R {
        let n = self.toolbar_buttons.len();
        let ny = STRIP_H + (TOOLBAR_H - NAV_BTN) * 0.5;
        let step = NAV_BTN + 4.0;
        let total_w = n as f32 * NAV_BTN + n.saturating_sub(1) as f32 * 4.0;
        let x0 = self.size.0 - 8.0 - total_w;
        R { x: x0 + pos as f32 * step, y: ny, w: NAV_BTN, h: NAV_BTN }
    }

    /// Правый край области перед пользовательскими кнопками тулбара.
    fn toolbar_left_edge(&self) -> f32 {
        if self.toolbar_buttons.is_empty() {
            self.size.0 - 8.0
        } else {
            self.toolbar_btn_rect(0).x - 6.0
        }
    }

    /// Рассчитывает геометрию всех элементов правой части тулбара и адресной строки за один проход.
    fn toolbar_layout(&self) -> ToolbarLayout {
        let toolbar_limit = self.toolbar_left_edge();
        let pill_h = 28.0;
        let pill_y = STRIP_H + (TOOLBAR_H - pill_h) * 0.5;

        let incognito = if !self.incognito {
            None
        } else {
            let max_avail = (toolbar_limit - FIELD_X - 110.0).max(0.0);
            if max_avail < 30.0 {
                None
            } else {
                let label_w = if self.incognito_text.is_empty() {
                    0.0
                } else {
                    self.incognito_label.width() / self.scale
                };
                let full_w = 26.0 + label_w + 10.0;
                if label_w > 1.0 && full_w <= max_avail && self.size.0 >= 620.0 {
                    Some((R { x: toolbar_limit - full_w, y: pill_y, w: full_w, h: pill_h }, true))
                } else {
                    let w = 30.0;
                    Some((R { x: toolbar_limit - w, y: pill_y, w, h: pill_h }, false))
                }
            }
        };

        let right_limit = match incognito {
            Some((r, _)) => r.x - 6.0,
            None => toolbar_limit,
        };

        let save_prompt = self.save_prompt_text.as_ref().and_then(|_| {
            let dismiss_w = 24.0;
            let label_w = (self.save_prompt_label.width() / self.scale).clamp(64.0, 210.0);
            let accept_w = label_w + 20.0;
            let total_w = accept_w + dismiss_w + 2.0;
            let max_avail = (right_limit - FIELD_X - 140.0).max(0.0);
            if total_w > max_avail {
                return None;
            }
            let x0 = right_limit - total_w;
            Some((
                R { x: x0, y: pill_y, w: accept_w, h: pill_h },
                R { x: x0 + accept_w + 2.0, y: pill_y, w: dismiss_w, h: pill_h },
            ))
        });

        let download_pill = if self.toolbar_buttons.contains(&ToolbarButton::Downloads)
            || self.save_prompt_text.is_some()
        {
            None
        } else {
            self.download_pill_text.as_ref().and_then(|_| {
                let label_w = (self.download_pill_label.width() / self.scale).clamp(32.0, 120.0);
                let w = 26.0 + label_w + 10.0;
                let max_avail = (right_limit - FIELD_X - 140.0).max(0.0);
                if w > max_avail {
                    return None;
                }
                Some(R { x: right_limit - w, y: pill_y, w, h: pill_h })
            })
        };

        let field_h = 32.0;
        let field_right = match save_prompt {
            Some((acc, _)) => acc.x - 6.0,
            None => match download_pill {
                Some(dp) => dp.x - 6.0,
                None => right_limit,
            },
        };
        let field = R {
            x: FIELD_X,
            y: STRIP_H + (TOOLBAR_H - field_h) * 0.5,
            w: (field_right - FIELD_X).max(80.0),
            h: field_h,
        };
        let site_info = R { x: field.x + 4.0, y: field.y + 4.0, w: 26.0, h: field.h - 8.0 };
        let sound_booster = if self.sound_booster_enabled && field.w >= 140.0 {
            let bh = field.h - 8.0;
            let by = field.y + 4.0;
            if !self.sound_badge_text.is_empty() {
                let lw = self.sound_badge_label.width() / self.scale;
                let full_w = 24.0 + lw + 8.0;
                if full_w <= field.w - 96.0 {
                    Some((R { x: field.x + field.w - full_w - 4.0, y: by, w: full_w, h: bh }, true))
                } else {
                    Some((R { x: field.x + field.w - 30.0, y: by, w: 26.0, h: bh }, false))
                }
            } else {
                Some((R { x: field.x + field.w - 30.0, y: by, w: 26.0, h: bh }, false))
            }
        } else {
            None
        };

        ToolbarLayout { incognito, save_prompt, download_pill, field, site_info, sound_booster }
    }

    /// Значок «Инкогнито» справа от адресной строки (только в окне инкогнито).
    /// Возвращает `(прямоугольник, показывать_ли_текст)`.
    fn incognito_badge_rect(&self) -> Option<(R, bool)> {
        self.toolbar_layout().incognito
    }

    /// Точка привязки карточки статуса инкогнито (правый нижний угол значка).
    pub fn incognito_badge_anchor(&self) -> (f32, f32) {
        if let Some((r, _)) = self.incognito_badge_rect() {
            (r.x + r.w, r.y + r.h + 4.0)
        } else {
            (self.size.0 - 8.0, TOP_H + 4.0)
        }
    }

    #[cfg(test)]
    fn save_prompt_rects(&self) -> Option<(R, R)> {
        self.toolbar_layout().save_prompt
    }

    #[cfg(test)]
    fn download_pill_rect(&self) -> Option<R> {
        self.toolbar_layout().download_pill
    }

    fn field_rect(&self) -> R {
        self.toolbar_layout().field
    }

    /// Кнопка сведений о странице (замок/предупреждение/инфо) в левой части адресной строки.
    #[cfg(test)]
    fn site_info_rect(&self) -> R {
        self.toolbar_layout().site_info
    }

    /// Левый край текста внутри адресной строки (после кнопки сведений о странице).
    fn field_text_left(&self) -> f32 {
        FIELD_X + 36.0
    }

    /// Точка привязки всплывающего окна «Сведения о странице» (x, y в логических пикселях).
    pub fn site_info_anchor(&self) -> (f32, f32) {
        let fr = self.field_rect();
        (fr.x, fr.y + fr.h + 4.0)
    }

    /// Точка привязки карточки «Усилитель звука» (правый нижний угол кнопки в адресной строке).
    pub fn sound_booster_anchor(&self) -> (f32, f32) {
        if let Some((sr, _)) = self.toolbar_layout().sound_booster {
            (sr.x + sr.w, sr.y + sr.h + 6.0)
        } else {
            let fr = self.field_rect();
            (fr.x + fr.w, fr.y + fr.h + 4.0)
        }
    }

    /// Точка привязки карточки «Усилитель звука» под конкретной вкладкой в верхней полосе.
    pub fn tab_audio_anchor(&self, tab_id: u64) -> Option<(f32, f32)> {
        let t = self.tab(tab_id)?;
        let r = Self::tab_rect(t);
        let ax = if self.tab_audio_visible(t) {
            let ar = Self::tab_audio_rect_for(r);
            ar.x + ar.w * 0.5
        } else {
            r.x + r.w * 0.5
        };
        Some((ax, r.y + r.h + 6.0))
    }

    /// Синхронизирует текст бейджа громкости (например, `"200%"`) в кнопке усилителя звука.
    pub fn sync_sound_badge(&mut self, fs: &mut FontSystem) {
        let next = if !self.sound_booster_enabled {
            String::new()
        } else if let Some(t) = self.active_tab() {
            let vol = clamp_volume(t.volume);
            if vol != VOLUME_DEFAULT {
                format_volume(vol)
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        if self.sound_badge_text != next {
            if !next.is_empty() {
                self.sound_badge_label.set(fs, &next, self.scale);
            }
            self.sound_badge_text = next;
        }
    }

    fn tab_audio_rect_for(r: R) -> R {
        R { x: r.x + 6.0, y: r.y + 4.0, w: 20.0, h: 20.0 }
    }

    fn tab_audio_rect(t: &Tab) -> R {
        Self::tab_audio_rect_for(Self::tab_rect(t))
    }

    fn tab_audio_visible(&self, t: &Tab) -> bool {
        self.sound_booster_enabled
            && !t.closing
            && t.width.value >= 64.0
            && (t.audible || t.volume != VOLUME_DEFAULT || t.site_muted)
    }

    fn tab_rect(t: &Tab) -> R {
        R { x: t.visual_x(), y: TAB_Y, w: t.width.value.max(0.0), h: TAB_H }
    }

    /// Зона, где вкладка ловит курсор. Шире самой вкладки: по высоте — вся полоса,
    /// а у развёрнутого окна — до самого верхнего пикселя экрана (и первая вкладка —
    /// до левого края), чтобы можно было с размаху «упереть» мышь в край.
    fn tab_hit_rect(&self, t: &Tab, first: bool) -> R {
        // У обычного окна верхние пиксели — растягивание окна
        let top = if self.maximized { 0.0 } else { 4.0 };
        let vx = t.visual_x();
        let mut x = vx - TAB_GAP * 0.5;
        if first && self.maximized && vx <= TAB_X0 + 1.0 {
            x = 0.0;
        }
        let right = vx + t.width.value + TAB_GAP * 0.5;
        R { x, y: top, w: (right - x).max(0.0), h: STRIP_H - top }
    }

    fn tab_close_rect_for(r: R) -> R {
        R { x: r.x + r.w - 26.0, y: r.y + 4.0, w: 20.0, h: 20.0 }
    }

    fn tab_close_rect(t: &Tab) -> R {
        Self::tab_close_rect_for(Self::tab_rect(t))
    }

    fn new_tab_hit_rect(&self) -> R {
        let r = self.btn_rect(Btn::NewTab);
        // Как и вкладки — на всю высоту полосы
        let top = if self.maximized { 0.0 } else { 4.0 };
        R { x: r.x - TAB_GAP * 0.5, y: top, w: r.w + TAB_GAP, h: STRIP_H - top }
    }

    /// Область страницы (логические пиксели): x, y, w, h
    pub fn page_rect(&self) -> (f32, f32, f32, f32) {
        let p = if self.maximized { 0.0 } else { PAD };
        let (w, h) = self.size;
        (p, TOP_H, (w - 2.0 * p).max(1.0), (h - TOP_H - p).max(1.0))
    }

    pub fn hit(&self, p: (f32, f32)) -> Hit {
        let (w, h) = self.size;
        if p.0 < 0.0 || p.1 < 0.0 || p.0 >= w || p.1 >= h {
            return Hit::Nothing;
        }
        if !self.maximized {
            let e = PAD;
            let c = 14.0; // зона угла
            let (l, r, t, b) = (p.0 < e, p.0 >= w - e, p.1 < 4.0, p.1 >= h - e);
            let (lc, rc, tc, bc) = (p.0 < c, p.0 >= w - c, p.1 < c, p.1 >= h - c);
            use ResizeDirection::*;
            let dir = if (t && lc) || (l && tc) {
                Some(NorthWest)
            } else if (t && rc) || (r && tc) {
                Some(NorthEast)
            } else if (b && lc) || (l && bc) {
                Some(SouthWest)
            } else if (b && rc) || (r && bc) {
                Some(SouthEast)
            } else if t {
                Some(North)
            } else if b {
                Some(South)
            } else if l {
                Some(West)
            } else if r {
                Some(East)
            } else {
                None
            };
            if let Some(d) = dir {
                return Hit::Resize(d);
            }
        }
        if p.1 >= STRIP_H && p.1 < TOP_H {
            for b in [Btn::Back, Btn::Forward, Btn::Reload] {
                if self.btn_rect(b).contains(p) {
                    return Hit::Button(b);
                }
            }
            for (pos, &tb) in self.toolbar_buttons.iter().enumerate() {
                if self.toolbar_btn_rect(pos).contains(p) {
                    return Hit::ToolbarButton(tb);
                }
            }
            let tl = self.toolbar_layout();
            if let Some((ir, _)) = tl.incognito
                && ir.contains(p)
            {
                return Hit::IncognitoBadge;
            }
            if let Some((acc, dis)) = tl.save_prompt {
                if acc.contains(p) {
                    return Hit::SavePromptAccept;
                }
                if dis.contains(p) {
                    return Hit::SavePromptDismiss;
                }
            }
            if let Some(dp) = tl.download_pill
                && dp.contains(p)
            {
                return Hit::DownloadPill;
            }
            if tl.site_info.contains(p) {
                return Hit::SiteInfo;
            }
            if let Some((sr, _)) = tl.sound_booster
                && sr.contains(p)
            {
                return Hit::SoundBooster;
            }
            if tl.field.contains(p) {
                return Hit::Address;
            }
            return Hit::Nothing;
        }
        if p.1 >= TOP_H {
            return Hit::Nothing;
        }
        for b in [Btn::NewTab, Btn::Min, Btn::Max, Btn::Close] {
            let r = if b == Btn::NewTab { self.new_tab_hit_rect() } else { self.btn_rect(b) };
            if r.contains(p) {
                return Hit::Button(b);
            }
        }
        if let Some(fid) = self.floating_tab
            && let Some((i, t)) = self.tabs.iter().filter(|t| !t.closing).enumerate().find(|(_, t)| t.id == fid)
            && self.tab_hit_rect(t, i == 0).contains(p)
        {
            if self.close_visible(t) && Self::tab_close_rect(t).contains(p) {
                return Hit::TabClose(t.id);
            }
            if self.tab_audio_visible(t) && Self::tab_audio_rect(t).contains(p) {
                return Hit::TabAudio(t.id);
            }
            return Hit::Tab(t.id);
        }
        for (i, t) in self.tabs.iter().filter(|t| !t.closing).enumerate() {
            if self.tab_hit_rect(t, i == 0).contains(p) {
                if self.close_visible(t) && Self::tab_close_rect(t).contains(p) {
                    return Hit::TabClose(t.id);
                }
                if self.tab_audio_visible(t) && Self::tab_audio_rect(t).contains(p) {
                    return Hit::TabAudio(t.id);
                }
                return Hit::Tab(t.id);
            }
        }
        // Пустое пространство полосы вкладок — справа от «+» до кнопок окна
        let nr = self.new_tab_hit_rect();
        if p.1 < STRIP_H && p.0 >= nr.x + nr.w && p.0 < w - 3.0 * CTRL_W {
            return Hit::Caption;
        }
        Hit::Nothing
    }

    fn close_visible(&self, t: &Tab) -> bool {
        !t.closing && (t.width.value > 72.0 || (t.id == self.active && t.width.value > 32.0))
    }

    /// Сбрасывает кратковременные hover/press-анимации панели перед открытием модального меню,
    /// чтобы их догорание не перестраивало GPU-пирамиду размытия на каждом кадре.
    pub fn snap_transient_hover(&mut self) {
        self.hover = Hit::Nothing;
        self.pressed = None;
        self.middle_pressed = None;
        self.field.hover.snap(0.0);
        self.site_info_hover.snap(0.0);
        self.site_info_press.snap(0.0);
        self.sound_booster_hover.snap(0.0);
        self.sound_booster_press.snap(0.0);
        self.incognito_hover.snap(0.0);
        self.incognito_press.snap(0.0);
        self.save_prompt_hover.snap(0.0);
        self.save_dismiss_hover.snap(0.0);
        self.download_pill_hover.snap(0.0);
        for a in &mut self.btn_hover {
            a.snap(0.0);
        }
        for a in &mut self.btn_press {
            a.snap(0.0);
        }
        for a in &mut self.tb_hover {
            a.snap(0.0);
        }
        for a in &mut self.tb_press {
            a.snap(0.0);
        }
        for t in &mut self.tabs {
            t.hover.snap(0.0);
            t.close_hover.snap(0.0);
            t.audio_hover.snap(0.0);
        }
    }

    // ─────────── Анимации ───────────

    /// Двигает все анимации на dt. Возвращает true, если нужен ещё кадр.
    pub fn step(&mut self, dt: f32) -> bool {
        let mut busy = false;
        let mut strip_busy = false;
        let target_w = self.tab_target_w();
        let active = self.active;
        let active_drag_id = self.dragging_tab_id();
        let hover = if self.has_field_drag() {
            Hit::Address
        } else if let Some(id) = active_drag_id {
            Hit::Tab(id)
        } else {
            self.hover
        };
        let pressed = self.pressed;
        let trace_enabled = self.tab_traces_enabled;
        let trace_limit = self.tab_trace_limit;

        // 1. Шаг анимаций вкладок
        for t in &mut self.tabs {
            let is_dragged = active_drag_id == Some(t.id) && !t.closing;
            t.width.target = if t.closing { 0.0 } else { target_w };
            t.open.target = if t.closing { 0.0 } else { 1.0 };
            if !t.closing {
                t.close_slot.set(if target_w > 72.0 || t.id == active { 1.0 } else { 0.0 });
            }
            t.hover.set(if !t.closing && matches!(hover, Hit::Tab(id) | Hit::TabClose(id) | Hit::TabAudio(id) if id == t.id) { 1.0 } else { 0.0 });
            t.close_hover.set(if !t.closing && hover == Hit::TabClose(t.id) { 1.0 } else { 0.0 });
            t.audio_hover.set(if !t.closing && hover == Hit::TabAudio(t.id) { 1.0 } else { 0.0 });
            t.active.set(if t.id == active && !t.closing { 1.0 } else { 0.0 });
            t.trace.set(trace_target_for(&self.visit_history, active, trace_enabled, trace_limit, t.id, t.closing));
            t.drag_lift.set(if is_dragged { 1.0 } else { 0.0 });
            let w_busy = t.width.step(dt);
            let o_busy = t.open.step(dt);
            let c_busy = t.close_slot.step(dt);
            let d_busy = if is_dragged {
                false
            } else {
                t.drag_offset.target = 0.0;
                t.drag_offset.step(dt)
            };
            strip_busy |= w_busy || o_busy || c_busy || d_busy;
            busy |= w_busy || o_busy || c_busy || d_busy;
            busy |= t.hover.step(dt);
            busy |= t.close_hover.step(dt);
            busy |= t.audio_hover.step(dt);
            busy |= t.active.step(dt);
            busy |= t.trace.step(dt);
            busy |= t.drag_lift.step(dt);
        }
        // 2. Убираем закрытые вкладки только после полного схлопывания в ноль — без скачка.
        //    WebView откладываем в `retired`, чтобы не тормозить кадр синхронным Close/DestroyWindow.
        let mut idx = 0;
        while idx < self.tabs.len() {
            let t = &self.tabs[idx];
            if t.closing
                && t.width.value == 0.0
                && t.width.velocity == 0.0
                && t.open.value == 0.0
                && t.open.velocity == 0.0
            {
                let tab = self.tabs.remove(idx);
                if self.floating_tab == Some(tab.id) {
                    self.floating_tab = None;
                }
                self.retired.push(tab.webview);
            } else {
                idx += 1;
            }
        }
        // 3. Раскладка позиций X по актуальному списку вкладок
        layout_tab_slots(&mut self.tabs);

        // 3.5. Поддержка активного перетаскивания (при ресайзе или изменении ширин вкладок)
        if let Some(mut drag) = self.tab_drag {
            let open_count = self.tabs.iter().filter(|t| !t.closing).count();
            let valid = open_count >= 2 && self.tabs.iter().any(|t| t.id == drag.id && !t.closing);
            if !valid {
                self.tab_drag = None;
                if drag.active && drag.reordered {
                    let open_ids = self.open_ids();
                    self.tab_order.on_tab_moved(drag.id, &open_ids);
                }
                if let Some(t) = self.tab_mut(drag.id) {
                    t.drag_offset.target = 0.0;
                }
            } else if drag.active {
                if apply_drag_to_strip(&mut self.tabs, &mut drag) {
                    self.tab_drag = Some(drag);
                    self.floating_tab = Some(drag.id);
                } else {
                    self.tab_drag = None;
                    if drag.reordered {
                        let open_ids = self.open_ids();
                        self.tab_order.on_tab_moved(drag.id, &open_ids);
                    }
                }
            }
        }
        if let Some(fid) = self.floating_tab
            && self.dragging_tab_id() != Some(fid)
        {
            let keep = self.tab(fid).is_some_and(|t| {
                !t.closing
                    && (t.drag_offset.value != 0.0
                        || t.drag_offset.velocity != 0.0
                        || t.drag_lift.value > 0.001)
            });
            if !keep {
                self.floating_tab = None;
            }
        }

        let ind_busy = self.step_indicator(dt, target_w);
        strip_busy |= ind_busy;
        busy |= ind_busy;

        for b in ALL_BTNS {
            let i = b as usize;
            self.btn_hover[i].set(if hover == Hit::Button(b) { 1.0 } else { 0.0 });
            self.btn_press[i].set(if pressed == Some(Hit::Button(b)) && hover == Hit::Button(b) { 1.0 } else { 0.0 });
            busy |= self.btn_hover[i].step(dt);
            busy |= self.btn_press[i].step(dt);
        }
        for tb in ToolbarButton::ALL {
            let i = tb.index();
            let visible = self.toolbar_buttons.contains(&tb);
            let is_hv = visible && hover == Hit::ToolbarButton(tb);
            let is_pr = visible && pressed == Some(Hit::ToolbarButton(tb)) && is_hv;
            self.tb_hover[i].set(if is_hv { 1.0 } else { 0.0 });
            self.tb_press[i].set(if is_pr { 1.0 } else { 0.0 });
            busy |= self.tb_hover[i].step(dt);
            busy |= self.tb_press[i].step(dt);
        }

        self.field.focus.set(if self.field.focused { 1.0 } else { 0.0 });
        self.field.hover.set(if matches!(hover, Hit::Address | Hit::SiteInfo | Hit::SoundBooster) { 1.0 } else { 0.0 });
        self.site_info_hover.set(if hover == Hit::SiteInfo { 1.0 } else { 0.0 });
        self.site_info_press.set(if pressed == Some(Hit::SiteInfo) && hover == Hit::SiteInfo { 1.0 } else { 0.0 });
        self.sound_booster_hover.set(if hover == Hit::SoundBooster { 1.0 } else { 0.0 });
        self.sound_booster_press.set(if pressed == Some(Hit::SoundBooster) && hover == Hit::SoundBooster { 1.0 } else { 0.0 });
        self.incognito_hover.set(if hover == Hit::IncognitoBadge { 1.0 } else { 0.0 });
        self.incognito_press.set(if pressed == Some(Hit::IncognitoBadge) && hover == Hit::IncognitoBadge { 1.0 } else { 0.0 });
        self.save_prompt_hover.set(if hover == Hit::SavePromptAccept { 1.0 } else { 0.0 });
        self.save_dismiss_hover.set(if hover == Hit::SavePromptDismiss { 1.0 } else { 0.0 });
        self.download_pill_hover.set(if hover == Hit::DownloadPill { 1.0 } else { 0.0 });
        busy |= self.field.focus.step(dt);
        busy |= self.field.hover.step(dt);
        busy |= self.site_info_hover.step(dt);
        busy |= self.site_info_press.step(dt);
        busy |= self.sound_booster_hover.step(dt);
        busy |= self.sound_booster_press.step(dt);
        busy |= self.incognito_hover.step(dt);
        busy |= self.incognito_press.step(dt);
        busy |= self.save_prompt_hover.step(dt);
        busy |= self.save_dismiss_hover.step(dt);
        busy |= self.download_pill_hover.step(dt);

        if !self.freeze_ambient && self.downloads_in_progress > 0 && self.downloads_progress.is_none() {
            self.download_indeterminate = (self.download_indeterminate + dt * 0.9).fract();
            busy = true;
        }

        // «Главная» — встроенная страница, открывается мгновенно: полоса загрузки ей ни к чему
        let loading = self.active_loading();
        self.load_vis.set(if loading { 1.0 } else { 0.0 });
        busy |= self.load_vis.step(dt);

        self.strip_busy = strip_busy;
        self.ui_busy = busy;

        if !self.freeze_ambient {
            busy |= self.load_vis.value > 0.001; // полоса загрузки бежит непрерывно
        }

        busy
    }

    /// Шаг метки активной вкладки (см. `Indicator`); раскладка вкладок на этот кадр уже
    /// посчитана. Возвращает true, если нужен ещё кадр.
    fn step_indicator(&mut self, dt: f32, target_w: f32) -> bool {
        let active = self.active;
        let mut open = self.tabs.iter().filter(|t| !t.closing).enumerate();
        let Some((i, t)) = open.find(|(_, t)| t.id == active) else { return false };
        // Центр вкладки сейчас (с учётом визуального смещения перетаскивания), его текущая скорость и итоговое положение
        let live = t.visual_x() + t.width.value.max(0.0) * 0.5;
        let mut live_vel = t.drag_offset.velocity;
        for tab in &self.tabs {
            if tab.id == active {
                live_vel += tab.width.velocity * 0.5;
                break;
            }
            live_vel += tab.width.velocity + TAB_GAP * tab.open.velocity;
        }
        let goal = TAB_X0 + i as f32 * (target_w + TAB_GAP) + target_w * 0.5;
        let ind = &mut self.ind;
        let mut busy = false;
        ind.half.set(((target_w - 24.0) * 0.5).clamp(0.0, IND_HALF));
        if ind.tab == 0 {
            // Первая вкладка — метка сразу на месте, без «полёта» из угла
            ind.half.snap(ind.half.target);
            ind.settle.snap(0.0);
            ind.left.snap(0.0);
            ind.right.snap(0.0);
        } else {
            busy |= ind.half.step(dt);
            if ind.tab != t.id {
                // Переход: метка продолжает с того места и с той скоростью, где была
                let (l0, r0) = ind.edges;
                let h = ind.half.value;
                // Компенсация раскладки начнёт гаснуть со следующего кадра с точно противоположной
                // скоростью — вместе с пружинами вкладок `live + settle` остаётся ровно на `goal`
                ind.settle.value = goal - live;
                ind.settle.velocity = -live_vel;
                ind.settle.target = 0.0;
                ind.left.value = l0 - (goal - h);
                ind.right.value = r0 - (goal + h);
                let rightward = goal > (l0 + r0) * 0.5;
                ind.left.omega = if rightward { IND_TRAIL } else { IND_LEAD };
                ind.right.omega = if rightward { IND_LEAD } else { IND_TRAIL };
                busy = true;
            } else {
                busy |= ind.settle.step(dt);
            }
        }
        ind.tab = t.id;
        busy |= ind.left.step(dt);
        busy |= ind.right.step(dt);
        let c = live + ind.settle.value;
        let h = ind.half.value;
        ind.edges = (c - h + ind.left.value, c + h + ind.right.value);
        busy
    }

    /// Снимает фокус с адресной строки, сохраняя набранный пользователем черновик на активной вкладке.
    pub fn blur_field(&mut self) {
        if !self.field.focused {
            return;
        }
        let dirty = self.field.dirty;
        let text = &self.field.text;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == self.active) {
            let prev = t.url_draft.take();
            t.url_draft = draft_after_blur(prev, text, dirty);
        }
        self.field.blur();
    }

    /// Сбрасывает черновик активной вкладки и снимает фокус с адресной строки (по Esc / переходу / «Главная»).
    pub fn revert_field(&mut self) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == self.active) {
            t.url_draft = None;
        }
        self.field.blur();
    }

    /// Возвращает текст для фокуса адресной строки и признак, что это уже начатый черновик.
    pub fn active_field_text_for_focus(&self) -> (String, bool) {
        let Some(t) = self.active_tab() else {
            return (String::new(), false);
        };
        if let Some(draft) = &t.url_draft {
            return (draft.clone(), true);
        }
        if is_home(&t.url) {
            (String::new(), false)
        } else {
            (t.url.clone(), false)
        }
    }

    /// Обновляет текст адресной строки (вне фокуса — черновик активной вкладки или её адрес).
    /// Без выделений памяти и с безопасным ограничением длины неактивного URL.
    pub fn sync_field_label(&mut self, fs: &mut FontSystem) {
        self.sync_sound_badge(fs);
        let s = self.scale;
        let text_left = self.field_text_left();
        let text_right = self.field_text_right();
        let active_id = self.active;
        let tabs = &self.tabs;
        let field = &mut self.field;
        if field.focused {
            field.label.set(fs, &field.text, s);
        } else {
            let display = tabs
                .iter()
                .find(|t| t.id == active_id)
                .map_or("", |t| unfocused_field_display(&t.url, t.url_draft.as_deref()));
            field.label.set(fs, display, s);
        }
        // Горизонтальная прокрутка, чтобы курсор был виден
        let inner = (text_right - text_left).max(16.0) * s;
        if field.focused {
            if !field.keep_scroll {
                let cx = field.label.caret_x(field.cursor);
                if cx - field.scroll > inner {
                    field.scroll = cx - inner;
                } else if cx < field.scroll {
                    field.scroll = cx;
                }
            }
            let max_scroll = (field.label.width() - inner).max(0.0);
            field.scroll = field.scroll.clamp(0.0, max_scroll);
        } else {
            field.scroll = 0.0;
        }
    }

    fn field_text_right(&self) -> f32 {
        let tl = self.toolbar_layout();
        let right = match tl.sound_booster {
            Some((sr, _)) => sr.x - 6.0,
            None => tl.field.x + tl.field.w - FIELD_PAD,
        };
        right.max(self.field_text_left() + 16.0)
    }

    fn field_max_scroll(&self) -> f32 {
        let inner = (self.field_text_right() - self.field_text_left()) * self.scale;
        (self.field.label.width() - inner).max(0.0)
    }

    /// Индекс символа (граница между символами) в поле по координате x
    pub fn field_index_at(&self, x: f32) -> usize {
        let s = self.scale;
        let local = (x - self.field_text_left()) * s + self.field.scroll;
        self.field.label.index_at(local)
    }

    /// Индекс символа под курсором (для выделения слова двойным кликом)
    pub fn field_char_index_at(&self, x: f32) -> usize {
        let s = self.scale;
        let local = (x - self.field_text_left()) * s + self.field.scroll;
        self.field.label.char_index_at(local)
    }

    pub fn has_field_drag(&self) -> bool {
        self.field_drag.is_some()
    }

    /// Завершает выделение мышкой в адресной строке. Возвращает `true`, если курсор реально тянули.
    pub fn end_field_drag(&mut self) -> bool {
        self.field_drag.take().is_some_and(|d| d.moved)
    }

    /// Обрабатывает нажатие ЛКМ в адресной строке (одиночный/двойной/тройной клик, Shift+клик и старт перетаскивания).
    pub fn begin_field_press(
        &mut self,
        fs: &mut FontSystem,
        x: f32,
        click_count: u8,
        shift: bool,
        was_focused: bool,
    ) {
        self.sync_field_label(fs);
        let px = x.clamp(self.field_text_left(), self.field_text_right());
        let mode = if !was_focused {
            let origin = self.field_index_at(px);
            FieldDragMode::UnfocusedPending { press_x: x, origin }
        } else if shift {
            let idx = self.field_index_at(px);
            self.field.extend_to(idx);
            FieldDragMode::Char { origin: self.field.anchor }
        } else if click_count == 2 {
            let ci = self.field_char_index_at(px);
            let (ws, we) = self.field.word_bounds_at(ci);
            self.field.select_range(ws, we);
            FieldDragMode::Word { anchor_start: ws, anchor_end: we }
        } else if click_count >= 3 {
            self.field.select_all();
            FieldDragMode::All
        } else {
            let idx = self.field_index_at(px);
            self.field.move_to(idx);
            FieldDragMode::Char { origin: idx }
        };
        self.field_drag = Some(FieldDrag { mode, press_x: x, moved: false });
    }

    /// Обновляет выделение текста в адресной строке при движении мыши.
    pub fn update_field_drag(&mut self, x: f32) -> bool {
        let Some(mut drag) = self.field_drag else { return false };
        if !self.field.focused {
            self.field_drag = None;
            return false;
        }
        let prev = (self.field.anchor, self.field.cursor);
        match drag.mode {
            FieldDragMode::UnfocusedPending { press_x, origin } => {
                if (x - press_x).abs() < FIELD_DRAG_THRESHOLD {
                    return false;
                }
                let idx = self.field_index_at(x);
                drag.mode = FieldDragMode::Char { origin };
                drag.moved = true;
                self.field.select_range(origin, idx);
            }
            FieldDragMode::Char { origin } => {
                let idx = self.field_index_at(x);
                self.field.select_range(origin, idx);
            }
            FieldDragMode::Word { anchor_start, anchor_end } => {
                let ci = self.field_char_index_at(x);
                let (ws, we) = self.field.word_bounds_at(ci);
                if ws < anchor_start {
                    self.field.select_range(anchor_end, ws);
                } else if we > anchor_end {
                    self.field.select_range(anchor_start, we);
                } else {
                    self.field.select_range(anchor_start, anchor_end);
                }
            }
            FieldDragMode::All => return false,
        }
        let changed = (self.field.anchor, self.field.cursor) != prev;
        if changed || (x - drag.press_x).abs() >= FIELD_DRAG_THRESHOLD {
            drag.moved = true;
        }
        self.field_drag = Some(drag);
        changed
    }

    /// Нужна ли горизонтальная автопрокрутка при выделении за пределами левого/правого края поля.
    pub fn needs_field_autoscroll(&self, cursor_x: f32) -> bool {
        let Some(drag) = self.field_drag else { return false };
        if !self.field.focused
            || matches!(drag.mode, FieldDragMode::All | FieldDragMode::UnfocusedPending { .. })
        {
            return false;
        }
        let left = self.field_text_left();
        let right = self.field_text_right();
        let max_scroll = self.field_max_scroll();
        let len = self.field.text.len();
        match drag.mode {
            FieldDragMode::Char { .. } => {
                (cursor_x < left && (self.field.scroll > 0.0 || self.field.cursor > 0))
                    || (cursor_x > right && (self.field.scroll < max_scroll || self.field.cursor < len))
            }
            FieldDragMode::Word { .. } => {
                let sel_min = self.field.anchor.min(self.field.cursor);
                let sel_max = self.field.anchor.max(self.field.cursor);
                (cursor_x < left && (self.field.scroll > 0.0 || sel_min > 0))
                    || (cursor_x > right && (self.field.scroll < max_scroll || sel_max < len))
            }
            FieldDragMode::All | FieldDragMode::UnfocusedPending { .. } => false,
        }
    }

    /// Плавная горизонтальная прокрутка длинного текста при удержании мыши за краем адресной строки.
    pub fn step_field_autoscroll(&mut self, cursor_x: f32, dt: f32) -> bool {
        if !self.needs_field_autoscroll(cursor_x) {
            return false;
        }
        let left = self.field_text_left();
        let right = self.field_text_right();
        let s = self.scale;
        let max_scroll = self.field_max_scroll();
        if cursor_x < left {
            let overshoot = (left - cursor_x).clamp(1.0, 160.0);
            let delta = (180.0 + overshoot * 6.0) * s * dt;
            self.field.scroll = (self.field.scroll - delta).max(0.0);
            let probe_x = if self.field.scroll <= 0.0 { f32::NEG_INFINITY } else { left };
            self.update_field_drag(probe_x);
        } else if cursor_x > right {
            let overshoot = (cursor_x - right).clamp(1.0, 160.0);
            let delta = (180.0 + overshoot * 6.0) * s * dt;
            self.field.scroll = (self.field.scroll + delta).min(max_scroll);
            let probe_x = if self.field.scroll >= max_scroll { f32::INFINITY } else { right };
            self.update_field_drag(probe_x);
        }
        self.needs_field_autoscroll(cursor_x)
    }

    pub fn caret_visible(&self) -> bool {
        self.field.focused && (self.field.blink_epoch.elapsed().as_millis() / 530) % 2 == 0
    }

    // ─────────── Отрисовка ───────────

    pub fn build<'a>(
        &'a self,
        time: f32,
        bg: &mut Vec<Quad>,
        fg: &mut Vec<Quad>,
        texts: &mut Vec<Text<'a>>,
        fbg: &mut Vec<Quad>,
        ffg: &mut Vec<Quad>,
        ftexts: &mut Vec<Text<'a>>,
    ) {
        let s = self.scale;
        let (w, h) = self.size;
        let pal = self.chrome_palette();

        // Панель инструментов (без лишней перезаливки области под WebView2) и тонкая рамка вокруг страницы
        bg.push(Quad::new(R { x: 0.0, y: STRIP_H, w, h: TOOLBAR_H }.px(s), pal.toolbar_bg, 0.0));
        let (px, py, pw, ph) = self.page_rect();
        if !self.maximized {
            let side_h = (h - TOP_H).max(0.0);
            if side_h > 0.0 {
                bg.push(Quad::new(R { x: 0.0, y: TOP_H, w: PAD, h: side_h }.px(s), pal.toolbar_bg, 0.0));
                bg.push(Quad::new(R { x: (w - PAD).max(0.0), y: TOP_H, w: PAD, h: side_h }.px(s), pal.toolbar_bg, 0.0));
            }
            if pw > 0.0 {
                bg.push(Quad::new(R { x: px, y: (h - PAD).max(TOP_H), w: pw, h: PAD }.px(s), pal.toolbar_bg, 0.0));
            }
        }
        // Подложка области страницы (видна, пока новая вкладка WebView2 встаёт в размер)
        bg.push(Quad::new(R { x: px, y: py, w: pw, h: ph }.px(s), pal.page_bg, 0.0));

        // Вкладки: перетаскиваемую (или доезжающую в слот) рисуем отдельным слоем поверх остальных
        let floating_id = self.floating_tab.filter(|&id| self.tabs.iter().any(|t| t.id == id && !t.closing));
        for t in &self.tabs {
            if Some(t.id) == floating_id {
                continue;
            }
            self.build_tab(
                TabVisual {
                    r: Self::tab_rect(t),
                    vis: t.open.value.clamp(0.0, 1.0),
                    hover: t.hover.value,
                    active: t.active.value,
                    close_slot: t.close_slot.value,
                    close_hover: t.close_hover.value,
                    show_audio: self.tab_audio_visible(t),
                    audio_hover: t.audio_hover.value,
                    audible: t.audible,
                    site_muted: t.site_muted,
                    volume: t.volume,
                    trace: t.trace.value,
                    lift: t.drag_lift.value,
                    label: &t.label,
                },
                bg,
                fg,
                texts,
            );
        }
        if let Some(fid) = floating_id
            && let Some(t) = self.tab(fid)
        {
            self.build_tab(
                TabVisual {
                    r: Self::tab_rect(t),
                    vis: t.open.value.clamp(0.0, 1.0),
                    hover: t.hover.value,
                    active: t.active.value,
                    close_slot: t.close_slot.value,
                    close_hover: t.close_hover.value,
                    show_audio: self.tab_audio_visible(t),
                    audio_hover: t.audio_hover.value,
                    audible: t.audible,
                    site_muted: t.site_muted,
                    volume: t.volume,
                    trace: t.trace.value,
                    lift: t.drag_lift.value,
                    label: &t.label,
                },
                fbg,
                ffg,
                ftexts,
            );
        }

        // Метка активной вкладки. По вертикали — ровно по пикселям экрана (иначе
        // двухпиксельная полоска расплывается на три полупрозрачных ряда), по горизонтали
        // края сглажены: едет плавно, с долями пикселя.
        let (l, r) = self.ind.edges;
        if r - l > 0.5 {
            let y = ((TAB_Y + TAB_H - 3.0) * s).round();
            let h = (2.0 * s).round().max(1.0);
            let ind_fg: &mut Vec<Quad> = if floating_id == Some(self.active) { ffg } else { fg };
            ind_fg.push(Quad::new([l * s, y, (r - l) * s, h], pal.accent, h * 0.5));
        }

        // Кнопки
        for b in ALL_BTNS {
            let r = self.btn_rect(b);
            let i = b as usize;
            let hv = self.btn_hover[i].value;
            let pr = self.btn_press[i].value;
            let (radius, hover_c) = match b {
                Btn::Close => (0.0, theme::CLOSE_RED),
                Btn::Min | Btn::Max => (0.0, theme::HOVER),
                _ => (8.0, theme::HOVER),
            };
            if hv > 0.001 {
                let c = mix(with_alpha(hover_c, hv), theme::PRESS, pr * 0.6);
                bg.push(Quad::new(r.px(s), c, radius * s));
            }
            let icon = match b {
                Btn::Back => &self.ic_back,
                Btn::Forward => &self.ic_fwd,
                Btn::Reload if self.active_loading() => &self.ic_stop,
                Btn::Reload => &self.ic_reload,
                Btn::NewTab => &self.ic_add,
                Btn::Min => &self.ic_min,
                Btn::Max if self.maximized => &self.ic_restore,
                Btn::Max => &self.ic_max,
                Btn::Close => &self.ic_close,
            };
            let ic = if b == Btn::Close {
                mix(theme::TEXT_DIM, [1.0; 4], hv)
            } else {
                mix(theme::TEXT_DIM, theme::TEXT, hv)
            };
            self.icon(icon, r, ic, texts);
        }

        // Настраиваемые кнопки справа от адресной строки
        for (pos, &tb) in self.toolbar_buttons.iter().enumerate() {
            let r = self.toolbar_btn_rect(pos);
            let i = tb.index();
            let hv = self.tb_hover[i].value;
            let pr = self.tb_press[i].value;
            if hv > 0.001 {
                let c = mix(with_alpha(theme::HOVER, hv), theme::PRESS, pr * 0.6);
                bg.push(Quad::new(r.px(s), c, 8.0 * s));
            }
            let (ic, dot) = match tb {
                ToolbarButton::Downloads if self.downloads_active > 0 => {
                    let c = if self.downloads_in_progress == 0 {
                        [0.95, 0.74, 0.34, 1.0]
                    } else {
                        mix(theme::ACCENT, [1.0; 4], hv * 0.35)
                    };
                    (c, false)
                }
                ToolbarButton::Downloads if self.downloads_unseen => {
                    (mix(theme::ACCENT, [1.0; 4], hv * 0.35), true)
                }
                ToolbarButton::Passwords if self.passwords_matched || self.save_prompt_text.is_some() => {
                    (mix(theme::ACCENT, [1.0; 4], hv * 0.35), true)
                }
                ToolbarButton::Passwords if self.passwords_unlocked => {
                    (mix(theme::TEXT, [1.0; 4], hv * 0.3), false)
                }
                ToolbarButton::SitePermissions if self.site_perm_pending => {
                    (mix(theme::ACCENT, [1.0; 4], hv * 0.35), true)
                }
                ToolbarButton::SitePermissions if self.site_perms_active => {
                    (mix(theme::TEXT, [1.0; 4], hv * 0.3), true)
                }
                _ => (mix(theme::TEXT_DIM, theme::TEXT, hv), false),
            };
            self.icon(&self.tb_icons[i], r, ic, texts);
            if tb == ToolbarButton::Downloads && self.downloads_active > 0 {
                let bw = r.w - 8.0;
                let bx = r.x + 4.0;
                let by = r.y + r.h - 4.0;
                let bh = 2.5;
                fg.push(Quad::new(R { x: bx, y: by, w: bw, h: bh }.px(s), [1.0, 1.0, 1.0, 0.14], 1.25 * s));
                let col = if self.downloads_in_progress == 0 {
                    [0.95, 0.74, 0.34, 1.0]
                } else {
                    theme::ACCENT
                };
                if let Some(p) = self.downloads_progress {
                    let fw = (bw * p.clamp(0.0, 1.0)).max(3.0);
                    fg.push(Quad::new(R { x: bx, y: by, w: fw, h: bh }.px(s), col, 1.25 * s));
                } else {
                    let sw = bw * 0.42;
                    let sx = bx + (bw - sw) * (0.5 - 0.5 * (self.download_indeterminate * std::f32::consts::TAU).cos());
                    fg.push(Quad::new(R { x: sx, y: by, w: sw, h: bh }.px(s), col, 1.25 * s));
                }
            }
            if dot {
                let d = 5.0;
                fg.push(Quad::new(
                    R { x: r.x + r.w - 8.0, y: r.y + 5.0, w: d, h: d }.px(s),
                    theme::ACCENT,
                    d * 0.5 * s,
                ));
            }
        }

        let tl = self.toolbar_layout();

        // Компактная пилюля прогресса загрузки (когда кнопка «Загрузки» не закреплена на панели)
        if let Some(dp) = tl.download_pill {
            let hv = self.download_pill_hover.value;
            let active = self.downloads_active > 0;
            let paused = active && self.downloads_in_progress == 0;
            let accent_col = if paused {
                [0.95, 0.74, 0.34, 1.0]
            } else if active {
                theme::ACCENT
            } else {
                [0.40, 0.84, 0.58, 1.0]
            };
            let bg_c = mix(with_alpha(accent_col, 0.16), with_alpha(accent_col, 0.28), hv);
            let brd_c = mix(with_alpha(accent_col, 0.38), with_alpha(accent_col, 0.72), hv);
            bg.push(Quad::new(dp.px(s), bg_c, 8.0 * s).with_border(1.0 * s, brd_c));

            let icon_r = R { x: dp.x + 4.0, y: dp.y, w: 20.0, h: dp.h };
            self.icon(&self.download_pill_icon, icon_r, accent_col, texts);

            let lx = (dp.x + 25.0) * s;
            let ly = (dp.y + dp.h * 0.5) * s - self.download_pill_label.line_h() * 0.5;
            texts.push(Text {
                label: &self.download_pill_label,
                x: lx,
                y: ly,
                clip: dp.px(s).into_clip(),
                color: mix(theme::TEXT, [1.0; 4], hv * 0.25),
            });

            if active {
                let bx = dp.x + 6.0;
                let bw = (dp.w - 12.0).max(12.0);
                let by = dp.y + dp.h - 3.5;
                let bh = 2.0;
                fg.push(Quad::new(R { x: bx, y: by, w: bw, h: bh }.px(s), [1.0, 1.0, 1.0, 0.12], 1.0 * s));
                if let Some(p) = self.downloads_progress {
                    let fw = (bw * p.clamp(0.0, 1.0)).max(4.0);
                    fg.push(Quad::new(R { x: bx, y: by, w: fw, h: bh }.px(s), accent_col, 1.0 * s));
                } else {
                    let sw = bw * 0.35;
                    let sx = bx + (bw - sw) * (0.5 - 0.5 * (self.download_indeterminate * std::f32::consts::TAU).cos());
                    fg.push(Quad::new(R { x: sx, y: by, w: sw, h: bh }.px(s), accent_col, 1.0 * s));
                }
            }
        }

        // Нативная плашка «Сохранить / Обновить пароль» в панели инструментов
        if let Some((acc, dis)) = tl.save_prompt {
            let ahv = self.save_prompt_hover.value;
            let abg = mix(with_alpha(theme::ACCENT_DIM, 0.58), with_alpha(theme::ACCENT_DIM, 0.92), ahv);
            let abrd = mix(with_alpha(theme::ACCENT, 0.42), with_alpha(theme::ACCENT, 0.80), ahv);
            bg.push(Quad::new(acc.px(s), abg, 8.0 * s).with_border(1.0 * s, abrd));
            let lx = (acc.x + acc.w * 0.5) * s - self.save_prompt_label.width() * 0.5;
            let ly = (acc.y + acc.h * 0.5) * s - self.save_prompt_label.line_h() * 0.5;
            texts.push(Text {
                label: &self.save_prompt_label,
                x: lx,
                y: ly,
                clip: acc.px(s).into_clip(),
                color: mix(theme::TEXT, [1.0; 4], ahv * 0.3),
            });

            let dhv = self.save_dismiss_hover.value;
            let dbg = mix(theme::FIELD_BG, with_alpha(theme::HOVER, 1.6), dhv);
            bg.push(Quad::new(dis.px(s), dbg, 8.0 * s).with_border(1.0 * s, [1.0, 1.0, 1.0, 0.08]));
            self.icon(&self.ic_tab_close, dis, mix(theme::TEXT_DIM, theme::TEXT, dhv), texts);
        }

        // Значок «Инкогнито» справа от адресной строки
        if let Some((ir, show_text)) = tl.incognito {
            let hv = self.incognito_hover.value;
            let pr = self.incognito_press.value;
            let open_boost = if self.incognito_info_open { 1.0 } else { 0.0 };
            let active_k = hv.max(open_boost);
            let base_bg = with_alpha(pal.accent_dim, 0.44);
            let hot_bg = with_alpha(pal.accent_dim, 0.80);
            let bg_c = mix(mix(base_bg, hot_bg, active_k), theme::PRESS, pr * 0.35);
            let brd_c = mix(with_alpha(pal.accent, 0.34), with_alpha(pal.accent, 0.78), active_k);
            bg.push(Quad::new(ir.px(s), bg_c, 8.0 * s).with_border(1.0 * s, brd_c));

            let ic_col = mix(pal.accent, [1.0; 4], active_k * 0.35);
            if show_text {
                let icon_r = R { x: ir.x + 5.0, y: ir.y, w: 20.0, h: ir.h };
                self.icon(&self.incognito_icon, icon_r, ic_col, texts);
                let lx = (ir.x + 26.0) * s;
                let ly = (ir.y + ir.h * 0.5) * s - self.incognito_label.line_h() * 0.5;
                texts.push(Text {
                    label: &self.incognito_label,
                    x: lx,
                    y: ly,
                    clip: ir.px(s).into_clip(),
                    color: mix(theme::TEXT, [1.0; 4], active_k * 0.25),
                });
            } else {
                self.icon(&self.incognito_icon, ir, ic_col, texts);
            }
        }

        // Адресная строка
        let f = &self.field;
        let fr = tl.field;
        let fbg = mix(mix(pal.field_bg, pal.tab_hover, f.hover.value * 0.5), pal.field_bg_focus, f.focus.value);
        let idle_border = if self.incognito { with_alpha(pal.accent_dim, 0.38) } else { with_alpha(pal.accent_dim, 0.0) };
        let border = mix(idle_border, pal.accent_dim, f.focus.value);
        bg.push(Quad::new(fr.px(s), fbg, 10.0 * s).with_border(1.0 * s, border));

        // Кнопка сведений о странице (замок / предупреждение / инфо) внутри адресной строки слева
        {
            let sr = tl.site_info;
            let hv = self.site_info_hover.value;
            let pr = self.site_info_press.value;
            if self.site_perm_pending {
                let c = mix(with_alpha(theme::ACCENT_DIM, 0.58), with_alpha(theme::ACCENT_DIM, 0.90), hv);
                bg.push(
                    Quad::new(sr.px(s), c, 7.0 * s)
                        .with_border(1.0 * s, with_alpha(theme::ACCENT, 0.65)),
                );
            } else if self.site_info_open {
                bg.push(Quad::new(sr.px(s), with_alpha(theme::ACCENT_DIM, 0.50), 7.0 * s));
            } else if hv > 0.001 {
                let c = mix(with_alpha(theme::HOVER, hv * 1.45), theme::PRESS, pr * 0.6);
                bg.push(Quad::new(sr.px(s), c, 7.0 * s));
            }
            let (ic_lab, ic_col) = match self.site_icon {
                SiteIconKind::Secure => {
                    let base = if self.site_perm_pending || self.site_info_open {
                        theme::ACCENT
                    } else {
                        theme::TEXT_DIM
                    };
                    (&self.ic_lock, mix(base, theme::TEXT, hv * 0.7))
                }
                SiteIconKind::Insecure => (
                    &self.ic_warn,
                    mix([0.95, 0.74, 0.34, 1.0], [1.0, 0.86, 0.55, 1.0], hv),
                ),
                SiteIconKind::CertError => (
                    &self.ic_warn,
                    mix([0.96, 0.42, 0.48, 1.0], [1.0, 0.65, 0.68, 1.0], hv),
                ),
                SiteIconKind::Internal | SiteIconKind::LocalFile => {
                    let base = if self.site_info_open { theme::ACCENT } else { theme::TEXT_FAINT };
                    (&self.ic_info, mix(base, theme::TEXT_DIM, hv))
                }
            };
            self.icon(ic_lab, sr, ic_col, texts);
            if self.site_perms_active || self.site_perm_pending {
                let d = 4.5;
                fg.push(Quad::new(
                    R { x: sr.x + sr.w - 6.0, y: sr.y + 2.5, w: d, h: d }.px(s),
                    theme::ACCENT,
                    d * 0.5 * s,
                ));
            }
        }

        // Кнопка усилителя звука справа внутри адресной строки
        if let Some((sr, show_text)) = tl.sound_booster {
            let active_tab = self.active_tab();
            let vol = active_tab.map_or(VOLUME_DEFAULT, |t| clamp_volume(t.volume));
            let audible = active_tab.is_some_and(|t| t.audible);
            let site_muted = active_tab.is_some_and(|t| t.site_muted);
            let hv = self.sound_booster_hover.value;
            let pr = self.sound_booster_press.value;
            let muted = site_muted || vol == 0;
            let boosted = !muted && vol > VOLUME_DEFAULT;
            let accent_col = crate::sound_booster_ui::volume_accent_color(vol, site_muted);

            if muted {
                let c = mix(with_alpha(accent_col, 0.18), with_alpha(accent_col, 0.34), hv.max(if self.sound_booster_open { 0.8 } else { 0.0 }));
                bg.push(Quad::new(sr.px(s), c, 7.0 * s).with_border(1.0 * s, with_alpha(accent_col, 0.45)));
            } else if boosted || self.sound_booster_open {
                let base = if boosted { with_alpha(accent_col, 0.18) } else { with_alpha(theme::ACCENT_DIM, 0.50) };
                let hot = with_alpha(accent_col, 0.34);
                let c = mix(mix(base, hot, hv), theme::PRESS, pr * 0.4);
                bg.push(
                    Quad::new(sr.px(s), c, 7.0 * s)
                        .with_border(1.0 * s, with_alpha(accent_col, if boosted { 0.52 } else { 0.42 })),
                );
            } else if hv > 0.001 {
                let c = mix(with_alpha(theme::HOVER, hv * 1.45), theme::PRESS, pr * 0.6);
                bg.push(Quad::new(sr.px(s), c, 7.0 * s));
            }

            let ic_lab = if muted {
                &self.ic_vol_mute
            } else if vol <= 50 {
                &self.ic_vol_low
            } else {
                &self.ic_vol_high
            };
            let ic_col = if muted || boosted || self.sound_booster_open {
                mix(accent_col, [1.0; 4], hv * 0.25)
            } else if audible {
                mix(theme::ACCENT, theme::TEXT, hv * 0.35)
            } else {
                mix(theme::TEXT_DIM, theme::TEXT, hv)
            };

            if show_text {
                let ic_r = R { x: sr.x + 4.0, y: sr.y, w: 18.0, h: sr.h };
                self.icon(ic_lab, ic_r, ic_col, texts);
                let lx = (sr.x + 23.0) * s;
                let ly = (sr.y + sr.h * 0.5) * s - self.sound_badge_label.line_h() * 0.5;
                texts.push(Text {
                    label: &self.sound_badge_label,
                    x: lx,
                    y: ly,
                    clip: sr.px(s).into_clip(),
                    color: if muted || boosted {
                        mix(accent_col, theme::TEXT, 0.35 + hv * 0.3)
                    } else {
                        mix(theme::TEXT_DIM, theme::TEXT, 0.5 + hv * 0.5)
                    },
                });
            } else {
                self.icon(ic_lab, sr, ic_col, texts);
                if audible && !muted && !boosted {
                    let d = 4.5;
                    fg.push(Quad::new(
                        R { x: sr.x + sr.w - 6.0, y: sr.y + 2.5, w: d, h: d }.px(s),
                        [0.40, 0.84, 0.58, 1.0],
                        d * 0.5 * s,
                    ));
                }
            }
        }

        let text_left = self.field_text_left();
        let text_right = self.field_text_right();
        let text_x = text_left * s - f.scroll;
        let lh = f.label.line_h();
        let ty = (fr.y + fr.h * 0.5) * s - lh * 0.5;
        let clip = [(text_left - 2.0) * s, fr.y * s, (text_right + 2.0) * s, (fr.y + fr.h) * s];
        let has_draft = self.active_tab().is_some_and(|t| t.url_draft.is_some());
        let placeholder = !f.focused && !has_draft && self.active_tab().is_none_or(|t| is_home(&t.url));
        if f.focused
            && let Some(sel) = f.selection_range()
        {
            let x0 = text_x + f.label.caret_x(sel.start) - 1.0 * s;
            let x1 = text_x + f.label.caret_x(sel.end) + 1.0 * s;
            let vis_l = x0.max(clip[0]);
            let vis_r = x1.min(clip[2]);
            if vis_r > vis_l {
                bg.push(Quad::new([vis_l, ty + lh * 0.12, vis_r - vis_l, lh * 0.8], pal.accent_dim, 3.0 * s));
            }
        }
        texts.push(Text {
            label: &f.label,
            x: text_x,
            y: ty,
            clip,
            color: if placeholder { theme::TEXT_FAINT } else { theme::TEXT },
        });
        if self.caret_visible() && !f.has_selection() {
            let cx = (text_x + f.label.caret_x(f.cursor)).round();
            let cw = (1.5 * s).max(1.0);
            if cx + cw >= clip[0] && cx <= clip[2] {
                fg.push(Quad::new([cx, ty + lh * 0.15, cw, lh * 0.7], pal.accent, 0.5 * s));
            }
        }

        // Полоса загрузки: мягкий бегущий блик по нижнему краю панели
        let lv = self.load_vis.value;
        if lv > 0.001 && !self.freeze_ambient {
            let (px, _, pw, _) = self.page_rect();
            let y = TOP_H - 2.0;
            let seg = pw * 0.35;
            let pos = px - seg + ((time * 0.75) % 1.0) * (pw + seg);
            let c = with_alpha(theme::ACCENT, lv);
            let c0 = with_alpha(theme::ACCENT, 0.0);
            let x0 = pos.max(px);
            let mid = pos + seg * 0.5;
            let x1 = (pos + seg).min(px + pw);
            if mid > x0 {
                fg.push(Quad::gradient(R { x: x0, y, w: mid - x0, h: 2.0 }.px(s), c0, c));
            }
            if x1 > mid {
                fg.push(Quad::gradient(R { x: mid, y, w: x1 - mid, h: 2.0 }.px(s), c, c0));
            }
        }
    }

    fn build_tab<'a>(&'a self, tv: TabVisual<'a>, bg: &mut Vec<Quad>, fg: &mut Vec<Quad>, texts: &mut Vec<Text<'a>>) {
        let s = self.scale;
        let pal = self.chrome_palette();
        let r = tv.r;
        if r.w < 0.25 {
            return;
        }
        let vis = tv.vis.clamp(0.0, 1.0);
        let lift = tv.lift.clamp(0.0, 1.0) * vis;
        if lift > 0.001 {
            // Мягкая тень под приподнятой перетаскиваемой вкладкой — остаётся в пределах полосы вкладок
            let s2 = R { x: r.x - 5.0, y: r.y - 1.0, w: r.w + 10.0, h: r.h + 5.0 };
            let s1 = R { x: r.x - 2.0, y: r.y - 1.0, w: r.w + 4.0, h: r.h + 3.0 };
            bg.push(Quad::new(s2.px(s), [0.0, 0.0, 0.0, 0.14 * lift], 11.0 * s));
            bg.push(Quad::new(s1.px(s), [0.0, 0.0, 0.0, 0.24 * lift], 9.5 * s));
        }
        let (bg_c, under) = tab_bg_colors_with_palette(pal, tv.hover, tv.active, vis);
        if bg_c[3] > 0.001 {
            let mut q = Quad::new(r.px(s), bg_c, 8.0 * s);
            if lift > 0.001 {
                q = q.with_border(1.0 * s, with_alpha(pal.accent_dim, 0.55 * lift));
            }
            bg.push(q);
        }

        let right_pad = 10.0 + 20.0 * tv.close_slot;
        let tx = if tv.show_audio { r.x + 28.0 } else { r.x + 12.0 };
        let text_right = r.x + r.w - right_pad;

        if tv.show_audio {
            let ar = Self::tab_audio_rect_for(r);
            let vol = clamp_volume(tv.volume);
            let muted = tv.site_muted || vol == 0;
            let hv_a = tv.audio_hover * vis;
            if hv_a > 0.001 {
                fg.push(Quad::new(ar.px(s), with_alpha(theme::HOVER, hv_a * 1.5), 6.0 * s));
            }
            let ic_lab = if muted {
                &self.ic_tab_vol_mute
            } else if vol <= 50 {
                &self.ic_tab_vol_low
            } else {
                &self.ic_tab_vol_high
            };
            let base_col = if muted {
                [0.96, 0.42, 0.48, 1.0]
            } else if vol > 300 {
                [0.97, 0.68, 0.34, 1.0]
            } else if vol > VOLUME_DEFAULT || tv.audible {
                pal.accent
            } else {
                theme::TEXT_DIM
            };
            self.icon(ic_lab, ar, with_alpha(mix(base_col, theme::TEXT, tv.audio_hover * 0.35), vis), texts);
        }
        let avail_w = text_right - tx;
        if avail_w > 0.5 {
            let text_a = vis * (avail_w / 10.0).clamp(0.0, 1.0);
            if text_a > 0.001 {
                let lh = tv.label.line_h();
                let ty = (r.y + r.h * 0.5) * s - lh * 0.5;
                let tc = mix(theme::TEXT_DIM, theme::TEXT, tv.active.max(tv.hover * 0.6));
                texts.push(Text {
                    label: tv.label,
                    x: tx * s,
                    y: ty,
                    clip: [tx * s, r.y * s, text_right * s, (r.y + r.h) * s],
                    color: with_alpha(tc, text_a),
                });
                // Затухание текста у правого края — строго внутри [tx, text_right]
                if let Some((fr, fade_a)) = tab_text_fade(r, tx, text_right, tv.label.width() / s) {
                    fg.push(Quad::gradient(
                        fr.px(s),
                        [under[0], under[1], under[2], 0.0],
                        [under[0], under[1], under[2], fade_a],
                    ));
                }
            }
        }

        let close_fit = tab_close_fit(r.w) * tv.close_slot * vis;
        if close_fit > 0.001 {
            let cr = Self::tab_close_rect_for(r);
            let hover_a = tv.close_hover * close_fit;
            if hover_a > 0.001 {
                fg.push(Quad::new(cr.px(s), with_alpha(theme::HOVER, hover_a * 1.4), 6.0 * s));
            }
            let ca = tv.active.max(tv.hover) * close_fit;
            if ca > 0.001 {
                self.icon(
                    &self.ic_tab_close,
                    cr,
                    with_alpha(mix(theme::TEXT_DIM, theme::TEXT, tv.close_hover), ca),
                    texts,
                );
            }
        }

        // Последовательное угасание недавних вкладок: верхняя центральная линия 95% ширины плитки.
        // Рисуем в конце вкладки — поверх градиента затухания длинного заголовка и ховера крестика,
        // чтобы градиент не прорезал линию пополам.
        let trace_a = tv.trace * vis;
        if trace_a > 0.001
            && let Some(tr) = tab_trace_rect(r)
        {
            let y = (tr.y * s).round();
            let h = (tr.h * s).round().max(1.0);
            fg.push(Quad::new(
                [tr.x * s, y, tr.w * s, h],
                with_alpha(self.tab_trace_color, trace_a),
                h * 0.5,
            ));
        }
    }

    fn icon<'a>(&self, label: &'a Label, r: R, color: Rgba, texts: &mut Vec<Text<'a>>) {
        let s = self.scale;
        let x = (r.x + r.w * 0.5) * s - label.width() * 0.5;
        let y = (r.y + r.h * 0.5) * s - label.line_h() * 0.5;
        texts.push(Text { label, x, y, clip: r.px(s).into_clip(), color });
    }
}

struct TabVisual<'a> {
    r: R,
    vis: f32,
    hover: f32,
    active: f32,
    close_slot: f32,
    close_hover: f32,
    show_audio: bool,
    audio_hover: f32,
    audible: bool,
    site_muted: bool,
    volume: u32,
    trace: f32,
    lift: f32,
    label: &'a Label,
}

fn layout_tab_slots<T: StripTab>(tabs: &mut [T]) {
    let mut x = TAB_X0;
    for t in tabs.iter_mut() {
        t.set_slot_x(x);
        x += tab_slot_advance(t.width_val(), t.open_val());
    }
}

/// Переводит индекс среди открытых вкладок (`0..=open_count`) в индекс вставки в `tabs`
/// (с учётом ещё схлопывающихся закрытых вкладок). Вставляет сразу после левого открытого
/// соседа, чтобы возвращённая вкладка плавно раскрывалась прямо со своего итогового левого края.
fn vec_index_for_open_index_in<T: StripTab>(tabs: &[T], open_idx: usize) -> usize {
    if open_idx == 0 {
        return 0;
    }
    let mut seen_open = 0usize;
    for (i, t) in tabs.iter().enumerate() {
        if !t.closing() {
            seen_open += 1;
            if seen_open == open_idx {
                return i + 1;
            }
        }
    }
    tabs.len()
}

fn swap_tabs_preserving_visual<T: StripTab>(tabs: &mut [T], a: usize, b: usize) {
    if a == b {
        return;
    }
    let mut old_vis: Vec<f32> = tabs.iter().map(StripTab::visual_x).collect();
    tabs.swap(a, b);
    old_vis.swap(a, b);
    layout_tab_slots(tabs);
    for (t, old_x) in tabs.iter_mut().zip(old_vis) {
        let new_off = old_x - t.slot_x();
        let spring = t.drag_offset_mut();
        if (new_off - spring.value).abs() > 1e-5 {
            spring.value = new_off;
            spring.target = 0.0;
        }
    }
}

fn apply_drag_to_strip<T: StripTab>(tabs: &mut [T], drag: &mut TabDrag) -> bool {
    let open_indices: Vec<usize> = tabs.iter().enumerate().filter_map(|(i, t)| (!t.closing()).then_some(i)).collect();
    if open_indices.len() < 2 {
        return false;
    }
    let Some(mut pos) = open_indices.iter().position(|&i| tabs[i].id() == drag.id) else {
        return false;
    };
    let drag_w = tabs[open_indices[pos]].width_val().max(0.0);
    let first_open = &tabs[*open_indices.first().unwrap()];
    let last_open = &tabs[*open_indices.last().unwrap()];
    let min_x = first_open.slot_x();
    let max_x = (last_open.slot_x() + last_open.width_val().max(0.0) - drag_w).max(min_x);
    let eff_grab = drag.grab_offset.clamp(0.0, drag_w);
    let drag_x = (drag.cursor_x - eff_grab).clamp(min_x, max_x);

    for _ in 0..open_indices.len() {
        let cur_idx = open_indices[pos];
        if pos + 1 < open_indices.len() {
            let right_idx = open_indices[pos + 1];
            let right = &tabs[right_idx];
            let threshold = right.slot_x() + right.width_val().max(0.0) * TAB_SWAP_OVERLAP;
            if drag_x + drag_w > threshold {
                swap_tabs_preserving_visual(tabs, cur_idx, right_idx);
                pos += 1;
                drag.reordered = true;
                continue;
            }
        }
        if pos > 0 {
            let left_idx = open_indices[pos - 1];
            let left = &tabs[left_idx];
            let threshold = left.slot_x() + left.width_val().max(0.0) * (1.0 - TAB_SWAP_OVERLAP);
            if drag_x < threshold {
                swap_tabs_preserving_visual(tabs, cur_idx, left_idx);
                pos -= 1;
                drag.reordered = true;
                continue;
            }
        }
        break;
    }

    let cur_idx = open_indices[pos];
    let slot_x = tabs[cur_idx].slot_x();
    tabs[cur_idx].drag_offset_mut().snap(drag_x - slot_x);
    true
}

fn restore_dragged_tab_to_origin<T: StripTab>(tabs: &mut [T], drag: &TabDrag) -> bool {
    let open_indices: Vec<usize> = tabs.iter().enumerate().filter_map(|(i, t)| (!t.closing()).then_some(i)).collect();
    if open_indices.is_empty() {
        return false;
    }
    let Some(mut pos) = open_indices.iter().position(|&i| tabs[i].id() == drag.id) else {
        return false;
    };
    let target = drag.origin_open_idx.min(open_indices.len() - 1);
    let mut moved = false;
    while pos < target {
        swap_tabs_preserving_visual(tabs, open_indices[pos], open_indices[pos + 1]);
        pos += 1;
        moved = true;
    }
    while pos > target {
        swap_tabs_preserving_visual(tabs, open_indices[pos], open_indices[pos - 1]);
        pos -= 1;
        moved = true;
    }
    tabs[open_indices[pos]].drag_offset_mut().target = 0.0;
    moved
}

/// Непрозрачность подсветки угасающей вкладки по её позиции `rank` (0 — самая недавняя)
/// при максимальном количестве `limit`. При `rank >= limit` возвращает `0.0`.
pub fn tab_trace_alpha(rank: usize, limit: usize) -> f32 {
    if limit == 0 || rank >= limit {
        return 0.0;
    }
    let frac = (limit - rank) as f32 / limit as f32;
    (0.08 + 0.87 * frac.powf(1.25)).clamp(0.0, 1.0)
}

fn trace_target_for(history: &[u64], active: u64, enabled: bool, limit: usize, id: u64, closing: bool) -> f32 {
    if !enabled || closing || id == active || limit == 0 {
        return 0.0;
    }
    let mut rank = 0usize;
    for &hid in history {
        if hid == active {
            continue;
        }
        if hid == id {
            return tab_trace_alpha(rank, limit);
        }
        rank += 1;
        if rank >= limit {
            break;
        }
    }
    0.0
}

/// Прямоугольник верхней центральной линии подсветки угасающей вкладки (95% ширины плитки).
fn tab_trace_rect(r: R) -> Option<R> {
    let w = r.w * TAB_TRACE_WIDTH_FRAC;
    if w <= 0.5 {
        return None;
    }
    Some(R {
        x: r.x + (r.w - w) * 0.5,
        y: r.y + 2.0,
        w,
        h: 2.0,
    })
}

/// Шаг по X, который занимает вкладка вместе со своим зазором справа.
fn tab_slot_advance(w: f32, open: f32) -> f32 {
    w.max(0.0) + TAB_GAP * open.clamp(0.0, 1.0)
}

/// Цвет фона вкладки (для `bg`-квадрата) и точный итоговый непрозрачный цвет под текстом
/// (для градиента затухания заголовка), с учётом палитры и текущей прозрачности `vis`.
fn tab_bg_colors_with_palette(pal: theme::ChromePalette, hover: f32, active: f32, vis: f32) -> (Rgba, Rgba) {
    let h = hover.clamp(0.0, 1.0);
    let a = active.clamp(0.0, 1.0);
    let bg_a = h + (1.0 - h) * a;
    let bg_rgb = if bg_a > 0.001 {
        mix(pal.tab_hover, pal.toolbar_bg, a / bg_a)
    } else {
        pal.toolbar_bg
    };
    let eff_a = bg_a * vis.clamp(0.0, 1.0);
    let quad = with_alpha(bg_rgb, eff_a);
    let under = if eff_a > 0.001 { mix(pal.strip_bg, bg_rgb, eff_a) } else { pal.strip_bg };
    (quad, under)
}

#[cfg(test)]
fn tab_bg_colors(hover: f32, active: f32, vis: f32) -> (Rgba, Rgba) {
    tab_bg_colors_with_palette(theme::ChromePalette::for_mode(false), hover, active, vis)
}

/// Прямоугольник и максимальная непрозрачность градиента затухания заголовка вкладки.
/// Всегда лежит строго внутри `[tx, text_right]` и никогда не заезжает на соседние вкладки.
fn tab_text_fade(r: R, tx: f32, text_right: f32, label_w: f32) -> Option<(R, f32)> {
    let avail_w = text_right - tx;
    if avail_w <= 0.5 {
        return None;
    }
    let overflow = label_w - avail_w;
    if overflow <= 0.0 {
        return None;
    }
    let fw = avail_w.min(TAB_FADE_W);
    let fade_a = (overflow / 10.0).min(1.0);
    Some((R { x: text_right - fw, y: r.y + 2.0, w: fw, h: r.h - 4.0 }, fade_a))
}

/// Плавное проявление/затухание кнопки закрытия, чтобы она не выходила за левый край узкой вкладки.
fn tab_close_fit(w: f32) -> f32 {
    ((w - 28.0) / 16.0).clamp(0.0, 1.0)
}

trait IntoClip {
    fn into_clip(self) -> [f32; 4];
}
impl IntoClip for [f32; 4] {
    fn into_clip(self) -> [f32; 4] {
        [self[0], self[1], self[0] + self[2], self[1] + self[3]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx;

    #[test]
    fn middle_action_maps_tabs_and_empty_strip() {
        assert_eq!(Hit::Tab(7).middle_action(), Some(MiddleAction::CloseTab(7)));
        assert_eq!(Hit::TabClose(7).middle_action(), Some(MiddleAction::CloseTab(7)));
        assert_eq!(Hit::Caption.middle_action(), Some(MiddleAction::NewTab));
        assert_eq!(Hit::Button(Btn::NewTab).middle_action(), None);
        assert_eq!(Hit::Button(Btn::Close).middle_action(), None);
        assert_eq!(Hit::Address.middle_action(), None);
        assert_eq!(Hit::Nothing.middle_action(), None);
        assert_eq!(Hit::Resize(ResizeDirection::North).middle_action(), None);
    }

    #[test]
    fn middle_click_triggers_only_on_matching_release() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);

        // Отпускание без нажатия ничего не делает
        assert_eq!(b.release_middle(Hit::Caption), None);
        assert_eq!(b.release_middle(Hit::Tab(1)), None);

        // Пустое пространство: нажали и отпустили там же → новая вкладка
        b.press_middle(Hit::Caption);
        assert_eq!(b.release_middle(Hit::Caption), Some(MiddleAction::NewTab));
        // Повторное отпускание уже пустое
        assert_eq!(b.release_middle(Hit::Caption), None);

        // Пустое пространство → увели курсор на вкладку / панель → отмена
        b.press_middle(Hit::Caption);
        assert_eq!(b.release_middle(Hit::Tab(1)), None);
        assert_eq!(b.release_middle(Hit::Caption), None);

        // Вкладка: нажали на теле, отпустили на крестике той же вкладки (и наоборот) → закрыть
        b.press_middle(Hit::Tab(5));
        assert_eq!(b.release_middle(Hit::TabClose(5)), Some(MiddleAction::CloseTab(5)));
        b.press_middle(Hit::TabClose(5));
        assert_eq!(b.release_middle(Hit::Tab(5)), Some(MiddleAction::CloseTab(5)));

        // Вкладка → увели на другую вкладку или пустое место → отмена
        b.press_middle(Hit::Tab(5));
        assert_eq!(b.release_middle(Hit::Tab(6)), None);
        b.press_middle(Hit::Tab(5));
        assert_eq!(b.release_middle(Hit::Caption), None);

        // Нажали вне вкладок и пустого места, отпустили на вкладке/пустом месте → отмена
        b.press_middle(Hit::Address);
        assert_eq!(b.release_middle(Hit::Caption), None);
        b.press_middle(Hit::Nothing);
        assert_eq!(b.release_middle(Hit::Tab(1)), None);
    }

    #[test]
    fn hit_bounds_and_empty_strip_geometry() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        b.size = (1280.0, 800.0);

        // За пределами окна всегда Nothing (в том числе в развёрнутом режиме при CursorLeft)
        assert_eq!(b.hit((-1.0, -1.0)), Hit::Nothing);
        assert_eq!(b.hit((1280.0, 20.0)), Hit::Nothing);
        assert_eq!(b.hit((500.0, -5.0)), Hit::Nothing);

        // Обычное окно: верхние 4px — растягивание, ниже в пустой полосе — Caption
        assert_eq!(b.hit((500.0, 1.0)), Hit::Resize(ResizeDirection::North));
        assert_eq!(b.hit((500.0, 19.0)), Hit::Caption);
        // Полоска в 2px под кнопками окна — не Caption
        assert_eq!(b.hit((1200.0, STRIP_H - 1.0)), Hit::Nothing);
        // Ниже полосы вкладок — не Caption
        assert_eq!(b.hit((500.0, STRIP_H + 1.0)), Hit::Nothing);

        // Развёрнутое окно: верхний край пустой полосы тоже Caption, а (-1, -1) — Nothing
        b.maximized = true;
        assert_eq!(b.hit((-1.0, -1.0)), Hit::Nothing);
        assert_eq!(b.hit((500.0, 0.0)), Hit::Caption);
        assert_eq!(b.hit((1200.0, STRIP_H - 1.0)), Hit::Nothing);

        // В левой части адресной строки — кнопка «Сведения о странице», правее — текст адреса
        let sr = b.site_info_rect();
        assert_eq!(b.hit((sr.x + sr.w * 0.5, sr.y + sr.h * 0.5)), Hit::SiteInfo);
        assert_eq!(b.hit((b.field_text_left() + 20.0, sr.y + sr.h * 0.5)), Hit::Address);
        let (ax, ay) = b.site_info_anchor();
        assert_eq!(ax, b.field_rect().x);
        assert!(ay >= TOP_H - 4.0);

        // По умолчанию справа от адресной строки нет кнопок — адресная строка тянется до правого отступа
        let fr = b.field_rect();
        assert!(b.toolbar_buttons.is_empty());
        assert!((b.size.0 - 8.0 - (fr.x + fr.w)).abs() < 1e-4);
        assert_eq!(b.hit((fr.x + fr.w - 4.0, fr.y + fr.h * 0.5)), Hit::Address);

        // При добавлении кнопок они выстраиваются справа в заданном порядке, а адресная строка уступает им место
        b.set_toolbar_buttons(&[ToolbarButton::Cookies, ToolbarButton::Passwords, ToolbarButton::Settings]);
        let fr2 = b.field_rect();
        let r0 = b.toolbar_btn_rect(0);
        let r1 = b.toolbar_btn_rect(1);
        let r2 = b.toolbar_btn_rect(2);
        assert!((r0.x - (fr2.x + fr2.w) - 6.0).abs() < 1e-4);
        assert!((r1.x - (r0.x + r0.w) - 4.0).abs() < 1e-4);
        assert!((r2.x - (r1.x + r1.w) - 4.0).abs() < 1e-4);
        assert!((b.size.0 - 8.0 - (r2.x + r2.w)).abs() < 1e-4);
        assert_eq!(b.hit((r0.x + r0.w * 0.5, r0.y + r0.h * 0.5)), Hit::ToolbarButton(ToolbarButton::Cookies));
        assert_eq!(b.hit((r1.x + r1.w * 0.5, r1.y + r1.h * 0.5)), Hit::ToolbarButton(ToolbarButton::Passwords));
        assert_eq!(b.hit((r2.x + r2.w * 0.5, r2.y + r2.h * 0.5)), Hit::ToolbarButton(ToolbarButton::Settings));

        // Плашка сохранения пароля корректно работает как с кнопками, так и без них
        b.set_save_prompt(&mut fs, Some("Сохранить · example.com".into()));
        let (acc_with, dis_with) = b.save_prompt_rects().unwrap();
        assert!((r0.x - 6.0 - (dis_with.x + dis_with.w)).abs() < 1e-4);
        assert!((acc_with.x - 6.0 - (b.field_rect().x + b.field_rect().w)).abs() < 1e-4);

        b.set_toolbar_buttons(&[]);
        let (acc_empty, dis_empty) = b.save_prompt_rects().unwrap();
        assert!((b.size.0 - 8.0 - (dis_empty.x + dis_empty.w)).abs() < 1e-4);
        assert!((acc_empty.x - 6.0 - (b.field_rect().x + b.field_rect().w)).abs() < 1e-4);

        // Все иконки настраиваемых кнопок панели непустые
        for tb in ToolbarButton::ALL {
            let ic = &b.tb_icons[tb.index()];
            assert!(ic.width() > 0.0 && ic.line_h() > 0.0, "empty icon for {tb:?}");
        }

        // Пилюля загрузки видна, когда кнопка «Загрузки» не закреплена, и скрывается, когда закреплена
        b.set_save_prompt(&mut fs, None);
        b.set_toolbar_buttons(&[]);
        let dl_sum = DownloadSummary {
            active_count: 1,
            in_progress_count: 1,
            progress: Some(0.45),
            ..DownloadSummary::default()
        };
        b.set_downloads_indicator(&mut fs, &dl_sum, crate::i18n::Lang::Ru);
        let dp = b.download_pill_rect().expect("download pill should show when button not pinned");
        assert_eq!(b.hit((dp.x + dp.w * 0.5, dp.y + dp.h * 0.5)), Hit::DownloadPill);

        b.set_toolbar_buttons(&[ToolbarButton::Downloads]);
        assert!(b.download_pill_rect().is_none(), "pill should hide when Downloads toolbar button is pinned");
        let dr = b.toolbar_btn_rect(0);
        assert_eq!(b.hit((dr.x + dr.w * 0.5, dr.y + dr.h * 0.5)), Hit::ToolbarButton(ToolbarButton::Downloads));
    }

    #[test]
    fn build_draws_page_bg_quad_matching_page_rect() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.25);
        b.size = (1280.0, 800.0);
        b.maximized = true;
        let mut bg = Vec::new();
        let mut fg = Vec::new();
        let mut texts = Vec::new();
        let mut fbg = Vec::new();
        let mut ffg = Vec::new();
        let mut ftexts = Vec::new();
        b.build(0.0, &mut bg, &mut fg, &mut texts, &mut fbg, &mut ffg, &mut ftexts);
        let (px, py, pw, ph) = b.page_rect();
        let expected = [px * 1.25, py * 1.25, pw * 1.25, ph * 1.25];
        assert!(bg.iter().any(|q| q.color0 == theme::PAGE_BG && q.rect == expected));
        assert!(fbg.is_empty() && ffg.is_empty() && ftexts.is_empty());
    }

    #[test]
    fn tab_text_fade_never_bleeds_outside_tab_bounds() {
        let tab_x = 236.0;
        for close_slot in [0.0_f32, 0.5, 1.0] {
            let right_pad = 10.0 + 20.0 * close_slot;
            for step in 0..=450 {
                let w = step as f32 * 0.5;
                let r = R { x: tab_x, y: TAB_Y, w, h: TAB_H };
                let tx = r.x + 12.0;
                let text_right = r.x + r.w - right_pad;
                if let Some((fr, fade_a)) = tab_text_fade(r, tx, text_right, 260.0) {
                    assert!(fr.x >= tx - 1e-4, "fade left {} < tx {} at w={}", fr.x, tx, w);
                    assert!(fr.x >= r.x + 8.0, "fade overlaps left corner/tab at w={}: {}", w, fr.x);
                    assert!(fr.x + fr.w <= text_right + 1e-4, "fade right exceeds text_right at w={}", w);
                    assert!(fr.x + fr.w <= r.x + r.w - 8.0, "fade overlaps right corner at w={}", w);
                    assert!(fr.w > 0.0 && fr.w <= TAB_FADE_W + 1e-4);
                    assert!(fade_a > 0.0 && fade_a <= 1.0);
                }
            }
        }
        // Если текст влезает — градиент не рисуется
        let r = R { x: tab_x, y: TAB_Y, w: 224.0, h: TAB_H };
        assert!(tab_text_fade(r, r.x + 12.0, r.x + r.w - 30.0, 100.0).is_none());
        // Плавное нарастание прозрачности при малом переполнении
        let (_, a_small) = tab_text_fade(r, r.x + 12.0, r.x + r.w - 30.0, 184.0).unwrap();
        let (_, a_full) = tab_text_fade(r, r.x + 12.0, r.x + r.w - 30.0, 220.0).unwrap();
        assert!(a_small < 0.5 && (a_full - 1.0).abs() < 1e-5);
    }

    #[test]
    fn tab_close_button_fades_out_before_crossing_left_edge() {
        for step in 0..=450 {
            let w = step as f32 * 0.5;
            let fit = tab_close_fit(w);
            assert!((0.0..=1.0).contains(&fit));
            if fit > 0.0 {
                // Левый край кнопки закрытия (x + w - 26) всегда строго внутри вкладки
                assert!(w - 26.0 > 2.0, "close button too close to left edge at w={}", w);
            }
        }
        assert_eq!(tab_close_fit(28.0), 0.0);
        assert_eq!(tab_close_fit(TAB_MIN), 1.0);
        assert_eq!(tab_close_fit(TAB_MAX), 1.0);
    }

    #[test]
    fn tab_bg_under_matches_composited_background() {
        for hover in [0.0_f32, 0.4, 1.0] {
            for active in [0.0_f32, 0.5, 1.0] {
                for vis in [0.0_f32, 0.25, 0.7, 1.0] {
                    let (quad, under) = tab_bg_colors(hover, active, vis);
                    let a = if quad[3] > 0.001 { quad[3] } else { 0.0 };
                    for ch in 0..3 {
                        let composited = theme::STRIP_BG[ch] * (1.0 - a) + quad[ch] * a;
                        assert!(
                            (under[ch] - composited).abs() < 1e-4,
                            "mismatch ch={ch} h={hover} a={active} vis={vis}: under={} comp={}",
                            under[ch],
                            composited
                        );
                    }
                    assert!((under[3] - 1.0).abs() < 1e-5);
                }
            }
        }
    }

    #[test]
    fn closing_rightmost_tab_has_no_end_jump_for_new_tab_button() {
        let dt = 1.0 / 160.0;
        let tab0_end = TAB_X0 + tab_slot_advance(TAB_MAX, 1.0);
        let mut w = Spring::new(TAB_MAX, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        let mut open = Spring::new(1.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS);
        w.target = 0.0;
        open.target = 0.0;

        let mut prev_plus_x = tab0_end + tab_slot_advance(w.value, open.value);
        for _ in 0..200 {
            let wb = w.step(dt);
            let ob = open.step(dt);
            let plus_x = tab0_end + tab_slot_advance(w.value, open.value);
            assert!(plus_x <= prev_plus_x + 1e-4, "plus moved backwards: {} -> {}", prev_plus_x, plus_x);
            let step_dx = prev_plus_x - plus_x;
            // При удалении закрытой вкладки не должно быть скачка в конце
            if !wb && !ob {
                assert!(step_dx < 0.15, "end jump too large: {step_dx}");
                assert!((plus_x - tab0_end).abs() < 1e-4);
                return;
            }
            prev_plus_x = plus_x;
        }
        panic!("closing spring did not settle in time");
    }

    #[test]
    fn closing_tab_in_full_strip_keeps_new_tab_button_stationary() {
        let dt = 1.0 / 160.0;
        let avail = 1280.0 - TAB_X0 - 3.0 * CTRL_W - NEW_BTN - 24.0;
        let w8 = (avail / 8.0 - TAB_GAP).clamp(TAB_MIN, TAB_MAX);
        let w7 = (avail / 7.0 - TAB_GAP).clamp(TAB_MIN, TAB_MAX);
        let expected_end = TAB_X0 + 8.0 * (w8 + TAB_GAP);

        let mut open_tabs: Vec<Spring> = (0..7)
            .map(|_| {
                let mut s = Spring::new(w8, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
                s.target = w7;
                s
            })
            .collect();
        let mut closing_w = Spring::new(w8, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        let mut closing_o = Spring::new(1.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS);
        closing_w.target = 0.0;
        closing_o.target = 0.0;

        for frame in 0..160 {
            let mut x = TAB_X0;
            for t in &mut open_tabs {
                t.step(dt);
                x += tab_slot_advance(t.value, 1.0);
            }
            closing_w.step(dt);
            closing_o.step(dt);
            x += tab_slot_advance(closing_w.value, closing_o.value);
            assert!(
                (x - expected_end).abs() < 0.35,
                "frame {frame}: strip end drifted from {expected_end} to {x}"
            );
        }
    }

    #[test]
    fn indicator_settle_spring_cancels_tab_layout_motion() {
        let dt = 1.0 / 160.0;
        // Закрываем вкладку 0, активной становится вкладка 1 — её цель x = TAB_X0 + TAB_MAX/2
        let mut w0 = Spring::new(TAB_MAX, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        let mut o0 = Spring::new(1.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS);
        w0.target = 0.0;
        o0.target = 0.0;
        let goal = TAB_X0 + TAB_MAX * 0.5;

        // Первый кадр: вкладки шагнули, `settle` подхватывает (goal - live) и -live_vel
        w0.step(dt);
        o0.step(dt);
        let live0 = TAB_X0 + tab_slot_advance(w0.value, o0.value) + TAB_MAX * 0.5;
        let live_vel0 = w0.velocity + TAB_GAP * o0.velocity;
        let mut settle = Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        settle.value = goal - live0;
        settle.velocity = -live_vel0;
        settle.target = 0.0;

        for frame in 0..160 {
            if frame > 0 {
                w0.step(dt);
                o0.step(dt);
                settle.step(dt);
            }
            let live = TAB_X0 + tab_slot_advance(w0.value, o0.value) + TAB_MAX * 0.5;
            let c = live + settle.value;
            assert!(
                (c - goal).abs() < 0.15,
                "frame {frame}: compensated indicator center drifted from {goal} to {c}"
            );
        }
    }

    #[test]
    fn tab_trace_history_fades_sequentially_and_respects_limit_and_toggle() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        assert!(b.tab_traces_enabled);
        assert_eq!(b.tab_trace_limit, 5);

        // Прокликиваем 7 вкладок подряд: 1 -> 2 -> 3 -> 4 -> 5 -> 6 -> 7
        for id in 1..=7 {
            b.record_active_tab(id);
        }
        // Активная вкладка 7 не имеет верхней угасающей подсветки
        assert_eq!(b.tab_trace_target(7, false), 0.0);
        // 5 последних неактивных (6, 5, 4, 3, 2) строго убывают по яркости
        let alphas: Vec<f32> = (2..=6).rev().map(|id| b.tab_trace_target(id, false)).collect();
        for w in alphas.windows(2) {
            assert!(w[0] > w[1] && w[1] > 0.0, "expected strictly decreasing trace alphas, got {alphas:?}");
        }
        // 6-я по давности (вкладка 1) уже полностью угасла
        assert_eq!(b.tab_trace_target(1, false), 0.0);

        // Повторный клик по уже активной вкладке 7 ничего не сдвигает
        b.record_active_tab(7);
        assert_eq!(b.tab_trace_target(6, false), alphas[0]);
        assert_eq!(b.tab_trace_target(1, false), 0.0);

        // Переход на вкладку 3: 7 становится самой яркой, 3 становится активной (0.0)
        b.record_active_tab(3);
        assert_eq!(b.tab_trace_target(3, false), 0.0);
        assert_eq!(b.tab_trace_target(7, false), tab_trace_alpha(0, 5));
        assert_eq!(b.tab_trace_target(6, false), tab_trace_alpha(1, 5));
        assert_eq!(b.tab_trace_target(5, false), tab_trace_alpha(2, 5));
        assert_eq!(b.tab_trace_target(4, false), tab_trace_alpha(3, 5));
        assert_eq!(b.tab_trace_target(2, false), tab_trace_alpha(4, 5));

        // Закрытие вкладки 6 освобождает слот следа
        b.forget_tab_trace(6);
        assert_eq!(b.tab_trace_target(6, true), 0.0);
        assert_eq!(b.tab_trace_target(5, false), tab_trace_alpha(1, 5));
        assert_eq!(b.tab_trace_target(1, false), tab_trace_alpha(4, 5));

        // Уменьшение лимита до 2 оставляет подсветку только у двух последних
        b.set_tab_trace_config(true, 2, 0x4CD8E8);
        assert!(b.tab_trace_target(7, false) > b.tab_trace_target(5, false));
        assert!(b.tab_trace_target(5, false) > 0.0);
        assert_eq!(b.tab_trace_target(4, false), 0.0);

        // Выключение механики гасит все следы
        b.set_tab_trace_config(false, 5, 0x4CD8E8);
        for id in 1..=7 {
            assert_eq!(b.tab_trace_target(id, false), 0.0);
        }
    }

    #[test]
    fn tab_trace_rect_is_centered_top_95_percent_line() {
        for w in [TAB_MIN, 100.0, 160.0, TAB_MAX] {
            let r = R { x: 40.0, y: TAB_Y, w, h: TAB_H };
            let tr = tab_trace_rect(r).expect("trace rect");
            assert!((tr.w - w * 0.95).abs() < 1e-4, "width mismatch for w={w}: {}", tr.w);
            let tab_center = r.x + r.w * 0.5;
            let line_center = tr.x + tr.w * 0.5;
            assert!((tab_center - line_center).abs() < 1e-4, "not centered for w={w}");
            assert!((tr.y - (TAB_Y + 2.0)).abs() < 1e-4, "must sit 2px below top of tab tile");
            assert!(tr.x > r.x && tr.x + tr.w < r.x + r.w);
        }
        assert!(tab_trace_rect(R { x: 0.0, y: TAB_Y, w: 0.5, h: TAB_H }).is_none());
    }

    #[test]
    fn tab_trace_line_draws_above_long_title_text_fade() {
        let mut fs = gfx::make_font_system();
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let b = Browser::new(&mut fs, scale);
            let mut label = Label::new(&mut fs, 12.5);
            label.set(&mut fs, "FACE – БУРГЕР (BURGER) Lyrics | Genius Lyrics Very Long Page Title", scale);

            let r = R { x: 236.0, y: TAB_Y, w: TAB_MAX, h: TAB_H };
            let trace_a = tab_trace_alpha(0, 5);
            let expected_color = with_alpha(b.tab_trace_color, trace_a);

            for (hover, close_hover) in [(0.0, 0.0), (1.0, 1.0)] {
                let mut bg = Vec::new();
                let mut fg = Vec::new();
                let mut texts = Vec::new();
                b.build_tab(
                    TabVisual {
                        r,
                        vis: 1.0,
                        hover,
                        active: 0.0,
                        close_slot: 1.0,
                        close_hover,
                        show_audio: false,
                        audio_hover: 0.0,
                        audible: false,
                        site_muted: false,
                        volume: VOLUME_DEFAULT,
                        trace: trace_a,
                        lift: 0.0,
                        label: &label,
                    },
                    &mut bg,
                    &mut fg,
                    &mut texts,
                );

                let fade_idx = fg
                    .iter()
                    .position(|q| q.color0 != q.color1)
                    .expect("long tab title must emit text fade gradient");
                let trace_indices: Vec<usize> = fg
                    .iter()
                    .enumerate()
                    .filter_map(|(i, q)| (q.color0 == expected_color && q.color1 == expected_color).then_some(i))
                    .collect();
                assert_eq!(trace_indices.len(), 1, "expected a single top trace line quad");
                assert!(
                    trace_indices[0] > fade_idx,
                    "top trace line (idx {}) must be drawn after text fade (idx {}) at scale={scale}",
                    trace_indices[0],
                    fade_idx,
                );
                assert_eq!(
                    trace_indices[0],
                    fg.len() - 1,
                    "top trace line must be the topmost fg quad of the tab",
                );
            }
        }
    }

    struct MockTab {
        id: u64,
        closing: bool,
        width: f32,
        open: f32,
        x: f32,
        drag_offset: Spring,
    }

    impl MockTab {
        fn new(id: u64, width: f32) -> Self {
            Self {
                id,
                closing: false,
                width,
                open: 1.0,
                x: 0.0,
                drag_offset: Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS),
            }
        }
        fn closing(id: u64, width: f32, open: f32) -> Self {
            Self { closing: true, open, ..Self::new(id, width) }
        }
    }

    impl StripTab for MockTab {
        fn id(&self) -> u64 {
            self.id
        }
        fn closing(&self) -> bool {
            self.closing
        }
        fn width_val(&self) -> f32 {
            self.width
        }
        fn open_val(&self) -> f32 {
            self.open
        }
        fn slot_x(&self) -> f32 {
            self.x
        }
        fn set_slot_x(&mut self, x: f32) {
            self.x = x;
        }
        fn drag_offset(&self) -> &Spring {
            &self.drag_offset
        }
        fn drag_offset_mut(&mut self) -> &mut Spring {
            &mut self.drag_offset
        }
    }

    #[test]
    fn tab_drag_reorders_across_strip_clamps_bounds_and_avoids_oscillation() {
        let mut tabs = vec![
            MockTab::new(1, TAB_MAX),
            MockTab::new(2, TAB_MAX),
            MockTab::new(3, TAB_MAX),
        ];
        layout_tab_slots(&mut tabs);
        let step = TAB_MAX + TAB_GAP;
        assert_eq!(tabs[0].x, TAB_X0);
        assert_eq!(tabs[1].x, TAB_X0 + step);
        assert_eq!(tabs[2].x, TAB_X0 + 2.0 * step);

        // Захватываем вкладку 1 за середину и тянем вправо до упора
        let grab = TAB_MAX * 0.5;
        let mut drag = TabDrag {
            id: 1,
            start_x: TAB_X0 + grab,
            cursor_x: TAB_X0 + grab,
            grab_offset: grab,
            origin_open_idx: 0,
            active: true,
            reordered: false,
        };

        // Небольшой сдвиг до порога пересечения не меняет порядок, но сдвигает визуально
        drag.cursor_x = TAB_X0 + grab + 60.0;
        assert!(apply_drag_to_strip(&mut tabs, &mut drag));
        assert_eq!(tabs.iter().map(|t| t.id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert!(!drag.reordered);
        assert!((tabs[0].visual_x() - (TAB_X0 + 60.0)).abs() < 1e-4);

        // Пересекаем порог обмена со 2-й вкладкой — вкладка 2 сохраняет текущую визуальную позицию и едет влево
        let right_trigger_x = tabs[1].x + TAB_MAX * TAB_SWAP_OVERLAP - TAB_MAX + 1.0;
        drag.cursor_x = right_trigger_x + grab;
        assert!(apply_drag_to_strip(&mut tabs, &mut drag));
        assert_eq!(tabs.iter().map(|t| t.id).collect::<Vec<_>>(), vec![2, 1, 3]);
        assert!(drag.reordered);
        assert!((tabs[0].visual_x() - (TAB_X0 + step)).abs() < 1e-4, "neighbor must not jump on swap");
        assert!((tabs[0].drag_offset.value - step).abs() < 1e-4);
        assert_eq!(tabs[0].drag_offset.target, 0.0);

        // Дрожание курсора возле точки обмена не вызывает обратной перестановки (гистерезис)
        for dx in [-4.0_f32, -2.0, 0.0, 2.0, -6.0] {
            drag.cursor_x = right_trigger_x + grab + dx;
            assert!(apply_drag_to_strip(&mut tabs, &mut drag));
            assert_eq!(tabs.iter().map(|t| t.id).collect::<Vec<_>>(), vec![2, 1, 3]);
        }

        // Тянем далеко вправо за пределы полосы — вкладка 1 доходит до последнего слота и зажимается по правому краю
        drag.cursor_x = 5000.0;
        assert!(apply_drag_to_strip(&mut tabs, &mut drag));
        assert_eq!(tabs.iter().map(|t| t.id).collect::<Vec<_>>(), vec![2, 3, 1]);
        assert!((tabs[2].visual_x() - (TAB_X0 + 2.0 * step)).abs() < 1e-4);

        // Резкий рывок далеко влево одним кадром — вкладка 1 перелетает в самый первый слот и зажимается на TAB_X0
        drag.cursor_x = -500.0;
        assert!(apply_drag_to_strip(&mut tabs, &mut drag));
        assert_eq!(tabs.iter().map(|t| t.id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert!((tabs[0].visual_x() - TAB_X0).abs() < 1e-4);

        // Отпускаем: пружины всех вкладок плавно сходятся в 0
        for t in &mut tabs {
            t.drag_offset.target = 0.0;
        }
        for _ in 0..240 {
            for t in &mut tabs {
                t.drag_offset.step(1.0 / 160.0);
            }
        }
        for t in &tabs {
            assert_eq!(t.drag_offset.value, 0.0);
            assert_eq!(t.drag_offset.velocity, 0.0);
        }
    }

    #[test]
    fn tab_drag_handles_closing_tabs_unequal_widths_and_escape_cancel() {
        let mut tabs = vec![
            MockTab::new(1, 140.0),
            MockTab::closing(99, 60.0, 0.5),
            MockTab::new(2, 224.0),
            MockTab::new(3, 180.0),
        ];
        layout_tab_slots(&mut tabs);
        let vis_before: Vec<(u64, f32)> = tabs.iter().map(|t| (t.id, t.visual_x())).collect();

        let mut drag = TabDrag {
            id: 1,
            start_x: TAB_X0 + 40.0,
            cursor_x: 1000.0,
            grab_offset: 40.0,
            origin_open_idx: 0,
            active: true,
            reordered: false,
        };
        assert!(apply_drag_to_strip(&mut tabs, &mut drag));
        // Закрывающаяся вкладка 99 остаётся на месте, открытые переставились в [2, 3, 1]
        let open_ids: Vec<u64> = tabs.iter().filter(|t| !t.closing).map(|t| t.id).collect();
        assert_eq!(open_ids, vec![2, 3, 1]);
        assert_eq!(tabs[1].id, 99);
        assert!(tabs[1].closing);
        // Неперетаскиваемые вкладки не прыгнули в момент перестановки
        for &(id, old_x) in &vis_before {
            if id != 1 {
                let t = tabs.iter().find(|t| t.id == id).unwrap();
                assert!((t.visual_x() - old_x).abs() < 1e-4, "tab {id} jumped on swap");
            }
        }

        // Отмена по Esc возвращает вкладку 1 на исходный индекс 0 без визуального скачка
        let dragged_vis_before_cancel = tabs.iter().find(|t| t.id == 1).unwrap().visual_x();
        assert!(restore_dragged_tab_to_origin(&mut tabs, &drag));
        let open_after: Vec<u64> = tabs.iter().filter(|t| !t.closing).map(|t| t.id).collect();
        assert_eq!(open_after, vec![1, 2, 3]);
        let dragged_after = tabs.iter().find(|t| t.id == 1).unwrap();
        assert!((dragged_after.visual_x() - dragged_vis_before_cancel).abs() < 1e-4);
        assert_eq!(dragged_after.drag_offset.target, 0.0);
    }

    #[test]
    fn lifted_dragged_tab_emits_shadow_and_border_within_strip() {
        let mut fs = gfx::make_font_system();
        let b = Browser::new(&mut fs, 1.0);
        let mut label = Label::new(&mut fs, 12.5);
        label.set(&mut fs, "Dragged tab", 1.0);
        let r = R { x: 120.0, y: TAB_Y, w: TAB_MAX, h: TAB_H };

        let mut bg = Vec::new();
        let mut fg = Vec::new();
        let mut texts = Vec::new();
        b.build_tab(
            TabVisual {
                r,
                vis: 1.0,
                hover: 1.0,
                active: 1.0,
                close_slot: 1.0,
                close_hover: 0.0,
                show_audio: false,
                audio_hover: 0.0,
                audible: false,
                site_muted: false,
                volume: VOLUME_DEFAULT,
                trace: 0.0,
                lift: 1.0,
                label: &label,
            },
            &mut bg,
            &mut fg,
            &mut texts,
        );
        assert_eq!(bg.len(), 3, "expected 2 shadow quads + 1 lifted tab card");
        for q in &bg {
            assert!(q.rect[1] >= 0.0, "quad bled above strip: {:?}", q.rect);
            assert!(q.rect[1] + q.rect[3] <= STRIP_H, "quad bled below strip: {:?}", q.rect);
        }
        assert!(bg[2].params[1] > 0.0 && bg[2].border[3] > 0.0, "lifted tab card should have a subtle border");
    }

    #[test]
    fn tab_load_normal_lifecycle() {
        let t0 = Instant::now();
        let mut load = TabLoad::default();
        assert!(!load.is_loading());
        assert!(load.next_deadline().is_none());

        load.begin_request(t0);
        assert!(load.is_loading());
        assert_eq!(load.next_deadline(), Some(t0 + NAV_START_TIMEOUT));

        assert!(load.on_navigation_starting(1));
        assert!(load.is_loading());
        assert!(load.next_deadline().is_none());

        assert!(load.on_content_loading(1));
        assert!(load.is_loading());

        let t1 = t0 + Duration::from_millis(200);
        assert!(load.on_dom_content_loaded(1, t1));
        assert!(load.is_loading());
        assert_eq!(load.next_deadline(), Some(t1 + DOM_READY_GRACE));

        assert!(load.on_navigation_completed(1));
        assert!(!load.is_loading());
        assert!(load.next_deadline().is_none());
    }

    #[test]
    fn tab_load_dom_ready_grace_clears_stalled_subresources() {
        let t0 = Instant::now();
        let mut load = TabLoad::default();
        assert!(load.on_navigation_starting(5));
        assert!(load.on_content_loading(5));
        assert!(load.on_dom_content_loaded(5, t0));
        assert!(load.is_loading());

        // До истечения DOM_READY_GRACE полоска ещё видна
        assert!(!load.poll_timers(t0 + DOM_READY_GRACE - Duration::from_millis(1)));
        assert!(load.is_loading());

        // После DOM_READY_GRACE индикатор сбрасывается даже при повисших рекламных iframe
        assert!(load.poll_timers(t0 + DOM_READY_GRACE));
        assert!(!load.is_loading());
        assert!(load.next_deadline().is_none());

        // Запоздалые промежуточные события той же навигации не включают полоску обратно
        assert!(!load.on_content_loading(5));
        assert!(!load.on_dom_content_loaded(5, t0 + DOM_READY_GRACE));
        assert!(!load.is_loading());

        // Поздний NavigationCompleted всё равно принимается для финализации вкладки
        assert!(load.on_navigation_completed(5));
        assert!(!load.is_loading());

        // Следующая навигация с новым NavigationId запускает загрузку штатно
        assert!(load.on_navigation_starting(6));
        assert!(load.is_loading());
    }

    #[test]
    fn tab_load_ignores_stale_completed_after_superseded_navigation() {
        let mut load = TabLoad::default();
        assert!(load.on_navigation_starting(10));
        assert!(load.on_navigation_starting(11));

        // Завершение отменённой навигации #10 не должно гасить загрузку #11
        assert!(!load.on_navigation_completed(10));
        assert!(load.is_loading());

        assert!(load.on_navigation_completed(11));
        assert!(!load.is_loading());
    }

    #[test]
    fn tab_load_pending_start_timeout_prevents_stuck_indicator() {
        let t0 = Instant::now();
        let mut load = TabLoad::default();
        load.begin_request(t0);
        assert!(load.is_loading());

        assert!(!load.poll_timers(t0 + NAV_START_TIMEOUT - Duration::from_millis(1)));
        assert!(load.is_loading());

        assert!(load.poll_timers(t0 + NAV_START_TIMEOUT));
        assert!(!load.is_loading());
        assert!(load.next_deadline().is_none());
    }

    #[test]
    fn tab_load_manual_stop_suppresses_late_events_and_allows_next_nav() {
        let t0 = Instant::now();
        let mut load = TabLoad::default();
        assert!(load.on_navigation_starting(20));
        load.stop();
        assert!(!load.is_loading());
        assert!(load.next_deadline().is_none());

        assert!(!load.on_navigation_starting(20));
        assert!(!load.on_content_loading(20));
        assert!(!load.on_dom_content_loaded(20, t0));
        assert!(!load.is_loading());

        // Новая навигация работает нормально
        assert!(load.on_navigation_starting(21));
        assert!(load.is_loading());
    }

    #[test]
    fn tab_load_redirect_keeps_same_navigation_id() {
        let t0 = Instant::now();
        let mut load = TabLoad::default();
        assert!(load.on_navigation_starting(30));
        assert!(load.on_navigation_starting(30));
        assert!(load.on_content_loading(30));
        assert!(load.on_dom_content_loaded(30, t0));
        assert!(load.on_navigation_completed(30));
        assert!(!load.is_loading());
    }

    #[test]
    fn tab_order_reopens_between_same_neighbors_for_single_and_repeated_close() {
        let mut order = TabOrder::default();
        let mut open = vec![1, 2, 3, 4];
        for &id in &open {
            order.push(id);
        }

        // Закрыли вкладку 2 между 1 и 3 → возвращается между 1 и 3
        open.retain(|&id| id != 2);
        let idx = order.reopen(2, Some(1), 5, &open);
        assert_eq!(idx, 1);
        open.insert(idx, 5);
        assert_eq!(open, vec![1, 5, 3, 4]);

        // Повторное закрытие уже возвращённой вкладки 5 и возврат снова кладут её между 1 и 3
        open.retain(|&id| id != 5);
        let idx2 = order.reopen(5, Some(1), 6, &open);
        assert_eq!(idx2, 1);
        open.insert(idx2, 6);
        assert_eq!(open, vec![1, 6, 3, 4]);

        // Крайняя левая (1) и крайняя правая (4) возвращаются на края
        open.retain(|&id| id != 1);
        let left_idx = order.reopen(1, Some(0), 7, &open);
        assert_eq!(left_idx, 0);
        open.insert(left_idx, 7);
        assert_eq!(open, vec![7, 6, 3, 4]);

        open.retain(|&id| id != 4);
        // Даже если в конец добавили новую вкладку 8, закрытая 4 вернётся сразу после 3 (перед 8)
        open.push(8);
        order.push(8);
        let right_idx = order.reopen(4, Some(3), 9, &open);
        assert_eq!(right_idx, 3);
        open.insert(right_idx, 9);
        assert_eq!(open, vec![7, 6, 3, 9, 8]);
    }

    #[test]
    fn tab_order_reopens_multiple_adjacent_closed_tabs_in_any_order() {
        // Случай 1: закрыли слева направо (2, 3), возвращаем в LIFO (3, затем 2)
        {
            let mut order = TabOrder::default();
            let mut open = vec![1, 2, 3, 4];
            for &id in &open {
                order.push(id);
            }
            open.retain(|&id| id != 2 && id != 3);
            let i3 = order.reopen(3, Some(1), 13, &open);
            open.insert(i3, 13);
            let i2 = order.reopen(2, Some(1), 12, &open);
            open.insert(i2, 12);
            assert_eq!(open, vec![1, 12, 13, 4]);
        }

        // Случай 2: закрыли слева направо (2, 3), возвращаем из истории в обратном порядке (2, затем 3)
        {
            let mut order = TabOrder::default();
            let mut open = vec![1, 2, 3, 4];
            for &id in &open {
                order.push(id);
            }
            open.retain(|&id| id != 2 && id != 3);
            let i2 = order.reopen(2, Some(1), 12, &open);
            open.insert(i2, 12);
            let i3 = order.reopen(3, Some(1), 13, &open);
            open.insert(i3, 13);
            assert_eq!(open, vec![1, 12, 13, 4]);
        }

        // Случай 3: закрыли 3, потом 2, потом 4 из [1, 2, 3, 4, 5], возвращаем 4 → 2 → 3
        {
            let mut order = TabOrder::default();
            let mut open = vec![1, 2, 3, 4, 5];
            for &id in &open {
                order.push(id);
            }
            open.retain(|&id| id != 3 && id != 2 && id != 4);
            let i4 = order.reopen(4, Some(1), 14, &open);
            open.insert(i4, 14);
            assert_eq!(open, vec![1, 14, 5]);
            let i2 = order.reopen(2, Some(1), 12, &open);
            open.insert(i2, 12);
            assert_eq!(open, vec![1, 12, 14, 5]);
            let i3 = order.reopen(3, Some(2), 13, &open);
            open.insert(i3, 13);
            assert_eq!(open, vec![1, 12, 13, 14, 5]);
        }
    }

    #[test]
    fn tab_order_preserves_neighbors_across_tab_drags_and_pruning() {
        let mut order = TabOrder::default();
        let mut open = vec![1, 2, 3, 4];
        for &id in &open {
            order.push(id);
        }

        // Закрыли 2 между 1 и 3
        open.retain(|&id| id != 2);

        // Перетащили вкладку 4 в самое начало (влево от 1): [4, 1, 3]
        open = vec![4, 1, 3];
        order.on_tab_moved(4, &open);

        // Возврат 2 всё равно вставляет её точно между 1 и 3: [4, 1, 20, 3]
        let idx = order.reopen(2, Some(1), 20, &open);
        assert_eq!(idx, 2);
        open.insert(idx, 20);
        assert_eq!(open, vec![4, 1, 20, 3]);

        // Снова закрыли 20, затем перетащили 3 вправо за новую вкладку 5: [4, 1, 5, 3]
        open.retain(|&id| id != 20);
        open.push(5);
        order.push(5);
        open = vec![4, 1, 5, 3];
        order.on_tab_moved(3, &open);
        let idx2 = order.reopen(20, Some(2), 21, &open);
        assert_eq!(idx2, 2);
        open.insert(idx2, 21);
        assert_eq!(open, vec![4, 1, 21, 5, 3]);

        // Очистка следов оставляет только открытые и актуальные закрытые; при отсутствии следа работает запасной индекс
        open.retain(|&id| id != 21);
        order.prune(&open, &[]);
        let fallback_idx = order.reopen(21, Some(2), 22, &open);
        assert_eq!(fallback_idx, 2);
        open.insert(fallback_idx, 22);
        assert_eq!(open, vec![4, 1, 22, 5, 3]);

        // Запасной индекс без позиции кладёт вкладку в конец
        let end_idx = order.reopen(0, None, 23, &open);
        assert_eq!(end_idx, open.len());
    }

    #[test]
    fn vec_index_for_open_index_skips_closing_tabs_cleanly() {
        let tabs = vec![
            MockTab::closing(90, 40.0, 0.4),
            MockTab::new(1, 224.0),
            MockTab::closing(91, 80.0, 0.7),
            MockTab::new(2, 224.0),
            MockTab::closing(92, 50.0, 0.5),
        ];
        // Открытые вкладки: [1, 2]
        assert_eq!(vec_index_for_open_index_in(&tabs, 0), 0);
        assert_eq!(vec_index_for_open_index_in(&tabs, 1), 2);
        assert_eq!(vec_index_for_open_index_in(&tabs, 2), 4);
        assert_eq!(vec_index_for_open_index_in(&tabs, 99), 5);
    }

    #[test]
    fn reopening_tab_in_middle_of_full_strip_keeps_new_tab_button_stationary() {
        let dt = 1.0 / 160.0;
        let avail = 1280.0 - TAB_X0 - 3.0 * CTRL_W - NEW_BTN - 24.0;
        let w7 = (avail / 7.0 - TAB_GAP).clamp(TAB_MIN, TAB_MAX);
        let w8 = (avail / 8.0 - TAB_GAP).clamp(TAB_MIN, TAB_MAX);
        let expected_end = TAB_X0 + 7.0 * (w7 + TAB_GAP);

        let mut existing: Vec<Spring> = (0..7)
            .map(|_| {
                let mut s = Spring::new(w7, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
                s.target = w8;
                s
            })
            .collect();
        let mut reopened_w = Spring::new(0.0, TAB_OMEGA).with_eps(TAB_WIDTH_EPS);
        let mut reopened_o = Spring::new(0.0, TAB_OMEGA).with_eps(TAB_OPEN_EPS);
        reopened_w.target = w8;
        reopened_o.target = 1.0;

        for frame in 0..160 {
            let mut x = TAB_X0;
            for (i, t) in existing.iter_mut().enumerate() {
                if i == 3 {
                    reopened_w.step(dt);
                    reopened_o.step(dt);
                    x += tab_slot_advance(reopened_w.value, reopened_o.value);
                }
                t.step(dt);
                x += tab_slot_advance(t.value, 1.0);
            }
            assert!(
                (x - expected_end).abs() < 0.35,
                "frame {frame}: strip end drifted from {expected_end} to {x}"
            );
        }
    }

    #[test]
    fn tab_order_insert_after_places_new_tab_next_to_target() {
        let mut order = TabOrder::default();
        order.push(1);
        order.push(2);
        order.push(3);
        let idx = order.insert_after(1, 10, &[1, 2, 3]);
        assert_eq!(idx, 1);
        let idx2 = order.insert_after(3, 11, &[1, 10, 2, 3]);
        assert_eq!(idx2, 4);
    }

    #[test]
    fn incognito_mode_switches_palette_and_exposes_clickable_badge() {
        let mut fs = crate::gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        b.size = (1280.0, 800.0);

        assert!(!b.incognito);
        assert!(b.incognito_badge_rect().is_none());
        assert_eq!(b.chrome_palette().strip_bg, theme::STRIP_BG);

        b.set_incognito(&mut fs, true, crate::i18n::Lang::Ru);
        assert_eq!(b.chrome_palette().strip_bg, theme::INCOGNITO_STRIP_BG);
        let (r, show_text) = b.incognito_badge_rect().expect("badge rect");
        assert!(show_text);
        assert_eq!(b.hit((r.x + r.w * 0.5, r.y + r.h * 0.5)), Hit::IncognitoBadge);

        // В узком окне значок схлопывается до компактной иконки и остаётся кликабельным
        b.size = (560.0, 400.0);
        let (narrow_r, show_text_narrow) = b.incognito_badge_rect().expect("narrow badge rect");
        assert!(!show_text_narrow);
        assert_eq!(b.hit((narrow_r.x + narrow_r.w * 0.5, narrow_r.y + narrow_r.h * 0.5)), Hit::IncognitoBadge);
    }

    #[test]
    fn unfocused_url_clip_non_overlapping_chrome_and_hover_snap() {
        // Короткий URL не обрезается, длинный кириллический — безопасно обрезается по границе UTF-8
        assert_eq!(clip_unfocused_url("example.com/search?q=violet"), "example.com/search?q=violet");
        let long_cyrillic = "пример.рф/".to_string() + &"абвгдеёж".repeat(200);
        let clipped = clip_unfocused_url(&long_cyrillic);
        assert_eq!(clipped.chars().count(), UNFOCUSED_URL_MAX_CHARS);
        assert!(long_cyrillic.starts_with(clipped));

        let mut fs = crate::gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        b.size = (1280.0, 800.0);
        b.maximized = false;

        // В неразвёрнутом окне фон тулбара не перекрывает область страницы (нет двойной полноэкранной заливки)
        let (mut bg, mut fg, mut texts, mut fbg, mut ffg, mut ftexts) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        b.build(0.0, &mut bg, &mut fg, &mut texts, &mut fbg, &mut ffg, &mut ftexts);
        let (px, py, pw, ph) = b.page_rect();
        for q in &bg {
            if q.color0 == theme::TOOLBAR_BG {
                let overlap_x = q.rect[0] < px + pw && q.rect[0] + q.rect[2] > px;
                let overlap_y = q.rect[1] < py + ph && q.rect[1] + q.rect[3] > py;
                assert!(
                    !(overlap_x && overlap_y),
                    "toolbar quad {:?} should not overdraw page_rect {:?}",
                    q.rect,
                    [px, py, pw, ph]
                );
            }
        }

        // Наведение на адресную строку запускает hover-анимацию, а snap_transient_hover мгновенно гасит её
        b.hover = Hit::Address;
        assert!(b.step(0.016));
        assert!(b.field.hover.value > 0.0);
        b.snap_transient_hover();
        assert_eq!(b.hover, Hit::Nothing);
        assert_eq!(b.field.hover.value, 0.0);
        assert!(!b.step(0.016));
    }

    #[test]
    fn field_range_selection_editing_and_utf8_words() {
        let mut fs = crate::gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        let f = &mut b.field;

        f.focus_with("привет—мир hello_world");
        assert!(f.has_selection());
        assert_eq!(f.selected_text(), "привет—мир hello_world");

        // Выделение подстроки (включая обратное направление anchor > cursor) и замена при вводе
        let mir_start = f.text.find("мир").unwrap();
        let mir_end = mir_start + "мир".len();
        f.select_range(mir_end, mir_start);
        assert_eq!(f.selection_range(), Some(mir_start..mir_end));
        assert_eq!(f.selected_text(), "мир");
        f.insert("космос");
        assert_eq!(f.text, "привет—космос hello_world");
        assert!(!f.has_selection());

        // Безопасность word_left на многобайтных разделителях («—»)
        let after_kosmos = f.text.find(" hello").unwrap();
        f.move_to(after_kosmos);
        let wl = f.word_left();
        assert_eq!(&f.text[wl..after_kosmos], "космос");
        f.move_to(wl);
        assert_eq!(f.word_left(), 0);

        // Выделение и удаление выделения по Backspace / Delete / Ctrl+Delete
        let h_start = f.text.find("hello_world").unwrap();
        f.select_range(h_start, h_start + 5);
        assert_eq!(f.selected_text(), "hello");
        f.backspace(false);
        assert_eq!(f.text, "привет—космос _world");
        assert!(!f.has_selection());

        f.move_to(0);
        f.delete(true);
        assert_eq!(f.text, "—космос _world");

        // Границы слов для двойного клика (кириллица, латиница с '_', пробелы, пунктуация)
        f.focus_with("https://пример.рф/поиск foo_bar");
        let p_idx = f.text.find("пример").unwrap() + 2;
        let (ws, we) = f.word_bounds_at(p_idx);
        assert_eq!(&f.text[ws..we], "пример");
        let sep_idx = f.text.find("://").unwrap() + 1;
        let (ps, pe) = f.word_bounds_at(sep_idx);
        assert_eq!(&f.text[ps..pe], "://");
        let foo_idx = f.text.find("foo_bar").unwrap() + 3;
        let (fs_i, fe_i) = f.word_bounds_at(foo_idx);
        assert_eq!(&f.text[fs_i..fe_i], "foo_bar");
        // Индекс в самом конце строки выбирает последнее слово
        let (ls, le) = f.word_bounds_at(f.text.len());
        assert_eq!(&f.text[ls..le], "foo_bar");
    }

    #[test]
    fn field_mouse_drag_multi_click_shift_and_clip() {
        let mut fs = crate::gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        b.size = (1000.0, 700.0);

        // 1. Клик по неактивной адресной строке без перетаскивания оставляет выделение всего текста
        b.field.focus_with("https://example.com/search query");
        b.sync_field_label(&mut fs);
        let text_left = b.field_text_left();
        let ex_start = b.field.text.find("example").unwrap();
        let ex_end = ex_start + "example".len();
        let x_ex_start = text_left + b.field.label.caret_x(ex_start);
        let x_ex_mid = text_left + b.field.label.caret_x(ex_start + 3);
        let x_ex_end = text_left + b.field.label.caret_x(ex_end);

        b.begin_field_press(&mut fs, x_ex_start, 1, false, false);
        assert!(!b.update_field_drag(x_ex_start + 1.0)); // меньше порога FIELD_DRAG_THRESHOLD
        assert_eq!(b.field.selected_text(), "https://example.com/search query");
        assert!(!b.end_field_drag()); // не двигали → сохраняем цепочку двойного клика

        // 2. Перетаскивание сразу из неактивного состояния переходит в посимвольное выделение
        b.begin_field_press(&mut fs, x_ex_start, 1, false, false);
        assert!(b.update_field_drag(x_ex_end));
        assert_eq!(b.field.selected_text(), "example");
        assert!(b.end_field_drag());

        // 3. В активной строке: клик + протяжка слева направо и справа налево
        b.begin_field_press(&mut fs, x_ex_start, 1, false, true);
        assert!(!b.field.has_selection());
        assert!(b.update_field_drag(x_ex_end));
        assert_eq!(b.field.selected_text(), "example");
        assert!(b.end_field_drag());

        b.begin_field_press(&mut fs, x_ex_end, 1, false, true);
        assert!(b.update_field_drag(x_ex_start));
        assert_eq!(b.field.selected_text(), "example");
        assert_eq!(b.field.anchor, ex_end);
        assert_eq!(b.field.cursor, ex_start);
        assert!(b.end_field_drag());

        // 4. Shift+клик расширяет выделение от текущего якоря
        let q_end = b.field.text.len();
        let x_q_end = text_left + b.field.label.caret_x(q_end);
        b.field.move_to(ex_start);
        b.begin_field_press(&mut fs, x_q_end, 1, true, true);
        assert_eq!(b.field.selected_text(), "example.com/search query");
        b.end_field_drag();

        // 5. Двойной клик выделяет слово, а протяжка после двойного клика расширяет по словам
        let search_mid = b.field.text.find("search").unwrap() + 2;
        let x_search_mid = text_left + b.field.label.caret_x(search_mid);
        b.begin_field_press(&mut fs, x_ex_mid, 2, false, true);
        assert_eq!(b.field.selected_text(), "example");
        assert!(b.update_field_drag(x_search_mid));
        assert_eq!(b.field.selected_text(), "example.com/search");
        b.end_field_drag();

        // 6. Тройной клик выделяет всю строку
        b.begin_field_press(&mut fs, x_ex_mid, 3, false, true);
        assert_eq!(b.field.selected_text(), "https://example.com/search query");
        b.end_field_drag();

        // 7. На длинном URL при «выделить всё» прокрутка остаётся в начале, а прямоугольник выделения
        //    строго обрезается по видимой области адресной строки; протяжка за правый край автопрокручивает.
        let long_url = format!("https://example.com/{}", "segment/".repeat(40));
        b.field.focus_with(&long_url);
        b.sync_field_label(&mut fs);
        assert_eq!(b.field.scroll, 0.0);
        assert!(b.field_max_scroll() > 50.0);

        let (mut bg, mut fg, mut texts, mut fbg, mut ffg, mut ftexts) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        b.build(0.0, &mut bg, &mut fg, &mut texts, &mut fbg, &mut ffg, &mut ftexts);
        let fr = b.field_rect();
        let clip_l = b.field_text_left() - 2.0;
        let clip_r = fr.x + fr.w - FIELD_PAD + 2.0;
        let sel_quad = bg
            .iter()
            .find(|q| q.color0 == b.chrome_palette().accent_dim)
            .expect("selection highlight quad must be drawn");
        assert!(sel_quad.rect[0] >= clip_l - 0.5, "selection left {} < clip_l {}", sel_quad.rect[0], clip_l);
        assert!(
            sel_quad.rect[0] + sel_quad.rect[2] <= clip_r + 0.5,
            "selection right {} > clip_r {}",
            sel_quad.rect[0] + sel_quad.rect[2],
            clip_r
        );

        // Автопрокрутка вправо при удержании курсора за правым краем поля
        b.begin_field_press(&mut fs, text_left + 10.0, 1, false, true);
        let right_outside = b.field_text_right() + 40.0;
        b.update_field_drag(right_outside);
        assert!(b.needs_field_autoscroll(right_outside));
        let scroll_before = b.field.scroll;
        b.step_field_autoscroll(right_outside, 0.05);
        assert!(b.field.scroll > scroll_before, "expected autoscroll right");
        assert!(b.field.has_selection());
        b.end_field_drag();
    }

    #[test]
    fn field_dirty_flag_and_sound_booster_toolbar_hit_behave_correctly() {
        let mut fs = gfx::make_font_system();
        let mut b = Browser::new(&mut fs, 1.0);
        b.size = (1280.0, 800.0);

        // 1. Редактирование адресной строки выставляет `dirty`, а простой фокус без ввода — нет
        b.field.focus_with("https://example.com");
        assert!(!b.field.dirty);
        b.field.insert(" rust");
        assert!(b.field.dirty);
        assert_eq!(b.field.text, " rust");
        b.field.blur();
        assert!(!b.field.focused);
        assert!(!b.field.dirty);

        // Восстановление черновика сохраняет `dirty = true`
        b.field.focus_with_dirty("запрос в поиске", true);
        assert!(b.field.focused);
        assert!(b.field.dirty);
        assert_eq!(b.field.text, "запрос в поиске");

        // Удаление одного символа Backspace тоже помечает поле изменённым
        b.field.focus_with("hello");
        b.field.move_to(5);
        assert!(!b.field.dirty);
        b.field.backspace(false);
        assert!(b.field.dirty);
        assert_eq!(b.field.text, "hell");

        // 2. Кнопка «Усилитель звука» по умолчанию включена, кликабельна справа внутри адресной строки
        //    и исчезает при выключении настройки
        assert!(b.sound_booster_enabled);
        let tl = b.toolbar_layout();
        let (sr, _) = tl.sound_booster.expect("sound booster button must be present by default");
        assert!(
            b.field_text_right() < sr.x,
            "address text right {} must stay left of sound booster button {}",
            b.field_text_right(),
            sr.x
        );
        assert_eq!(b.hit((sr.x + sr.w * 0.5, sr.y + sr.h * 0.5)), Hit::SoundBooster);
        assert_eq!(b.hit((tl.field.x + 60.0, tl.field.y + tl.field.h * 0.5)), Hit::Address);

        b.sound_booster_enabled = false;
        assert!(b.toolbar_layout().sound_booster.is_none());
        assert_eq!(b.hit((sr.x + sr.w * 0.5, sr.y + sr.h * 0.5)), Hit::Address);
    }

    #[test]
    fn address_bar_draft_survives_blur_and_reverts_when_cleared() {
        // На главной странице ввод сохраняется при клике мимо строки
        let draft = draft_after_blur(None, "погода завтра", true);
        assert_eq!(draft.as_deref(), Some("погода завтра"));
        assert_eq!(unfocused_field_display("", draft.as_deref()), "погода завтра");

        // Повторный фокус и потеря фокуса без правок (dirty=true из focus_with_dirty) сохраняют черновик
        let still = draft_after_blur(draft.clone(), "погода завтра", true);
        assert_eq!(still.as_deref(), Some("погода завтра"));

        // На открытом сайте простой клик в строку и клик мимо (dirty=false) не сохраняют URL как черновик
        let untouched = draft_after_blur(None, "https://example.com/", false);
        assert_eq!(untouched, None);
        assert_eq!(unfocused_field_display("https://example.com/", untouched.as_deref()), "example.com");

        // Если пользователь начал печатать на открытом сайте и кликнул в сторону — текст остаётся видимым
        let edited = draft_after_blur(None, "rust lang", true);
        assert_eq!(edited.as_deref(), Some("rust lang"));
        assert_eq!(unfocused_field_display("https://example.com/", edited.as_deref()), "rust lang");

        // Если пользователь стёр всю строку и кликнул мимо — возвращается адрес открытого сайта
        let cleared = draft_after_blur(edited, "", true);
        assert_eq!(cleared, None);
        assert_eq!(unfocused_field_display("https://example.com/", cleared.as_deref()), "example.com");
    }
}
