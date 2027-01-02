//! GPU-отрисовка интерфейса: скруглённые прямоугольники (SDF-шейдер, сглаживание)
//! и текст (glyphon). Порядок слоёв: фон → текст → передний план.
//! Рисуем только когда что-то изменилось или идёт анимация; в покое GPU не трогаем.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use glyphon::{
    Attrs, Buffer, Cache, Color, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Wrap,
};
use winit::window::Window;

use crate::theme::Rgba;

// ───────────────────────────── Прямоугольники ─────────────────────────────

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Quad {
    /// x, y, w, h — физические пиксели
    pub rect: [f32; 4],
    /// Цвет слева / справа (горизонтальный градиент; для сплошной заливки одинаковые)
    pub color0: Rgba,
    pub color1: Rgba,
    /// radius, ширина рамки, обрезка сверху, обрезка снизу (физ. пиксели; 0, 0 — без обрезки)
    pub params: [f32; 4],
    pub border: Rgba,
}

impl Quad {
    pub fn new(rect: [f32; 4], color: Rgba, radius: f32) -> Self {
        Self { rect, color0: color, color1: color, params: [radius, 0.0, 0.0, 0.0], border: [0.0; 4] }
    }
    pub fn gradient(rect: [f32; 4], left: Rgba, right: Rgba) -> Self {
        Self { rect, color0: left, color1: right, params: [0.0; 4], border: [0.0; 4] }
    }
    pub fn with_border(mut self, width: f32, color: Rgba) -> Self {
        self.params[1] = width;
        self.border = color;
        self
    }
    /// Видна только полоса между `top` и `bottom` (физ. пиксели)
    pub fn with_vclip(mut self, top: f32, bottom: f32) -> Self {
        self.params[2] = top;
        self.params[3] = bottom;
        self
    }
}

// screen: ширина и высота цели, затем её левый верхний угол на экране
// (у текстуры слоя параметров — не ноль: в ней рисуется только область панели)
const QUAD_SHADER: &str = r#"
struct Globals { screen: vec4<f32> };
@group(0) @binding(0) var<uniform> g: Globals;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) t: f32,
    @location(2) @interpolate(flat) half: vec2<f32>,
    @location(3) @interpolate(flat) c0: vec4<f32>,
    @location(4) @interpolate(flat) c1: vec4<f32>,
    @location(5) @interpolate(flat) params: vec4<f32>,
    @location(6) @interpolate(flat) bc: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32,
      @location(0) rect: vec4<f32>,
      @location(1) c0: vec4<f32>,
      @location(2) c1: vec4<f32>,
      @location(3) params: vec4<f32>,
      @location(4) bc: vec4<f32>) -> VOut {
    // 4 вершины triangle strip; расширяем на 1px для сглаживания краёв
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let p = rect.xy - vec2<f32>(1.0) + corner * (rect.zw + vec2<f32>(2.0));
    let q = p - g.screen.zw;
    var o: VOut;
    o.pos = vec4<f32>(q.x / g.screen.x * 2.0 - 1.0, 1.0 - q.y / g.screen.y * 2.0, 0.0, 1.0);
    o.half = rect.zw * 0.5;
    o.local = p - rect.xy - o.half;
    o.t = (p.x - rect.x) / max(rect.z, 1.0);
    o.c0 = c0;
    o.c1 = c1;
    // Обрезка сравнивается с пикселем цели — переводим её туда же
    o.params = vec4<f32>(params.xy, params.zw - vec2<f32>(g.screen.w));
    o.bc = bc;
    return o;
}

fn sd_round_rect(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let r = min(i.params.x, min(i.half.x, i.half.y));
    let d = sd_round_rect(i.local, i.half, r);
    let cover = clamp(0.5 - d, 0.0, 1.0);
    let c0 = vec4<f32>(i.c0.rgb * i.c0.a, i.c0.a);
    let c1 = vec4<f32>(i.c1.rgb * i.c1.a, i.c1.a);
    let fill = mix(c0, c1, clamp(i.t, 0.0, 1.0));
    var out = fill * cover;
    let bw = i.params.y;
    if (bw > 0.0) {
        let inner = clamp(0.5 - (d + bw), 0.0, 1.0);
        let edge = cover - inner;
        // Рамка поверх заливки в премультиплицированном альфа:
        // на скруглениях (где 0 < inner < 1) полупрозрачная рамка не выбеливает край
        out = fill * (cover - edge * i.bc.a) + vec4<f32>(i.bc.rgb, 1.0) * (edge * i.bc.a);
    }
    // Вертикальная обрезка (прокручиваемые списки): params.z — верх, params.w — низ
    if (i.params.w > i.params.z) {
        out = out * (clamp(i.pos.y - i.params.z, 0.0, 1.0) * clamp(i.params.w - i.pos.y, 0.0, 1.0));
    }
    return out; // премультиплицированный альфа
}
"#;

/// Картинка в прямоугольнике, с прозрачностью: часть снимка окна (он непрозрачный,
/// а в четвёртом байте у BitBlt мусор) или слой параметров (params.y = 1: у него своя
/// прозрачность, цвета премультиплицированы)
const IMAGE_SHADER: &str = r#"
struct Globals { screen: vec4<f32> };
@group(0) @binding(0) var<uniform> g: Globals;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) params: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32,
      @location(0) rect: vec4<f32>,
      @location(1) uv: vec4<f32>,
      @location(2) params: vec4<f32>) -> VOut {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let p = rect.xy + corner * rect.zw - g.screen.zw;
    var o: VOut;
    o.pos = vec4<f32>(p.x / g.screen.x * 2.0 - 1.0, 1.0 - p.y / g.screen.y * 2.0, 0.0, 1.0);
    o.uv = mix(uv.xy, uv.zw, corner);
    o.params = params.xy;
    return o;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let c = textureSample(tex, smp, i.uv);
    let a = select(1.0, c.a, i.params.y > 0.5);
    return vec4<f32>(c.rgb, a) * i.params.x;
}
"#;

