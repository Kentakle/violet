// В релизе — без консольного окна
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod autostart;
mod browser;
mod capture;
mod cookies;
mod cookies_ui;
mod crypto;
mod ext_store;
mod extensions;
mod extensions_ui;
mod gfx;
mod history;
mod history_ui;
mod hotkeys;
mod i18n;
mod page_info_ui;
mod panel;
mod passwords;
mod passwords_ui;
mod session;
mod settings;
mod settings_ui;
mod site_permissions;
mod speed_dial;
mod theme;
mod win_hello;
mod window_state;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use browser::{Browser, Btn, Hit, MiddleAction, SiteIconKind};
use cookies::{CookieEvent, CookieItem, CookiePolicy, CookieStore};
use cookies_ui::{CookieAction, CookieHit, CookiesUi};
use crypto::VaultAuth;
use ext_store::{StoreCmd, StoreKind};
use extensions::{ExtEvent, ExtensionsState, InstallSource};
use extensions_ui::{ExtHit, ExtensionsUi};
use gfx::Quad;
use history::{ClearRange, HistoryStore};
use history_ui::{HistoryAction, HistoryHit, HistoryUi};
use hotkeys::{Action, KeyCombo};
use i18n::Lang;
use page_info_ui::{PageInfoAction, PageInfoCtx, PageInfoHit, PageInfoUi, PageInfoView};
use passwords::{HelloPurpose, MatchKind, PasswordStore, VaultEvent, VaultStatus};
use passwords_ui::{ImportPickKind, InputTarget, PasswordsUi, PmAction, PmHit};
use settings::{
    AnimSpeed, CLIPBOARD_CLEAR_MAX, HOME_MAX_COLS_MAX, HOME_MAX_COLS_MIN, HOME_PIN_BLUR_MAX,
    HOME_TILE_GAP_MAX, HOME_TILE_GAP_MIN, HOME_TILE_RADIUS_MAX, HOME_TILE_RADIUS_MIN,
    HomeGridAlign, HomeTileLabels, HomeTileSize, HomeTileStyle, REMEMBER_MAX,
    SETTINGS_HEIGHT_STRETCH_MAX, Search, Settings, SettingsHeight, TAB_TRACE_MAX, TAB_TRACE_MIN,
    TAB_TRACE_PRESETS, ToolbarButton, TrackingPrevention, VAULT_LOCK_MAX,
};
use settings_ui::{DragTarget, Field, Section, SettingsUi, UiHit};
use site_permissions::{ConnectionSecurity, PermState, SitePermEvent, SitePermission, SitePermissions};
use speed_dial::{FaviconCache, HomeUnlocked, OpenTabHint, PinAction, SpeedDialStore};
use win_hello::{HelloAvailability, VerifyOutcome};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::monitor::MonitorHandle;
use winit::platform::windows::{CornerPreference, IconExtWindows, WindowAttributesExtWindows};
use winit::window::{CursorIcon, Icon, ResizeDirection, Window, WindowId};
use wry::{
    MemoryUsageLevel, NewWindowResponse, PageLoadEvent, Rect, ScrollBarStyle, WebContext,
    WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows,
};

