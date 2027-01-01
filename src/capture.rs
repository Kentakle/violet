//! Снимок окна для размытого фона под окнами меню и живое обновление снимка страницы.
//!
//! - Windows: мгновенный снимок клиентской области через GDI `BitBlt` + живые кадры
//!   через `ICoreWebView2::CapturePreview` и декодер WIC (BGRA8).
//! - macOS: асинхронные снимки `WKWebView::takeSnapshotWithConfiguration:completionHandler:`
//!   и нативный декодер ImageIO/CoreGraphics (PNG/ICO/JPEG/GIF/WebP → BGRA8).

/// Декодированный кадр страницы или изображения (пиксели BGRA8, строки сверху вниз).
pub struct PageFrame {
    pub w: u32,
    pub h: u32,
    pub pixels: Vec<u8>,
}

#[cfg(target_os = "windows")]
mod imp {
    use std::sync::{OnceLock, mpsc};

    use windows::Win32::Foundation::{HGLOBAL, HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY,
        SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    use super::PageFrame;

    /// Снимок: пиксели BGRX (альфа не заполнена — шейдер её не читает), строки сверху вниз.
    /// Лежит прямо в памяти DIB-секции, куда его скопировал BitBlt: без лишних копий.
    pub struct Shot {
        pub w: u32,
        pub h: u32,
        dc: HDC,
        bmp: HBITMAP,
        old: HGDIOBJ,
        bits: *const u8,
    }

    impl Shot {
        pub fn px(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.bits, self.w as usize * self.h as usize * 4) }
        }
    }

    impl Drop for Shot {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.old);
                let _ = DeleteObject(self.bmp.into());
                let _ = DeleteDC(self.dc);
            }
        }
    }

    pub fn capture(hwnd: HWND) -> Option<Shot> {
        unsafe {
            let mut rc = RECT::default();
            GetClientRect(hwnd, &mut rc).ok()?;
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            if w <= 0 || h <= 0 {
                return None;
            }
            let mut origin = POINT { x: 0, y: 0 };
            if !ClientToScreen(hwnd, &mut origin).as_bool() {
                return None;
            }

            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                Ok(b) => {
                    let _ = DeleteObject(b.into());
                    let _ = DeleteDC(dc);
                    return None;
                }
                Err(_) => {
                    let _ = DeleteDC(dc);
                    return None;
                }
            };
            let old = SelectObject(dc, bmp.into());
            let shot = Shot { w: w as u32, h: h as u32, dc, bmp, old, bits: bits as *const u8 };

            let screen = GetDC(None);
            let ok = BitBlt(dc, 0, 0, w, h, Some(screen), origin.x, origin.y, SRCCOPY).is_ok();
            ReleaseDC(None, screen);
            let _ = GdiFlush();
            ok.then_some(shot)
        }
    }

    pub fn capture_webview_preview(
        webview: &wry::WebView,
        on_done: impl FnOnce(Option<PageFrame>) + Send + 'static,
    ) -> bool {
        use std::cell::Cell;
        use webview2_com::CapturePreviewCompletedHandler;
        use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
        use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
        use wry::WebViewExtWindows;

        let Ok(stream) = (unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }) else {
            return false;
        };
        let stream_for_cb = stream.clone();
        let cb = Cell::new(Some(Box::new(on_done) as Box<dyn FnOnce(Option<PageFrame>) + Send>));
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |res| {
            let Some(done) = cb.take() else {
                return Ok(());
            };
            if res.is_err() {
                done(None);
                return Ok(());
            }
            let Some(bytes) = read_istream_all(&stream_for_cb) else {
                done(None);
                return Ok(());
            };
            let _ = decode_worker().send(DecodeJob { bytes, done });
            Ok(())
        }));

        let res = unsafe {
            webview
                .webview()
                .CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler)
        };
        res.is_ok()
    }

    fn read_istream_all(stream: &windows::Win32::System::Com::IStream) -> Option<Vec<u8>> {
        use windows::Win32::System::Com::{STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};

        const MAX_CAPTURE_BYTES: usize = 64 * 1024 * 1024;
        unsafe {
            let mut stat = STATSTG::default();
            stream.Stat(&mut stat, STATFLAG_NONAME).ok()?;
            let total = usize::try_from(stat.cbSize).ok()?;
            if total == 0 || total > MAX_CAPTURE_BYTES {
                return None;
            }
            stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
            let mut buf = vec![0u8; total];
            let mut offset = 0usize;
            while offset < total {
                let mut read = 0u32;
                let want = (total - offset).min(u32::MAX as usize) as u32;
                let hr = stream.Read(buf[offset..].as_mut_ptr().cast(), want, Some(&mut read));
                if hr.is_err() || read == 0 {
                    break;
                }
                offset += read as usize;
            }
            buf.truncate(offset);
            (!buf.is_empty()).then_some(buf)
        }
    }

    pub fn decode_image_bgra(bytes: &[u8]) -> Option<PageFrame> {
        if bytes.is_empty() {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        decode_worker()
            .send(DecodeJob {
                bytes: bytes.to_vec(),
                done: Box::new(move |frame| {
                    let _ = tx.send(frame);
                }),
            })
            .ok()?;
        rx.recv().ok()?
    }

    struct DecodeJob {
        bytes: Vec<u8>,
        done: Box<dyn FnOnce(Option<PageFrame>) + Send>,
    }

    fn decode_worker() -> &'static mpsc::Sender<DecodeJob> {
        static TX: OnceLock<mpsc::Sender<DecodeJob>> = OnceLock::new();
        TX.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<DecodeJob>();
            let _ = std::thread::Builder::new().name("violet-wic-decode".into()).spawn(move || {
                use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
                use windows::Win32::System::Com::{
                    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
                };

                let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
                let factory: Option<IWICImagingFactory> = unsafe {
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()
                };
                while let Ok(job) = rx.recv() {
                    let frame = factory.as_ref().and_then(|f| decode_with_factory(f, &job.bytes));
                    (job.done)(frame);
                }
                drop(factory);
                if com_ok {
                    unsafe { CoUninitialize() };
                }
            });
            tx
        })
    }

    fn decode_with_factory(
        factory: &windows::Win32::Graphics::Imaging::IWICImagingFactory,
        bytes: &[u8],
    ) -> Option<PageFrame> {
        use windows::Win32::Graphics::Imaging::{
            GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
            WICDecodeMetadataCacheOnDemand,
        };

        if bytes.is_empty() {
            return None;
        }
        unsafe {
            let stream = factory.CreateStream().ok()?;
            stream.InitializeFromMemory(bytes).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let count = decoder.GetFrameCount().unwrap_or(1).clamp(1, 32);
            let mut frame = decoder.GetFrame(0).ok()?;
            let (mut w, mut h) = (0u32, 0u32);
            frame.GetSize(&mut w, &mut h).ok()?;
            if count > 1 {
                let mut best_area = (w as u64).saturating_mul(h as u64);
                for i in 1..count {
                    if let Ok(cand) = decoder.GetFrame(i) {
                        let (mut cw, mut ch) = (0u32, 0u32);
                        if cand.GetSize(&mut cw, &mut ch).is_ok()
                            && cw > 0
                            && ch > 0
                            && cw <= 16384
                            && ch <= 16384
                        {
                            let area = (cw as u64).saturating_mul(ch as u64);
                            if area > best_area {
                                best_area = area;
                                w = cw;
                                h = ch;
                                frame = cand;
                            }
                        }
                    }
                }
            }
            if w == 0 || h == 0 || w > 16384 || h > 16384 {
                return None;
            }
            let converter = factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let stride = w.checked_mul(4)?;
            let len = (stride as usize).checked_mul(h as usize)?;
            let mut pixels = vec![0u8; len];
            converter.CopyPixels(std::ptr::null(), stride, &mut pixels).ok()?;
            Some(PageFrame { w, h, pixels })
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;
    use std::sync::Mutex;

    use block2::RcBlock;
    use objc2_app_kit::NSImage;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::NSError;
    use wry::WebViewExtMacOS;

    use super::PageFrame;

    /// Снимок области страницы в памяти BGRA8 (на macOS обновляется через `WKWebView` snapshot).
    pub struct Shot {
        pub w: u32,
        pub h: u32,
        pixels: Vec<u8>,
    }

    impl Shot {
        pub fn px(&self) -> &[u8] {
            &self.pixels
        }
    }

    /// Синхронный fallback-снимок на macOS не используется (живой снимок приходит асинхронно через `capture_webview_preview`).
    pub fn capture(_window: &winit::window::Window) -> Option<Shot> {
        None
    }

    /// Асинхронный снимок `WKWebView` через `takeSnapshotWithConfiguration:completionHandler:`.
    pub fn capture_webview_preview(
        webview: &wry::WebView,
        on_done: impl FnOnce(Option<PageFrame>) + Send + 'static,
    ) -> bool {
        let slot = Mutex::new(Some(on_done));
        let wk = webview.webview();
        let handler = RcBlock::new(move |image: *mut NSImage, _err: *mut NSError| {
            let Some(done) = slot.lock().ok().and_then(|mut g| g.take()) else {
                return;
            };
            if image.is_null() {
                done(None);
                return;
            }
            let frame = unsafe {
                let img = &*image;
                img.TIFFRepresentation().and_then(|data| {
                    let bytes = data.to_vec();
                    decode_image_bgra(&bytes)
                })
            };
            done(frame);
        });
        unsafe {
            wk.takeSnapshotWithConfiguration_completionHandler(None, &handler);
        }
        true
    }

    // ─────────── Декодирование PNG / ICO / JPEG / GIF / WebP / TIFF через ImageIO + CoreGraphics ───────────

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        fn CGImageSourceCreateWithData(data: *const c_void, options: *const c_void) -> *const c_void;
        fn CGImageSourceGetCount(isrc: *const c_void) -> usize;
        fn CGImageSourceCreateImageAtIndex(
            isrc: *const c_void,
            index: usize,
            options: *const c_void,
        ) -> *const c_void;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGImageGetWidth(image: *const c_void) -> usize;
        fn CGImageGetHeight(image: *const c_void) -> usize;
        fn CGColorSpaceCreateDeviceRGB() -> *const c_void;
        fn CGColorSpaceRelease(space: *const c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *const c_void,
            bitmap_info: u32,
        ) -> *const c_void;
        fn CGContextDrawImage(c: *const c_void, rect: CGRect, image: *const c_void);
        fn CGContextRelease(c: *const c_void);
    }

    /// `kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst` → байты `[B, G, R, A]`.
    const BITMAP_INFO_BGRA8: u32 = (2 << 12) | 2;

    pub fn decode_image_bgra(bytes: &[u8]) -> Option<PageFrame> {
        if bytes.is_empty() {
            return None;
        }
        unsafe {
            let cf_data = CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize);
            if cf_data.is_null() {
                return None;
            }
            let src = CGImageSourceCreateWithData(cf_data, std::ptr::null());
            CFRelease(cf_data);
            if src.is_null() {
                return None;
            }
            let count = CGImageSourceGetCount(src).clamp(1, 32);
            let mut best_img: *const c_void = std::ptr::null();
            let mut best_w = 0usize;
            let mut best_h = 0usize;
            let mut best_area = 0u64;
            for i in 0..count {
                let img = CGImageSourceCreateImageAtIndex(src, i, std::ptr::null());
                if img.is_null() {
                    continue;
                }
                let w = CGImageGetWidth(img);
                let h = CGImageGetHeight(img);
                if w > 0 && h > 0 && w <= 16384 && h <= 16384 {
                    let area = (w as u64).saturating_mul(h as u64);
                    if best_img.is_null() || area > best_area {
                        if !best_img.is_null() {
                            CFRelease(best_img);
                        }
                        best_img = img;
                        best_w = w;
                        best_h = h;
                        best_area = area;
                    } else {
                        CFRelease(img);
                    }
                } else {
                    CFRelease(img);
                }
            }
            CFRelease(src);
            if best_img.is_null() {
                return None;
            }

            let stride = best_w.checked_mul(4)?;
            let len = stride.checked_mul(best_h)?;
            let mut pixels = vec![0u8; len];
            let cs = CGColorSpaceCreateDeviceRGB();
            if cs.is_null() {
                CFRelease(best_img);
                return None;
            }
            let ctx = CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                best_w,
                best_h,
                8,
                stride,
                cs,
                BITMAP_INFO_BGRA8,
            );
            CGColorSpaceRelease(cs);
            if ctx.is_null() {
                CFRelease(best_img);
                return None;
            }
            let rect = CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(best_w as f64, best_h as f64),
            );
            CGContextDrawImage(ctx, rect, best_img);
            CGContextRelease(ctx);
            CFRelease(best_img);
            Some(PageFrame { w: best_w as u32, h: best_h as u32, pixels })
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::capture;
pub use imp::{Shot, capture_webview_preview, decode_image_bgra};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_decoder_decodes_png_to_bgra() {
        let png = make_test_png_1x1(0x9F, 0x8F, 0xE0);
        let frame = decode_image_bgra(&png).expect("decoder should decode PNG");
        assert_eq!((frame.w, frame.h), (1, 1));
        assert_eq!(frame.pixels, vec![0xE0, 0x8F, 0x9F, 0xFF]); // BGRA
    }

    fn make_test_png_1x1(r: u8, g: u8, b: u8) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &byte in data {
                crc ^= byte as u32;
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        }
        fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(ty);
            out.extend_from_slice(data);
            let mut buf = Vec::with_capacity(4 + data.len());
            buf.extend_from_slice(ty);
            buf.extend_from_slice(data);
            out.extend_from_slice(&crc32(&buf).to_be_bytes());
        }
        fn adler32(data: &[u8]) -> u32 {
            let (mut s1, mut s2) = (1u32, 0u32);
            for &b in data {
                s1 = (s1 + b as u32) % 65521;
                s2 = (s2 + s1) % 65521;
            }
            (s2 << 16) | s1
        }
        let mut out = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let ihdr = [0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0];
        chunk(&mut out, b"IHDR", &ihdr);
        let raw = [0u8, r, g, b];
        let mut zlib = vec![0x78, 0x01, 0x01, 0x04, 0x00, 0xFB, 0xFF];
        zlib.extend_from_slice(&raw);
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
        chunk(&mut out, b"IDAT", &zlib);
        chunk(&mut out, b"IEND", &[]);
        out
    }
}
