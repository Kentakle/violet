//! GPU-отрисовка интерфейса: скруглённые прямоугольники (SDF-шейдер, сглаживание)
//! и текст (glyphon). Порядок слоёв: фон → текст → передний план.
//! Рисуем только когда что-то изменилось или идёт анимация; в покое GPU не трогаем.

use std::sync::Arc;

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
/// Картинок за кадр: два уровня размытия снимка (или заплатка) и слой параметров
const IMAGE_SLOTS: usize = 3;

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

// ───────────────────────────── Текст ─────────────────────────────

/// Шрифты грузим точечно (а не всю папку Fonts) — экономия памяти и времени старта.
pub fn make_font_system_with_locale(locale: &str) -> FontSystem {
    let mut db = glyphon::fontdb::Database::new();
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
    for f in ["segoeui.ttf", "seguisb.ttf", "SegoeIcons.ttf", "segmdl2.ttf"] {
        let _ = db.load_font_file(format!("{dir}{f}"));
    }
    db.set_sans_serif_family("Segoe UI");
    FontSystem::new_with_locale_and_db(locale.into(), db)
}

#[cfg(test)]
pub fn make_font_system() -> FontSystem {
    make_font_system_with_locale("ru-RU")
}

/// Имя семейства иконок: Win11 — Segoe Fluent Icons, Win10 — Segoe MDL2 Assets.
fn icon_family(fs: &FontSystem) -> &'static str {
    if fs.db().faces().any(|f| f.families.iter().any(|(n, _)| n == "Segoe Fluent Icons")) {
        "Segoe Fluent Icons"
    } else {
        "Segoe MDL2 Assets"
    }
}

/// Однострочная надпись. Перешейпливается только при изменении текста или масштаба.
pub struct Label {
    pub buf: Buffer,
    text: String,
    size: f32,
    scale: f32,
    icon: bool,
    semibold: bool,
}

impl Label {
    pub fn new(fs: &mut FontSystem, size: f32) -> Self {
        let mut buf = Buffer::new(fs, Metrics::new(size, size * 1.35));
        buf.set_wrap(Wrap::None);
        Self { buf, text: String::new(), size, scale: 0.0, icon: false, semibold: false }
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
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Ширина текста, физ. пиксели
    pub fn width(&self) -> f32 {
        self.buf.layout_runs().map(|r| r.line_w).fold(0.0, f32::max)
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

pub struct Gfx {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    globals: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    /// То же для текстуры слоя параметров: её размер и место на экране
    globals_layer: wgpu::Buffer,
    globals_layer_bg: wgpu::BindGroup,
    instances: wgpu::Buffer,
    capacity: usize,
    swash: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    text: TextRenderer,
    /// Текст слоя параметров (рисуется в его текстуру, у неё свой размер)
    text_over: TextRenderer,
    viewport_over: Viewport,
    /// Текстура слоя параметров; есть, пока параметры на экране
    layer: Option<LayerTex>,
    image_pipeline: wgpu::RenderPipeline,
    image_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    image_inst: wgpu::Buffer,
    /// Пирамида размытия: уменьшение вдвое, размытие по горизонтали, по вертикали
    blur_down: wgpu::RenderPipeline,
    blur_h: wgpu::RenderPipeline,
    blur_v: wgpu::RenderPipeline,
    /// Снимок окна: чёткий (0) и уровни размытия с растущим радиусом
    backdrop: Option<Vec<wgpu::BindGroup>>,
    /// Размер снимка, физ. пиксели
    backdrop_size: (u32, u32),
    instance: wgpu::Instance,
    window: Arc<Window>,
}

impl Gfx {
    pub fn new(window: Arc<Window>) -> Self {
        let size = window.inner_size();
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::DX12;
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(window.clone()).expect("surface");

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            // Для пары сотен прямоугольников хватает встроенной графики — не будим дискретную
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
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

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            // Fifo = вертикальная синхронизация: ровно по кадру монитора (160 Гц), без разрывов
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            // 1 кадр в очереди — минимальная задержка отклика
            desired_maximum_frame_latency: 1,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("quad"),
            source: wgpu::ShaderSource::Wgsl(QUAD_SHADER.into()),
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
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
        let globals_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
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
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals_layer.as_entire_binding() }],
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
                        format: SHOT_FORMAT,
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
        let image_inst = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("images"),
            size: IMAGE_SLOTS as u64 * std::mem::size_of::<ImageInst>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let capacity = 256;
        let instances = Self::make_instances(&device, capacity);

        let cache = Cache::new(&device);
        let viewport = Viewport::new(&device, &cache);
        let mut atlas = TextAtlas::with_color_mode(&device, &queue, &cache, format, ColorMode::Web);
        let text = TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);
        let text_over = TextRenderer::new(&mut atlas, &device, wgpu::MultisampleState::default(), None);
        let viewport_over = Viewport::new(&device, &cache);

        Self {
            device,
            queue,
            surface,
            config,
            pipeline,
            globals,
            globals_bg,
            globals_layer,
            globals_layer_bg,
            instances,
            capacity,
            swash: SwashCache::new(),
            viewport,
            atlas,
            text,
            text_over,
            viewport_over,
            layer: None,
            image_pipeline,
            image_bgl,
            sampler,
            image_inst,
            blur_down,
            blur_h,
            blur_v,
            backdrop: None,
            backdrop_size: (0, 0),
            instance,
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

    pub fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.device, &self.config);
    }