/// Пирамида размытия снимка: уменьшение вдвое и гауссово размытие по осям.
/// Раньше это считал процессор — на мониторе 5120×2160 около 130 мс, и всё это время
/// окно стояло. На GPU — доли миллисекунды.
const BLUR_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var smp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// Один треугольник на всю цель
@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VOut {
    let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var o: VOut;
    o.pos = vec4<f32>(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    o.uv = p;
    return o;
}

fn tap(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(src, smp, uv, 0.0).rgb;
}

// Уменьшение вдвое: выборка ровно в общем углу блока 2×2 — честное среднее
// четырёх пикселей (мелкие яркие детали не дают пятен и мерцания)
@fragment
fn fs_down(i: VOut) -> @location(0) vec4<f32> {
    return vec4<f32>(tap(i.uv), 1.0);
}

// Ядро 1 3 6 10 15 18 19 18 15 10 6 3 1 (/125) — ровно три прохода box-blur радиуса 2,
// как было на процессоре (σ ≈ 2.45 пикселя уровня). Соседние пары берём одной выборкой
// между ними: линейная фильтрация смешивает их в нужной пропорции — 7 выборок вместо 13.
fn gauss(uv: vec2<f32>, d: vec2<f32>) -> vec4<f32> {
    var c = tap(uv) * (19.0 / 125.0);
    c += (tap(uv + d * (48.0 / 33.0)) + tap(uv - d * (48.0 / 33.0))) * (33.0 / 125.0);
    c += (tap(uv + d * 3.375) + tap(uv - d * 3.375)) * (16.0 / 125.0);
    c += (tap(uv + d * 5.25) + tap(uv - d * 5.25)) * (4.0 / 125.0);
    return vec4<f32>(c, 1.0);
}

@fragment
fn fs_h(i: VOut) -> @location(0) vec4<f32> {
    return gauss(i.uv, vec2<f32>(1.0 / f32(textureDimensions(src).x), 0.0));
}

@fragment
fn fs_v(i: VOut) -> @location(0) vec4<f32> {
    return gauss(i.uv, vec2<f32>(0.0, 1.0 / f32(textureDimensions(src).y)));
}
"#;

/// Сколько уровней размытия (кроме чёткого снимка). Уровень k уменьшен в 2^k раз
/// и размыт гауссом — радиус на экране удваивается с каждым уровнем (σ ≈ 5, 10, 20, 40 px).
/// Между соседними уровнями можно плавно переходить — это выглядит как непрерывное
/// изменение радиуса, без просвечивающих чётких краёв.
const BLUR_LEVELS: usize = 4;
/// Формат снимка: BitBlt отдаёт пиксели в порядке BGRX
const SHOT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
/// Картинок за кадр: страница, два уровня размытия фона и слой параметров
const IMAGE_SLOTS: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ImageInst {
    rect: [f32; 4],
    /// Часть картинки: u0, v0, u1, v1
    uv: [f32; 4],
    params: [f32; 4],
}

/// Набор для одного кадра: прямоугольники под текстом, текст, прямоугольники над текстом
#[derive(Default)]
pub struct Layer<'a> {
    pub bg: &'a [Quad],
    pub texts: &'a [Text<'a>],
    pub fg: &'a [Quad],
}

/// Окно параметров поверх браузера
#[derive(Default)]
pub struct Overlay<'a> {
    /// 0 — чёткий снимок, 1 — полностью размытый
    pub blur: f32,
    /// Затемнение поверх снимка, на всё окно
    pub dim: Rgba,
    /// Панель. Рисуется непрозрачной в отдельную текстуру, а на экран кладётся целиком,
    /// с общей прозрачностью `alpha`, — как одна картинка. Если делать прозрачным каждый
    /// слой по отдельности, при появлении нижние слои (тень, колонка) просвечивают
    /// сквозь верхние тёмными полосами.
    pub layer: Layer<'a>,
    pub alpha: f32,
    /// Область панели с тенью: x, y, ширина, высота (физ. пиксели)
    pub bounds: [u32; 4],
}

/// Текстура слоя параметров (см. `Overlay::layer`)
struct LayerTex {
    view: wgpu::TextureView,
    /// Она же — для чтения, когда кладём слой на экран
    group: wgpu::BindGroup,
    size: (u32, u32),
}

/// Текстура области веб-страницы (формат `Bgra8Unorm`), рисуется под окнами меню поверх живого интерфейса.
struct PageBackdrop {
    tex: wgpu::Texture,
    group: wgpu::BindGroup,
    size: (u32, u32),
    generation: u64,
}

struct BlurLevel {
    down: wgpu::TextureView,
    down_group: wgpu::BindGroup,
    tmp: wgpu::TextureView,
    tmp_group: wgpu::BindGroup,
    out: wgpu::TextureView,
    out_group: wgpu::BindGroup,
}

/// Кэш композиции (живой интерфейс + снимок страницы) и её пирамиды размытия под текущий размер окна.
struct BlurCache {
    size: (u32, u32),
    scene_view: wgpu::TextureView,
    scene_group: wgpu::BindGroup,
    levels: Vec<BlurLevel>,
    last_key: Option<u64>,
}

// ───────────────────────────── Текст ─────────────────────────────

/// Встроенный векторный шрифт иконок для macOS (покрывает все 68 иконок интерфейса Violet).
#[cfg(not(target_os = "windows"))]
const VIOLET_ICONS_TTF: &[u8] = include_bytes!("../assets/violet-icons.ttf");

