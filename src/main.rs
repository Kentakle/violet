// В релизе — без консольного окна
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod browser;
mod capture;
mod gfx;
mod hotkeys;
mod session;
mod settings;
mod settings_ui;
mod theme;
mod window_state;

use std::sync::Arc;
use std::time::{Duration, Instant};

use browser::{Browser, Btn, Hit};
use gfx::Quad;
use hotkeys::Action;
use settings::{AnimSpeed, REMEMBER_MAX, Search, Settings};
use settings_ui::{Field, SettingsUi, UiHit};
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

const HOME_HTML: &str = include_str!("home.html");

/// События от WebView2 (приходят из его потоков через прокси)
enum UserEvent {
    Title(u64, String),
    Load(u64, bool, String),
    Navigating(u64, String),
    OpenTab(String),
    /// Горячая клавиша, нажатая, пока фокус в странице (повтор при удержании?)
    Hotkey(Action, bool),
    /// Окно погасло — выходим. Через событие: exit() вне обработчика сообщений
    /// не будит цикл winit, и процесс бы завис.
    Exit,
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
    /// Открыты параметры: страница спрятана, вместо неё рисуется снимок
    overlay: bool,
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

        let mut fonts = gfx::make_font_system();
        let gfx = gfx::Gfx::new(window.clone());
        let settings = Settings::load();
        anim::set_speed(settings.anim_speed.factor());
        let mut browser = Browser::new(&mut fonts, scale);
        browser.placeholder = settings.search.placeholder();
        let size = window.inner_size().to_logical::<f32>(scale as f64);
        browser.size = (size.width, size.height);

        let profile = std::env::var("LOCALAPPDATA")
            .map(|p| std::path::PathBuf::from(p).join("Violet").join("Profile"))
            .ok();
        let monitor = window.current_monitor();
        let frame_dt = refresh_period(monitor.as_ref());

