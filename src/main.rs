// В релизе — без консольного окна
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod autostart;
mod browser;
mod capture;
mod context_menu;
mod context_menu_ui;
mod cookies;
mod cookies_ui;
mod crypto;
mod downloads;
mod downloads_ui;
mod ext_store;
mod extensions;
mod extensions_ui;
mod gfx;
mod history;
mod history_ui;
mod hotkeys;
mod i18n;
mod incognito;
mod incognito_ui;
mod page_info_ui;
mod page_source;
mod panel;
mod passwords;
mod passwords_ui;
mod platform;
mod session;
mod settings;
mod settings_ui;
mod site_permissions;
mod sound_booster;
mod speed_dial;
mod theme;
mod update_ui;
mod updater;
mod user_agent;
mod win_hello;
mod window_state;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use browser::{Browser, Btn, Hit, MiddleAction, SiteIconKind};
use context_menu::{
    CONTEXT_MENU_RADIUS_MAX, CONTEXT_MENU_RADIUS_MIN, ContextMenuDensity, ContextMenuScope,
    PageContextMenuRequest, PageMenuItem, PageMenuMode, PageNativeAction, RuntimeMenuAction,
    TabMenuCtx, TabMenuItem, TabNativeAction,
};
use context_menu_ui::{ContextMenuHit, ContextMenuUi};
use cookies::{CookieEvent, CookieItem, CookiePolicy, CookieStore};
use cookies_ui::{CookieAction, CookieHit, CookiesUi};
use crypto::VaultAuth;
use downloads::{DownloadEvent, DownloadStore, TaskbarProgress};
use downloads_ui::{DownloadsAction, DownloadsHit, DownloadsUi};
use ext_store::{StoreCmd, StoreKind};
use extensions::{ExtEvent, ExtensionsState, InstallSource};
use extensions_ui::{ExtHit, ExtensionsUi};
use gfx::Quad;
use history::{ClearRange, HistoryStore};
use history_ui::{HistoryAction, HistoryHit, HistoryUi};
use hotkeys::{Action, KeyCombo};
use i18n::Lang;
use incognito::LaunchMode;
use incognito_ui::{IncognitoAction, IncognitoCtx, IncognitoHit, IncognitoUi};
use page_info_ui::{PageInfoAction, PageInfoCtx, PageInfoHit, PageInfoUi, PageInfoView};
use page_source::SourceFetchResult;
use passwords::{HelloPurpose, MatchKind, PasswordStore, VaultEvent, VaultStatus};
use passwords_ui::{ImportPickKind, InputTarget, PasswordsUi, PmAction, PmHit};
use settings::{
    AnimSpeed, CLIPBOARD_CLEAR_MAX, DOWNLOAD_DISPLAY_LIMIT_STEPS, HISTORY_DISPLAY_LIMIT_STEPS,
    HOME_MAX_COLS_MAX, HOME_MAX_COLS_MIN, HOME_PIN_BLUR_MAX, HOME_TILE_GAP_MAX, HOME_TILE_GAP_MIN,
    HOME_TILE_RADIUS_MAX, HOME_TILE_RADIUS_MIN, HistoryDisplayScope, HomeGridAlign, HomeTileLabels,
    HomeTileSize, HomeTileStyle, REMEMBER_MAX, SETTINGS_HEIGHT_STRETCH_MAX, Search, Settings,
    SettingsHeight, TAB_TRACE_MAX, TAB_TRACE_MIN, TAB_TRACE_PRESETS, ToolbarButton,
    TrackingPrevention, VAULT_LOCK_MAX, step_display_limit,
};
use settings_ui::{DragTarget, Field, Section, SettingsUi, UiHit};
use site_permissions::{ConnectionSecurity, PermState, SitePermEvent, SitePermission, SitePermissions};
use speed_dial::{FaviconCache, HomeUnlocked, OpenTabHint, PinAction, PinStatus, SpeedDialStore, TileAccent};
use update_ui::{UpdateHit, UpdateUi, UpdateUiAction};
use updater::{CheckOrigin, CheckOutcome, UpdateEvent, UpdatePhase, UpdateState};
use win_hello::{HelloAvailability, VerifyOutcome};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::monitor::MonitorHandle;
#[cfg(target_os = "macos")]
use winit::platform::macos::WindowAttributesExtMacOS;
#[cfg(target_os = "windows")]
use winit::platform::windows::{CornerPreference, IconExtWindows, WindowAttributesExtWindows};
#[cfg(target_os = "windows")]
use winit::window::Icon;
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId};
#[cfg(target_os = "windows")]
use wry::{
    MemoryUsageLevel, NewWindowResponse, Rect, ScrollBarStyle, WebContext,
    WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};
#[cfg(not(target_os = "windows"))]
use wry::{
    NewWindowResponse, PageLoadEvent, PermissionKind, PermissionResponse, Rect, WebContext,
    WebViewBuilder,
};
#[cfg(target_os = "macos")]
use wry::WebViewBuilderExtMacos;

/// События жизненного цикла навигации верхнего фрейма WebView2 (с `NavigationId`).
enum NavEvent {
    Starting { nav_id: u64, url: String },
    ContentLoading { nav_id: u64, url: String },
    DomContentLoaded { nav_id: u64, url: String },
    Completed { nav_id: u64, url: String },
}

/// События от WebView2 (приходят из его потоков через прокси)
enum UserEvent {
    Title(u64, String),
    Nav(u64, NavEvent),
    /// Смена адреса без перезагрузки страницы (SPA: `history.pushState` на сайтах и в магазинах)
    UrlChanged(u64, String),
    /// Вкладка начала или остановила воспроизведение звука
    AudioPlaying(u64, bool),
    OpenTab(String),
    /// Горячая клавиша, нажатая, пока фокус в странице (повтор при удержании?)
    Hotkey(Action, bool),
    /// Асинхронный ответ от WebView2 (расширения) или диалога выбора папки
    Ext(ExtEvent),
    /// Событие менеджера загрузок (WebView2, WinHTTP, диалог сохранения/папки, SHA-256)
    Download(DownloadEvent),
    /// IPC-сообщение от доверенной страницы магазина расширений (tab_id, source_url, body)
    StoreIpc(u64, String, String),
    /// Перехват отправки формы входа в WebView2 (tab_id, проверенный WebView2 source_url, body)
    PmCapture(u64, String, String),
    /// IPC-сообщение от встроенной главной страницы Speed Dial (tab_id, source_url, body)
    HomeIpc(u64, String, String),
    /// Снимок исходного кода и DOM-атрибутов от инспектируемой вкладки (origin_tab_id, envelope)
    SourceSnap(u64, String),
    /// IPC-сообщение от вкладки просмотрщика кода страницы (viewer_tab_id, source_url, body)
    SourceUiIpc(u64, String, String),
    /// Результат фоновой HTTP/file загрузки для прямого `view-source:<url>`
    SourceFetched(SourceFetchResult),
    /// Результат сохранения исходного кода через системный диалог Windows
    SourceSaved(u64, Result<Option<PathBuf>, String>),
    /// Фоновая загрузка или обновление иконки сайта главной страницы (host, data_uri)
    FaviconLoaded(String, String),
    /// Асинхронный результат криптооперации или файлового диалога менеджера паролей
    Vault(VaultEvent),
    /// Асинхронное событие менеджера cookie (WebView2 CookieManager или файловый диалог)
    Cookies(CookieEvent),
    /// Событие разрешений сайта и проверки сертификата от WebView2
    SitePerm(SitePermEvent),
    /// Запрос контекстного меню внутри страницы от WebView2
    PageContextMenu(PageContextMenuRequest),
    /// Снимок ПКМ внутри `WKWebView` (macOS JS-мост → `PageContextMenuRequest`)
    #[cfg(not(target_os = "windows"))]
    MacContextMenu(u64, String),
    /// Асинхронные события проверки и загрузки обновлений из GitHub Releases
    Update(UpdateEvent),
    /// Асинхронно снятый и декодированный кадр активной страницы для живого фона меню
    PageCaptured { generation: u64, tab_id: u64, seq: u64, frame: Option<capture::PageFrame> },
    /// Окно погасло — выходим. Через событие: exit() вне обработчика сообщений
    /// не будит цикл winit, и процесс бы завис.
    Exit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TabPlacement {
    End,
    After(u64),
    Reopen { closed_tab_id: u64, fallback_open_idx: Option<usize> },
}

/// Состояние встроенной вкладки просмотрщика исходного кода и атрибутов (`view-source:`).
struct SourceTabState {
    origin_tab_id: Option<u64>,
    target_url: String,
    payload_json: Option<String>,
    pending_req_id: Option<u64>,
    pending_deadline: Option<Instant>,
    viewer_ready: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OverlayKind {
    Settings,
    History,
    Downloads,
    Extensions,
    Passwords,
    Cookies,
    PageInfo,
    IncognitoInfo,
    ContextMenu,
    UpdatePopup,
}

impl From<panel::MenuKind> for OverlayKind {
    fn from(k: panel::MenuKind) -> Self {
        match k {
            panel::MenuKind::Settings => OverlayKind::Settings,
            panel::MenuKind::History => OverlayKind::History,
            panel::MenuKind::Downloads => OverlayKind::Downloads,
            panel::MenuKind::Extensions => OverlayKind::Extensions,
            panel::MenuKind::Passwords => OverlayKind::Passwords,
            panel::MenuKind::Cookies => OverlayKind::Cookies,
        }
    }
}

/// События уровня приложения: маршрутизация оконных событий, мгновенное открытие инкогнито
/// в текущем процессе и живая синхронизация общих настроек между открытыми окнами.
enum AppEvent {
    Window(WindowId, UserEvent),
    OpenIncognito { from: WindowId, url: Option<String> },
    SyncSharedSettings { from: WindowId, settings: Box<Settings> },
}

/// Типизированный прокси конкретного окна поверх общего `EventLoopProxy<AppEvent>`.
#[derive(Clone)]
struct WindowProxy {
    window_id: WindowId,
    inner: EventLoopProxy<AppEvent>,
}

impl WindowProxy {
    fn new(window_id: WindowId, inner: EventLoopProxy<AppEvent>) -> Self {
        Self { window_id, inner }
    }

    fn send_event(&self, ev: UserEvent) -> Result<(), winit::event_loop::EventLoopClosed<AppEvent>> {
        self.inner.send_event(AppEvent::Window(self.window_id, ev))
    }

    fn open_incognito(&self, url: Option<String>) {
        let _ = self.inner.send_event(AppEvent::OpenIncognito { from: self.window_id, url });
    }

    fn sync_shared_settings(&self, settings: &Settings) {
        let _ = self.inner.send_event(AppEvent::SyncSharedSettings {
            from: self.window_id,
            settings: Box::new(settings.clone()),
        });
    }
}

static NEXT_WINDOW_KEY: AtomicU64 = AtomicU64::new(1);

struct App {
    proxy: EventLoopProxy<AppEvent>,
    launch: LaunchMode,
    started: bool,
    shared_gfx: Option<Arc<gfx::SharedGfx>>,
    #[cfg(target_os = "windows")]
    shared_env: Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment>,
    #[cfg(target_os = "windows")]
    app_icon: Option<Icon>,
    windows: HashMap<WindowId, State>,
}

/// Порядок полей важен: сначала уничтожаются вкладки (WebView), окно — последним.
struct State {
    browser: Browser,
    window_key: u64,
    incognito: bool,
    #[cfg(target_os = "windows")]
    shared_env: Option<webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment>,
    #[cfg(target_os = "macos")]
    incognito_data_store: Option<objc2::rc::Retained<objc2_web_kit::WKWebsiteDataStore>>,
    incognito_ui: IncognitoUi,
    settings: Settings,
    ui: SettingsUi,
    history: HistoryStore,
    history_ui: HistoryUi,
    downloads: DownloadStore,
    downloads_ui: DownloadsUi,
    taskbar: Option<TaskbarProgress>,
    extensions: ExtensionsState,
    ext_ui: ExtensionsUi,
    passwords: PasswordStore,
    pm_ui: PasswordsUi,
    cookies: CookieStore,
    cookies_ui: CookiesUi,
    site_perms: SitePermissions,
    page_info_ui: PageInfoUi,
    /// Если «Сведения о сайте» открыты по ПКМ для фоновой вкладки — храним её ID,
    /// чтобы не переключаться на эту вкладку и не менять адресную строку.
    page_info_tab: Option<u64>,
    context_menu_ui: ContextMenuUi,
    #[cfg(not(target_os = "windows"))]
    last_mac_ctx_link: Option<String>,
    #[cfg(not(target_os = "windows"))]
    last_mac_ctx_source: Option<String>,
    update_state: UpdateState,
    update_ui: UpdateUi,
    update_cancel: Option<Arc<AtomicBool>>,
    pending_update_popup: bool,
    speed_dial: SpeedDialStore,
    favicons: FaviconCache,
    home_ipc_token: String,
    home_unlocked: HashMap<u64, HomeUnlocked>,
    source_ipc_token: String,
    source_req_seq: u64,
    source_tabs: HashMap<u64, SourceTabState>,
    /// Поколение сеанса живого захвата страницы (растёт при закрытии меню или смене вкладки)
    page_capture_gen: u64,
    /// Номер последнего изменения страницы при открытом меню
    page_capture_seq: u64,
    /// Вкладка, переведённая в скрытый живой режим (`SetWindowRgn 0×0 + IsVisible=true`) при открытом меню
    overlay_live_tab: Option<u64>,
    /// Сейчас выполняется асинхронный `CapturePreview` + декодирование кадра страницы
    page_capture_in_flight: bool,
    /// Пока шёл захват, пришли новые изменения — снять ещё один кадр сразу после завершения
    page_capture_queued: bool,
    /// Текстура страницы ещё не догнала последнее изменение (чтобы не показывать старую заплатку при закрытии)
    page_backdrop_stale: bool,
    /// Таймер отложенного или запасного запуска `CapturePreview` (ресайз, перезагрузка, страховка RAF)
    page_capture_fallback_at: Option<Instant>,
    /// Список cookie, подготовленный к экспорту в JSON на время выбора файла
    pending_cookie_export: Option<Vec<CookieItem>>,
    /// Дедлайн ожидания асинхронной очистки cookie при выходе (чтобы не зависнуть при закрытии)
    exit_cleanup_until: Option<Instant>,
    /// Анимация закрытия окна уже завершилась, ждём завершения очистки cookie
    fade_done_waiting_exit: bool,
    /// Пароль файла экспорта на время выбора пути в системном диалоге Windows
    pending_export_pass: Option<crypto::SecretString>,
    /// Автоматически открыть диалог ПИН-кода Windows, как только завершится проверка доступности
    pending_auto_hello: bool,
    /// Активная асинхронная операция Windows Hello (удерживается в UI-потоке до завершения)
    pending_hello_prompt: Option<win_hello::PendingHelloPrompt>,
    /// Открыто модальное меню (параметры, расширения, пароли или cookie): страница спрятана, вместо неё снимок
    overlay: Option<OverlayKind>,
    /// Параметры закрылись, страница снова показана — но до этого момента под ней
    /// ещё лежит её чёткий снимок: если она отрисуется с задержкой, мелькнёт он, а не пустота
    patch_until: Option<Instant>,
    web_ctx: WebContext,
    gfx: gfx::Gfx,
    fonts: glyphon::FontSystem,
    bg: Vec<Quad>,
    fg: Vec<Quad>,
    /// Квадраты плавающего слоя поверх интерфейса (перетаскиваемая вкладка)
    fbg: Vec<Quad>,
    ffg: Vec<Quad>,
    /// Квадраты слоя параметров
    obg: Vec<Quad>,
    /// Удерживаем ли Win32-захват мыши (`SetCapture`) на время перетаскивания вкладки
    tab_drag_captured: bool,
    /// Удерживаем ли Win32-захват мыши (`SetCapture`) на время выделения текста в адресной строке
    field_drag_captured: bool,
    scale: f32,
    cursor: (f32, f32),
    cursor_icon: CursorIcon,
    mods: ModifiersState,
    last_frame: Instant,
    /// Период обновления монитора, с
    frame_dt: f32,
    /// Монитор, для которого посчитан `frame_dt`
    monitor: Option<MonitorHandle>,
    /// Фоновый VSync-таймер для `PresentMode::Mailbox` (не блокирует главный Win32/WebView2-поток)
    #[cfg(target_os = "windows")]
    vsync: Option<VsyncPacer>,
    /// Время анимаций: целые периоды обновления экрана, по кадру за период (см. frame)
    clock: f64,
    shown: bool,
    /// Когда снять «невидимость» с окна (после отрисовки страницы)
    reveal_at: Option<Instant>,
    busy: bool,
    /// Идут конечные анимации интерфейса (без учёта бесконечного блика загрузки страницы)
    ui_busy: bool,
    /// Плавное появление/исчезание окна: (начало, появление?)
    fade: Option<(Instant, bool)>,
    /// Окно гаснет перед закрытием — ввод уже не принимаем
    closing: bool,
    /// Последнее нажатие ЛКМ: (время, элемент, позиция, число последовательных кликов)
    last_press: Option<(Instant, Hit, (f32, f32), u8)>,
    clipboard: Option<arboard::Clipboard>,
    proxy: WindowProxy,
    window: Arc<Window>,
}

fn main() {
    let launch = LaunchMode::from_env();
    if !launch.incognito {
        updater::handle_startup_post_update();
    }
    let event_loop = EventLoop::<AppEvent>::with_user_event().build().expect("event loop");
    let proxy = event_loop.create_proxy();
    let mut app = App {
        proxy,
        launch,
        started: false,
        shared_gfx: None,
        #[cfg(target_os = "windows")]
        shared_env: None,
        #[cfg(target_os = "windows")]
        app_icon: None,
        windows: HashMap::new(),
    };
    event_loop.run_app(&mut app).expect("run");
}

impl App {
    fn create_window(
        &mut self,
        el: &ActiveEventLoop,
        incognito: bool,
        initial_url: Option<String>,
        from: Option<WindowId>,
    ) {
        let from_in_process = from.is_some();
        let mut settings = from
            .and_then(|id| self.windows.get(&id))
            .map(|src| src.settings.clone())
            .unwrap_or_else(Settings::load);
        if !incognito && !from_in_process {
            settings.autostart = autostart::sync_on_startup();
        }
        let window_title = if incognito {
            incognito_window_title(settings.lang)
        } else {
            "Violet"
        };
        let mut attrs = Window::default_attributes()
            .with_title(window_title)
            .with_inner_size(LogicalSize::new(1280.0, 800.0))
            .with_min_inner_size(LogicalSize::new(560.0, 320.0))
            .with_decorations(false)
            .with_theme(Some(winit::window::Theme::Dark))
            .with_visible(false); // покажем после первого кадра — без белой вспышки
        #[cfg(target_os = "windows")]
        {
            if self.app_icon.is_none() {
                self.app_icon = Icon::from_resource(1, None).ok();
            }
            // Логотип из ресурсов exe (кэширован в App): заголовок, Alt+Tab и панель задач
            attrs = attrs
                .with_window_icon(self.app_icon.clone())
                .with_taskbar_icon(self.app_icon.clone())
                .with_undecorated_shadow(true)
                .with_corner_preference(CornerPreference::Round);
        }
        #[cfg(target_os = "macos")]
        {
            attrs = attrs.with_has_shadow(true);
        }
        let window = Arc::new(el.create_window(attrs).expect("window"));
        set_cloak(&window, true);
        let loaded_ws = if let Some(src_ws) = from
            .and_then(|id| self.windows.get(&id))
            .and_then(|src| capture_window_state(&src.window))
        {
            Some(if incognito { src_ws.cascaded(28, 28) } else { src_ws })
        } else {
            window_state::WindowState::load().map(|ws| {
                if incognito { ws.cascaded(28, 28) } else { ws }
            })
        };
        #[cfg(target_os = "windows")]
        if let Some(h) = hwnd_of(&window) {
            set_dark_background(h);
            // Возвращаем окно туда и таким, каким его закрыли (пока оно ещё скрыто)
            if let Some(ws) = loaded_ws {
                ws.apply_rect(h);
                if ws.maximized {
                    window.set_maximized(true);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            set_dark_background_window(&window, incognito);
            if let Some(ws) = loaded_ws {
                ws.apply_to_window(&window);
                if ws.maximized {
                    window.set_maximized(true);
                }
            }
        }
        let scale = window.scale_factor() as f32;

        if !from_in_process {
            hotkeys::set_active(&settings.hotkeys);
            i18n::set_current(settings.lang);
            anim::set_speed(settings.anim_speed.factor());
            context_menu::sync_page_menu_hook_config(settings.page_menu_mode, &settings.page_menu_items);
            downloads::sync_hook_config(&settings);
        }
        let mut fonts = gfx::make_font_system_with_locale(settings.lang.bcp47());
        let gfx = if let Some(shared) = &self.shared_gfx {
            gfx::Gfx::from_shared(Arc::clone(shared), window.clone())
        } else {
            let g = gfx::Gfx::new(window.clone());
            self.shared_gfx = Some(g.shared());
            g
        };
        let mut browser = Browser::new(&mut fonts, scale);
        browser.set_incognito(&mut fonts, incognito, settings.lang);
        browser.placeholder = settings.search.placeholder(settings.lang);
        browser.set_tab_trace_config(settings.tab_traces, settings.tab_trace_limit, settings.tab_trace_color);
        browser.set_toolbar_buttons(&settings.toolbar_buttons);
        browser.sound_booster_enabled = settings.sound_booster;
        let size = window.inner_size().to_logical::<f32>(scale as f64);
        browser.size = (size.width, size.height);
        browser.maximized = window.is_maximized();

        // Общий каталог UserDataFolder (Windows WebView2): инкогнито работает через выделенный
        // именованный InPrivate-профиль `VioletIncognito` поверх того же процесса Chromium — без
        // холодного запуска браузерного процесса, без временных папок на диске и с полной изоляцией.
        let profile = platform::data_dir().map(|p| p.join("Profile"));
        #[cfg(target_os = "macos")]
        let incognito_data_store = if incognito {
            objc2_foundation::MainThreadMarker::new().map(|mtm| {
                #[allow(unused_unsafe)]
                unsafe {
                    objc2_web_kit::WKWebsiteDataStore::nonPersistentDataStore(mtm)
                }
            })
        } else {
            None
        };
        let monitor = window.current_monitor();
        let frame_dt = refresh_period(monitor.as_ref());
        #[cfg(target_os = "windows")]
        let vsync = gfx.needs_vsync_pacing().then(|| VsyncPacer::new(window.clone(), frame_dt));

        let lang = settings.lang;
        let (speed_dial, favicons, history, downloads, extensions, cookies, site_perms, passwords) = if incognito {
            (
                SpeedDialStore::empty(),
                FaviconCache::empty(),
                HistoryStore::empty(),
                DownloadStore::empty(),
                ExtensionsState::incognito(lang),
                CookieStore::ephemeral(),
                SitePermissions::ephemeral(),
                PasswordStore::lazy(),
            )
        } else {
            let sd = SpeedDialStore::load();
            let fav = FaviconCache::load_for_hosts(&sd.unique_hosts());
            (
                sd,
                fav,
                HistoryStore::load(),
                DownloadStore::load(lang),
                ExtensionsState::new(lang),
                CookieStore::new(),
                SitePermissions::load(),
                PasswordStore::new(),
            )
        };
        let win_id = window.id();
        let window_key = NEXT_WINDOW_KEY.fetch_add(1, Ordering::Relaxed);
        let mut st = State {
            browser,
            window_key,
            incognito,
            #[cfg(target_os = "windows")]
            shared_env: self.shared_env.clone(),
            #[cfg(target_os = "macos")]
            incognito_data_store,
            incognito_ui: IncognitoUi::new(),
            settings,
            ui: SettingsUi::new(),
            history,
            history_ui: HistoryUi::new(),
            downloads,
            downloads_ui: DownloadsUi::new(),
            taskbar: None,
            extensions,
            ext_ui: ExtensionsUi::new(),
            passwords,
            pm_ui: PasswordsUi::new(),
            cookies,
            cookies_ui: CookiesUi::new(),
            site_perms,
            page_info_ui: PageInfoUi::new(),
            page_info_tab: None,
            context_menu_ui: ContextMenuUi::new(),
            #[cfg(not(target_os = "windows"))]
            last_mac_ctx_link: None,
            #[cfg(not(target_os = "windows"))]
            last_mac_ctx_source: None,
            update_state: UpdateState::default(),
            update_ui: UpdateUi::new(),
            update_cancel: None,
            pending_update_popup: false,
            speed_dial,
            favicons,
            home_ipc_token: if incognito { String::new() } else { speed_dial::generate_ipc_token() },
            home_unlocked: HashMap::new(),
            source_ipc_token: speed_dial::generate_ipc_token(),
            source_req_seq: 1,
            source_tabs: HashMap::new(),
            page_capture_gen: 0,
            page_capture_seq: 0,
            overlay_live_tab: None,
            page_capture_in_flight: false,
            page_capture_queued: false,
            page_backdrop_stale: false,
            page_capture_fallback_at: None,
            pending_cookie_export: None,
            exit_cleanup_until: None,
            fade_done_waiting_exit: false,
            pending_export_pass: None,
            pending_auto_hello: false,
            pending_hello_prompt: None,
            overlay: None,
            patch_until: None,
            web_ctx: WebContext::new(profile),
            gfx,
            fonts,
            bg: Vec::with_capacity(128),
            fg: Vec::with_capacity(32),
            fbg: Vec::with_capacity(8),
            ffg: Vec::with_capacity(8),
            obg: Vec::with_capacity(128),
            tab_drag_captured: false,
            field_drag_captured: false,
            scale,
            cursor: (0.0, 0.0),
            cursor_icon: CursorIcon::Default,
            mods: ModifiersState::empty(),
            last_frame: Instant::now(),
            frame_dt,
            monitor,
            #[cfg(target_os = "windows")]
            vsync,
            clock: 0.0,
            shown: false,
            reveal_at: (!incognito).then(|| Instant::now() + Duration::from_millis(1500)),
            busy: false,
            ui_busy: false,
            fade: None,
            closing: false,
            last_press: None,
            clipboard: None,
            proxy: WindowProxy::new(win_id, self.proxy.clone()),
            window,
        };
        if incognito {
            st.new_tab(initial_url.as_deref());
        } else if let Some(initial) = initial_url {
            if st.settings.restore_tabs {
                let _ = st.restore_session();
            }
            st.new_tab(Some(&initial));
        } else if !(st.settings.restore_tabs && st.restore_session()) {
            st.new_tab(None);
        }
        #[cfg(target_os = "windows")]
        if self.shared_env.is_none()
            && let Some(env) = st.any_webview().map(|wv| wv.environment())
        {
            self.shared_env = Some(env.clone());
            st.shared_env = Some(env);
        }
        st.apply_tracking_prevention();
        st.sync_site_info_indicator();
        if incognito {
            // Рисуем первый кадр и мгновенно снимаем DWM-плащ без задержек и слоёного fade-in —
            // инкогнито появляется за один кадр без пролага и белой вспышки.
            st.frame();
            st.gfx.wait_gpu_frame();
            st.reveal_instant();
            if !st.settings.download_dir.is_empty() {
                st.apply_download_folder();
            }
        } else {
            st.apply_download_folder();
            st.purge_blocked_cookies();
            st.refresh_site_permissions();
            st.sync_site_mute_all();
            st.refresh_extensions();
            st.refresh_favicons_on_startup();
            if st.settings.check_updates_on_startup {
                st.start_update_check(CheckOrigin::Startup);
            }
            st.refresh_win_hello();
            st.frame();
        }
        self.windows.insert(win_id, st);
    }

    fn close_window(&mut self, id: WindowId) {
        let Some(mut st) = self.windows.remove(&id) else {
            return;
        };
        st.cleanup_on_close();
        drop(st);
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.started {
            return;
        }
        self.started = true;
        // Подбираем устаревшие временные папки инкогнито от прежних версий в фоне,
        // не задерживая запуск главного или приватного окна ни на миллисекунду.
        let _ = std::thread::Builder::new()
            .name("violet-incognito-sweep".into())
            .spawn(|| incognito::sweep_stale_temp_profiles(None));
        let incognito = self.launch.incognito;
        let initial_url = self.launch.initial_url.clone();
        self.create_window(el, incognito, initial_url, None);
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        let ids: Vec<WindowId> = self.windows.keys().copied().collect();
        for id in ids {
            self.close_window(id);
        }
        site_permissions::cancel_all_pending_deferrals();
        context_menu::cancel_pending_page_menu();
        downloads::cancel_all_pending_deferrals();
        #[cfg(target_os = "windows")]
        {
            self.shared_env = None;
        }
        self.shared_gfx = None;
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause {
            for st in self.windows.values_mut() {
                st.try_reveal();
                st.try_reveal_active_tab();
                st.check_load_timers();
                st.check_password_timers();
                st.history.check_auto_save();
                st.downloads.check_auto_save();
                let mut need_redraw = false;
                if st.downloads.expire_recent_completed() {
                    st.sync_downloads_indicator();
                    need_redraw = true;
                }
                st.check_exit_cleanup();
                st.check_page_capture_timer();
                st.check_source_snap_timers();
                // Таймер мигания курсора в адресной строке (остальные проверки сами запрашивают кадр при изменениях)
                if need_redraw || (st.browser.field.focused && !st.browser.field.has_selection()) {
                    st.window.request_redraw();
                }
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if self.windows.is_empty() {
            return;
        }
        let mut wake: Option<Instant> = None;
        for st in self.windows.values_mut() {
            st.try_reveal();
            st.try_reveal_active_tab();
            st.expire_patch();
            st.check_load_timers();
            st.check_password_timers();
            st.history.check_auto_save();
            st.downloads.check_auto_save();
            if st.downloads.expire_recent_completed() {
                st.sync_downloads_indicator();
                st.window.request_redraw();
            }
            st.check_exit_cleanup();
            st.check_page_capture_timer();
            st.check_source_snap_timers();
            if !st.ui_busy && st.browser.has_retired() {
                st.browser.drop_retired();
            }
            // В покое не рисуем вообще. Просыпаемся только ради мигания курсора, проявления окна,
            // проявления новой вкладки, таймеров загрузки/паролей и чтобы выбросить снимок из-под страницы.
            let mut push_wake = |t: Instant| {
                wake = Some(wake.map_or(t, |w| w.min(t)));
            };
            if let Some(t) = st.reveal_at {
                push_wake(t);
            }
            if let Some(t) = st.browser.next_load_timer() {
                push_wake(t);
            }
            if let Some(t) = st.exit_cleanup_until {
                push_wake(t);
            }
            if let Some(t) = st.patch_until {
                push_wake(t);
            }
            if let Some(t) = st.page_capture_fallback_at {
                push_wake(t);
            }
            if let Some(t) = st.passwords.next_timer(st.settings.vault_lock_minutes) {
                push_wake(t);
            }
            if let Some(t) = st.history.next_flush_time() {
                push_wake(t);
            }
            if let Some(t) = st.downloads.next_flush_time() {
                push_wake(t);
            }
            if let Some(t) = st.downloads.next_banner_deadline() {
                push_wake(t);
            }
            if let Some(t) = st.next_source_snap_deadline() {
                push_wake(t);
            }
            if let Some(poll) = st.active_tab_reveal_poll() {
                push_wake(Instant::now() + poll);
            }
            if st.browser.field.focused && !st.browser.field.has_selection() && !st.busy {
                let ms = st.browser.field.blink_epoch.elapsed().as_millis() as u64;
                let next = 530 - ms % 530;
                push_wake(Instant::now() + Duration::from_millis(next + 1));
            }
        }
        el.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: AppEvent) {
        match ev {
            AppEvent::OpenIncognito { from, url } => {
                let clean = url.as_deref().and_then(incognito::sanitize_launch_url);
                self.create_window(el, true, clean, Some(from));
                return;
            }
            AppEvent::SyncSharedSettings { from, settings } => {
                for (&id, st) in &mut self.windows {
                    if id != from {
                        st.apply_synced_settings(&settings);
                    }
                }
                return;
            }
            AppEvent::Window(win_id, UserEvent::Exit) => {
                self.close_window(win_id);
                if self.windows.is_empty() {
                    el.exit();
                }
                return;
            }
            AppEvent::Window(win_id, ev) => {
                let Some(st) = self.windows.get_mut(&win_id) else {
                    return;
                };
                // Незагруженная восстановленная вкладка держит пустышку — её события не нужны
                if let UserEvent::Title(id, _)
                | UserEvent::Nav(id, _)
                | UserEvent::UrlChanged(id, _)
                | UserEvent::AudioPlaying(id, _) = &ev
                {
                    if st.browser.tab(*id).is_some_and(|t| t.pending.is_some() || t.closing) {
                        return;
                    }
                }
                match ev {
                    UserEvent::Title(id, title) => {
                        if st.source_tabs.contains_key(&id)
                            && (title.trim().is_empty() || title.trim().eq_ignore_ascii_case("about:blank"))
                        {
                            return;
                        }
                        let title = if title.trim().is_empty() {
                            st.browser
                                .tab(id)
                                .map(|t| {
                                    if browser::is_home(&t.url) {
                                        st.home_tab_title().to_string()
                                    } else {
                                        browser::display_url(&t.url).to_string()
                                    }
                                })
                                .unwrap_or_default()
                        } else {
                            title
                        };
                        st.browser.set_title(&mut st.fonts, id, &title);
                        if !st.incognito
                            && st.settings.save_history
                            && let Some(url) = st.browser.tab(id).map(|t| t.url.clone())
                        {
                            st.history.update_tab_title(id, &url, &title);
                        }
                    }
                    UserEvent::Nav(id, nav) => {
                        st.handle_nav_event(id, nav);
                    }
                    UserEvent::UrlChanged(id, url) => {
                        if st.source_tabs.contains_key(&id) {
                            if url == "about:blank" || url.starts_with("data:") {
                                return;
                            }
                            st.source_tabs.remove(&id);
                        }
                        let new_host = site_permissions::extract_host(&url);
                        let active_id = st.browser.active;
                        let field_focused = st.browser.field.focused;
                        if let Some(t) = st.browser.tab_mut(id) {
                            if t.cert_error.as_ref().is_some_and(|e| new_host.as_deref() != Some(e.host.as_str())) {
                                t.cert_error = None;
                            }
                            let url_changed = t.url != url;
                            t.url = url.clone();
                            if url_changed && !browser::is_home(&url) && (id != active_id || !field_focused) {
                                t.url_draft = None;
                            }
                        }
                        if !browser::is_home(&url) {
                            st.home_unlocked.remove(&id);
                        }
                        if !st.incognito && st.settings.save_history {
                            st.history.record_visit(id, &url, None);
                        }
                        st.dismiss_mismatched_pending(id, &url);
                        st.sync_tab_mute(id);
                        st.sync_password_indicators();
                        st.sync_site_info_indicator();
                    }
                    UserEvent::AudioPlaying(id, playing) => {
                        if let Some(t) = st.browser.tab_mut(id)
                            && !t.closing
                            && t.audible != playing
                        {
                            t.audible = playing;
                            st.window.request_redraw();
                        }
                    }
                    UserEvent::OpenTab(url) => st.new_tab(Some(&url)),
                    UserEvent::Exit => {}
                    UserEvent::Hotkey(a, repeat) => {
                        if !(st.overlay == Some(OverlayKind::Settings) && st.ui.is_open() && st.ui.is_recording_hotkey())
                            && (!repeat || a.repeats())
                        {
                            st.run_action(a);
                        }
                    }
                    UserEvent::Ext(ev) => st.handle_ext_event(ev),
                    UserEvent::Download(ev) => st.handle_download_event(ev),
                    UserEvent::StoreIpc(tab_id, source, body) => st.handle_store_ipc(tab_id, &source, &body),
                    UserEvent::PmCapture(tab_id, source, body) => st.handle_pm_capture(tab_id, &source, &body),
                    UserEvent::HomeIpc(tab_id, source, body) => st.handle_home_ipc(tab_id, &source, &body),
                    UserEvent::SourceSnap(origin_tab_id, body) => st.handle_source_snap(origin_tab_id, &body),
                    UserEvent::SourceUiIpc(tab_id, source, body) => st.handle_source_ui_ipc(tab_id, &source, &body),
                    UserEvent::SourceFetched(res) => st.handle_source_fetched(res),
                    UserEvent::SourceSaved(tab_id, res) => st.handle_source_saved(tab_id, res),
                    UserEvent::FaviconLoaded(host, uri) => {
                        if st.favicons.set_and_save(&host, uri) {
                            st.sync_all_home_tabs();
                        }
                    }
                    UserEvent::Vault(ev) => st.handle_vault_event(ev),
                    UserEvent::Cookies(ev) => st.handle_cookie_event(ev),
                    UserEvent::SitePerm(ev) => st.handle_site_perm_event(ev),
                    UserEvent::PageContextMenu(req) => st.handle_page_context_menu(req),
                    #[cfg(not(target_os = "windows"))]
                    UserEvent::MacContextMenu(tab_id, json) => st.handle_mac_context_menu(tab_id, &json),
                    UserEvent::Update(ev) => st.handle_update_event(ev),
                    UserEvent::PageCaptured { generation, tab_id, seq, frame } => {
                        st.handle_page_captured(generation, tab_id, seq, frame);
                    }
                }
                st.window.request_redraw();
            }
        }
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(st) = self.windows.get_mut(&id) else { return };
        // Окно уже гаснет — только дорисовываем
        if st.closing && !matches!(event, WindowEvent::RedrawRequested | WindowEvent::Resized(_)) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => st.begin_close(),
            WindowEvent::RedrawRequested => st.frame(),
            WindowEvent::Resized(size) => {
                st.end_patch(); // снимок другого размера под страницу уже не подходит
                if st.overlay == Some(OverlayKind::PageInfo) && st.page_info_ui.is_open() {
                    st.page_info_ui.close();
                }
                if st.overlay == Some(OverlayKind::IncognitoInfo) && st.incognito_ui.is_open() {
                    st.incognito_ui.close();
                }
                if st.overlay == Some(OverlayKind::ContextMenu) && st.context_menu_ui.is_open() {
                    st.close_context_menu();
                }
                st.gfx.resize(size.width, size.height);
                let l = size.to_logical::<f32>(st.scale as f64);
                st.browser.size = (l.width, l.height);
                st.browser.maximized = st.window.is_maximized();
                st.update_page_bounds();
                if st.overlay.is_some() {
                    st.schedule_page_backdrop_capture_after(Duration::from_millis(80));
                }
                st.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                st.scale = scale_factor as f32;
                st.browser.set_scale(&mut st.fonts, st.scale);
                st.check_monitor();
            }
            WindowEvent::Moved(_) => st.check_monitor(),
            WindowEvent::ModifiersChanged(m) => {
                st.mods = m.state();
                if st.overlay == Some(OverlayKind::Settings) && st.ui.is_open() && st.ui.is_recording_hotkey() {
                    st.ui.set_recording_mods(primary_mod_for_recording(st.mods), st.mods.shift_key(), st.mods.alt_key());
                    st.window.request_redraw();
                }
            }
            WindowEvent::Focused(false) => {
                // Фокус ушёл (в страницу или другое окно)
                let mut redraw = false;
                if st.overlay == Some(OverlayKind::ContextMenu) && st.context_menu_ui.is_open() {
                    st.close_context_menu();
                    redraw = true;
                }
                if st.ui.is_recording_hotkey() {
                    st.ui.cancel_recording();
                    redraw = true;
                }
                if st.ui.is_editing_number() {
                    st.commit_number_edit();
                    redraw = true;
                }
                if st.browser.has_field_drag() || st.field_drag_captured {
                    st.end_field_drag();
                    redraw = false;
                }
                if st.browser.field.focused {
                    st.browser.blur_field();
                    redraw = true;
                }
                if st.context_menu_ui.volume_dragging.take().is_some() {
                    redraw = true;
                }
                if st.browser.pressed.take().is_some() {
                    redraw = true;
                }
                if (st.browser.has_tab_drag() || st.tab_drag_captured)
                    && (!st.tab_drag_captured || !has_mouse_capture(&st.window))
                {
                    st.end_tab_drag(false);
                    redraw = false; // end_tab_drag уже запросил перерисовку
                }
                st.browser.middle_pressed = None;
                if redraw {
                    st.window.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let l = position.to_logical::<f32>(st.scale as f64);
                st.cursor = (l.x, l.y);
                if st.browser.has_field_drag() {
                    if st.field_drag_captured && !has_mouse_capture(&st.window) {
                        st.end_field_drag();
                    } else {
                        let changed = st.browser.update_field_drag(st.cursor.0);
                        if changed || st.browser.needs_field_autoscroll(st.cursor.0) {
                            st.window.request_redraw();
                        }
                    }
                } else if st.browser.has_tab_drag() {
                    if st.tab_drag_captured && !has_mouse_capture(&st.window) {
                        st.end_tab_drag(false);
                    } else {
                        let was_active = st.browser.is_dragging_tab();
                        if st.browser.update_tab_drag(st.cursor.0) {
                            if !was_active && st.browser.is_dragging_tab() {
                                st.set_cursor(CursorIcon::Default);
                                if let Some(t) = st.browser.active_tab() {
                                    let _ = t.webview.focus_parent();
                                }
                            }
                            st.window.request_redraw();
                        }
                    }
                } else {
                    st.update_hover();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if st.browser.has_tab_drag()
                    || st.browser.has_field_drag()
                    || st.ui.dragging.is_some()
                    || st.context_menu_ui.volume_dragging.is_some()
                {
                    return;
                }
                st.cursor = (-1.0, -1.0);
                st.update_hover();
            }
            WindowEvent::MouseInput { state, button, .. } => st.mouse(state, button),
            WindowEvent::MouseWheel { delta, .. } => st.wheel(delta),
            // Синтетические нажатия winit присылает, когда окно получает фокус, — за все
            // клавиши, зажатые в этот миг, да ещё с текстом без учёта Ctrl. Ctrl+, в странице
            // открывает параметры, фокус переходит в окно — и зажатая «,» прилетала в поиск
            // буквой «б». Настоящие нажатия и так приходят обычными событиями.
            WindowEvent::KeyboardInput { is_synthetic: true, .. } => {}
            WindowEvent::KeyboardInput { event, .. } => match event.state {
                ElementState::Pressed => st.key(&event),
                ElementState::Released => st.key_up(&event),
            },
            _ => {}
        }
    }
}

impl State {
    fn set_cursor(&mut self, icon: CursorIcon) {
        if self.cursor_icon != icon {
            self.cursor_icon = icon;
            self.window.set_cursor(icon);
        }
    }

    fn schedule_next_frame(&self) {
        #[cfg(target_os = "windows")]
        if let Some(vsync) = &self.vsync {
            vsync.schedule();
            return;
        }
        self.window.request_redraw();
    }

    fn cancel_next_frame(&self) {
        #[cfg(target_os = "windows")]
        if let Some(vsync) = &self.vsync {
            vsync.cancel();
        }
    }

    fn frame(&mut self) {
        let now = Instant::now();
        let gap = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;
        let dt = compute_frame_dt(gap, self.frame_dt);
        self.clock += dt as f64;

        self.check_load_timers();
        let blurred_modal_active = self.settings.backdrop_blur > 0
            && matches!(
                self.overlay,
                Some(
                    OverlayKind::Settings
                        | OverlayKind::History
                        | OverlayKind::Downloads
                        | OverlayKind::Extensions
                        | OverlayKind::Passwords
                        | OverlayKind::Cookies
                )
            );
        self.browser.freeze_ambient = blurred_modal_active;
        let had_strip_motion = self.browser.strip_busy();
        self.busy = self.browser.step(dt);
        self.browser.sync_field_label(&mut self.fonts);
        if self.browser.has_field_drag() {
            if self.field_drag_captured && !has_mouse_capture(&self.window) {
                self.end_field_drag();
            } else {
                self.busy |= self.browser.step_field_autoscroll(self.cursor.0, dt);
            }
        }
        let panel_max_h = settings::settings_panel_max_height(self.settings.settings_height_stretch);
        let overlay_busy = match self.overlay {
            Some(OverlayKind::Settings) => {
                self.ui.update(&mut self.fonts, self.scale, dt, &self.settings, self.browser.size)
            }
            Some(OverlayKind::History) => {
                self.history_ui.set_max_height(panel_max_h);
                let active_url = self.active_tab_url();
                self.history_ui.update(
                    &mut self.fonts,
                    self.scale,
                    dt,
                    &self.history,
                    &active_url,
                    if self.incognito { true } else { self.settings.save_history },
                    self.settings.clear_history_on_exit,
                    self.settings.history_display_scope,
                    self.settings.history_display_limit,
                    self.settings.lang,
                    self.browser.size,
                )
            }
            Some(OverlayKind::Downloads) => {
                self.downloads_ui.set_max_height(panel_max_h);
                self.downloads_ui.update(
                    &mut self.fonts,
                    self.scale,
                    dt,
                    &self.downloads,
                    self.settings.download_display_scope,
                    self.settings.download_display_limit,
                    self.settings.lang,
                    self.browser.size,
                )
            }
            Some(OverlayKind::Extensions) => {
                self.ext_ui.set_max_height(panel_max_h);
                self.ext_ui.update(&mut self.fonts, self.scale, dt, &self.extensions, self.settings.lang, self.browser.size)
            }
            Some(OverlayKind::Passwords) => {
                self.pm_ui.set_max_height(panel_max_h);
                let active_url = self.active_tab_url();
                self.pm_ui.update(
                    &mut self.fonts,
                    self.scale,
                    dt,
                    &self.passwords,
                    &active_url,
                    self.settings.lang,
                    self.browser.size,
                )
            }
            Some(OverlayKind::Cookies) => {
                self.cookies_ui.set_max_height(panel_max_h);
                let active_url = self.active_tab_url();
                self.cookies_ui.update(
                    &mut self.fonts,
                    self.scale,
                    dt,
                    &self.cookies,
                    &active_url,
                    self.settings.clear_cookies_on_exit,
                    self.settings.lang,
                    self.browser.size,
                )
            }
            Some(OverlayKind::PageInfo) => {
                let target_id = self.page_info_target_tab_id();
                let target_url = self.tab_url(target_id);
                let sec = self.tab_security(target_id);
                let pending = self.site_perms.pending_for_tab(target_id);
                let pending_count = self.site_perms.pending_count_for_tab(target_id);
                let ctx = PageInfoCtx {
                    url: &target_url,
                    security: &sec,
                    perms: &self.site_perms,
                    cookies: &self.cookies,
                    pending,
                    pending_count,
                    lang: self.settings.lang,
                    anchor: self.browser.site_info_anchor(),
                    win: self.browser.size,
                };
                self.page_info_ui.update(&mut self.fonts, self.scale, dt, &ctx)
            }
            Some(OverlayKind::IncognitoInfo) => {
                let ctx = IncognitoCtx {
                    open_tabs: self.browser.open_ids().len(),
                    tracking: self.effective_tracking_prevention(),
                    lang: self.settings.lang,
                    anchor: self.browser.incognito_badge_anchor(),
                    win: self.browser.size,
                };
                self.incognito_ui.update(&mut self.fonts, self.scale, dt, &ctx)
            }
            Some(OverlayKind::ContextMenu) => {
                self.context_menu_ui.update(&mut self.fonts, self.scale, dt, self.browser.size)
            }
            Some(OverlayKind::UpdatePopup) => {
                self.update_ui.update(
                    &mut self.fonts,
                    self.scale,
                    dt,
                    &self.update_state,
                    self.settings.lang,
                    self.browser.size,
                )
            }
            None => false,
        };
        let fade_busy = self.step_fade();
        self.busy |= overlay_busy | fade_busy;
        self.ui_busy = self.browser.ui_busy() || overlay_busy || fade_busy;

        // Меню закрылось — возвращаем живую страницу вместо снимка. Сам снимок пока
        // остаётся на её месте (см. `patch_until`): этот кадр выглядит так же, как последний
        // кадр закрывания, так что неважно, когда именно страница появится поверх.
        let closed = match self.overlay {
            Some(OverlayKind::Settings) => self.ui.finished_closing(),
            Some(OverlayKind::History) => self.history_ui.finished_closing(),
            Some(OverlayKind::Downloads) => self.downloads_ui.finished_closing(),
            Some(OverlayKind::Extensions) => self.ext_ui.finished_closing(),
            Some(OverlayKind::Passwords) => self.pm_ui.finished_closing(),
            Some(OverlayKind::Cookies) => self.cookies_ui.finished_closing(),
            Some(OverlayKind::PageInfo) => self.page_info_ui.finished_closing(),
            Some(OverlayKind::IncognitoInfo) => self.incognito_ui.finished_closing(),
            Some(OverlayKind::ContextMenu) => self.context_menu_ui.finished_closing(),
            Some(OverlayKind::UpdatePopup) => self.update_ui.finished_closing(),
            None => false,
        };
        if closed {
            let was = self.overlay.take();
            match was {
                Some(OverlayKind::Settings) => self.ui.snap_closed(),
                Some(OverlayKind::History) => self.history_ui.snap_closed(),
                Some(OverlayKind::Downloads) => self.downloads_ui.snap_closed(),
                Some(OverlayKind::Extensions) => self.ext_ui.snap_closed(),
                Some(OverlayKind::Passwords) => self.pm_ui.snap_closed(),
                Some(OverlayKind::Cookies) => self.cookies_ui.snap_closed(),
                Some(OverlayKind::PageInfo) => {
                    self.page_info_ui.snap_closed();
                    self.page_info_tab = None;
                    self.browser.site_info_open = false;
                }
                Some(OverlayKind::IncognitoInfo) => {
                    self.incognito_ui.snap_closed();
                    self.browser.incognito_info_open = false;
                }
                Some(OverlayKind::ContextMenu) => {
                    if let Some(req_id) = self.context_menu_ui.take_page_req_id() {
                        context_menu::complete_page_menu(req_id, None);
                    }
                    self.context_menu_ui.snap_closed();
                }
                Some(OverlayKind::UpdatePopup) => {
                    self.update_ui.snap_closed();
                }
                None => {}
            }
            let active_is_home = self.browser.active_tab().is_some_and(|t| browser::is_home(&t.url));
            self.reset_page_capture_state();
            let skip_stale_patch = self.page_backdrop_stale;
            self.page_backdrop_stale = false;
            if skip_stale_patch {
                self.patch_until = None;
                self.gfx.clear_backdrop();
            } else {
                self.patch_until = Some(Instant::now() + PATCH_HOLD);
            }
            let bounds = self.page_bounds();
            let active_id = self.browser.active;
            if let Some(t) = self.browser.tab_mut(active_id) {
                if t.reveal.ready {
                    if t.reveal.clipped {
                        set_tab_clipped(t, false);
                    }
                    let _ = t.webview.set_bounds(bounds);
                    let _ = t.webview.set_visible(true);
                    let _ = t.webview.focus();
                } else {
                    begin_clipped_reveal(t, bounds);
                }
            }
            if skip_stale_patch && active_is_home {
                self.push_home_state(active_id);
            }
            self.try_reveal_active_tab();
            self.update_hover();
            if !matches!(
                was,
                Some(OverlayKind::PageInfo | OverlayKind::IncognitoInfo | OverlayKind::ContextMenu)
            ) {
                self.maybe_present_pending_permission();
            }
            if !matches!(was, Some(OverlayKind::UpdatePopup)) {
                self.maybe_present_update_popup();
            }
        }

        self.bg.clear();
        self.fg.clear();
        self.fbg.clear();
        self.ffg.clear();
        self.obg.clear();
        let mut texts = Vec::with_capacity(64);
        let mut ftexts = Vec::with_capacity(4);
        let mut otexts = Vec::with_capacity(64);
        let time = self.clock as f32;
        self.browser.build(
            time,
            &mut self.bg,
            &mut self.fg,
            &mut texts,
            &mut self.fbg,
            &mut self.ffg,
            &mut ftexts,
        );
        let overlay = match self.overlay {
            Some(OverlayKind::Settings) => {
                let bounds = self.ui.build(&mut self.obg, &mut otexts);
                let strength = self.settings.backdrop_blur as f32 / 100.0;
                Some(gfx::Overlay {
                    blur: self.ui.blur() * strength,
                    dim: self.ui.dim(),
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::History) => {
                let bounds = self.history_ui.build(&mut self.obg, &mut otexts);
                let strength = self.settings.backdrop_blur as f32 / 100.0;
                Some(gfx::Overlay {
                    blur: self.history_ui.blur() * strength,
                    dim: self.history_ui.dim(),
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.history_ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::Downloads) => {
                let bounds = self.downloads_ui.build(&mut self.obg, &mut otexts);
                let strength = self.settings.backdrop_blur as f32 / 100.0;
                Some(gfx::Overlay {
                    blur: self.downloads_ui.blur() * strength,
                    dim: self.downloads_ui.dim(),
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.downloads_ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::Extensions) => {
                let bounds = self.ext_ui.build(&mut self.obg, &mut otexts);
                let strength = self.settings.backdrop_blur as f32 / 100.0;
                Some(gfx::Overlay {
                    blur: self.ext_ui.blur() * strength,
                    dim: self.ext_ui.dim(),
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.ext_ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::Passwords) => {
                let bounds = self.pm_ui.build(&mut self.obg, &mut otexts);
                let strength = self.settings.backdrop_blur as f32 / 100.0;
                Some(gfx::Overlay {
                    blur: self.pm_ui.blur() * strength,
                    dim: self.pm_ui.dim(),
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.pm_ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::Cookies) => {
                let bounds = self.cookies_ui.build(&mut self.obg, &mut otexts);
                let strength = self.settings.backdrop_blur as f32 / 100.0;
                Some(gfx::Overlay {
                    blur: self.cookies_ui.blur() * strength,
                    dim: self.cookies_ui.dim(),
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.cookies_ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::PageInfo) => {
                let bounds = self.page_info_ui.build(&mut self.obg, &mut otexts);
                Some(gfx::Overlay {
                    blur: 0.0,
                    dim: [0.0; 4],
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.page_info_ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::IncognitoInfo) => {
                let bounds = self.incognito_ui.build(&mut self.obg, &mut otexts);
                Some(gfx::Overlay {
                    blur: 0.0,
                    dim: [0.0; 4],
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.incognito_ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::ContextMenu) => {
                let bounds = self.context_menu_ui.build(&mut self.obg, &mut otexts);
                Some(gfx::Overlay {
                    blur: 0.0,
                    dim: [0.0; 4],
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.context_menu_ui.alpha(),
                    bounds,
                })
            }
            Some(OverlayKind::UpdatePopup) => {
                let bounds = self.update_ui.build(&mut self.obg, &mut otexts);
                Some(gfx::Overlay {
                    blur: 0.0,
                    dim: [0.0; 4],
                    layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                    alpha: self.update_ui.alpha(),
                    bounds,
                })
            }
            None => None,
        };
        // Место страницы в физических пикселях — с тем же округлением, что и у самой страницы
        let page_rect = self.page_rect_px();
        self.gfx.render(
            &mut self.fonts,
            self.browser.chrome_palette().strip_bg,
            gfx::Layer { bg: &self.bg, texts: &texts, fg: &self.fg },
            gfx::Layer { bg: &self.fbg, texts: &ftexts, fg: &self.ffg },
            overlay,
            page_rect,
            self.patch_until.is_some(),
        );

        if !self.shown {
            self.shown = true;
            self.window.set_visible(true);
        }
        if self.busy {
            self.schedule_next_frame();
        } else {
            self.cancel_next_frame();
        }
        // Список меню мог прокрутиться или вкладки съехать под неподвижным курсором
        if self.overlay_open() || had_strip_motion || self.browser.strip_busy() {
            self.update_hover();
        }
    }

    /// Окно перешло на другой монитор — берём его частоту обновления
    fn check_monitor(&mut self) {
        let m = self.window.current_monitor();
        if m != self.monitor {
            self.frame_dt = refresh_period(m.as_ref());
            self.monitor = m;
            #[cfg(target_os = "windows")]
            if let Some(vsync) = &self.vsync {
                vsync.set_frame_dt(self.frame_dt);
            }
        }
    }

    /// Мгновенно снимает DWM-плащ / прозрачность окна после рендера первого кадра (для запуска инкогнито).
    fn reveal_instant(&mut self) {
        self.reveal_at = None;
        self.fade = None;
        self.check_monitor();
        set_alpha(&self.window, None);
        set_cloak(&self.window, false);
        self.window.focus_window();
        self.maybe_present_pending_permission();
        self.maybe_present_update_popup();
    }

    /// Открывает новое окно инкогнито мгновенно внутри текущего процесса (общий GPU + WebView2).
    fn open_incognito_window(&self, url: Option<&str>) {
        self.proxy.open_incognito(url.map(str::to_string));
    }

    /// Сохраняет общие настройки на диск и мгновенно синхронизирует их с другими открытыми окнами.
    fn save_and_sync_settings(&self) {
        self.settings.save();
        self.proxy.sync_shared_settings(&self.settings);
    }

    /// Применяет настройки, изменённые пользователем в другом открытом окне того же процесса.
    fn apply_synced_settings(&mut self, incoming: &Settings) {
        let lang_changed = self.settings.lang != incoming.lang;
        let tracking_changed = self.settings.tracking_prevention != incoming.tracking_prevention
            || self.settings.incognito_strict_tracking != incoming.incognito_strict_tracking;
        let dl_dir_changed = self.settings.download_dir != incoming.download_dir;
        self.settings = incoming.clone();
        self.browser.placeholder = self.settings.search.placeholder(self.settings.lang);
        self.sync_tab_trace_config();
        self.sync_toolbar_buttons();
        self.browser.sound_booster_enabled = self.settings.sound_booster;
        self.apply_memory_levels();
        if lang_changed {
            self.apply_language();
        }
        if tracking_changed {
            self.apply_tracking_prevention();
            if self.incognito {
                self.sync_all_home_tabs();
            }
        }
        if dl_dir_changed {
            self.apply_download_folder();
        }
        self.sync_hotkeys_to_tabs();
        self.sync_page_menu_config();
        self.window.request_redraw();
    }

    /// Корректно завершает ресурсы одного окна перед его удалением (не затрагивая другие окна).
    fn cleanup_on_close(&mut self) {
        if !self.incognito {
            save_window_state(&self.window);
            self.save_session();
            if self.settings.clear_history_on_exit {
                self.history.clear_all();
            } else {
                self.history.flush_if_dirty();
            }
            // Запасная синхронная очистка cookie при внезапном выходе
            if let Some(wv) = self.any_webview() {
                cookies::delete_all_cookies_sync_if_unrestricted(
                    wv,
                    self.settings.clear_cookies_on_exit,
                    &self.cookies.rules,
                );
            }
        }
        // Завершаем отложенные запросы разрешений, контекстного меню и загрузок только этого окна
        for req in self.site_perms.take_all_pending() {
            site_permissions::resolve_pending_request(req.id, PermState::Deny, false);
        }
        if let Some(req_id) = self.context_menu_ui.take_page_req_id() {
            context_menu::complete_page_menu(req_id, None);
        }
        self.downloads.cancel_window_on_exit(self.window_key);
        if !self.incognito {
            self.downloads.flush_if_dirty();
        }
        if let Some(cancel) = self.update_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        // Немедленно очищаем секреты менеджера паролей из RAM и буфера обмена
        self.passwords.clear_clipboard_now();
        self.passwords.lock();
        self.pm_ui.clear_secrets();
        self.pending_export_pass = None;
        self.pending_hello_prompt = None;
        // Сначала прячем окно, потом разрушаем вкладки и графику —
        // иначе на миг видна пустая (белая) подложка окна
        set_cloak(&self.window, true);
        self.window.set_visible(false);
        self.browser.tabs.clear();
        self.browser.drop_retired();
    }

    fn try_reveal(&mut self) {
        if self.reveal_at.is_some_and(|t| Instant::now() >= t) {
            self.reveal_at = None;
            self.check_monitor();
            // Окно проявляется из полной прозрачности
            set_alpha(&self.window, Some(0));
            set_cloak(&self.window, false);
            self.window.focus_window();
            self.fade = Some((Instant::now(), true));
            self.maybe_present_pending_permission();
            self.maybe_present_update_popup();
            self.window.request_redraw();
        }
    }

    /// Закрыть браузер: сначала окно плавно гаснет, потом выходим
    fn begin_close(&mut self) {
        if self.closing {
            return;
        }
        self.end_tab_drag(false);
        self.end_field_drag();
        self.closing = true;
        for req in self.site_perms.take_all_pending() {
            site_permissions::resolve_pending_request(req.id, PermState::Deny, false);
        }
        if let Some(req_id) = self.context_menu_ui.take_page_req_id() {
            context_menu::complete_page_menu(req_id, None);
        }
        if let Some(cancel) = self.update_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if !self.incognito {
            if self.settings.clear_history_on_exit {
                self.history.clear_all();
                if let Some(wv) = self.any_webview() {
                    history::clear_webview_history(wv, ClearRange::AllTime);
                }
            } else {
                self.history.flush_if_dirty();
            }
            // Запускаем очистку cookie при выходе параллельно с анимацией исчезновения окна
            if let Some(wv) = self.any_webview() {
                let proxy = self.proxy.clone();
                let pending = cookies::cleanup_on_exit(
                    wv,
                    self.settings.clear_cookies_on_exit,
                    self.cookies.rules.clone(),
                    move || {
                        let _ = proxy.send_event(UserEvent::Cookies(CookieEvent::ExitCleanupDone));
                    },
                );
                if pending {
                    self.exit_cleanup_until = Some(Instant::now() + Duration::from_millis(1500));
                }
            }
        }
        if self.reveal_at.is_some() {
            if self.exit_cleanup_until.is_some() {
                self.fade_done_waiting_exit = true;
            } else {
                let _ = self.proxy.send_event(UserEvent::Exit); // окно ещё не показано — гасить нечего
            }
            return;
        }
        // Если окно не успело проявиться до конца — гаснем с текущей прозрачности
        let start = match self.fade {
            Some((t0, true)) => {
                let k = 1.0 - fade_k(t0, FADE_IN);
                let back = Duration::from_secs_f32(FADE_OUT * k / anim::speed());
                Instant::now().checked_sub(back).unwrap_or_else(Instant::now)
            }
            _ => Instant::now(),
        };
        set_alpha(&self.window, Some(255));
        self.fade = Some((start, false));
        self.window.request_redraw();
    }

    fn check_exit_cleanup(&mut self) {
        if !self.fade_done_waiting_exit {
            return;
        }
        let ready = self.exit_cleanup_until.is_none_or(|deadline| Instant::now() >= deadline);
        if ready {
            self.exit_cleanup_until = None;
            self.fade_done_waiting_exit = false;
            let _ = self.proxy.send_event(UserEvent::Exit);
        }
    }

    /// Шаг появления/исчезания окна. true — анимация ещё идёт.
    fn step_fade(&mut self) -> bool {
        let Some((t0, opening)) = self.fade else { return false };
        let k = fade_k(t0, if opening { FADE_IN } else { FADE_OUT });
        // Ease-out: быстро стартует и мягко доезжает
        let e = 1.0 - (1.0 - k).powi(3);
        let a = if opening { e } else { 1.0 - e };
        if k >= 1.0 {
            self.fade = None;
            if opening {
                set_alpha(&self.window, None); // обычное окно — без накладных расходов
            } else {
                set_alpha(&self.window, Some(0));
                if self.exit_cleanup_until.is_some() {
                    self.fade_done_waiting_exit = true;
                    self.check_exit_cleanup();
                } else {
                    let _ = self.proxy.send_event(UserEvent::Exit);
                }
            }
            return false;
        }
        set_alpha(&self.window, Some((a * 255.0).round() as u8));
        true
    }

    fn page_rect_px(&self) -> [f32; 4] {
        let (x, y, w, h) = self.browser.page_rect();
        let s = self.scale;
        [(x * s).round(), (y * s).round(), (w * s).round().max(1.0), (h * s).round().max(1.0)]
    }

    fn page_rect_u32(&self) -> [u32; 4] {
        let r = self.page_rect_px();
        [r[0].max(0.0) as u32, r[1].max(0.0) as u32, r[2].max(1.0) as u32, r[3].max(1.0) as u32]
    }

    fn page_size_px(&self) -> (i32, i32) {
        let (_, _, w, h) = self.browser.page_rect();
        let s = self.scale;
        ((w * s).round().max(1.0) as i32, (h * s).round().max(1.0) as i32)
    }

    fn page_bounds_sized(&self, pw: i32, ph: i32) -> Rect {
        let (x, y, _, _) = self.browser.page_rect();
        let s = self.scale;
        Rect {
            position: wry::dpi::PhysicalPosition::new((x * s).round() as i32, (y * s).round() as i32).into(),
            size: wry::dpi::PhysicalSize::new(pw.max(1) as u32, ph.max(1) as u32).into(),
        }
    }

    fn page_bounds(&self) -> Rect {
        let (pw, ph) = self.page_size_px();
        self.page_bounds_sized(pw, ph)
    }

    fn active_tab_reveal_poll(&self) -> Option<Duration> {
        if self.overlay.is_some() {
            return None;
        }
        let t = self.browser.active_tab()?;
        if t.closing {
            return None;
        }
        if !t.reveal.ready || t.reveal.nudge_restore_at.is_some() {
            Some(TAB_REVEAL_POLL)
        } else if t.reveal.watch_d3d_until.is_some() {
            Some(D3D_LATE_POLL)
        } else {
            None
        }
    }

    /// Снимает обрезку (`SetWindowRgn`) с активной новой вкладки, когда все дочерние окна WebView2
    /// (`Chrome_WidgetWin_1`, `Intermediate D3D Window`) приняли размер страницы (и «Главная» догрузилась).
    /// Если `Intermediate D3D Window` застрял в начальном половинном размере — пинает его 1px-толчком.
    fn try_reveal_active_tab(&mut self) {
        #[cfg(not(target_os = "windows"))]
        {
            if self.overlay.is_some() {
                return;
            }
            let bounds = self.page_bounds();
            if let Some(t) = self.browser.tab_mut(self.browser.active)
                && !t.closing
                && !t.reveal.ready
            {
                t.reveal.ready = true;
                t.reveal.since = None;
                let _ = t.webview.set_bounds(bounds);
                let _ = t.webview.set_visible(true);
            }
            return;
        }
        #[cfg(target_os = "windows")]
        {
            if self.overlay.is_some() {
                return;
            }
            let expected = self.page_size_px();
            let bounds = self.page_bounds();
            let nudged_bounds = self.page_bounds_sized((expected.0 - 1).max(1), expected.1);
            let Some(t) = self.browser.tab_mut(self.browser.active) else { return };
            if t.closing {
                return;
            }
            let now = Instant::now();

            // Возвращаем полную ширину после 1px-толчка (20 мс паузы не дают Chromium склеить два SetBounds)
            if let Some(restore_at) = t.reveal.nudge_restore_at {
                if now >= restore_at {
                    t.reveal.nudge_restore_at = None;
                    t.reveal.last_nudge = Some(now);
                    let _ = t.webview.set_bounds(bounds);
                }
                return;
            }

            if !t.reveal.ready {
                let since = *t.reveal.since.get_or_insert(now);
                let elapsed = now.saturating_duration_since(since);
                let st = inspect_webview_children(t.webview.hwnd(), expected);
                match decide_tab_reveal(
                    st,
                    t.reveal.wait_load,
                    elapsed,
                    t.reveal.nudge_count,
                    t.reveal.last_nudge.map(|last| now.saturating_duration_since(last)),
                ) {
                    RevealDecision::Wait => return,
                    RevealDecision::Nudge => {
                        t.reveal.nudge_count += 1;
                        t.reveal.nudge_restore_at = Some(now + D3D_NUDGE_HOLD);
                        let _ = t.webview.set_bounds(nudged_bounds);
                        return;
                    }
                    RevealDecision::Unclip => {
                        t.reveal.ready = true;
                        t.reveal.since = None;
                        if t.reveal.clipped {
                            set_webview_clipped(t.webview.hwnd(), false);
                            t.reveal.clipped = false;
                        }
                        if !st.d3d_ok {
                            t.reveal.watch_d3d_until = Some(now + D3D_LATE_WATCH);
                        }
                    }
                }
                return;
            }

            // Присмотр за поздним появлением `Intermediate D3D Window` (холодный старт GPU)
            if let Some(until) = t.reveal.watch_d3d_until {
                if now >= until {
                    t.reveal.watch_d3d_until = None;
                    return;
                }
                let st = inspect_webview_children(t.webview.hwnd(), expected);
                if st.d3d_ok && !st.d3d_undersized {
                    t.reveal.watch_d3d_until = None;
                } else if st.d3d_undersized
                    && t.reveal.nudge_count < D3D_NUDGE_MAX
                    && t.reveal.last_nudge.is_none_or(|last| now.saturating_duration_since(last) >= D3D_NUDGE_RETRY)
                {
                    t.reveal.nudge_count += 1;
                    t.reveal.nudge_restore_at = Some(now + D3D_NUDGE_HOLD);
                    let _ = t.webview.set_bounds(nudged_bounds);
                }
            }
        }
    }

    fn update_page_bounds(&mut self) {
        let bounds = self.page_bounds();
        if let Some(t) = self.browser.tab_mut(self.browser.active) {
            t.reveal.nudge_restore_at = None;
            let _ = t.webview.set_bounds(bounds);
        }
    }

    fn new_tab(&mut self, url: Option<&str>) {
        let Some(id) = self.create_tab(url, None) else { return };
        self.activate(id);
    }

    /// Создаёт вкладку, не переключаясь на неё. `lazy` — заголовок отложенной вкладки:
    /// страница не грузится, пока на вкладку не перейдут.
    fn create_tab(&mut self, url: Option<&str>, lazy: Option<&str>) -> Option<u64> {
        self.create_tab_placed(url, lazy, TabPlacement::End)
    }

    fn create_tab_placed(
        &mut self,
        url: Option<&str>,
        lazy: Option<&str>,
        placement: TabPlacement,
    ) -> Option<u64> {
        let id = self.browser.alloc_id();
        let bounds = self.page_bounds();
        #[cfg(target_os = "windows")]
        let env = self.any_webview().map(|wv| wv.environment()).or_else(|| self.shared_env.clone());
        let (p1, p4) = (self.proxy.clone(), self.proxy.clone());
        let is_view_source = url.is_some_and(page_source::is_view_source_url);
        #[cfg(target_os = "windows")]
        let sync_store_script = !self.incognito && lazy.is_none() && url.is_some_and(ext_store::is_trusted_store_url);
        let lang = self.settings.lang;
        let initial_home_html = (url.is_none() && lazy.is_none()).then(|| self.render_home_html(id));
        #[cfg(not(target_os = "windows"))]
        let mac_bridge_js = mac_page_bridge_script(&self.settings);
        let page_bg = if self.incognito { theme::incognito_page_bg_u8() } else { theme::page_bg_u8() };
        let mut builder = WebViewBuilder::new_with_web_context(&mut self.web_ctx)
            .with_devtools(true)
            .with_incognito(self.incognito)
            .with_bounds(bounds)
            .with_visible(false)
            .with_background_color(page_bg)
            .with_focused(false)
            .with_document_title_changed_handler(move |t| {
                let _ = p1.send_event(UserEvent::Title(id, t));
            })
            .with_new_window_req_handler(move |url, _| {
                // target=_blank и window.open → новая вкладка
                let _ = p4.send_event(UserEvent::OpenTab(url));
                NewWindowResponse::Deny
            });
        #[cfg(target_os = "windows")]
        {
            builder = builder
                // Единый набор опций окружения для общего UserDataFolder (`Profile`):
                // инкогнито изолирован через `with_incognito(true)` + выделенный `ProfileName`
                // (`VioletIncognito`), в котором расширения никогда не устанавливаются и не запускаются.
                .with_browser_extensions_enabled(true)
                .with_theme(wry::Theme::Dark)
                .with_scroll_bar_style(ScrollBarStyle::FluentOverlay);
            if self.incognito {
                builder = builder.with_profile_name(incognito::WEBVIEW2_PROFILE_NAME);
            }
            if sync_store_script {
                builder = builder.with_initialization_script(ext_store::STORE_INIT_SCRIPT);
            }
            if let Some(env) = env {
                builder = builder.with_environment(env);
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            use std::sync::Mutex;

            let nav_seq = Arc::new(AtomicU64::new(1));
            let active_nav = Arc::new(AtomicU64::new(0));
            let current_url = Arc::new(Mutex::new(url.unwrap_or("").to_string()));
            let dl_ops: Arc<Mutex<HashMap<String, u64>>> = Arc::new(Mutex::new(HashMap::new()));

            let p_load = self.proxy.clone();
            let cur_load = Arc::clone(&current_url);
            let nav_seq_c = Arc::clone(&nav_seq);
            let active_nav_c = Arc::clone(&active_nav);

            let p_ipc = self.proxy.clone();
            let cur_ipc = Arc::clone(&current_url);

            let p_dl_start = self.proxy.clone();
            let dl_ops_start = Arc::clone(&dl_ops);

            let p_dl_done = self.proxy.clone();
            let dl_ops_done = Arc::clone(&dl_ops);
            let dl_lang = lang;

            let cur_perm = Arc::clone(&current_url);
            let perm_cache = self.site_perms.rule_cache();

            builder = builder
                .with_back_forward_navigation_gestures(true)
                .with_initialization_script(&mac_bridge_js)
                .with_initialization_script(sound_booster::SOUND_BOOSTER_INIT_SCRIPT);
            #[cfg(target_os = "macos")]
            if let Some(mtm) = objc2_foundation::MainThreadMarker::new() {
                #[allow(unused_unsafe)]
                let cfg = unsafe {
                    let c = objc2_web_kit::WKWebViewConfiguration::new(mtm);
                    if let Some(store) = &self.incognito_data_store {
                        c.setWebsiteDataStore(store);
                    } else if self.incognito {
                        let store = objc2_web_kit::WKWebsiteDataStore::nonPersistentDataStore(mtm);
                        c.setWebsiteDataStore(&store);
                    }
                    let app_ua = objc2_foundation::NSString::from_str(&user_agent::mac_application_name());
                    c.setApplicationNameForUserAgent(Some(&app_ua));
                    c
                };
                builder = builder.with_webview_configuration(cfg);
            }
            if !self.incognito {
                builder = builder.with_initialization_script(passwords::LOGIN_CAPTURE_INIT_SCRIPT);
            }
            builder = builder
                .with_on_page_load_handler(move |ev, loaded_url| {
                    if let Ok(mut g) = cur_load.lock() {
                        *g = loaded_url.clone();
                    }
                    match ev {
                        PageLoadEvent::Started => {
                            let nav_id = nav_seq_c.fetch_add(1, Ordering::Relaxed);
                            active_nav_c.store(nav_id, Ordering::Relaxed);
                            let _ = p_load.send_event(UserEvent::Nav(
                                id,
                                NavEvent::Starting { nav_id, url: loaded_url },
                            ));
                        }
                        PageLoadEvent::Finished => {
                            let nav_id = active_nav_c.load(Ordering::Relaxed).max(1);
                            let _ = p_load.send_event(UserEvent::Nav(
                                id,
                                NavEvent::Completed { nav_id, url: loaded_url },
                            ));
                        }
                    }
                })
                .with_ipc_handler(move |req| {
                    let src = req.uri().to_string();
                    let body = req.into_body();
                    if let Some(rest) = body.strip_prefix("VIOLET_MAC_KEY|") {
                        let mut parts = rest.split('|');
                        if let (Some(code), Some(c), Some(s), Some(a), Some(r)) = (
                            parts.next(),
                            parts.next(),
                            parts.next(),
                            parts.next(),
                            parts.next(),
                        ) {
                            let ctrl = c == "1";
                            let shift = s == "1";
                            let alt = a == "1";
                            let repeat = r == "1";
                            if !repeat {
                                hotkeys::release();
                            }
                            if let Some(hk) = hotkeys::by_js_code(code, ctrl, shift, alt) {
                                hotkeys::hold(hk);
                                let _ = p_ipc.send_event(UserEvent::Hotkey(hk.action, repeat));
                            }
                        }
                        return;
                    }
                    if let Some(json) = body.strip_prefix("VIOLET_MAC_CTX|") {
                        let _ = p_ipc.send_event(UserEvent::MacContextMenu(id, json.to_string()));
                        return;
                    }
                    if let Some(new_url) = body.strip_prefix("VIOLET_MAC_URL|") {
                        if let Ok(mut g) = cur_ipc.lock() {
                            *g = new_url.to_string();
                        }
                        let _ = p_ipc.send_event(UserEvent::UrlChanged(id, new_url.to_string()));
                        return;
                    }
                    if let Some(flag) = body.strip_prefix("VIOLET_TAB_AUDIO|") {
                        let _ = p_ipc.send_event(UserEvent::AudioPlaying(id, flag.trim() == "1"));
                        return;
                    }
                    if body.starts_with("VIOLET_SRC_SNAP|") {
                        let _ = p_ipc.send_event(UserEvent::SourceSnap(id, body));
                        return;
                    }
                    if body.contains("\"violet_pm\"")
                        && passwords::parse_url_origin(&src).is_some_and(|(secure, _, _)| secure)
                    {
                        let _ = p_ipc.send_event(UserEvent::PmCapture(id, src.clone(), body.clone()));
                    }
                    let is_internal = src.is_empty()
                        || src == "about:blank"
                        || src.starts_with("data:")
                        || src == "/";
                    if is_internal && body.contains("\"violet_home\"") {
                        let _ = p_ipc.send_event(UserEvent::HomeIpc(id, src.clone(), body.clone()));
                    }
                    if is_internal && body.contains("\"violet_source_ui\"") {
                        let _ = p_ipc.send_event(UserEvent::SourceUiIpc(id, src, body));
                    }
                })
                .with_download_started_handler(move |dl_url, dest_path| {
                    let dir = downloads::current_download_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let suggested = downloads::choose_suggested_filename(
                        &dest_path.to_string_lossy(),
                        "",
                        &dl_url,
                    );
                    let final_path = downloads::unique_download_path(&dir, &suggested);
                    *dest_path = final_path.clone();
                    let op_id = downloads::next_op_id();
                    if let Ok(mut g) = dl_ops_start.lock() {
                        g.insert(dl_url.clone(), op_id);
                    }
                    let _ = p_dl_start.send_event(UserEvent::Download(DownloadEvent::WebViewStarted {
                        op_id,
                        tab_id: id,
                        url: dl_url,
                        file_path: final_path,
                        mime_type: String::new(),
                        total_bytes: None,
                    }));
                    true
                })
                .with_download_completed_handler(move |dl_url, path_opt, success| {
                    let op_id = dl_ops_done
                        .lock()
                        .ok()
                        .and_then(|mut g| g.remove(&dl_url))
                        .unwrap_or_else(downloads::next_op_id);
                    let file_size = path_opt
                        .as_ref()
                        .and_then(|p| std::fs::metadata(p).ok())
                        .map(|m| m.len())
                        .unwrap_or(0);
                    let state = if success {
                        downloads::DownloadState::Completed
                    } else {
                        downloads::DownloadState::Failed(
                            dl_lang.pick("Загрузка не удалась", "Download failed").into(),
                        )
                    };
                    let _ = p_dl_done.send_event(UserEvent::Download(DownloadEvent::WebViewState {
                        op_id,
                        state,
                        can_resume: false,
                        received: file_size,
                        total: (file_size > 0).then_some(file_size),
                        file_path: path_opt,
                    }));
                })
                .with_permission_handler(move |kind| {
                    let perm = match kind {
                        PermissionKind::Camera => Some(SitePermission::Camera),
                        PermissionKind::Microphone => Some(SitePermission::Microphone),
                        PermissionKind::Geolocation => Some(SitePermission::Geolocation),
                        PermissionKind::Notifications => Some(SitePermission::Notifications),
                        PermissionKind::ClipboardRead => Some(SitePermission::ClipboardRead),
                        PermissionKind::Midi => Some(SitePermission::Midi),
                        PermissionKind::Sensors => Some(SitePermission::Sensors),
                        PermissionKind::LocalFonts => Some(SitePermission::LocalFonts),
                        PermissionKind::WindowManagement => Some(SitePermission::WindowManagement),
                        PermissionKind::AutomaticDownloads => Some(SitePermission::MultipleDownloads),
                        PermissionKind::FileSystemAccess => Some(SitePermission::FileReadWrite),
                        PermissionKind::Autoplay => Some(SitePermission::Autoplay),
                        _ => None,
                    };
                    let Some(perm) = perm else {
                        return PermissionResponse::Default;
                    };
                    let cur = cur_perm.lock().map(|g| g.clone()).unwrap_or_default();
                    let Some(origin) = site_permissions::extract_origin(&cur) else {
                        return PermissionResponse::Default;
                    };
                    match site_permissions::lookup_cached_state(&perm_cache, &origin, perm) {
                        PermState::Allow => PermissionResponse::Allow,
                        PermState::Deny => PermissionResponse::Deny,
                        PermState::Default => PermissionResponse::Default,
                    }
                });
        }
        if lazy.is_some() {
            builder = builder.with_url("about:blank");
        }
        let webview = match builder.build_as_child(&*self.window) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("WebView: {e}");
                return None;
            }
        };
        #[cfg(target_os = "windows")]
        {
            // Подложка контейнера WebView2 и его внутреннего Chrome_WidgetWin_0 — цвет страницы, а не белая/чёрная
            set_dark_background(webview.hwnd());
            set_dark_background_children(webview.hwnd());
            let ua_edge_mode = user_agent::configure_webview(&webview, url);
            if !self.incognito && !sync_store_script {
                register_store_script_async(&webview);
            }
            disable_webview_password_autosave(&webview);
            if !self.incognito {
                register_pm_capture_script_async(&webview);
            }
            hook_hotkeys(&webview, self.proxy.clone());
            hook_navigation_events(&webview, id, self.proxy.clone(), ua_edge_mode);
            hook_source_changed(&webview, id, self.proxy.clone());
            hook_web_ipc(&webview, id, self.proxy.clone());
            let p_dl = self.proxy.clone();
            let p_ext = self.proxy.clone();
            downloads::hook_downloads(
                &webview,
                id,
                self.window_key,
                self.incognito,
                move |ev| {
                    let _ = p_dl.send_event(UserEvent::Download(ev));
                },
                move |ev| {
                    let _ = p_ext.send_event(UserEvent::Ext(ev));
                },
            );
            let p_perm = self.proxy.clone();
            site_permissions::hook_permission_requested(&webview, id, self.site_perms.rule_cache(), move |ev| {
                let _ = p_perm.send_event(UserEvent::SitePerm(ev));
            });
            let p_cert = self.proxy.clone();
            site_permissions::hook_server_cert_errors(&webview, id, move |ev| {
                let _ = p_cert.send_event(UserEvent::SitePerm(ev));
            });
            let p_ctx = self.proxy.clone();
            context_menu::hook_context_menu_requested(&webview, id, move |req| {
                let _ = p_ctx.send_event(UserEvent::PageContextMenu(req));
            });
        }
        sound_booster::register_init_script(&webview);
        let p_audio = self.proxy.clone();
        sound_booster::hook_audio_playing(&webview, move |playing| {
            let _ = p_audio.send_event(UserEvent::AudioPlaying(id, playing));
        });
        let initial_site_muted = url.is_some_and(|u| self.site_perms.is_muted(u));
        if initial_site_muted {
            site_permissions::set_tab_muted(&webview, true);
        }
        // Стартуем загрузку после подписки на события WebView2, чтобы гарантированно
        // поймать первый NavigationStarting / DOMContentLoaded / NavigationCompleted.
        match (url, lazy) {
            (Some(u), None) if !is_view_source => {
                let _ = webview.load_url(u);
            }
            (None, None) => {
                let _ = webview.load_html(&initial_home_html.unwrap());
            }
            _ => {}
        }
        let title = match (url, lazy) {
            (None, _) => self.home_tab_title(),
            (Some(_), Some(t)) if !t.is_empty() => t,
            (Some(u), Some(_)) => browser::display_url(u),
            (Some(_), None) => i18n::tab_loading(lang),
        };
        match placement {
            TabPlacement::End => self.browser.add_tab(&mut self.fonts, id, webview, title),
            TabPlacement::After(after_id) => {
                self.browser.add_tab_after(&mut self.fonts, after_id, id, webview, title);
            }
            TabPlacement::Reopen { closed_tab_id, fallback_open_idx } => {
                self.browser.add_reopened_tab(
                    &mut self.fonts,
                    id,
                    webview,
                    title,
                    closed_tab_id,
                    fallback_open_idx,
                );
            }
        }
        let wait_load = (url.is_none() || is_view_source) && lazy.is_none();
        if let Some(t) = self.browser.tab_mut(id) {
            t.reveal.wait_load = wait_load;
            t.site_muted = initial_site_muted;
            if lazy.is_some() {
                t.url = url.unwrap_or_default().to_string();
                t.pending = Some(t.url.clone());
            } else if let Some(u) = url {
                t.url = u.to_string();
                if !is_view_source {
                    t.load.begin_request(Instant::now());
                }
            }
        }
        if is_view_source
            && lazy.is_none()
            && let Some(u) = url
        {
            let target = page_source::strip_view_source_prefix(u).unwrap_or(u).to_string();
            let matching_origin = self.find_open_tab_by_url(&target, Some(id));
            self.load_source_viewer_in_tab(id, matching_origin, &target, None);
        }
        Some(id)
    }

    /// Открывает вкладки прошлого сеанса; false — восстанавливать нечего
    fn restore_session(&mut self) -> bool {
        let Some(s) = session::Session::load() else { return false };
        let mut active = None;
        for (i, t) in s.tabs.iter().enumerate() {
            let url = (!browser::is_home(&t.url)).then_some(t.url.as_str());
            // Сразу грузим только активную вкладку, остальные — когда на них перейдут
            let lazy = (i != s.active).then_some(t.title.as_str());
            if let Some(id) = self.create_tab(url, lazy) {
                if i == s.active || active.is_none() {
                    active = Some(id);
                }
            }
        }
        let Some(id) = active else { return false };
        self.activate(id);
        true
    }

    /// Запоминает открытые вкладки (или забывает, если параметр выключен)
    fn save_session(&self) {
        if self.incognito {
            return;
        }
        if !self.settings.restore_tabs {
            session::Session::clear();
            return;
        }
        let open: Vec<&browser::Tab> = self.browser.tabs.iter().filter(|t| !t.closing).collect();
        let s = session::Session {
            active: open.iter().position(|t| t.id == self.browser.active).unwrap_or(0),
            tabs: open
                .iter()
                .map(|t| session::SavedTab {
                    url: if browser::is_home(&t.url) { String::new() } else { t.url.clone() },
                    title: t.title.clone(),
                })
                .collect(),
        };
        s.save();
    }

    fn activate(&mut self, id: u64) {
        self.end_field_drag();
        self.browser.blur_field();
        if self.browser.tab_drag_id().is_some_and(|drag_id| drag_id != id) {
            self.end_tab_drag(false);
        }
        // Под другой вкладкой снимок прежней был бы чужим
        self.end_patch();
        self.reset_page_capture_state();
        self.browser.record_active_tab(id);
        // Отложенная вкладка — пора загрузить
        let mut need_home_sync = false;
        let mut pending_view_source: Option<String> = None;
        let lazy_home_html = self
            .browser
            .tab(id)
            .is_some_and(|t| t.pending.as_deref() == Some(""))
            .then(|| self.render_home_html(id));
        if let Some(t) = self.browser.tab_mut(id) {
            if let Some(url) = t.pending.take() {
                t.reveal.ready = false;
                if url.is_empty() {
                    t.reveal.wait_load = true;
                    if let Some(html) = lazy_home_html {
                        let _ = t.webview.load_html(&html);
                    }
                } else if page_source::is_view_source_url(&url) {
                    t.reveal.wait_load = true;
                    pending_view_source = Some(url);
                } else {
                    t.reveal.wait_load = false;
                    t.load.begin_request(Instant::now());
                    let _ = t.webview.load_url(&url);
                }
            } else if browser::is_home(&t.url) && !t.load.is_loading() {
                need_home_sync = true;
            }
        }
        if let Some(vs_url) = pending_view_source {
            let target = page_source::strip_view_source_prefix(&vs_url)
                .unwrap_or(&vs_url)
                .to_string();
            let matching_origin = self.find_open_tab_by_url(&target, Some(id));
            self.load_source_viewer_in_tab(id, matching_origin, &target, None);
        }
        if need_home_sync {
            self.push_home_state(id);
        }
        let bounds = self.page_bounds();
        for t in &mut self.browser.tabs {
            if t.id != id && !t.closing {
                let _ = t.webview.set_visible(false);
                t.reveal.since = None;
                t.reveal.nudge_restore_at = None;
            }
        }
        let overlay = self.overlay.is_some();
        if let Some(t) = self.browser.tab_mut(id) {
            if overlay {
                let _ = t.webview.set_bounds(bounds);
                let _ = t.webview.set_visible(false);
                t.reveal.since = None;
                t.reveal.nudge_restore_at = None;
            } else if t.reveal.ready {
                if t.reveal.clipped {
                    set_tab_clipped(t, false);
                }
                let _ = t.webview.set_bounds(bounds);
                let _ = t.webview.set_visible(true);
            } else {
                // Вкладка ещё не показана: обрезаем контейнер пустым SetWindowRgn и включаем
                // WS_VISIBLE, чтобы Chromium инициализировал и переразмерил D3D-окно за кадром
                begin_clipped_reveal(t, bounds);
            }
        }
        self.try_reveal_active_tab();
        self.apply_memory_levels();
        self.sync_tab_mute(id);
        self.sync_password_indicators();
        self.sync_site_info_indicator();
        self.maybe_present_pending_permission();
        self.window.request_redraw();
    }

    /// false — закрыли последнюю вкладку
    fn close_tab(&mut self, id: u64) -> bool {
        let open = self.browser.open_ids();
        if open.len() <= 1 {
            return false;
        }
        let Some(idx) = open.iter().position(|&t| t == id) else {
            return true;
        };
        if self.browser.has_tab_drag() && (self.browser.tab_drag_id() == Some(id) || open.len() <= 2) {
            self.end_tab_drag(false);
        }
        if !self.incognito
            && self.settings.save_history
            && let Some(t) = self.browser.tab(id)
        {
            self.history.record_closed_tab(&t.url, &t.title, id, idx);
        }
        self.history.forget_tab(id);
        self.home_unlocked.remove(&id);
        self.source_tabs.remove(&id);
        self.dismiss_pending_for_tab(id);
        self.browser.forget_tab_trace(id);
        if let Some(t) = self.browser.tab_mut(id) {
            t.closing = true;
            t.reveal.since = None;
            t.reveal.nudge_restore_at = None;
            t.reveal.watch_d3d_until = None;
            mute_webview(&t.webview);
            let _ = t.webview.set_visible(false);
        }
        self.sync_tab_order_with_history();
        if self.browser.active == id {
            let next = open.get(idx + 1).or_else(|| open.get(idx.wrapping_sub(1))).copied();
            if let Some(n) = next {
                self.activate(n);
            }
        }
        self.update_hover();
        self.window.request_redraw();
        true
    }

    /// Применяет актуальные параметры угасания вкладок к полосе вкладок
    fn sync_tab_trace_config(&mut self) {
        self.browser.set_tab_trace_config(
            self.settings.tab_traces,
            self.settings.tab_trace_limit,
            self.settings.tab_trace_color,
        );
    }

    /// Применяет актуальный список настраиваемых кнопок справа от адресной строки
    fn sync_toolbar_buttons(&mut self) {
        self.browser.set_toolbar_buttons(&self.settings.toolbar_buttons);
    }

    /// Скрытые вкладки отдают память системе (параметр «Экономия памяти»)
    fn apply_memory_levels(&self) {
        #[cfg(target_os = "windows")]
        {
            let low = if self.settings.save_memory { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal };
            for t in &self.browser.tabs {
                if t.closing {
                    continue;
                }
                let level = if t.id == self.browser.active { MemoryUsageLevel::Normal } else { low };
                let _ = t.webview.set_memory_usage_level(level);
            }
        }
    }

    // ─────────── Модальные меню (параметры и расширения) ───────────

    fn overlay_open(&self) -> bool {
        match self.overlay {
            Some(OverlayKind::Settings) => self.ui.is_open(),
            Some(OverlayKind::History) => self.history_ui.is_open(),
            Some(OverlayKind::Downloads) => self.downloads_ui.is_open(),
            Some(OverlayKind::Extensions) => self.ext_ui.is_open(),
            Some(OverlayKind::Passwords) => self.pm_ui.is_open(),
            Some(OverlayKind::Cookies) => self.cookies_ui.is_open(),
            Some(OverlayKind::PageInfo) => self.page_info_ui.is_open(),
            Some(OverlayKind::IncognitoInfo) => self.incognito_ui.is_open(),
            Some(OverlayKind::ContextMenu) => self.context_menu_ui.is_open(),
            Some(OverlayKind::UpdatePopup) => self.update_ui.is_open(),
            None => false,
        }
    }

    fn switch_overlay(&mut self, kind: impl Into<OverlayKind>) {
        let kind = kind.into();
        if self.overlay != Some(kind) || !self.overlay_open() {
            self.open_or_toggle_overlay(kind, false);
        }
    }

    /// Подготавливает переход к новому слою: закрывает прежний слой (возвращая его
    /// прозрачность для плавного переключения размытия) и при необходимости делает снимок.
    fn begin_overlay_transition(&mut self, kind: OverlayKind) -> (Option<f32>, bool) {
        self.end_tab_drag(false);
        self.end_field_drag();
        self.browser.blur_field();
        let is_blurred_modal = self.settings.backdrop_blur > 0
            && !matches!(
                kind,
                OverlayKind::PageInfo
                    | OverlayKind::IncognitoInfo
                    | OverlayKind::ContextMenu
                    | OverlayKind::UpdatePopup
            );
        if is_blurred_modal && self.overlay.is_none() {
            self.browser.snap_transient_hover();
        } else {
            self.browser.pressed = None;
            self.browser.middle_pressed = None;
            self.browser.hover = Hit::Nothing;
        }

        // Если уже показано (или закрывается) другое меню — забираем его прозрачность,
        // чтобы размытие фона не моргнуло при прямом переключении (Ctrl+, ↔ Ctrl+. ↔ Ctrl+/ ↔ Ctrl+;)
        let prev_show = match self.overlay {
            Some(other) if other != kind => {
                let v = match other {
                    OverlayKind::Settings => {
                        self.commit_number_edit();
                        let v = self.ui.show_value();
                        self.ui.close();
                        self.ui.snap_closed();
                        v
                    }
                    OverlayKind::History => {
                        let v = self.history_ui.show_value();
                        self.history_ui.close();
                        self.history_ui.snap_closed();
                        v
                    }
                    OverlayKind::Downloads => {
                        let v = self.downloads_ui.show_value();
                        self.downloads_ui.close();
                        self.downloads_ui.snap_closed();
                        v
                    }
                    OverlayKind::Extensions => {
                        let v = self.ext_ui.show_value();
                        self.ext_ui.close();
                        self.ext_ui.snap_closed();
                        v
                    }
                    OverlayKind::Passwords => {
                        let v = self.pm_ui.show_value();
                        self.pm_ui.close();
                        self.pm_ui.snap_closed();
                        v
                    }
                    OverlayKind::Cookies => {
                        let v = self.cookies_ui.show_value();
                        self.cookies_ui.close();
                        self.cookies_ui.snap_closed();
                        v
                    }
                    OverlayKind::PageInfo => {
                        self.page_info_ui.close();
                        self.page_info_ui.snap_closed();
                        self.page_info_tab = None;
                        self.browser.site_info_open = false;
                        // Карточка сведений рисуется без размытия, поэтому размытие нового окна
                        // должно плавно нарастать с нуля
                        0.0
                    }
                    OverlayKind::IncognitoInfo => {
                        self.incognito_ui.close();
                        self.incognito_ui.snap_closed();
                        self.browser.incognito_info_open = false;
                        0.0
                    }
                    OverlayKind::ContextMenu => {
                        if let Some(req_id) = self.context_menu_ui.take_page_req_id() {
                            context_menu::complete_page_menu(req_id, None);
                        }
                        self.context_menu_ui.close();
                        self.context_menu_ui.snap_closed();
                        0.0
                    }
                    OverlayKind::UpdatePopup => {
                        self.update_ui.close();
                        self.update_ui.snap_closed();
                        0.0
                    }
                };
                Some(if matches!(
                    kind,
                    OverlayKind::PageInfo
                        | OverlayKind::IncognitoInfo
                        | OverlayKind::ContextMenu
                        | OverlayKind::UpdatePopup
                ) {
                    0.0
                } else {
                    v
                })
            }
            _ => None,
        };

        // Снимок берём, только пока на экране живая страница
        // (если окно ещё исчезает после прошлого закрытия — снимок уже есть)
        let handoff = self.overlay.is_none();
        if handoff {
            self.end_patch();
            self.reset_page_capture_state();
            self.page_backdrop_stale = false;
            #[cfg(target_os = "windows")]
            {
                if let Some(shot) = hwnd_of(&self.window).and_then(capture::capture) {
                    let pr = self.page_rect_u32();
                    self.gfx.set_page_backdrop_from_shot(&shot, pr);
                }
                self.present_handoff();
            }
            #[cfg(not(target_os = "windows"))]
            {
                self.trigger_page_backdrop_capture_for_handoff();
            }
        }
        (prev_show, handoff)
    }

    fn finish_overlay_transition(&mut self, kind: OverlayKind, handoff: bool) {
        self.overlay = Some(kind);
        self.browser.site_info_open = kind == OverlayKind::PageInfo
            && self.page_info_tab.is_none_or(|id| id == self.browser.active);
        self.browser.incognito_info_open = kind == OverlayKind::IncognitoInfo;
        #[cfg(target_os = "windows")]
        let bounds = self.page_bounds();
        if handoff {
            // Под страницей уже показан её снимок — теперь прячем её от пользователя.
            // Если открыты «Параметры» поверх «Главной», держим её WebView2 в скрытом
            // обрезанном режиме (SetWindowRgn 0×0 + IsVisible=true), чтобы любые изменения
            // настроек главной страницы сразу отрисовывались и снимались без задержки.
            let active_id = self.browser.active;
            if let Some(t) = self.browser.tab_mut(active_id) {
                t.reveal.since = None;
                t.reveal.nudge_restore_at = None;
                #[cfg(target_os = "windows")]
                if (kind == OverlayKind::Settings && t.reveal.ready && browser::is_home(&t.url))
                    || (kind == OverlayKind::ContextMenu && t.reveal.ready)
                {
                    set_tab_clipped(t, true);
                    let _ = t.webview.focus_parent();
                    self.overlay_live_tab = Some(active_id);
                } else {
                    let _ = t.webview.set_visible(false);
                    let _ = t.webview.focus_parent();
                }
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = t.webview.set_visible(false);
                    let _ = t.webview.focus_parent();
                }
            }
        } else if kind == OverlayKind::Settings {
            #[cfg(target_os = "windows")]
            {
                // Переключились в «Параметры» из другого меню — держим «Главную» готовой к живому захвату
                let active_id = self.browser.active;
                if self.overlay_live_tab != Some(active_id)
                    && let Some(t) = self.browser.tab_mut(active_id)
                    && t.reveal.ready
                    && browser::is_home(&t.url)
                {
                    show_webview_clipped_noactivate(t, bounds);
                    self.overlay_live_tab = Some(active_id);
                }
            }
        }
        self.set_cursor(CursorIcon::Default);
        self.update_hover();
        // Появление начнётся со следующего кадра — от нуля, с того самого снимка
        self.window.request_redraw();
    }

    fn toggle_overlay(&mut self, kind: OverlayKind) {
        self.open_or_toggle_overlay(kind, true);
    }

    fn open_or_toggle_overlay(&mut self, kind: OverlayKind, auto_hello: bool) {
        if self.overlay == Some(kind) && self.overlay_open() {
            match kind {
                OverlayKind::Settings => {
                    self.commit_number_edit();
                    self.ui.close();
                }
                OverlayKind::History => self.history_ui.close(),
                OverlayKind::Downloads => self.downloads_ui.close(),
                OverlayKind::Extensions => self.ext_ui.close(),
                OverlayKind::Passwords => {
                    self.pending_auto_hello = false;
                    self.pm_ui.close();
                }
                OverlayKind::Cookies => self.cookies_ui.close(),
                OverlayKind::PageInfo => self.page_info_ui.close(),
                OverlayKind::IncognitoInfo => self.incognito_ui.close(),
                OverlayKind::ContextMenu => self.close_context_menu(),
                OverlayKind::UpdatePopup => self.update_ui.close(),
            }
            self.window.request_redraw();
            return;
        }
        self.pending_auto_hello = false;
        let remember = Duration::from_secs(self.settings.remember_minutes as u64 * 60);
        let (prev_show, handoff) = self.begin_overlay_transition(kind);
        match kind {
            OverlayKind::Settings => {
                self.settings.autostart = autostart::is_enabled();
                self.ui.open(remember, prev_show);
            }
            OverlayKind::History => {
                self.history.clear_notice();
                if self.incognito {
                    self.history.set_notice(
                        self.settings.lang.pick(
                            "В режиме инкогнито история и закрытые вкладки не сохраняются",
                            "Browsing history and closed tabs are not saved in incognito",
                        ),
                        false,
                    );
                }
                self.history_ui.open(remember, prev_show);
            }
            OverlayKind::Downloads => {
                self.downloads.clear_notice();
                if self.incognito {
                    self.downloads.set_notice(
                        self.settings.lang.pick(
                            "Список загрузок очистится при закрытии окна (файлы останутся на диске)",
                            "Incognito download list clears on close (files stay on disk)",
                        ),
                        false,
                    );
                }
                self.downloads.mark_seen();
                self.downloads.refresh_file_existence();
                self.sync_downloads_indicator();
                self.downloads_ui.open(remember, prev_show);
            }
            OverlayKind::Extensions => {
                self.extensions.clear_notice();
                self.ext_ui.open(remember, prev_show);
                self.refresh_extensions();
            }
            OverlayKind::Passwords => {
                self.passwords.ensure_initialized();
                self.passwords.clear_notice();
                self.passwords.touch();
                let active_url = self.active_tab_url();
                let has_matches = !self.passwords.matching_for_url(&active_url).is_empty();
                self.pm_ui.open(&self.passwords, has_matches, remember, prev_show);
                self.refresh_win_hello();
                if auto_hello
                    && self.passwords.status == VaultStatus::Locked
                    && self.passwords.vault_auth == VaultAuth::WindowsHello
                    && !self.passwords.busy
                {
                    if self.passwords.win_hello.is_available() {
                        self.start_win_hello_verify(HelloPurpose::UnlockVault);
                    } else if self.passwords.win_hello == HelloAvailability::Unknown {
                        self.pending_auto_hello = true;
                    }
                }
            }
            OverlayKind::Cookies => {
                self.cookies.clear_notice();
                let active_url = self.active_tab_url();
                self.cookies_ui.open(&active_url, remember, prev_show);
                self.refresh_cookies();
            }
            OverlayKind::PageInfo => {
                self.page_info_ui.open_view(PageInfoView::Main, prev_show);
                self.refresh_site_permissions();
                self.refresh_cookies();
            }
            OverlayKind::IncognitoInfo => {
                self.incognito_ui.open(prev_show);
            }
            OverlayKind::ContextMenu | OverlayKind::UpdatePopup => {}
        }
        self.finish_overlay_transition(kind, handoff);
    }

    /// Открывает всплывающую карточку «Сведения о странице» для активной вкладки.
    fn open_page_info(&mut self, view: PageInfoView) {
        self.open_page_info_for_tab(None, view);
    }

    /// Открывает карточку «Сведения о странице» для указанной вкладки (`None` — активная),
    /// не переключая активную вкладку и не меняя адресную строку.
    fn open_page_info_for_tab(&mut self, tab_id: Option<u64>, view: PageInfoView) {
        let same_target = self.page_info_tab == tab_id;
        if self.overlay == Some(OverlayKind::PageInfo) && self.page_info_ui.is_open() {
            if same_target && self.page_info_ui.view == view && view != PageInfoView::Prompt {
                self.page_info_ui.close();
            } else {
                self.page_info_tab = tab_id;
                self.browser.site_info_open = tab_id.is_none_or(|id| id == self.browser.active);
                self.page_info_ui.open_view(view, Some(1.0));
            }
            self.window.request_redraw();
            return;
        }
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::PageInfo);
        self.page_info_tab = tab_id;
        self.page_info_ui.open_view(view, prev_show);
        self.refresh_site_permissions();
        if view != PageInfoView::Prompt {
            self.refresh_cookies();
        }
        self.finish_overlay_transition(OverlayKind::PageInfo, handoff);
    }

    /// Переход из сведений о странице прямо в настройки cookie выбранного сайта (раздел «Этот сайт»).
    fn open_cookies_for_site(&mut self) {
        let target_url = self.tab_url(self.page_info_target_tab_id());
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::Cookies);
        self.cookies.clear_notice();
        self.cookies_ui.open_for_site(&target_url, prev_show);
        self.refresh_cookies();
        self.finish_overlay_transition(OverlayKind::Cookies, handoff);
    }

    /// Переход из сведений о странице прямо в «Параметры → Приватность».
    fn open_privacy_settings(&mut self) {
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::Settings);
        self.settings.autostart = autostart::is_enabled();
        self.ui.open_section(Section::Privacy, prev_show);
        self.finish_overlay_transition(OverlayKind::Settings, handoff);
    }

    /// Открывает «Параметры → Внешний вид → Кнопки панели» (по правому клику на панели).
    fn open_toolbar_settings(&mut self) {
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::Settings);
        self.settings.autostart = autostart::is_enabled();
        self.ui.open_toolbar_buttons(prev_show);
        self.finish_overlay_transition(OverlayKind::Settings, handoff);
    }

    /// Открывает «Параметры → Общие → Загрузки».
    fn open_download_settings(&mut self) {
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::Settings);
        self.settings.autostart = autostart::is_enabled();
        self.ui.open_download_settings(prev_show);
        self.finish_overlay_transition(OverlayKind::Settings, handoff);
    }

    fn set_tab_volume(&mut self, tab_id: u64, volume: u32) {
        if !self.settings.sound_booster {
            return;
        }
        let vol = sound_booster::clamp_volume(volume);
        // Если сайт был заглушён в разрешениях, а пользователь поднимает ползунок > 0% — сразу включаем звук сайта
        if vol > 0
            && let Some(url) = self.browser.tab(tab_id).map(|t| t.url.clone())
            && self.site_perms.is_muted(&url)
            && let Some(origin) = site_permissions::extract_origin(&url)
        {
            self.site_perms.set(&origin, SitePermission::Sound, PermState::Allow);
            self.sync_site_mute_all();
            self.sync_site_info_indicator();
        }
        let mut site_muted = false;
        if let Some(t) = self.browser.tab_mut(tab_id)
            && !t.closing
        {
            t.volume = vol;
            if vol > 0 {
                t.volume_before_mute = vol;
            }
            site_muted = self.site_perms.is_muted(&t.url);
            t.site_muted = site_muted;
            site_permissions::set_tab_muted(&t.webview, site_muted || vol == 0);
            sound_booster::apply_tab_volume(&t.webview, vol);
        }
        self.context_menu_ui.update_volume_state(tab_id, vol, site_muted);
        self.window.request_redraw();
    }

    fn toggle_tab_booster_mute(&mut self, tab_id: u64) {
        if !self.settings.sound_booster {
            return;
        }
        let next = match self.browser.tab(tab_id) {
            Some(t) if !t.closing => {
                if t.site_muted || t.volume == 0 {
                    if t.volume_before_mute > 0 {
                        t.volume_before_mute
                    } else {
                        sound_booster::VOLUME_DEFAULT
                    }
                } else {
                    0
                }
            }
            _ => return,
        };
        if next == 0
            && let Some(t) = self.browser.tab_mut(tab_id)
            && t.volume > 0
        {
            t.volume_before_mute = t.volume;
        }
        self.set_tab_volume(tab_id, next);
    }

    fn sync_sound_booster_setting(&mut self) {
        let enabled = self.settings.sound_booster;
        self.browser.sound_booster_enabled = enabled;
        if !enabled {
            for t in &mut self.browser.tabs {
                if !t.closing {
                    t.volume = sound_booster::VOLUME_DEFAULT;
                    t.volume_before_mute = sound_booster::VOLUME_DEFAULT;
                    let site_muted = self.site_perms.is_muted(&t.url);
                    t.site_muted = site_muted;
                    site_permissions::set_tab_muted(&t.webview, site_muted);
                    sound_booster::apply_tab_volume(&t.webview, sound_booster::VOLUME_DEFAULT);
                }
            }
        }
    }

    fn drag_context_menu_volume(&mut self) {
        if let Some(idx) = self.context_menu_ui.volume_dragging
            && let Some((tab_id, vol)) = self.context_menu_ui.volume_at_x(idx, self.cursor.0)
        {
            self.set_tab_volume(tab_id, vol);
        }
    }

    /// Открывает «Параметры → Приватность → История».
    fn open_history_settings(&mut self) {
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::Settings);
        self.settings.autostart = autostart::is_enabled();
        self.ui.open_history_settings(prev_show);
        self.finish_overlay_transition(OverlayKind::Settings, handoff);
    }

    /// Открывает «Параметры → Контекстное меню» сразу к нужному редактору (страницы или вкладок).
    fn open_context_menu_settings(&mut self, scope: ContextMenuScope) {
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::Settings);
        self.settings.autostart = autostart::is_enabled();
        self.ui.open_context_menu_settings(scope, prev_show);
        self.finish_overlay_transition(OverlayKind::Settings, handoff);
    }

    /// Открывает «Параметры → О браузере» (настройки и ручная проверка обновлений).
    fn open_about_settings(&mut self) {
        self.pending_update_popup = false;
        self.update_state.popup_dismissed_session = true;
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::Settings);
        self.settings.autostart = autostart::is_enabled();
        self.ui.open_section(Section::About, prev_show);
        self.finish_overlay_transition(OverlayKind::Settings, handoff);
    }

    // ─────────── Обновления (GitHub Releases) ───────────

    fn sync_update_ui_state(&mut self) {
        self.ui.set_update_state(self.update_state.clone());
    }

    fn start_update_check(&mut self, origin: CheckOrigin) {
        if self.update_state.is_busy() {
            return;
        }
        self.update_state.phase = UpdatePhase::Checking;
        self.sync_update_ui_state();
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        updater::spawn_check(origin, lang, move |ev| {
            let _ = proxy.send_event(UserEvent::Update(ev));
        });
    }

    fn start_update_download(&mut self) {
        if self.update_state.is_downloading() || self.update_state.is_installing() {
            return;
        }
        let Some(rel) = self.update_state.available.clone() else {
            return;
        };
        self.update_state.phase = UpdatePhase::Downloading { downloaded: 0, total: rel.asset_size };
        self.sync_update_ui_state();
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        let cancel = updater::spawn_download(rel, lang, move |ev| {
            let _ = proxy.send_event(UserEvent::Update(ev));
        });
        self.update_cancel = Some(cancel);
    }

    fn cancel_update_download(&mut self) {
        if let Some(cancel) = self.update_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if self.update_state.is_downloading() {
            self.update_state.phase = if self.update_state.available.is_some() {
                UpdatePhase::Available
            } else {
                UpdatePhase::Idle
            };
            self.sync_update_ui_state();
        }
    }

    fn open_update_popup(&mut self) {
        if self.overlay == Some(OverlayKind::UpdatePopup) && self.update_ui.is_open() {
            return;
        }
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::UpdatePopup);
        self.update_ui.open(prev_show);
        self.finish_overlay_transition(OverlayKind::UpdatePopup, handoff);
    }

    fn maybe_present_update_popup(&mut self) {
        if self.incognito || !self.pending_update_popup || !self.shown || self.reveal_at.is_some() || self.closing {
            return;
        }
        if self.overlay.is_some() {
            return;
        }
        self.pending_update_popup = false;
        if self
            .update_state
            .should_show_popup(self.settings.update_popup, &self.settings.skipped_update_version)
        {
            self.open_update_popup();
        }
    }

    fn run_update_ui_action(&mut self, action: UpdateUiAction) {
        match action {
            UpdateUiAction::None => {}
            UpdateUiAction::Close => {
                if !self.update_state.is_installing() {
                    self.update_state.popup_dismissed_session = true;
                    self.update_ui.close();
                }
            }
            UpdateUiAction::Skip => {
                if let Some(rel) = &self.update_state.available {
                    self.settings.skipped_update_version = rel.version_key();
                    self.save_and_sync_settings();
                }
                self.update_state.popup_dismissed_session = true;
                self.update_ui.close();
                self.sync_update_ui_state();
            }
            UpdateUiAction::Download => {
                self.start_update_download();
            }
            UpdateUiAction::Cancel => {
                self.cancel_update_download();
            }
            UpdateUiAction::OpenSettings => {
                self.open_about_settings();
            }
        }
    }

    fn handle_update_event(&mut self, ev: UpdateEvent) {
        match ev {
            UpdateEvent::Checked { origin, outcome } => {
                match outcome {
                    CheckOutcome::UpToDate => {
                        self.update_state.available = None;
                        self.update_state.phase = UpdatePhase::UpToDate;
                        self.pending_update_popup = false;
                    }
                    CheckOutcome::Available(rel) => {
                        self.update_state.available = Some(rel);
                        self.update_state.phase = UpdatePhase::Available;
                        if origin == CheckOrigin::Startup
                            && self
                                .update_state
                                .should_show_popup(self.settings.update_popup, &self.settings.skipped_update_version)
                        {
                            self.pending_update_popup = true;
                            self.maybe_present_update_popup();
                        }
                    }
                    CheckOutcome::Error(msg) => match origin {
                        CheckOrigin::Manual => {
                            self.update_state.phase = UpdatePhase::Error(msg);
                        }
                        CheckOrigin::Startup => {
                            // При старте сетевые сбои не тревожат пользователя красными ошибками
                            self.update_state.phase = if self.update_state.available.is_some() {
                                UpdatePhase::Available
                            } else {
                                UpdatePhase::Idle
                            };
                        }
                    },
                }
                self.sync_update_ui_state();
            }
            UpdateEvent::Progress { downloaded, total } => {
                if self.update_state.is_downloading() {
                    self.update_state.phase = UpdatePhase::Downloading { downloaded, total };
                    self.sync_update_ui_state();
                }
            }
            UpdateEvent::Staged { staged_exe, release } => {
                self.update_cancel = None;
                self.update_state.phase = UpdatePhase::Installing;
                self.sync_update_ui_state();
                if self.settings.skipped_update_version.trim() == release.version_key() {
                    self.settings.skipped_update_version.clear();
                }
                self.save_and_sync_settings();
                save_window_state(&self.window);
                self.save_session();
                self.history.flush_if_dirty();
                match updater::apply_staged_and_relaunch(&staged_exe, self.settings.lang) {
                    Ok(()) => {
                        self.begin_close();
                    }
                    Err(msg) => {
                        self.update_state.phase = UpdatePhase::Error(msg);
                        self.sync_update_ui_state();
                    }
                }
            }
            UpdateEvent::Cancelled => {
                self.update_cancel = None;
                self.update_state.phase = if self.update_state.available.is_some() {
                    UpdatePhase::Available
                } else {
                    UpdatePhase::Idle
                };
                self.sync_update_ui_state();
            }
            UpdateEvent::DownloadFailed(msg) => {
                self.update_cancel = None;
                self.update_state.phase = UpdatePhase::Error(msg);
                self.sync_update_ui_state();
            }
        }
    }

    fn sync_page_menu_config(&self) {
        context_menu::sync_page_menu_hook_config(
            self.settings.page_menu_mode,
            &self.settings.page_menu_items,
        );
        #[cfg(not(target_os = "windows"))]
        {
            let mode = match self.settings.page_menu_mode {
                PageMenuMode::Violet => "violet",
                PageMenuMode::System => "system",
            };
            let empty = self.settings.page_menu_items.is_empty();
            let js = format!("window.__violetPageMenu={{mode:\"{mode}\",empty:{empty}}};");
            for t in &self.browser.tabs {
                if !t.closing && t.pending.is_none() {
                    let _ = t.webview.evaluate_script(&js);
                }
            }
        }
    }

    fn sync_hotkeys_to_tabs(&self) {
        #[cfg(not(target_os = "windows"))]
        {
            let json = hotkeys::js_bindings_json(&self.settings.hotkeys);
            let js = format!("window.__violetMacHotkeys={json};");
            for t in &self.browser.tabs {
                if !t.closing && t.pending.is_none() {
                    let _ = t.webview.evaluate_script(&js);
                }
            }
        }
    }

    fn close_context_menu(&mut self) {
        if let Some(req_id) = self.context_menu_ui.take_page_req_id() {
            context_menu::complete_page_menu(req_id, None);
        }
        self.context_menu_ui.close();
        self.window.request_redraw();
    }

    /// Мгновенно скрывает GPU-меню и возвращает фокус WebView2 перед выполнением нативной команды WebView2.
    fn restore_after_context_menu_for_webview(&mut self) {
        self.overlay = None;
        self.context_menu_ui.snap_closed();
        self.reset_page_capture_state();
        self.page_backdrop_stale = false;
        self.patch_until = Some(Instant::now() + PATCH_HOLD);
        let bounds = self.page_bounds();
        let active_id = self.browser.active;
        if let Some(t) = self.browser.tab_mut(active_id) {
            if t.reveal.clipped {
                set_tab_clipped(t, false);
            }
            let _ = t.webview.set_bounds(bounds);
            let _ = t.webview.set_visible(true);
            let _ = t.webview.focus();
        }
        self.update_hover();
        self.window.request_redraw();
    }

    #[cfg(target_os = "windows")]
    fn screen_to_client_logical(&self, screen_pt: (i32, i32)) -> Option<(f32, f32)> {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::ScreenToClient;

        let hwnd = hwnd_of(&self.window)?;
        let mut pt = POINT { x: screen_pt.0, y: screen_pt.1 };
        unsafe { ScreenToClient(hwnd, &mut pt).as_bool() }
            .then_some((pt.x as f32 / self.scale, pt.y as f32 / self.scale))
    }

    #[cfg(not(target_os = "windows"))]
    fn screen_to_client_logical(&self, _screen_pt: (i32, i32)) -> Option<(f32, f32)> {
        None
    }

    #[cfg(not(target_os = "windows"))]
    fn handle_mac_context_menu(&mut self, tab_id: u64, json: &str) {
        if tab_id != self.browser.active
            || context_menu::current_page_menu_mode() != PageMenuMode::Violet
            || context_menu::current_page_menu_items_empty()
        {
            return;
        }
        let Ok(val) = speed_dial::JsonVal::parse(json) else { return };
        let Some(obj) = val.as_obj() else { return };
        let x = obj.get("x").and_then(speed_dial::JsonVal::as_u64).unwrap_or(0) as i32;
        let y = obj.get("y").and_then(speed_dial::JsonVal::as_u64).unwrap_or(0) as i32;
        let kind = match obj.get("kind").and_then(speed_dial::JsonVal::as_str) {
            Some("image") => Some(context_menu::TargetKind::Image),
            Some("video") => Some(context_menu::TargetKind::Video),
            Some("audio") => Some(context_menu::TargetKind::Audio),
            Some("selected_text") => Some(context_menu::TargetKind::SelectedText),
            _ => Some(context_menu::TargetKind::Page),
        };
        let non_empty = |k: &str| {
            obj.get(k)
                .and_then(speed_dial::JsonVal::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let link_uri = non_empty("linkUri");
        let source_uri = non_empty("sourceUri");
        self.last_mac_ctx_link = link_uri.clone();
        self.last_mac_ctx_source = source_uri.clone();
        let target = context_menu::ContextMenuTargetInfo {
            kind,
            is_editable: obj.get("editable").and_then(speed_dial::JsonVal::as_bool).unwrap_or(false),
            is_main_frame: obj.get("mainFrame").and_then(speed_dial::JsonVal::as_bool).unwrap_or(true),
            page_uri: obj
                .get("pageUri")
                .and_then(speed_dial::JsonVal::as_str)
                .unwrap_or("")
                .to_string(),
            frame_uri: String::new(),
            link_uri,
            link_text: non_empty("linkText"),
            source_uri,
            selection_text: non_empty("selection"),
        };
        let (can_back, can_fwd) = self
            .browser
            .tab(tab_id)
            .map(|t| {
                (
                    t.webview.can_go_back().unwrap_or(false),
                    t.webview.can_go_forward().unwrap_or(false),
                )
            })
            .unwrap_or((false, false));
        let req = context_menu::build_mac_page_request(tab_id, (x, y), target, can_back, can_fwd);
        self.handle_page_context_menu(req);
    }

    fn handle_page_context_menu(&mut self, req: PageContextMenuRequest) {
        if self.closing
            || req.tab_id != self.browser.active
            || (self.overlay.is_some() && self.overlay != Some(OverlayKind::ContextMenu))
        {
            context_menu::complete_page_menu(req.id, None);
            return;
        }
        let tab_url = self.active_tab_url();
        let effective_url = if !tab_url.is_empty() && !browser::is_home(&tab_url) {
            tab_url.as_str()
        } else if !req.target.page_uri.is_empty() && !browser::is_home(&req.target.page_uri) {
            req.target.page_uri.as_str()
        } else {
            ""
        };
        let pin_status = if self.incognito || effective_url.is_empty() {
            PinStatus::NotPinned
        } else {
            self.speed_dial.pin_status(effective_url)
        };
        let entries = context_menu::build_page_menu(&req, &self.settings, &tab_url, pin_status, self.incognito);
        if entries.is_empty() {
            context_menu::complete_page_menu(req.id, None);
            return;
        }
        let pad = if self.browser.maximized { 0.0 } else { browser::PAD };
        let (ww, wh) = self.browser.size;
        let page_x0 = pad;
        let page_y0 = browser::TOP_H;
        let page_x1 = (ww - pad).max(page_x0);
        let page_y1 = (wh - pad).max(page_y0);

        let anchor = req
            .cursor_screen_px
            .and_then(|pt| self.screen_to_client_logical(pt))
            .filter(|&(x, y)| x >= page_x0 && x <= page_x1 && y >= page_y0 && y <= page_y1)
            .unwrap_or_else(|| {
                (
                    (page_x0 + req.location_px.0 as f32 / self.scale).clamp(page_x0, page_x1),
                    (page_y0 + req.location_px.1 as f32 / self.scale).clamp(page_y0, page_y1),
                )
            });

        if let Some(old_id) = self.context_menu_ui.take_page_req_id()
            && old_id != req.id
        {
            context_menu::complete_page_menu(old_id, None);
        }
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::ContextMenu);
        self.context_menu_ui.open_menu(
            ContextMenuScope::Page,
            Some(req.id),
            anchor,
            self.settings.page_menu_style,
            entries,
            prev_show,
        );
        self.finish_overlay_transition(OverlayKind::ContextMenu, handoff);
    }

    fn open_tab_context_menu(&mut self, tab_id: u64, anchor: (f32, f32)) {
        if !self.settings.tab_menu_enabled {
            return;
        }
        let open_ids = self.browser.open_ids();
        let Some(open_idx) = open_ids.iter().position(|&id| id == tab_id) else {
            return;
        };
        let Some(tab) = self.browser.tab(tab_id) else {
            return;
        };
        if tab.closing {
            return;
        }
        let url = tab.url.clone();
        let is_home = browser::is_home(&url);
        let is_loading = tab.load.is_loading() && !is_home;
        let has_origin = site_permissions::extract_origin(&url).is_some();
        let is_muted = has_origin && self.site_perms.is_muted(&url);
        let is_audible = tab.audible;
        let tab_volume = tab.volume;
        if self.settings.sound_booster {
            sound_booster::ensure_script_injected(&tab.webview);
        }
        let can_pin_home = !self.incognito && !is_home && speed_dial::normalize_url(&url).is_ok();
        let pin_status = if can_pin_home {
            self.speed_dial.pin_status(&url)
        } else {
            PinStatus::NotPinned
        };
        let ctx = TabMenuCtx {
            tab_id,
            url: &url,
            is_home,
            is_loading,
            is_muted,
            is_audible,
            tab_volume,
            has_origin,
            can_pin_home,
            pin_status,
            open_idx,
            open_count: open_ids.len(),
            has_closed_tabs: !self.incognito && !self.history.closed_tabs.is_empty(),
        };
        let entries = context_menu::build_tab_menu(&ctx, &self.settings);
        if entries.is_empty() {
            return;
        }
        if let Some(old_id) = self.context_menu_ui.take_page_req_id() {
            context_menu::complete_page_menu(old_id, None);
        }
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::ContextMenu);
        self.context_menu_ui.open_menu(
            ContextMenuScope::Tab,
            None,
            anchor,
            self.settings.tab_menu_style,
            entries,
            prev_show,
        );
        self.finish_overlay_transition(OverlayKind::ContextMenu, handoff);
    }

    fn toggle_pin_url_to_home(&mut self, title: &str, url: &str) {
        if self.incognito {
            return;
        }
        match self.speed_dial.toggle_pin_by_url(title, url) {
            Ok(Some(tile_id)) => {
                if let Some(saved_url) = self.speed_dial.find_tile(tile_id, None).map(|t| t.url.clone()) {
                    self.ensure_favicon_for_url(&saved_url);
                }
                self.sync_all_home_tabs();
            }
            Ok(None) => {
                self.sync_all_home_tabs();
            }
            Err(_) => {}
        }
    }

    fn reload_tab(&mut self, tab_id: u64) {
        if self.source_tabs.contains_key(&tab_id) {
            self.refresh_source_tab(tab_id);
            return;
        }
        let mut is_home = false;
        let mut pending_url = None;
        let mut is_loading = false;
        if let Some(t) = self.browser.tab(tab_id) {
            if t.closing {
                return;
            }
            is_home = browser::is_home(&t.url);
            pending_url = t.pending.clone();
            is_loading = t.load.is_loading() && !is_home;
        }
        if is_loading {
            if tab_id == self.browser.active {
                self.stop_loading();
            } else if let Some(t) = self.browser.tab_mut(tab_id) {
                t.load.stop();
                stop_webview_loading(&t.webview);
            }
            return;
        }
        if is_home {
            let html = self.render_home_html(tab_id);
            if let Some(t) = self.browser.tab_mut(tab_id) {
                t.pending = None;
                let _ = t.webview.load_html(&html);
            }
            return;
        }
        if let Some(t) = self.browser.tab_mut(tab_id) {
            t.url_draft = None;
            if let Some(url) = pending_url {
                t.pending = None;
                t.load.begin_request(Instant::now());
                let _ = t.webview.load_url(&url);
            } else {
                t.load.begin_request(Instant::now());
                let _ = t.webview.reload();
            }
        }
        self.window.request_redraw();
    }

    fn toggle_tab_site_mute(&mut self, tab_id: u64) {
        let Some(url) = self.browser.tab(tab_id).map(|t| t.url.clone()) else {
            return;
        };
        let Some(origin) = site_permissions::extract_origin(&url) else {
            return;
        };
        let next = if self.site_perms.is_muted(&url) {
            PermState::Allow
        } else {
            PermState::Deny
        };
        self.site_perms.set(&origin, SitePermission::Sound, next);
        self.sync_site_mute_all();
        self.sync_site_info_indicator();
    }

    fn run_context_menu_action(&mut self, action: RuntimeMenuAction) {
        match action {
            RuntimeMenuAction::None => {}
            RuntimeMenuAction::WebViewCommand { req_id, command_id } => {
                self.context_menu_ui.take_page_req_id();
                self.restore_after_context_menu_for_webview();
                #[cfg(target_os = "windows")]
                context_menu::complete_page_menu(req_id, Some(command_id));
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = req_id;
                    self.run_mac_webview_command(command_id);
                }
            }
            RuntimeMenuAction::Page(act) => {
                if let Some(req_id) = self.context_menu_ui.take_page_req_id() {
                    context_menu::complete_page_menu(req_id, None);
                }
                match act {
                    PageNativeAction::CustomizeMenu => {
                        self.open_context_menu_settings(ContextMenuScope::Page);
                    }
                    PageNativeAction::SiteInfo => {
                        self.open_page_info(PageInfoView::Main);
                    }
                    PageNativeAction::OpenUrlNewTab { url, activate } => {
                        self.context_menu_ui.close();
                        let active_id = self.browser.active;
                        if let Some(new_id) =
                            self.create_tab_placed(Some(&url), None, TabPlacement::After(active_id))
                        {
                            if activate {
                                self.activate(new_id);
                            } else {
                                self.apply_memory_levels();
                            }
                        }
                    }
                    PageNativeAction::OpenUrlIncognito(url) => {
                        self.context_menu_ui.close();
                        self.open_incognito_window(Some(&url));
                    }
                    PageNativeAction::CopyText(text) => {
                        self.context_menu_ui.close();
                        if let Some(cb) = self.clipboard() {
                            let _ = cb.set_text(text);
                        }
                    }
                    PageNativeAction::SearchSelection(query) => {
                        self.context_menu_ui.close();
                        let url = search_url(&query, self.settings.search);
                        let active_id = self.browser.active;
                        if let Some(new_id) =
                            self.create_tab_placed(Some(&url), None, TabPlacement::After(active_id))
                        {
                            self.activate(new_id);
                        }
                    }
                    PageNativeAction::Reload => {
                        self.context_menu_ui.close();
                        self.reload();
                    }
                    PageNativeAction::PinToHome => {
                        self.context_menu_ui.close();
                        if let Some((title, url)) =
                            self.browser.active_tab().map(|t| (t.title.clone(), t.url.clone()))
                        {
                            self.toggle_pin_url_to_home(&title, &url);
                        }
                    }
                    PageNativeAction::ViewSource => {
                        self.context_menu_ui.close();
                        self.view_active_page_source();
                    }
                    PageNativeAction::InspectDevTools => {
                        self.restore_after_context_menu_for_webview();
                        self.open_active_devtools();
                    }
                }
            }
            RuntimeMenuAction::Tab(act) => match act {
                TabNativeAction::CustomizeMenu => {
                    self.open_context_menu_settings(ContextMenuScope::Tab);
                }
                TabNativeAction::SiteInfo(tab_id) => {
                    self.open_page_info_for_tab(Some(tab_id), PageInfoView::Main);
                }
                TabNativeAction::NewTabRight(tab_id) => {
                    self.context_menu_ui.close();
                    if let Some(new_id) = self.create_tab_placed(None, None, TabPlacement::After(tab_id)) {
                        self.activate(new_id);
                    }
                }
                TabNativeAction::Reload(tab_id) => {
                    self.context_menu_ui.close();
                    self.reload_tab(tab_id);
                }
                TabNativeAction::Duplicate(tab_id) => {
                    self.context_menu_ui.close();
                    let url = self
                        .browser
                        .tab(tab_id)
                        .map(|t| t.url.clone())
                        .unwrap_or_default();
                    let target_url = (!browser::is_home(&url)).then_some(url.as_str());
                    if let Some(new_id) =
                        self.create_tab_placed(target_url, None, TabPlacement::After(tab_id))
                    {
                        self.activate(new_id);
                    }
                }
                TabNativeAction::OpenInIncognito(tab_id) => {
                    self.context_menu_ui.close();
                    let url = self
                        .browser
                        .tab(tab_id)
                        .map(|t| t.url.clone())
                        .filter(|u| !browser::is_home(u));
                    self.open_incognito_window(url.as_deref());
                }
                TabNativeAction::ToggleMute(tab_id) => {
                    self.context_menu_ui.close();
                    self.toggle_tab_site_mute(tab_id);
                }
                TabNativeAction::CopyUrl(tab_id) => {
                    self.context_menu_ui.close();
                    if let Some(url) = self
                        .browser
                        .tab(tab_id)
                        .filter(|t| !browser::is_home(&t.url) && !t.url.is_empty())
                        .map(|t| t.url.clone())
                        && let Some(cb) = self.clipboard()
                    {
                        let _ = cb.set_text(url);
                    }
                }
                TabNativeAction::PinToHome(tab_id) => {
                    self.context_menu_ui.close();
                    if let Some((title, url)) = self
                        .browser
                        .tab(tab_id)
                        .map(|t| (t.title.clone(), t.url.clone()))
                    {
                        self.toggle_pin_url_to_home(&title, &url);
                    }
                }
                TabNativeAction::MoveLeft(tab_id) => {
                    self.context_menu_ui.close();
                    if self.browser.move_tab_by(tab_id, -1) {
                        self.save_session();
                    }
                }
                TabNativeAction::MoveRight(tab_id) => {
                    self.context_menu_ui.close();
                    if self.browser.move_tab_by(tab_id, 1) {
                        self.save_session();
                    }
                }
                TabNativeAction::ReopenClosed => {
                    self.context_menu_ui.close();
                    self.reopen_closed_tab();
                }
                TabNativeAction::CloseTab(tab_id) => {
                    self.context_menu_ui.close();
                    if !self.close_tab(tab_id) {
                        self.begin_close();
                    }
                }
                TabNativeAction::CloseOthers(tab_id) => {
                    self.context_menu_ui.close();
                    let others: Vec<u64> = self
                        .browser
                        .open_ids()
                        .into_iter()
                        .filter(|&id| id != tab_id)
                        .collect();
                    for id in others {
                        self.close_tab(id);
                    }
                }
                TabNativeAction::CloseToRight(tab_id) => {
                    self.context_menu_ui.close();
                    let open = self.browser.open_ids();
                    if let Some(pos) = open.iter().position(|&id| id == tab_id) {
                        for &id in &open[pos + 1..] {
                            self.close_tab(id);
                        }
                    }
                }
                TabNativeAction::CloseToLeft(tab_id) => {
                    self.context_menu_ui.close();
                    let open = self.browser.open_ids();
                    if let Some(pos) = open.iter().position(|&id| id == tab_id) {
                        for &id in &open[..pos] {
                            self.close_tab(id);
                        }
                    }
                }
            },
        }
        self.window.request_redraw();
    }

    /// Открывает разрешения текущего сайта (или список всех сайтов, если открыта «Главная»).
    fn open_site_permissions_view(&mut self) {
        let active_url = self.active_tab_url();
        let view = if site_permissions::extract_origin(&active_url).is_some() {
            PageInfoView::SiteSettings
        } else {
            PageInfoView::AllSites
        };
        self.open_page_info(view);
    }

    /// Кадр-подмена перед тем, как спрятать страницу: ровно то, что сейчас видно
    /// (живой интерфейс + чёткий снимок страницы, ещё без затемнения и панели). Дожидаемся,
    /// пока он реально окажется на экране: раньше страницу прятали сразу после отправки кадра,
    /// и если тот не успевал показаться, на кадр мелькало пустое место под страницей.
    fn present_handoff(&mut self) {
        if !self.gfx.has_backdrop() {
            // Снять окно не вышло — обычный кадр (страница спрячется, на её месте фон)
            self.frame();
            return;
        }
        self.bg.clear();
        self.fg.clear();
        self.fbg.clear();
        self.ffg.clear();
        let mut texts = Vec::with_capacity(64);
        let mut ftexts = Vec::with_capacity(4);
        self.browser.build(
            self.clock as f32,
            &mut self.bg,
            &mut self.fg,
            &mut texts,
            &mut self.fbg,
            &mut self.ffg,
            &mut ftexts,
        );
        let page_rect = self.page_rect_px();
        // Пропущенный кадр (поверхность пересоздаётся) — пробуем ещё раз
        for _ in 0..3 {
            let base = gfx::Layer { bg: &self.bg, texts: &texts, fg: &self.fg };
            let floating = gfx::Layer { bg: &self.fbg, texts: &ftexts, fg: &self.ffg };
            if self.gfx.render(
                &mut self.fonts,
                self.browser.chrome_palette().strip_bg,
                base,
                floating,
                Some(gfx::Overlay::default()),
                page_rect,
                false,
            ) {
                break;
            }
        }
        self.gfx.wait_shown();
    }

    fn reset_page_capture_state(&mut self) {
        self.page_capture_gen = self.page_capture_gen.wrapping_add(1);
        self.overlay_live_tab = None;
        self.page_capture_in_flight = false;
        self.page_capture_queued = false;
        self.page_capture_fallback_at = None;
    }

    fn ensure_overlay_live_webview(&mut self, tab_id: u64) {
        #[cfg(target_os = "windows")]
        {
            if self.overlay_live_tab == Some(tab_id) {
                return;
            }
            let bounds = self.page_bounds();
            if let Some(t) = self.browser.tab_mut(tab_id)
                && !t.closing
                && t.pending.is_none()
            {
                show_webview_clipped_noactivate(t, bounds);
                self.overlay_live_tab = Some(tab_id);
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = tab_id;
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn trigger_page_backdrop_capture_for_handoff(&mut self) {
        let active_id = self.browser.active;
        let Some(t) = self.browser.tab(active_id) else { return };
        if t.closing || t.pending.is_some() {
            return;
        }
        let generation = self.page_capture_gen;
        let seq = self.page_capture_seq;
        let proxy = self.proxy.clone();
        self.page_capture_in_flight = true;
        self.page_capture_queued = false;
        if !capture::capture_webview_preview(&t.webview, move |frame| {
            let _ = proxy.send_event(UserEvent::PageCaptured { generation, tab_id: active_id, seq, frame });
        }) {
            self.page_capture_in_flight = false;
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn run_mac_webview_command(&mut self, command_id: i32) {
        match command_id {
            context_menu::MAC_CMD_BACK => {
                if let Some(t) = self.browser.active_tab() {
                    let _ = t.webview.go_back();
                }
            }
            context_menu::MAC_CMD_FORWARD => {
                if let Some(t) = self.browser.active_tab() {
                    let _ = t.webview.go_forward();
                }
            }
            context_menu::MAC_CMD_RELOAD => self.reload(),
            context_menu::MAC_CMD_PRINT => {
                if let Some(t) = self.browser.active_tab() {
                    let _ = t.webview.print();
                }
            }
            context_menu::MAC_CMD_COPY => self.nav("document.execCommand('copy')"),
            context_menu::MAC_CMD_CUT => self.nav("document.execCommand('cut')"),
            context_menu::MAC_CMD_SELECT_ALL => self.nav("document.execCommand('selectAll')"),
            context_menu::MAC_CMD_UNDO => self.nav("document.execCommand('undo')"),
            context_menu::MAC_CMD_REDO => self.nav("document.execCommand('redo')"),
            context_menu::MAC_CMD_PASTE => {
                if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
                    let quoted = passwords::json_quote(&text);
                    let js = format!("document.execCommand('insertText',false,{quoted})");
                    self.nav(&js);
                }
            }
            context_menu::MAC_CMD_SAVE_LINK => {
                if let Some(url) = self.last_mac_ctx_link.take() {
                    let src = self.active_tab_url();
                    self.start_url_download(url, src);
                }
            }
            context_menu::MAC_CMD_SAVE_MEDIA => {
                if let Some(url) = self.last_mac_ctx_source.take() {
                    let src = self.active_tab_url();
                    self.start_url_download(url, src);
                }
            }
            _ => {}
        }
    }

    /// Ставит отложенный живой переснимок активной страницы при открытом меню
    /// (например, при ресайзе окна или перезагрузке вкладки из «Сведений о странице»).
    fn schedule_page_backdrop_capture_after(&mut self, delay: Duration) {
        if self.overlay.is_none() {
            return;
        }
        self.ensure_overlay_live_webview(self.browser.active);
        self.page_capture_seq = self.page_capture_seq.wrapping_add(1).max(1);
        self.page_backdrop_stale = true;
        self.page_capture_fallback_at = Some(Instant::now() + delay);
    }

    fn check_page_capture_timer(&mut self) {
        if let Some(at) = self.page_capture_fallback_at
            && Instant::now() >= at
        {
            self.page_capture_fallback_at = None;
            self.trigger_page_backdrop_capture();
        }
    }

    fn trigger_page_backdrop_capture(&mut self) {
        if self.overlay.is_none() {
            return;
        }
        if self.page_capture_in_flight {
            self.page_capture_queued = true;
            return;
        }
        let active_id = self.browser.active;
        self.ensure_overlay_live_webview(active_id);
        let Some(t) = self.browser.tab(active_id) else { return };
        if t.closing || t.pending.is_some() {
            return;
        }
        let generation = self.page_capture_gen;
        let seq = self.page_capture_seq;
        let proxy = self.proxy.clone();
        self.page_capture_in_flight = true;
        self.page_capture_queued = false;
        if !capture::capture_webview_preview(&t.webview, move |frame| {
            let _ = proxy.send_event(UserEvent::PageCaptured { generation, tab_id: active_id, seq, frame });
        }) {
            self.page_capture_in_flight = false;
        }
    }

    fn handle_page_captured(&mut self, generation: u64, tab_id: u64, seq: u64, frame: Option<capture::PageFrame>) {
        if generation != self.page_capture_gen {
            return;
        }
        self.page_capture_in_flight = false;
        if self.overlay.is_some() && tab_id == self.browser.active {
            if let Some(f) = frame
                && f.w > 0
                && f.h > 0
            {
                self.gfx.set_page_backdrop_bgra(f.w, f.h, &f.pixels);
                if seq >= self.page_capture_seq
                    && !self.page_capture_queued
                    && self.page_capture_fallback_at.is_none()
                {
                    self.page_backdrop_stale = false;
                }
                self.window.request_redraw();
            }
            if self.page_capture_queued {
                self.page_capture_queued = false;
                self.trigger_page_backdrop_capture();
            }
        }
    }

    /// Снимок под вернувшейся страницей больше не нужен — освобождаем видеопамять
    fn end_patch(&mut self) {
        if self.patch_until.take().is_some() && self.overlay.is_none() {
            self.gfx.clear_backdrop();
        }
    }

    fn expire_patch(&mut self) {
        if self.patch_until.is_some_and(|t| Instant::now() >= t) {
            self.end_patch();
        }
    }

    // ─────────── Расширения (WebView2) ───────────

    fn any_webview(&self) -> Option<&wry::WebView> {
        self.browser.active_tab().or_else(|| self.browser.tabs.first()).map(|t| &t.webview)
    }

    fn refresh_extensions(&mut self) {
        if self.incognito {
            return;
        }
        let Some(wv) = self.any_webview() else { return };
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        extensions::fetch_list(wv, lang, move |ev| {
            let _ = proxy.send_event(UserEvent::Ext(ev));
        });
    }

    fn add_extension_folder(&mut self, folder: PathBuf) {
        let Some(wv) = self.any_webview() else { return };
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        extensions::add_unpacked(wv, folder, lang, move |ev| {
            let _ = proxy.send_event(UserEvent::Ext(ev));
        });
    }

    fn toggle_extension(&mut self, idx: usize) {
        let Some(item) = self.extensions.items.get_mut(idx) else { return };
        item.enabled = !item.enabled;
        let id = item.id.clone();
        let enabled = item.enabled;
        self.extensions.clear_notice();
        self.ext_ui.confirm_remove = None;
        let Some(wv) = self.any_webview() else { return };
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        extensions::set_enabled(wv, id, enabled, None, lang, move |ev| {
            let _ = proxy.send_event(UserEvent::Ext(ev));
        });
    }

    fn remove_extension(&mut self, idx: usize) {
        let Some(item) = self.extensions.items.get(idx) else { return };
        let id = item.id.clone();
        if self.ext_ui.confirm_remove.as_deref() != Some(id.as_str()) {
            self.ext_ui.confirm_remove = Some(id);
            return;
        }
        self.ext_ui.confirm_remove = None;
        self.extensions.clear_notice();
        let Some(wv) = self.any_webview() else { return };
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        extensions::remove(wv, id, None, lang, move |ev| {
            let _ = proxy.send_event(UserEvent::Ext(ev));
        });
    }

    /// Отправляет актуальный список расширений во все открытые вкладки магазинов.
    fn sync_store_tabs(&self) {
        let js = ext_store::sync_script(&self.extensions.store_view());
        for t in &self.browser.tabs {
            if !t.closing && t.pending.is_none() && ext_store::is_trusted_store_url(&t.url) {
                let _ = t.webview.evaluate_script(&js);
            }
        }
    }

    fn reply_store_ipc(&self, tab_id: u64, req_id: u64, ok: bool, message: &str) {
        if let Some(t) = self.browser.tab(tab_id) {
            let js = ext_store::reply_script(req_id, ok, message);
            let _ = t.webview.evaluate_script(&js);
        }
    }

    fn start_store_install(
        &mut self,
        store: StoreKind,
        store_id: String,
        version: Option<String>,
        tab_id: u64,
        req_id: u64,
    ) {
        if self.extensions.unsupported.is_some() {
            let msg = self.extensions.unsupported.clone().unwrap_or_default();
            self.reply_store_ipc(tab_id, req_id, false, &msg);
            return;
        }
        if self.extensions.is_installing(&store_id) {
            return;
        }
        let ver = version
            .filter(|v| !v.is_empty())
            .or_else(|| self.any_webview().map(extensions::browser_version))
            .unwrap_or_else(|| "134.0.0.0".to_string());
        self.extensions.installing.insert(store_id.clone());
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        extensions::install_from_store(
            store,
            store_id.clone(),
            ver,
            InstallSource::Store { tab_id, req_id, store_id },
            lang,
            move |ev| {
                let _ = proxy.send_event(UserEvent::Ext(ev));
            },
        );
    }

    fn handle_store_ipc(&mut self, tab_id: u64, source_url: &str, body: &str) {
        if self.incognito || !ext_store::is_trusted_store_url(source_url) {
            return;
        }
        let Some(cmd) = ext_store::parse_ipc(body) else { return };
        let lang = self.settings.lang;
        let wv_err = lang.pick("WebView недоступен", "WebView unavailable");
        match cmd {
            StoreCmd::Sync => {
                // Если начальный список расширений ещё грузится из WebView2 —
                // `ExtEvent::Loaded` сразу разошлёт актуальный список во все вкладки магазинов.
                if self.extensions.loading {
                    return;
                }
                if let Some(t) = self.browser.tab(tab_id) {
                    let js = ext_store::sync_script(&self.extensions.store_view());
                    let _ = t.webview.evaluate_script(&js);
                }
            }
            StoreCmd::Install { req_id, store, id, version } => {
                if self.extensions.find_by_store_id(&id).is_some() {
                    self.sync_store_tabs();
                    self.reply_store_ipc(tab_id, req_id, true, "");
                    return;
                }
                self.start_store_install(store, id, Some(version), tab_id, req_id);
            }
            StoreCmd::Uninstall { req_id, id } => {
                let actual = self.extensions.resolve_id(&id).to_string();
                let Some(wv) = self.any_webview() else {
                    self.reply_store_ipc(tab_id, req_id, false, wv_err);
                    return;
                };
                let proxy = self.proxy.clone();
                extensions::remove(wv, actual, Some((tab_id, req_id)), lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Ext(ev));
                });
            }
            StoreCmd::SetEnabled { req_id, id, enabled } => {
                let actual = self.extensions.resolve_id(&id).to_string();
                let Some(wv) = self.any_webview() else {
                    self.reply_store_ipc(tab_id, req_id, false, wv_err);
                    return;
                };
                let proxy = self.proxy.clone();
                extensions::set_enabled(wv, actual, enabled, Some((tab_id, req_id)), lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Ext(ev));
                });
            }
        }
    }

    fn finish_install_source(&mut self, source: &InstallSource) {
        if let InstallSource::Store { store_id, .. } = source {
            self.extensions.installing.remove(store_id);
        }
    }

    fn handle_ext_event(&mut self, ev: ExtEvent) {
        let lang = self.settings.lang;
        match ev {
            ExtEvent::Loaded(Ok(raw)) => {
                self.extensions.apply_loaded(raw);
                self.sync_store_tabs();
            }
            ExtEvent::Loaded(Err(msg)) => {
                self.extensions.loading = false;
                self.extensions.unsupported = Some(msg);
                self.sync_store_tabs();
            }
            ExtEvent::Unpacked { source, result } => match result {
                Ok(unpacked) => {
                    let Some(wv) = self.any_webview() else {
                        self.finish_install_source(&source);
                        if ext_store::is_managed_folder(&unpacked.folder) {
                            let _ = std::fs::remove_dir_all(&unpacked.folder);
                        }
                        if let InstallSource::Store { tab_id, req_id, .. } = source {
                            self.reply_store_ipc(
                                tab_id,
                                req_id,
                                false,
                                lang.pick("WebView недоступен", "WebView unavailable"),
                            );
                        }
                        return;
                    };
                    let proxy = self.proxy.clone();
                    extensions::add_unpacked_with_source(
                        wv,
                        unpacked.folder,
                        source,
                        unpacked.expected_id,
                        unpacked.original_manifest,
                        lang,
                        move |ev| {
                            let _ = proxy.send_event(UserEvent::Ext(ev));
                        },
                    );
                }
                Err(msg) => {
                    self.finish_install_source(&source);
                    if let InstallSource::Store { tab_id, req_id, .. } = source {
                        self.reply_store_ipc(tab_id, req_id, false, &msg);
                    }
                    self.extensions.set_notice(msg, true);
                }
            },
            ExtEvent::Added { source, expected_id, folder, result, fallback_manifest } => {
                // Если WebView2 отклонил вставленный `"key"`, пробуем один раз с исходным manifest.json
                if result.is_err()
                    && let Some(orig) = fallback_manifest
                    && std::fs::write(folder.join("manifest.json"), orig).is_ok()
                    && let Some(wv) = self.any_webview()
                {
                    let proxy = self.proxy.clone();
                    extensions::add_unpacked_with_source(wv, folder, source, expected_id, None, lang, move |ev| {
                        let _ = proxy.send_event(UserEvent::Ext(ev));
                    });
                    return;
                }
                self.finish_install_source(&source);
                match result {
                    Ok(raw) => {
                        self.extensions.remember_path(&raw.id, folder.clone());
                        if let Some(exp) = expected_id.or_else(|| match &source {
                            InstallSource::Store { store_id, .. } => Some(store_id.clone()),
                            _ => None,
                        }) {
                            self.extensions.remember_alias(&exp, &raw.id);
                        }
                        self.extensions.upsert_local(&raw, &folder);
                        let added_msg = match lang {
                            Lang::Ru => format!("Расширение «{}» добавлено", raw.name),
                            Lang::En => format!("Extension \"{}\" added", raw.name),
                        };
                        self.extensions.set_notice(added_msg, false);
                        self.sync_store_tabs();
                        if let InstallSource::Store { tab_id, req_id, .. } = source {
                            self.reply_store_ipc(tab_id, req_id, true, "");
                        }
                        self.refresh_extensions();
                    }
                    Err(msg) => {
                        if !matches!(source, InstallSource::Folder)
                            && ext_store::is_managed_folder(&folder)
                            && !self.extensions.items.iter().any(|e| e.path.as_deref() == Some(folder.as_path()))
                        {
                            let _ = std::fs::remove_dir_all(&folder);
                        }
                        if let InstallSource::Store { tab_id, req_id, .. } = source {
                            self.reply_store_ipc(tab_id, req_id, false, &msg);
                        }
                        self.extensions.set_notice(msg, true);
                    }
                }
            }
            ExtEvent::Toggled { reply, result } => {
                match result {
                    Ok(()) => {
                        if let Some((tab_id, rid)) = reply {
                            self.reply_store_ipc(tab_id, rid, true, "");
                        }
                    }
                    Err(msg) => {
                        if let Some((tab_id, rid)) = reply {
                            self.reply_store_ipc(tab_id, rid, false, &msg);
                        }
                        self.extensions.set_notice(msg, true);
                    }
                }
                self.refresh_extensions();
            }
            ExtEvent::Removed { reply, result } => {
                match result {
                    Ok(id) => {
                        if let Some(old_path) = self.extensions.forget_path(&id)
                            && ext_store::is_managed_folder(&old_path)
                        {
                            let _ = std::fs::remove_dir_all(&old_path);
                        }
                        self.extensions.remove_local(&id);
                        self.extensions.set_notice(lang.pick("Расширение удалено", "Extension removed"), false);
                        self.sync_store_tabs();
                        if let Some((tab_id, rid)) = reply {
                            self.reply_store_ipc(tab_id, rid, true, "");
                        }
                    }
                    Err(msg) => {
                        if let Some((tab_id, rid)) = reply {
                            self.reply_store_ipc(tab_id, rid, false, &msg);
                        }
                        self.extensions.set_notice(msg, true);
                    }
                }
                self.refresh_extensions();
            }
            ExtEvent::FolderPicked(picked) => {
                self.extensions.picking = false;
                self.window.focus_window();
                if let Some(folder) = picked {
                    self.add_extension_folder(folder);
                }
            }
        }
    }

    fn apply_ext_ui(&mut self, hit: ExtHit) {
        match hit {
            ExtHit::SwitchMenu(kind) => self.switch_overlay(kind),
            ExtHit::Section(i) => {
                self.ext_ui.set_query("");
                self.ext_ui.select_section(i);
            }
            ExtHit::ClearSearch => self.ext_ui.set_query(""),
            ExtHit::CloseNotice => self.extensions.clear_notice(),
            ExtHit::AddFolder => {
                if self.extensions.picking || self.extensions.unsupported.is_some() {
                    return;
                }
                self.extensions.picking = true;
                self.extensions.clear_notice();
                self.ext_ui.confirm_remove = None;
                let lang = self.settings.lang;
                let proxy = self.proxy.clone();
                extensions::pick_folder(lang, move |picked| {
                    let _ = proxy.send_event(UserEvent::Ext(ExtEvent::FolderPicked(picked)));
                });
            }
            ExtHit::Toggle(i) => self.toggle_extension(i),
            ExtHit::Remove(i) => self.remove_extension(i),
            _ => {}
        }
    }

    /// Применяет смену языка интерфейса ко всем открытым элементам браузера без перезапуска.
    fn apply_language(&mut self) {
        let lang = self.settings.lang;
        i18n::set_current(lang);
        self.browser.placeholder = self.settings.search.placeholder(lang);
        if self.incognito {
            self.window.set_title(incognito_window_title(lang));
            self.browser.set_incognito_lang(&mut self.fonts, lang);
        }
        self.extensions.set_lang(lang);
        if !self.incognito && self.extensions.unsupported.is_some() {
            self.refresh_extensions();
        }

        let home_title = self.home_tab_title();
        let loading_title = i18n::tab_loading(lang);
        let mut retitle: Vec<(u64, &'static str)> = Vec::new();
        let mut reload_home: Vec<u64> = Vec::new();
        for t in &self.browser.tabs {
            if t.closing {
                continue;
            }
            if browser::is_home(&t.url) {
                retitle.push((t.id, home_title));
                if t.pending.is_none() && t.load.is_loading() {
                    reload_home.push(t.id);
                }
            } else if t.load.is_loading() && Lang::ALL.iter().any(|&l| t.title == i18n::tab_loading(l)) {
                retitle.push((t.id, loading_title));
            }
        }
        for id in reload_home {
            let html = self.render_home_html(id);
            if let Some(t) = self.browser.tab(id) {
                let _ = t.webview.load_html(&html);
            }
        }
        self.sync_all_home_tabs();
        self.sync_all_source_tabs_lang();
        for (id, title) in retitle {
            self.browser.set_title(&mut self.fonts, id, title);
        }
        self.sync_password_indicators();
        self.sync_downloads_indicator();
    }

    fn apply_ui(&mut self, hit: UiHit) {
        let s = &mut self.settings;
        match hit {
            UiHit::SwitchMenu(kind) => {
                self.switch_overlay(kind);
                return;
            }
            UiHit::Section(i) => {
                self.ui.set_query("");
                self.ui.select_section(i);
                if Section::from_index(i) == Section::About {
                    self.pending_update_popup = false;
                }
                return;
            }
            UiHit::ClearSearch => {
                self.ui.set_query("");
                return;
            }
            UiHit::Choice(Field::Search, i) => {
                s.search = Search::ALL[i.min(Search::ALL.len() - 1)];
                self.browser.placeholder = s.search.placeholder(s.lang);
            }
            UiHit::Choice(Field::Language, i) => {
                let next = Lang::ALL[i.min(Lang::ALL.len() - 1)];
                if s.lang == next {
                    return;
                }
                s.lang = next;
                self.ui.clear_notice();
                self.apply_language();
            }
            UiHit::Choice(Field::AnimSpeed, i) => {
                s.anim_speed = AnimSpeed::ALL[i.min(AnimSpeed::ALL.len() - 1)];
                anim::set_speed(s.anim_speed.factor());
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::SettingsHeight, i) => {
                let preset = SettingsHeight::ALL[i.min(SettingsHeight::ALL.len() - 1)];
                s.settings_height_stretch = preset.stretch_percent();
            }
            UiHit::Toggle(Field::TabTraces) => {
                s.tab_traces = !s.tab_traces;
                self.sync_tab_trace_config();
            }
            UiHit::Step(Field::TabTraceLimit, d) => {
                s.tab_trace_limit =
                    (s.tab_trace_limit as i32 + d).clamp(TAB_TRACE_MIN as i32, TAB_TRACE_MAX as i32) as u32;
                self.sync_tab_trace_config();
            }
            UiHit::ColorPreset(Field::TabTraceColor, i) => {
                s.tab_trace_color = TAB_TRACE_PRESETS[i.min(TAB_TRACE_PRESETS.len() - 1)];
                self.ui.sync_color_hsv(s.tab_trace_color);
                self.sync_tab_trace_config();
            }
            UiHit::ColorCustom(Field::TabTraceColor) => {
                let rgb = s.tab_trace_color;
                self.ui.toggle_color_picker(Field::TabTraceColor, rgb);
                return;
            }
            UiHit::ToolbarButtonToggle(btn) => {
                s.toggle_toolbar_button(btn);
                self.sync_toolbar_buttons();
            }
            UiHit::ToolbarButtonMove(btn, dir) => {
                if !s.move_toolbar_button(btn, dir) {
                    return;
                }
                self.sync_toolbar_buttons();
            }
            UiHit::ToolbarButtonsClear => {
                if !s.clear_toolbar_buttons() {
                    return;
                }
                self.sync_toolbar_buttons();
            }
            UiHit::Step(Field::HomeMaxCols, d) => {
                s.home_max_cols = (s.home_max_cols as i32 + d)
                    .clamp(HOME_MAX_COLS_MIN as i32, HOME_MAX_COLS_MAX as i32) as u32;
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::HomeTileSize, i) => {
                s.home_tile_size = HomeTileSize::ALL[i.min(HomeTileSize::ALL.len() - 1)];
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::HomeGridAlign, i) => {
                s.home_grid_align = HomeGridAlign::ALL[i.min(HomeGridAlign::ALL.len() - 1)];
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::HomeTileStyle, i) => {
                s.home_tile_style = HomeTileStyle::ALL[i.min(HomeTileStyle::ALL.len() - 1)];
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::HomeTileLabels, i) => {
                s.home_tile_labels = HomeTileLabels::ALL[i.min(HomeTileLabels::ALL.len() - 1)];
                self.sync_all_home_tabs();
            }
            UiHit::Toggle(Field::HomeAutoAccent) => {
                s.home_auto_accent = !s.home_auto_accent;
                self.sync_all_home_tabs();
            }
            UiHit::Toggle(Field::SaveMemory) => {
                s.save_memory = !s.save_memory;
                self.apply_memory_levels();
            }
            UiHit::Toggle(Field::RestoreTabs) => {
                s.restore_tabs = !s.restore_tabs;
                self.save_session();
            }
            UiHit::Toggle(Field::Autostart) => {
                let want = !s.autostart;
                s.autostart = if autostart::set_enabled(want) { want } else { autostart::is_enabled() };
                return;
            }
            UiHit::Step(Field::Remember, d) => {
                s.remember_minutes = (s.remember_minutes as i32 + d).clamp(0, REMEMBER_MAX as i32) as u32;
            }
            UiHit::Toggle(Field::SoundBooster) => {
                s.sound_booster = !s.sound_booster;
                self.sync_sound_booster_setting();
            }
            UiHit::Button(Field::DownloadDir) => {
                self.pick_download_folder();
                return;
            }
            UiHit::ResetDownloadDir => {
                if !s.download_dir.is_empty() {
                    s.download_dir.clear();
                    downloads::sync_hook_config(&self.settings);
                    self.apply_download_folder();
                }
            }
            UiHit::Toggle(Field::DownloadAskPath) => {
                s.download_ask_path = !s.download_ask_path;
                downloads::sync_hook_config(&self.settings);
            }
            UiHit::Choice(Field::DownloadDisplayScope, i) => {
                s.download_display_scope =
                    HistoryDisplayScope::ALL[i.min(HistoryDisplayScope::ALL.len() - 1)];
            }
            UiHit::Step(Field::DownloadDisplayLimit, d) => {
                s.download_display_limit =
                    step_display_limit(s.download_display_limit, d, DOWNLOAD_DISPLAY_LIMIT_STEPS);
            }
            UiHit::Button(Field::ManageDownloads) => {
                self.switch_overlay(OverlayKind::Downloads);
                return;
            }
            UiHit::Step(Field::VaultLock, d) => {
                s.vault_lock_minutes = (s.vault_lock_minutes as i32 + d * 5).clamp(0, VAULT_LOCK_MAX as i32) as u32;
                self.check_password_timers();
            }
            UiHit::Step(Field::ClipboardClear, d) => {
                let next = (s.clipboard_clear_secs as i32 + d * 15).clamp(0, CLIPBOARD_CLEAR_MAX as i32) as u32;
                s.clipboard_clear_secs = next;
                self.passwords.reschedule_clipboard_clear(next);
                self.check_password_timers();
            }
            UiHit::Choice(Field::TrackingPrevention, i) => {
                s.tracking_prevention = TrackingPrevention::ALL[i.min(TrackingPrevention::ALL.len() - 1)];
                self.apply_tracking_prevention();
                if self.incognito {
                    self.sync_all_home_tabs();
                }
            }
            UiHit::Button(Field::OpenIncognito) => {
                self.ui.close();
                self.open_incognito_window(None);
                return;
            }
            UiHit::Toggle(Field::IncognitoStrictTracking) => {
                s.incognito_strict_tracking = !s.incognito_strict_tracking;
                if self.incognito {
                    self.apply_tracking_prevention();
                    self.sync_all_home_tabs();
                }
            }
            UiHit::Toggle(Field::ClearCookiesOnExit) => {
                s.clear_cookies_on_exit = !s.clear_cookies_on_exit;
            }
            UiHit::Button(Field::ManageCookies) => {
                self.switch_overlay(OverlayKind::Cookies);
                return;
            }
            UiHit::Button(Field::SitePermissions) => {
                self.open_site_permissions_view();
                return;
            }
            UiHit::Toggle(Field::SaveHistory) => {
                s.save_history = !s.save_history;
            }
            UiHit::Toggle(Field::ClearHistoryOnExit) => {
                s.clear_history_on_exit = !s.clear_history_on_exit;
            }
            UiHit::Choice(Field::HistoryDisplayScope, i) => {
                s.history_display_scope =
                    HistoryDisplayScope::ALL[i.min(HistoryDisplayScope::ALL.len() - 1)];
            }
            UiHit::Step(Field::HistoryDisplayLimit, d) => {
                s.history_display_limit =
                    step_display_limit(s.history_display_limit, d, HISTORY_DISPLAY_LIMIT_STEPS);
            }
            UiHit::Button(Field::ManageHistory) => {
                self.switch_overlay(OverlayKind::History);
                return;
            }
            UiHit::Toggle(Field::OfferSavePasswords) => {
                s.offer_save_passwords = !s.offer_save_passwords;
                if !s.offer_save_passwords {
                    self.passwords.pending_save = None;
                    self.sync_password_indicators();
                }
            }
            UiHit::Button(Field::ManagePasswords) => {
                self.open_or_toggle_overlay(OverlayKind::Passwords, true);
                return;
            }
            UiHit::Button(Field::CheckUpdates) => {
                self.start_update_check(CheckOrigin::Manual);
                return;
            }
            UiHit::UpdateInstall => {
                self.start_update_download();
                return;
            }
            UiHit::UpdateCancel => {
                self.cancel_update_download();
                return;
            }
            UiHit::Toggle(Field::CheckUpdatesOnStartup) => {
                s.check_updates_on_startup = !s.check_updates_on_startup;
            }
            UiHit::Toggle(Field::UpdatePopup) => {
                s.update_popup = !s.update_popup;
            }
            UiHit::Choice(Field::PageMenuMode, i) => {
                s.page_menu_mode = PageMenuMode::ALL[i.min(PageMenuMode::ALL.len() - 1)];
                self.sync_page_menu_config();
            }
            UiHit::Choice(Field::PageMenuDensity, i) => {
                s.page_menu_style.density =
                    ContextMenuDensity::ALL[i.min(ContextMenuDensity::ALL.len() - 1)];
            }
            UiHit::Toggle(Field::PageMenuIcons) => {
                s.page_menu_style.show_icons = !s.page_menu_style.show_icons;
            }
            UiHit::Toggle(Field::PageMenuShortcuts) => {
                s.page_menu_style.show_shortcuts = !s.page_menu_style.show_shortcuts;
            }
            UiHit::Toggle(Field::PageMenuDividers) => {
                s.page_menu_style.show_dividers = !s.page_menu_style.show_dividers;
            }
            UiHit::Toggle(Field::TabMenuEnabled) => {
                s.tab_menu_enabled = !s.tab_menu_enabled;
            }
            UiHit::Choice(Field::TabMenuDensity, i) => {
                s.tab_menu_style.density =
                    ContextMenuDensity::ALL[i.min(ContextMenuDensity::ALL.len() - 1)];
            }
            UiHit::Toggle(Field::TabMenuIcons) => {
                s.tab_menu_style.show_icons = !s.tab_menu_style.show_icons;
            }
            UiHit::Toggle(Field::TabMenuShortcuts) => {
                s.tab_menu_style.show_shortcuts = !s.tab_menu_style.show_shortcuts;
            }
            UiHit::Toggle(Field::TabMenuDividers) => {
                s.tab_menu_style.show_dividers = !s.tab_menu_style.show_dividers;
            }
            UiHit::ContextMenuExpand(scope) => {
                self.ui.toggle_context_menu_editor(scope);
                return;
            }
            UiHit::ContextMenuItemToggle(scope, idx) => match scope {
                ContextMenuScope::Page => {
                    let Some(item) = PageMenuItem::from_index(idx) else { return };
                    s.toggle_page_menu_item(item);
                    self.sync_page_menu_config();
                }
                ContextMenuScope::Tab => {
                    let Some(item) = TabMenuItem::from_index(idx) else { return };
                    s.toggle_tab_menu_item(item);
                }
            },
            UiHit::ContextMenuItemMove(scope, idx, dir) => match scope {
                ContextMenuScope::Page => {
                    let Some(item) = PageMenuItem::from_index(idx) else { return };
                    if !s.move_page_menu_item(item, dir) {
                        return;
                    }
                    self.sync_page_menu_config();
                }
                ContextMenuScope::Tab => {
                    let Some(item) = TabMenuItem::from_index(idx) else { return };
                    if !s.move_tab_menu_item(item, dir) {
                        return;
                    }
                }
            },
            UiHit::ContextMenuEnableAll(scope) => match scope {
                ContextMenuScope::Page => {
                    if !s.enable_all_page_menu_items() {
                        return;
                    }
                    self.sync_page_menu_config();
                }
                ContextMenuScope::Tab => {
                    if !s.enable_all_tab_menu_items() {
                        return;
                    }
                }
            },
            UiHit::ContextMenuClear(scope) => match scope {
                ContextMenuScope::Page => {
                    if !s.clear_page_menu_items() {
                        return;
                    }
                    self.sync_page_menu_config();
                }
                ContextMenuScope::Tab => {
                    if !s.clear_tab_menu_items() {
                        return;
                    }
                }
            },
            UiHit::ContextMenuReset(scope) => match scope {
                ContextMenuScope::Page => {
                    if !s.reset_page_menu_items() {
                        return;
                    }
                    self.sync_page_menu_config();
                }
                ContextMenuScope::Tab => {
                    if !s.reset_tab_menu_items() {
                        return;
                    }
                }
            },
            UiHit::HotkeySlot(action, slot) => {
                let same = self.ui.recording().is_some_and(|e| e.action == action && e.slot == slot);
                if same {
                    self.ui.cancel_recording();
                } else {
                    let mods = (primary_mod_for_recording(self.mods), self.mods.shift_key(), self.mods.alt_key());
                    self.ui.start_recording(action, slot, mods);
                }
                return;
            }
            UiHit::HotkeyAdd(action) => {
                let mods = (primary_mod_for_recording(self.mods), self.mods.shift_key(), self.mods.alt_key());
                self.ui.start_recording(action, None, mods);
                return;
            }
            UiHit::HotkeyClear(action, slot) => {
                self.ui.cancel_recording();
                if s.hotkeys.remove(action, slot) {
                    hotkeys::set_active(&s.hotkeys);
                    self.sync_hotkeys_to_tabs();
                    self.ui.clear_notice();
                } else {
                    return;
                }
            }
            UiHit::HotkeyCancel => {
                self.ui.cancel_recording();
                return;
            }
            UiHit::HotkeyReset(action) => {
                let lang = s.lang;
                self.ui.cancel_recording();
                self.ui.set_confirm_reset_all(false);
                if s.hotkeys.is_default(action) {
                    return;
                }
                let affected = s.hotkeys.reset_action(action);
                hotkeys::set_active(&s.hotkeys);
                self.sync_hotkeys_to_tabs();
                if affected.is_empty() {
                    self.ui.clear_notice();
                } else {
                    let names = affected.iter().map(|a| a.title(lang)).collect::<Vec<_>>().join(", ");
                    let msg = match lang {
                        Lang::Ru => format!("Конфликтующее сочетание снято с «{names}»"),
                        Lang::En => format!("Conflicting shortcut removed from \"{names}\""),
                    };
                    self.ui.set_notice(msg, false);
                }
            }
            UiHit::HotkeyResetAll => {
                let lang = s.lang;
                self.ui.cancel_recording();
                if s.hotkeys.is_all_default() {
                    self.ui.set_confirm_reset_all(false);
                    return;
                }
                if !self.ui.confirm_reset_all() {
                    self.ui.set_confirm_reset_all(true);
                    return;
                }
                self.ui.set_confirm_reset_all(false);
                s.hotkeys.reset_all();
                hotkeys::set_active(&s.hotkeys);
                self.sync_hotkeys_to_tabs();
                self.ui.set_notice(
                    lang.pick("Горячие клавиши сброшены к умолчанию", "Shortcuts reset to defaults"),
                    false,
                );
            }
            UiHit::CloseNotice => {
                if self.ui.is_recording_hotkey() {
                    self.ui.cancel_recording();
                } else {
                    self.ui.clear_notice();
                }
                return;
            }
            _ => return,
        }
        self.save_and_sync_settings();
    }

    fn handle_hotkey_recording(&mut self, code: KeyCode, ctrl: bool, shift: bool, alt: bool) {
        let Some(edit) = self.ui.recording() else { return };
        if hotkeys::is_modifier(code) {
            self.ui.set_recording_mods(ctrl, shift, alt);
            return;
        }
        if code == KeyCode::Escape {
            self.ui.cancel_recording();
            return;
        }
        if !ctrl && !shift && !alt && matches!(code, KeyCode::Backspace | KeyCode::Delete) {
            if let Some(vk) = hotkeys::vk_for_code(code) {
                hotkeys::hold_vk(vk);
            }
            if let Some(slot) = edit.slot
                && self.settings.hotkeys.remove(edit.action, slot)
            {
                hotkeys::set_active(&self.settings.hotkeys);
                self.sync_hotkeys_to_tabs();
                self.save_and_sync_settings();
                self.ui.clear_notice();
            }
            self.ui.cancel_recording();
            return;
        }
        let lang = self.settings.lang;
        match KeyCombo::from_input(code, ctrl, shift, alt) {
            Ok(combo) => {
                hotkeys::hold_vk(combo.vk());
                let outcome = self.settings.hotkeys.assign(edit.action, edit.slot, combo);
                self.ui.cancel_recording();
                if outcome.changed {
                    hotkeys::set_active(&self.settings.hotkeys);
                    self.sync_hotkeys_to_tabs();
                    self.save_and_sync_settings();
                }
                if let Some(prev) = outcome.stolen_from {
                    let msg = match lang {
                        Lang::Ru => format!("{} перенесено с «{}»", combo.format(), prev.title(lang)),
                        Lang::En => format!("{} moved from \"{}\"", combo.format(), prev.title(lang)),
                    };
                    self.ui.set_notice(msg, false);
                } else {
                    self.ui.clear_notice();
                }
            }
            Err(err) => {
                self.ui.set_notice(err.message(lang), true);
            }
        }
    }

    /// Ползунок в положении `v` (0..1). Возвращает true, если значение изменилось.
    /// Сохраняется отдельно — когда отпустили мышь или после шага стрелками.
    fn set_drag_target(&mut self, target: DragTarget, v: f32) -> bool {
        let v = v.clamp(0.0, 1.0);
        match target {
            DragTarget::Slider(Field::BackdropBlur) => {
                let next = (v * 100.0).round() as u32;
                let changed = self.settings.backdrop_blur != next;
                self.settings.backdrop_blur = next;
                changed
            }
            DragTarget::Slider(Field::SettingsHeightStretch) => {
                // Шаг 5% при перетаскивании ползунка — удобно попадать в ровные значения (+20%, +25%, +60%, +100%, +170%);
                // точные единичные проценты вводятся вручную в поле справа.
                let steps = SETTINGS_HEIGHT_STRETCH_MAX / 5;
                let next = ((v * steps as f32).round() as u32 * 5).min(SETTINGS_HEIGHT_STRETCH_MAX);
                let changed = self.settings.settings_height_stretch != next;
                self.settings.settings_height_stretch = next;
                changed
            }
            DragTarget::ColorChannel(Field::TabTraceColor, ch) => {
                let next = self.ui.set_color_channel(self.settings.tab_trace_color, ch, v);
                let changed = self.settings.tab_trace_color != next;
                self.settings.tab_trace_color = next;
                if changed {
                    self.sync_tab_trace_config();
                }
                true
            }
            DragTarget::Slider(Field::HomeTileGap) => {
                let span = HOME_TILE_GAP_MAX - HOME_TILE_GAP_MIN;
                let steps = span / 2;
                let next = (HOME_TILE_GAP_MIN + (v * steps as f32).round() as u32 * 2)
                    .clamp(HOME_TILE_GAP_MIN, HOME_TILE_GAP_MAX);
                let changed = self.settings.home_tile_gap != next;
                self.settings.home_tile_gap = next;
                if changed {
                    self.sync_all_home_tabs();
                }
                changed
            }
            DragTarget::Slider(Field::HomeTileRadius) => {
                let span = HOME_TILE_RADIUS_MAX - HOME_TILE_RADIUS_MIN;
                let steps = span / 2;
                let next = (HOME_TILE_RADIUS_MIN + (v * steps as f32).round() as u32 * 2)
                    .clamp(HOME_TILE_RADIUS_MIN, HOME_TILE_RADIUS_MAX);
                let changed = self.settings.home_tile_radius != next;
                self.settings.home_tile_radius = next;
                if changed {
                    self.sync_all_home_tabs();
                }
                changed
            }
            DragTarget::Slider(Field::HomePinBlur) => {
                let next = (v * HOME_PIN_BLUR_MAX as f32).round() as u32;
                let changed = self.settings.home_pin_blur != next;
                self.settings.home_pin_blur = next;
                if changed {
                    self.sync_all_home_tabs();
                }
                changed
            }
            DragTarget::Slider(Field::PageMenuRadius) => {
                let span = CONTEXT_MENU_RADIUS_MAX - CONTEXT_MENU_RADIUS_MIN;
                let next = (CONTEXT_MENU_RADIUS_MIN + (v * span as f32).round() as u32)
                    .clamp(CONTEXT_MENU_RADIUS_MIN, CONTEXT_MENU_RADIUS_MAX);
                let changed = self.settings.page_menu_style.corner_radius != next;
                self.settings.page_menu_style.corner_radius = next;
                changed
            }
            DragTarget::Slider(Field::TabMenuRadius) => {
                let span = CONTEXT_MENU_RADIUS_MAX - CONTEXT_MENU_RADIUS_MIN;
                let next = (CONTEXT_MENU_RADIUS_MIN + (v * span as f32).round() as u32)
                    .clamp(CONTEXT_MENU_RADIUS_MIN, CONTEXT_MENU_RADIUS_MAX);
                let changed = self.settings.tab_menu_style.corner_radius != next;
                self.settings.tab_menu_style.corner_radius = next;
                changed
            }
            _ => false,
        }
    }

    fn drag_slider(&mut self) {
        if let Some(target) = self.ui.dragging
            && let Some(v) = self.ui.track_value(target, self.cursor.0)
            && self.set_drag_target(target, v)
        {
            self.window.request_redraw();
        }
    }

    fn commit_number_edit(&mut self) {
        if let Some((Field::SettingsHeightStretch, val)) = self.ui.commit_number_edit(SETTINGS_HEIGHT_STRETCH_MAX) {
            if let Some(v) = val {
                self.settings.settings_height_stretch = v;
            }
            self.save_and_sync_settings();
        }
    }

    fn handle_number_input_key(&mut self, code: KeyCode, ev: &KeyEvent, ctrl: bool, shift: bool, alt: bool) {
        let Some(field) = self.ui.editing_number_field() else { return };
        match code {
            KeyCode::Escape => {
                if let Some((Field::SettingsHeightStretch, orig)) = self.ui.cancel_number_edit() {
                    self.settings.settings_height_stretch = orig;
                }
            }
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Tab => {
                self.commit_number_edit();
            }
            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                if field == Field::SettingsHeightStretch {
                    let step = if shift { 10 } else { 1 };
                    let delta = if code == KeyCode::ArrowUp { step } else { -step };
                    let next = (self.settings.settings_height_stretch as i32 + delta)
                        .clamp(0, SETTINGS_HEIGHT_STRETCH_MAX as i32) as u32;
                    self.settings.settings_height_stretch = next;
                    self.ui.number_set_value(next);
                }
            }
            KeyCode::Backspace | KeyCode::Delete => {
                if let Some(val) = self.ui.number_backspace(ctrl)
                    && field == Field::SettingsHeightStretch
                {
                    self.settings.settings_height_stretch = val.min(SETTINGS_HEIGHT_STRETCH_MAX);
                }
            }
            KeyCode::KeyA if ctrl && !alt => self.ui.number_select_all(),
            KeyCode::KeyC if ctrl && !alt => {
                if let Some(text) = self.ui.number_text().map(str::to_string)
                    && let Some(cb) = self.clipboard()
                {
                    let _ = cb.set_text(text);
                }
            }
            KeyCode::KeyV if ctrl && !alt => {
                if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok())
                    && let Some(val) = self.ui.number_insert_digits(&text, SETTINGS_HEIGHT_STRETCH_MAX)
                    && field == Field::SettingsHeightStretch
                {
                    self.settings.settings_height_stretch = val;
                }
            }
            _ => {
                if (!ctrl || alt)
                    && let Some(text) = &ev.text
                    && let Some(val) = self.ui.number_insert_digits(text, SETTINGS_HEIGHT_STRETCH_MAX)
                    && field == Field::SettingsHeightStretch
                {
                    self.settings.settings_height_stretch = val;
                }
            }
        }
    }

    /// Клавиатура в открытых параметрах: печать идёт в поиск (или в активное числовое поле)
    fn settings_key(&mut self, code: KeyCode, ev: &KeyEvent, ctrl: bool, shift: bool, alt: bool) {
        if self.ui.is_editing_number() {
            self.handle_number_input_key(code, ev, ctrl, shift, alt);
            return;
        }
        let searching = !self.ui.query().is_empty();
        match code {
            KeyCode::Escape if searching => self.ui.set_query(""),
            KeyCode::Escape if self.ui.confirm_reset_all() => self.ui.set_confirm_reset_all(false),
            KeyCode::Escape => self.ui.close(),
            KeyCode::ArrowUp if !searching => self.ui.select_section(self.ui.section().saturating_sub(1)),
            KeyCode::ArrowDown if !searching => self.ui.select_section(self.ui.section() + 1),
            KeyCode::ArrowUp | KeyCode::ArrowDown => {}
            // Стрелки влево/вправо двигают ползунок под курсором
            KeyCode::ArrowLeft | KeyCode::ArrowRight => {
                let dir = if code == KeyCode::ArrowLeft { -1.0 } else { 1.0 };
                match self.ui.hover() {
                    UiHit::Slider(Field::BackdropBlur) => {
                        let cur = self.settings.backdrop_blur as i32;
                        let step = if dir < 0.0 { -5 } else { 5 };
                        if self.set_drag_target(
                            DragTarget::Slider(Field::BackdropBlur),
                            (cur + step).clamp(0, 100) as f32 / 100.0,
                        ) {
                            self.save_and_sync_settings();
                        }
                    }
                    UiHit::Slider(Field::SettingsHeightStretch) => {
                        let cur = self.settings.settings_height_stretch as i32;
                        let step = if dir < 0.0 { -5 } else { 5 };
                        let next = (cur + step).clamp(0, SETTINGS_HEIGHT_STRETCH_MAX as i32) as u32;
                        if self.settings.settings_height_stretch != next {
                            self.settings.settings_height_stretch = next;
                            self.save_and_sync_settings();
                        }
                    }
                    UiHit::ColorSlider(Field::TabTraceColor, ch) => {
                        let cur = self.ui.color_channel_value(self.settings.tab_trace_color, ch);
                        let step = if ch == 0 { 10.0 / 360.0 } else { 0.05 };
                        let next = if ch == 0 {
                            (cur + dir * step).rem_euclid(1.0)
                        } else {
                            (cur + dir * step).clamp(0.0, 1.0)
                        };
                        if self.set_drag_target(DragTarget::ColorChannel(Field::TabTraceColor, ch), next) {
                            self.save_and_sync_settings();
                        }
                    }
                    UiHit::Slider(Field::HomeTileGap) => {
                        let step = if dir < 0.0 { -2 } else { 2 };
                        let next = (self.settings.home_tile_gap as i32 + step)
                            .clamp(HOME_TILE_GAP_MIN as i32, HOME_TILE_GAP_MAX as i32) as u32;
                        if self.settings.home_tile_gap != next {
                            self.settings.home_tile_gap = next;
                            self.sync_all_home_tabs();
                            self.save_and_sync_settings();
                        }
                    }
                    UiHit::Slider(Field::HomeTileRadius) => {
                        let step = if dir < 0.0 { -2 } else { 2 };
                        let next = (self.settings.home_tile_radius as i32 + step)
                            .clamp(HOME_TILE_RADIUS_MIN as i32, HOME_TILE_RADIUS_MAX as i32) as u32;
                        if self.settings.home_tile_radius != next {
                            self.settings.home_tile_radius = next;
                            self.sync_all_home_tabs();
                            self.save_and_sync_settings();
                        }
                    }
                    UiHit::Slider(Field::HomePinBlur) => {
                        let step = if dir < 0.0 { -5 } else { 5 };
                        let next = (self.settings.home_pin_blur as i32 + step)
                            .clamp(0, HOME_PIN_BLUR_MAX as i32) as u32;
                        if self.settings.home_pin_blur != next {
                            self.settings.home_pin_blur = next;
                            self.sync_all_home_tabs();
                            self.save_and_sync_settings();
                        }
                    }
                    UiHit::Slider(Field::PageMenuRadius) => {
                        let step = if dir < 0.0 { -1 } else { 1 };
                        let next = (self.settings.page_menu_style.corner_radius as i32 + step)
                            .clamp(CONTEXT_MENU_RADIUS_MIN as i32, CONTEXT_MENU_RADIUS_MAX as i32) as u32;
                        if self.settings.page_menu_style.corner_radius != next {
                            self.settings.page_menu_style.corner_radius = next;
                            self.save_and_sync_settings();
                        }
                    }
                    UiHit::Slider(Field::TabMenuRadius) => {
                        let step = if dir < 0.0 { -1 } else { 1 };
                        let next = (self.settings.tab_menu_style.corner_radius as i32 + step)
                            .clamp(CONTEXT_MENU_RADIUS_MIN as i32, CONTEXT_MENU_RADIUS_MAX as i32) as u32;
                        if self.settings.tab_menu_style.corner_radius != next {
                            self.settings.tab_menu_style.corner_radius = next;
                            self.save_and_sync_settings();
                        }
                    }
                    _ => {}
                }
            }
            KeyCode::Backspace => self.ui.backspace(ctrl),
            KeyCode::KeyV if ctrl && !alt => {
                if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
                    self.ui.type_text(&text.replace(['\r', '\n'], " "));
                }
            }
            _ => {
                // AltGr = Ctrl+Alt — тоже печатает символы
                if !ctrl || alt {
                    if let Some(text) = &ev.text {
                        self.ui.type_text(text);
                    }
                }
            }
        }
    }

    /// Клавиатура в открытом окне расширений: печать идёт в поиск
    fn extensions_key(&mut self, code: KeyCode, ev: &KeyEvent, ctrl: bool, alt: bool) {
        let searching = !self.ext_ui.query().is_empty();
        match code {
            KeyCode::Escape if searching => self.ext_ui.set_query(""),
            KeyCode::Escape if self.ext_ui.confirm_remove.is_some() => self.ext_ui.confirm_remove = None,
            KeyCode::Escape => self.ext_ui.close(),
            KeyCode::ArrowUp if !searching => self.ext_ui.select_section(self.ext_ui.section().saturating_sub(1)),
            KeyCode::ArrowDown if !searching => self.ext_ui.select_section(self.ext_ui.section() + 1),
            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                let d = if code == KeyCode::ArrowUp { -1.0 } else { 1.0 };
                self.ext_ui.scroll_by(d * panel::WHEEL_STEP);
            }
            KeyCode::Backspace => self.ext_ui.backspace(ctrl),
            KeyCode::KeyV if ctrl && !alt => {
                if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
                    self.ext_ui.type_text(&text.replace(['\r', '\n'], " "));
                }
            }
            _ => {
                if (!ctrl || alt)
                    && let Some(text) = &ev.text
                {
                    self.ext_ui.type_text(text);
                }
            }
        }
    }

    // ─────────── История посещений ───────────

    fn open_history_url(&mut self, url: &str, background: bool) {
        if background {
            let _ = self.create_tab(Some(url), None);
            self.history.set_notice(
                self.settings.lang.pick("Открыто в новой вкладке", "Opened in a new tab"),
                false,
            );
            return;
        }
        let active_is_home = self.browser.active_tab().is_some_and(|t| browser::is_home(&t.url));
        if active_is_home {
            let active_id = self.browser.active;
            if let Some(t) = self.browser.tab_mut(active_id) {
                t.url = url.to_string();
                t.url_draft = None;
                t.load.begin_request(Instant::now());
                t.cert_error = None;
                t.reveal.wait_load = false;
                let _ = t.webview.load_url(url);
            }
            self.sync_tab_mute(active_id);
            self.sync_password_indicators();
            self.sync_site_info_indicator();
        } else {
            self.new_tab(Some(url));
        }
        if self.overlay == Some(OverlayKind::History) && self.history_ui.is_open() {
            self.history_ui.close();
        }
    }

    fn sync_tab_order_with_history(&mut self) {
        let keep: Vec<u64> = self
            .history
            .closed_tabs
            .iter()
            .filter_map(|c| (c.tab_id != 0).then_some(c.tab_id))
            .collect();
        self.browser.prune_tab_order(&keep);
    }

    fn reopen_closed_tab_entry(&mut self, ct: history::ClosedTab, background: bool) {
        let placement = TabPlacement::Reopen {
            closed_tab_id: ct.tab_id,
            fallback_open_idx: ct.tab_index,
        };
        let Some(id) = self.create_tab_placed(Some(&ct.url), None, placement) else {
            self.sync_tab_order_with_history();
            return;
        };
        if background {
            self.apply_memory_levels();
            self.history.set_notice(
                self.settings.lang.pick("Открыто в новой вкладке", "Opened in a new tab"),
                false,
            );
            self.window.request_redraw();
            return;
        }
        self.activate(id);
        if self.overlay == Some(OverlayKind::History) && self.history_ui.is_open() {
            self.history_ui.close();
        }
    }

    fn reopen_closed_tab(&mut self) {
        let Some(ct) = self.history.pop_closed_tab() else { return };
        self.reopen_closed_tab_entry(ct, false);
    }

    fn run_history_action(&mut self, action: HistoryAction) {
        let lang = self.settings.lang;
        match action {
            HistoryAction::None => {}
            HistoryAction::ClearNotice => self.history.clear_notice(),
            HistoryAction::SetError(msg) => self.history.set_notice(msg, true),
            HistoryAction::EnableRecording => {
                self.settings.save_history = true;
                self.save_and_sync_settings();
                self.history.set_notice(
                    lang.pick("Запись истории включена", "History recording enabled"),
                    false,
                );
            }
            HistoryAction::OpenUrl { url, background } => {
                self.open_history_url(&url, background);
            }
            HistoryAction::CopyUrl(url) => {
                if let Some(cb) = self.clipboard()
                    && cb.set_text(url).is_ok()
                {
                    self.history.set_notice(lang.pick("Ссылка скопирована", "Link copied"), false);
                }
            }
            HistoryAction::DeleteEntry(id) => {
                if self.history.delete_entry(id) {
                    self.history.set_notice(lang.pick("Запись удалена", "Entry removed"), false);
                }
            }
            HistoryAction::ReopenClosed { id, background } => {
                if let Some(ct) = self.history.take_closed_tab(id) {
                    self.reopen_closed_tab_entry(ct, background);
                }
            }
            HistoryAction::RemoveClosed(id) => {
                let _ = self.history.take_closed_tab(id);
                self.sync_tab_order_with_history();
            }
            HistoryAction::ClearClosed => {
                if self.history.clear_closed_tabs() > 0 {
                    self.sync_tab_order_with_history();
                    self.history.set_notice(
                        lang.pick("Список закрытых вкладок очищен", "Closed tabs list cleared"),
                        false,
                    );
                }
            }
            HistoryAction::DeleteDomain(dom) => {
                let removed = self.history.delete_domain(&dom);
                let disp = if dom == "file" {
                    lang.pick("Локальные файлы", "Local files").to_string()
                } else {
                    dom
                };
                let msg = match lang {
                    Lang::Ru => format!("Удалено записей для {disp}: {removed}"),
                    Lang::En => format!("Removed {removed} entries for {disp}"),
                };
                self.history.set_notice(msg, false);
            }
            HistoryAction::AddExclusion { domain, purge_existing } => {
                match self.history.add_exclusion(&domain, purge_existing) {
                    Ok((dom, added, removed)) => {
                        if purge_existing {
                            self.sync_tab_order_with_history();
                        }
                        let msg = match lang {
                            Lang::Ru if added && removed > 0 => {
                                format!("{dom} добавлен в исключения (удалено записей: {removed})")
                            }
                            Lang::Ru if added => format!("{dom} добавлен в исключения истории"),
                            Lang::Ru if removed > 0 => {
                                format!("{dom} уже в исключениях (удалено записей: {removed})")
                            }
                            Lang::Ru => format!("{dom} уже в списке исключений"),
                            Lang::En if added && removed > 0 => {
                                format!("Added {dom} to exclusions ({removed} visits removed)")
                            }
                            Lang::En if added => format!("Added {dom} to history exclusions"),
                            Lang::En if removed > 0 => {
                                format!("{dom} is already excluded ({removed} visits removed)")
                            }
                            Lang::En => format!("{dom} is already excluded"),
                        };
                        self.history.set_notice(msg, false);
                    }
                    Err(()) => {
                        self.history.set_notice(
                            lang.pick(
                                "Введите корректный домен (например, example.com)",
                                "Enter a valid domain (e.g. example.com)",
                            ),
                            true,
                        );
                    }
                }
            }
            HistoryAction::RemoveExclusion(dom) => {
                if self.history.remove_exclusion(&dom) {
                    let msg = match lang {
                        Lang::Ru => format!("{dom} удалён из исключений"),
                        Lang::En => format!("Removed {dom} from exclusions"),
                    };
                    self.history.set_notice(msg, false);
                }
            }
            HistoryAction::PurgeExclusion(dom) => {
                let removed = self.history.purge_matching_rule(&dom);
                self.sync_tab_order_with_history();
                let msg = match lang {
                    Lang::Ru => format!("Удалено записей для {dom}: {removed}"),
                    Lang::En => format!("Removed {removed} entries for {dom}"),
                };
                self.history.set_notice(msg, false);
            }
            HistoryAction::ClearRange(range) => {
                let removed = self.history.clear_range(range);
                self.sync_tab_order_with_history();
                if let Some(wv) = self.any_webview() {
                    history::clear_webview_history(wv, range);
                }
                let msg = match (range, lang) {
                    (ClearRange::AllTime, Lang::Ru) => "Вся история очищена".to_string(),
                    (ClearRange::AllTime, Lang::En) => "All history cleared".to_string(),
                    (_, Lang::Ru) if removed == 0 => "За выбранный период записей не найдено".to_string(),
                    (_, Lang::En) if removed == 0 => "No entries found for the selected period".to_string(),
                    (_, Lang::Ru) => format!("Удалено записей: {removed}"),
                    (_, Lang::En) => format!("Cleared {removed} entries"),
                };
                self.history.set_notice(msg, false);
            }
            HistoryAction::OpenPrivacySettings => {
                self.open_history_settings();
            }
            HistoryAction::SwitchMenu(kind) => self.switch_overlay(kind),
        }
    }

    fn history_key(&mut self, code: KeyCode, ev: &KeyEvent, ctrl: bool, shift: bool, alt: bool) {
        let nav = self.history_ui.in_section_nav_mode();
        match code {
            KeyCode::Escape => self.history_ui.handle_escape(),
            KeyCode::Tab => self.history_ui.cycle_focus(shift),
            KeyCode::Enter | KeyCode::NumpadEnter => {
                let action = self.history_ui.handle_enter(&self.history, self.settings.lang);
                self.run_history_action(action);
            }
            KeyCode::ArrowUp if nav => {
                self.history_ui.select_section(self.history_ui.section().saturating_sub(1));
            }
            KeyCode::ArrowDown if nav => {
                self.history_ui.select_section(self.history_ui.section() + 1);
            }
            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                let d = if code == KeyCode::ArrowUp { -1.0 } else { 1.0 };
                self.history_ui.scroll_by(d * panel::WHEEL_STEP);
            }
            KeyCode::PageUp => self.history_ui.scroll_by(-320.0),
            KeyCode::PageDown => self.history_ui.scroll_by(320.0),
            KeyCode::Backspace => self.history_ui.backspace(ctrl),
            KeyCode::KeyV if ctrl && !alt => {
                if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
                    let clean = if self.history_ui.focus == history_ui::HistoryInputTarget::ExcludeDomain {
                        text.replace(['\r', '\n'], "").trim().to_string()
                    } else {
                        text.replace(['\r', '\n'], " ")
                    };
                    self.history_ui.type_text(&clean);
                }
            }
            _ => {
                if (!ctrl || alt)
                    && let Some(text) = &ev.text
                {
                    self.history_ui.type_text(text);
                }
            }
        }
    }

    // ─────────── Менеджер загрузок ───────────

    fn apply_download_folder(&self) {
        if let Some(wv) = self.any_webview() {
            downloads::apply_default_download_folder(wv, &self.settings.download_dir);
        }
    }

    fn sync_downloads_indicator(&mut self) {
        let sum = self.downloads.summary();
        self.browser
            .set_downloads_indicator(&mut self.fonts, &sum, self.settings.lang);
        if sum.active_count > 0 && self.taskbar.is_none() {
            self.taskbar = TaskbarProgress::new();
        }
        #[cfg(target_os = "windows")]
        if let (Some(tb), Some(hwnd)) = (&mut self.taskbar, hwnd_of(&self.window)) {
            tb.update(hwnd, &sum);
        }
        #[cfg(target_os = "macos")]
        if let Some(tb) = &mut self.taskbar {
            tb.update_dock(&sum);
        }
    }

    fn pick_download_folder(&mut self) {
        if self.downloads.picking_dir {
            return;
        }
        self.downloads.picking_dir = true;
        let initial = downloads::effective_downloads_dir(&self.settings.download_dir);
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        downloads::pick_download_folder_async(initial, lang, move |picked| {
            let _ = proxy.send_event(UserEvent::Download(DownloadEvent::DownloadDirPicked(picked)));
        });
    }

    fn start_url_download(&mut self, url: String, source_url: String) {
        let base_dir = downloads::effective_downloads_dir(&self.settings.download_dir);
        let _ = std::fs::create_dir_all(&base_dir);
        let suggested = downloads::filename_from_url(&url);
        if self.settings.download_ask_path {
            let proxy = self.proxy.clone();
            let lang = self.settings.lang;
            downloads::pick_save_path_async(base_dir, suggested, lang, move |picked| {
                let _ = proxy.send_event(UserEvent::Download(DownloadEvent::DirectSavePicked {
                    url,
                    picked,
                }));
            });
            return;
        }
        let target = downloads::unique_download_path(&base_dir, &suggested);
        let proxy = self.proxy.clone();
        self.downloads.start_direct_download(
            url,
            target,
            source_url,
            self.settings.lang,
            move |ev| {
                let _ = proxy.send_event(UserEvent::Download(ev));
            },
        );
        self.sync_downloads_indicator();
    }

    fn handle_download_event(&mut self, ev: DownloadEvent) {
        let overlay_open = self.overlay == Some(OverlayKind::Downloads) && self.downloads_ui.is_open();
        let lang = self.settings.lang;
        match ev {
            DownloadEvent::WebViewStarted {
                op_id,
                tab_id,
                url,
                file_path,
                mime_type,
                total_bytes,
            } => {
                let source_url = self
                    .browser
                    .tab(tab_id)
                    .map(|t| t.url.clone())
                    .filter(|u| !browser::is_home(u))
                    .unwrap_or_default();
                self.downloads
                    .on_webview_started(op_id, url, source_url, file_path, mime_type, total_bytes);
                self.sync_downloads_indicator();
            }
            DownloadEvent::WebViewProgress { op_id, received, total } => {
                self.downloads.on_webview_progress(op_id, received, total);
                self.sync_downloads_indicator();
            }
            DownloadEvent::WebViewState {
                op_id,
                state,
                can_resume,
                received,
                total,
                file_path,
            } => {
                self.downloads.on_webview_state(
                    op_id,
                    state,
                    can_resume,
                    received,
                    total,
                    file_path,
                    overlay_open,
                );
                self.sync_downloads_indicator();
            }
            DownloadEvent::AskSaveDone { req_id, picked } => {
                let proxy = self.proxy.clone();
                downloads::complete_ask_save(req_id, picked, move |ev| {
                    let _ = proxy.send_event(UserEvent::Download(ev));
                });
            }
            DownloadEvent::DirectProgress {
                id,
                received,
                total,
                file_path,
                mime_type,
            } => {
                self.downloads
                    .on_direct_progress(id, received, total, file_path, mime_type);
                self.sync_downloads_indicator();
            }
            DownloadEvent::DirectPaused {
                id,
                received,
                total,
                can_resume,
            } => {
                self.downloads.on_direct_paused(id, received, total, can_resume);
                self.sync_downloads_indicator();
            }
            DownloadEvent::DirectFinished { id, result } => {
                self.downloads.on_direct_finished(id, result, overlay_open);
                self.sync_downloads_indicator();
            }
            DownloadEvent::DownloadDirPicked(picked) => {
                self.downloads.picking_dir = false;
                if let Some(dir) = picked {
                    self.settings.download_dir = dir.to_string_lossy().into_owned();
                    self.save_and_sync_settings();
                    downloads::sync_hook_config(&self.settings);
                    self.apply_download_folder();
                }
            }
            DownloadEvent::DirectSavePicked { url, picked } => {
                if let Some(path) = picked {
                    let proxy = self.proxy.clone();
                    self.downloads.start_direct_download(
                        url,
                        path,
                        String::new(),
                        lang,
                        move |ev| {
                            let _ = proxy.send_event(UserEvent::Download(ev));
                        },
                    );
                    self.sync_downloads_indicator();
                }
            }
            DownloadEvent::Sha256Done { id, result } => {
                if let Some(e) = self.downloads.find_mut(id) {
                    e.sha256 = Some(match result {
                        Ok(hex) => downloads::Sha256State::Ready(hex),
                        Err(err) => downloads::Sha256State::Error(err),
                    });
                }
            }
        }
        self.window.request_redraw();
    }

    fn run_downloads_action(&mut self, action: DownloadsAction) {
        let lang = self.settings.lang;
        match action {
            DownloadsAction::None => {}
            DownloadsAction::ClearNotice => self.downloads.clear_notice(),
            DownloadsAction::SetError(msg) => self.downloads.set_notice(msg, true),
            DownloadsAction::StartUrlDownload(url) => {
                self.downloads.clear_notice();
                self.start_url_download(url, String::new());
            }
            DownloadsAction::OpenDownloadsDir => {
                let dir = downloads::effective_downloads_dir(&self.settings.download_dir);
                if !downloads::open_folder(&dir) {
                    self.downloads.set_notice(
                        lang.pick("Не удалось открыть папку загрузок", "Failed to open downloads folder"),
                        true,
                    );
                }
            }
            DownloadsAction::ClearFinished => {
                let n = self.downloads.clear_finished();
                if n > 0 {
                    let msg = match lang {
                        Lang::Ru => format!("Очищено записей: {n}"),
                        Lang::En => format!("Cleared {n} entries"),
                    };
                    self.downloads.set_notice(msg, false);
                }
                self.sync_downloads_indicator();
            }
            DownloadsAction::RemoveMissing => {
                let n = self.downloads.remove_missing_files();
                if n > 0 {
                    let msg = match lang {
                        Lang::Ru => format!("Убрано отсутствующих файлов: {n}"),
                        Lang::En => format!("Removed {n} missing files"),
                    };
                    self.downloads.set_notice(msg, false);
                }
            }
            DownloadsAction::PauseAll => {
                self.downloads.pause_all();
                self.sync_downloads_indicator();
            }
            DownloadsAction::ResumeAll => {
                let proxy = self.proxy.clone();
                self.downloads.resume_all(lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Download(ev));
                });
                self.sync_downloads_indicator();
            }
            DownloadsAction::OpenDownloadSettings => {
                self.open_download_settings();
            }
            DownloadsAction::OpenFile(id) => {
                let path = self.downloads.find(id).map(|e| e.file_path.clone());
                if let Some(p) = path {
                    if !downloads::open_file(&p) {
                        self.downloads.refresh_file_existence();
                        self.downloads.set_notice(
                            lang.pick("Файл не найден или не удалось открыть", "File not found or could not be opened"),
                            true,
                        );
                    }
                }
            }
            DownloadsAction::Pause(id) => {
                self.downloads.pause(id);
                self.sync_downloads_indicator();
            }
            DownloadsAction::Resume(id) => {
                let proxy = self.proxy.clone();
                self.downloads.resume(id, lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Download(ev));
                });
                self.sync_downloads_indicator();
            }
            DownloadsAction::Cancel(id) => {
                self.downloads.cancel(id);
                self.sync_downloads_indicator();
            }
            DownloadsAction::Retry(id) => {
                if let Some((url, src)) = self
                    .downloads
                    .find(id)
                    .map(|e| (e.url.clone(), e.source_url.clone()))
                {
                    if let Some(norm_url) = downloads::normalize_download_url(&url) {
                        self.start_url_download(norm_url, src);
                    } else {
                        self.downloads.set_notice(
                            lang.pick(
                                "Эту загрузку нельзя повторить напрямую (ссылка временная)",
                                "This download cannot be retried directly (temporary link)",
                            ),
                            true,
                        );
                    }
                }
            }
            DownloadsAction::ShowInFolder(id) => {
                if let Some(p) = self.downloads.find(id).map(|e| e.file_path.clone())
                    && !downloads::show_in_folder(&p)
                {
                    self.downloads.refresh_file_existence();
                    self.downloads.set_notice(
                        lang.pick("Папка или файл больше не существуют", "Folder or file no longer exists"),
                        true,
                    );
                }
            }
            DownloadsAction::RemoveEntry(id) => {
                self.downloads.remove_entry(id);
                self.sync_downloads_indicator();
            }
            DownloadsAction::CopyText { text, notice } => {
                if let Some(cb) = self.clipboard()
                    && cb.set_text(text).is_ok()
                {
                    self.downloads.set_notice(notice, false);
                }
            }
            DownloadsAction::OpenSourceUrl(url) => {
                if self.overlay == Some(OverlayKind::Downloads) && self.downloads_ui.is_open() {
                    self.downloads_ui.close();
                }
                self.new_tab(Some(&url));
            }
            DownloadsAction::ComputeSha256(id) => {
                if let Some(path) = self.downloads.find(id).map(|e| e.file_path.clone()) {
                    if let Some(e) = self.downloads.find_mut(id) {
                        e.sha256 = Some(downloads::Sha256State::Computing);
                    }
                    let proxy = self.proxy.clone();
                    downloads::spawn_compute_sha256(id, path, lang, move |ev| {
                        let _ = proxy.send_event(UserEvent::Download(ev));
                    });
                }
            }
            DownloadsAction::TrashFile(id) => {
                if let Some(path) = self.downloads.find(id).map(|e| e.file_path.clone()) {
                    if downloads::move_file_to_trash(&path) {
                        if let Some(e) = self.downloads.find_mut(id) {
                            e.file_exists = false;
                            e.sha256 = None;
                        }
                        self.downloads.set_notice(
                            lang.pick("Файл перемещён в Корзину Windows", "File moved to Windows Recycle Bin"),
                            false,
                        );
                    } else {
                        self.downloads.refresh_file_existence();
                        self.downloads.set_notice(
                            lang.pick("Не удалось переместить файл в Корзину", "Failed to move file to Recycle Bin"),
                            true,
                        );
                    }
                }
            }
            DownloadsAction::SwitchMenu(kind) => self.switch_overlay(kind),
        }
    }

    fn downloads_key(&mut self, code: KeyCode, ev: &KeyEvent, ctrl: bool, shift: bool, alt: bool) {
        let nav = self.downloads_ui.in_section_nav_mode();
        match code {
            KeyCode::Escape => self.downloads_ui.handle_escape(),
            KeyCode::Tab => self.downloads_ui.cycle_focus(shift),
            KeyCode::Enter | KeyCode::NumpadEnter => {
                let action = self.downloads_ui.handle_enter(&self.downloads, self.settings.lang);
                self.run_downloads_action(action);
            }
            KeyCode::ArrowUp if nav => {
                self.downloads_ui
                    .select_section(self.downloads_ui.section().saturating_sub(1));
            }
            KeyCode::ArrowDown if nav => {
                self.downloads_ui.select_section(self.downloads_ui.section() + 1);
            }
            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                let d = if code == KeyCode::ArrowUp { -1.0 } else { 1.0 };
                self.downloads_ui.scroll_by(d * panel::WHEEL_STEP);
            }
            KeyCode::PageUp => self.downloads_ui.scroll_by(-320.0),
            KeyCode::PageDown => self.downloads_ui.scroll_by(320.0),
            KeyCode::Backspace => self.downloads_ui.backspace(ctrl),
            KeyCode::KeyV if ctrl && !alt => {
                if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
                    let clean = if self.downloads_ui.focus == downloads_ui::DownloadsInputTarget::AddUrl {
                        text.replace(['\r', '\n'], "").trim().to_string()
                    } else {
                        text.replace(['\r', '\n'], " ")
                    };
                    self.downloads_ui.type_text(&clean);
                }
            }
            _ => {
                if (!ctrl || alt)
                    && let Some(text) = &ev.text
                {
                    self.downloads_ui.type_text(text);
                }
            }
        }
    }

    // ─────────── Менеджер паролей ───────────

    fn active_tab_url(&self) -> String {
        self.browser.active_tab().map(|t| t.url.clone()).unwrap_or_default()
    }

    fn sync_password_indicators(&mut self) {
        let active_id = self.browser.active;
        let active_url = self.active_tab_url();
        self.browser.passwords_unlocked = self.passwords.is_unlocked();
        self.browser.passwords_matched =
            self.passwords.is_unlocked() && !self.passwords.matching_for_url(&active_url).is_empty();

        // Скрываем предложение сохранения, если вкладка закрылась или сменила домен
        if let Some(p) = &self.passwords.pending_save {
            let same_tab = p.tab_id == active_id;
            let same_site = passwords::match_entry_to_page(&p.url, &active_url) != MatchKind::None;
            if !same_tab || !same_site {
                self.browser.set_save_prompt(&mut self.fonts, None);
                return;
            }
            let lang = self.settings.lang;
            let txt = if p.existing_id.is_some() {
                match lang {
                    Lang::Ru => format!("Обновить · {}", p.host),
                    Lang::En => format!("Update · {}", p.host),
                }
            } else {
                match lang {
                    Lang::Ru => format!("Сохранить · {}", p.host),
                    Lang::En => format!("Save · {}", p.host),
                }
            };
            self.browser.set_save_prompt(&mut self.fonts, Some(txt));
        } else {
            self.browser.set_save_prompt(&mut self.fonts, None);
        }
    }

    fn check_password_timers(&mut self) {
        let mut changed = false;
        if self.passwords.check_clipboard_clear() {
            changed = true;
        }
        if self.passwords.check_auto_lock(self.settings.vault_lock_minutes) {
            self.pm_ui.on_lock();
            self.passwords.set_notice(
                self.settings.lang.pick(
                    "Хранилище заблокировано по таймауту",
                    "Vault locked after inactivity",
                ),
                false,
            );
            changed = true;
        }
        if changed {
            self.sync_password_indicators();
            self.window.request_redraw();
        }
    }

    fn handle_pm_capture(&mut self, tab_id: u64, verified_source: &str, body: &str) {
        if self.incognito || !self.settings.offer_save_passwords || !self.passwords.is_unlocked() {
            return;
        }
        // Принимаем захват только от активной вкладки и только если source совпадает с её URL
        let Some(tab) = self.browser.tab(tab_id) else { return };
        if tab.closing || tab.id != self.browser.active {
            return;
        }
        if passwords::match_entry_to_page(verified_source, &tab.url) == MatchKind::None {
            return;
        }
        let Some((username, password)) = passwords::parse_capture_ipc(body) else {
            return;
        };
        if self.passwords.consider_captured_login(tab_id, verified_source, username, password) {
            self.sync_password_indicators();
        }
    }

    fn refresh_win_hello(&self) {
        let proxy = self.proxy.clone();
        win_hello::spawn_check_availability(move |avail| {
            let _ = proxy.send_event(UserEvent::Vault(VaultEvent::WinHelloAvailability(avail)));
        });
    }

    fn start_win_hello_verify(&mut self, purpose: HelloPurpose) {
        if self.passwords.busy {
            return;
        }
        let lang = self.settings.lang;
        self.pending_auto_hello = false;
        self.passwords.busy = true;
        #[cfg(not(target_os = "macos"))]
        {
            self.passwords.busy_label = Some(
                lang.pick("Подтвердите вход ПИН-кодом Windows…", "Verify with your Windows PIN…").into(),
            );
        }
        #[cfg(target_os = "macos")]
        {
            self.passwords.busy_label = Some(
                lang.pick("Подтвердите вход через Touch ID / пароль…", "Verify with Touch ID / password…").into(),
            );
        }
        self.passwords.clear_notice();
        #[cfg(not(target_os = "macos"))]
        let prompt = match purpose {
            HelloPurpose::CreateVault => lang.pick(
                "Подтвердите ПИН-код Windows, чтобы открыть менеджер паролей Violet",
                "Verify your Windows PIN to open Violet Password Manager",
            ),
            HelloPurpose::UnlockVault => lang.pick(
                "Введите ПИН-код Windows, чтобы разблокировать пароли Violet",
                "Enter your Windows PIN to unlock Violet passwords",
            ),
            HelloPurpose::SwitchToWinHello => lang.pick(
                "Подтвердите ПИН-код Windows для защиты хранилища паролей Violet",
                "Verify your Windows PIN to protect Violet password vault",
            ),
        };
        #[cfg(target_os = "macos")]
        let prompt = match purpose {
            HelloPurpose::CreateVault => lang.pick(
                "открыть менеджер паролей Violet",
                "open Violet Password Manager",
            ),
            HelloPurpose::UnlockVault => lang.pick(
                "разблокировать пароли Violet",
                "unlock Violet passwords",
            ),
            HelloPurpose::SwitchToWinHello => lang.pick(
                "защитить хранилище паролей Violet",
                "protect Violet password vault",
            ),
        };
        let proxy = self.proxy.clone();
        #[cfg(target_os = "windows")]
        let parent_win = hwnd_of(&self.window);
        #[cfg(not(target_os = "windows"))]
        let parent_win = None;
        self.pending_hello_prompt =
            win_hello::request_verification_for_window(parent_win, prompt, move |outcome| {
                let _ = proxy.send_event(UserEvent::Vault(VaultEvent::WinHelloVerified(purpose, outcome)));
            });
    }

    fn handle_vault_event(&mut self, ev: VaultEvent) {
        let lang = self.settings.lang;
        match ev {
            VaultEvent::WinHelloAvailability(avail) => {
                self.passwords.win_hello = avail;
                if self.overlay == Some(OverlayKind::Passwords) && self.pm_ui.is_open() {
                    if self.passwords.status == VaultStatus::Locked
                        && self.passwords.vault_auth == VaultAuth::WindowsHello
                    {
                        if avail == HelloAvailability::Unavailable {
                            self.pending_auto_hello = false;
                            self.pm_ui.focus = InputTarget::SetupPass;
                        } else if avail.is_available() && self.pending_auto_hello && !self.passwords.busy {
                            self.start_win_hello_verify(HelloPurpose::UnlockVault);
                        }
                    }
                } else {
                    self.pending_auto_hello = false;
                }
            }
            VaultEvent::WinHelloVerified(purpose, outcome) => {
                self.pending_hello_prompt = None;
                self.window.focus_window();
                match outcome {
                    VerifyOutcome::Verified => match purpose {
                        HelloPurpose::CreateVault => {
                            self.passwords.busy_label =
                                Some(lang.pick("Создание хранилища…", "Creating vault…").into());
                            let proxy = self.proxy.clone();
                            passwords::spawn_create_vault_win_hello(move |ev| {
                                let _ = proxy.send_event(UserEvent::Vault(ev));
                            });
                        }
                        HelloPurpose::UnlockVault => {
                            self.passwords.busy_label =
                                Some(lang.pick("Расшифровка хранилища…", "Decrypting vault…").into());
                            let proxy = self.proxy.clone();
                            passwords::spawn_unlock_vault_win_hello(move |ev| {
                                let _ = proxy.send_event(UserEvent::Vault(ev));
                            });
                        }
                        HelloPurpose::SwitchToWinHello => {
                            if !self.passwords.is_unlocked() {
                                self.passwords.busy = false;
                                self.passwords.busy_label = None;
                                return;
                            }
                            self.passwords.busy_label =
                                Some(lang.pick("Перешифровка хранилища…", "Re-encrypting vault…").into());
                            let entries = self.passwords.entries.clone();
                            let proxy = self.proxy.clone();
                            passwords::spawn_switch_to_win_hello(entries, move |ev| {
                                let _ = proxy.send_event(UserEvent::Vault(ev));
                            });
                        }
                    },
                    VerifyOutcome::Canceled => {
                        self.passwords.busy = false;
                        self.passwords.busy_label = None;
                        self.passwords.clear_notice();
                    }
                    VerifyOutcome::NotConfigured => {
                        self.passwords.busy = false;
                        self.passwords.busy_label = None;
                        self.passwords.win_hello = HelloAvailability::Unavailable;
                        if self.passwords.status == VaultStatus::Locked
                            && self.passwords.vault_auth == VaultAuth::WindowsHello
                        {
                            self.pm_ui.focus = InputTarget::SetupPass;
                        }
                        #[cfg(not(target_os = "macos"))]
                        let msg = lang.pick(
                            "ПИН-код Windows не настроен — задайте мастер-пароль",
                            "Windows PIN is not configured — set a master password",
                        );
                        #[cfg(target_os = "macos")]
                        let msg = lang.pick(
                            "Touch ID / пароль macOS недоступен — задайте мастер-пароль",
                            "Touch ID / macOS password unavailable — set a master password",
                        );
                        self.passwords.set_notice(msg, true);
                    }
                    VerifyOutcome::Busy => {
                        self.passwords.busy = false;
                        self.passwords.busy_label = None;
                        #[cfg(not(target_os = "macos"))]
                        let msg = lang.pick(
                            "Windows Hello сейчас занят — попробуйте ещё раз",
                            "Windows Hello is busy — please try again",
                        );
                        #[cfg(target_os = "macos")]
                        let msg = lang.pick(
                            "Системная проверка занята — попробуйте ещё раз",
                            "System authentication is busy — please try again",
                        );
                        self.passwords.set_notice(msg, true);
                    }
                    VerifyOutcome::RetriesExhausted => {
                        self.passwords.busy = false;
                        self.passwords.busy_label = None;
                        #[cfg(not(target_os = "macos"))]
                        let msg = lang.pick(
                            "Превышено число попыток ввода ПИН-кода Windows",
                            "Too many Windows PIN attempts",
                        );
                        #[cfg(target_os = "macos")]
                        let msg = lang.pick(
                            "Превышено число попыток системной проверки",
                            "Too many authentication attempts",
                        );
                        self.passwords.set_notice(msg, true);
                    }
                    VerifyOutcome::Failed => {
                        self.passwords.busy = false;
                        self.passwords.busy_label = None;
                        #[cfg(not(target_os = "macos"))]
                        let msg = lang.pick(
                            "Не удалось выполнить проверку Windows Hello",
                            "Windows Hello verification failed",
                        );
                        #[cfg(target_os = "macos")]
                        let msg = lang.pick(
                            "Не удалось выполнить проверку macOS",
                            "macOS authentication failed",
                        );
                        self.passwords.set_notice(msg, true);
                    }
                }
            }
            VaultEvent::Created(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((key, salt, params)) => {
                        self.passwords.apply_unlocked(Vec::new(), key, salt, params);
                        self.passwords.set_notice(
                            lang.pick("Хранилище создано и зашифровано", "Vault created and encrypted"),
                            false,
                        );
                        self.pm_ui.focus = InputTarget::Search;
                        self.sync_password_indicators();
                    }
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
            VaultEvent::CreatedWinHello(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((key, salt, wrapped_key)) => {
                        self.passwords.apply_unlocked_win_hello(Vec::new(), key, salt, wrapped_key);
                        #[cfg(not(target_os = "macos"))]
                        let msg = lang.pick(
                            "Хранилище защищено ПИН-кодом Windows",
                            "Vault protected with Windows PIN",
                        );
                        #[cfg(target_os = "macos")]
                        let msg = lang.pick(
                            "Хранилище защищено через Touch ID / пароль macOS",
                            "Vault protected with Touch ID / macOS password",
                        );
                        self.passwords.set_notice(msg, false);
                        self.pm_ui.focus = InputTarget::Search;
                        self.sync_password_indicators();
                    }
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
            VaultEvent::Unlocked(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((entries, key, salt, params)) => {
                        self.passwords.apply_unlocked(entries, key, salt, params);
                        self.passwords.clear_notice();
                        let active_url = self.active_tab_url();
                        if !self.passwords.matching_for_url(&active_url).is_empty() {
                            self.pm_ui.select_section(1);
                        } else {
                            self.pm_ui.select_section(0);
                        }
                        self.sync_password_indicators();
                    }
                    Err(_) => {
                        let delay = self.passwords.record_unlock_failure();
                        let msg = if delay > 0 {
                            match lang {
                                Lang::Ru => format!("Неверный мастер-пароль (пауза {delay} с)"),
                                Lang::En => format!("Incorrect master password (wait {delay}s)"),
                            }
                        } else {
                            lang.pick("Неверный мастер-пароль", "Incorrect master password").into()
                        };
                        self.passwords.set_notice(msg, true);
                        self.pm_ui.focus = InputTarget::UnlockPass;
                    }
                }
            }
            VaultEvent::UnlockedWinHello(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((entries, key, salt, wrapped_key)) => {
                        self.passwords.apply_unlocked_win_hello(entries, key, salt, wrapped_key);
                        self.passwords.clear_notice();
                        let active_url = self.active_tab_url();
                        if !self.passwords.matching_for_url(&active_url).is_empty() {
                            self.pm_ui.select_section(1);
                        } else {
                            self.pm_ui.select_section(0);
                        }
                        self.sync_password_indicators();
                    }
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
            VaultEvent::MasterChanged(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((key, salt, params)) => {
                        self.passwords.apply_master_changed(key, salt, params);
                        self.passwords.set_notice(
                            lang.pick(
                                "Мастер-пароль применён, база перешифрована",
                                "Master password applied and vault re-encrypted",
                            ),
                            false,
                        );
                    }
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
            VaultEvent::SwitchedToWinHello(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((key, salt, wrapped_key)) => {
                        self.passwords.apply_switched_to_win_hello(key, salt, wrapped_key);
                        #[cfg(not(target_os = "macos"))]
                        let msg = lang.pick(
                            "Хранилище переведено на ПИН-код Windows",
                            "Vault switched to Windows PIN protection",
                        );
                        #[cfg(target_os = "macos")]
                        let msg = lang.pick(
                            "Хранилище переведено на Touch ID / пароль macOS",
                            "Vault switched to Touch ID / macOS password",
                        );
                        self.passwords.set_notice(msg, false);
                    }
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
            VaultEvent::RecoveredToPassword(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((entries, key, salt, params)) => {
                        self.passwords.apply_unlocked(entries, key, salt, params);
                        self.passwords.set_notice(
                            lang.pick(
                                "Мастер-пароль задан, хранилище перешифровано",
                                "Master password set and vault re-encrypted",
                            ),
                            false,
                        );
                        let active_url = self.active_tab_url();
                        if !self.passwords.matching_for_url(&active_url).is_empty() {
                            self.pm_ui.select_section(1);
                        } else {
                            self.pm_ui.select_section(0);
                        }
                        self.sync_password_indicators();
                    }
                    Err(e) => {
                        self.passwords.set_notice(e, true);
                        self.refresh_win_hello();
                    }
                }
            }
            VaultEvent::ExportFilePicked(picked) => {
                self.window.focus_window();
                let Some(pw) = self.pending_export_pass.take() else {
                    self.passwords.busy = false;
                    self.passwords.busy_label = None;
                    return;
                };
                let Some(path) = picked else {
                    self.passwords.busy = false;
                    self.passwords.busy_label = None;
                    return;
                };
                self.pm_ui.export_pass.clear();
                self.pm_ui.export_confirm.clear();
                self.passwords.busy = true;
                self.passwords.busy_label = Some(
                    lang.pick("Шифрование файла экспорта (Argon2id)…", "Encrypting export file (Argon2id)…").into(),
                );
                let entries = self.passwords.entries.clone();
                let proxy = self.proxy.clone();
                passwords::spawn_export_encrypted(path, entries, pw, move |ev| {
                    let _ = proxy.send_event(UserEvent::Vault(ev));
                });
            }
            VaultEvent::ImportFilePicked(picked) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                self.window.focus_window();
                let kind = self.pm_ui.pending_import_kind.take();
                let Some(path) = picked else { return };

                // Автоопределение формата: по сигнатуре `VLT1` отличаем зашифрованный `.vpm`/`.vlt` от `.csv`
                let is_encrypted = passwords::is_encrypted_vault_file(&path)
                    || path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("vpm") || e.eq_ignore_ascii_case("vlt"));

                if is_encrypted {
                    self.pm_ui.import_path = Some(path);
                    self.pm_ui.import_pass.clear();
                    self.pm_ui.focus = InputTarget::ImportPass;
                    self.passwords.set_notice(
                        lang.pick(
                            "Файл выбран — введите его пароль и нажмите «Расшифровать и импортировать»",
                            "File selected — enter its password and click \"Decrypt & import\"",
                        ),
                        false,
                    );
                } else if kind == Some(ImportPickKind::Encrypted)
                    && !path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("csv"))
                {
                    self.passwords.set_notice(
                        lang.pick(
                            "Выбранный файл не является зашифрованным хранилищем Violet (.vpm)",
                            "Selected file is not an encrypted Violet vault (.vpm)",
                        ),
                        true,
                    );
                } else {
                    self.passwords.busy = true;
                    self.passwords.busy_label =
                        Some(lang.pick("Импорт паролей из CSV…", "Importing passwords from CSV…").into());
                    let proxy = self.proxy.clone();
                    passwords::spawn_import_csv(path, move |ev| {
                        let _ = proxy.send_event(UserEvent::Vault(ev));
                    });
                }
            }
            VaultEvent::Exported(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((path, count)) => {
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("backup.vpm");
                        let msg = match lang {
                            Lang::Ru => format!("Зашифровано {count} записей в «{name}»"),
                            Lang::En => format!("Encrypted {count} entries into \"{name}\""),
                        };
                        self.passwords.set_notice(msg, false);
                    }
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
            VaultEvent::ImportedEncrypted(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((_path, incoming)) => match self.passwords.merge_imported(incoming) {
                        Ok(rep) => {
                            self.pm_ui.import_path = None;
                            let msg = match lang {
                                Lang::Ru => format!(
                                    "Импорт завершён: добавлено {}, обновлено {}, дублей {}",
                                    rep.added, rep.updated, rep.skipped
                                ),
                                Lang::En => format!(
                                    "Import complete: added {}, updated {}, skipped {}",
                                    rep.added, rep.updated, rep.skipped
                                ),
                            };
                            self.passwords.set_notice(msg, false);
                            self.sync_password_indicators();
                        }
                        Err(e) => self.passwords.set_notice(e, true),
                    },
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
            VaultEvent::ImportedCsv(res) => {
                self.passwords.busy = false;
                self.passwords.busy_label = None;
                match res {
                    Ok((_path, incoming)) => match self.passwords.merge_imported(incoming) {
                        Ok(rep) => {
                            let msg = match lang {
                                Lang::Ru => format!(
                                    "CSV импортирован (+{}, обновл. {}, дубл. {}). Удалите исходный CSV-файл!",
                                    rep.added, rep.updated, rep.skipped
                                ),
                                Lang::En => format!(
                                    "CSV imported (+{}, updated {}, skipped {}). Delete the plaintext CSV file!",
                                    rep.added, rep.updated, rep.skipped
                                ),
                            };
                            self.passwords.set_notice(msg, false);
                            self.sync_password_indicators();
                        }
                        Err(e) => self.passwords.set_notice(e, true),
                    },
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
        }
    }

    fn run_pm_action(&mut self, action: PmAction) {
        let lang = self.settings.lang;
        match action {
            PmAction::None => {}
            PmAction::ClearNotice => self.passwords.clear_notice(),
            PmAction::SetError(msg) => self.passwords.set_notice(msg, true),
            PmAction::CreateVault(pw) => {
                self.passwords.busy = true;
                self.passwords.busy_label = Some(
                    lang.pick("Генерация ключа Argon2id (64 МБ)…", "Deriving Argon2id key (64 MiB)…").into(),
                );
                self.passwords.clear_notice();
                let proxy = self.proxy.clone();
                passwords::spawn_create_vault(pw, move |ev| {
                    let _ = proxy.send_event(UserEvent::Vault(ev));
                });
            }
            PmAction::CreateVaultWinHello => {
                self.start_win_hello_verify(HelloPurpose::CreateVault);
            }
            PmAction::UnlockVault(pw) => {
                if self.passwords.blocked_remaining_secs() > 0 {
                    return;
                }
                self.passwords.busy = true;
                self.passwords.busy_label =
                    Some(lang.pick("Расшифровка хранилища (Argon2id)…", "Decrypting vault (Argon2id)…").into());
                self.passwords.clear_notice();
                let proxy = self.proxy.clone();
                passwords::spawn_unlock_vault(pw, move |ev| {
                    let _ = proxy.send_event(UserEvent::Vault(ev));
                });
            }
            PmAction::UnlockVaultWinHello => {
                self.start_win_hello_verify(HelloPurpose::UnlockVault);
            }
            PmAction::RecheckWinHello => {
                self.passwords.win_hello = HelloAvailability::Unknown;
                self.passwords.clear_notice();
                self.refresh_win_hello();
            }
            PmAction::RecoverToPassword(new_pw) => {
                self.passwords.busy = true;
                self.passwords.busy_label = Some(
                    lang.pick("Перешифровка хранилища (Argon2id)…", "Re-encrypting vault (Argon2id)…").into(),
                );
                self.passwords.clear_notice();
                let proxy = self.proxy.clone();
                passwords::spawn_recover_win_hello_to_password(new_pw, move |ev| {
                    let _ = proxy.send_event(UserEvent::Vault(ev));
                });
            }
            PmAction::LockVault => {
                self.passwords.lock();
                self.pm_ui.on_lock();
                self.passwords.set_notice(
                    lang.pick("Хранилище заблокировано, память очищена", "Vault locked and memory zeroized"),
                    false,
                );
                self.sync_password_indicators();
            }
            PmAction::SaveEntry { edit_id, title, url, username, password, notes } => {
                match self.passwords.add_or_update(edit_id, title, url, username, password, notes) {
                    Ok(_) => {
                        let msg = if edit_id.is_some() {
                            lang.pick("Запись обновлена и зашифрована", "Entry updated and encrypted")
                        } else {
                            lang.pick("Пароль сохранён в зашифрованном хранилище", "Password saved to encrypted vault")
                        };
                        self.passwords.set_notice(msg, false);
                        self.sync_password_indicators();
                    }
                    Err(e) => self.passwords.set_notice(e, true),
                }
            }
            PmAction::DeleteEntry(id) => match self.passwords.delete_entry(id) {
                Ok(true) => {
                    self.passwords.set_notice(lang.pick("Запись удалена", "Entry deleted"), false);
                    self.sync_password_indicators();
                }
                Ok(false) => {}
                Err(e) => self.passwords.set_notice(e, true),
            },
            PmAction::FillEntry(id) => {
                let active_url = self.active_tab_url();
                let Some(entry) = self.passwords.entries.iter().find(|e| e.id == id).cloned() else {
                    return;
                };
                // Повторная проверка origin непосредственно перед подстановкой (защита от TOCTOU)
                if passwords::match_entry_to_page(&entry.url, &active_url) == MatchKind::None {
                    self.passwords.set_notice(
                        lang.pick(
                            "Автозаполнение заблокировано: адрес вкладки не совпадает или не защищён HTTPS",
                            "Autofill blocked: tab origin does not match or is not HTTPS",
                        ),
                        true,
                    );
                    return;
                }
                self.passwords.touch();
                let mut js = passwords::build_autofill_script(&entry.username, entry.password.as_str());
                if let Some(t) = self.browser.active_tab() {
                    let _ = t.webview.evaluate_script(&js);
                }
                crypto::zeroize_string(&mut js);
                self.pm_ui.close();
            }
            PmAction::CopyUsername(id) => {
                self.passwords.touch();
                if let Some(u) = self.passwords.entries.iter().find(|e| e.id == id).map(|e| e.username.clone())
                    && !u.is_empty()
                    && let Some(cb) = self.clipboard()
                    && cb.set_text(u).is_ok()
                {
                    self.passwords.set_notice(lang.pick("Логин скопирован", "Username copied"), false);
                }
            }
            PmAction::CopyPassword(id) => {
                if let Some(pw) = self.passwords.entries.iter().find(|e| e.id == id).map(|e| e.password.clone()) {
                    self.passwords.copy_secret(pw.as_str(), self.settings.clipboard_clear_secs, lang);
                }
            }
            PmAction::CopyGenerated => {
                let pw = self.passwords.generated.clone();
                self.passwords.copy_secret(pw.as_str(), self.settings.clipboard_clear_secs, lang);
            }
            PmAction::Regenerate => {
                self.passwords.touch();
                self.passwords.regenerate_password();
            }
            PmAction::ChangeGenLength(d) => {
                self.passwords.touch();
                let next = (self.passwords.gen_opts.length as i32 + d).clamp(8, 64) as usize;
                if next != self.passwords.gen_opts.length {
                    self.passwords.gen_opts.length = next;
                    self.passwords.regenerate_password();
                }
            }
            PmAction::ToggleGenOption(which) => {
                self.passwords.touch();
                let o = &mut self.passwords.gen_opts;
                let count = o.upper as u8 + o.lower as u8 + o.digits as u8 + o.symbols as u8;
                let flag = match which {
                    0 => &mut o.upper,
                    1 => &mut o.lower,
                    2 => &mut o.digits,
                    _ => &mut o.symbols,
                };
                if !*flag || count > 1 {
                    *flag = !*flag;
                    self.passwords.regenerate_password();
                }
            }
            PmAction::ChangeMasterPassword(new_pw) => {
                self.passwords.busy = true;
                self.passwords.busy_label =
                    Some(lang.pick("Перешифровка хранилища…", "Re-encrypting vault…").into());
                let entries = self.passwords.entries.clone();
                let proxy = self.proxy.clone();
                passwords::spawn_change_master_password(entries, new_pw, move |ev| {
                    let _ = proxy.send_event(UserEvent::Vault(ev));
                });
            }
            PmAction::SwitchToWinHello => {
                self.start_win_hello_verify(HelloPurpose::SwitchToWinHello);
            }
            PmAction::StartExportEncrypted(export_pw) => {
                self.pending_export_pass = Some(export_pw);
                self.passwords.busy = true;
                self.passwords.busy_label =
                    Some(lang.pick("Выберите место сохранения файла…", "Choose export file location…").into());
                let proxy = self.proxy.clone();
                passwords::pick_export_file(lang, move |picked| {
                    let _ = proxy.send_event(UserEvent::Vault(VaultEvent::ExportFilePicked(picked)));
                });
            }
            PmAction::PickImportFile | PmAction::StartImportBrowserCsv => {
                self.passwords.busy = true;
                self.passwords.busy_label =
                    Some(lang.pick("Выбор файла для импорта…", "Choosing file to import…").into());
                let proxy = self.proxy.clone();
                passwords::pick_import_file(lang, move |picked| {
                    let _ = proxy.send_event(UserEvent::Vault(VaultEvent::ImportFilePicked(picked)));
                });
            }
            PmAction::StartImportEncrypted { path, password } => {
                self.passwords.busy = true;
                self.passwords.busy_label =
                    Some(lang.pick("Расшифровка файла импорта…", "Decrypting import file…").into());
                let proxy = self.proxy.clone();
                passwords::spawn_import_encrypted(path, password, move |ev| {
                    let _ = proxy.send_event(UserEvent::Vault(ev));
                });
            }
            PmAction::SwitchMenu(kind) => self.switch_overlay(kind),
        }
    }

    fn passwords_key(&mut self, code: KeyCode, ev: &KeyEvent, ctrl: bool, shift: bool, alt: bool) {
        self.passwords.touch();
        let in_search = self.passwords.status == VaultStatus::Unlocked
            && !self.pm_ui.edit.active
            && !self.pm_ui.changing_master
            && self.pm_ui.focus == InputTarget::Search;
        let searching = !self.pm_ui.query().is_empty();
        let can_type = self.pm_ui.accepts_text_input(&self.passwords);
        match code {
            KeyCode::Escape => {
                self.pending_auto_hello = false;
                self.pm_ui.handle_escape(self.passwords.status);
            }
            KeyCode::Tab => self.pm_ui.cycle_focus(&self.passwords, shift),
            KeyCode::Enter | KeyCode::NumpadEnter => {
                let action = self.pm_ui.handle_enter(&self.passwords, self.settings.lang);
                self.run_pm_action(action);
            }
            KeyCode::ArrowUp if in_search && !searching => {
                self.pm_ui.select_section(self.pm_ui.section().saturating_sub(1));
            }
            KeyCode::ArrowDown if in_search && !searching => {
                self.pm_ui.select_section(self.pm_ui.section() + 1);
            }
            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                let d = if code == KeyCode::ArrowUp { -1.0 } else { 1.0 };
                self.pm_ui.scroll_by(d * panel::WHEEL_STEP);
            }
            KeyCode::Backspace if can_type => self.pm_ui.backspace(ctrl),
            KeyCode::KeyV if ctrl && !alt && can_type => {
                if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
                    self.pm_ui.type_text(&text.replace(['\r', '\n'], ""));
                }
            }
            _ => {
                if can_type
                    && (!ctrl || alt)
                    && let Some(text) = &ev.text
                {
                    self.pm_ui.type_text(text);
                }
            }
        }
    }

    // ─────────── Управление cookie ───────────

    fn effective_tracking_prevention(&self) -> TrackingPrevention {
        if self.incognito {
            incognito::effective_tracking_level(
                self.settings.tracking_prevention,
                self.settings.incognito_strict_tracking,
            )
        } else {
            self.settings.tracking_prevention
        }
    }

    fn apply_tracking_prevention(&self) {
        if let Some(wv) = self.any_webview() {
            cookies::apply_tracking_prevention(wv, self.effective_tracking_prevention());
        }
    }

    fn refresh_cookies(&mut self) {
        if self.any_webview().is_none() {
            return;
        }
        self.cookies.loading = true;
        let Some(wv) = self.any_webview() else { return };
        let lang = self.settings.lang;
        let proxy = self.proxy.clone();
        cookies::fetch_all(wv, lang, move |ev| {
            let _ = proxy.send_event(UserEvent::Cookies(ev));
        });
    }

    fn purge_blocked_cookies(&self) {
        if !self.cookies.rules.has_blocked() {
            return;
        }
        let Some(wv) = self.any_webview() else { return };
        let proxy = self.proxy.clone();
        cookies::purge_blocked_cookies(wv, self.cookies.rules.clone(), move |ev| {
            let _ = proxy.send_event(UserEvent::Cookies(ev));
        });
    }

    fn handle_cookie_event(&mut self, ev: CookieEvent) {
        let lang = self.settings.lang;
        match ev {
            CookieEvent::Loaded(Ok(items)) => {
                self.cookies.apply_loaded(items);
            }
            CookieEvent::Loaded(Err(msg)) => {
                self.cookies.loading = false;
                self.cookies.unsupported = Some(msg);
            }
            CookieEvent::PurgedBlocked => {
                if self.overlay == Some(OverlayKind::Cookies) {
                    self.refresh_cookies();
                }
            }
            CookieEvent::Mutated { notice, refresh } => {
                self.cookies.busy = false;
                self.cookies.busy_label = None;
                match notice {
                    Ok(msg) => self.cookies.set_notice(msg, false),
                    Err(msg) => self.cookies.set_notice(msg, true),
                }
                if refresh {
                    self.refresh_cookies();
                }
            }
            CookieEvent::ExitCleanupDone => {
                self.exit_cleanup_until = None;
                self.check_exit_cleanup();
            }
            CookieEvent::ExportFilePicked(picked) => {
                self.cookies.busy = false;
                self.cookies.busy_label = None;
                self.window.focus_window();
                let Some(items) = self.pending_cookie_export.take() else { return };
                let Some(path) = picked else { return };
                match cookies::write_export_file(&path, &items, lang) {
                    Ok(n) => {
                        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("cookies.json");
                        let msg = match lang {
                            Lang::Ru => format!("Экспортировано {n} cookie в «{name}»"),
                            Lang::En => format!("Exported {n} cookies to \"{name}\""),
                        };
                        self.cookies.set_notice(msg, false);
                    }
                    Err(e) => self.cookies.set_notice(e, true),
                }
            }
            CookieEvent::ImportFilePicked(picked) => {
                self.cookies.busy = false;
                self.cookies.busy_label = None;
                self.window.focus_window();
                let Some(path) = picked else { return };
                match cookies::read_import_file(&path, lang) {
                    Ok(items) if items.is_empty() => {
                        self.cookies.set_notice(
                            lang.pick("В файле не найдено подходящих cookie", "No valid cookies found in file"),
                            true,
                        );
                    }
                    Ok(items) => {
                        let Some(wv) = self.any_webview() else { return };
                        let proxy = self.proxy.clone();
                        cookies::import_cookies_batch(wv, &items, lang, move |ev| {
                            let _ = proxy.send_event(UserEvent::Cookies(ev));
                        });
                    }
                    Err(e) => self.cookies.set_notice(e, true),
                }
            }
        }
    }

    fn run_cookie_action(&mut self, action: CookieAction) {
        let lang = self.settings.lang;
        match action {
            CookieAction::None => {}
            CookieAction::ClearNotice => self.cookies.clear_notice(),
            CookieAction::SetError(msg) => self.cookies.set_notice(msg, true),
            CookieAction::Refresh => {
                self.cookies.clear_notice();
                self.refresh_cookies();
            }
            CookieAction::SaveCookie { old_key, item } => {
                let Some(wv) = self.any_webview() else { return };
                let proxy = self.proxy.clone();
                cookies::save_cookie(wv, old_key, item, lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Cookies(ev));
                });
            }
            CookieAction::CopyValue(idx) => {
                if let Some(item) = self.cookies.items.get(idx) {
                    let val = item.value.clone();
                    let name = item.name.clone();
                    if let Some(cb) = self.clipboard()
                        && cb.set_text(val).is_ok()
                    {
                        let msg = match lang {
                            Lang::Ru => format!("Значение «{name}» скопировано"),
                            Lang::En => format!("Copied value of \"{name}\""),
                        };
                        self.cookies.set_notice(msg, false);
                    }
                }
            }
            CookieAction::DeleteCookie(key) => {
                let Some(wv) = self.any_webview() else { return };
                let proxy = self.proxy.clone();
                cookies::delete_cookie(wv, key, lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Cookies(ev));
                });
            }
            CookieAction::DeleteDomain { domain, include_parents } => {
                let Some(wv) = self.any_webview() else { return };
                let proxy = self.proxy.clone();
                cookies::delete_domain_cookies(wv, domain, include_parents, lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Cookies(ev));
                });
            }
            CookieAction::SetDomainPolicy { domain, policy } => {
                match policy {
                    Some(pol) => {
                        if let Some(dom) = self.cookies.rules.set(&domain, pol) {
                            let msg = match lang {
                                Lang::Ru => format!("Правило для {dom}: {}", pol.badge(lang)),
                                Lang::En => format!("Rule for {dom}: {}", pol.badge(lang)),
                            };
                            self.cookies.set_notice(msg, false);
                            if pol == CookiePolicy::Block {
                                self.purge_blocked_cookies();
                            }
                        }
                    }
                    None => {
                        if self.cookies.rules.remove(&domain) {
                            let msg = match lang {
                                Lang::Ru => format!("Правило для {domain} удалено"),
                                Lang::En => format!("Rule for {domain} removed"),
                            };
                            self.cookies.set_notice(msg, false);
                        }
                    }
                }
            }
            CookieAction::ClearLastHour => {
                let Some(wv) = self.any_webview() else { return };
                let proxy = self.proxy.clone();
                let msg = lang.pick("Cookie за последний час удалены", "Cleared cookies from the last hour").into();
                cookies::clear_cookies_in_time_range(wv, 3600, msg, lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Cookies(ev));
                });
            }
            CookieAction::ClearLast24h => {
                let Some(wv) = self.any_webview() else { return };
                let proxy = self.proxy.clone();
                let msg = lang.pick("Cookie за последние 24 часа удалены", "Cleared cookies from the last 24 hours").into();
                cookies::clear_cookies_in_time_range(wv, 86_400, msg, lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Cookies(ev));
                });
            }
            CookieAction::ClearUnprotected => {
                let Some(wv) = self.any_webview() else { return };
                let proxy = self.proxy.clone();
                cookies::delete_unprotected_cookies(wv, self.cookies.rules.clone(), lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Cookies(ev));
                });
            }
            CookieAction::DeleteAll => {
                let Some(wv) = self.any_webview() else { return };
                let proxy = self.proxy.clone();
                cookies::delete_all_cookies(wv, lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Cookies(ev));
                });
            }
            CookieAction::ClearStorage => {
                let Some(wv) = self.any_webview() else { return };
                let proxy = self.proxy.clone();
                cookies::clear_cookies_and_storage(wv, lang, move |ev| {
                    let _ = proxy.send_event(UserEvent::Cookies(ev));
                });
            }
            CookieAction::ExportSite => {
                let active_url = self.active_tab_url();
                let items: Vec<CookieItem> = self.cookies.for_url(&active_url).into_iter().cloned().collect();
                if items.is_empty() {
                    self.cookies.set_notice(
                        lang.pick("Для этого сайта нет cookie для экспорта", "No cookies to export for this site"),
                        true,
                    );
                    return;
                }
                let host = cookies::extract_host(&active_url).unwrap_or_else(|| "site".into());
                let default_name = format!("cookies-{host}.json");
                self.pending_cookie_export = Some(items);
                self.cookies.busy = true;
                self.cookies.busy_label = Some(
                    lang.pick("Выберите место сохранения JSON…", "Choose JSON export location…").into(),
                );
                let proxy = self.proxy.clone();
                cookies::pick_export_file(lang, default_name, move |picked| {
                    let _ = proxy.send_event(UserEvent::Cookies(CookieEvent::ExportFilePicked(picked)));
                });
            }
            CookieAction::ExportAll => {
                if self.cookies.items.is_empty() {
                    self.cookies.set_notice(
                        lang.pick("Нет cookie для экспорта", "No cookies to export"),
                        true,
                    );
                    return;
                }
                self.pending_cookie_export = Some(self.cookies.items.clone());
                self.cookies.busy = true;
                self.cookies.busy_label = Some(
                    lang.pick("Выберите место сохранения JSON…", "Choose JSON export location…").into(),
                );
                let proxy = self.proxy.clone();
                cookies::pick_export_file(lang, "violet-cookies.json".into(), move |picked| {
                    let _ = proxy.send_event(UserEvent::Cookies(CookieEvent::ExportFilePicked(picked)));
                });
            }
            CookieAction::ImportJson => {
                self.cookies.busy = true;
                self.cookies.busy_label = Some(
                    lang.pick("Выбор JSON-файла cookie…", "Choosing cookie JSON file…").into(),
                );
                let proxy = self.proxy.clone();
                cookies::pick_import_file(lang, move |picked| {
                    let _ = proxy.send_event(UserEvent::Cookies(CookieEvent::ImportFilePicked(picked)));
                });
            }
            CookieAction::SwitchMenu(kind) => self.switch_overlay(kind),
        }
    }

    fn cookies_key(&mut self, code: KeyCode, ev: &KeyEvent, ctrl: bool, shift: bool, alt: bool) {
        let nav = self.cookies_ui.in_section_nav_mode();
        match code {
            KeyCode::Escape => self.cookies_ui.handle_escape(),
            KeyCode::Tab => self.cookies_ui.cycle_focus(shift),
            KeyCode::Enter | KeyCode::NumpadEnter => {
                let action = self.cookies_ui.handle_enter(self.settings.lang);
                self.run_cookie_action(action);
            }
            KeyCode::ArrowUp if nav => {
                self.cookies_ui.select_section(self.cookies_ui.section().saturating_sub(1));
            }
            KeyCode::ArrowDown if nav => {
                self.cookies_ui.select_section(self.cookies_ui.section() + 1);
            }
            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                let d = if code == KeyCode::ArrowUp { -1.0 } else { 1.0 };
                self.cookies_ui.scroll_by(d * panel::WHEEL_STEP);
            }
            KeyCode::Backspace => self.cookies_ui.backspace(ctrl),
            KeyCode::KeyV if ctrl && !alt => {
                if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
                    self.cookies_ui.type_text(&text.replace(['\r', '\n'], ""));
                }
            }
            _ => {
                if (!ctrl || alt)
                    && let Some(text) = &ev.text
                {
                    self.cookies_ui.type_text(text);
                }
            }
        }
    }

    // ─────────── Сведения о странице и разрешения сайтов ───────────

    fn page_info_target_tab_id(&self) -> u64 {
        self.page_info_tab
            .filter(|&id| self.browser.tab(id).is_some_and(|t| !t.closing))
            .unwrap_or(self.browser.active)
    }

    fn tab_url(&self, id: u64) -> String {
        self.browser.tab(id).map(|t| t.url.clone()).unwrap_or_default()
    }

    fn tab_security(&self, id: u64) -> ConnectionSecurity {
        match self.browser.tab(id) {
            Some(t) => ConnectionSecurity::classify(&t.url, t.cert_error.as_ref()),
            None => ConnectionSecurity::Internal,
        }
    }

    fn active_security(&self) -> ConnectionSecurity {
        self.tab_security(self.browser.active)
    }

    fn sync_site_info_indicator(&mut self) {
        let active_url = self.active_tab_url();
        let sec = self.active_security();
        self.browser.site_icon = SiteIconKind::from_security(&sec);
        self.browser.site_perms_active = site_permissions::extract_origin(&active_url)
            .is_some_and(|o| self.site_perms.has_custom(&o));
        self.browser.site_perm_pending = self.site_perms.pending_for_tab(self.browser.active).is_some();
    }

    fn sync_tab_mute(&mut self, tab_id: u64) {
        let booster_on = self.settings.sound_booster;
        if let Some(t) = self.browser.tab_mut(tab_id)
            && !t.closing
        {
            let site_muted = self.site_perms.is_muted(&t.url);
            t.site_muted = site_muted;
            let vol = if booster_on {
                sound_booster::clamp_volume(t.volume)
            } else {
                sound_booster::VOLUME_DEFAULT
            };
            site_permissions::set_tab_muted(&t.webview, site_muted || (booster_on && vol == 0));
            if booster_on && vol != sound_booster::VOLUME_DEFAULT {
                sound_booster::apply_tab_volume(&t.webview, vol);
            }
        }
    }

    fn sync_site_mute_all(&mut self) {
        let booster_on = self.settings.sound_booster;
        for t in &mut self.browser.tabs {
            if !t.closing {
                let site_muted = self.site_perms.is_muted(&t.url);
                t.site_muted = site_muted;
                let vol = if booster_on {
                    sound_booster::clamp_volume(t.volume)
                } else {
                    sound_booster::VOLUME_DEFAULT
                };
                site_permissions::set_tab_muted(&t.webview, site_muted || (booster_on && vol == 0));
            }
        }
    }

    fn refresh_site_permissions(&self) {
        let Some(wv) = self.any_webview() else { return };
        let proxy = self.proxy.clone();
        site_permissions::fetch_profile_permissions(wv, move |ev| {
            let _ = proxy.send_event(UserEvent::SitePerm(ev));
        });
    }

    fn dismiss_pending_for_tab(&mut self, tab_id: u64) {
        let removed = self.site_perms.take_pending_for_tab(tab_id);
        for req in removed {
            site_permissions::resolve_pending_request(req.id, PermState::Deny, false);
        }
        self.sync_site_info_indicator();
    }

    fn dismiss_mismatched_pending(&mut self, tab_id: u64, current_url: &str) {
        let removed = self.site_perms.take_pending_mismatched_origin(tab_id, current_url);
        for req in removed {
            site_permissions::resolve_pending_request(req.id, PermState::Deny, false);
        }
    }

    /// Показывает нативную карточку запроса разрешения, если для активной вкладки есть
    /// ожидающий запрос, окно уже проявлено и поверх нет другого модального меню.
    fn maybe_present_pending_permission(&mut self) {
        if !self.shown || self.reveal_at.is_some() || self.closing {
            return;
        }
        if self.site_perms.pending_for_tab(self.browser.active).is_none() {
            return;
        }
        if self.overlay.is_none() {
            self.open_page_info(PageInfoView::Prompt);
        }
    }

    fn handle_site_perm_event(&mut self, ev: SitePermEvent) {
        match ev {
            SitePermEvent::ProfileLoaded(items) => {
                let missing = self.site_perms.merge_from_profile(items);
                if let Some(wv) = self.any_webview() {
                    for (origin, kind, state) in missing {
                        let proxy = self.proxy.clone();
                        site_permissions::set_profile_permission(wv, &origin, kind, state, move |e| {
                            let _ = proxy.send_event(UserEvent::SitePerm(e));
                        });
                    }
                }
                self.sync_site_info_indicator();
            }
            SitePermEvent::Requested(req) => {
                // Проверяем, что вкладка жива и не закрывается
                let Some(tab) = self.browser.tab(req.tab_id) else {
                    site_permissions::resolve_pending_request(req.id, PermState::Deny, false);
                    return;
                };
                if tab.closing {
                    site_permissions::resolve_pending_request(req.id, PermState::Deny, false);
                    return;
                }
                self.site_perms.push_pending(req);
                self.sync_site_info_indicator();
                self.maybe_present_pending_permission();
            }
            SitePermEvent::Observed { origin, kind } => {
                self.site_perms.note_requested(&origin, kind);
            }
            SitePermEvent::ProfileUpdated => {}
            SitePermEvent::CertError { tab_id, info } => {
                if let Some(t) = self.browser.tab_mut(tab_id) {
                    t.cert_error = Some(info);
                }
                self.sync_site_info_indicator();
            }
        }
    }

    fn apply_site_permission(&mut self, origin: &str, perm: SitePermission, state: PermState) {
        self.site_perms.set(origin, perm, state);
        if perm == SitePermission::Sound {
            self.sync_site_mute_all();
        } else if let Some(wv) = self.any_webview() {
            let proxy = self.proxy.clone();
            site_permissions::set_profile_permission(wv, origin, perm, state, move |ev| {
                let _ = proxy.send_event(UserEvent::SitePerm(ev));
            });
        }
        self.sync_site_info_indicator();
    }

    fn run_page_info_action(&mut self, action: PageInfoAction) {
        match action {
            PageInfoAction::None => {}
            PageInfoAction::Close => {
                self.page_info_ui.close();
            }
            PageInfoAction::SetPermission { origin, perm, state } => {
                self.apply_site_permission(&origin, perm, state);
            }
            PageInfoAction::ResetOrigin(origin) => {
                let removed = self.site_perms.reset_origin(&origin);
                if let Some(wv) = self.any_webview() {
                    for perm in &removed {
                        if perm.is_engine_permission() {
                            let proxy = self.proxy.clone();
                            site_permissions::set_profile_permission(
                                wv,
                                &origin,
                                *perm,
                                PermState::Default,
                                move |ev| {
                                    let _ = proxy.send_event(UserEvent::SitePerm(ev));
                                },
                            );
                        }
                    }
                }
                self.sync_site_mute_all();
                self.sync_site_info_indicator();
            }
            PageInfoAction::ReloadTab => {
                let target_id = self.page_info_target_tab_id();
                self.reload_tab(target_id);
            }
            PageInfoAction::OpenCookiesForSite => {
                self.open_cookies_for_site();
            }
            PageInfoAction::OpenPrivacySettings => {
                self.open_privacy_settings();
            }
            PageInfoAction::ResolvePending { id, allow } => {
                if let Some(req) = self.site_perms.take_pending(id) {
                    let state = if allow { PermState::Allow } else { PermState::Deny };
                    site_permissions::resolve_pending_request(req.id, state, true);
                    self.apply_site_permission(&req.origin, req.kind, state);
                }
                self.sync_site_info_indicator();
                if self.page_info_ui.view == PageInfoView::Prompt
                    && self.site_perms.pending_for_tab(self.browser.active).is_none()
                {
                    self.page_info_ui.close();
                }
            }
            PageInfoAction::DismissPending(id) => {
                if let Some(req) = self.site_perms.take_pending(id) {
                    site_permissions::resolve_pending_request(req.id, PermState::Deny, false);
                }
                self.sync_site_info_indicator();
                if self.page_info_ui.view == PageInfoView::Prompt
                    && self.site_perms.pending_for_tab(self.browser.active).is_none()
                {
                    self.page_info_ui.close();
                }
            }
        }
    }

    fn wheel(&mut self, delta: MouseScrollDelta) {
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * panel::WHEEL_STEP,
            MouseScrollDelta::PixelDelta(p) => p.y as f32 / self.scale,
        };
        let p = self.cursor;
        if !self.overlay_open() {
            if self.settings.sound_booster
                && dy.abs() > 0.5
                && let Hit::TabAudio(id) = self.browser.hit(p)
                && let Some(t) = self.browser.tab(id)
                && !t.closing
            {
                let step = if dy > 0.0 { 5 } else { -5 };
                let cur = t.volume;
                sound_booster::ensure_script_injected(&t.webview);
                self.set_tab_volume(id, sound_booster::step_volume(cur, step));
            }
            return;
        }
        let scrolled = match self.overlay {
            Some(OverlayKind::Settings) => self.ui.scroll_at(p, -dy),
            Some(OverlayKind::History) => self.history_ui.scroll_at(p, -dy),
            Some(OverlayKind::Downloads) => self.downloads_ui.scroll_at(p, -dy),
            Some(OverlayKind::Extensions) => self.ext_ui.scroll_at(p, -dy),
            Some(OverlayKind::Passwords) => self.pm_ui.scroll_at(p, -dy),
            Some(OverlayKind::Cookies) => self.cookies_ui.scroll_at(p, -dy),
            Some(OverlayKind::PageInfo) => self.page_info_ui.scroll_at(p, -dy),
            Some(OverlayKind::IncognitoInfo) => false,
            Some(OverlayKind::ContextMenu) => {
                let hit = self.context_menu_ui.hit(p);
                if let ContextMenuHit::VolumeMute(idx)
                | ContextMenuHit::VolumeSlider(idx)
                | ContextMenuHit::VolumeReset(idx) = hit
                    && dy.abs() > 0.5
                    && let Some(tab_id) = self.context_menu_ui.volume_row_tab_id(idx)
                    && let Some(cur) = self.browser.tab(tab_id).map(|t| t.volume)
                {
                    let step = if dy > 0.0 { 5 } else { -5 };
                    self.set_tab_volume(tab_id, sound_booster::step_volume(cur, step));
                    true
                } else {
                    self.context_menu_ui.scroll_at(p, -dy)
                }
            }
            Some(OverlayKind::UpdatePopup) => false,
            None => return,
        };
        if scrolled {
            self.window.request_redraw();
        }
    }

    /// Действие горячей клавиши (из окна или из страницы)
    fn run_action(&mut self, a: Action) {
        if self.closing {
            return;
        }
        match a {
            Action::NewIncognito => {
                self.open_incognito_window(None);
                return;
            }
            Action::Settings => {
                self.toggle_overlay(OverlayKind::Settings);
                return;
            }
            Action::History => {
                self.toggle_overlay(OverlayKind::History);
                return;
            }
            Action::Downloads => {
                self.toggle_overlay(OverlayKind::Downloads);
                return;
            }
            Action::Extensions => {
                self.toggle_overlay(OverlayKind::Extensions);
                return;
            }
            Action::Passwords => {
                self.toggle_overlay(OverlayKind::Passwords);
                return;
            }
            Action::Cookies => {
                self.toggle_overlay(OverlayKind::Cookies);
                return;
            }
            _ => {}
        }
        if self.overlay_open() {
            return; // пока открыто меню, остальные сочетания не действуют
        }
        match a {
            Action::NewTab => self.new_tab(None),
            Action::CloseTab => {
                if !self.close_tab(self.browser.active) {
                    self.begin_close();
                }
            }
            Action::ReopenTab => self.reopen_closed_tab(),
            Action::NextTab => self.cycle_tab(1),
            Action::PrevTab => self.cycle_tab(-1),
            Action::FocusAddress => self.focus_field(),
            Action::Reload => self.reload(),
            Action::Back => self.nav("history.back()"),
            Action::Forward => self.nav("history.forward()"),
            Action::DevTools | Action::InspectElement | Action::DevToolsConsole => {
                self.open_active_devtools();
            }
            Action::ViewSource => self.view_active_page_source(),
            Action::NewIncognito
            | Action::Settings
            | Action::History
            | Action::Downloads
            | Action::Extensions
            | Action::Passwords
            | Action::Cookies => {}
        }
        self.window.request_redraw();
    }

    fn cycle_tab(&mut self, dir: i32) {
        let open = self.browser.open_ids();
        if open.is_empty() {
            return;
        }
        let i = open.iter().position(|&t| t == self.browser.active).unwrap_or(0) as i32;
        let n = open.len() as i32;
        self.activate(open[((i + dir).rem_euclid(n)) as usize]);
    }

    fn focus_field(&mut self) {
        let (text, dirty) = self.browser.active_field_text_for_focus();
        self.browser.field.focus_with_dirty(&text, dirty);
        self.browser.sync_field_label(&mut self.fonts);
        if let Some(t) = self.browser.active_tab() {
            let _ = t.webview.focus_parent();
        }
        self.window.request_redraw();
    }

    fn submit(&mut self) {
        self.end_field_drag();
        let input = self.browser.field.text.trim().to_string();
        if input.is_empty() {
            return;
        }
        let url = to_url(&input, self.settings.search);
        self.browser.revert_field();
        let active_id = self.browser.active;
        self.home_unlocked.remove(&active_id);
        if let Some(target) = page_source::strip_view_source_prefix(&url) {
            let target = target.to_string();
            let matching_origin = self.find_open_tab_by_url(&target, Some(active_id));
            self.load_source_viewer_in_tab(active_id, matching_origin, &target, None);
            self.try_reveal_active_tab();
            self.window.request_redraw();
            return;
        }
        self.source_tabs.remove(&active_id);
        if let Some(t) = self.browser.tab_mut(active_id) {
            t.url = url.clone();
            t.load.begin_request(Instant::now());
            t.reveal.wait_load = false;
            let _ = t.webview.load_url(&url);
            let _ = t.webview.focus();
        }
        self.try_reveal_active_tab();
        self.window.request_redraw();
    }

    fn nav(&self, js: &str) {
        if let Some(t) = self.browser.active_tab() {
            let _ = t.webview.evaluate_script(js);
        }
    }

    fn reload(&mut self) {
        let active_id = self.browser.active;
        if self.source_tabs.contains_key(&active_id) {
            self.refresh_source_tab(active_id);
            return;
        }
        if let Some(t) = self.browser.tab_mut(active_id) {
            t.url_draft = None;
            if !browser::is_home(&t.url) {
                t.load.begin_request(Instant::now());
            }
            let _ = t.webview.reload();
        }
        self.window.request_redraw();
    }

    fn stop_loading(&mut self) {
        let active_id = self.browser.active;
        let mut fallback_title = None;
        if let Some(t) = self.browser.tab_mut(active_id) {
            t.load.stop();
            stop_webview_loading(&t.webview);
            if !browser::is_home(&t.url)
                && Lang::ALL.iter().any(|&l| t.title == i18n::tab_loading(l))
            {
                fallback_title = Some(browser::display_url(&t.url).to_string());
            }
        }
        if let Some(title) = fallback_title {
            self.browser.set_title(&mut self.fonts, active_id, &title);
        }
        self.window.request_redraw();
    }

    fn check_load_timers(&mut self) {
        let now = Instant::now();
        if !self.browser.poll_load_timers(now) {
            return;
        }
        let mut retitles: Vec<(u64, String)> = Vec::new();
        for t in &self.browser.tabs {
            if !t.closing
                && !t.load.is_loading()
                && !browser::is_home(&t.url)
                && Lang::ALL.iter().any(|&l| t.title == i18n::tab_loading(l))
            {
                retitles.push((t.id, browser::display_url(&t.url).to_string()));
            }
        }
        for (id, title) in retitles {
            self.browser.set_title(&mut self.fonts, id, &title);
        }
        self.window.request_redraw();
    }

    fn handle_nav_event(&mut self, id: u64, nav: NavEvent) {
        if self.source_tabs.contains_key(&id) {
            let ev_url = match &nav {
                NavEvent::Starting { url, .. }
                | NavEvent::ContentLoading { url, .. }
                | NavEvent::DomContentLoaded { url, .. }
                | NavEvent::Completed { url, .. } => url.as_str(),
            };
            if ev_url.is_empty() || ev_url == "about:blank" || ev_url.starts_with("data:") {
                if let NavEvent::Completed { nav_id, .. } = nav {
                    if let Some(t) = self.browser.tab_mut(id) {
                        t.load.on_navigation_completed(nav_id);
                        t.reveal.wait_load = false;
                    }
                    self.try_reveal_active_tab();
                    self.sync_site_info_indicator();
                }
                return;
            }
            self.source_tabs.remove(&id);
        }
        match nav {
            NavEvent::Starting { nav_id, url } => {
                let new_host = site_permissions::extract_host(&url);
                let active_id = self.browser.active;
                let field_focused = self.browser.field.focused;
                let mut accepted = false;
                if let Some(t) = self.browser.tab_mut(id) {
                    accepted = t.load.on_navigation_starting(nav_id);
                    if accepted {
                        if !url.is_empty() {
                            if t.cert_error.as_ref().is_some_and(|e| new_host.as_deref() != Some(e.host.as_str())) {
                                t.cert_error = None;
                            }
                            let url_changed = t.url != url;
                            t.url = url.clone();
                            if url_changed && !browser::is_home(&url) && (id != active_id || !field_focused) {
                                t.url_draft = None;
                            }
                        }
                    }
                }
                if !accepted {
                    return;
                }
                if !url.is_empty() {
                    if !browser::is_home(&url) {
                        self.home_unlocked.remove(&id);
                    }
                    self.dismiss_mismatched_pending(id, &url);
                }
                self.sync_tab_mute(id);
                self.sync_password_indicators();
                self.sync_site_info_indicator();
            }
            NavEvent::ContentLoading { nav_id, url } => {
                let new_host = site_permissions::extract_host(&url);
                let active_id = self.browser.active;
                let field_focused = self.browser.field.focused;
                let mut accepted = false;
                if let Some(t) = self.browser.tab_mut(id) {
                    accepted = t.load.on_content_loading(nav_id);
                    if accepted && !url.is_empty() {
                        if t.cert_error.as_ref().is_some_and(|e| new_host.as_deref() != Some(e.host.as_str())) {
                            t.cert_error = None;
                        }
                        let url_changed = t.url != url;
                        t.url = url.clone();
                        if url_changed && !browser::is_home(&url) && (id != active_id || !field_focused) {
                            t.url_draft = None;
                        }
                    }
                }
                if !accepted {
                    return;
                }
                if !url.is_empty() {
                    if !browser::is_home(&url) {
                        self.home_unlocked.remove(&id);
                    }
                    self.dismiss_mismatched_pending(id, &url);
                }
                self.sync_tab_mute(id);
                self.sync_password_indicators();
                self.sync_site_info_indicator();
            }
            NavEvent::DomContentLoaded { nav_id, url } => {
                let now = Instant::now();
                let new_host = site_permissions::extract_host(&url);
                let active_id = self.browser.active;
                let field_focused = self.browser.field.focused;
                let mut accepted = false;
                let mut tab_url = String::new();
                let mut loaded_title = None;
                if let Some(t) = self.browser.tab_mut(id) {
                    accepted = t.load.on_dom_content_loaded(nav_id, now);
                    if accepted {
                        if !url.is_empty() {
                            if t.cert_error.as_ref().is_some_and(|e| new_host.as_deref() != Some(e.host.as_str())) {
                                t.cert_error = None;
                            }
                            let url_changed = t.url != url;
                            t.url = url.clone();
                            if url_changed && !browser::is_home(&url) && (id != active_id || !field_focused) {
                                t.url_draft = None;
                            }
                        }
                        tab_url = t.url.clone();
                        loaded_title = Some(t.title.clone());
                    }
                }
                if !accepted {
                    return;
                }
                if self.incognito && browser::is_home(&tab_url) {
                    // Встроенная стартовая страница инкогнито предрендерена и не имеет внешних ресурсов:
                    // снимаем ожидание сразу по DOMContentLoaded, не дожидаясь NavigationCompleted.
                    if let Some(t) = self.browser.tab_mut(id) {
                        t.reveal.wait_load = false;
                    }
                    self.try_reveal_active_tab();
                }
                if self.reveal_at.is_some() && !browser::is_home(&tab_url) {
                    // Внешняя страница уже разобрала DOM — не держим окно скрытым из-за медленных ресурсов
                    self.reveal_at = Some(now + Duration::from_millis(30));
                }
                if !browser::is_home(&tab_url) {
                    self.home_unlocked.remove(&id);
                }
                self.dismiss_mismatched_pending(id, &tab_url);
                self.sync_tab_mute(id);
                if !self.incognito && self.settings.save_history {
                    self.history.record_visit(id, &tab_url, loaded_title.as_deref());
                }
                if self.overlay.is_some() && id == self.browser.active {
                    self.schedule_page_backdrop_capture_after(Duration::from_millis(50));
                }
                self.sync_password_indicators();
                self.sync_site_info_indicator();
            }
            NavEvent::Completed { nav_id, url } => {
                let new_host = site_permissions::extract_host(&url);
                let active_id = self.browser.active;
                let field_focused = self.browser.field.focused;
                let mut accepted = false;
                let mut tab_url = String::new();
                let mut loaded_title = None;
                let mut fallback_title = None;
                if let Some(t) = self.browser.tab_mut(id) {
                    accepted = t.load.on_navigation_completed(nav_id);
                    if accepted {
                        if !url.is_empty() {
                            if t.cert_error.as_ref().is_some_and(|e| new_host.as_deref() != Some(e.host.as_str())) {
                                t.cert_error = None;
                            }
                            let url_changed = t.url != url;
                            t.url = url.clone();
                            if url_changed && !browser::is_home(&url) && (id != active_id || !field_focused) {
                                t.url_draft = None;
                            }
                        }
                        t.reveal.wait_load = false;
                        tab_url = t.url.clone();
                        if !browser::is_home(&tab_url)
                            && Lang::ALL.iter().any(|&l| t.title == i18n::tab_loading(l))
                        {
                            fallback_title = Some(browser::display_url(&tab_url).to_string());
                        }
                        loaded_title = Some(fallback_title.clone().unwrap_or_else(|| t.title.clone()));
                    }
                }
                if !accepted {
                    return;
                }
                if let Some(title) = fallback_title {
                    self.browser.set_title(&mut self.fonts, id, &title);
                }
                if self.reveal_at.is_some() {
                    // Страница отрисована — проявляем окно через пару кадров
                    self.reveal_at = Some(Instant::now() + Duration::from_millis(30));
                }
                if !browser::is_home(&tab_url) {
                    self.home_unlocked.remove(&id);
                }
                self.dismiss_mismatched_pending(id, &tab_url);
                self.sync_tab_mute(id);
                if !self.incognito && self.settings.save_history {
                    self.history.record_visit(id, &tab_url, loaded_title.as_deref());
                }
                self.try_reveal_active_tab();
                self.purge_blocked_cookies();
                if self.overlay.is_some() && id == self.browser.active {
                    self.schedule_page_backdrop_capture_after(Duration::from_millis(50));
                }
                self.sync_password_indicators();
                self.sync_site_info_indicator();
            }
        }
    }

    fn home_tab_title(&self) -> &'static str {
        if self.incognito {
            i18n::tab_incognito(self.settings.lang)
        } else {
            i18n::tab_home(self.settings.lang)
        }
    }

    fn go_home(&mut self) {
        self.end_field_drag();
        self.browser.revert_field();
        let active_id = self.browser.active;
        self.home_unlocked.remove(&active_id);
        self.source_tabs.remove(&active_id);
        let html = self.render_home_html(active_id);
        if let Some(t) = self.browser.tab_mut(active_id) {
            t.url.clear();
            t.load.reset_idle();
            t.cert_error = None;
            t.reveal.wait_load = false;
            let _ = t.webview.load_html(&html);
            let _ = t.webview.focus();
        }
        let home_title = self.home_tab_title();
        self.browser.set_title(&mut self.fonts, active_id, home_title);
        self.history.forget_tab(active_id);
        self.dismiss_mismatched_pending(active_id, "");
        self.sync_tab_mute(active_id);
        self.sync_password_indicators();
        self.sync_site_info_indicator();
        self.window.request_redraw();
    }

    // ─────────── Просмотр кода страницы, атрибутов и Chromium DevTools ───────────

    fn open_active_devtools(&self) {
        if let Some(t) = self.browser.active_tab()
            && !t.closing
        {
            if self.overlay.is_none() {
                let _ = t.webview.focus();
            }
            page_source::open_devtools(&t.webview);
        }
    }

    fn next_source_req_id(&mut self) -> u64 {
        let id = self.source_req_seq;
        self.source_req_seq = self.source_req_seq.wrapping_add(1).max(1);
        id
    }

    fn find_open_tab_by_url(&self, target_url: &str, exclude: Option<u64>) -> Option<u64> {
        let want_home = target_url.eq_ignore_ascii_case(page_source::HOME_VIRTUAL_URL) || browser::is_home(target_url);
        for t in &self.browser.tabs {
            if t.closing || t.pending.is_some() || Some(t.id) == exclude || self.source_tabs.contains_key(&t.id) {
                continue;
            }
            if want_home {
                if browser::is_home(&t.url) {
                    return Some(t.id);
                }
            } else if t.url == target_url {
                return Some(t.id);
            }
        }
        None
    }

    fn view_active_page_source(&mut self) {
        let active_id = self.browser.active;
        if self.source_tabs.contains_key(&active_id) {
            self.refresh_source_tab(active_id);
            return;
        }
        let Some((raw_url, page_title)) = self
            .browser
            .tab(active_id)
            .filter(|t| !t.closing)
            .map(|t| (t.url.clone(), t.title.clone()))
        else {
            return;
        };

        let (origin_tab_id, target_url, title_hint) = if let Some(inner) = page_source::strip_view_source_prefix(&raw_url)
        {
            let target = inner.to_string();
            let matching = self.find_open_tab_by_url(&target, Some(active_id));
            (matching, target, None)
        } else if browser::is_home(&raw_url) {
            (Some(active_id), page_source::HOME_VIRTUAL_URL.to_string(), None)
        } else {
            (Some(active_id), raw_url, Some(page_title))
        };

        let display_url = page_source::make_view_source_url(&target_url);
        let Some(new_id) =
            self.create_tab_placed(Some(&display_url), Some(""), TabPlacement::After(active_id))
        else {
            return;
        };
        if let Some(t) = self.browser.tab_mut(new_id) {
            t.pending = None;
        }
        self.load_source_viewer_in_tab(new_id, origin_tab_id, &target_url, title_hint.as_deref());
        self.activate(new_id);
    }

    fn load_source_viewer_in_tab(
        &mut self,
        viewer_tab_id: u64,
        origin_tab_id: Option<u64>,
        target_url: &str,
        page_title: Option<&str>,
    ) {
        let display_url = page_source::make_view_source_url(target_url);
        let can_devtools = true;
        let can_native = page_source::supports_native_view_source(target_url);
        let html = page_source::render_viewer_html(
            self.settings.lang,
            &self.source_ipc_token,
            target_url,
            &display_url,
            can_devtools,
            can_native,
        );
        let title = page_source::tab_title_for(target_url, page_title, self.settings.lang);
        self.home_unlocked.remove(&viewer_tab_id);
        self.source_tabs.insert(
            viewer_tab_id,
            SourceTabState {
                origin_tab_id,
                target_url: target_url.to_string(),
                payload_json: None,
                pending_req_id: None,
                pending_deadline: None,
                viewer_ready: false,
            },
        );
        if let Some(t) = self.browser.tab_mut(viewer_tab_id) {
            t.url = display_url;
            t.pending = None;
            t.load.reset_idle();
            t.cert_error = None;
            t.reveal.wait_load = true;
            let _ = t.webview.load_html(&html);
        }
        self.browser.set_title(&mut self.fonts, viewer_tab_id, &title);
        self.sync_site_info_indicator();
        self.trigger_source_capture(viewer_tab_id);
    }

    fn refresh_source_tab(&mut self, viewer_tab_id: u64) {
        if !self.source_tabs.contains_key(&viewer_tab_id) {
            return;
        }
        self.trigger_source_capture(viewer_tab_id);
    }

    fn trigger_source_capture(&mut self, viewer_tab_id: u64) {
        let Some((origin_opt, target_url)) = self
            .source_tabs
            .get(&viewer_tab_id)
            .map(|st| (st.origin_tab_id, st.target_url.clone()))
        else {
            return;
        };
        let req_id = self.next_source_req_id();
        let target_is_home =
            target_url.eq_ignore_ascii_case(page_source::HOME_VIRTUAL_URL) || browser::is_home(&target_url);

        // Проверяем, жива ли исходная вкладка и всё ещё открыта на той же странице
        let live_origin = origin_opt
            .filter(|&oid| {
                !self.source_tabs.contains_key(&oid)
                    && self.browser.tab(oid).is_some_and(|t| {
                        !t.closing
                            && t.pending.is_none()
                            && if target_is_home {
                                browser::is_home(&t.url)
                            } else {
                                t.url == target_url
                            }
                    })
            })
            .or_else(|| self.find_open_tab_by_url(&target_url, Some(viewer_tab_id)));

        if let Some(st) = self.source_tabs.get_mut(&viewer_tab_id) {
            st.origin_tab_id = live_origin;
            st.pending_req_id = Some(req_id);
            st.payload_json = None;
        }

        if let Some(oid) = live_origin {
            if let Some(st) = self.source_tabs.get_mut(&viewer_tab_id) {
                st.pending_deadline = Some(Instant::now() + Duration::from_secs(4));
            }
            let js = page_source::build_snapshot_script(
                &self.source_ipc_token,
                req_id,
                target_is_home.then_some(page_source::HOME_VIRTUAL_URL),
            );
            if let Some(origin_tab) = self.browser.tab(oid)
                && origin_tab.webview.evaluate_script(&js).is_ok()
            {
                return;
            }
        }

        // Запасной путь: рендер встроенной «Главной» или фоновая HTTP/file загрузка
        if target_is_home {
            let home_html = self.render_home_html(viewer_tab_id);
            let fetched = page_source::FetchedSource {
                url: page_source::HOME_VIRTUAL_URL.to_string(),
                html: home_html,
                truncated: false,
                status: None,
                status_text: String::new(),
                headers: Vec::new(),
            };
            let msg = page_source::build_fetched_message_json(page_source::HOME_VIRTUAL_URL, Ok(&fetched));
            self.deliver_source_payload(viewer_tab_id, msg);
        } else if page_source::supports_native_view_source(&target_url) {
            if let Some(st) = self.source_tabs.get_mut(&viewer_tab_id) {
                st.pending_deadline = None;
            }
            let proxy = self.proxy.clone();
            let lang = self.settings.lang;
            page_source::spawn_fetch_url(viewer_tab_id, req_id, target_url, lang, move |res| {
                let _ = proxy.send_event(UserEvent::SourceFetched(res));
            });
        } else {
            let err = self.settings.lang.pick(
                "Для этой внутренней страницы невозможно загрузить исходный код",
                "Cannot load source code for this internal page",
            );
            let msg = page_source::build_fetched_message_json(&target_url, Err(err));
            self.deliver_source_payload(viewer_tab_id, msg);
        }
    }

    fn deliver_source_payload(&mut self, viewer_tab_id: u64, payload_json: String) {
        let send_now = if let Some(st) = self.source_tabs.get_mut(&viewer_tab_id) {
            st.payload_json = Some(payload_json.clone());
            st.pending_req_id = None;
            st.pending_deadline = None;
            st.viewer_ready
        } else {
            return;
        };
        if send_now && let Some(t) = self.browser.tab(viewer_tab_id) {
            page_source::post_message_json(&t.webview, &payload_json);
        }
    }

    fn handle_source_snap(&mut self, origin_tab_id: u64, body: &str) {
        let Some((tok, req_id, payload_json)) = page_source::parse_snapshot_envelope(body) else {
            return;
        };
        if !crypto::ct_eq(tok.as_bytes(), self.source_ipc_token.as_bytes()) {
            return;
        }
        let Some(viewer_tab_id) = self.source_tabs.iter().find_map(|(&vid, st)| {
            (st.pending_req_id == Some(req_id) && st.origin_tab_id == Some(origin_tab_id)).then_some(vid)
        }) else {
            return;
        };
        self.deliver_source_payload(viewer_tab_id, payload_json.to_string());
    }

    fn handle_source_fetched(&mut self, res: SourceFetchResult) {
        let matches = self
            .source_tabs
            .get(&res.tab_id)
            .is_some_and(|st| st.pending_req_id == Some(res.req_id));
        if !matches {
            return;
        }
        let msg = page_source::build_fetched_message_json(
            &res.target_url,
            res.outcome.as_ref().map_err(|e| e.as_str()),
        );
        self.deliver_source_payload(res.tab_id, msg);
    }

    fn next_source_snap_deadline(&self) -> Option<Instant> {
        self.source_tabs.values().filter_map(|st| st.pending_deadline).min()
    }

    fn check_source_snap_timers(&mut self) {
        let now = Instant::now();
        let expired: Vec<(u64, u64, String)> = self
            .source_tabs
            .iter()
            .filter_map(|(&vid, st)| {
                let dl = st.pending_deadline?;
                let req_id = st.pending_req_id?;
                (now >= dl).then(|| (vid, req_id, st.target_url.clone()))
            })
            .collect();
        for (vid, req_id, target_url) in expired {
            if let Some(st) = self.source_tabs.get_mut(&vid) {
                st.pending_deadline = None;
            }
            if page_source::supports_native_view_source(&target_url) {
                let proxy = self.proxy.clone();
                let lang = self.settings.lang;
                page_source::spawn_fetch_url(vid, req_id, target_url, lang, move |res| {
                    let _ = proxy.send_event(UserEvent::SourceFetched(res));
                });
            } else {
                let err = self.settings.lang.pick(
                    "Страница не ответила на запрос снимка DOM",
                    "The page did not respond to the DOM snapshot request",
                );
                let msg = page_source::build_fetched_message_json(&target_url, Err(err));
                self.deliver_source_payload(vid, msg);
            }
        }
    }

    fn handle_source_ui_ipc(&mut self, tab_id: u64, source: &str, body: &str) {
        if source != "about:blank" && !source.starts_with("data:") {
            return;
        }
        if !self.source_tabs.contains_key(&tab_id) {
            return;
        }
        let Ok(parsed) = speed_dial::JsonVal::parse(body) else {
            return;
        };
        let speed_dial::JsonVal::Obj(obj) = &parsed else {
            return;
        };
        if !obj.get("violet_source_ui").and_then(speed_dial::JsonVal::as_bool).unwrap_or(false) {
            return;
        }
        let token = obj.get("token").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
        if !crypto::ct_eq(token.as_bytes(), self.source_ipc_token.as_bytes()) {
            return;
        }
        let action = obj.get("action").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
        match action {
            "ready" => {
                let cached = if let Some(st) = self.source_tabs.get_mut(&tab_id) {
                    st.viewer_ready = true;
                    st.payload_json.clone()
                } else {
                    None
                };
                if let Some(json) = cached
                    && let Some(t) = self.browser.tab(tab_id)
                {
                    page_source::post_message_json(&t.webview, &json);
                }
            }
            "refresh" => {
                self.refresh_source_tab(tab_id);
            }
            "copy" => {
                if let Some(text) = obj.get("text").and_then(speed_dial::JsonVal::as_str)
                    && let Some(cb) = self.clipboard()
                {
                    let _ = cb.set_text(text.to_string());
                }
            }
            "save_html" => {
                let html = obj.get("html").and_then(speed_dial::JsonVal::as_str).unwrap_or("").to_string();
                let target_url = self
                    .source_tabs
                    .get(&tab_id)
                    .map(|st| st.target_url.clone())
                    .unwrap_or_default();
                let default_name = page_source::suggested_save_filename(&target_url);
                let lang = self.settings.lang;
                let proxy = self.proxy.clone();
                page_source::pick_and_save_html(default_name, html, lang, move |res| {
                    let _ = proxy.send_event(UserEvent::SourceSaved(tab_id, res));
                });
            }
            "open_url" => {
                if let Some(url) = obj.get("url").and_then(speed_dial::JsonVal::as_str) {
                    let low = url.trim().to_ascii_lowercase();
                    if low.starts_with("https://")
                        || low.starts_with("http://")
                        || low.starts_with("file://")
                        || low.starts_with("mailto:")
                    {
                        if let Some(new_id) =
                            self.create_tab_placed(Some(url.trim()), None, TabPlacement::After(tab_id))
                        {
                            self.activate(new_id);
                        }
                    }
                }
            }
            "open_devtools" => {
                let target_tab_id = self
                    .source_tabs
                    .get(&tab_id)
                    .and_then(|st| st.origin_tab_id)
                    .filter(|&oid| self.browser.tab(oid).is_some_and(|t| !t.closing))
                    .unwrap_or(tab_id);
                if let Some(t) = self.browser.tab(target_tab_id) {
                    page_source::open_devtools(&t.webview);
                }
            }
            "open_native_view_source" => {
                let Some(target_url) = self.source_tabs.get(&tab_id).map(|st| st.target_url.clone()) else {
                    return;
                };
                if page_source::supports_native_view_source(&target_url) {
                    self.source_tabs.remove(&tab_id);
                    let native_url = format!("{}{}", page_source::VIEW_SOURCE_PREFIX, target_url);
                    if let Some(t) = self.browser.tab_mut(tab_id) {
                        t.url = native_url.clone();
                        t.url_draft = None;
                        t.load.begin_request(Instant::now());
                        let _ = t.webview.load_url(&native_url);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_source_saved(&mut self, tab_id: u64, res: Result<Option<PathBuf>, String>) {
        if !self.source_tabs.contains_key(&tab_id) {
            return;
        }
        let Some(t) = self.browser.tab(tab_id) else {
            return;
        };
        let lang = self.settings.lang;
        match res {
            Ok(Some(path)) => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("page.html");
                let msg = match lang {
                    Lang::Ru => format!("Сохранено: {name}"),
                    Lang::En => format!("Saved: {name}"),
                };
                page_source::post_message_json(&t.webview, &page_source::build_toast_message_json(&msg, false));
            }
            Ok(None) => {}
            Err(err) => {
                page_source::post_message_json(&t.webview, &page_source::build_toast_message_json(&err, true));
            }
        }
    }

    fn sync_all_source_tabs_lang(&mut self) {
        let lang = self.settings.lang;
        let lang_msg = page_source::build_lang_message_json(lang);
        let ids: Vec<(u64, String)> = self
            .source_tabs
            .iter()
            .map(|(&id, st)| (id, st.target_url.clone()))
            .collect();
        for (id, target_url) in ids {
            if let Some(t) = self.browser.tab(id) {
                page_source::post_message_json(&t.webview, &lang_msg);
            }
            let title = page_source::tab_title_for(&target_url, None, lang);
            self.browser.set_title(&mut self.fonts, id, &title);
        }
    }

    // ─────────── Главная страница (Speed Dial: закреплённые вкладки, папки и PIN) ───────────

    fn open_tab_hints(&self, exclude_tab_id: u64) -> Vec<OpenTabHint> {
        let mut out = Vec::new();
        for t in &self.browser.tabs {
            if t.closing || t.id == exclude_tab_id || browser::is_home(&t.url) {
                continue;
            }
            let Ok(url) = speed_dial::normalize_url(&t.url) else {
                continue;
            };
            if out.iter().any(|h: &OpenTabHint| h.url == url) {
                continue;
            }
            let host = speed_dial::extract_host_label(&url);
            let title = if t.title.trim().is_empty() {
                speed_dial::default_title_for_url(&url)
            } else {
                t.title.clone()
            };
            out.push(OpenTabHint { title, url, host });
            if out.len() >= 10 {
                break;
            }
        }
        out
    }

    /// Один раз при запуске браузера в фоне обновляет кэшированные иконки закреплённых сайтов.
    fn refresh_favicons_on_startup(&self) {
        let hosts = self.speed_dial.unique_hosts();
        if hosts.is_empty() {
            return;
        }
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            for host in hosts {
                if let Some(uri) = speed_dial::fetch_favicon_data_uri(&host) {
                    let _ = proxy.send_event(UserEvent::FaviconLoaded(host, uri));
                }
            }
        });
    }

    /// Фоново скачивает иконку для нового домена, если её ещё нет в локальном кэше.
    fn ensure_favicon_for_url(&self, url: &str) {
        let host = speed_dial::extract_host_label(url);
        if host.is_empty() || self.favicons.contains(&host) {
            return;
        }
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            if let Some(uri) = speed_dial::fetch_favicon_data_uri(&host) {
                let _ = proxy.send_event(UserEvent::FaviconLoaded(host, uri));
            }
        });
    }

    fn render_home_html(&self, tab_id: u64) -> String {
        if self.incognito {
            return incognito::render_incognito_html(
                self.settings.lang,
                self.effective_tracking_prevention(),
            );
        }
        let unlocked = self.home_unlocked.get(&tab_id).cloned().unwrap_or_default();
        let open_tabs = self.open_tab_hints(tab_id);
        speed_dial::render_home_html(
            &self.settings,
            &self.speed_dial,
            &self.favicons,
            &self.home_ipc_token,
            &unlocked,
            &open_tabs,
        )
    }

    fn push_home_state(&mut self, tab_id: u64) {
        let is_home_ready = self
            .browser
            .tab(tab_id)
            .is_some_and(|t| !t.closing && t.pending.is_none() && browser::is_home(&t.url));
        if !is_home_ready {
            return;
        }
        if self.incognito {
            let js = incognito::state_update_script(
                self.settings.lang,
                self.effective_tracking_prevention(),
            );
            if let Some(t) = self.browser.tab(tab_id) {
                let _ = t.webview.evaluate_script(&js);
            }
            return;
        }
        let want_live_capture = self.overlay.is_some() && tab_id == self.browser.active;
        let paint_seq = if want_live_capture {
            self.ensure_overlay_live_webview(tab_id);
            self.page_capture_seq = self.page_capture_seq.wrapping_add(1).max(1);
            self.page_backdrop_stale = true;
            self.page_capture_fallback_at = Some(Instant::now() + Duration::from_millis(120));
            Some(self.page_capture_seq)
        } else {
            None
        };
        let unlocked = self.home_unlocked.get(&tab_id).cloned().unwrap_or_default();
        let open_tabs = self.open_tab_hints(tab_id);
        let js = speed_dial::build_state_update_script(
            &self.settings,
            &self.speed_dial,
            &self.favicons,
            &unlocked,
            &open_tabs,
            paint_seq,
        );
        if let Some(t) = self.browser.tab(tab_id) {
            let _ = t.webview.evaluate_script(&js);
        }
    }

    fn sync_all_home_tabs(&mut self) {
        let home_ids: Vec<u64> = self
            .browser
            .tabs
            .iter()
            .filter(|t| !t.closing && t.pending.is_none() && browser::is_home(&t.url))
            .map(|t| t.id)
            .collect();
        for id in home_ids {
            self.push_home_state(id);
        }
    }

    fn send_home_reply(&self, tab_id: u64, req_id: u64, ok: bool, error: Option<&str>) {
        if req_id == 0 {
            return;
        }
        if let Some(t) = self.browser.tab(tab_id) {
            let js = speed_dial::build_reply_script(req_id, ok, error, None);
            let _ = t.webview.evaluate_script(&js);
        }
    }

    fn navigate_from_home(&mut self, tab_id: u64, url: &str, new_tab: bool) {
        if new_tab {
            let _ = self.create_tab(Some(url), None);
            return;
        }
        self.home_unlocked.remove(&tab_id);
        if let Some(t) = self.browser.tab_mut(tab_id) {
            t.url = url.to_string();
            t.url_draft = None;
            t.load.begin_request(Instant::now());
            t.cert_error = None;
            t.reveal.wait_load = false;
            let _ = t.webview.load_url(url);
            let _ = t.webview.focus();
        }
        self.sync_tab_mute(tab_id);
        self.sync_password_indicators();
        self.sync_site_info_indicator();
    }

    fn is_home_folder_accessible(&self, tab_id: u64, folder_id: u64) -> bool {
        let Some(f) = self.speed_dial.find_folder(folder_id) else {
            return false;
        };
        if f.pin.is_none() {
            return true;
        }
        self.home_unlocked.get(&tab_id).is_some_and(|u| u.is_folder_unlocked(folder_id))
    }

    fn is_home_tile_accessible(&self, tab_id: u64, tile_id: u64, folder_id: Option<u64>) -> bool {
        if let Some(fid) = folder_id
            && !self.is_home_folder_accessible(tab_id, fid)
        {
            return false;
        }
        let Some(t) = self.speed_dial.find_tile(tile_id, folder_id) else {
            return false;
        };
        if t.pin.is_none() {
            return true;
        }
        self.home_unlocked.get(&tab_id).is_some_and(|u| u.is_tile_unlocked(tile_id))
    }

    fn handle_home_ipc(&mut self, tab_id: u64, source: &str, body: &str) {
        if self.incognito {
            return;
        }
        if source != "about:blank" && !source.starts_with("data:") {
            return;
        }
        if !self
            .browser
            .tab(tab_id)
            .is_some_and(|t| !t.closing && browser::is_home(&t.url))
        {
            return;
        }
        let Ok(root) = speed_dial::JsonVal::parse(body) else { return };
        let Some(obj) = root.as_obj() else { return };
        let Some(token) = obj.get("token").and_then(speed_dial::JsonVal::as_str) else { return };
        if !crypto::ct_eq(token.as_bytes(), self.home_ipc_token.as_bytes()) {
            return;
        }
        let Some(cmd) = obj.get("cmd").and_then(speed_dial::JsonVal::as_str) else { return };
        let req_id = obj.get("req_id").and_then(speed_dial::JsonVal::as_u64).unwrap_or(0);
        let lang = self.settings.lang;
        let locked_err = lang.pick("Сначала введите PIN-код", "Enter PIN first");

        match cmd {
            "painted" => {
                if self.overlay.is_some() && tab_id == self.browser.active {
                    self.page_capture_fallback_at = None;
                    self.trigger_page_backdrop_capture();
                }
            }
            "open_url" => {
                let Some(item_id) = obj.get("item_id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                let folder_id = obj.get("folder_id").and_then(speed_dial::JsonVal::as_u64);
                let new_tab = obj.get("new_tab").and_then(speed_dial::JsonVal::as_bool).unwrap_or(false);
                let open_incognito = obj.get("incognito").and_then(speed_dial::JsonVal::as_bool).unwrap_or(false);
                if !self.is_home_tile_accessible(tab_id, item_id, folder_id) {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                let Some(url) = self.speed_dial.find_tile(item_id, folder_id).map(|t| t.url.clone()) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                if open_incognito {
                    self.open_incognito_window(Some(&url));
                } else {
                    self.navigate_from_home(tab_id, &url, new_tab);
                }
                self.send_home_reply(tab_id, req_id, true, None);
            }
            "open_folder_all" => {
                let Some(folder_id) = obj.get("folder_id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                if !self.is_home_folder_accessible(tab_id, folder_id) {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                let urls: Vec<String> = self
                    .speed_dial
                    .find_folder(folder_id)
                    .map(|f| {
                        f.children
                            .iter()
                            .filter(|c| {
                                c.pin.is_none()
                                    || self.home_unlocked.get(&tab_id).is_some_and(|u| u.is_tile_unlocked(c.id))
                            })
                            .map(|c| c.url.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                for url in urls {
                    let _ = self.create_tab(Some(&url), None);
                }
                self.send_home_reply(tab_id, req_id, true, None);
            }
            "create_tile" => {
                let title = obj.get("title").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let url = obj.get("url").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let accent = obj
                    .get("accent")
                    .and_then(speed_dial::JsonVal::as_str)
                    .and_then(TileAccent::from_key);
                let folder_id = obj.get("folder_id").and_then(speed_dial::JsonVal::as_u64);
                let pin = obj.get("pin").and_then(speed_dial::JsonVal::as_str).filter(|s| !s.trim().is_empty());
                if let Some(fid) = folder_id
                    && !self.is_home_folder_accessible(tab_id, fid)
                {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                match self.speed_dial.add_tile(title, url, accent, folder_id, pin) {
                    Ok(tile_id) => {
                        if let Some(saved_url) = self.speed_dial.find_tile(tile_id, folder_id).map(|t| t.url.clone()) {
                            self.ensure_favicon_for_url(&saved_url);
                        }
                        self.sync_all_home_tabs();
                        self.send_home_reply(tab_id, req_id, true, None);
                    }
                    Err(e) => {
                        let msg = speed_dial::localize_error(&e, lang);
                        self.send_home_reply(tab_id, req_id, false, Some(&msg));
                    }
                }
            }
            "create_folder" => {
                let title = obj.get("title").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let accent = obj
                    .get("accent")
                    .and_then(speed_dial::JsonVal::as_str)
                    .and_then(TileAccent::from_key);
                let pin = obj.get("pin").and_then(speed_dial::JsonVal::as_str).filter(|s| !s.trim().is_empty());
                match self.speed_dial.add_folder(title, accent, pin) {
                    Ok(_) => {
                        self.sync_all_home_tabs();
                        self.send_home_reply(tab_id, req_id, true, None);
                    }
                    Err(e) => {
                        let msg = speed_dial::localize_error(&e, lang);
                        self.send_home_reply(tab_id, req_id, false, Some(&msg));
                    }
                }
            }
            "update_tile" => {
                let Some(id) = obj.get("id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                let folder_id = obj.get("folder_id").and_then(speed_dial::JsonVal::as_u64);
                let target_folder_id = obj.get("target_folder_id").and_then(speed_dial::JsonVal::as_u64);
                if !self.is_home_tile_accessible(tab_id, id, folder_id) {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                if let Some(tfid) = target_folder_id
                    && !self.is_home_folder_accessible(tab_id, tfid)
                {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                let title = obj.get("title").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let url = obj.get("url").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let accent = obj
                    .get("accent")
                    .and_then(speed_dial::JsonVal::as_str)
                    .and_then(TileAccent::from_key)
                    .unwrap_or(TileAccent::Default);
                let pin_action_str = obj.get("pin_action").and_then(speed_dial::JsonVal::as_str).unwrap_or("keep");
                let pin_str = obj.get("pin").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let pin_action = match pin_action_str {
                    "set" => PinAction::Set(pin_str.to_string()),
                    "clear" => PinAction::Clear,
                    _ => PinAction::Keep,
                };
                let relock = matches!(pin_action, PinAction::Set(_));
                match self
                    .speed_dial
                    .update_tile(id, folder_id, target_folder_id, title, url, accent, pin_action)
                {
                    Ok(()) => {
                        if let Some(saved_url) = self.speed_dial.find_tile(id, target_folder_id).map(|t| t.url.clone()) {
                            self.ensure_favicon_for_url(&saved_url);
                        }
                        if relock {
                            for u in self.home_unlocked.values_mut() {
                                u.tiles.remove(&id);
                            }
                        }
                        self.sync_all_home_tabs();
                        self.send_home_reply(tab_id, req_id, true, None);
                    }
                    Err(e) => {
                        let msg = speed_dial::localize_error(&e, lang);
                        self.send_home_reply(tab_id, req_id, false, Some(&msg));
                    }
                }
            }
            "update_folder" => {
                let Some(id) = obj.get("id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                if !self.is_home_folder_accessible(tab_id, id) {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                let title = obj.get("title").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let accent = obj
                    .get("accent")
                    .and_then(speed_dial::JsonVal::as_str)
                    .and_then(TileAccent::from_key)
                    .unwrap_or(TileAccent::Default);
                let pin_action_str = obj.get("pin_action").and_then(speed_dial::JsonVal::as_str).unwrap_or("keep");
                let pin_str = obj.get("pin").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let pin_action = match pin_action_str {
                    "set" => PinAction::Set(pin_str.to_string()),
                    "clear" => PinAction::Clear,
                    _ => PinAction::Keep,
                };
                let relock = matches!(pin_action, PinAction::Set(_));
                match self.speed_dial.update_folder(id, title, accent, pin_action) {
                    Ok(()) => {
                        if relock {
                            for u in self.home_unlocked.values_mut() {
                                u.folders.remove(&id);
                            }
                        }
                        self.sync_all_home_tabs();
                        self.send_home_reply(tab_id, req_id, true, None);
                    }
                    Err(e) => {
                        let msg = speed_dial::localize_error(&e, lang);
                        self.send_home_reply(tab_id, req_id, false, Some(&msg));
                    }
                }
            }
            "delete_tile" => {
                let Some(id) = obj.get("id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                let folder_id = obj.get("folder_id").and_then(speed_dial::JsonVal::as_u64);
                if !self.is_home_tile_accessible(tab_id, id, folder_id) {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                if self.speed_dial.delete_tile(id, folder_id) {
                    for u in self.home_unlocked.values_mut() {
                        u.tiles.remove(&id);
                    }
                    self.sync_all_home_tabs();
                    self.send_home_reply(tab_id, req_id, true, None);
                } else {
                    self.send_home_reply(tab_id, req_id, false, None);
                }
            }
            "delete_folder" => {
                let Some(id) = obj.get("id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                let keep_children = obj.get("keep_children").and_then(speed_dial::JsonVal::as_bool).unwrap_or(false);
                if !self.is_home_folder_accessible(tab_id, id) {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                if self.speed_dial.delete_folder(id, keep_children) {
                    for u in self.home_unlocked.values_mut() {
                        u.folders.remove(&id);
                    }
                    self.sync_all_home_tabs();
                    self.send_home_reply(tab_id, req_id, true, None);
                } else {
                    self.send_home_reply(tab_id, req_id, false, None);
                }
            }
            "move_item" => {
                let kind = obj.get("kind").and_then(speed_dial::JsonVal::as_str).unwrap_or("tile");
                let Some(id) = obj.get("id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                let from_folder_id = obj.get("from_folder_id").and_then(speed_dial::JsonVal::as_u64);
                let to_folder_id = obj.get("to_folder_id").and_then(speed_dial::JsonVal::as_u64);
                let to_index = obj.get("to_index").and_then(speed_dial::JsonVal::as_u64).map(|v| v as usize);
                if let Some(fid) = from_folder_id
                    && !self.is_home_folder_accessible(tab_id, fid)
                {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                if let Some(tfid) = to_folder_id
                    && !self.is_home_folder_accessible(tab_id, tfid)
                {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                let ok = self
                    .speed_dial
                    .move_item(kind == "folder", id, from_folder_id, to_folder_id, to_index);
                if ok {
                    self.sync_all_home_tabs();
                }
                self.send_home_reply(tab_id, req_id, ok, None);
            }
            "verify_pin" => {
                let target_kind = obj.get("target_kind").and_then(speed_dial::JsonVal::as_str).unwrap_or("tile");
                let Some(id) = obj.get("id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                let folder_id = obj.get("folder_id").and_then(speed_dial::JsonVal::as_u64);
                let pin = obj.get("pin").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let purpose = obj.get("purpose").and_then(speed_dial::JsonVal::as_str).unwrap_or("open");
                let new_tab = obj.get("new_tab").and_then(speed_dial::JsonVal::as_bool).unwrap_or(false);
                let wrong_msg = lang.pick("Неверный PIN-код", "Incorrect PIN");

                if target_kind == "folder" {
                    if !self.speed_dial.verify_folder_pin(id, pin) {
                        self.send_home_reply(tab_id, req_id, false, Some(wrong_msg));
                        return;
                    }
                    if purpose == "open_all" {
                        let urls: Vec<String> = self
                            .speed_dial
                            .find_folder(id)
                            .map(|f| {
                                f.children
                                    .iter()
                                    .filter(|c| {
                                        c.pin.is_none()
                                            || self.home_unlocked.get(&tab_id).is_some_and(|u| u.is_tile_unlocked(c.id))
                                    })
                                    .map(|c| c.url.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        for url in urls {
                            let _ = self.create_tab(Some(&url), None);
                        }
                        self.send_home_reply(tab_id, req_id, true, None);
                        return;
                    }
                    self.home_unlocked.entry(tab_id).or_default().folders.insert(id);
                    self.push_home_state(tab_id);
                    self.send_home_reply(tab_id, req_id, true, None);
                } else {
                    if let Some(fid) = folder_id
                        && !self.is_home_folder_accessible(tab_id, fid)
                    {
                        self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                        return;
                    }
                    if !self.speed_dial.verify_tile_pin(id, folder_id, pin) {
                        self.send_home_reply(tab_id, req_id, false, Some(wrong_msg));
                        return;
                    }
                    if purpose == "open" {
                        if let Some(url) = self.speed_dial.find_tile(id, folder_id).map(|t| t.url.clone()) {
                            self.navigate_from_home(tab_id, &url, new_tab);
                        }
                        self.send_home_reply(tab_id, req_id, true, None);
                    } else {
                        self.home_unlocked.entry(tab_id).or_default().tiles.insert(id);
                        self.push_home_state(tab_id);
                        self.send_home_reply(tab_id, req_id, true, None);
                    }
                }
            }
            "lock_item" => {
                let target_kind = obj.get("target_kind").and_then(speed_dial::JsonVal::as_str).unwrap_or("tile");
                if let Some(id) = obj.get("id").and_then(speed_dial::JsonVal::as_u64)
                    && let Some(u) = self.home_unlocked.get_mut(&tab_id)
                {
                    if target_kind == "folder" {
                        u.folders.remove(&id);
                    } else {
                        u.tiles.remove(&id);
                    }
                    if u.is_empty() {
                        self.home_unlocked.remove(&tab_id);
                    }
                }
                self.push_home_state(tab_id);
                self.send_home_reply(tab_id, req_id, true, None);
            }
            _ => {
                self.send_home_reply(tab_id, req_id, false, None);
            }
        }
    }

    fn end_tab_drag(&mut self, cancel: bool) {
        if !self.browser.has_tab_drag() && !self.tab_drag_captured {
            return;
        }
        if self.tab_drag_captured {
            self.tab_drag_captured = false;
            release_mouse_capture(&self.window);
        }
        let changed = if cancel {
            self.browser.cancel_tab_drag()
        } else {
            self.browser.finish_tab_drag()
        };
        if changed {
            self.sync_all_home_tabs();
        }
        self.update_hover();
        self.window.request_redraw();
    }

    fn end_field_drag(&mut self) {
        if !self.browser.has_field_drag() && !self.field_drag_captured {
            return;
        }
        if self.field_drag_captured {
            self.field_drag_captured = false;
            release_mouse_capture(&self.window);
        }
        if self.browser.end_field_drag() {
            self.last_press = None;
        }
        self.update_hover();
        self.window.request_redraw();
    }

    fn toggle_maximize(&self) {
        self.window.set_maximized(!self.window.is_maximized());
    }

    fn update_hover(&mut self) {
        match self.overlay {
            Some(OverlayKind::Settings) => {
                self.drag_slider();
                // Пока тянем ползунок, «наведён» он, где бы ни был курсор
                let hit = match self.ui.dragging {
                    Some(DragTarget::Slider(f)) => UiHit::Slider(f),
                    Some(DragTarget::ColorChannel(f, ch)) => UiHit::ColorSlider(f, ch),
                    None => self.ui.hit(self.cursor),
                };
                if hit != self.ui.hover() {
                    self.ui.set_hover(hit);
                    let icon = match hit {
                        UiHit::SearchBox | UiHit::NumberInput(_) => CursorIcon::Text,
                        h if h.clickable() => CursorIcon::Pointer,
                        _ => CursorIcon::Default,
                    };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::History) => {
                let hit = self.history_ui.hit(self.cursor);
                if hit != self.history_ui.hover() {
                    self.history_ui.set_hover(hit);
                    let icon = if hit.is_text_input() {
                        CursorIcon::Text
                    } else if hit.clickable() {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::Downloads) => {
                let hit = self.downloads_ui.hit(self.cursor);
                if hit != self.downloads_ui.hover() {
                    self.downloads_ui.set_hover(hit);
                    let icon = if hit.is_text_input() {
                        CursorIcon::Text
                    } else if hit.clickable() {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::Extensions) => {
                let hit = self.ext_ui.hit(self.cursor);
                if hit != self.ext_ui.hover() {
                    self.ext_ui.set_hover(hit);
                    let icon = match hit {
                        ExtHit::SearchBox => CursorIcon::Text,
                        h if h.clickable() => CursorIcon::Pointer,
                        _ => CursorIcon::Default,
                    };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::Passwords) => {
                let hit = self.pm_ui.hit(self.cursor);
                if hit != self.pm_ui.hover() {
                    self.pm_ui.set_hover(hit);
                    let icon = if hit.is_text_input() {
                        CursorIcon::Text
                    } else if hit.clickable() {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::Cookies) => {
                let hit = self.cookies_ui.hit(self.cursor);
                if hit != self.cookies_ui.hover() {
                    self.cookies_ui.set_hover(hit);
                    let icon = if hit.is_text_input() {
                        CursorIcon::Text
                    } else if hit.clickable() {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::PageInfo) => {
                let hit = self.page_info_ui.hit(self.cursor);
                if hit != self.page_info_ui.hover() {
                    self.page_info_ui.set_hover(hit);
                    let icon = if hit.clickable() { CursorIcon::Pointer } else { CursorIcon::Default };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::IncognitoInfo) => {
                let hit = self.incognito_ui.hit(self.cursor);
                if hit != self.incognito_ui.hover() {
                    self.incognito_ui.set_hover(hit);
                    let icon = if hit.clickable() { CursorIcon::Pointer } else { CursorIcon::Default };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::ContextMenu) => {
                self.drag_context_menu_volume();
                let hit = match self.context_menu_ui.volume_dragging {
                    Some(idx) => ContextMenuHit::VolumeSlider(idx),
                    None => self.context_menu_ui.hit(self.cursor),
                };
                if hit != self.context_menu_ui.hover() {
                    self.context_menu_ui.set_hover(hit);
                    let icon = if hit.clickable() { CursorIcon::Pointer } else { CursorIcon::Default };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::UpdatePopup) => {
                let hit = self.update_ui.hit(self.cursor);
                if hit != self.update_ui.hover() {
                    self.update_ui.set_hover(hit);
                    let icon = if hit.clickable() { CursorIcon::Pointer } else { CursorIcon::Default };
                    self.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            None => {}
        }
        if self.browser.has_field_drag() {
            if self.browser.hover != Hit::Address {
                self.browser.hover = Hit::Address;
                self.set_cursor(CursorIcon::Text);
                self.window.request_redraw();
            }
            return;
        }
        if let Some(drag_id) = self.browser.dragging_tab_id() {
            if self.browser.hover != Hit::Tab(drag_id) {
                self.browser.hover = Hit::Tab(drag_id);
                self.set_cursor(CursorIcon::Default);
                self.window.request_redraw();
            }
            return;
        }
        let hit = self.browser.hit(self.cursor);
        if hit != self.browser.hover {
            self.browser.hover = hit;
            use ResizeDirection::*;
            let icon = match hit {
                Hit::Resize(North | South) => CursorIcon::NsResize,
                Hit::Resize(East | West) => CursorIcon::EwResize,
                Hit::Resize(NorthWest | SouthEast) => CursorIcon::NwseResize,
                Hit::Resize(NorthEast | SouthWest) => CursorIcon::NeswResize,
                Hit::Address => CursorIcon::Text,
                Hit::SiteInfo
                | Hit::TabAudio(_)
                | Hit::IncognitoBadge
                | Hit::SavePromptAccept
                | Hit::SavePromptDismiss
                | Hit::DownloadPill => {
                    CursorIcon::Pointer
                }
                _ => CursorIcon::Default,
            };
            self.set_cursor(icon);
            self.window.request_redraw();
        }
    }

    fn mouse(&mut self, state: ElementState, button: MouseButton) {
        match self.overlay {
            Some(OverlayKind::Settings) => {
                let hit = self.ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => {
                        if hit != UiHit::HotkeyResetAll {
                            self.ui.set_confirm_reset_all(false);
                        }
                        if self.ui.is_editing_number() && !matches!(hit, UiHit::NumberInput(_)) {
                            self.commit_number_edit();
                        }
                        if matches!(hit, UiHit::Panel | UiHit::SearchBox | UiHit::NumberInput(_))
                            && self.ui.is_recording_hotkey()
                        {
                            self.ui.cancel_recording();
                        }
                        match hit {
                            UiHit::Outside => self.ui.close(),
                            UiHit::NumberInput(Field::SettingsHeightStretch) => {
                                self.ui.focus_number_input(
                                    Field::SettingsHeightStretch,
                                    self.settings.settings_height_stretch,
                                );
                            }
                            UiHit::Slider(f) => {
                                self.ui.dragging = Some(DragTarget::Slider(f));
                                self.drag_slider();
                            }
                            UiHit::ColorSlider(f, ch) => {
                                self.ui.dragging = Some(DragTarget::ColorChannel(f, ch));
                                self.drag_slider();
                            }
                            h if h.clickable() => self.ui.set_pressed(Some(h)),
                            _ => {}
                        }
                    }
                    (MouseButton::Left, ElementState::Released) => {
                        if self.ui.dragging.take().is_some() {
                            self.save_and_sync_settings();
                            self.update_hover();
                        } else if self.ui.take_pressed() == Some(hit) {
                            self.apply_ui(hit);
                        }
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::History) => {
                let hit = self.history_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => match hit {
                        HistoryHit::Outside => self.history_ui.close(),
                        h if h.clickable() => self.history_ui.set_pressed(Some(h)),
                        _ => {}
                    },
                    (MouseButton::Left, ElementState::Released) if self.history_ui.take_pressed() == Some(hit) => {
                        let active_url = self.active_tab_url();
                        let action = self.history_ui.apply_hit(hit, &self.history, &active_url, self.settings.lang);
                        self.run_history_action(action);
                    }
                    (MouseButton::Middle, ElementState::Pressed) => match hit {
                        HistoryHit::OpenEntry(_) | HistoryHit::ReopenClosed(_) => {
                            self.history_ui.set_pressed(Some(hit));
                        }
                        _ => {}
                    },
                    (MouseButton::Middle, ElementState::Released) if self.history_ui.take_pressed() == Some(hit) => {
                        let action = self.history_ui.apply_middle_hit(hit, &self.history);
                        self.run_history_action(action);
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::Downloads) => {
                let hit = self.downloads_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => match hit {
                        DownloadsHit::Outside => self.downloads_ui.close(),
                        h if h.clickable() => self.downloads_ui.set_pressed(Some(h)),
                        _ => {}
                    },
                    (MouseButton::Left, ElementState::Released) if self.downloads_ui.take_pressed() == Some(hit) => {
                        let action = self.downloads_ui.apply_hit(hit, &self.downloads, self.settings.lang);
                        self.run_downloads_action(action);
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::Extensions) => {
                let hit = self.ext_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => {
                        if !matches!(hit, ExtHit::Remove(_)) {
                            self.ext_ui.confirm_remove = None;
                        }
                        match hit {
                            ExtHit::Outside => self.ext_ui.close(),
                            h if h.clickable() => self.ext_ui.set_pressed(Some(h)),
                            _ => {}
                        }
                    }
                    (MouseButton::Left, ElementState::Released) if self.ext_ui.take_pressed() == Some(hit) => {
                        self.apply_ext_ui(hit);
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::Passwords) => {
                let hit = self.pm_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => {
                        self.passwords.touch();
                        if !matches!(hit, PmHit::DeleteEntry(_)) {
                            self.pm_ui.confirm_delete = None;
                        }
                        match hit {
                            PmHit::Outside => {
                                self.pending_auto_hello = false;
                                self.pm_ui.close();
                            }
                            h if h.clickable() => self.pm_ui.set_pressed(Some(h)),
                            _ => {}
                        }
                    }
                    (MouseButton::Left, ElementState::Released) if self.pm_ui.take_pressed() == Some(hit) => {
                        let active_url = self.active_tab_url();
                        let action = self.pm_ui.apply_hit(hit, &self.passwords, &active_url, self.settings.lang);
                        self.run_pm_action(action);
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::Cookies) => {
                let hit = self.cookies_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => match hit {
                        CookieHit::Outside => self.cookies_ui.close(),
                        h if h.clickable() => self.cookies_ui.set_pressed(Some(h)),
                        _ => {}
                    },
                    (MouseButton::Left, ElementState::Released) if self.cookies_ui.take_pressed() == Some(hit) => {
                        let active_url = self.active_tab_url();
                        let action = self.cookies_ui.apply_hit(hit, &self.cookies, &active_url, self.settings.lang);
                        self.run_cookie_action(action);
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::PageInfo) => {
                let hit = self.page_info_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => match hit {
                        PageInfoHit::Outside => {
                            let target_id = self.page_info_target_tab_id();
                            if self.page_info_ui.view == PageInfoView::Prompt
                                && let Some(req) = self.site_perms.pending_for_tab(target_id)
                            {
                                let id = req.id;
                                self.run_page_info_action(PageInfoAction::DismissPending(id));
                            } else {
                                self.page_info_ui.close();
                            }
                        }
                        h if h.clickable() => self.page_info_ui.set_pressed(Some(h)),
                        _ => {}
                    },
                    (MouseButton::Left, ElementState::Released) if self.page_info_ui.take_pressed() == Some(hit) => {
                        let target_url = self.tab_url(self.page_info_target_tab_id());
                        let action = self.page_info_ui.apply_hit(hit, &target_url, &self.site_perms);
                        self.run_page_info_action(action);
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::IncognitoInfo) => {
                let hit = self.incognito_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => match hit {
                        IncognitoHit::Outside => self.incognito_ui.close(),
                        h if h.clickable() => self.incognito_ui.set_pressed(Some(h)),
                        _ => {}
                    },
                    (MouseButton::Left, ElementState::Released)
                        if self.incognito_ui.take_pressed() == Some(hit) =>
                    {
                        match self.incognito_ui.apply_hit(hit) {
                            IncognitoAction::None | IncognitoAction::ClosePopover => {}
                            IncognitoAction::NewIncognitoWindow => {
                                self.open_incognito_window(None);
                            }
                            IncognitoAction::CloseIncognitoWindow => {
                                self.begin_close();
                            }
                        }
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::ContextMenu) => {
                let hit = self.context_menu_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => match hit {
                        ContextMenuHit::Outside => self.close_context_menu(),
                        ContextMenuHit::VolumeSlider(idx) => {
                            self.context_menu_ui.volume_dragging = Some(idx);
                            self.drag_context_menu_volume();
                        }
                        h if h.clickable() => self.context_menu_ui.set_pressed(Some(h)),
                        _ => {}
                    },
                    (MouseButton::Left, ElementState::Released) => {
                        if self.context_menu_ui.volume_dragging.take().is_some() {
                            self.update_hover();
                        } else if self.context_menu_ui.take_pressed() == Some(hit) {
                            match hit {
                                ContextMenuHit::VolumeMute(idx) => {
                                    if let Some(tab_id) = self.context_menu_ui.volume_row_tab_id(idx) {
                                        self.toggle_tab_booster_mute(tab_id);
                                    }
                                }
                                ContextMenuHit::VolumeReset(idx) => {
                                    if let Some(tab_id) = self.context_menu_ui.volume_row_tab_id(idx) {
                                        self.set_tab_volume(tab_id, sound_booster::VOLUME_DEFAULT);
                                    }
                                }
                                _ => {
                                    if let Some(action) = self.context_menu_ui.action_for_hit(hit) {
                                        self.run_context_menu_action(action);
                                    }
                                }
                            }
                        }
                    }
                    (MouseButton::Right, ElementState::Released) => {
                        let bhit = self.browser.hit(self.cursor);
                        let on_toolbar_strip = matches!(bhit, Hit::Nothing)
                            && self.cursor.1 >= browser::STRIP_H
                            && self.cursor.1 < browser::TOP_H;
                        match bhit {
                            Hit::Tab(id) | Hit::TabClose(id) | Hit::TabAudio(id) if self.settings.tab_menu_enabled => {
                                self.open_tab_context_menu(id, self.cursor);
                            }
                            Hit::ToolbarButton(_) => self.open_toolbar_settings(),
                            _ if on_toolbar_strip => self.open_toolbar_settings(),
                            _ => self.close_context_menu(),
                        }
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            Some(OverlayKind::UpdatePopup) => {
                let hit = self.update_ui.hit(self.cursor);
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => match hit {
                        UpdateHit::Outside => {
                            if !self.update_state.is_installing() {
                                self.update_state.popup_dismissed_session = true;
                                self.update_ui.close();
                            }
                        }
                        h if h.clickable() => self.update_ui.set_pressed(Some(h)),
                        _ => {}
                    },
                    (MouseButton::Left, ElementState::Released)
                        if self.update_ui.take_pressed() == Some(hit) =>
                    {
                        let action = self.update_ui.action_for_hit(hit);
                        self.run_update_ui_action(action);
                    }
                    _ => {}
                }
                self.window.request_redraw();
                return;
            }
            None => {}
        }
        let hit = self.browser.hit(self.cursor);
        match (button, state) {
            (MouseButton::Left, ElementState::Pressed) => {
                let now = Instant::now();
                let click_count = match self.last_press {
                    Some((t, h, p, count))
                        if h == hit
                            && now - t < Duration::from_millis(450)
                            && (self.cursor.0 - p.0).abs() <= 4.0
                            && (self.cursor.1 - p.1).abs() <= 4.0 =>
                    {
                        if hit == Hit::Address {
                            (count % 3) + 1
                        } else {
                            (count % 2) + 1
                        }
                    }
                    _ => 1,
                };
                self.last_press = Some((now, hit, self.cursor, click_count));
                let double = click_count == 2;

                if hit != Hit::Address {
                    self.end_field_drag();
                    self.browser.blur_field();
                }
                match hit {
                    Hit::Caption if double => self.toggle_maximize(),
                    Hit::Caption => {
                        self.browser.middle_pressed = None;
                        let _ = self.window.drag_window();
                    }
                    Hit::Resize(d) => {
                        self.browser.middle_pressed = None;
                        let _ = self.window.drag_resize_window(d);
                    }
                    Hit::Tab(id) => {
                        self.activate(id);
                        if self.overlay.is_none() && self.browser.begin_tab_drag(id, self.cursor.0) {
                            self.tab_drag_captured = capture_mouse(&self.window);
                        }
                    }
                    Hit::Address => {
                        let was_focused = self.browser.field.focused;
                        if !was_focused {
                            self.focus_field();
                        }
                        self.browser.begin_field_press(
                            &mut self.fonts,
                            self.cursor.0,
                            click_count,
                            self.mods.shift_key(),
                            was_focused,
                        );
                        self.field_drag_captured = capture_mouse(&self.window);
                        self.set_cursor(CursorIcon::Text);
                    }
                    Hit::TabClose(_)
                    | Hit::TabAudio(_)
                    | Hit::Button(_)
                    | Hit::ToolbarButton(_)
                    | Hit::SiteInfo
                    | Hit::IncognitoBadge
                    | Hit::SavePromptAccept
                    | Hit::SavePromptDismiss
                    | Hit::DownloadPill => {
                        self.browser.pressed = Some(hit)
                    }
                    Hit::Nothing => {}
                }
                self.window.request_redraw();
            }
            (MouseButton::Left, ElementState::Released) => {
                if self.browser.has_field_drag() || self.field_drag_captured {
                    self.end_field_drag();
                    return;
                }
                if self.browser.has_tab_drag() || self.tab_drag_captured {
                    self.end_tab_drag(false);
                    return;
                }
                let pressed = self.browser.pressed.take();
                if pressed == Some(hit) {
                    match hit {
                        Hit::TabClose(id) => {
                            if !self.close_tab(id) {
                                self.begin_close();
                            }
                        }
                        Hit::TabAudio(id) => {
                            if self.settings.tab_menu_enabled {
                                let anchor = self.browser.tab_audio_anchor(id).unwrap_or(self.cursor);
                                self.open_tab_context_menu(id, anchor);
                            } else {
                                self.toggle_tab_booster_mute(id);
                            }
                        }
                        Hit::Button(b) => self.click(b),
                        Hit::ToolbarButton(tb) => self.click_toolbar_button(tb),
                        Hit::SiteInfo => {
                            let view = if self.site_perms.pending_for_tab(self.browser.active).is_some() {
                                PageInfoView::Prompt
                            } else {
                                PageInfoView::Main
                            };
                            self.open_page_info(view);
                        }
                        Hit::IncognitoBadge => {
                            self.toggle_overlay(OverlayKind::IncognitoInfo);
                        }
                        Hit::SavePromptAccept => {
                            let _ = self.passwords.accept_pending_save();
                            self.sync_password_indicators();
                        }
                        Hit::SavePromptDismiss => {
                            self.passwords.pending_save = None;
                            self.sync_password_indicators();
                        }
                        Hit::DownloadPill => {
                            self.toggle_overlay(OverlayKind::Downloads);
                        }
                        _ => {}
                    }
                }
                self.window.request_redraw();
            }
            (MouseButton::Right, ElementState::Released) => {
                if self.browser.is_dragging_tab() || self.browser.has_field_drag() {
                    return;
                }
                let on_toolbar_strip =
                    matches!(hit, Hit::Nothing) && self.cursor.1 >= browser::STRIP_H && self.cursor.1 < browser::TOP_H;
                match hit {
                    Hit::Tab(id) | Hit::TabClose(id) | Hit::TabAudio(id) => {
                        self.open_tab_context_menu(id, self.cursor);
                    }
                    Hit::ToolbarButton(_) => self.open_toolbar_settings(),
                    _ if on_toolbar_strip => self.open_toolbar_settings(),
                    _ => {}
                }
            }
            (MouseButton::Middle, ElementState::Pressed) => {
                if self.browser.is_dragging_tab() || self.browser.has_field_drag() {
                    return;
                }
                self.browser.press_middle(hit);
            }
            (MouseButton::Middle, ElementState::Released) => {
                if self.browser.is_dragging_tab() || self.browser.has_field_drag() {
                    return;
                }
                if let Some(action) = self.browser.release_middle(hit) {
                    match action {
                        MiddleAction::CloseTab(id) => {
                            if !self.close_tab(id) {
                                self.begin_close();
                            }
                        }
                        MiddleAction::NewTab => self.new_tab(None),
                    }
                }
            }
            _ => {}
        }
    }

    fn click(&mut self, b: Btn) {
        match b {
            Btn::Back => self.nav("history.back()"),
            Btn::Forward => self.nav("history.forward()"),
            Btn::Reload => {
                if self.browser.active_loading() {
                    self.stop_loading();
                } else {
                    self.reload();
                }
            }
            Btn::NewTab => self.new_tab(None),
            Btn::Min => self.window.set_minimized(true),
            Btn::Max => self.toggle_maximize(),
            Btn::Close => self.begin_close(),
        }
    }

    fn click_toolbar_button(&mut self, tb: ToolbarButton) {
        match tb {
            ToolbarButton::History => self.toggle_overlay(OverlayKind::History),
            ToolbarButton::Downloads => self.toggle_overlay(OverlayKind::Downloads),
            ToolbarButton::Passwords => self.toggle_overlay(OverlayKind::Passwords),
            ToolbarButton::Cookies => self.toggle_overlay(OverlayKind::Cookies),
            ToolbarButton::Extensions => self.toggle_overlay(OverlayKind::Extensions),
            ToolbarButton::SitePermissions => self.open_site_permissions_view(),
            ToolbarButton::Incognito => {
                self.open_incognito_window(None);
            }
            ToolbarButton::Home => self.go_home(),
            ToolbarButton::Settings => self.toggle_overlay(OverlayKind::Settings),
        }
    }

    fn key(&mut self, ev: &KeyEvent) {
        let ctrl = primary_mod_down(self.mods);
        let shift = self.mods.shift_key();
        let alt = self.mods.alt_key();
        let focused = self.browser.field.focused;

        // Горячие клавиши — по физической клавише, чтобы работали в любой раскладке
        if let PhysicalKey::Code(code) = ev.physical_key {
            let hk_ctrl = primary_mod_for_code(self.mods, code);
            if self.overlay.is_none() && self.browser.is_dragging_tab() && code == KeyCode::Escape {
                self.end_tab_drag(true);
                return;
            }
            if self.overlay.is_none() && !focused && !ev.repeat && code == KeyCode::Escape && self.browser.active_loading() {
                self.stop_loading();
                return;
            }
            // Запись нового сочетания в параметрах перехватывает нажатия до срабатывания текущих хоткеев
            if self.overlay == Some(OverlayKind::Settings) && self.ui.is_open() && self.ui.is_recording_hotkey() {
                if !ev.repeat {
                    self.handle_hotkey_recording(code, primary_mod_for_recording(self.mods), shift, alt);
                }
                self.window.request_redraw();
                return;
            }
            if !ev.repeat {
                hotkeys::release(); // новое нажатие: автоповтор прежней клавиши закончился
            }
            if let Some(hk) = hotkeys::by_code(code, hk_ctrl, shift, alt) {
                hotkeys::hold(hk);
                if !ev.repeat || hk.action.repeats() {
                    self.run_action(hk.action);
                }
                self.window.request_redraw();
                return;
            }
            // Автоповтор клавиши сочетания, когда модификатор уже отпустили, — не печатаем
            if ev.repeat && hotkeys::is_held_code(code) {
                return;
            }
            if let Some(kind) = self.overlay {
                // Управление открытым меню с клавиатуры
                match kind {
                    OverlayKind::Settings if self.ui.is_open() => {
                        self.settings_key(code, ev, ctrl, shift, alt);
                        self.window.request_redraw();
                    }
                    OverlayKind::History if self.history_ui.is_open() => {
                        self.history_key(code, ev, ctrl, shift, alt);
                        self.window.request_redraw();
                    }
                    OverlayKind::Downloads if self.downloads_ui.is_open() => {
                        self.downloads_key(code, ev, ctrl, shift, alt);
                        self.window.request_redraw();
                    }
                    OverlayKind::Extensions if self.ext_ui.is_open() => {
                        self.extensions_key(code, ev, ctrl, alt);
                        self.window.request_redraw();
                    }
                    OverlayKind::Passwords if self.pm_ui.is_open() => {
                        self.passwords_key(code, ev, ctrl, shift, alt);
                        self.window.request_redraw();
                    }
                    OverlayKind::Cookies if self.cookies_ui.is_open() => {
                        self.cookies_key(code, ev, ctrl, shift, alt);
                        self.window.request_redraw();
                    }
                    OverlayKind::PageInfo if self.page_info_ui.is_open() => {
                        match code {
                            KeyCode::Escape => {
                                let target_id = self.page_info_target_tab_id();
                                let pid = self.site_perms.pending_for_tab(target_id).map(|r| r.id);
                                let action = self.page_info_ui.handle_escape(pid);
                                self.run_page_info_action(action);
                            }
                            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                                let d = if code == KeyCode::ArrowUp { -1.0 } else { 1.0 };
                                let (ax, ay) = self.browser.site_info_anchor();
                                self.page_info_ui.scroll_at((ax + 60.0, ay + 80.0), d * panel::WHEEL_STEP);
                            }
                            _ => {}
                        }
                        self.window.request_redraw();
                    }
                    OverlayKind::IncognitoInfo if self.incognito_ui.is_open() => {
                        if code == KeyCode::Escape {
                            self.incognito_ui.close();
                        }
                        self.window.request_redraw();
                    }
                    OverlayKind::ContextMenu if self.context_menu_ui.is_open() => {
                        let step = if shift { 1 } else { 5 };
                        match code {
                            KeyCode::Escape => {
                                if !self.context_menu_ui.close_submenu() {
                                    self.close_context_menu();
                                }
                            }
                            KeyCode::ArrowDown => {
                                self.context_menu_ui.move_selection(1);
                            }
                            KeyCode::ArrowUp => {
                                self.context_menu_ui.move_selection(-1);
                            }
                            KeyCode::ArrowRight => {
                                if let Some((_, tab_id, cur)) = self.context_menu_ui.active_volume_row() {
                                    self.set_tab_volume(tab_id, sound_booster::step_volume(cur, step));
                                } else {
                                    self.context_menu_ui.open_selected_submenu();
                                }
                            }
                            KeyCode::ArrowLeft => {
                                if let Some((_, tab_id, cur)) = self.context_menu_ui.active_volume_row() {
                                    self.set_tab_volume(tab_id, sound_booster::step_volume(cur, -step));
                                } else {
                                    self.context_menu_ui.close_submenu();
                                }
                            }
                            KeyCode::Home => {
                                if let Some((_, tab_id, _)) = self.context_menu_ui.active_volume_row() {
                                    self.set_tab_volume(tab_id, sound_booster::VOLUME_MIN);
                                }
                            }
                            KeyCode::End => {
                                if let Some((_, tab_id, _)) = self.context_menu_ui.active_volume_row() {
                                    self.set_tab_volume(tab_id, sound_booster::VOLUME_MAX);
                                }
                            }
                            KeyCode::KeyM if !ev.repeat => {
                                if let Some((_, tab_id, _)) = self
                                    .context_menu_ui
                                    .active_volume_row()
                                    .or_else(|| self.context_menu_ui.first_volume_row())
                                {
                                    self.toggle_tab_booster_mute(tab_id);
                                }
                            }
                            KeyCode::KeyR | KeyCode::Digit0 if !ev.repeat => {
                                if let Some((_, tab_id, _)) = self
                                    .context_menu_ui
                                    .active_volume_row()
                                    .or_else(|| self.context_menu_ui.first_volume_row())
                                {
                                    self.set_tab_volume(tab_id, sound_booster::VOLUME_DEFAULT);
                                }
                            }
                            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => {
                                if let Some((_, tab_id, _)) = self.context_menu_ui.active_volume_row() {
                                    self.toggle_tab_booster_mute(tab_id);
                                } else if let Some(action) = self.context_menu_ui.activate_selected() {
                                    self.run_context_menu_action(action);
                                }
                            }
                            _ => {}
                        }
                        self.window.request_redraw();
                    }
                    OverlayKind::UpdatePopup if self.update_ui.is_open() => {
                        match code {
                            KeyCode::Escape if !self.update_state.is_installing() => {
                                self.update_state.popup_dismissed_session = true;
                                self.update_ui.close();
                            }
                            KeyCode::Enter | KeyCode::NumpadEnter
                                if !self.update_state.is_busy() && self.update_state.available.is_some() =>
                            {
                                self.start_update_download();
                            }
                            _ => {}
                        }
                        self.window.request_redraw();
                    }
                    _ => {}
                }
                return;
            }
            let handled = match (ctrl, alt, code) {
                (true, false, KeyCode::KeyA) if focused => {
                    self.end_field_drag();
                    self.browser.field.select_all();
                    true
                }
                (true, false, KeyCode::KeyC | KeyCode::KeyX) if focused => {
                    let selected = self.browser.field.selected_text().to_string();
                    if !selected.is_empty() {
                        if let Some(cb) = self.clipboard() {
                            let _ = cb.set_text(selected);
                        }
                        if code == KeyCode::KeyX {
                            self.end_field_drag();
                            self.browser.field.delete_selection();
                        }
                    }
                    true
                }
                (true, false, KeyCode::KeyV) if focused => {
                    if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
                        self.end_field_drag();
                        let one_line = text.replace(['\r', '\n'], " ");
                        self.browser.field.insert(one_line.trim());
                    }
                    true
                }
                _ => false,
            };
            if handled {
                self.window.request_redraw();
                return;
            }
        }

        if !focused {
            return;
        }
        let is_modifier_key = matches!(
            ev.logical_key,
            Key::Named(NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super)
        );
        if !is_modifier_key && (self.browser.has_field_drag() || self.field_drag_captured) {
            self.end_field_drag();
        }
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => self.submit(),
            Key::Named(NamedKey::Escape) => {
                self.browser.revert_field();
                if let Some(t) = self.browser.active_tab() {
                    let _ = t.webview.focus();
                }
            }
            Key::Named(NamedKey::Backspace) => self.browser.field.backspace(ctrl),
            Key::Named(NamedKey::Delete) => self.browser.field.delete(ctrl),
            Key::Named(NamedKey::ArrowLeft) => {
                let f = &mut self.browser.field;
                if shift {
                    let i = if ctrl { f.word_left() } else { f.prev_char() };
                    f.extend_to(i);
                } else if let Some(sel) = f.selection_range() {
                    f.move_to(sel.start);
                } else {
                    let i = if ctrl { f.word_left() } else { f.prev_char() };
                    f.move_to(i);
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                let f = &mut self.browser.field;
                if shift {
                    let i = if ctrl { f.word_right() } else { f.next_char() };
                    f.extend_to(i);
                } else if let Some(sel) = f.selection_range() {
                    f.move_to(sel.end);
                } else {
                    let i = if ctrl { f.word_right() } else { f.next_char() };
                    f.move_to(i);
                }
            }
            Key::Named(NamedKey::Home) => {
                let f = &mut self.browser.field;
                if shift {
                    f.extend_to(0);
                } else {
                    f.move_to(0);
                }
            }
            Key::Named(NamedKey::End) => {
                let f = &mut self.browser.field;
                let n = f.text.len();
                if shift {
                    f.extend_to(n);
                } else {
                    f.move_to(n);
                }
            }
            _ => {
                // AltGr = Ctrl+Alt — тоже печатает символы
                if !ctrl || alt {
                    if let Some(text) = &ev.text {
                        self.browser.field.insert(text);
                    }
                }
            }
        }
        self.window.request_redraw();
    }

    fn key_up(&mut self, ev: &KeyEvent) {
        if let PhysicalKey::Code(code) = ev.physical_key {
            if hotkeys::is_held_code(code) {
                hotkeys::release();
            }
        }
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }
}

fn incognito_window_title(lang: Lang) -> &'static str {
    lang.pick("Violet — Инкогнито", "Violet — Incognito")
}

fn primary_mod_down(mods: ModifiersState) -> bool {
    #[cfg(target_os = "macos")]
    {
        mods.super_key()
    }
    #[cfg(not(target_os = "macos"))]
    {
        mods.control_key()
    }
}

fn primary_mod_for_code(mods: ModifiersState, code: KeyCode) -> bool {
    #[cfg(target_os = "macos")]
    {
        mods.super_key() || (code == KeyCode::Tab && mods.control_key())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = code;
        mods.control_key()
    }
}

fn primary_mod_for_recording(mods: ModifiersState) -> bool {
    #[cfg(target_os = "macos")]
    {
        mods.super_key() || mods.control_key()
    }
    #[cfg(not(target_os = "macos"))]
    {
        mods.control_key()
    }
}

fn capture_window_state(window: &Window) -> Option<window_state::WindowState> {
    #[cfg(target_os = "windows")]
    {
        hwnd_of(window).and_then(window_state::WindowState::capture)
    }
    #[cfg(not(target_os = "windows"))]
    {
        window_state::WindowState::capture_window(window)
    }
}

fn save_window_state(window: &Window) {
    if let Some(ws) = capture_window_state(window) {
        ws.save();
    }
}

fn stop_webview_loading(webview: &wry::WebView) {
    #[cfg(target_os = "windows")]
    unsafe {
        let _ = webview.webview().Stop();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = webview.evaluate_script("window.stop()");
    }
}

fn set_tab_clipped(t: &mut browser::Tab, clipped: bool) {
    #[cfg(target_os = "windows")]
    {
        set_webview_clipped(t.webview.hwnd(), clipped);
        t.reveal.clipped = clipped;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = clipped;
        t.reveal.clipped = false;
    }
}

/// JS-мост для `WKWebView` на macOS:
/// - эмулирует `window.chrome.webview` поверх `window.ipc.postMessage` (для «Главной», `view-source:` и захвата паролей);
/// - перехватывает активные хоткеи Violet синхронно (не трогая Cmd+C/V/X/A/Z внутри форм);
/// - перехватывает ПКМ для кастомного GPU-меню Violet (с учётом режима Violet / системное WebKit);
/// - отслеживает SPA-переходы (`history.pushState` / `replaceState` / `popstate`).
#[cfg(not(target_os = "windows"))]
fn mac_page_bridge_script(settings: &Settings) -> String {
    let hotkeys_json = hotkeys::js_bindings_json(&settings.hotkeys);
    let mode = match settings.page_menu_mode {
        PageMenuMode::Violet => "violet",
        PageMenuMode::System => "system",
    };
    let empty = settings.page_menu_items.is_empty();
    format!(
        r#"(function(){{
if (window.__violetMacBridgeInstalled) return;
window.__violetMacBridgeInstalled = true;
window.__violetMacHotkeys = {hotkeys_json};
window.__violetPageMenu = {{mode:"{mode}",empty:{empty}}};
var listeners = new Set();
window.chrome = window.chrome || {{}};
window.chrome.webview = window.chrome.webview || {{
  postMessage: function(msg) {{
    try {{
      if (window.ipc && typeof window.ipc.postMessage === 'function') {{
        window.ipc.postMessage(typeof msg === 'string' ? msg : JSON.stringify(msg));
      }}
    }} catch(_) {{}}
  }},
  addEventListener: function(type, fn) {{
    if (type === 'message' && typeof fn === 'function') listeners.add(fn);
  }},
  removeEventListener: function(type, fn) {{
    if (type === 'message') listeners.delete(fn);
  }},
  _dispatchFromHost: function(data) {{
    var ev = {{ data: data }};
    listeners.forEach(function(fn) {{
      try {{ fn(ev); }} catch(_) {{}}
    }});
  }}
}};
document.addEventListener('keydown', function(e) {{
  var list = window.__violetMacHotkeys;
  if (!list || !list.length || !e.code) return;
  var primary = (e.code === 'Tab') ? (e.ctrlKey || e.metaKey) : e.metaKey;
  var c = primary ? 1 : 0, s = e.shiftKey ? 1 : 0, a = e.altKey ? 1 : 0;
  for (var i = 0; i < list.length; i++) {{
    var b = list[i];
    if (b[0] === e.code && b[1] === c && b[2] === s && b[3] === a) {{
      e.preventDefault();
      e.stopPropagation();
      try {{
        if (window.ipc && window.ipc.postMessage) {{
          window.ipc.postMessage('VIOLET_MAC_KEY|' + e.code + '|' + c + '|' + s + '|' + a + '|' + (e.repeat ? 1 : 0));
        }}
      }} catch(_) {{}}
      return;
    }}
  }}
}}, true);
document.addEventListener('contextmenu', function(e) {{
  var cfg = window.__violetPageMenu || {{mode:'violet',empty:false}};
  if (cfg.mode === 'system') {{
    if (cfg.empty) {{ e.preventDefault(); }}
    return;
  }}
  e.preventDefault();
  e.stopPropagation();
  if (cfg.empty) return;
  var el = e.target;
  var tag = el && el.tagName ? el.tagName.toUpperCase() : '';
  var editable = !!(el && (el.isContentEditable || tag === 'TEXTAREA' || (tag === 'INPUT' && !/^(button|submit|reset|checkbox|radio|file|image|color|range)$/i.test(el.type || ''))));
  var link = el && el.closest ? el.closest('a[href]') : null;
  var media = el && el.closest ? el.closest('img,video,audio') : null;
  var kind = 'page';
  var sourceUri = '';
  if (media) {{
    var mt = (media.tagName || '').toLowerCase();
    if (mt === 'img') kind = 'image';
    else if (mt === 'video') kind = 'video';
    else if (mt === 'audio') kind = 'audio';
    sourceUri = media.currentSrc || media.src || '';
  }}
  var sel = '';
  try {{ sel = (window.getSelection ? String(window.getSelection()) : '').trim(); }} catch(_) {{}}
  if (kind === 'page' && sel.length > 0) kind = 'selected_text';
  var dpr = window.devicePixelRatio || 1;
  var payload = {{
    x: Math.max(0, Math.round(e.clientX * dpr)),
    y: Math.max(0, Math.round(e.clientY * dpr)),
    kind: kind,
    editable: editable,
    mainFrame: window === window.top,
    pageUri: location.href || '',
    linkUri: link ? (link.href || '') : '',
    linkText: link ? (link.innerText || link.textContent || '').trim().slice(0, 200) : '',
    sourceUri: sourceUri,
    selection: sel.slice(0, 2000)
  }};
  try {{
    if (window.ipc && window.ipc.postMessage) {{
      window.ipc.postMessage('VIOLET_MAC_CTX|' + JSON.stringify(payload));
    }}
  }} catch(_) {{}}
}}, true);
if (window === window.top) {{
  var lastHref = location.href;
  var emitHref = function() {{
    var h = location.href;
    if (h && h !== lastHref) {{
      lastHref = h;
      try {{
        if (window.ipc && window.ipc.postMessage) {{
          window.ipc.postMessage('VIOLET_MAC_URL|' + h);
        }}
      }} catch(_) {{}}
    }}
  }};
  ['pushState', 'replaceState'].forEach(function(m) {{
    var orig = history[m];
    if (typeof orig === 'function') {{
      history[m] = function() {{
        var r = orig.apply(this, arguments);
        emitHref();
        return r;
      }};
    }}
  }});
  window.addEventListener('popstate', emitHref);
  window.addEventListener('hashchange', emitHref);
}}
}})();"#
    )
}

/// Горячие клавиши, пока фокус внутри страницы: клавиатуру тогда получает WebView2,
/// а не наше окно. Перехватываем сочетания из таблицы до того, как их увидит сайт.
#[cfg(target_os = "windows")]
fn hook_hotkeys(webview: &wry::WebView, proxy: WindowProxy) {
    use webview2_com::AcceleratorKeyPressedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP,
        COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP,
        COREWEBVIEW2_PHYSICAL_KEY_STATUS,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT};

    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            args.KeyEventKind(&mut kind)?;
            let mut vk = 0u32;
            args.VirtualKey(&mut vk)?;
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP {
                if hotkeys::is_held_vk(vk) {
                    hotkeys::release();
                }
                return Ok(());
            }
            if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
                return Ok(());
            }
            let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
            args.PhysicalKeyStatus(&mut status)?;
            let repeat = status.WasKeyDown.as_bool();
            if !repeat {
                hotkeys::release(); // новое нажатие: автоповтор прежней клавиши закончился
            }
            let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
            let ctrl = down(VK_CONTROL);
            let shift = down(VK_SHIFT);
            let alt = down(VK_MENU);
            if let Some(hk) = hotkeys::by_vk(vk, ctrl, shift, alt) {
                if hotkeys::is_native_webview_devtools_combo(hk.action, vk, ctrl, shift, alt) {
                    // Пропускаем нативный ускоритель в WebView2 (переключение DevTools по F12/Ctrl+Shift+I,
                    // выбор элемента по Ctrl+Shift+C, переход сразу в Консоль по Ctrl+Shift+J).
                    if repeat {
                        args.SetHandled(true)?;
                    }
                } else {
                    hotkeys::hold(hk);
                    args.SetHandled(true)?;
                    let _ = proxy.send_event(UserEvent::Hotkey(hk.action, repeat));
                }
            } else if hotkeys::is_native_webview_devtools_key(vk, ctrl, shift, alt) {
                // Пользователь снял или переназначил встроенный хоткей DevTools — блокируем штатный ускоритель WebView2
                args.SetHandled(true)?;
            } else if repeat && hotkeys::is_held_vk(vk) {
                // Автоповтор клавиши сочетания после отпущенного модификатора — сайту не отдаём
                args.SetHandled(true)?;
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = webview.controller().add_AcceleratorKeyPressed(&handler, &mut token);
    }
}

/// Подписывается напрямую на события навигации WebView2 (`NavigationStarting`,
/// `ContentLoading`, `DOMContentLoaded`, `NavigationCompleted`) с передачей `NavigationId`.
#[cfg(target_os = "windows")]
fn hook_navigation_events(
    webview: &wry::WebView,
    tab_id: u64,
    proxy: WindowProxy,
    ua_edge_mode: Arc<AtomicBool>,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_2;
    use webview2_com::{
        ContentLoadingEventHandler, DOMContentLoadedEventHandler, NavigationCompletedEventHandler,
        NavigationStartingEventHandler, take_pwstr,
    };
    use windows_core::{Interface, PWSTR};

    let wv = webview.webview();

    let p_start = proxy.clone();
    let start_handler = NavigationStartingEventHandler::create(Box::new(move |wv, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            let mut uri_pw = PWSTR::null();
            let url = if args.Uri(&mut uri_pw).is_ok() { take_pwstr(uri_pw) } else { String::new() };
            if let Some(wv) = wv {
                user_agent::sync_for_navigation(&wv, &url, &ua_edge_mode);
            }
            let mut nav_id = 0u64;
            let _ = args.NavigationId(&mut nav_id);
            let _ = p_start.send_event(UserEvent::Nav(tab_id, NavEvent::Starting { nav_id, url }));
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = wv.add_NavigationStarting(&start_handler, &mut token);
    }

    let p_content = proxy.clone();
    let content_handler = ContentLoadingEventHandler::create(Box::new(move |wv, args| {
        let (Some(wv), Some(args)) = (wv, args) else { return Ok(()) };
        unsafe {
            let mut pw = PWSTR::null();
            let url = if wv.Source(&mut pw).is_ok() { take_pwstr(pw) } else { String::new() };
            let mut nav_id = 0u64;
            let _ = args.NavigationId(&mut nav_id);
            let _ = p_content.send_event(UserEvent::Nav(tab_id, NavEvent::ContentLoading { nav_id, url }));
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = wv.add_ContentLoading(&content_handler, &mut token);
    }

    if let Ok(wv2) = wv.cast::<ICoreWebView2_2>() {
        let p_dom = proxy.clone();
        let dom_handler = DOMContentLoadedEventHandler::create(Box::new(move |wv, args| {
            let (Some(wv), Some(args)) = (wv, args) else { return Ok(()) };
            unsafe {
                let mut pw = PWSTR::null();
                let url = if wv.Source(&mut pw).is_ok() { take_pwstr(pw) } else { String::new() };
                let mut nav_id = 0u64;
                let _ = args.NavigationId(&mut nav_id);
                let _ = p_dom.send_event(UserEvent::Nav(tab_id, NavEvent::DomContentLoaded { nav_id, url }));
            }
            Ok(())
        }));
        let mut token = 0i64;
        unsafe {
            let _ = wv2.add_DOMContentLoaded(&dom_handler, &mut token);
        }
    }

    let p_done = proxy;
    let done_handler = NavigationCompletedEventHandler::create(Box::new(move |wv, args| {
        let (Some(wv), Some(args)) = (wv, args) else { return Ok(()) };
        unsafe {
            let mut pw = PWSTR::null();
            let url = if wv.Source(&mut pw).is_ok() { take_pwstr(pw) } else { String::new() };
            let mut nav_id = 0u64;
            let _ = args.NavigationId(&mut nav_id);
            let _ = p_done.send_event(UserEvent::Nav(tab_id, NavEvent::Completed { nav_id, url }));
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = wv.add_NavigationCompleted(&done_handler, &mut token);
    }
}

/// Отслеживает смену адреса страницы, включая SPA-переходы (`history.pushState`)
/// в Chrome Web Store, Microsoft Edge Add-ons и на обычных веб-приложениях.
#[cfg(target_os = "windows")]
fn hook_source_changed(webview: &wry::WebView, tab_id: u64, proxy: WindowProxy) {
    use webview2_com::{SourceChangedEventHandler, take_pwstr};
    use windows_core::PWSTR;

    let handler = SourceChangedEventHandler::create(Box::new(move |wv, _| {
        let Some(wv) = wv else { return Ok(()) };
        unsafe {
            let mut pw = PWSTR::null();
            if wv.Source(&mut pw).is_ok() {
                let url = take_pwstr(pw);
                if !url.is_empty() {
                    let _ = proxy.send_event(UserEvent::UrlChanged(tab_id, url));
                }
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = webview.webview().add_SourceChanged(&handler, &mut token);
    }
}

/// Принимает IPC-сообщения напрямую от WebView2 (`add_WebMessageReceived`):
/// - от доверенных магазинов расширений (`StoreIpc`);
/// - от перехватчика отправки форм входа (`PmCapture`, origin проверяется через `args.Source()`).
#[cfg(target_os = "windows")]
fn hook_web_ipc(webview: &wry::WebView, tab_id: u64, proxy: WindowProxy) {
    use webview2_com::{WebMessageReceivedEventHandler, take_pwstr};
    use windows_core::PWSTR;

    let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        unsafe {
            let mut src_pw = PWSTR::null();
            if args.Source(&mut src_pw).is_err() {
                return Ok(());
            }
            let src = take_pwstr(src_pw);
            let mut msg_pw = PWSTR::null();
            if args.TryGetWebMessageAsString(&mut msg_pw).is_err() {
                return Ok(());
            }
            let body = take_pwstr(msg_pw);
            if body.starts_with("VIOLET_SRC_SNAP|") {
                let _ = proxy.send_event(UserEvent::SourceSnap(tab_id, body));
                return Ok(());
            }
            if ext_store::is_trusted_store_url(&src) {
                let _ = proxy.send_event(UserEvent::StoreIpc(tab_id, src.clone(), body.clone()));
            }
            if body.contains("\"violet_pm\"")
                && passwords::parse_url_origin(&src).is_some_and(|(secure, _, _)| secure)
            {
                let _ = proxy.send_event(UserEvent::PmCapture(tab_id, src.clone(), body.clone()));
            }
            if (src == "about:blank" || src.starts_with("data:")) && body.contains("\"violet_home\"") {
                let _ = proxy.send_event(UserEvent::HomeIpc(tab_id, src.clone(), body.clone()));
            }
            if (src == "about:blank" || src.starts_with("data:")) && body.contains("\"violet_source_ui\"") {
                let _ = proxy.send_event(UserEvent::SourceUiIpc(tab_id, src, body));
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        let _ = webview.webview().add_WebMessageReceived(&handler, &mut token);
    }
}

/// Отключает встроенный в Edge/WebView2 менеджер автосохранения паролей, чтобы работал только Violet.
#[cfg(target_os = "windows")]
fn disable_webview_password_autosave(webview: &wry::WebView) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings4;
    use windows_core::Interface;
    unsafe {
        if let Ok(settings) = webview.webview().Settings()
            && let Ok(s4) = settings.cast::<ICoreWebView2Settings4>()
        {
            let _ = s4.SetIsPasswordAutosaveEnabled(false);
        }
    }
}

/// Регистрирует скрипт перехвата отправки форм входа асинхронно для каждой новой вкладки.
#[cfg(target_os = "windows")]
fn register_pm_capture_script_async(webview: &wry::WebView) {
    use webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler;
    use windows_core::HSTRING;
    let js = HSTRING::from(passwords::LOGIN_CAPTURE_INIT_SCRIPT);
    let noop = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
    unsafe {
        let _ = webview.webview().AddScriptToExecuteOnDocumentCreated(&js, &noop);
    }
}

#[cfg(target_os = "windows")]
fn hwnd_of(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(windows::Win32::Foundation::HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn nswindow_of(window: &Window) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::AppKit(h) => unsafe {
            let view = h.ns_view.as_ptr() as *const objc2_app_kit::NSView;
            view.as_ref()?.window()
        },
        _ => None,
    }
}

fn capture_mouse(window: &Window) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, SetCapture};
        let Some(hwnd) = hwnd_of(window) else { return false };
        unsafe {
            let _ = SetCapture(hwnd);
            GetCapture() == hwnd
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        false
    }
}

fn release_mouse_capture(window: &Window) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture};
        let Some(hwnd) = hwnd_of(window) else { return };
        unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
    }
}

fn has_mouse_capture(window: &Window) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetCapture;
        let Some(hwnd) = hwnd_of(window) else { return false };
        unsafe { GetCapture() == hwnd }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        false
    }
}

/// DWM-«плащ» (Windows) / прозрачность (macOS): окно существует и рисуется, но на экране
/// его не видно, пока страница не отрисована — без белой вспышки.
fn set_cloak(window: &Window, cloak: bool) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
        let Some(hwnd) = hwnd_of(window) else { return };
        let value: i32 = cloak as i32; // Win32 BOOL
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                &value as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        if cloak {
            set_alpha(window, Some(0));
        }
    }
}

/// Период обновления монитора, с. От него зависит шаг каждого кадра анимаций.
fn refresh_period(m: Option<&MonitorHandle>) -> f32 {
    let hz = m.and_then(|m| m.refresh_rate_millihertz()).map_or(0.0, |mhz| mhz as f32 / 1000.0);
    // 0 и 1 Гц — «частота по умолчанию» у некоторых драйверов: тогда считаем 60
    1.0 / if (24.0..=1000.0).contains(&hz) { hz } else { 60.0 }
}

/// Шаг времени `dt` для очередного кадра анимаций.
/// - После простоя (`gap > 3 * frame_dt`) начинаем с одного периода монитора, без рывка.
/// - При внеочередной перерисовке внутри одного кадра (`gap < 0.5 * frame_dt`, например клик
///   или движение курсора сразу после VSync) берём реальный `gap`, чтобы анимация не прыгала вперёд.
/// - В установившемся VSync-ритме сглаживаем дрожание часов до целого числа периодов монитора.
fn compute_frame_dt(gap: f32, frame_dt: f32) -> f32 {
    if !gap.is_finite() || gap <= 0.0 {
        return 0.0;
    }
    if gap > frame_dt * 3.0 {
        frame_dt
    } else if gap < frame_dt * 0.5 {
        gap
    } else {
        frame_dt * (gap / frame_dt).round().max(1.0)
    }
}

#[cfg(target_os = "windows")]
struct VsyncShared {
    armed: bool,
    stop: bool,
    frame_ns: u64,
    monitor_gen: u64,
}

/// Фоновый VSync-таймер для `PresentMode::Mailbox` на Windows.
/// В покое спит на `Condvar` (0% CPU). Во время анимаций будит окно в такт композитору (`DwmFlush`)
/// или высокоточному таймеру Windows (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`), если DWM недоступен
/// либо идёт медленнее текущего монитора (разногерцовые мониторы). Главный Win32/WebView2-поток
/// при этом не блокируется на ожидании VSync.
#[cfg(target_os = "windows")]
struct VsyncPacer {
    shared: Arc<(std::sync::Mutex<VsyncShared>, std::sync::Condvar)>,
}

#[cfg(target_os = "windows")]
impl VsyncPacer {
    fn new(window: Arc<Window>, frame_dt: f32) -> Self {
        let frame_ns = ((frame_dt.clamp(0.001, 0.1) as f64) * 1_000_000_000.0).round() as u64;
        let shared = Arc::new((
            std::sync::Mutex::new(VsyncShared {
                armed: false,
                stop: false,
                frame_ns,
                monitor_gen: 0,
            }),
            std::sync::Condvar::new(),
        ));
        let bg = Arc::clone(&shared);
        let _ = std::thread::Builder::new().name("violet-vsync".into()).spawn(move || {
            vsync_thread_main(window, bg);
        });
        Self { shared }
    }

    fn schedule(&self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock()
            && !st.armed
        {
            st.armed = true;
            cvar.notify_one();
        }
    }

    fn cancel(&self) {
        let (lock, _) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.armed = false;
        }
    }

    fn set_frame_dt(&self, frame_dt: f32) {
        let frame_ns = ((frame_dt.clamp(0.001, 0.1) as f64) * 1_000_000_000.0).round() as u64;
        let (lock, _) = &*self.shared;
        if let Ok(mut st) = lock.lock()
            && st.frame_ns != frame_ns
        {
            st.frame_ns = frame_ns;
            st.monitor_gen = st.monitor_gen.wrapping_add(1);
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for VsyncPacer {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.stop = true;
            st.armed = false;
            cvar.notify_one();
        }
    }
}

#[cfg(target_os = "windows")]
fn vsync_thread_main(
    window: Arc<Window>,
    shared: Arc<(std::sync::Mutex<VsyncShared>, std::sync::Condvar)>,
) {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimerEx,
        TIMER_ALL_ACCESS, WaitForSingleObject,
    };

    let timer: Option<HANDLE> = unsafe {
        CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0).ok()
    };
    let sleep_ns = |ns: u64| {
        if let Some(h) = timer {
            let due_100ns = -((ns / 100).max(1) as i64);
            let ok = unsafe { SetWaitableTimerEx(h, &due_100ns, 0, None, None, None, 0).is_ok() };
            if ok {
                unsafe {
                    let _ = WaitForSingleObject(h, INFINITE);
                }
                return;
            }
        }
        std::thread::sleep(Duration::from_nanos(ns));
    };

    let (lock, cvar) = &*shared;
    let mut use_timer = false;
    let mut last_mon_gen = 0u64;
    let mut fast_streak = 0u8;
    let mut slow_streak = 0u8;

    loop {
        let (target_ns, mon_gen) = {
            let Ok(mut st) = lock.lock() else { break };
            while !st.armed && !st.stop {
                let Ok(next) = cvar.wait(st) else { return };
                st = next;
            }
            if st.stop {
                break;
            }
            (st.frame_ns, st.monitor_gen)
        };

        if mon_gen != last_mon_gen {
            last_mon_gen = mon_gen;
            use_timer = false;
            fast_streak = 0;
            slow_streak = 0;
        }

        if !use_timer {
            let t0 = Instant::now();
            let dwm_ok = unsafe { DwmFlush().is_ok() };
            let elapsed_ns = t0.elapsed().as_nanos() as u64;
            if !dwm_ok {
                use_timer = true;
                sleep_ns(target_ns);
            } else if elapsed_ns < 2_000_000 {
                fast_streak = fast_streak.saturating_add(1);
                slow_streak = 0;
                if fast_streak >= 2 {
                    use_timer = true;
                    sleep_ns(target_ns.saturating_sub(elapsed_ns).max(1_000_000));
                }
            } else if elapsed_ns > target_ns.saturating_mul(135) / 100 {
                slow_streak = slow_streak.saturating_add(1);
                fast_streak = 0;
                if slow_streak >= 2 {
                    use_timer = true;
                }
            } else {
                fast_streak = 0;
                slow_streak = 0;
            }
        } else {
            sleep_ns(target_ns);
        }

        let fire = {
            let Ok(mut st) = lock.lock() else { break };
            if st.stop {
                break;
            }
            let was = st.armed;
            st.armed = false;
            was
        };
        if fire {
            window.request_redraw();
        }
    }

    if let Some(h) = timer {
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}

/// Длительность появления и исчезания окна, с (делится на «Скорость анимаций»)
const FADE_IN: f32 = 0.18;
const FADE_OUT: f32 = 0.14;

/// Сколько держать снимок под страницей после закрытия параметров (с запасом:
/// обычно страница появляется через кадр-другой)
const PATCH_HOLD: Duration = Duration::from_millis(400);

/// Шаг опроса и таймеры первичного показа новой вкладки (пока WebView2 подгоняет внутренние окна)
const TAB_REVEAL_POLL: Duration = Duration::from_millis(4);
/// Обычный запасной таймер (если D3D-окна нет, например при программном рендере)
const TAB_REVEAL_TIMEOUT: Duration = Duration::from_millis(400);
/// Запасной таймер, когда `Intermediate D3D Window` застрял в половинном размере — держим
/// обрезку дольше, пока идут 1px-толчки переразмеривания
const TAB_REVEAL_D3D_TIMEOUT: Duration = Duration::from_millis(1500);
/// Пауза удержания ширины (w - 1), чтобы Chromium не склеил два SetBounds в один
const D3D_NUDGE_HOLD: Duration = Duration::from_millis(20);
/// Пауза перед повторным 1px-толчком и перед первым толчком (даём Chromium шанс самому сменить размер)
const D3D_NUDGE_FIRST_DELAY: Duration = Duration::from_millis(20);
const D3D_NUDGE_RETRY: Duration = Duration::from_millis(80);
/// Пауза после завершения 1px-толчка, чтобы GPU-процесс успел вывести полноразмерный кадр
const D3D_NUDGE_SETTLE: Duration = Duration::from_millis(20);
const D3D_NUDGE_MAX: u8 = 4;
/// Если на холодном старте GPU `Intermediate D3D Window` ещё не появился к таймауту,
/// недолго присматриваем за ним, чтобы переразмерить при позднем появлении
const D3D_LATE_WATCH: Duration = Duration::from_secs(2);
const D3D_LATE_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct ChildStatus {
    win1_sized: bool,
    d3d_ok: bool,
    d3d_undersized: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RevealDecision {
    Wait,
    Nudge,
    Unclip,
}

fn decide_tab_reveal(
    st: ChildStatus,
    wait_load: bool,
    elapsed: Duration,
    nudge_count: u8,
    since_last_nudge: Option<Duration>,
) -> RevealDecision {
    if st.d3d_undersized && elapsed < TAB_REVEAL_D3D_TIMEOUT {
        let can_nudge = nudge_count < D3D_NUDGE_MAX
            && match since_last_nudge {
                None => elapsed >= D3D_NUDGE_FIRST_DELAY,
                Some(dt) => dt >= D3D_NUDGE_RETRY,
            };
        return if can_nudge { RevealDecision::Nudge } else { RevealDecision::Wait };
    }
    let settled = since_last_nudge.is_none_or(|dt| dt >= D3D_NUDGE_SETTLE);
    let ready = (!wait_load && st.win1_sized && st.d3d_ok && !st.d3d_undersized && settled)
        || (!st.d3d_undersized && elapsed >= TAB_REVEAL_TIMEOUT)
        || elapsed >= TAB_REVEAL_D3D_TIMEOUT;
    if ready { RevealDecision::Unclip } else { RevealDecision::Wait }
}

/// Включает невидимый режим прогрева вкладки (Windows: обрезаем `WRY_WEBVIEW` пустым регионом 0×0,
/// macOS: сразу выставляем границы и показываем `WKWebView`).
fn begin_clipped_reveal(t: &mut browser::Tab, bounds: Rect) {
    #[cfg(target_os = "windows")]
    {
        if !t.reveal.clipped {
            set_webview_clipped(t.webview.hwnd(), true);
            t.reveal.clipped = true;
        }
        t.reveal.since = Some(Instant::now());
        t.reveal.nudge_restore_at = None;
        let _ = t.webview.set_bounds(bounds);
        let _ = t.webview.set_visible(true);
    }
    #[cfg(not(target_os = "windows"))]
    {
        t.reveal.ready = true;
        t.reveal.clipped = false;
        t.reveal.since = None;
        t.reveal.nudge_restore_at = None;
        let _ = t.webview.set_bounds(bounds);
        let _ = t.webview.set_visible(true);
    }
}

/// Включает скрытый живой режим WebView2 без перехвата фокуса: контейнер обрезан пустым
/// регионом 0×0 (`SetWindowRgn`), но `IsVisible = true`, чтобы Chromium отрисовывал изменения
/// страницы за кадром для немедленного `CapturePreview`.
#[cfg(target_os = "windows")]
fn show_webview_clipped_noactivate(t: &mut browser::Tab, bounds: Rect) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow};
    let hwnd = t.webview.hwnd();
    if !t.reveal.clipped {
        set_webview_clipped(hwnd, true);
        t.reveal.clipped = true;
    }
    let _ = t.webview.set_bounds(bounds);
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = t.webview.controller().SetIsVisible(true);
    }
}

/// Обрезает контейнер WebView2 (вместе со всеми дочерними окнами, включая DirectComposition
/// `Intermediate D3D Window`) пустым регионом 0×0 или возвращает нормальную прямоугольную область.
#[cfg(target_os = "windows")]
fn set_webview_clipped(wv_hwnd: windows::Win32::Foundation::HWND, clipped: bool) {
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
    unsafe {
        if clipped {
            let rgn = CreateRectRgn(0, 0, 0, 0);
            if !rgn.is_invalid() && SetWindowRgn(wv_hwnd, Some(rgn), true) == 0 {
                let _ = DeleteObject(rgn.into());
            }
        } else {
            let _ = SetWindowRgn(wv_hwnd, None, true);
        }
    }
}

/// Глушит звук закрываемой вкладки сразу при закрытии (пока её WebView дожидается
/// завершения анимации полосы вкладок перед уничтожением).
fn mute_webview(webview: &wry::WebView) {
    #[cfg(target_os = "windows")]
    {
        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8;
        use windows_core::Interface;
        if let Ok(wv8) = webview.webview().cast::<ICoreWebView2_8>() {
            unsafe {
                let _ = wv8.SetIsMuted(true);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        site_permissions::set_tab_muted(webview, true);
    }
}

/// Регистрирует скрипт магазинов расширений асинхронно, чтобы не блокировать `build_as_child`
/// до первичного `set_bounds` и ускорить открытие обычных вкладок.
#[cfg(target_os = "windows")]
fn register_store_script_async(webview: &wry::WebView) {
    use webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler;
    use windows_core::HSTRING;
    let js = HSTRING::from(ext_store::STORE_INIT_SCRIPT);
    let noop = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
    unsafe {
        let _ = webview.webview().AddScriptToExecuteOnDocumentCreated(&js, &noop);
    }
}

/// Проверяет размеры внутренних окон WebView2 (`Chrome_WidgetWin_0`, `Chrome_WidgetWin_1`,
/// `Chrome_RenderWidgetHostHWND` и `Intermediate D3D Window`), чтобы не показать вкладку,
/// пока они стоят в начальном половинном размере с чёрной подложкой.
#[cfg(target_os = "windows")]
fn inspect_webview_children(wv_hwnd: windows::Win32::Foundation::HWND, expected: (i32, i32)) -> ChildStatus {
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW, GetWindowRect};
    use windows_core::BOOL;

    let mut st = ChildStatus::default();
    unsafe {
        let mut container = RECT::default();
        if GetWindowRect(wv_hwnd, &mut container).is_err() {
            return st;
        }
        let cw = container.right - container.left;
        let ch = container.bottom - container.top;
        if cw <= 0 || ch <= 0 || (cw - expected.0).abs() > 2 || (ch - expected.1).abs() > 2 {
            return st;
        }
        let mut children: Vec<HWND> = Vec::new();
        unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
            let list = unsafe { &mut *(lp.0 as *mut Vec<HWND>) };
            list.push(h);
            BOOL(1)
        }
        let _ = EnumChildWindows(Some(wv_hwnd), Some(collect), LPARAM(&mut children as *mut _ as isize));

        let mut saw_win1 = false;
        let mut widgets_ok = true;
        for h in children {
            let mut buf = [0u16; 64];
            let n = GetClassNameW(h, &mut buf) as usize;
            let cls = String::from_utf16_lossy(&buf[..n]);
            let mut wr = RECT::default();
            if GetWindowRect(h, &mut wr).is_err() {
                continue;
            }
            let w = wr.right - wr.left;
            let hh = wr.bottom - wr.top;
            match cls.as_str() {
                "Chrome_WidgetWin_0" | "Chrome_WidgetWin_1" | "Chrome_RenderWidgetHostHWND" => {
                    if cls == "Chrome_WidgetWin_1" {
                        saw_win1 = true;
                    }
                    if (wr.left - container.left).abs() > 2
                        || (wr.top - container.top).abs() > 2
                        || (w - cw).abs() > 2
                        || (hh - ch).abs() > 2
                    {
                        widgets_ok = false;
                    }
                }
                "Intermediate D3D Window" => {
                    if w < cw - 2 || hh < ch - 2 {
                        st.d3d_undersized = true;
                    } else {
                        st.d3d_ok = true;
                    }
                }
                _ => {}
            }
        }
        st.win1_sized = saw_win1 && widgets_ok;
    }
    st
}

/// Красит в цвет страницы также прямые дочерние окна нашего процесса внутри контейнера
/// (`Chrome_WidgetWin_0`), у которых по умолчанию чёрная кисть `#000000`.
#[cfg(target_os = "windows")]
fn set_dark_background_children(wv_hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{GW_CHILD, GetWindow, GetWindowThreadProcessId};
    let my_pid = std::process::id();
    unsafe {
        if let Ok(child) = GetWindow(wv_hwnd, GW_CHILD) {
            let mut pid = 0u32;
            let _ = GetWindowThreadProcessId(child, Some(&mut pid));
            if pid == my_pid {
                set_dark_background(child);
            }
        }
    }
}

/// Доля пройденной анимации окна, 0..=1
fn fade_k(t0: Instant, dur: f32) -> f32 {
    (t0.elapsed().as_secs_f32() * anim::speed() / dur).min(1.0)
}

/// Прозрачность всего окна (вместе со страницей). None — обычное непрозрачное окно.
fn set_alpha(window: &Window, alpha: Option<u8>) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes,
            SetWindowLongPtrW, WS_EX_LAYERED,
        };
        let Some(hwnd) = hwnd_of(window) else { return };
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let layered = ex & WS_EX_LAYERED.0 as isize != 0;
            match alpha {
                Some(a) => {
                    if !layered {
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as isize);
                    }
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), a, LWA_ALPHA);
                }
                None if layered => {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED.0 as isize));
                }
                None => {}
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(w) = nswindow_of(window) {
            w.setAlphaValue(alpha.map_or(1.0, |a| a as f64 / 255.0));
        }
    }
}

/// Красит «подложку» окна (то, что Windows показывает, пока нет кадра) в цвет темы.
/// По умолчанию она белая — отсюда белые вспышки при запуске, новой вкладке и закрытии.
#[cfg(target_os = "windows")]
fn set_dark_background(hwnd: windows::Win32::Foundation::HWND) {
    use std::sync::OnceLock;
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Gdi::CreateSolidBrush;
    use windows::Win32::UI::WindowsAndMessaging::{GCLP_HBRBACKGROUND, SetClassLongPtrW};
    static BRUSH: OnceLock<isize> = OnceLock::new();
    let brush = *BRUSH.get_or_init(|| {
        let c = theme::PAGE_BG;
        let (r, g, b) = ((c[0] * 255.0) as u32, (c[1] * 255.0) as u32, (c[2] * 255.0) as u32);
        unsafe { CreateSolidBrush(COLORREF(r | (g << 8) | (b << 16))).0 as isize }
    });
    unsafe {
        SetClassLongPtrW(hwnd, GCLP_HBRBACKGROUND, brush);
    }
}

#[cfg(target_os = "macos")]
fn set_dark_background_window(window: &Window, incognito: bool) {
    if let Some(w) = nswindow_of(window) {
        let c = if incognito { theme::INCOGNITO_PAGE_BG } else { theme::PAGE_BG };
        let color = objc2_app_kit::NSColor::colorWithSRGBRed_green_blue_alpha(
            c[0] as f64,
            c[1] as f64,
            c[2] as f64,
            1.0,
        );
        w.setBackgroundColor(Some(&color));
    }
}

/// Текст из адресной строки → URL (или поиск в Google)
fn encode_search_query(s: &str) -> String {
    let mut q = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => q.push(b as char),
            b' ' => q.push('+'),
            _ => {
                use std::fmt::Write;
                let _ = write!(q, "%{b:02X}");
            }
        }
    }
    q
}

fn search_url(query: &str, search: Search) -> String {
    search.url(&encode_search_query(query))
}

fn to_url(s: &str, search: Search) -> String {
    if let Some(vs) = page_source::normalize_view_source_input(s) {
        return vs;
    }
    let looks_like_url = !s.contains(' ')
        && (s.contains("://")
            || s.starts_with("about:")
            || s.starts_with("localhost")
            || (s.contains('.') && !s.starts_with('.') && !s.ends_with('.')));
    if looks_like_url {
        if s.contains("://") || s.starts_with("about:") {
            s.to_string()
        } else if s.starts_with("localhost") {
            format!("http://{s}")
        } else {
            format!("https://{s}")
        }
    } else {
        let mut q = String::with_capacity(s.len() * 3);
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => q.push(b as char),
                b' ' => q.push('+'),
                _ => q.push_str(&format!("%{b:02X}")),
            }
        }
        search.url(&q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_waits_for_load_and_full_size_children() {
        let ok = ChildStatus { win1_sized: true, d3d_ok: true, d3d_undersized: false };
        assert_eq!(decide_tab_reveal(ok, true, Duration::from_millis(50), 0, None), RevealDecision::Wait);
        assert_eq!(decide_tab_reveal(ok, false, Duration::from_millis(50), 0, None), RevealDecision::Unclip);

        let no_d3d = ChildStatus { win1_sized: true, d3d_ok: false, d3d_undersized: false };
        assert_eq!(decide_tab_reveal(no_d3d, false, Duration::from_millis(50), 0, None), RevealDecision::Wait);
        assert_eq!(decide_tab_reveal(no_d3d, false, TAB_REVEAL_TIMEOUT, 0, None), RevealDecision::Unclip);
    }

    #[test]
    fn reveal_nudges_undersized_d3d_and_waits_for_settle() {
        let bad = ChildStatus { win1_sized: true, d3d_ok: false, d3d_undersized: true };
        // До первой задержки ждём, не трогая размеры
        assert_eq!(decide_tab_reveal(bad, false, Duration::from_millis(10), 0, None), RevealDecision::Wait);
        // Пора делать первый 1px-толчок
        assert_eq!(decide_tab_reveal(bad, false, D3D_NUDGE_FIRST_DELAY, 0, None), RevealDecision::Nudge);
        // Пока D3D застрял в половинном размере, обычный таймаут 400 мс НЕ снимает обрезку
        assert_eq!(
            decide_tab_reveal(bad, false, TAB_REVEAL_TIMEOUT, 1, Some(Duration::from_millis(30))),
            RevealDecision::Wait
        );
        // Через D3D_NUDGE_RETRY пробуем ещё раз
        assert_eq!(
            decide_tab_reveal(bad, false, TAB_REVEAL_TIMEOUT, 1, Some(D3D_NUDGE_RETRY)),
            RevealDecision::Nudge
        );
        // После восстановления D3D выдерживаем короткую паузу стабилизации кадра
        let ok = ChildStatus { win1_sized: true, d3d_ok: true, d3d_undersized: false };
        assert_eq!(
            decide_tab_reveal(ok, false, Duration::from_millis(100), 1, Some(Duration::from_millis(5))),
            RevealDecision::Wait
        );
        assert_eq!(
            decide_tab_reveal(ok, false, Duration::from_millis(120), 1, Some(D3D_NUDGE_SETTLE)),
            RevealDecision::Unclip
        );
        // Крайний запасной таймаут всегда разблокирует вкладку
        assert_eq!(
            decide_tab_reveal(bad, false, TAB_REVEAL_D3D_TIMEOUT, D3D_NUDGE_MAX, Some(D3D_NUDGE_RETRY)),
            RevealDecision::Unclip
        );
    }

    #[test]
    fn global_height_stretch_applies_to_all_modal_panels() {
        let mut fs = gfx::make_font_system();
        let win = (1280.0, 1600.0);
        let stretch = 170u32;
        let expected_h = settings::settings_panel_max_height(stretch);
        assert!((expected_h - 1458.0).abs() <= 0.1);

        let panel_h_from_bg = |bg: &[Quad]| bg[4].rect[3];

        // 1. Параметры
        let mut s = Settings::default();
        s.settings_height_stretch = stretch;
        let mut settings_ui = SettingsUi::new();
        settings_ui.open(Duration::from_secs(60), Some(1.0));
        settings_ui.update(&mut fs, 1.0, 0.016, &s, win);
        let (mut bg, mut texts) = (Vec::new(), Vec::new());
        settings_ui.build(&mut bg, &mut texts);
        assert!((panel_h_from_bg(&bg) - expected_h).abs() <= 1.0, "SettingsUi height mismatch");

        // 2. История
        let history = HistoryStore::empty();
        let mut history_ui = HistoryUi::new();
        history_ui.set_max_height(expected_h);
        history_ui.open(Duration::from_secs(60), Some(1.0));
        history_ui.update(
            &mut fs,
            1.0,
            0.016,
            &history,
            "",
            true,
            false,
            HistoryDisplayScope::All,
            0,
            Lang::Ru,
            win,
        );
        let (mut bg, mut texts) = (Vec::new(), Vec::new());
        history_ui.build(&mut bg, &mut texts);
        assert!((panel_h_from_bg(&bg) - expected_h).abs() <= 1.0, "HistoryUi height mismatch");

        // 3. Загрузки
        let downloads = DownloadStore::empty();
        let mut downloads_ui = DownloadsUi::new();
        downloads_ui.set_max_height(expected_h);
        downloads_ui.open(Duration::from_secs(60), Some(1.0));
        downloads_ui.update(&mut fs, 1.0, 0.016, &downloads, HistoryDisplayScope::All, 0, Lang::Ru, win);
        let (mut bg, mut texts) = (Vec::new(), Vec::new());
        downloads_ui.build(&mut bg, &mut texts);
        assert!((panel_h_from_bg(&bg) - expected_h).abs() <= 1.0, "DownloadsUi height mismatch");

        // 3. Расширения
        let ext = ExtensionsState::new(Lang::Ru);
        let mut ext_ui = ExtensionsUi::new();
        ext_ui.set_max_height(expected_h);
        ext_ui.open(Duration::from_secs(60), Some(1.0));
        ext_ui.update(&mut fs, 1.0, 0.016, &ext, Lang::Ru, win);
        let (mut bg, mut texts) = (Vec::new(), Vec::new());
        ext_ui.build(&mut bg, &mut texts);
        assert!((panel_h_from_bg(&bg) - expected_h).abs() <= 1.0, "ExtensionsUi height mismatch");

        // 4. Пароли
        let pm = PasswordStore::new();
        let mut pm_ui = PasswordsUi::new();
        pm_ui.set_max_height(expected_h);
        pm_ui.open(&pm, false, Duration::from_secs(60), Some(1.0));
        pm_ui.update(&mut fs, 1.0, 0.016, &pm, "", Lang::Ru, win);
        let (mut bg, mut texts) = (Vec::new(), Vec::new());
        pm_ui.build(&mut bg, &mut texts);
        assert!((panel_h_from_bg(&bg) - expected_h).abs() <= 1.0, "PasswordsUi height mismatch");

        // 5. Cookie
        let cookies = CookieStore::new();
        let mut cookies_ui = CookiesUi::new();
        cookies_ui.set_max_height(expected_h);
        cookies_ui.open("", Duration::from_secs(60), Some(1.0));
        cookies_ui.update(&mut fs, 1.0, 0.016, &cookies, "", false, Lang::Ru, win);
        let (mut bg, mut texts) = (Vec::new(), Vec::new());
        cookies_ui.build(&mut bg, &mut texts);
        assert!((panel_h_from_bg(&bg) - expected_h).abs() <= 1.0, "CookiesUi height mismatch");
    }

    #[test]
    fn to_url_preserves_and_normalizes_view_source_urls() {
        assert_eq!(to_url("view-source:example.com", Search::Google), "view-source:https://example.com");
        assert_eq!(
            to_url("view-source:https://rust-lang.org/", Search::Google),
            "view-source:https://rust-lang.org/"
        );
        assert_eq!(
            to_url("view-source:localhost:5173", Search::Google),
            "view-source:http://localhost:5173"
        );
        assert_eq!(to_url("view-source:violet://home", Search::Google), "view-source:violet://home");
        assert_eq!(to_url("example.com", Search::Google), "https://example.com");
    }

    #[test]
    fn compute_frame_dt_handles_idle_vsync_and_midframe_redraws() {
        let f60 = 1.0 / 60.0;
        // После простоя — ровно один период, без скачка
        assert!((compute_frame_dt(1.5, f60) - f60).abs() < 1e-6);
        // Дрожание около одного периода VSync сглаживается до 1 * frame_dt
        assert!((compute_frame_dt(f60 * 0.92, f60) - f60).abs() < 1e-6);
        assert!((compute_frame_dt(f60 * 1.08, f60) - f60).abs() < 1e-6);
        // Пропуск одного кадра — 2 * frame_dt
        assert!((compute_frame_dt(f60 * 2.05, f60) - 2.0 * f60).abs() < 1e-6);
        // Внеочередная перерисовка внутри кадра (клик/наведение сразу после VSync) — реальный gap
        assert!((compute_frame_dt(0.0015, f60) - 0.0015).abs() < 1e-6);
        // Граничные значения
        assert_eq!(compute_frame_dt(0.0, f60), 0.0);
        assert_eq!(compute_frame_dt(-0.01, f60), 0.0);
        assert_eq!(compute_frame_dt(f32::NAN, f60), 0.0);
    }
}