/// Шрифты грузим точечно (а не всю папку Fonts) — экономия памяти и времени старта.
pub fn make_font_system_with_locale(locale: &str) -> FontSystem {
    let mut db = glyphon::fontdb::Database::new();
    #[cfg(target_os = "windows")]
    {
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
        for f in ["segoeui.ttf", "seguisb.ttf", "SegoeIcons.ttf", "segmdl2.ttf"] {
            let _ = db.load_font_file(format!("{dir}{f}"));
        }
        db.set_sans_serif_family("Segoe UI");
    }
    #[cfg(target_os = "macos")]
    {
        // Системные UI-шрифты macOS (с полной поддержкой латиницы и кириллицы) + встроенный шрифт иконок
        for path in [
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/SFNSRounded.ttf",
            "/System/Library/Fonts/HelveticaNeue.ttc",
            "/System/Library/Fonts/Helvetica.ttc",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        ] {
            let _ = db.load_font_file(path);
        }
        db.load_font_data(VIOLET_ICONS_TTF.to_vec());
        if db.faces().any(|f| f.families.iter().any(|(n, _)| n == ".SF NS")) {
            db.set_sans_serif_family(".SF NS");
        } else if db.faces().any(|f| f.families.iter().any(|(n, _)| n == "Helvetica Neue")) {
            db.set_sans_serif_family("Helvetica Neue");
        } else {
            db.set_sans_serif_family("Helvetica");
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        db.load_system_fonts();
        db.load_font_data(VIOLET_ICONS_TTF.to_vec());
    }
    FontSystem::new_with_locale_and_db(locale.into(), db)
}

#[cfg(test)]
pub fn make_font_system() -> FontSystem {
    make_font_system_with_locale("ru-RU")
}

/// Имя семейства иконок: на Windows — Segoe Fluent Icons / Segoe MDL2 Assets, на macOS — Violet Icons.
fn icon_family(fs: &FontSystem) -> &'static str {
    #[cfg(target_os = "windows")]
    {
        if fs.db().faces().any(|f| f.families.iter().any(|(n, _)| n == "Segoe Fluent Icons")) {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = fs;
        "Violet Icons"
    }
}

static NEXT_LABEL_GEN: AtomicU64 = AtomicU64::new(1);

/// Однострочная надпись. Перешейпливается только при изменении текста или масштаба.
pub struct Label {
    pub buf: Buffer,
    text: String,
    size: f32,
    scale: f32,
    icon: bool,
    semibold: bool,
    cached_width: f32,
    version: u64,
}

impl Label {
    pub fn new(fs: &mut FontSystem, size: f32) -> Self {
        let mut buf = Buffer::new(fs, Metrics::new(size, size * 1.35));
        buf.set_wrap(Wrap::None);
        Self {
            buf,
            text: String::new(),
            size,
            scale: 0.0,
            icon: false,
            semibold: false,
            cached_width: 0.0,
            version: NEXT_LABEL_GEN.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Полужирная надпись (заголовки)
    pub fn bold(fs: &mut FontSystem, size: f32) -> Self {
        let mut l = Self::new(fs, size);
        l.semibold = true;
        l
    }

    pub fn icon(fs: &mut FontSystem, size: f32, glyph: &str, scale: f32) -> Self {
        let mut l = Self::new(fs, size);
        l.icon = true;
        l.set(fs, glyph, scale);
        l
    }

    pub fn set(&mut self, fs: &mut FontSystem, text: &str, scale: f32) {
        if self.text == text && self.scale == scale {
            return;
        }
        self.text.clear();
        self.text.push_str(text);
        self.scale = scale;
        let px = self.size * scale;
        self.buf.set_metrics_and_size(Metrics::new(px, (px * 1.35).ceil()), None, None);
        let fam = if self.icon { Family::Name(icon_family(fs)) } else { Family::SansSerif };
        let mut attrs = Attrs::new().family(fam);
        if self.semibold {
            attrs = attrs.weight(glyphon::Weight::SEMIBOLD);
        }
        self.buf.set_text(text, &attrs, Shaping::Advanced, None);
        self.buf.shape_until_scroll(fs, false);
        self.cached_width = self.buf.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
        self.version = NEXT_LABEL_GEN.fetch_add(1, Ordering::Relaxed);
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn generation(&self) -> u64 {
        self.version
    }

    /// Ширина текста, физ. пиксели
    pub fn width(&self) -> f32 {
        self.cached_width
    }

    /// Высота строки, физ. пиксели
    pub fn line_h(&self) -> f32 {
        self.buf.metrics().line_height
    }

    /// X-координата позиции курсора (байтовый индекс) в физ. пикселях
    pub fn caret_x(&self, idx: usize) -> f32 {
        let mut last = 0.0;
        for run in self.buf.layout_runs() {
            for g in run.glyphs {
                if g.start >= idx {
                    return g.x;
                }
                last = g.x + g.w;
            }
        }
        last
    }

    /// Байтовый индекс, ближайший к x (физ. пиксели от начала текста)
    pub fn index_at(&self, x: f32) -> usize {
        for run in self.buf.layout_runs() {
            for g in run.glyphs {
                if x < g.x + g.w * 0.5 {
                    return g.start;
                }
            }
        }
        self.text.len()
    }

    /// Байтовый индекс символа, на глиф которого попадает x (физ. пиксели от начала текста)
    pub fn char_index_at(&self, x: f32) -> usize {
        for run in self.buf.layout_runs() {
            for g in run.glyphs {
                if x < g.x + g.w {
                    return g.start;
                }
            }
        }
        self.text.len()
    }
}

/// Текст для кадра
pub struct Text<'a> {
    pub label: &'a Label,
    pub x: f32,
    pub y: f32,
    pub clip: [f32; 4], // left, top, right, bottom
    pub color: Rgba,
}

/// `origin` — левый верхний угол цели на экране (у слоя параметров — угол его области)
fn text_areas<'b>(texts: &'b [Text<'b>], origin: (f32, f32)) -> Vec<TextArea<'b>> {
    let (ox, oy) = origin;
    texts
        .iter()
        .map(|t| TextArea {
            buffer: &t.label.buf,
            left: (t.x - ox).round(),
            top: (t.y - oy).round(),
            scale: 1.0,
            bounds: TextBounds {
                left: (t.clip[0] - ox) as i32,
                top: (t.clip[1] - oy) as i32,
                right: (t.clip[2] - ox) as i32,
                bottom: (t.clip[3] - oy) as i32,
            },
            default_color: to_color(t.color),
            custom_glyphs: &[],
        })
        .collect()
}

fn to_color(c: Rgba) -> Color {
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    Color::rgba(u(c[0]), u(c[1]), u(c[2]), u(c[3]))
}

// ───────────────────────────── Рендерер ─────────────────────────────

/// Общие GPU-ресурсы процесса: устройство DX12/Metal, очередь и скомпилированные конвейеры.
/// Переиспользуются новыми окнами (включая мгновенный запуск инкогнито) без повторного
/// создания GPU-устройства и компиляции WGSL-шейдеров.
pub struct SharedGfx {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    bgl: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    image_bgl: wgpu::BindGroupLayout,
    image_pipeline: wgpu::RenderPipeline,
    blur_down: wgpu::RenderPipeline,
    blur_h: wgpu::RenderPipeline,
    blur_v: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    glyphon_cache: Cache,
}

pub struct Gfx {
    shared: Arc<SharedGfx>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    globals: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    /// То же для текстуры слоя параметров: её размер и место на экране
    globals_layer: wgpu::Buffer,
    globals_layer_bg: wgpu::BindGroup,
    instances: wgpu::Buffer,
    capacity: usize,
    swash: SwashCache,
    viewport: Viewport,
    viewport_size: (u32, u32),
    atlas: TextAtlas,
    text: TextRenderer,
    /// Текст поверх базового слоя (перетаскиваемая вкладка в полосе)
    text_float: TextRenderer,
    /// Текст слоя параметров (рисуется в его текстуру, у неё свой размер)
    text_over: TextRenderer,
    viewport_over: Viewport,
    viewport_over_size: (u32, u32),
    /// Кэш подписей подготовленного текста — на кадрах без изменений текста (наведение и т.п.)
    /// не пересобираем вершинный буфер glyphon и не трогаем атлас глифов
    base_text_sig: Option<u64>,
    float_text_sig: Option<u64>,
    over_text_sig: Option<u64>,
    base_has_text: bool,
    over_has_text: bool,
    trim_after_base_prepare: bool,
    globals_size: (u32, u32),
    globals_layer_val: [u32; 4],
    /// Текстура слоя параметров; есть, пока параметры на экране
    layer: Option<LayerTex>,
    image_inst: wgpu::Buffer,
    /// Снимок области страницы (обновляется в реальном времени при изменениях в меню)
    page_backdrop: Option<PageBackdrop>,
    /// Монотонный счётчик обновлений `page_backdrop`
    page_backdrop_gen: u64,
    /// Кэш композиции (живой интерфейс + страница) и уровней размытия
    blur_cache: Option<BlurCache>,
    window: Arc<Window>,
}

impl Gfx {
    fn pick_present_mode(caps: &wgpu::SurfaceCapabilities) -> wgpu::PresentMode {
        // На Windows предпочитаем Mailbox (flip-discard без тиринга под DWM и без блокировки
        // главного Win32/WebView2-потока на ожидании VSync); частоту кадров держит отдельный
        // VSync-поток (DwmFlush). Если драйвер не поддерживает Mailbox — откатываемся на Fifo.
        #[cfg(target_os = "windows")]
        {
            if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
                wgpu::PresentMode::Mailbox
            } else {
                wgpu::PresentMode::Fifo
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = caps;
            wgpu::PresentMode::Fifo
        }
    }

    pub fn new(window: Arc<Window>) -> Self {
        let size = window.inner_size();
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        #[cfg(target_os = "windows")]
        {
            desc.backends = wgpu::Backends::DX12;
        }
        #[cfg(target_os = "macos")]
        {
            desc.backends = wgpu::Backends::METAL;
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            desc.backends = wgpu::Backends::PRIMARY;
        }
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(window.clone()).expect("surface");

        #[cfg(target_os = "windows")]
        let power_preference = wgpu::PowerPreference::None;
        #[cfg(not(target_os = "windows"))]
        let power_preference = wgpu::PowerPreference::LowPower;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            // На Windows берём адаптер ОС по умолчанию (основной дисплей — тот же GPU, что и у DWM/WebView2):
            // на ноутбуках с Optimus это встроенная графика, а на ПК с монитором в дискретной карте
            // избегаем копирования кадра по PCIe между iGPU и dGPU при каждом наведении/анимации.
            power_preference,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .or_else(|_| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::None,
                compatible_surface: Some(&surface),
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            }))
        })
        .expect("GPU adapter");

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("violet"),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .expect("GPU device");

        let caps = surface.get_capabilities(&adapter);
        // Не-sRGB формат: смешивание цветов как в вебе (и как в остальном Windows)
        let format = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm]
            .into_iter()
            .find(|f| caps.formats.contains(f))
            .unwrap_or(caps.formats[0]);
        let present_mode = Self::pick_present_mode(&caps);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            // 2 кадра в очереди: CPU и GPU перекрываются без просадки до половины частоты экрана
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("quad"),
            source: wgpu::ShaderSource::Wgsl(QUAD_SHADER.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            bind_group_layouts: &[Some(&bgl)],
            ..Default::default()
        });
        const ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("quad"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Quad>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &ATTRS,
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            cache: None,
            multiview_mask: None,
        });

        // Конвейер картинок
        let image_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("image"),
            source: wgpu::ShaderSource::Wgsl(IMAGE_SHADER.into()),
        });
        let image_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let image_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            bind_group_layouts: &[Some(&bgl), Some(&image_bgl)],
            ..Default::default()
        });
        const IMAGE_ATTRS: [wgpu::VertexAttribute; 3] =
            wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4];
        let image_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("image"),
            layout: Some(&image_layout),
            vertex: wgpu::VertexState {
                module: &image_shader,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ImageInst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &IMAGE_ATTRS,
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &image_shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            cache: None,
            multiview_mask: None,
        });
        // Конвейеры пирамиды размытия: рисуют в текстуру снимка, без смешивания.
        // Края — повтор крайнего пикселя (ClampToEdge у сэмплера по умолчанию).
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blur"),
            source: wgpu::ShaderSource::Wgsl(BLUR_SHADER.into()),
        });
        let blur_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            bind_group_layouts: &[Some(&image_bgl)],
            ..Default::default()
        });
        let blur_pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("blur"),
                layout: Some(&blur_layout),
                vertex: wgpu::VertexState {
                    module: &blur_shader,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &blur_shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                cache: None,
                multiview_mask: None,
            })
        };
        let blur_down = blur_pipeline("fs_down");
        let blur_h = blur_pipeline("fs_h");
        let blur_v = blur_pipeline("fs_v");

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let glyphon_cache = Cache::new(&device);
        let shared = Arc::new(SharedGfx {
            instance,
            adapter,
            device,
            queue,
            format,
            bgl,
            pipeline,
            image_bgl,
            image_pipeline,
            blur_down,
            blur_h,
            blur_v,
            sampler,
            glyphon_cache,
        });
        Self::with_surface(shared, surface, config, window)
    }

    /// Создаёт лёгкий рендерер для дополнительного окна поверх уже инициализированного `SharedGfx`
    /// (только swapchain и лёгкие буферы — без пересоздания GPU-устройства и компиляции шейдеров).
    pub fn from_shared(shared: Arc<SharedGfx>, window: Arc<Window>) -> Self {
        let size = window.inner_size();
        let surface = shared.instance.create_surface(window.clone()).expect("surface");
        let caps = surface.get_capabilities(&shared.adapter);
        let format = if caps.formats.contains(&shared.format) {
            shared.format
        } else {
            caps.formats[0]
        };
        let present_mode = Self::pick_present_mode(&caps);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&shared.device, &config);
        Self::with_surface(shared, surface, config, window)
    }

    pub fn shared(&self) -> Arc<SharedGfx> {
        Arc::clone(&self.shared)
    }

    fn with_surface(
        shared: Arc<SharedGfx>,
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        window: Arc<Window>,
    ) -> Self {
        let device = &shared.device;
        let queue = &shared.queue;
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &shared.bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });
        let globals_layer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals layer"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_layer_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &shared.bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals_layer.as_entire_binding() }],
        });
        let image_inst = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("images"),
            size: IMAGE_SLOTS as u64 * std::mem::size_of::<ImageInst>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let capacity = 256;
        let instances = Self::make_instances(device, capacity);

        let viewport = Viewport::new(device, &shared.glyphon_cache);
        let mut atlas =
            TextAtlas::with_color_mode(device, queue, &shared.glyphon_cache, config.format, ColorMode::Web);
        let text = TextRenderer::new(&mut atlas, device, wgpu::MultisampleState::default(), None);
        let text_float = TextRenderer::new(&mut atlas, device, wgpu::MultisampleState::default(), None);
        let text_over = TextRenderer::new(&mut atlas, device, wgpu::MultisampleState::default(), None);
        let viewport_over = Viewport::new(device, &shared.glyphon_cache);

        Self {
            shared,
            surface,
            config,
            globals,
            globals_bg,
            globals_layer,
            globals_layer_bg,
            instances,
            capacity,
            swash: SwashCache::new(),
            viewport,
            viewport_size: (0, 0),
            atlas,
            text,
            text_float,
            text_over,
            viewport_over,
            viewport_over_size: (0, 0),
            base_text_sig: None,
            float_text_sig: None,
            over_text_sig: None,
            base_has_text: false,
            over_has_text: false,
            trim_after_base_prepare: false,
            globals_size: (0, 0),
            globals_layer_val: [0; 4],
            layer: None,
            image_inst,
            page_backdrop: None,
            page_backdrop_gen: 0,
            blur_cache: None,
            window,
        }
    }

    fn make_instances(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("quads"),
            size: (capacity * std::mem::size_of::<Quad>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// true, если `present()` не блокирует UI-поток на VSync (`PresentMode::Mailbox`)
    /// и анимации нужно синхронизировать внешним VSync-таймером.
    #[cfg(target_os = "windows")]
    pub fn needs_vsync_pacing(&self) -> bool {
        self.config.present_mode != wgpu::PresentMode::Fifo
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.shared.device, &self.config);
    }

    /// Текстура для картинки (снимок или уровень размытия) — для чтения в шейдере
    fn image_group(&self, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.shared.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.shared.image_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.shared.sampler) },
            ],
        })
    }

    fn shot_texture(&self, w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
        self.shared.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("backdrop"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | usage,
            view_formats: &[],
        })
    }

    /// Один проход пирамиды: `src` через `pipeline` → `dst`
    fn blur_pass(
        &self,
        enc: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        src_group: &wgpu::BindGroup,
        dst: &wgpu::TextureView,
    ) {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, src_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn upload_page_backdrop(&mut self, w: u32, h: u32, bytes_per_row: u32, data: &[u8]) {
        self.page_backdrop_gen = self.page_backdrop_gen.wrapping_add(1).max(1);
        let generation = self.page_backdrop_gen;
        let reuse = self.page_backdrop.as_ref().is_some_and(|p| p.size == (w, h));
        if !reuse {
            let tex = self.shot_texture(w, h, SHOT_FORMAT, wgpu::TextureUsages::COPY_DST);
            let view = tex.create_view(&Default::default());
            let group = self.image_group(&view);
            self.page_backdrop = Some(PageBackdrop { tex, group, size: (w, h), generation });
        }
        if let Some(pb) = &mut self.page_backdrop {
            pb.generation = generation;
            self.shared.queue.write_texture(
                pb.tex.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: None },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
        }
        if let Some(cache) = &mut self.blur_cache {
            cache.last_key = None;
        }
    }

    /// Начальный снимок области страницы из общего снимка окна (без копирования на CPU).
    pub fn set_page_backdrop_from_shot(&mut self, shot: &crate::capture::Shot, rect: [u32; 4]) {
        if shot.w == 0 || shot.h == 0 {
            return;
        }
        let rx = rect[0].min(shot.w - 1);
        let ry = rect[1].min(shot.h - 1);
        let rw = rect[2].min(shot.w - rx).max(1);
        let rh = rect[3].min(shot.h - ry).max(1);
        let start = (ry as usize * shot.w as usize + rx as usize) * 4;
        self.upload_page_backdrop(rw, rh, shot.w * 4, &shot.px()[start..]);
    }

    /// Живое обновление текстуры страницы из декодированного `CapturePreview` (BGRA8).
    pub fn set_page_backdrop_bgra(&mut self, w: u32, h: u32, bgra: &[u8]) {
        let Some(expected) = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)) else {
            return;
        };
        if w == 0 || h == 0 || bgra.len() < expected {
            return;
        }
        self.upload_page_backdrop(w, h, w * 4, &bgra[..expected]);
    }

    fn ensure_blur_cache(&mut self, w: u32, h: u32) {
        if self.blur_cache.as_ref().is_some_and(|c| c.size == (w, h)) {
            return;
        }
        let format = self.config.format;
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let scene_view = self.shot_texture(w, h, format, usage).create_view(&Default::default());
        let scene_group = self.image_group(&scene_view);
        let mut levels = Vec::with_capacity(BLUR_LEVELS);
        let (mut lw, mut lh) = (w, h);
        for _ in 0..BLUR_LEVELS {
            lw = lw.div_ceil(2);
            lh = lh.div_ceil(2);
            let down = self.shot_texture(lw, lh, format, usage).create_view(&Default::default());
            let down_group = self.image_group(&down);
            let tmp = self.shot_texture(lw, lh, format, usage).create_view(&Default::default());
            let tmp_group = self.image_group(&tmp);
            let out = self.shot_texture(lw, lh, format, usage).create_view(&Default::default());
            let out_group = self.image_group(&out);
            levels.push(BlurLevel { down, down_group, tmp, tmp_group, out, out_group });
        }
        self.blur_cache = Some(BlurCache { size: (w, h), scene_view, scene_group, levels, last_key: None });
    }

    pub fn has_backdrop(&self) -> bool {
        self.page_backdrop.is_some()
    }

    /// Освобождаем видеопамять снимка, пирамиды размытия и слоя, когда параметры закрыты
    pub fn clear_backdrop(&mut self) {
        self.page_backdrop = None;
        self.blur_cache = None;
        self.layer = None;
        self.viewport_over_size = (0, 0);
        self.globals_layer_val = [0; 4];
        self.over_text_sig = None;
        self.over_has_text = false;
        self.base_text_sig = None;
        self.float_text_sig = None;
        self.atlas.trim();
        self.trim_after_base_prepare = true;
    }

    /// Текстура слоя параметров не меньше `w`×`h`. Меньшую область рисуем в её угол,
    /// так что новая нужна, только если окно выросло.
    fn ensure_layer(&mut self, w: u32, h: u32) {
        if self.layer.as_ref().is_some_and(|l| l.size.0 >= w && l.size.1 >= h) {
            return;
        }
        // Округляем высоту вверх шагом 256 px (в пределах окна), чтобы при плавном
        // растяжении панели по вертикали не пересоздавать GPU-текстуру на каждом кадре.
        let alloc_h = h.next_multiple_of(256).min(self.config.height.max(h));
        let (w, h) = self.layer.as_ref().map_or((w, alloc_h), |l| (l.size.0.max(w), l.size.1.max(alloc_h)));
        let tex = self.shared.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("settings layer"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let group = self.image_group(&view);
        self.layer = Some(LayerTex { view, group, size: (w, h) });
    }

    /// Коротко ждёт завершения отправленного кадра на GPU (без ожидания VSync/DwmFlush),
    /// чтобы при мгновенном снятии DWM-плаща на экране уже лежал готовый тёмный кадр.
    pub fn wait_gpu_frame(&self) {
        let _ = self.shared.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_millis(20)),
        });
    }

    /// Ждёт, пока последний отправленный кадр окажется на экране: GPU его дорисовал,
    /// и композитор Windows (DWM) его уже показал. Нужен, чтобы прятать страницу
    /// не раньше, чем под ней появилась замена.
    pub fn wait_shown(&self) {
        let _ = self.shared.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_millis(250)),
        });
        #[cfg(target_os = "windows")]
        unsafe {
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        }
    }

    /// Рисует кадр. Возвращает false, если кадр пропущен (окно свёрнуто и т.п.).
    /// При открытом окне меню живой интерфейс браузера (`base`) и снимок страницы
    /// (`page_backdrop`) рисуются в реальном времени — напрямую при нулевом размытии
    /// или через кэшированную пирамиду размытия GPU, перестраиваемую при любом изменении.
    /// `patch` — рисовать снимок страницы поверх интерфейса после закрытия меню, пока
    /// WebView2 не покажется снова.
    pub fn render(
        &mut self,
        fonts: &mut FontSystem,
        clear: Rgba,
        base: Layer,
        floating: Layer,
        overlay: Option<Overlay>,
        page_rect: [f32; 4],
        patch: bool,
    ) -> bool {
        let (w, h) = (self.config.width, self.config.height);
        let has_overlay = overlay.is_some();
        let o = overlay.unwrap_or_default();
        let use_blur = has_overlay && o.blur > 0.0001;

        let mut blur_sample = None;
        let mut rebuild_blur = false;
        let mut blur_key = 0u64;
        if use_blur {
            self.ensure_blur_cache(w, h);
            let page_gen = self.page_backdrop.as_ref().map_or(0, |p| p.generation);
            let page_r = self.page_backdrop.as_ref().map(|_| page_rect);
            blur_key = scene_signature(w, h, clear, &base, &floating, page_r, page_gen);
            rebuild_blur = self.blur_cache.as_ref().is_none_or(|c| c.last_key != Some(blur_key));
            let pos = o.blur.clamp(0.0, 1.0) * BLUR_LEVELS as f32;
            let lo = (pos.floor() as usize).min(BLUR_LEVELS);
            let frac = if lo < BLUR_LEVELS { pos - lo as f32 } else { 0.0 };
            blur_sample = Some((lo, frac));
        }

        let render_base = !use_blur || rebuild_blur;
        let show_patch = !has_overlay
            && patch
            && self.page_backdrop.as_ref().is_some_and(|p| {
                (p.size.0 as f32 - page_rect[2]).abs() <= 1.5 && (p.size.1 as f32 - page_rect[3]).abs() <= 1.5
            });
        let draw_page = self.page_backdrop.is_some() && ((use_blur && rebuild_blur) || (!use_blur && (has_overlay || show_patch)));
        let base_gpu = if render_base { base } else { Layer::default() };
        let float_gpu = if render_base { floating } else { Layer::default() };

        // Слой параметров: его область в пределах окна
        let [bx, by, bw, bh] = o.bounds;
        let (lx, ly) = (bx.min(w), by.min(h));
        let (lw, lh) = (bw.min(w - lx), bh.min(h - ly));
        let empty = o.layer.bg.is_empty() && o.layer.texts.is_empty() && o.layer.fg.is_empty();
        let layered = o.alpha > 0.0 && lw > 0 && lh > 0 && !empty;
        let over = if layered { o.layer } else { Layer::default() };
        if layered {
            self.ensure_layer(lw, lh);
        }
        let layer_size = self.layer.as_ref().map_or((1, 1), |l| l.size);
        let dim_quad = [Quad::new([0.0, 0.0, w as f32, h as f32], o.dim, 0.0)];
        let dim: &[Quad] = if o.dim[3] > 0.0 { &dim_quad } else { &[] };

        // Квадраты: все слои в одном буфере
        let parts = [base_gpu.bg, base_gpu.fg, float_gpu.bg, float_gpu.fg, over.bg, over.fg, dim];
        let total: usize = parts.iter().map(|p| p.len()).sum();
        if total > self.capacity {
            self.capacity = total.next_power_of_two();
            self.instances = Self::make_instances(&self.shared.device, self.capacity);
        }
        let mut ranges = [0..0u32, 0..0, 0..0, 0..0, 0..0, 0..0, 0..0];
        let mut at = 0usize;
        for (i, p) in parts.iter().enumerate() {
            if !p.is_empty() {
                let off = (at * std::mem::size_of::<Quad>()) as u64;
                self.shared.queue.write_buffer(&self.instances, off, bytemuck::cast_slice(p));
            }
            ranges[i] = at as u32..(at + p.len()) as u32;
            at += p.len();
        }
        if self.globals_size != (w, h) {
            self.shared.queue.write_buffer(&self.globals, 0, bytemuck::cast_slice(&[w as f32, h as f32, 0.0, 0.0]));
            self.globals_size = (w, h);
        }
        if layered {
            let key = [layer_size.0, layer_size.1, lx, ly];
            if self.globals_layer_val != key {
                let g = [layer_size.0 as f32, layer_size.1 as f32, lx as f32, ly as f32];
                self.shared.queue.write_buffer(&self.globals_layer, 0, bytemuck::cast_slice(&g));
                self.globals_layer_val = key;
            }
        }

        // Картинки: снимок страницы, два соседних уровня размытия (если blur > 0) и слой параметров
        let mut images: Vec<ImageInst> = Vec::with_capacity(IMAGE_SLOTS);
        let page_slot = draw_page.then(|| {
            let idx = images.len() as u32;
            images.push(ImageInst { rect: page_rect, uv: [0.0, 0.0, 1.0, 1.0], params: [1.0, 0.0, 0.0, 0.0] });
            idx
        });
        let blur_slots = blur_sample.map(|(_, frac)| {
            let full = [0.0, 0.0, w as f32, h as f32];
            let all = [0.0, 0.0, 1.0, 1.0];
            let lo_i = images.len() as u32;
            images.push(ImageInst { rect: full, uv: all, params: [1.0, 0.0, 0.0, 0.0] });
            let hi_i = (frac > 0.001).then(|| {
                let i = images.len() as u32;
                images.push(ImageInst { rect: full, uv: all, params: [frac, 0.0, 0.0, 0.0] });
                i
            });
            (lo_i, hi_i)
        });
        // Слой ложится пиксель в пиксель: выборки точно в центрах его текселей
        let layer_image = layered.then(|| {
            let (tw, th) = (layer_size.0 as f32, layer_size.1 as f32);
            images.push(ImageInst {
                rect: [lx as f32, ly as f32, lw as f32, lh as f32],
                uv: [0.0, 0.0, lw as f32 / tw, lh as f32 / th],
                params: [o.alpha.min(1.0), 1.0, 0.0, 0.0],
            });
            images.len() as u32 - 1
        });
        if !images.is_empty() {
            self.shared.queue.write_buffer(&self.image_inst, 0, bytemuck::cast_slice(&images));
        }

        // Текст: пересобираем вершинные буферы glyphon только для изменившихся слоёв.
        // При наведении на адресную строку / кнопки / вкладки без смены текста CPU и атлас не трогаем.
        if render_base {
            if self.viewport_size != (w, h) {
                self.viewport.update(&self.shared.queue, Resolution { width: w, height: h });
                self.viewport_size = (w, h);
                self.base_text_sig = None;
                self.float_text_sig = None;
            }
            self.base_has_text = !base_gpu.texts.is_empty();
        }
        if layered {
            if self.viewport_over_size != layer_size {
                self.viewport_over.update(&self.shared.queue, Resolution { width: layer_size.0, height: layer_size.1 });
                self.viewport_over_size = layer_size;
                self.over_text_sig = None;
            }
            self.over_has_text = !over.texts.is_empty();
        } else {
            self.over_has_text = false;
        }

        let base_sig = (render_base && self.base_has_text)
            .then(|| text_layer_signature((w, h), (0.0, 0.0), base_gpu.texts));
        let float_sig = (render_base && !float_gpu.texts.is_empty())
            .then(|| text_layer_signature((w, h), (0.0, 0.0), float_gpu.texts));
        let over_sig = (layered && self.over_has_text)
            .then(|| text_layer_signature(layer_size, (lx as f32, ly as f32), over.texts));

        let mut ok = true;
        if let Some(sig) = base_sig
            && self.base_text_sig != Some(sig)
        {
            if self
                .text
                .prepare(
                    &self.shared.device,
                    &self.shared.queue,
                    fonts,
                    &mut self.atlas,
                    &self.viewport,
                    text_areas(base_gpu.texts, (0.0, 0.0)),
                    &mut self.swash,
                )
                .is_ok()
            {
                self.base_text_sig = Some(sig);
            } else {
                ok = false;
            }
        }
        if let Some(sig) = float_sig
            && self.float_text_sig != Some(sig)
        {
            if self
                .text_float
                .prepare(
                    &self.shared.device,
                    &self.shared.queue,
                    fonts,
                    &mut self.atlas,
                    &self.viewport,
                    text_areas(float_gpu.texts, (0.0, 0.0)),
                    &mut self.swash,
                )
                .is_ok()
            {
                self.float_text_sig = Some(sig);
            } else {
                ok = false;
            }
        }
        if let Some(sig) = over_sig
            && self.over_text_sig != Some(sig)
        {
            if self
                .text_over
                .prepare(
                    &self.shared.device,
                    &self.shared.queue,
                    fonts,
                    &mut self.atlas,
                    &self.viewport_over,
                    text_areas(over.texts, (lx as f32, ly as f32)),
                    &mut self.swash,
                )
                .is_ok()
            {
                self.over_text_sig = Some(sig);
            } else {
                ok = false;
            }
        }
        if !ok {
            // Атлас переполнен: сбрасываем пометки неиспользуемых глифов и переподготавливаем
            // актуальные слои прямо в этом кадре (до двух проходов trim, чтобы вытеснить старые глифы).
            for _ in 0..2 {
                self.atlas.trim();
                self.base_text_sig = None;
                self.float_text_sig = None;
                self.over_text_sig = None;
                let mut retry_ok = true;
                if let Some(sig) = base_sig {
                    if self
                        .text
                        .prepare(
                            &self.shared.device,
                            &self.shared.queue,
                            fonts,
                            &mut self.atlas,
                            &self.viewport,
                            text_areas(base_gpu.texts, (0.0, 0.0)),
                            &mut self.swash,
                        )
                        .is_ok()
                    {
                        self.base_text_sig = Some(sig);
                    } else {
                        retry_ok = false;
                    }
                }
                if let Some(sig) = float_sig {
                    if self
                        .text_float
                        .prepare(
                            &self.shared.device,
                            &self.shared.queue,
                            fonts,
                            &mut self.atlas,
                            &self.viewport,
                            text_areas(float_gpu.texts, (0.0, 0.0)),
                            &mut self.swash,
                        )
                        .is_ok()
                    {
                        self.float_text_sig = Some(sig);
                    } else {
                        retry_ok = false;
                    }
                }
                if let Some(sig) = over_sig {
                    if self
                        .text_over
                        .prepare(
                            &self.shared.device,
                            &self.shared.queue,
                            fonts,
                            &mut self.atlas,
                            &self.viewport_over,
                            text_areas(over.texts, (lx as f32, ly as f32)),
                            &mut self.swash,
                        )
                        .is_ok()
                    {
                        self.over_text_sig = Some(sig);
                    } else {
                        retry_ok = false;
                    }
                }
                if retry_ok {
                    break;
                }
            }
        }

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                drop(f);
                self.surface.configure(&self.shared.device, &self.config);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.shared.device, &self.config);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.surface = self.shared.instance.create_surface(self.window.clone()).expect("surface");
                self.surface.configure(&self.shared.device, &self.config);
                return false;
            }
            _ => return false,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self.shared.device.create_command_encoder(&Default::default());
        let clear_color = wgpu::Color {
            r: clear[0] as f64,
            g: clear[1] as f64,
            b: clear[2] as f64,
            a: 1.0,
        };
        let quads = |pass: &mut wgpu::RenderPass, globals: &wgpu::BindGroup, r: &std::ops::Range<u32>| {
            if !r.is_empty() {
                pass.set_pipeline(&self.shared.pipeline);
                pass.set_bind_group(0, globals, &[]);
                pass.set_vertex_buffer(0, self.instances.slice(..));
                pass.draw(0..4, r.clone());
            }
        };
        let image = |pass: &mut wgpu::RenderPass, group: &wgpu::BindGroup, i: u32| {
            pass.set_pipeline(&self.shared.image_pipeline);
            pass.set_bind_group(0, &self.globals_bg, &[]);
            pass.set_bind_group(1, group, &[]);
            pass.set_vertex_buffer(0, self.image_inst.slice(..));
            pass.draw(0..4, i..i + 1);
        };

        // Если нужно размытие и интерфейс/страница изменились — пересобираем сцену и пирамиду на GPU
        if use_blur && rebuild_blur {
            if let Some(cache) = &self.blur_cache {
                {
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &cache.scene_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear_color), store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    quads(&mut pass, &self.globals_bg, &ranges[0]);
                    if self.base_has_text {
                        let _ = self.text.render(&self.atlas, &self.viewport, &mut pass);
                    }
                    quads(&mut pass, &self.globals_bg, &ranges[1]);
                    quads(&mut pass, &self.globals_bg, &ranges[2]);
                    if !float_gpu.texts.is_empty() {
                        let _ = self.text_float.render(&self.atlas, &self.viewport, &mut pass);
                    }
                    quads(&mut pass, &self.globals_bg, &ranges[3]);
                    if let (Some(slot), Some(pb)) = (page_slot, &self.page_backdrop) {
                        image(&mut pass, &pb.group, slot);
                    }
                }
                let mut src_group = &cache.scene_group;
                for lvl in &cache.levels {
                    self.blur_pass(&mut enc, &self.shared.blur_down, src_group, &lvl.down);
                    self.blur_pass(&mut enc, &self.shared.blur_h, &lvl.down_group, &lvl.tmp);
                    self.blur_pass(&mut enc, &self.shared.blur_v, &lvl.tmp_group, &lvl.out);
                    src_group = &lvl.down_group;
                }
            }
            if let Some(cache) = &mut self.blur_cache {
                cache.last_key = Some(blur_key);
            }
        }

        // Слой параметров — непрозрачным в свою текстуру (прозрачна только область вокруг панели)
        if let (true, Some(layer)) = (layered, &self.layer) {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &layer.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            quads(&mut pass, &self.globals_layer_bg, &ranges[4]);
            if self.over_has_text {
                let _ = self.text_over.render(&self.atlas, &self.viewport_over, &mut pass);
            }
            quads(&mut pass, &self.globals_layer_bg, &ranges[5]);
        }
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear_color), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let (Some((lo, _)), Some((lo_i, hi_i)), Some(cache)) = (blur_sample, blur_slots, &self.blur_cache) {
                let level_group = |idx: usize| {
                    if idx == 0 { &cache.scene_group } else { &cache.levels[idx - 1].out_group }
                };
                // Размытый фон: нижний уровень, поверх — следующий с частичной прозрачностью
                image(&mut pass, level_group(lo), lo_i);
                if let Some(hi_i) = hi_i {
                    image(&mut pass, level_group(lo + 1), hi_i);
                }
            } else {
                // Живой интерфейс браузера (и снимок страницы под меню при blur == 0 или как заплатка)
                quads(&mut pass, &self.globals_bg, &ranges[0]);
                if self.base_has_text {
                    let _ = self.text.render(&self.atlas, &self.viewport, &mut pass);
                }
                quads(&mut pass, &self.globals_bg, &ranges[1]);
                quads(&mut pass, &self.globals_bg, &ranges[2]);
                if !float_gpu.texts.is_empty() {
                    let _ = self.text_float.render(&self.atlas, &self.viewport, &mut pass);
                }
                quads(&mut pass, &self.globals_bg, &ranges[3]);
                if let (Some(slot), Some(pb)) = (page_slot, &self.page_backdrop) {
                    image(&mut pass, &pb.group, slot);
                }
            }
            // Затемнение и панель параметров
            quads(&mut pass, &self.globals_bg, &ranges[6]);
            if let (Some(i), Some(layer)) = (layer_image, &self.layer) {
                image(&mut pass, &layer.group, i);
            }
        }
        self.shared.queue.submit(Some(enc.finish()));
        self.window.pre_present_notify();
        self.shared.queue.present(frame);
        if self.trim_after_base_prepare && render_base && !has_overlay {
            // После закрытия модального меню однократно чистим атлас от его глифов,
            // сохраняя глифы основного интерфейса (только что отмеченные как используемые).
            self.atlas.trim();
            self.trim_after_base_prepare = false;
        }
        true
    }
}