/// События от WebView2 (приходят из его потоков через прокси)
enum UserEvent {
    Title(u64, String),
    Load(u64, bool, String),
    Navigating(u64, String),
    /// Смена адреса без перезагрузки страницы (SPA: `history.pushState` на сайтах и в магазинах)
    UrlChanged(u64, String),
    OpenTab(String),
    /// Горячая клавиша, нажатая, пока фокус в странице (повтор при удержании?)
    Hotkey(Action, bool),
    /// Асинхронный ответ от WebView2 (расширения) или диалога выбора папки
    Ext(ExtEvent),
    /// IPC-сообщение от доверенной страницы магазина расширений (tab_id, source_url, body)
    StoreIpc(u64, String, String),
    /// Перехват отправки формы входа в WebView2 (tab_id, проверенный WebView2 source_url, body)
    PmCapture(u64, String, String),
    /// IPC-сообщение от встроенной главной страницы Speed Dial (tab_id, source_url, body)
    HomeIpc(u64, String, String),
    /// Фоновая загрузка или обновление иконки сайта главной страницы (host, data_uri)
    FaviconLoaded(String, String),
    /// Асинхронный результат криптооперации или файлового диалога менеджера паролей
    Vault(VaultEvent),
    /// Асинхронное событие менеджера cookie (WebView2 CookieManager или файловый диалог)
    Cookies(CookieEvent),
    /// Событие разрешений сайта и проверки сертификата от WebView2
    SitePerm(SitePermEvent),
    /// Окно погасло — выходим. Через событие: exit() вне обработчика сообщений
    /// не будит цикл winit, и процесс бы завис.
    Exit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OverlayKind {
    Settings,
    History,
    Extensions,
    Passwords,
    Cookies,
    PageInfo,
}

impl From<panel::MenuKind> for OverlayKind {
    fn from(k: panel::MenuKind) -> Self {
        match k {
            panel::MenuKind::Settings => OverlayKind::Settings,
            panel::MenuKind::History => OverlayKind::History,
            panel::MenuKind::Extensions => OverlayKind::Extensions,
            panel::MenuKind::Passwords => OverlayKind::Passwords,
            panel::MenuKind::Cookies => OverlayKind::Cookies,
        }
    }
}

struct App {
    proxy: EventLoopProxy<UserEvent>,
    st: Option<State>,
}

/// Порядок полей важен: сначала уничтожаются вкладки (WebView), окно — последним.
struct State {
    browser: Browser,
    settings: Settings,
    ui: SettingsUi,
    history: HistoryStore,
    history_ui: HistoryUi,
    extensions: ExtensionsState,
    ext_ui: ExtensionsUi,
    passwords: PasswordStore,
    pm_ui: PasswordsUi,
    cookies: CookieStore,
    cookies_ui: CookiesUi,
    site_perms: SitePermissions,
    page_info_ui: PageInfoUi,
    speed_dial: SpeedDialStore,
    favicons: FaviconCache,
    home_ipc_token: String,
    home_unlocked: HashMap<u64, HomeUnlocked>,
    /// Настройки главной страницы менялись, пока были открыты Параметры (чтобы не показывать старый снимок при закрытии)
    home_settings_dirty: bool,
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
    /// Квадраты слоя параметров
    obg: Vec<Quad>,
    scale: f32,
    cursor: (f32, f32),
    mods: ModifiersState,
    last_frame: Instant,
    /// Период обновления монитора, с
    frame_dt: f32,
    /// Монитор, для которого посчитан `frame_dt`
    monitor: Option<MonitorHandle>,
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
    last_press: Option<(Instant, Hit)>,
    clipboard: Option<arboard::Clipboard>,
    proxy: EventLoopProxy<UserEvent>,
    window: Arc<Window>,
}

fn main() {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build().expect("event loop");
    let proxy = event_loop.create_proxy();
    let mut app = App { proxy, st: None };
    event_loop.run_app(&mut app).expect("run");
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.st.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Violet")
            // Логотип из ресурсов exe (см. build.rs): заголовок, Alt+Tab и панель задач
            .with_window_icon(Icon::from_resource(1, None).ok())
            .with_taskbar_icon(Icon::from_resource(1, None).ok())
            .with_inner_size(LogicalSize::new(1280.0, 800.0))
            .with_min_inner_size(LogicalSize::new(560.0, 320.0))
            .with_decorations(false)
            .with_undecorated_shadow(true)
            .with_corner_preference(CornerPreference::Round)
            .with_theme(Some(winit::window::Theme::Dark))
            .with_visible(false); // покажем после первого кадра — без белой вспышки
        let window = Arc::new(el.create_window(attrs).expect("window"));
        set_cloak(&window, true);
        if let Some(h) = hwnd_of(&window) {
            set_dark_background(h);
            // Возвращаем окно туда и таким, каким его закрыли (пока оно ещё скрыто)
            if let Some(ws) = window_state::WindowState::load() {
                ws.apply_rect(h);
                if ws.maximized {
                    window.set_maximized(true);
                }
            }
        }
        let scale = window.scale_factor() as f32;

        let mut settings = Settings::load();
        settings.autostart = autostart::sync_on_startup();
        hotkeys::set_active(&settings.hotkeys);
        i18n::set_current(settings.lang);
        anim::set_speed(settings.anim_speed.factor());
        let mut fonts = gfx::make_font_system_with_locale(settings.lang.bcp47());
        let gfx = gfx::Gfx::new(window.clone());
        let mut browser = Browser::new(&mut fonts, scale);
        browser.placeholder = settings.search.placeholder(settings.lang);
        browser.set_tab_trace_config(settings.tab_traces, settings.tab_trace_limit, settings.tab_trace_color);
        browser.set_toolbar_buttons(&settings.toolbar_buttons);
        let size = window.inner_size().to_logical::<f32>(scale as f64);
        browser.size = (size.width, size.height);
        browser.maximized = window.is_maximized();

        let profile = std::env::var("LOCALAPPDATA")
            .map(|p| std::path::PathBuf::from(p).join("Violet").join("Profile"))
            .ok();
        let monitor = window.current_monitor();
        let frame_dt = refresh_period(monitor.as_ref());

        let lang = settings.lang;
        let speed_dial = SpeedDialStore::load();
        let favicons = FaviconCache::load_for_hosts(&speed_dial.unique_hosts());
        let mut st = State {
            browser,
            settings,
            ui: SettingsUi::new(),
            history: HistoryStore::load(),
            history_ui: HistoryUi::new(),
            extensions: ExtensionsState::new(lang),
            ext_ui: ExtensionsUi::new(),
            passwords: PasswordStore::new(),
            pm_ui: PasswordsUi::new(),
            cookies: CookieStore::new(),
            cookies_ui: CookiesUi::new(),
            site_perms: SitePermissions::load(),
            page_info_ui: PageInfoUi::new(),
            speed_dial,
            favicons,
            home_ipc_token: speed_dial::generate_ipc_token(),
            home_unlocked: HashMap::new(),
            home_settings_dirty: false,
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
            obg: Vec::with_capacity(128),
            scale,
            cursor: (0.0, 0.0),
            mods: ModifiersState::empty(),
            last_frame: Instant::now(),
            frame_dt,
            monitor,
            clock: 0.0,
            shown: false,
            reveal_at: Some(Instant::now() + Duration::from_millis(1500)), // запасной таймер
            busy: false,
            ui_busy: false,
            fade: None,
            closing: false,
            last_press: None,
            clipboard: None,
            proxy: self.proxy.clone(),
            window,
        };
        if !(st.settings.restore_tabs && st.restore_session()) {
            st.new_tab(None);
        }
        st.apply_tracking_prevention();
        st.purge_blocked_cookies();
        st.refresh_site_permissions();
        st.sync_site_mute_all();
        st.sync_site_info_indicator();
        st.refresh_extensions();
        st.refresh_win_hello();
        st.refresh_favicons_on_startup();
        st.frame();
        self.st = Some(st);
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        if let Some(mut st) = self.st.take() {
            if let Some(ws) = hwnd_of(&st.window).and_then(window_state::WindowState::capture) {
                ws.save();
            }
            st.save_session();
            if st.settings.clear_history_on_exit {
                st.history.clear_all();
            } else {
                st.history.flush_if_dirty();
            }
            // Запасная синхронная очистка cookie при внезапном выходе
            if let Some(wv) = st.any_webview() {
                cookies::delete_all_cookies_sync_if_unrestricted(
                    wv,
                    st.settings.clear_cookies_on_exit,
                    &st.cookies.rules,
                );
            }
            // Завершаем все отложенные запросы разрешений, чтобы WebView2 не завис при закрытии
            site_permissions::cancel_all_pending_deferrals();
            // Немедленно очищаем секреты менеджера паролей из RAM и буфера обмена
            st.passwords.clear_clipboard_now();
            st.passwords.lock();
            st.pm_ui.clear_secrets();
            st.pending_export_pass = None;
            st.pending_hello_prompt = None;
            // Сначала прячем окно, потом разрушаем вкладки и графику —
            // иначе на миг видна пустая (белая) подложка окна
            set_cloak(&st.window, true);
            st.window.set_visible(false);
            st.browser.tabs.clear();
            st.browser.drop_retired();
            drop(st);
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if let (StartCause::ResumeTimeReached { .. }, Some(st)) = (cause, &mut self.st) {
            st.try_reveal();
            st.try_reveal_active_tab();
            st.check_password_timers();
            st.history.check_auto_save();
            st.check_exit_cleanup();
            // Таймер мигания курсора
            st.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(st) = &mut self.st else { return };
        st.try_reveal();
        st.try_reveal_active_tab();
        st.expire_patch();
        st.check_password_timers();
        st.history.check_auto_save();
        st.check_exit_cleanup();
        if !st.ui_busy && st.browser.has_retired() {
            st.browser.drop_retired();
        }
        // В покое не рисуем вообще. Просыпаемся только ради мигания курсора, проявления окна,
        // проявления новой вкладки, таймеров паролей и чтобы выбросить снимок из-под страницы.
        let mut wake: Option<Instant> = st.reveal_at;
        if let Some(t) = st.exit_cleanup_until {
            wake = Some(wake.map_or(t, |w| w.min(t)));
        }
        if let Some(t) = st.patch_until {
            wake = Some(wake.map_or(t, |w| w.min(t)));
        }
        if let Some(t) = st.passwords.next_timer(st.settings.vault_lock_minutes) {
            wake = Some(wake.map_or(t, |w| w.min(t)));
        }
        if let Some(t) = st.history.next_flush_time() {
            wake = Some(wake.map_or(t, |w| w.min(t)));
        }
        if let Some(poll) = st.active_tab_reveal_poll() {
            let t = Instant::now() + poll;
            wake = Some(wake.map_or(t, |w| w.min(t)));
        }
        if st.browser.field.focused && !st.busy {
            let ms = st.browser.field.blink_epoch.elapsed().as_millis() as u64;
            let next = 530 - ms % 530;
            let t = Instant::now() + Duration::from_millis(next + 1);
            wake = Some(wake.map_or(t, |w| w.min(t)));
        }
        el.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: UserEvent) {
        let Some(st) = &mut self.st else { return };
        if let UserEvent::Exit = ev {
            el.exit();
            return;
        }
        // Незагруженная восстановленная вкладка держит пустышку — её события не нужны
        if let UserEvent::Title(id, _)
        | UserEvent::Load(id, ..)
        | UserEvent::Navigating(id, _)
        | UserEvent::UrlChanged(id, _) = &ev
        {
            if st.browser.tab(*id).is_some_and(|t| t.pending.is_some() || t.closing) {
                return;
            }
        }
        match ev {
            UserEvent::Title(id, title) => {
                let title = if title.trim().is_empty() {
                    st.browser
                        .tab(id)
                        .map(|t| {
                            if browser::is_home(&t.url) {
                                i18n::tab_home(st.settings.lang).to_string()
                            } else {
                                browser::display_url(&t.url).to_string()
                            }
                        })
                        .unwrap_or_default()
                } else {
                    title
                };
                st.browser.set_title(&mut st.fonts, id, &title);
                if st.settings.save_history
                    && let Some(url) = st.browser.tab(id).map(|t| t.url.clone())
                {
                    st.history.update_tab_title(id, &url, &title);
                }
            }
            UserEvent::Load(id, started, url) => {
                if !started && st.reveal_at.is_some() {
                    // Страница отрисована — проявляем окно через пару кадров
                    st.reveal_at = Some(Instant::now() + Duration::from_millis(30));
                }
                let new_host = site_permissions::extract_host(&url);
                let mut loaded_title = None;
                if let Some(t) = st.browser.tab_mut(id) {
                    t.loading = started;
                    if t.cert_error.as_ref().is_some_and(|e| new_host.as_deref() != Some(e.host.as_str())) {
                        t.cert_error = None;
                    }
                    t.url = url.clone();
                    if !started {
                        t.reveal.wait_load = false;
                        loaded_title = Some(t.title.clone());
                    }
                }
                if !browser::is_home(&url) {
                    st.home_unlocked.remove(&id);
                }
                st.dismiss_mismatched_pending(id, &url);
                st.sync_tab_mute(id);
                if !started {
                    if st.settings.save_history {
                        st.history.record_visit(id, &url, loaded_title.as_deref());
                    }
                    st.try_reveal_active_tab();
                    st.purge_blocked_cookies();
                }
                st.sync_password_indicators();
                st.sync_site_info_indicator();
            }
            UserEvent::Navigating(id, url) => {
                let new_host = site_permissions::extract_host(&url);
                if let Some(t) = st.browser.tab_mut(id) {
                    t.loading = true;
                    if t.cert_error.as_ref().is_some_and(|e| new_host.as_deref() != Some(e.host.as_str())) {
                        t.cert_error = None;
                    }
                    t.url = url.clone();
                }
                if !browser::is_home(&url) {
                    st.home_unlocked.remove(&id);
                }
                st.dismiss_mismatched_pending(id, &url);
                st.sync_tab_mute(id);
                st.sync_password_indicators();
                st.sync_site_info_indicator();
            }
            UserEvent::UrlChanged(id, url) => {
                let new_host = site_permissions::extract_host(&url);
                if let Some(t) = st.browser.tab_mut(id) {
                    if t.cert_error.as_ref().is_some_and(|e| new_host.as_deref() != Some(e.host.as_str())) {
                        t.cert_error = None;
                    }
                    t.url = url.clone();
                }
                if !browser::is_home(&url) {
                    st.home_unlocked.remove(&id);
                }
                if st.settings.save_history {
                    st.history.record_visit(id, &url, None);
                }
                st.dismiss_mismatched_pending(id, &url);
                st.sync_tab_mute(id);
                st.sync_password_indicators();
                st.sync_site_info_indicator();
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
            UserEvent::StoreIpc(tab_id, source, body) => st.handle_store_ipc(tab_id, &source, &body),
            UserEvent::PmCapture(tab_id, source, body) => st.handle_pm_capture(tab_id, &source, &body),
            UserEvent::HomeIpc(tab_id, source, body) => st.handle_home_ipc(tab_id, &source, &body),
            UserEvent::FaviconLoaded(host, uri) => {
                if st.favicons.set_and_save(&host, uri) {
                    st.sync_all_home_tabs();
                }
            }
            UserEvent::Vault(ev) => st.handle_vault_event(ev),
            UserEvent::Cookies(ev) => st.handle_cookie_event(ev),
            UserEvent::SitePerm(ev) => st.handle_site_perm_event(ev),
        }
        st.window.request_redraw();
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(st) = &mut self.st else { return };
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
                st.gfx.resize(size.width, size.height);
                let l = size.to_logical::<f32>(st.scale as f64);
                st.browser.size = (l.width, l.height);
                st.browser.maximized = st.window.is_maximized();
                st.update_page_bounds();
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
                    st.ui.set_recording_mods(st.mods.control_key(), st.mods.shift_key(), st.mods.alt_key());
                    st.window.request_redraw();
                }
            }
            WindowEvent::Focused(false) => {
                // Фокус ушёл (в страницу или другое окно)
                let mut redraw = false;
                if st.ui.is_recording_hotkey() {
                    st.ui.cancel_recording();
                    redraw = true;
                }
                if st.ui.is_editing_number() {
                    st.commit_number_edit();
                    redraw = true;
                }
                if st.browser.field.focused {
                    st.browser.field.blur();
                    redraw = true;
                }
                if st.browser.pressed.take().is_some() {
                    redraw = true;
                }
                st.browser.middle_pressed = None;
                if redraw {
                    st.window.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let l = position.to_logical::<f32>(st.scale as f64);
                st.cursor = (l.x, l.y);
                st.update_hover();
            }
            WindowEvent::CursorLeft { .. } => {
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
    fn frame(&mut self) {
        let now = Instant::now();
        let gap = (now - self.last_frame).as_secs_f32();
        self.last_frame = now;
        // С вертикальной синхронизацией (Fifo) каждый кадр держится на экране целое число
        // обновлений монитора — значит, и анимации шагаем целыми периодами. Часы между
        // кадрами дрожат (ожидание vsync; после простоя второй кадр приходит через ~1 мс,
        // третий — когда попало), и по ним движение шло рывками, особенно на старте.
        // После простоя не «перепрыгиваем» анимацию — считаем как один кадр.
        let periods = (gap / self.frame_dt).round();
        let dt = self.frame_dt * if periods > 3.0 { 1.0 } else { periods.max(1.0) };
        self.clock += dt as f64;

        let had_strip_motion = self.browser.strip_busy();
        self.busy = self.browser.step(dt);
        self.browser.sync_field_label(&mut self.fonts);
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
                    self.settings.save_history,
                    self.settings.clear_history_on_exit,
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
                let active_url = self.active_tab_url();
                let sec = self.active_security();
                let pending = self.site_perms.pending_for_tab(self.browser.active);
                let pending_count = self.site_perms.pending_count_for_tab(self.browser.active);
                let ctx = PageInfoCtx {
                    url: &active_url,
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
            Some(OverlayKind::Extensions) => self.ext_ui.finished_closing(),
            Some(OverlayKind::Passwords) => self.pm_ui.finished_closing(),
            Some(OverlayKind::Cookies) => self.cookies_ui.finished_closing(),
            Some(OverlayKind::PageInfo) => self.page_info_ui.finished_closing(),
            None => false,
        };
        if closed {
            let was = self.overlay.take();
            match was {
                Some(OverlayKind::Settings) => self.ui.snap_closed(),
                Some(OverlayKind::History) => self.history_ui.snap_closed(),
                Some(OverlayKind::Extensions) => self.ext_ui.snap_closed(),
                Some(OverlayKind::Passwords) => self.pm_ui.snap_closed(),
                Some(OverlayKind::Cookies) => self.cookies_ui.snap_closed(),
                Some(OverlayKind::PageInfo) => {
                    self.page_info_ui.snap_closed();
                    self.browser.site_info_open = false;
                }
                None => {}
            }
            let active_is_home = self.browser.active_tab().is_some_and(|t| browser::is_home(&t.url));
            let skip_stale_patch = was == Some(OverlayKind::Settings) && self.home_settings_dirty && active_is_home;
            if was == Some(OverlayKind::Settings) {
                self.home_settings_dirty = false;
            }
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
                        set_webview_clipped(t.webview.hwnd(), false);
                        t.reveal.clipped = false;
                    }
                    let _ = t.webview.set_bounds(bounds);
                    let _ = t.webview.set_visible(true);
                    let _ = t.webview.focus();
                } else {
                    begin_clipped_reveal(t, bounds);
                }
            }
            if skip_stale_patch {
                self.push_home_state(active_id);
            }
            self.try_reveal_active_tab();
            self.update_hover();
            if was != Some(OverlayKind::PageInfo) {
                self.maybe_present_pending_permission();
            }
        }

        self.bg.clear();
        self.fg.clear();
        self.obg.clear();
        let mut texts = Vec::with_capacity(64);
        let mut otexts = Vec::with_capacity(64);
        let time = self.clock as f32;
        self.browser.build(time, &mut self.bg, &mut self.fg, &mut texts);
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
            None => None,
        };
        // Место страницы в физических пикселях — с тем же округлением, что и у самой страницы
        let patch = self.patch_until.map(|_| {
            let (x, y, w, h) = self.browser.page_rect();
            let s = self.scale;
            [(x * s).round(), (y * s).round(), (w * s).round(), (h * s).round()]
        });
        self.gfx.render(
            &mut self.fonts,
            theme::STRIP_BG,
            gfx::Layer { bg: &self.bg, texts: &texts, fg: &self.fg },
            overlay,
            patch,
        );

        if !self.shown {
            self.shown = true;
            self.window.set_visible(true);
        }
        if self.busy {
            self.window.request_redraw();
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
        }
    }