    /// Текстура для картинки (снимок или уровень размытия) — для чтения в шейдере
    fn image_group(&self, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.image_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        })
    }

    fn shot_texture(&self, w: u32, h: u32, usage: wgpu::TextureUsages) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("backdrop"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SHOT_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | usage,
            view_formats: &[],
        })
    }

    /// Один проход пирамиды: `src` через `pipeline` → `dst`
    fn blur_pass(
        &self,
        enc: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        src: &wgpu::TextureView,
        dst: &wgpu::TextureView,
    ) {
        let group = self.image_group(src);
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
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Снимок окна для фона параметров: загружаем чёткий, уровни размытия считает GPU
    pub fn set_backdrop(&mut self, shot: &crate::capture::Shot) {
        let (w, h) = (shot.w, shot.h);
        let sharp = self.shot_texture(w, h, wgpu::TextureUsages::COPY_DST);
        self.queue.write_texture(
            sharp.as_image_copy(),
            shot.px(),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        let sharp = sharp.create_view(&Default::default());
        let target = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let mut levels = vec![sharp.clone()];
        let mut enc = self.device.create_command_encoder(&Default::default());
        // Уровень k = гаусс(уменьшенный вдвое k раз снимок); цепочка уменьшения — без размытия
        let (mut src, mut lw, mut lh) = (sharp, w, h);
        for _ in 0..BLUR_LEVELS {
            lw = lw.div_ceil(2);
            lh = lh.div_ceil(2);
            let down = self.shot_texture(lw, lh, target).create_view(&Default::default());
            let tmp = self.shot_texture(lw, lh, target).create_view(&Default::default());
            let out = self.shot_texture(lw, lh, target).create_view(&Default::default());
            self.blur_pass(&mut enc, &self.blur_down, &src, &down);
            self.blur_pass(&mut enc, &self.blur_h, &down, &tmp);
            self.blur_pass(&mut enc, &self.blur_v, &tmp, &out);
            levels.push(out);
            src = down;
        }
        self.queue.submit(Some(enc.finish()));
        self.backdrop = Some(levels.iter().map(|v| self.image_group(v)).collect());
        self.backdrop_size = (w, h);
    }

    pub fn has_backdrop(&self) -> bool {
        self.backdrop.is_some()
    }

    /// Освобождаем видеопамять снимка и слоя, когда параметры закрыты
    pub fn clear_backdrop(&mut self) {
        self.backdrop = None;
        self.layer = None;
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
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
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

    /// Ждёт, пока последний отправленный кадр окажется на экране: GPU его дорисовал,
    /// и композитор Windows (DWM) его уже показал. Нужен, чтобы прятать страницу
    /// не раньше, чем под ней появилась замена.
    pub fn wait_shown(&self) {
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_millis(250)),
        });
        unsafe {
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        }
    }

    /// Рисует кадр. Возвращает false, если кадр пропущен (окно свёрнуто и т.п.).
    /// Если открыты параметры и есть снимок окна — вместо интерфейса рисуется снимок
    /// (чёткий → размытый), поверх — затемнение и слой параметров.
    /// `page` — прямоугольник страницы (физ. пиксели): там поверх интерфейса рисуется
    /// чёткий снимок, пока страница после закрытия параметров не покажется снова.
    pub fn render(
        &mut self,
        fonts: &mut FontSystem,
        clear: Rgba,
        base: Layer,
        overlay: Option<Overlay>,
        page: Option<[f32; 4]>,
    ) -> bool {
        let (w, h) = (self.config.width, self.config.height);
        // Положение между уровнями размытия: целая часть — нижний уровень,
        // дробная — насколько поверх проступает следующий
        let backdrop = overlay.as_ref().and_then(|o| {
            let n = self.backdrop.as_ref()?.len();
            let pos = o.blur.clamp(0.0, 1.0) * (n - 1) as f32;
            let lo = (pos.floor() as usize).min(n - 1);
            Some((lo, if lo + 1 < n { pos - lo as f32 } else { 0.0 }))
        });
        // Заплатка на месте страницы — только если снимок того же размера, что окно
        let patch = page.filter(|_| backdrop.is_none() && self.backdrop.is_some() && self.backdrop_size == (w, h));
        // Под снимком интерфейс всё равно не виден — не рисуем
        let base = if backdrop.is_some() { Layer::default() } else { base };
        let o = overlay.unwrap_or_default();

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
        let parts = [base.bg, base.fg, over.bg, over.fg, dim];
        let total: usize = parts.iter().map(|p| p.len()).sum();
        if total > self.capacity {
            self.capacity = total.next_power_of_two();
            self.instances = Self::make_instances(&self.device, self.capacity);
        }
        let mut ranges = [0..0u32, 0..0, 0..0, 0..0, 0..0];
        let mut at = 0usize;
        for (i, p) in parts.iter().enumerate() {
            if !p.is_empty() {
                let off = (at * std::mem::size_of::<Quad>()) as u64;
                self.queue.write_buffer(&self.instances, off, bytemuck::cast_slice(p));
            }
            ranges[i] = at as u32..(at + p.len()) as u32;
            at += p.len();
        }
        self.queue.write_buffer(&self.globals, 0, bytemuck::cast_slice(&[w as f32, h as f32, 0.0, 0.0]));
        if layered {
            let g = [layer_size.0 as f32, layer_size.1 as f32, lx as f32, ly as f32];
            self.queue.write_buffer(&self.globals_layer, 0, bytemuck::cast_slice(&g));
        }

        // Картинки: снимок (два соседних уровня размытия) или заплатка, затем слой
        let mut images: Vec<ImageInst> = Vec::with_capacity(IMAGE_SLOTS);
        if let Some((_, frac)) = backdrop {
            let full = [0.0, 0.0, w as f32, h as f32];
            let all = [0.0, 0.0, 1.0, 1.0];
            images.push(ImageInst { rect: full, uv: all, params: [1.0, 0.0, 0.0, 0.0] });
            images.push(ImageInst { rect: full, uv: all, params: [frac, 0.0, 0.0, 0.0] });
        } else if let Some(r) = patch {
            let (fw, fh) = (w as f32, h as f32);
            let uv = [r[0] / fw, r[1] / fh, (r[0] + r[2]) / fw, (r[1] + r[3]) / fh];
            images.push(ImageInst { rect: r, uv, params: [1.0, 0.0, 0.0, 0.0] });
        }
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
            self.queue.write_buffer(&self.image_inst, 0, bytemuck::cast_slice(&images));
        }

        // Текст
        self.viewport.update(&self.queue, Resolution { width: w, height: h });
        self.viewport_over.update(&self.queue, Resolution { width: layer_size.0, height: layer_size.1 });
        let ok1 = self
            .text
            .prepare(
                &self.device,
                &self.queue,
                fonts,
                &mut self.atlas,
                &self.viewport,
                text_areas(base.texts, (0.0, 0.0)),
                &mut self.swash,
            )
            .is_ok();
        let ok2 = self
            .text_over
            .prepare(
                &self.device,
                &self.queue,
                fonts,
                &mut self.atlas,
                &self.viewport_over,
                text_areas(over.texts, (lx as f32, ly as f32)),
                &mut self.swash,
            )
            .is_ok();
        if !(ok1 && ok2) {
            // Атлас переполнен — очистим и попробуем в следующем кадре
            self.atlas.trim();
        }

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                drop(f);
                self.surface.configure(&self.device, &self.config);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                self.surface = self.instance.create_surface(self.window.clone()).expect("surface");
                self.surface.configure(&self.device, &self.config);
                return false;
            }
            _ => return false,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        let quads = |pass: &mut wgpu::RenderPass, globals: &wgpu::BindGroup, r: &std::ops::Range<u32>| {
            if !r.is_empty() {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, globals, &[]);
                pass.set_vertex_buffer(0, self.instances.slice(..));
                pass.draw(0..4, r.clone());
            }
        };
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
            quads(&mut pass, &self.globals_layer_bg, &ranges[2]);
            let _ = self.text_over.render(&self.atlas, &self.viewport_over, &mut pass);
            quads(&mut pass, &self.globals_layer_bg, &ranges[3]);
        }
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear[0] as f64,
                            g: clear[1] as f64,
                            b: clear[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // Интерфейс браузера
            quads(&mut pass, &self.globals_bg, &ranges[0]);
            let _ = self.text.render(&self.atlas, &self.viewport, &mut pass);
            quads(&mut pass, &self.globals_bg, &ranges[1]);
            let image = |pass: &mut wgpu::RenderPass, group: &wgpu::BindGroup, i: u32| {
                pass.set_pipeline(&self.image_pipeline);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, group, &[]);
                pass.set_vertex_buffer(0, self.image_inst.slice(..));
                pass.draw(0..4, i..i + 1);
            };
            if let Some(groups) = &self.backdrop {
                if let Some((lo, frac)) = backdrop {
                    // Снимок окна: нижний уровень размытия, поверх — следующий с частичной прозрачностью
                    image(&mut pass, &groups[lo], 0);
                    if frac > 0.001 {
                        image(&mut pass, &groups[lo + 1], 1);
                    }
                } else if patch.is_some() {
                    // Чёткий снимок на месте страницы
                    image(&mut pass, &groups[0], 0);
                }
            }
            // Затемнение и панель параметров
            quads(&mut pass, &self.globals_bg, &ranges[4]);
            if let (Some(i), Some(layer)) = (layer_image, &self.layer) {
                image(&mut pass, &layer.group, i);
            }
        }
        self.queue.submit(Some(enc.finish()));
        self.window.pre_present_notify();
        self.queue.present(frame);
        self.atlas.trim();
        true
    }
}