/// Быстрая подпись текстового слоя для кэширования `TextRenderer::prepare`.
fn text_layer_signature(res: (u32, u32), origin: (f32, f32), texts: &[Text]) -> u64 {
    let mut acc: u64 = 0xcbf29ce484222325;
    let mix = |acc: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *acc ^= b as u64;
            *acc = acc.wrapping_mul(0x100000001b3);
        }
    };
    let (ox, oy) = origin;
    mix(&mut acc, &res.0.to_le_bytes());
    mix(&mut acc, &res.1.to_le_bytes());
    mix(&mut acc, &(texts.len() as u64).to_le_bytes());
    for t in texts {
        let left = (t.x - ox).round();
        let top = (t.y - oy).round();
        let b_l = (t.clip[0] - ox) as i32;
        let b_t = (t.clip[1] - oy) as i32;
        let b_r = (t.clip[2] - ox) as i32;
        let b_b = (t.clip[3] - oy) as i32;
        let c = to_color(t.color);
        mix(&mut acc, &t.label.generation().to_le_bytes());
        mix(&mut acc, &left.to_bits().to_le_bytes());
        mix(&mut acc, &top.to_bits().to_le_bytes());
        mix(&mut acc, &b_l.to_le_bytes());
        mix(&mut acc, &b_t.to_le_bytes());
        mix(&mut acc, &b_r.to_le_bytes());
        mix(&mut acc, &b_b.to_le_bytes());
        mix(&mut acc, &[c.r(), c.g(), c.b(), c.a()]);
    }
    acc
}