    fn try_reveal(&mut self) {
        if self.reveal_at.is_some_and(|t| Instant::now() >= t) {
            self.reveal_at = None;
            // Окно проявляется из полной прозрачности
            set_alpha(&self.window, Some(0));
            set_cloak(&self.window, false);
            self.window.focus_window();
            self.fade = Some((Instant::now(), true));
            self.maybe_present_pending_permission();
            self.window.request_redraw();
        }
    }

    /// Закрыть браузер: сначала окно плавно гаснет, потом выходим
    fn begin_close(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        site_permissions::cancel_all_pending_deferrals();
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
        let id = self.browser.alloc_id();
        let bounds = self.page_bounds();
        let env = self.any_webview().map(|wv| wv.environment());
        let (p1, p2, p3, p4) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let sync_store_script = lazy.is_none() && url.is_some_and(ext_store::is_trusted_store_url);
        let lang = self.settings.lang;
        let initial_home_html = (url.is_none() && lazy.is_none()).then(|| self.render_home_html(id));
        let mut builder = WebViewBuilder::new_with_web_context(&mut self.web_ctx)
            .with_browser_extensions_enabled(true)
            .with_bounds(bounds)
            // Создаём скрытым: wry вызывает SetIsVisible(true) до SetBounds, из-за чего
            // WebView2 успевает показать Chrome_WidgetWin_1 / Intermediate D3D Window
            // с дефолтным размером (пол-экрана) и чёрной кистью (#000000).
            .with_visible(false)
            .with_background_color(theme::page_bg_u8())
            .with_theme(wry::Theme::Dark)
            .with_scroll_bar_style(ScrollBarStyle::FluentOverlay)
            .with_focused(false)
            .with_document_title_changed_handler(move |t| {
                let _ = p1.send_event(UserEvent::Title(id, t));
            })
            .with_on_page_load_handler(move |ev, url| {
                let started = matches!(ev, PageLoadEvent::Started);
                let _ = p2.send_event(UserEvent::Load(id, started, url));
            })
            .with_navigation_handler(move |url| {
                let _ = p3.send_event(UserEvent::Navigating(id, url));
                true
            })
            .with_new_window_req_handler(move |url, _| {
                // target=_blank и window.open → новая вкладка
                let _ = p4.send_event(UserEvent::OpenTab(url));
                NewWindowResponse::Deny
            });
        if sync_store_script {
            builder = builder.with_initialization_script(ext_store::STORE_INIT_SCRIPT);
        }
        if let Some(env) = env {
            builder = builder.with_environment(env);
        }
        let builder = match (url, lazy) {
            (_, Some(_)) => builder.with_url("about:blank"),
            (Some(u), None) => builder.with_url(u),
            (None, None) => builder.with_html(initial_home_html.unwrap()),
        };
        let webview = match builder.build_as_child(&*self.window) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("WebView2: {e}");
                return None;
            }
        };
        // Подложка контейнера WebView2 и его внутреннего Chrome_WidgetWin_0 — цвет страницы, а не белая/чёрная
        set_dark_background(webview.hwnd());
        set_dark_background_children(webview.hwnd());
        if !sync_store_script {
            register_store_script_async(&webview);
        }
        disable_webview_password_autosave(&webview);
        register_pm_capture_script_async(&webview);
        hook_hotkeys(&webview, self.proxy.clone());
        hook_source_changed(&webview, id, self.proxy.clone());
        hook_web_ipc(&webview, id, self.proxy.clone());
        let p_dl = self.proxy.clone();
        extensions::hook_crx_downloads(&webview, move |ev| {
            let _ = p_dl.send_event(UserEvent::Ext(ev));
        });
        let p_perm = self.proxy.clone();
        site_permissions::hook_permission_requested(&webview, id, move |ev| {
            let _ = p_perm.send_event(UserEvent::SitePerm(ev));
        });
        let p_cert = self.proxy.clone();
        site_permissions::hook_server_cert_errors(&webview, id, move |ev| {
            let _ = p_cert.send_event(UserEvent::SitePerm(ev));
        });
        if let Some(u) = url
            && self.site_perms.is_muted(u)
        {
            site_permissions::set_tab_muted(&webview, true);
        }
        let title = match (url, lazy) {
            (None, _) => i18n::tab_home(lang),
            (Some(_), Some(t)) if !t.is_empty() => t,
            (Some(u), Some(_)) => browser::display_url(u),
            (Some(_), None) => i18n::tab_loading(lang),
        };
        self.browser.add_tab(&mut self.fonts, id, webview, title);
        let wait_load = url.is_none() && lazy.is_none();
        if let Some(t) = self.browser.tab_mut(id) {
            t.reveal.wait_load = wait_load;
            if lazy.is_some() {
                t.url = url.unwrap_or_default().to_string();
                t.pending = Some(t.url.clone());
            }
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
        // Под другой вкладкой снимок прежней был бы чужим
        self.end_patch();
        self.browser.record_active_tab(id);
        // Отложенная вкладка — пора загрузить
        let mut need_home_sync = false;
        let lazy_home_html = self
            .browser
            .tab(id)
            .is_some_and(|t| t.pending.as_deref() == Some(""))
            .then(|| self.render_home_html(id));
        if let Some(t) = self.browser.tab_mut(id) {
            if let Some(url) = t.pending.take() {
                t.reveal.ready = false;
                t.reveal.wait_load = url.is_empty();
                if url.is_empty() {
                    if let Some(html) = lazy_home_html {
                        let _ = t.webview.load_html(&html);
                    }
                } else {
                    t.loading = true;
                    let _ = t.webview.load_url(&url);
                }
            } else if browser::is_home(&t.url) && !t.loading {
                need_home_sync = true;
            }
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
                    set_webview_clipped(t.webview.hwnd(), false);
                    t.reveal.clipped = false;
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
        if self.browser.field.focused {
            self.browser.field.blur();
        }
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
        if self.settings.save_history
            && let Some(t) = self.browser.tab(id)
        {
            self.history.record_closed_tab(&t.url, &t.title);
        }
        self.history.forget_tab(id);
        self.home_unlocked.remove(&id);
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
        let low = if self.settings.save_memory { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal };
        for t in &self.browser.tabs {
            if t.closing {
                continue;
            }
            let level = if t.id == self.browser.active { MemoryUsageLevel::Normal } else { low };
            let _ = t.webview.set_memory_usage_level(level);
        }
    }

    // ─────────── Модальные меню (параметры и расширения) ───────────

    fn overlay_open(&self) -> bool {
        match self.overlay {
            Some(OverlayKind::Settings) => self.ui.is_open(),
            Some(OverlayKind::History) => self.history_ui.is_open(),
            Some(OverlayKind::Extensions) => self.ext_ui.is_open(),
            Some(OverlayKind::Passwords) => self.pm_ui.is_open(),
            Some(OverlayKind::Cookies) => self.cookies_ui.is_open(),
            Some(OverlayKind::PageInfo) => self.page_info_ui.is_open(),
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
        if self.browser.field.focused {
            self.browser.field.blur();
        }
        self.browser.pressed = None;
        self.browser.middle_pressed = None;
        self.browser.hover = Hit::Nothing;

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
                        self.browser.site_info_open = false;
                        // Карточка сведений рисуется без размытия, поэтому размытие нового окна
                        // должно плавно нарастать с нуля
                        0.0
                    }
                };
                Some(if kind == OverlayKind::PageInfo { 0.0 } else { v })
            }
            _ => None,
        };

        // Снимок берём, только пока на экране живая страница
        // (если окно ещё исчезает после прошлого закрытия — снимок уже есть)
        let handoff = self.overlay.is_none();
        if handoff {
            self.end_patch();
            if let Some(shot) = hwnd_of(&self.window).and_then(capture::capture) {
                self.gfx.set_backdrop(&shot);
            }
            self.present_handoff();
        }
        (prev_show, handoff)
    }

    fn finish_overlay_transition(&mut self, kind: OverlayKind, handoff: bool) {
        self.overlay = Some(kind);
        self.browser.site_info_open = kind == OverlayKind::PageInfo;
        if handoff {
            // Под страницей уже показан её снимок — теперь её можно прятать
            if let Some(t) = self.browser.tab_mut(self.browser.active) {
                t.reveal.since = None;
                t.reveal.nudge_restore_at = None;
                let _ = t.webview.set_visible(false);
                let _ = t.webview.focus_parent();
            }
        }
        self.window.set_cursor(CursorIcon::Default);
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
                OverlayKind::Extensions => self.ext_ui.close(),
                OverlayKind::Passwords => {
                    self.pending_auto_hello = false;
                    self.pm_ui.close();
                }
                OverlayKind::Cookies => self.cookies_ui.close(),
                OverlayKind::PageInfo => self.page_info_ui.close(),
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
                self.history_ui.open(remember, prev_show);
            }
            OverlayKind::Extensions => {
                self.extensions.clear_notice();
                self.ext_ui.open(remember, prev_show);
                self.refresh_extensions();
            }
            OverlayKind::Passwords => {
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
        }
        self.finish_overlay_transition(kind, handoff);
    }

    /// Открывает всплывающую карточку «Сведения о странице» в нужном режиме.
    fn open_page_info(&mut self, view: PageInfoView) {
        if self.overlay == Some(OverlayKind::PageInfo) && self.page_info_ui.is_open() {
            if self.page_info_ui.view == view && view != PageInfoView::Prompt {
                self.page_info_ui.close();
            } else {
                self.page_info_ui.open_view(view, Some(1.0));
            }
            self.window.request_redraw();
            return;
        }
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::PageInfo);
        self.page_info_ui.open_view(view, prev_show);
        self.refresh_site_permissions();
        if view != PageInfoView::Prompt {
            self.refresh_cookies();
        }
        self.finish_overlay_transition(OverlayKind::PageInfo, handoff);
    }

    /// Переход из сведений о странице прямо в настройки cookie текущего сайта (раздел «Этот сайт»).
    fn open_cookies_for_site(&mut self) {
        let (prev_show, handoff) = self.begin_overlay_transition(OverlayKind::Cookies);
        self.cookies.clear_notice();
        let active_url = self.active_tab_url();
        self.cookies_ui.open_for_site(&active_url, prev_show);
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
    /// (чёткий снимок, ещё без затемнения и панели). Дожидаемся, пока он реально окажется
    /// на экране: раньше страницу прятали сразу после отправки кадра, и если тот не успевал
    /// показаться, на кадр мелькало пустое место под страницей.
    fn present_handoff(&mut self) {
        if !self.gfx.has_backdrop() {
            // Снять окно не вышло — обычный кадр (страница спрячется, на её месте фон)
            self.frame();
            return;
        }
        let empty = || gfx::Layer::default();
        // Только чёткий снимок: без затемнения и панели
        let snapshot = || Some(gfx::Overlay::default());
        // Пропущенный кадр (поверхность пересоздаётся) — пробуем ещё раз
        for _ in 0..3 {
            if self.gfx.render(&mut self.fonts, theme::STRIP_BG, empty(), snapshot(), None) {
                break;
            }
        }
        self.gfx.wait_shown();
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
        if !ext_store::is_trusted_store_url(source_url) {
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
        self.extensions.set_lang(lang);
        if self.extensions.unsupported.is_some() {
            self.refresh_extensions();
        }

        let home_title = i18n::tab_home(lang);
        let loading_title = i18n::tab_loading(lang);
        let mut retitle: Vec<(u64, &'static str)> = Vec::new();
        let mut reload_home: Vec<u64> = Vec::new();
        for t in &self.browser.tabs {
            if t.closing {
                continue;
            }
            if browser::is_home(&t.url) {
                retitle.push((t.id, home_title));
                if t.pending.is_none() && t.loading {
                    reload_home.push(t.id);
                }
            } else if t.loading && Lang::ALL.iter().any(|&l| t.title == i18n::tab_loading(l)) {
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
        for (id, title) in retitle {
            self.browser.set_title(&mut self.fonts, id, title);
        }
        self.sync_password_indicators();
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
                self.home_settings_dirty = true;
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::HomeTileSize, i) => {
                s.home_tile_size = HomeTileSize::ALL[i.min(HomeTileSize::ALL.len() - 1)];
                self.home_settings_dirty = true;
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::HomeGridAlign, i) => {
                s.home_grid_align = HomeGridAlign::ALL[i.min(HomeGridAlign::ALL.len() - 1)];
                self.home_settings_dirty = true;
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::HomeTileStyle, i) => {
                s.home_tile_style = HomeTileStyle::ALL[i.min(HomeTileStyle::ALL.len() - 1)];
                self.home_settings_dirty = true;
                self.sync_all_home_tabs();
            }
            UiHit::Choice(Field::HomeTileLabels, i) => {
                s.home_tile_labels = HomeTileLabels::ALL[i.min(HomeTileLabels::ALL.len() - 1)];
                self.home_settings_dirty = true;
                self.sync_all_home_tabs();
            }
            UiHit::Toggle(Field::SaveMemory) => {
                s.save_memory = !s.save_memory;
                self.apply_memory_levels();
            }
            UiHit::Toggle(Field::RestoreTabs) => s.restore_tabs = !s.restore_tabs,
            UiHit::Toggle(Field::Autostart) => {
                let want = !s.autostart;
                s.autostart = if autostart::set_enabled(want) { want } else { autostart::is_enabled() };
                return;
            }
            UiHit::Step(Field::Remember, d) => {
                s.remember_minutes = (s.remember_minutes as i32 + d).clamp(0, REMEMBER_MAX as i32) as u32;
            }
            UiHit::Step(Field::VaultLock, d) => {
                s.vault_lock_minutes = (s.vault_lock_minutes as i32 + d * 5).clamp(0, VAULT_LOCK_MAX as i32) as u32;
            }
            UiHit::Step(Field::ClipboardClear, d) => {
                s.clipboard_clear_secs =
                    (s.clipboard_clear_secs as i32 + d * 15).clamp(0, CLIPBOARD_CLEAR_MAX as i32) as u32;
            }
            UiHit::Choice(Field::TrackingPrevention, i) => {
                s.tracking_prevention = TrackingPrevention::ALL[i.min(TrackingPrevention::ALL.len() - 1)];
                self.apply_tracking_prevention();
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
            UiHit::HotkeySlot(action, slot) => {
                let same = self.ui.recording().is_some_and(|e| e.action == action && e.slot == slot);
                if same {
                    self.ui.cancel_recording();
                } else {
                    let mods = (self.mods.control_key(), self.mods.shift_key(), self.mods.alt_key());
                    self.ui.start_recording(action, slot, mods);
                }
                return;
            }
            UiHit::HotkeyAdd(action) => {
                let mods = (self.mods.control_key(), self.mods.shift_key(), self.mods.alt_key());
                self.ui.start_recording(action, None, mods);
                return;
            }
            UiHit::HotkeyClear(action, slot) => {
                self.ui.cancel_recording();
                if s.hotkeys.remove(action, slot) {
                    hotkeys::set_active(&s.hotkeys);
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
        self.settings.save();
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
                self.settings.save();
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
                    self.settings.save();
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
                    self.home_settings_dirty = true;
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
                    self.home_settings_dirty = true;
                    self.sync_all_home_tabs();
                }
                changed
            }
            DragTarget::Slider(Field::HomePinBlur) => {
                let next = (v * HOME_PIN_BLUR_MAX as f32).round() as u32;
                let changed = self.settings.home_pin_blur != next;
                self.settings.home_pin_blur = next;
                if changed {
                    self.home_settings_dirty = true;
                    self.sync_all_home_tabs();
                }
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
            self.settings.save();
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
                            self.settings.save();
                        }
                    }
                    UiHit::Slider(Field::SettingsHeightStretch) => {
                        let cur = self.settings.settings_height_stretch as i32;
                        let step = if dir < 0.0 { -5 } else { 5 };
                        let next = (cur + step).clamp(0, SETTINGS_HEIGHT_STRETCH_MAX as i32) as u32;
                        if self.settings.settings_height_stretch != next {
                            self.settings.settings_height_stretch = next;
                            self.settings.save();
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
                            self.settings.save();
                        }
                    }
                    UiHit::Slider(Field::HomeTileGap) => {
                        let step = if dir < 0.0 { -2 } else { 2 };
                        let next = (self.settings.home_tile_gap as i32 + step)
                            .clamp(HOME_TILE_GAP_MIN as i32, HOME_TILE_GAP_MAX as i32) as u32;
                        if self.settings.home_tile_gap != next {
                            self.settings.home_tile_gap = next;
                            self.home_settings_dirty = true;
                            self.sync_all_home_tabs();
                            self.settings.save();
                        }
                    }
                    UiHit::Slider(Field::HomeTileRadius) => {
                        let step = if dir < 0.0 { -2 } else { 2 };
                        let next = (self.settings.home_tile_radius as i32 + step)
                            .clamp(HOME_TILE_RADIUS_MIN as i32, HOME_TILE_RADIUS_MAX as i32) as u32;
                        if self.settings.home_tile_radius != next {
                            self.settings.home_tile_radius = next;
                            self.home_settings_dirty = true;
                            self.sync_all_home_tabs();
                            self.settings.save();
                        }
                    }
                    UiHit::Slider(Field::HomePinBlur) => {
                        let step = if dir < 0.0 { -5 } else { 5 };
                        let next = (self.settings.home_pin_blur as i32 + step)
                            .clamp(0, HOME_PIN_BLUR_MAX as i32) as u32;
                        if self.settings.home_pin_blur != next {
                            self.settings.home_pin_blur = next;
                            self.home_settings_dirty = true;
                            self.sync_all_home_tabs();
                            self.settings.save();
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
                t.loading = true;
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

    fn reopen_closed_tab(&mut self) {
        let Some(ct) = self.history.pop_closed_tab() else { return };
        self.open_history_url(&ct.url, false);
    }

    fn run_history_action(&mut self, action: HistoryAction) {
        let lang = self.settings.lang;
        match action {
            HistoryAction::None => {}
            HistoryAction::ClearNotice => self.history.clear_notice(),
            HistoryAction::SetError(msg) => self.history.set_notice(msg, true),
            HistoryAction::EnableRecording => {
                self.settings.save_history = true;
                self.settings.save();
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
                    self.open_history_url(&ct.url, background);
                }
            }
            HistoryAction::RemoveClosed(id) => {
                let _ = self.history.take_closed_tab(id);
            }
            HistoryAction::ClearClosed => {
                if self.history.clear_closed_tabs() > 0 {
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
                let msg = match lang {
                    Lang::Ru => format!("Удалено записей для {dom}: {removed}"),
                    Lang::En => format!("Removed {removed} entries for {dom}"),
                };
                self.history.set_notice(msg, false);
            }
            HistoryAction::ClearRange(range) => {
                let removed = self.history.clear_range(range);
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
                self.open_privacy_settings();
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
        if !self.settings.offer_save_passwords || !self.passwords.is_unlocked() {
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
        self.passwords.busy_label = Some(
            lang.pick("Подтвердите вход ПИН-кодом Windows…", "Verify with your Windows PIN…").into(),
        );
        self.passwords.clear_notice();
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
        let proxy = self.proxy.clone();
        self.pending_hello_prompt =
            win_hello::request_verification_for_window(hwnd_of(&self.window), prompt, move |outcome| {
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
                        self.passwords.set_notice(
                            lang.pick(
                                "ПИН-код Windows не настроен — задайте мастер-пароль",
                                "Windows PIN is not configured — set a master password",
                            ),
                            true,
                        );
                    }
                    VerifyOutcome::Busy => {
                        self.passwords.busy = false;
                        self.passwords.busy_label = None;
                        self.passwords.set_notice(
                            lang.pick(
                                "Windows Hello сейчас занят — попробуйте ещё раз",
                                "Windows Hello is busy — please try again",
                            ),
                            true,
                        );
                    }
                    VerifyOutcome::RetriesExhausted => {
                        self.passwords.busy = false;
                        self.passwords.busy_label = None;
                        self.passwords.set_notice(
                            lang.pick(
                                "Превышено число попыток ввода ПИН-кода Windows",
                                "Too many Windows PIN attempts",
                            ),
                            true,
                        );
                    }
                    VerifyOutcome::Failed => {
                        self.passwords.busy = false;
                        self.passwords.busy_label = None;
                        self.passwords.set_notice(
                            lang.pick(
                                "Не удалось выполнить проверку Windows Hello",
                                "Windows Hello verification failed",
                            ),
                            true,
                        );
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
                        self.passwords.set_notice(
                            lang.pick(
                                "Хранилище защищено ПИН-кодом Windows",
                                "Vault protected with Windows PIN",
                            ),
                            false,
                        );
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
                        self.passwords.set_notice(
                            lang.pick(
                                "Хранилище переведено на ПИН-код Windows",
                                "Vault switched to Windows PIN protection",
                            ),
                            false,
                        );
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

    fn apply_tracking_prevention(&self) {
        if let Some(wv) = self.any_webview() {
            cookies::apply_tracking_prevention(wv, self.settings.tracking_prevention);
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

    fn active_security(&self) -> ConnectionSecurity {
        match self.browser.active_tab() {
            Some(t) => ConnectionSecurity::classify(&t.url, t.cert_error.as_ref()),
            None => ConnectionSecurity::Internal,
        }
    }

    fn sync_site_info_indicator(&mut self) {
        let active_url = self.active_tab_url();
        let sec = self.active_security();
        self.browser.site_icon = SiteIconKind::from_security(&sec);
        self.browser.site_perms_active = site_permissions::extract_origin(&active_url)
            .is_some_and(|o| self.site_perms.has_custom(&o));
        self.browser.site_perm_pending = self.site_perms.pending_for_tab(self.browser.active).is_some();
    }

    fn sync_tab_mute(&self, tab_id: u64) {
        if let Some(t) = self.browser.tab(tab_id)
            && !t.closing
        {
            site_permissions::set_tab_muted(&t.webview, self.site_perms.is_muted(&t.url));
        }
    }

    fn sync_site_mute_all(&self) {
        for t in &self.browser.tabs {
            if !t.closing {
                site_permissions::set_tab_muted(&t.webview, self.site_perms.is_muted(&t.url));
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
                        if perm.to_webview2().is_some() {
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
                self.reload();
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
        if !self.overlay_open() {
            return;
        }
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * panel::WHEEL_STEP,
            MouseScrollDelta::PixelDelta(p) => p.y as f32 / self.scale,
        };
        let p = self.cursor;
        let scrolled = match self.overlay {
            Some(OverlayKind::Settings) => self.ui.scroll_at(p, -dy),
            Some(OverlayKind::History) => self.history_ui.scroll_at(p, -dy),
            Some(OverlayKind::Extensions) => self.ext_ui.scroll_at(p, -dy),
            Some(OverlayKind::Passwords) => self.pm_ui.scroll_at(p, -dy),
            Some(OverlayKind::Cookies) => self.cookies_ui.scroll_at(p, -dy),
            Some(OverlayKind::PageInfo) => self.page_info_ui.scroll_at(p, -dy),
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
            Action::Settings => {
                self.toggle_overlay(OverlayKind::Settings);
                return;
            }
            Action::History => {
                self.toggle_overlay(OverlayKind::History);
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
            Action::Settings | Action::History | Action::Extensions | Action::Passwords | Action::Cookies => {}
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
        let url = self.browser.active_tab().map(|t| t.url.clone()).unwrap_or_default();
        let text = if browser::is_home(&url) { String::new() } else { url };
        self.browser.field.focus_with(&text);
        if let Some(t) = self.browser.active_tab() {
            let _ = t.webview.focus_parent();
        }
        self.window.request_redraw();
    }

    fn submit(&mut self) {
        let input = self.browser.field.text.trim().to_string();
        if input.is_empty() {
            return;
        }
        let url = to_url(&input, self.settings.search);
        self.browser.field.blur();
        let active_id = self.browser.active;
        self.home_unlocked.remove(&active_id);
        if let Some(t) = self.browser.tab_mut(active_id) {
            t.url = url.clone();
            t.loading = true;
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

    fn reload(&self) {
        if let Some(t) = self.browser.active_tab() {
            let _ = t.webview.reload();
        }
    }

    fn go_home(&mut self) {
        self.browser.field.blur();
        let lang = self.settings.lang;
        let active_id = self.browser.active;
        self.home_unlocked.remove(&active_id);
        let html = self.render_home_html(active_id);
        if let Some(t) = self.browser.tab_mut(active_id) {
            t.url.clear();
            t.loading = false;
            t.cert_error = None;
            t.reveal.wait_load = false;
            let _ = t.webview.load_html(&html);
            let _ = t.webview.focus();
        }
        self.browser.set_title(&mut self.fonts, active_id, i18n::tab_home(lang));
        self.history.forget_tab(active_id);
        self.dismiss_mismatched_pending(active_id, "");
        self.sync_tab_mute(active_id);
        self.sync_password_indicators();
        self.sync_site_info_indicator();
        self.window.request_redraw();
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

    fn push_home_state(&self, tab_id: u64) {
        let Some(t) = self.browser.tab(tab_id) else { return };
        if t.closing || t.pending.is_some() || !browser::is_home(&t.url) {
            return;
        }
        let unlocked = self.home_unlocked.get(&tab_id).cloned().unwrap_or_default();
        let open_tabs = self.open_tab_hints(tab_id);
        let js = speed_dial::build_state_update_script(
            &self.settings,
            &self.speed_dial,
            &self.favicons,
            &unlocked,
            &open_tabs,
        );
        let _ = t.webview.evaluate_script(&js);
    }

    fn sync_all_home_tabs(&self) {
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
            t.loading = true;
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
            "open_url" => {
                let Some(item_id) = obj.get("item_id").and_then(speed_dial::JsonVal::as_u64) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                let folder_id = obj.get("folder_id").and_then(speed_dial::JsonVal::as_u64);
                let new_tab = obj.get("new_tab").and_then(speed_dial::JsonVal::as_bool).unwrap_or(false);
                if !self.is_home_tile_accessible(tab_id, item_id, folder_id) {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                let Some(url) = self.speed_dial.find_tile(item_id, folder_id).map(|t| t.url.clone()) else {
                    self.send_home_reply(tab_id, req_id, false, None);
                    return;
                };
                self.navigate_from_home(tab_id, &url, new_tab);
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
                let color = obj.get("color").and_then(speed_dial::JsonVal::as_str).and_then(theme::parse_hex);
                let folder_id = obj.get("folder_id").and_then(speed_dial::JsonVal::as_u64);
                let pin = obj.get("pin").and_then(speed_dial::JsonVal::as_str).filter(|s| !s.trim().is_empty());
                if let Some(fid) = folder_id
                    && !self.is_home_folder_accessible(tab_id, fid)
                {
                    self.send_home_reply(tab_id, req_id, false, Some(locked_err));
                    return;
                }
                match self.speed_dial.add_tile(title, url, color, folder_id, pin) {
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
                let color = obj.get("color").and_then(speed_dial::JsonVal::as_str).and_then(theme::parse_hex);
                let pin = obj.get("pin").and_then(speed_dial::JsonVal::as_str).filter(|s| !s.trim().is_empty());
                match self.speed_dial.add_folder(title, color, pin) {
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
                let color = obj
                    .get("color")
                    .and_then(speed_dial::JsonVal::as_str)
                    .and_then(theme::parse_hex)
                    .unwrap_or(theme::ACCENT_RGB);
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
                    .update_tile(id, folder_id, target_folder_id, title, url, color, pin_action)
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
                let color = obj
                    .get("color")
                    .and_then(speed_dial::JsonVal::as_str)
                    .and_then(theme::parse_hex)
                    .unwrap_or(theme::ACCENT_RGB);
                let pin_action_str = obj.get("pin_action").and_then(speed_dial::JsonVal::as_str).unwrap_or("keep");
                let pin_str = obj.get("pin").and_then(speed_dial::JsonVal::as_str).unwrap_or("");
                let pin_action = match pin_action_str {
                    "set" => PinAction::Set(pin_str.to_string()),
                    "clear" => PinAction::Clear,
                    _ => PinAction::Keep,
                };
                let relock = matches!(pin_action, PinAction::Set(_));
                match self.speed_dial.update_folder(id, title, color, pin_action) {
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
                    self.window.set_cursor(icon);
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
                    self.window.set_cursor(icon);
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
                    self.window.set_cursor(icon);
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
                    self.window.set_cursor(icon);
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
                    self.window.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::PageInfo) => {
                let hit = self.page_info_ui.hit(self.cursor);
                if hit != self.page_info_ui.hover() {
                    self.page_info_ui.set_hover(hit);
                    let icon = if hit.clickable() { CursorIcon::Pointer } else { CursorIcon::Default };
                    self.window.set_cursor(icon);
                    self.window.request_redraw();
                }
                return;
            }
            None => {}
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
                Hit::SiteInfo | Hit::SavePromptAccept | Hit::SavePromptDismiss => CursorIcon::Pointer,
                _ => CursorIcon::Default,
            };
            self.window.set_cursor(icon);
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
                            self.settings.save();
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
                            if self.page_info_ui.view == PageInfoView::Prompt
                                && let Some(req) = self.site_perms.pending_for_tab(self.browser.active)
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
                        let active_url = self.active_tab_url();
                        let action = self.page_info_ui.apply_hit(hit, &active_url, &self.site_perms);
                        self.run_page_info_action(action);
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
                let double = self
                    .last_press
                    .is_some_and(|(t, h)| h == hit && now - t < Duration::from_millis(400));
                self.last_press = Some((now, hit));

                if hit != Hit::Address && self.browser.field.focused {
                    self.browser.field.blur();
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
                    Hit::Tab(id) => self.activate(id),
                    Hit::Address => {
                        if !self.browser.field.focused {
                            self.focus_field();
                        } else if double {
                            self.browser.field.all_selected = true;
                        } else {
                            let i = self.browser.field_index_at(self.cursor.0);
                            self.browser.field.move_to(i);
                        }
                    }
                    Hit::TabClose(_)
                    | Hit::Button(_)
                    | Hit::ToolbarButton(_)
                    | Hit::SiteInfo
                    | Hit::SavePromptAccept
                    | Hit::SavePromptDismiss => {
                        self.browser.pressed = Some(hit)
                    }
                    Hit::Nothing => {}
                }
                self.window.request_redraw();
            }
            (MouseButton::Left, ElementState::Released) => {
                let pressed = self.browser.pressed.take();
                if pressed == Some(hit) {
                    match hit {
                        Hit::TabClose(id) => {
                            if !self.close_tab(id) {
                                self.begin_close();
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
                        Hit::SavePromptAccept => {
                            let _ = self.passwords.accept_pending_save();
                            self.sync_password_indicators();
                        }
                        Hit::SavePromptDismiss => {
                            self.passwords.pending_save = None;
                            self.sync_password_indicators();
                        }
                        _ => {}
                    }
                }
                self.window.request_redraw();
            }
            (MouseButton::Right, ElementState::Released) => {
                let on_toolbar_strip =
                    matches!(hit, Hit::Nothing) && self.cursor.1 >= browser::STRIP_H && self.cursor.1 < browser::TOP_H;
                if matches!(hit, Hit::ToolbarButton(_)) || on_toolbar_strip {
                    self.open_toolbar_settings();
                }
            }
            (MouseButton::Middle, ElementState::Pressed) => {
                self.browser.press_middle(hit);
            }
            (MouseButton::Middle, ElementState::Released) => {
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
            Btn::Reload => self.reload(),
            Btn::NewTab => self.new_tab(None),
            Btn::Min => self.window.set_minimized(true),
            Btn::Max => self.toggle_maximize(),
            Btn::Close => self.begin_close(),
        }
    }

    fn click_toolbar_button(&mut self, tb: ToolbarButton) {
        match tb {
            ToolbarButton::History => self.toggle_overlay(OverlayKind::History),
            ToolbarButton::Passwords => self.toggle_overlay(OverlayKind::Passwords),
            ToolbarButton::Cookies => self.toggle_overlay(OverlayKind::Cookies),
            ToolbarButton::Extensions => self.toggle_overlay(OverlayKind::Extensions),
            ToolbarButton::SitePermissions => self.open_site_permissions_view(),
            ToolbarButton::Home => self.go_home(),
            ToolbarButton::Settings => self.toggle_overlay(OverlayKind::Settings),
        }
    }

    fn key(&mut self, ev: &KeyEvent) {
        let ctrl = self.mods.control_key();
        let shift = self.mods.shift_key();
        let alt = self.mods.alt_key();
        let focused = self.browser.field.focused;

        // Горячие клавиши — по физической клавише, чтобы работали в любой раскладке
        if let PhysicalKey::Code(code) = ev.physical_key {
            // Запись нового сочетания в параметрах перехватывает нажатия до срабатывания текущих хоткеев
            if self.overlay == Some(OverlayKind::Settings) && self.ui.is_open() && self.ui.is_recording_hotkey() {
                if !ev.repeat {
                    self.handle_hotkey_recording(code, ctrl, shift, alt);
                }
                self.window.request_redraw();
                return;
            }
            if !ev.repeat {
                hotkeys::release(); // новое нажатие: автоповтор прежней клавиши закончился
            }
            if let Some(hk) = hotkeys::by_code(code, ctrl, shift, alt) {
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
                                let pid = self.site_perms.pending_for_tab(self.browser.active).map(|r| r.id);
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
                    _ => {}
                }
                return;
            }
            let handled = match (ctrl, alt, code) {
                (true, false, KeyCode::KeyA) if focused => {
                    self.browser.field.all_selected = true;
                    true
                }
                (true, false, KeyCode::KeyC | KeyCode::KeyX) if focused => {
                    if self.browser.field.all_selected {
                        let text = self.browser.field.text.clone();
                        if let Some(cb) = self.clipboard() {
                            let _ = cb.set_text(text);
                        }
                        if code == KeyCode::KeyX {
                            self.browser.field.backspace(false);
                        }
                    }
                    true
                }
                (true, false, KeyCode::KeyV) if focused => {
                    if let Some(text) = self.clipboard().and_then(|cb| cb.get_text().ok()) {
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
        let f = &mut self.browser.field;
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => self.submit(),
            Key::Named(NamedKey::Escape) => {
                f.blur();
                if let Some(t) = self.browser.active_tab() {
                    let _ = t.webview.focus();
                }
            }
            Key::Named(NamedKey::Backspace) => f.backspace(ctrl),
            Key::Named(NamedKey::Delete) => f.delete(),
            Key::Named(NamedKey::ArrowLeft) => {
                let i = if f.all_selected { 0 } else if ctrl { f.word_left() } else { f.prev_char() };
                f.move_to(i);
            }
            Key::Named(NamedKey::ArrowRight) => {
                let i = if f.all_selected { f.text.len() } else if ctrl { f.word_right() } else { f.next_char() };
                f.move_to(i);
            }
            Key::Named(NamedKey::Home) => f.move_to(0),
            Key::Named(NamedKey::End) => {
                let n = f.text.len();
                f.move_to(n);
            }
            _ => {
                // AltGr = Ctrl+Alt — тоже печатает символы
                if !ctrl || alt {
                    if let Some(text) = &ev.text {
                        f.insert(text);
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

/// Горячие клавиши, пока фокус внутри страницы: клавиатуру тогда получает WebView2,
/// а не наше окно. Перехватываем сочетания из таблицы до того, как их увидит сайт.
fn hook_hotkeys(webview: &wry::WebView, proxy: EventLoopProxy<UserEvent>) {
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
            if let Some(hk) = hotkeys::by_vk(vk, down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU)) {
                hotkeys::hold(hk);
                args.SetHandled(true)?;
                let _ = proxy.send_event(UserEvent::Hotkey(hk.action, repeat));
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

/// Отслеживает смену адреса страницы, включая SPA-переходы (`history.pushState`)
/// в Chrome Web Store, Microsoft Edge Add-ons и на обычных веб-приложениях.
fn hook_source_changed(webview: &wry::WebView, tab_id: u64, proxy: EventLoopProxy<UserEvent>) {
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
fn hook_web_ipc(webview: &wry::WebView, tab_id: u64, proxy: EventLoopProxy<UserEvent>) {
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
            if ext_store::is_trusted_store_url(&src) {
                let _ = proxy.send_event(UserEvent::StoreIpc(tab_id, src.clone(), body.clone()));
            }
            if body.contains("\"violet_pm\"")
                && passwords::parse_url_origin(&src).is_some_and(|(secure, _, _)| secure)
            {
                let _ = proxy.send_event(UserEvent::PmCapture(tab_id, src.clone(), body.clone()));
            }
            if (src == "about:blank" || src.starts_with("data:")) && body.contains("\"violet_home\"") {
                let _ = proxy.send_event(UserEvent::HomeIpc(tab_id, src, body));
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
fn register_pm_capture_script_async(webview: &wry::WebView) {
    use webview2_com::AddScriptToExecuteOnDocumentCreatedCompletedHandler;
    use windows_core::HSTRING;
    let js = HSTRING::from(passwords::LOGIN_CAPTURE_INIT_SCRIPT);
    let noop = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
    unsafe {
        let _ = webview.webview().AddScriptToExecuteOnDocumentCreated(&js, &noop);
    }
}

fn hwnd_of(window: &Window) -> Option<windows::Win32::Foundation::HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(windows::Win32::Foundation::HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// DWM-«плащ»: окно существует и рисуется, но на экране его не видно.
/// Так WebView2 успевает отрисовать страницу до того, как окно появится.
fn set_cloak(window: &Window, cloak: bool) {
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

/// Период обновления монитора, с. От него зависит шаг каждого кадра анимаций.
fn refresh_period(m: Option<&MonitorHandle>) -> f32 {
    let hz = m.and_then(|m| m.refresh_rate_millihertz()).map_or(0.0, |mhz| mhz as f32 / 1000.0);
    // 0 и 1 Гц — «частота по умолчанию» у некоторых драйверов: тогда считаем 60
    1.0 / if (24.0..=1000.0).contains(&hz) { hz } else { 60.0 }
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

/// Включает невидимый режим прогрева вкладки: обрезаем `WRY_WEBVIEW` пустым регионом 0×0
/// и делаем окно видимым (`WS_VISIBLE`), чтобы Chromium переразмерил и отрисовал D3D-окно
/// без показа чёрного прямоугольника пользователю.
fn begin_clipped_reveal(t: &mut browser::Tab, bounds: Rect) {
    if !t.reveal.clipped {
        set_webview_clipped(t.webview.hwnd(), true);
        t.reveal.clipped = true;
    }
    t.reveal.since = Some(Instant::now());
    t.reveal.nudge_restore_at = None;
    let _ = t.webview.set_bounds(bounds);
    let _ = t.webview.set_visible(true);
}

/// Обрезает контейнер WebView2 (вместе со всеми дочерними окнами, включая DirectComposition
/// `Intermediate D3D Window`) пустым регионом 0×0 или возвращает нормальную прямоугольную область.
fn set_webview_clipped(wv_hwnd: windows::Win32::Foundation::HWND, clipped: bool) {
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};
    unsafe {
        if clipped {
            let rgn = CreateRectRgn(0, 0, 0, 0);
            if !rgn.is_invalid() && SetWindowRgn(wv_hwnd, Some(rgn), false) == 0 {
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
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_8;
    use windows_core::Interface;
    if let Ok(wv8) = webview.webview().cast::<ICoreWebView2_8>() {
        unsafe {
            let _ = wv8.SetIsMuted(true);
        }
    }
}

/// Регистрирует скрипт магазинов расширений асинхронно, чтобы не блокировать `build_as_child`
/// до первичного `set_bounds` и ускорить открытие обычных вкладок.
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
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW,
        WS_EX_LAYERED,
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

/// Красит «подложку» окна (то, что Windows показывает, пока нет кадра) в цвет темы.
/// По умолчанию она белая — отсюда белые вспышки при запуске, новой вкладке и закрытии.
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

/// Текст из адресной строки → URL (или поиск в Google)
fn to_url(s: &str, search: Search) -> String {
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
        history_ui.update(&mut fs, 1.0, 0.016, &history, "", true, false, Lang::Ru, win);
        let (mut bg, mut texts) = (Vec::new(), Vec::new());
        history_ui.build(&mut bg, &mut texts);
        assert!((panel_h_from_bg(&bg) - expected_h).abs() <= 1.0, "HistoryUi height mismatch");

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
}