        let mut st = State {
            browser,
            settings,
            ui: SettingsUi::new(),
            overlay: false,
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
        st.frame();
        self.st = Some(st);
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        if let Some(mut st) = self.st.take() {
            if let Some(ws) = hwnd_of(&st.window).and_then(window_state::WindowState::capture) {
                ws.save();
            }
            st.save_session();
            // Сначала прячем окно, потом разрушаем вкладки и графику —
            // иначе на миг видна пустая (белая) подложка окна
            set_cloak(&st.window, true);
            st.window.set_visible(false);
            st.browser.tabs.clear();
            drop(st);
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if let (StartCause::ResumeTimeReached { .. }, Some(st)) = (cause, &mut self.st) {
            st.try_reveal();
            // Таймер мигания курсора
            st.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(st) = &mut self.st else { return };
        st.try_reveal();
        st.expire_patch();
        // В покое не рисуем вообще. Просыпаемся только ради мигания курсора, проявления окна
        // и чтобы выбросить снимок из-под страницы.
        let mut wake: Option<Instant> = st.reveal_at;
        if let Some(t) = st.patch_until {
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
        if let UserEvent::Title(id, _) | UserEvent::Load(id, ..) | UserEvent::Navigating(id, _) = &ev {
            if st.browser.tab(*id).is_some_and(|t| t.pending.is_some()) {
                return;
            }
        }
        match ev {
            UserEvent::Title(id, title) => {
                let title = if title.trim().is_empty() {
                    st.browser.tab(id).map(|t| browser::display_url(&t.url).to_string()).unwrap_or_default()
                } else {
                    title
                };
                st.browser.set_title(&mut st.fonts, id, &title);
            }
            UserEvent::Load(id, started, url) => {
                if !started && st.reveal_at.is_some() {
                    // Страница отрисована — проявляем окно через пару кадров
                    st.reveal_at = Some(Instant::now() + Duration::from_millis(30));
                }
                if let Some(t) = st.browser.tab_mut(id) {
                    t.loading = started;
                    t.url = url;
                }
            }
            UserEvent::Navigating(id, url) => {
                if let Some(t) = st.browser.tab_mut(id) {
                    t.loading = true;
                    t.url = url;
                }
            }
            UserEvent::OpenTab(url) => st.new_tab(Some(&url)),
            UserEvent::Exit => {}
            UserEvent::Hotkey(a, repeat) => {
                if !repeat || a.repeats() {
                    st.run_action(a);
                }
            }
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
            WindowEvent::ModifiersChanged(m) => st.mods = m.state(),
            WindowEvent::Focused(false) => {
                // Фокус ушёл (в страницу или другое окно)
                if st.browser.field.focused {
                    st.browser.field.blur();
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

        self.busy = self.browser.step(dt);
        self.browser.sync_field_label(&mut self.fonts);
        self.busy |= self.ui.update(&mut self.fonts, self.scale, dt, &self.settings, self.browser.size);
        self.busy |= self.step_fade();

        // Параметры закрылись — возвращаем живую страницу вместо снимка. Сам снимок пока
        // остаётся на её месте (см. `patch_until`): этот кадр выглядит так же, как последний
        // кадр закрывания, так что неважно, когда именно страница появится поверх.
        if self.overlay && self.ui.finished_closing() {
            self.overlay = false;
            self.ui.snap_closed();
            self.patch_until = Some(Instant::now() + PATCH_HOLD);
            if let Some(t) = self.browser.active_tab() {
                let _ = t.webview.set_visible(true);
                let _ = t.webview.focus();
            }
            self.update_hover();
        }

        self.bg.clear();
        self.fg.clear();
        self.obg.clear();
        let mut texts = Vec::with_capacity(64);
        let mut otexts = Vec::with_capacity(64);
        let time = self.clock as f32;
        self.browser.build(time, &mut self.bg, &mut self.fg, &mut texts);
        let overlay = if self.overlay {
            let bounds = self.ui.build(&mut self.obg, &mut otexts);
            let strength = self.settings.backdrop_blur as f32 / 100.0;
            Some(gfx::Overlay {
                blur: self.ui.blur() * strength,
                dim: self.ui.dim(),
                layer: gfx::Layer { bg: &self.obg, texts: &otexts, fg: &[] },
                alpha: self.ui.alpha(),
                bounds,
            })
        } else {
            None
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
        // Список параметров мог прокрутиться под неподвижным курсором
        if self.overlay && self.ui.open {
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
            self.window.request_redraw();
        }
    }

    /// Закрыть браузер: сначала окно плавно гаснет, потом выходим
    fn begin_close(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        if self.reveal_at.is_some() {
            let _ = self.proxy.send_event(UserEvent::Exit); // окно ещё не показано — гасить нечего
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
                let _ = self.proxy.send_event(UserEvent::Exit);
            }
            return false;
        }
        set_alpha(&self.window, Some((a * 255.0).round() as u8));
        true
    }

    fn page_bounds(&self) -> Rect {
        let (x, y, w, h) = self.browser.page_rect();
        let s = self.scale;
        Rect {
            position: wry::dpi::PhysicalPosition::new((x * s).round() as i32, (y * s).round() as i32).into(),
            size: wry::dpi::PhysicalSize::new((w * s).round() as u32, (h * s).round() as u32).into(),
        }
    }

    fn update_page_bounds(&self) {
        if let Some(t) = self.browser.active_tab() {
            let _ = t.webview.set_bounds(self.page_bounds());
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
        let (p1, p2, p3, p4) = (self.proxy.clone(), self.proxy.clone(), self.proxy.clone(), self.proxy.clone());
        let builder = WebViewBuilder::new_with_web_context(&mut self.web_ctx)
            .with_bounds(bounds)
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
        let builder = match (url, lazy) {
            (_, Some(_)) => builder.with_url("about:blank"),
            (Some(u), None) => builder.with_url(u),
            (None, None) => builder.with_html(HOME_HTML),
        };
        let webview = match builder.build_as_child(&*self.window) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("WebView2: {e}");
                return None;
            }
        };
        // Подложка контейнера WebView2 — тёмная, а не белая
        set_dark_background(webview.hwnd());
        hook_hotkeys(&webview, self.proxy.clone());
        let title = match (url, lazy) {
            (_, Some(t)) if !t.is_empty() => t,
            (Some(u), Some(_)) => browser::display_url(u),
            (Some(_), None) => "Загрузка…",
            (None, _) => "Главная",
        };
        self.browser.add_tab(&mut self.fonts, id, webview, title);
        if lazy.is_some() {
            if let Some(t) = self.browser.tab_mut(id) {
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
        self.browser.active = id;
        // Отложенная вкладка — пора загрузить
        if let Some(t) = self.browser.tab_mut(id) {
            if let Some(url) = t.pending.take() {
                if url.is_empty() {
                    let _ = t.webview.load_html(HOME_HTML);
                } else {
                    t.loading = true;
                    let _ = t.webview.load_url(&url);
                }
            }
        }
        let bounds = self.page_bounds();
        for t in &self.browser.tabs {
            if t.id == id {
                let _ = t.webview.set_bounds(bounds);
                // Пока открыты параметры, страница спрятана под снимком
                let _ = t.webview.set_visible(!self.overlay);
            } else {
                let _ = t.webview.set_visible(false);
            }
        }
        self.apply_memory_levels();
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
        let idx = open.iter().position(|&t| t == id).unwrap_or(0);
        if let Some(t) = self.browser.tab_mut(id) {
            t.closing = true;
            let _ = t.webview.set_visible(false);
        }
        if self.browser.active == id {
            let next = open.get(idx + 1).or_else(|| open.get(idx.wrapping_sub(1))).copied();
            if let Some(n) = next {
                self.activate(n);
            }
        }
        self.window.request_redraw();
        true
    }

    /// Скрытые вкладки отдают память системе (параметр «Экономия памяти»)
    fn apply_memory_levels(&self) {
        let low = if self.settings.save_memory { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal };
        for t in &self.browser.tabs {
            let level = if t.id == self.browser.active { MemoryUsageLevel::Normal } else { low };
            let _ = t.webview.set_memory_usage_level(level);
        }
    }

    // ─────────── Параметры ───────────

    fn toggle_settings(&mut self) {
        if self.ui.open {
            self.ui.close();
            self.window.request_redraw();
            return;
        }
        if self.browser.field.focused {
            self.browser.field.blur();
        }
        self.browser.pressed = None;
        self.browser.hover = Hit::Nothing;
        let remember = Duration::from_secs(self.settings.remember_minutes as u64 * 60);
        // Снимок берём, только пока на экране живая страница
        // (если окно ещё исчезает после прошлого закрытия — снимок уже есть)
        let handoff = !self.overlay;
        if handoff {
            self.end_patch();
            if let Some(shot) = hwnd_of(&self.window).and_then(capture::capture) {
                self.gfx.set_backdrop(&shot);
            }
            self.present_handoff();
        }
        self.ui.open(remember);
        self.overlay = true;
        if handoff {
            // Под страницей уже показан её снимок — теперь её можно прятать
            if let Some(t) = self.browser.active_tab() {
                let _ = t.webview.set_visible(false);
                let _ = t.webview.focus_parent();
            }
        }
        self.window.set_cursor(CursorIcon::Default);
        self.update_hover();
        // Появление начнётся со следующего кадра — от нуля, с того самого снимка
        self.window.request_redraw();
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
        if self.patch_until.take().is_some() && !self.overlay {
            self.gfx.clear_backdrop();
        }
    }

    fn expire_patch(&mut self) {
        if self.patch_until.is_some_and(|t| Instant::now() >= t) {
            self.end_patch();
        }
    }

    fn apply_ui(&mut self, hit: UiHit) {
        let s = &mut self.settings;
        match hit {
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
                self.browser.placeholder = s.search.placeholder();
            }
            UiHit::Choice(Field::AnimSpeed, i) => {
                s.anim_speed = AnimSpeed::ALL[i.min(AnimSpeed::ALL.len() - 1)];
                anim::set_speed(s.anim_speed.factor());
            }
            UiHit::Toggle(Field::SaveMemory) => {
                s.save_memory = !s.save_memory;
                self.apply_memory_levels();
            }
            UiHit::Toggle(Field::RestoreTabs) => s.restore_tabs = !s.restore_tabs,
            UiHit::Step(Field::Remember, d) => {
                s.remember_minutes = (s.remember_minutes as i32 + d).clamp(0, REMEMBER_MAX as i32) as u32;
            }
            _ => return,
        }
        self.settings.save();
    }

    /// Ползунок в положении `v` (0..1). Сохраняется отдельно — когда отпустили.
    fn set_slider(&mut self, field: Field, v: f32) {
        if field == Field::BackdropBlur {
            self.settings.backdrop_blur = (v.clamp(0.0, 1.0) * 100.0).round() as u32;
        }
    }

    fn drag_slider(&mut self) {
        if let Some(f) = self.ui.dragging {
            let before = self.settings.backdrop_blur;
            if let Some(v) = self.ui.slider_value(f, self.cursor.0) {
                self.set_slider(f, v);
            }
            if self.settings.backdrop_blur != before {
                self.window.request_redraw();
            }
        }
    }

    /// Клавиатура в открытых параметрах: печать идёт в поиск
    fn settings_key(&mut self, code: KeyCode, ev: &KeyEvent, ctrl: bool, alt: bool) {
        let searching = !self.ui.query().is_empty();
        match code {
            KeyCode::Escape if searching => self.ui.set_query(""),
            KeyCode::Escape => self.ui.close(),
            KeyCode::ArrowUp if !searching => self.ui.select_section(self.ui.section.saturating_sub(1)),
            KeyCode::ArrowDown if !searching => self.ui.select_section(self.ui.section + 1),
            KeyCode::ArrowUp | KeyCode::ArrowDown => {
                let d = if code == KeyCode::ArrowUp { -1.0 } else { 1.0 };
                self.ui.scroll_by(d * settings_ui::WHEEL_STEP);
            }
            // Стрелки влево/вправо двигают ползунок под курсором на 5 %
            KeyCode::ArrowLeft | KeyCode::ArrowRight => {
                if let UiHit::Slider(f) = self.ui.hover {
                    let d = if code == KeyCode::ArrowLeft { -5 } else { 5 };
                    let cur = match f {
                        Field::BackdropBlur => self.settings.backdrop_blur as i32,
                        _ => return,
                    };
                    self.set_slider(f, (cur + d).clamp(0, 100) as f32 / 100.0);
                    self.settings.save();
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

    fn wheel(&mut self, delta: MouseScrollDelta) {
        if !(self.overlay && self.ui.open) {
            return;
        }
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, y) => y * settings_ui::WHEEL_STEP,
            MouseScrollDelta::PixelDelta(p) => p.y as f32 / self.scale,
        };
        self.ui.scroll_by(-dy);
        self.window.request_redraw();
    }

    /// Действие горячей клавиши (из окна или из страницы)
    fn run_action(&mut self, a: Action) {
        if self.closing {
            return;
        }
        if a == Action::Settings {
            self.toggle_settings();
            return;
        }
        if self.ui.open {
            return; // пока открыты параметры, остальные сочетания не действуют
        }
        match a {
            Action::NewTab => self.new_tab(None),
            Action::CloseTab => {
                if !self.close_tab(self.browser.active) {
                    self.begin_close();
                }
            }
            Action::NextTab => self.cycle_tab(1),
            Action::PrevTab => self.cycle_tab(-1),
            Action::FocusAddress => self.focus_field(),
            Action::Reload => self.reload(),
            Action::Back => self.nav("history.back()"),
            Action::Forward => self.nav("history.forward()"),
            Action::Settings => {}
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
        if let Some(t) = self.browser.tab_mut(self.browser.active) {
            t.url = url.clone();
            t.loading = true;
            let _ = t.webview.load_url(&url);
            let _ = t.webview.focus();
        }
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

    fn toggle_maximize(&self) {
        self.window.set_maximized(!self.window.is_maximized());
    }

    fn update_hover(&mut self) {
        if self.overlay {
            self.drag_slider();
            // Пока тянем ползунок, «наведён» он, где бы ни был курсор
            let hit = match self.ui.dragging {
                Some(f) => UiHit::Slider(f),
                None => self.ui.hit(self.cursor),
            };
            if hit != self.ui.hover {
                self.ui.hover = hit;
                let icon = match hit {
                    UiHit::SearchBox => CursorIcon::Text,
                    h if h.clickable() => CursorIcon::Pointer,
                    _ => CursorIcon::Default,
                };
                self.window.set_cursor(icon);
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
                _ => CursorIcon::Default,
            };
            self.window.set_cursor(icon);
            self.window.request_redraw();
        }
    }

    fn mouse(&mut self, state: ElementState, button: MouseButton) {
        if self.overlay {
            let hit = self.ui.hit(self.cursor);
            match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => match hit {
                    UiHit::Outside => self.ui.close(),
                    UiHit::Slider(f) => {
                        self.ui.dragging = Some(f);
                        self.drag_slider();
                    }
                    h if h.clickable() => self.ui.pressed = Some(h),
                    _ => {}
                },
                (MouseButton::Left, ElementState::Released) => {
                    if self.ui.dragging.take().is_some() {
                        self.settings.save();
                        self.update_hover();
                    } else if self.ui.pressed.take() == Some(hit) {
                        self.apply_ui(hit);
                    }
                }
                _ => {}
            }
            self.window.request_redraw();
            return;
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
                        let _ = self.window.drag_window();
                    }
                    Hit::Resize(d) => {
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
                    Hit::TabClose(_) | Hit::Button(_) => self.browser.pressed = Some(hit),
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
                        _ => {}
                    }
                }
                self.window.request_redraw();
            }
            (MouseButton::Middle, ElementState::Pressed) => {
                if let Hit::Tab(id) | Hit::TabClose(id) = hit {
                    if !self.close_tab(id) {
                        self.begin_close();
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

    fn key(&mut self, ev: &KeyEvent) {
        let ctrl = self.mods.control_key();
        let shift = self.mods.shift_key();
        let alt = self.mods.alt_key();
        let focused = self.browser.field.focused;

        // Горячие клавиши — по физической клавише, чтобы работали в любой раскладке
        if let PhysicalKey::Code(code) = ev.physical_key {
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
            if self.overlay {
                // Управление параметрами с клавиатуры
                if self.ui.open {
                    self.settings_key(code, ev, ctrl, alt);
                    self.window.request_redraw();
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