/// Быстрая подпись кадра фона (интерфейс + поколение снимка страницы) для кэширования пирамиды размытия.
fn scene_signature(
    w: u32,
    h: u32,
    clear: Rgba,
    base: &Layer,
    floating: &Layer,
    page_rect: Option<[f32; 4]>,
    page_gen: u64,
) -> u64 {
    let mut acc: u64 = 0xcbf29ce484222325;
    let mix = |acc: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *acc ^= b as u64;
            *acc = acc.wrapping_mul(0x100000001b3);
        }
    };
    let mix_layer = |acc: &mut u64, layer: &Layer| {
        mix(acc, &(layer.bg.len() as u64).to_le_bytes());
        mix(acc, bytemuck::cast_slice(layer.bg));
        mix(acc, &(layer.fg.len() as u64).to_le_bytes());
        mix(acc, bytemuck::cast_slice(layer.fg));
        mix(acc, &(layer.texts.len() as u64).to_le_bytes());
        for t in layer.texts {
            mix(acc, &t.x.to_bits().to_le_bytes());
            mix(acc, &t.y.to_bits().to_le_bytes());
            mix(acc, bytemuck::cast_slice(&t.clip));
            mix(acc, bytemuck::cast_slice(&t.color));
            mix(acc, &t.label.generation().to_le_bytes());
        }
    };
    mix(&mut acc, &w.to_le_bytes());
    mix(&mut acc, &h.to_le_bytes());
    mix(&mut acc, bytemuck::cast_slice(&clear));
    mix(&mut acc, &page_gen.to_le_bytes());
    if let Some(r) = page_rect {
        mix(&mut acc, bytemuck::cast_slice(&r));
    }
    mix_layer(&mut acc, base);
    mix_layer(&mut acc, floating);
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_signature_detects_chrome_and_page_changes() {
        let mut fs = make_font_system();
        let mut l1 = Label::new(&mut fs, 12.5);
        l1.set(&mut fs, "Главная", 1.0);
        let mut l2 = Label::new(&mut fs, 12.5);
        l2.set(&mut fs, "Home", 1.0);

        let q1 = [Quad::new([0.0, 0.0, 100.0, 30.0], [0.5, 0.4, 0.8, 1.0], 4.0)];
        let q2 = [Quad::new([0.0, 0.0, 100.0, 30.0], [0.2, 0.8, 0.4, 1.0], 4.0)];
        let t1 = [Text { label: &l1, x: 10.0, y: 10.0, clip: [0.0, 0.0, 100.0, 30.0], color: [1.0; 4] }];
        let t2 = [Text { label: &l2, x: 10.0, y: 10.0, clip: [0.0, 0.0, 100.0, 30.0], color: [1.0; 4] }];

        let base1 = Layer { bg: &q1, texts: &t1, fg: &[] };
        let base_color = Layer { bg: &q2, texts: &t1, fg: &[] };
        let base_lang = Layer { bg: &q1, texts: &t2, fg: &[] };
        let empty = Layer::default();
        let pr = Some([5.0, 82.0, 1270.0, 713.0]);

        let s0 = scene_signature(1280, 800, [0.1; 4], &base1, &empty, pr, 1);
        assert_eq!(s0, scene_signature(1280, 800, [0.1; 4], &base1, &empty, pr, 1));
        assert_ne!(s0, scene_signature(1280, 800, [0.1; 4], &base_color, &empty, pr, 1));
        assert_ne!(s0, scene_signature(1280, 800, [0.1; 4], &base_lang, &empty, pr, 1));
        assert_ne!(s0, scene_signature(1280, 800, [0.1; 4], &base1, &base1, pr, 1));
        assert_ne!(s0, scene_signature(1280, 800, [0.1; 4], &base1, &empty, pr, 2));
        assert_ne!(s0, scene_signature(1280, 800, [0.1; 4], &base1, &empty, Some([0.0, 82.0, 1280.0, 718.0]), 1));
    }

    #[test]
    fn text_layer_signature_caches_unchanged_text_and_detects_mutations() {
        let mut fs = make_font_system();
        let mut lab = Label::new(&mut fs, 13.5);
        lab.set(&mut fs, "example.com/path", 1.0);
        let gen0 = lab.generation();
        assert!(lab.width() > 0.0);
        // Повторный вызов с тем же текстом и масштабом не меняет поколение
        lab.set(&mut fs, "example.com/path", 1.0);
        assert_eq!(lab.generation(), gen0);

        let t0 = [Text { label: &lab, x: 20.0, y: 50.0, clip: [10.0, 40.0, 400.0, 80.0], color: [0.9, 0.9, 1.0, 1.0] }];
        let sig0 = text_layer_signature((1280, 800), (0.0, 0.0), &t0);
        assert_eq!(sig0, text_layer_signature((1280, 800), (0.0, 0.0), &t0));
        assert_ne!(sig0, text_layer_signature((1920, 1080), (0.0, 0.0), &t0));
        assert_ne!(sig0, text_layer_signature((1280, 800), (5.0, 0.0), &t0));

        let t_moved = [Text { label: &lab, x: 21.0, y: 50.0, clip: [10.0, 40.0, 400.0, 80.0], color: [0.9, 0.9, 1.0, 1.0] }];
        assert_ne!(sig0, text_layer_signature((1280, 800), (0.0, 0.0), &t_moved));

        let t_color = [Text { label: &lab, x: 20.0, y: 50.0, clip: [10.0, 40.0, 400.0, 80.0], color: [0.5, 0.5, 0.5, 1.0] }];
        assert_ne!(sig0, text_layer_signature((1280, 800), (0.0, 0.0), &t_color));

        lab.set(&mut fs, "example.com/other", 1.0);
        assert_ne!(lab.generation(), gen0);
        let t_updated = [Text { label: &lab, x: 20.0, y: 50.0, clip: [10.0, 40.0, 400.0, 80.0], color: [0.9, 0.9, 1.0, 1.0] }];
        assert_ne!(sig0, text_layer_signature((1280, 800), (0.0, 0.0), &t_updated));
    }

    #[test]
    fn embedded_macos_icon_font_is_valid_and_covers_core_glyphs() {
        let ttf = include_bytes!("../assets/violet-icons.ttf");
        let mut db = glyphon::fontdb::Database::new();
        db.load_font_data(ttf.to_vec());
        let has_family = db.faces().any(|f| f.families.iter().any(|(n, _)| n == "Violet Icons"));
        assert!(has_family, "Violet Icons font family missing from violet-icons.ttf");
        let mut fs = FontSystem::new_with_locale_and_db("ru-RU".into(), db);
        for glyph in ["\u{E727}", "\u{E72B}", "\u{E72A}", "\u{E72C}", "\u{E710}", "\u{E713}", "\u{E72E}", "\u{E81C}", "\u{E896}", "\u{E8D7}", "\u{EA18}", "\u{EA86}", "\u{F012}"] {
            let mut buf = Buffer::new(&mut fs, Metrics::new(16.0, 20.0));
            buf.set_text(glyph, &Attrs::new().family(Family::Name("Violet Icons")), Shaping::Basic, None);
            buf.shape_until_scroll(&mut fs, false);
            let run = buf.layout_runs().next().expect("shaped glyph run");
            assert!(!run.glyphs.is_empty(), "empty glyph run for {glyph:?}");
            assert_ne!(run.glyphs[0].glyph_id, 0, "missing .notdef glyph for {glyph:?}");
        }
    }
}
