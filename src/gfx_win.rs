//! Windows backend. Rendering: Direct2D (software, GDI-compatible) + DirectWrite drawing into a
//! 32-bit premultiplied DIB that is pushed to a layered window with
//! `UpdateLayeredWindow`. Nothing here runs unless something changes on screen.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

pub use crate::gfx::{Align, Color, Rect};

/// Convert the shared geometry/colour types to their Direct2D forms.
trait D2d<T> {
    fn d2d(&self) -> T;
}
impl D2d<D2D_RECT_F> for Rect {
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}
impl D2d<D2D1_COLOR_F> for Color {
    fn d2d(&self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0, g: self.1, b: self.2, a: self.3 }
    }
}

/// Platform-neutral names used by the rest of the app.
pub type Font = IDWriteTextFormat;
#[allow(dead_code)]
pub type Bitmap = ID2D1Bitmap;

pub struct Fonts {
    pub title: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    /// `small` in bold and in italic (the usage item's critical and stale states).
    pub small_bold: IDWriteTextFormat,
    pub small_italic: IDWriteTextFormat,
    pub menu: IDWriteTextFormat,
    pub tiny: IDWriteTextFormat,
    pub big: IDWriteTextFormat,
    pub icon14: IDWriteTextFormat,
    pub icon18: IDWriteTextFormat,
    pub icon22: IDWriteTextFormat,
}

// --------------------------------------------------------------- lost targets

/// A frame was not drawn because the render target is gone (the GPU or the display it
/// belonged to changed). Holds the error code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lost(pub HRESULT);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Drawn,
    /// lost, recreated, and the second try drew
    Recreated(Lost),
    /// lost, and recreating or the second try failed: leave it until the next redraw
    GaveUp(Lost),
}

/// Draw; if the target is lost, recreate it and draw once more. Never a third time.
fn draw_or_recreate<T>(
    ctx: &mut T,
    draw: impl Fn(&mut T) -> std::result::Result<(), Lost>,
    recreate: impl FnOnce(&mut T) -> bool,
) -> Outcome {
    let Err(lost) = draw(ctx) else { return Outcome::Drawn };
    if recreate(ctx) && draw(ctx).is_ok() {
        Outcome::Recreated(lost)
    } else {
        Outcome::GaveUp(lost)
    }
}

/// Draw one window with [`draw_or_recreate`] and leave a line in `visibility.log` when
/// its target had to be recreated.
pub fn draw_window<T>(
    ctx: &mut T,
    window: &str,
    draw: impl Fn(&mut T) -> std::result::Result<(), Lost>,
    recreate: impl FnOnce(&mut T) -> bool,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    /// the last recovery failed and was logged: an animation must not fill the log
    static FAILING: AtomicBool = AtomicBool::new(false);
    match draw_or_recreate(ctx, draw, recreate) {
        Outcome::Drawn => {}
        Outcome::Recreated(Lost(code)) => {
            FAILING.store(false, Ordering::Relaxed);
            crate::sys::log_visibility(&format!("render target recreated: {window} ({:#010x})", code.0));
        }
        Outcome::GaveUp(Lost(code)) => {
            if !FAILING.swap(true, Ordering::Relaxed) {
                crate::sys::log_visibility(&format!("render target lost, not recreated: {window} ({:#010x})", code.0));
            }
        }
    }
}

/// `EndDraw` errors that mean the target is gone. Others are drawing mistakes, which a
/// new target would not cure.
fn is_lost(code: HRESULT) -> bool {
    matches!(code, D2DERR_RECREATE_TARGET | DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET)
}

// ----------------------------------------------------------------------- Gfx

pub struct Gfx {
    d2d: ID2D1Factory,
    pub wic: IWICImagingFactory,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    memdc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    pub fonts: Fonts,
    /// kept to measure text (`text_width`)
    dw: IDWriteFactory,
    /// whole-window opacity used by `present` (255 = solid); lets a window fade
    alpha: std::cell::Cell<u8>,
    /// backing bitmap size and scale, to make the same one again (`recreate`)
    dims: (i32, i32),
    scale: f32,
}

impl Gfx {
    /// `max_w` / `max_h` are the largest window size in *physical* pixels.
    pub fn new(max_w: i32, max_h: i32, scale: f32) -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;

            // Memory DC + top-down 32bpp DIB.
            let memdc = CreateCompatibleDC(None);
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = max_w;
            bmi.bmiHeader.biHeight = -max_h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(memdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(memdc, dib.into());

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = d2d.CreateDCRenderTarget(&props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&Color::white(1.0).d2d(), None)?;

            let fonts = make_fonts(&dw)?;
            Ok(Gfx {
                d2d,
                wic,
                rt,
                brush,
                memdc,
                dib,
                old,
                fonts,
                dw,
                alpha: std::cell::Cell::new(255),
                dims: (max_w, max_h),
                scale,
            })
        }
    }

    /// Replace everything with a fresh copy of the same size, scale and opacity. Bitmaps
    /// made by the old one can't be drawn on the new one: the caller reloads them.
    pub fn recreate(&mut self) -> bool {
        self.resize(self.dims.0, self.dims.1, self.scale)
    }

    /// `recreate` at another size and scale.
    pub fn resize(&mut self, max_w: i32, max_h: i32, scale: f32) -> bool {
        let Ok(g) = Gfx::new(max_w, max_h, scale) else { return false };
        g.alpha.set(self.alpha.get());
        *self = g;
        true
    }

    /// Test helper: the whole backing bitmap as top-down BGRA (premultiplied), plus its size.
    #[cfg(test)]
    pub fn snapshot(&self) -> (i32, i32, Vec<u8>) {
        unsafe {
            let (w, h) = self.dims;
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            GetDIBits(self.memdc, self.dib, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
            (w, h, buf)
        }
    }

    // ------------------------------------------------------------ frame ----

    pub fn begin(&self, pw: i32, ph: i32) -> Result<()> {
        unsafe {
            let r = RECT {
                left: 0,
                top: 0,
                right: pw,
                bottom: ph,
            };
            self.rt.BindDC(self.memdc, &r)?;
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        Ok(())
    }

    pub fn end(&self) -> Result<()> {
        unsafe { self.rt.EndDraw(None, None) }
    }

    /// `begin` for `draw_window`. Binding can only fail because of the target, so every
    /// failure counts as lost: after the device is gone this is the call that fails.
    pub fn begin_frame(&self, pw: i32, ph: i32) -> std::result::Result<(), Lost> {
        self.begin(pw, ph).map_err(|e| Lost(e.code()))
    }

    /// `end` for `draw_window`: an error only when the target is lost.
    pub fn end_frame(&self) -> std::result::Result<(), Lost> {
        match self.end() {
            Err(e) if is_lost(e.code()) => Err(Lost(e.code())),
            _ => Ok(()),
        }
    }

    pub fn present(&self, hwnd: HWND, x: i32, y: i32, pw: i32, ph: i32) -> Result<()> {
        unsafe {
            let dst = POINT { x, y };
            let size = SIZE { cx: pw, cy: ph };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: self.alpha.get(),
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst),
                Some(&size),
                Some(self.memdc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    /// Set the window's opacity (0..1) right away, without redrawing it, and keep
    /// it for the next `present`.
    pub fn set_alpha(&self, hwnd: HWND, a: f32) {
        let v = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.alpha.set(v);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: v,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(hwnd, None, None, None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    // -------------------------------------------------------- primitives ----

    pub fn fill_rrect(&self, r: Rect, rad: f32, c: Color) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            let rr = D2D1_ROUNDED_RECT {
                rect: r.d2d(),
                radiusX: rad,
                radiusY: rad,
            };
            self.rt.FillRoundedRectangle(&rr, &self.brush);
        }
    }

    pub fn stroke_rrect(&self, r: Rect, rad: f32, c: Color, width: f32) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            let rr = D2D1_ROUNDED_RECT {
                rect: r.d2d(),
                radiusX: rad,
                radiusY: rad,
            };
            self.rt.DrawRoundedRectangle(&rr, &self.brush, width, None);
        }
    }

    /// Filled polygon (ears, capes, tails...).
    pub fn fill_poly(&self, pts: &[(f32, f32)], c: Color) {
        if pts.len() < 3 {
            return;
        }
        unsafe {
            let Ok(geo) = self.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(
                windows_numerics::Vector2 { X: pts[0].0, Y: pts[0].1 },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            let rest: Vec<windows_numerics::Vector2> = pts[1..]
                .iter()
                .map(|p| windows_numerics::Vector2 { X: p.0, Y: p.1 })
                .collect();
            sink.AddLines(&rest);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.brush.SetColor(&c.d2d());
            self.rt.FillGeometry(&geo, &self.brush, None);
        }
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.rt.DrawLine(
                windows_numerics::Vector2 { X: a.0, Y: a.1 },
                windows_numerics::Vector2 { X: b.0, Y: b.1 },
                &self.brush,
                width,
                None,
            );
        }
    }

    /// Width of `s` set in `f`, in logical px (trailing spaces included).
    pub fn text_width(&self, s: &str, f: &IDWriteTextFormat) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        unsafe {
            let w: Vec<u16> = s.encode_utf16().collect();
            let Ok(layout) = self.dw.CreateTextLayout(&w, f, 4096.0, 64.0) else { return 0.0 };
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_err() {
                return 0.0;
            }
            m.widthIncludingTrailingWhitespace
        }
    }

    /// A ring segment: `frac` (0 to 1) of a circle, clockwise from 12 o'clock.
    pub fn stroke_arc(&self, cx: f32, cy: f32, rad: f32, frac: f32, width: f32, c: Color) {
        let frac = frac.clamp(0.0, 1.0);
        if frac <= 0.0 {
            return;
        }
        unsafe {
            self.brush.SetColor(&c.d2d());
            if frac >= 0.999 {
                let e = D2D1_ELLIPSE { point: windows_numerics::Vector2 { X: cx, Y: cy }, radiusX: rad, radiusY: rad };
                self.rt.DrawEllipse(&e, &self.brush, width, None);
                return;
            }
            let a = frac * std::f32::consts::TAU;
            let Ok(geo) = self.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(windows_numerics::Vector2 { X: cx, Y: cy - rad }, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: windows_numerics::Vector2 { X: cx + rad * a.sin(), Y: cy - rad * a.cos() },
                size: D2D_SIZE_F { width: rad, height: rad },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if frac > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt.DrawGeometry(&geo, &self.brush, width, None);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, rad: f32, c: Color) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            let e = D2D1_ELLIPSE {
                point: windows_numerics::Vector2 { X: cx, Y: cy },
                radiusX: rad,
                radiusY: rad,
            };
            self.rt.FillEllipse(&e, &self.brush);
        }
    }

    pub fn text(&self, s: &str, r: Rect, f: &IDWriteTextFormat, c: Color, align: Align) {
        if s.is_empty() || c.3 <= 0.003 {
            return;
        }
        unsafe {
            let w: Vec<u16> = s.encode_utf16().collect();
            let _ = f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            self.brush.SetColor(&c.d2d());
            self.rt.DrawText(
                &w,
                f,
                &r.d2d(),
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Draw a glyph from the icon font, centred in `r`.
    pub fn icon(&self, glyph: char, r: Rect, f: &IDWriteTextFormat, c: Color) {
        let mut buf = [0u8; 4];
        let s = glyph.encode_utf8(&mut buf);
        self.text(s, r, f, c, Align::Center);
    }

    /// Fill a rounded rect with a bitmap (used for album art / app icons).
    pub fn draw_bitmap(&self, bmp: &ID2D1Bitmap, r: Rect, rad: f32, alpha: f32) {
        unsafe {
            let size = bmp.GetSize();
            if size.width <= 0.0 || size.height <= 0.0 {
                return;
            }
            let props = D2D1_BITMAP_BRUSH_PROPERTIES {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            };
            if let Ok(bb) = self.rt.CreateBitmapBrush(bmp, Some(&props), None) {
                bb.SetTransform(&Matrix3x2 {
                    M11: r.w / size.width,
                    M12: 0.0,
                    M21: 0.0,
                    M22: r.h / size.height,
                    M31: r.x,
                    M32: r.y,
                });
                bb.SetOpacity(alpha.clamp(0.0, 1.0));
                let rr = D2D1_ROUNDED_RECT {
                    rect: r.d2d(),
                    radiusX: rad,
                    radiusY: rad,
                };
                self.rt.FillRoundedRectangle(&rr, &bb);
            }
        }
    }

    /// The current drawing transform, so helpers can nest and always put it back.
    fn transform(&self) -> Matrix3x2 {
        let mut m = Matrix3x2::identity();
        unsafe { self.rt.GetTransform(&mut m) };
        m
    }

    /// Draw with `local` applied first and the current transform (for example the
    /// page shift) on top of it, then restore the current transform.
    fn with_transform(&self, local: Matrix3x2, f: impl FnOnce()) {
        let base = self.transform();
        // row-vector convention: p' = p * local * base
        let m = Matrix3x2 {
            M11: local.M11 * base.M11 + local.M12 * base.M21,
            M12: local.M11 * base.M12 + local.M12 * base.M22,
            M21: local.M21 * base.M11 + local.M22 * base.M21,
            M22: local.M21 * base.M12 + local.M22 * base.M22,
            M31: local.M31 * base.M11 + local.M32 * base.M21 + base.M31,
            M32: local.M31 * base.M12 + local.M32 * base.M22 + base.M32,
        };
        unsafe { self.rt.SetTransform(&m) };
        f();
        unsafe { self.rt.SetTransform(&base) };
    }

    /// Run `f` with everything it draws clipped to `r` (in the current coordinates).
    pub fn clipped(&self, r: Rect, f: impl FnOnce()) {
        let rc = D2D_RECT_F { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h };
        unsafe { self.rt.PushAxisAlignedClip(&rc, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
        f();
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    /// Run `f` with everything it draws moved by (dx, dy).
    pub fn shifted(&self, dx: f32, dy: f32, f: impl FnOnce()) {
        self.with_transform(Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: dx, M32: dy }, f);
    }

    /// Run `f` with everything it draws scaled by (sx, sy) about (cx, cy).
    pub fn scaled(&self, cx: f32, cy: f32, sx: f32, sy: f32, f: impl FnOnce()) {
        self.with_transform(
            Matrix3x2 { M11: sx, M12: 0.0, M21: 0.0, M22: sy, M31: cx - cx * sx, M32: cy - cy * sy },
            f,
        );
    }

    /// Run `f` with everything it draws rotated `deg` degrees about (cx, cy).
    pub fn rotated(&self, cx: f32, cy: f32, deg: f32, f: impl FnOnce()) {
        let (sn, cs) = deg.to_radians().sin_cos();
        self.with_transform(
            Matrix3x2 {
                M11: cs,
                M12: sn,
                M21: -sn,
                M22: cs,
                M31: cx - (cx * cs - cy * sn),
                M32: cy - (cx * sn + cy * cs),
            },
            f,
        );
    }

    // ------------------------------------------------------------ images ----

    /// Decode encoded image bytes (jpeg/png/...) into a GPU-less D2D bitmap and
    /// also return the average colour (cheap 8x8 downscale) for accent tinting.
    pub fn decode_image(&self, bytes: &[u8]) -> Result<(ID2D1Bitmap, Color)> {
        unsafe {
            let stream = SHCreateMemStream(Some(bytes)).ok_or_else(|| Error::from(E_FAIL))?;
            let dec = self.wic.CreateDecoderFromStream(
                &stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )?;
            let frame = dec.GetFrame(0)?;
            let conv = self.wic.CreateFormatConverter()?;
            conv.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            let bmp = self.rt.CreateBitmapFromWicBitmap(&conv, None)?;

            let sc = self.wic.CreateBitmapScaler()?;
            sc.Initialize(&conv, 8, 8, WICBitmapInterpolationModeFant)?;
            let mut px = [0u8; 8 * 8 * 4];
            sc.CopyPixels(std::ptr::null(), 8 * 4, &mut px)?;
            let (mut r, mut g, mut b, mut n) = (0f32, 0f32, 0f32, 0f32);
            for p in px.chunks_exact(4) {
                if p[3] > 8 {
                    let a = p[3] as f32 / 255.0;
                    // premultiplied -> straight
                    b += p[0] as f32 / 255.0 / a;
                    g += p[1] as f32 / 255.0 / a;
                    r += p[2] as f32 / 255.0 / a;
                    n += 1.0;
                }
            }
            let col = if n > 0.0 {
                Color(r / n, g / n, b / n, 1.0)
            } else {
                Color(0.4, 0.6, 1.0, 1.0)
            };
            Ok((bmp, col))
        }
    }

    /// Icon of a file (exe, folder, ...) as a D2D bitmap.
    pub fn bitmap_from_hicon(&self, icon: HICON) -> Result<ID2D1Bitmap> {
        unsafe {
            let wb = self.wic.CreateBitmapFromHICON(icon)?;
            let conv = self.wic.CreateFormatConverter()?;
            conv.Initialize(
                &wb,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            self.rt.CreateBitmapFromWicBitmap(&conv, None)
        }
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.memdc, self.old);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.memdc);
        }
    }
}

// -------------------------------------------------------------------- fonts

fn make_fonts(dw: &IDWriteFactory) -> Result<Fonts> {
    unsafe {
        let icon_family = if font_exists(dw, w!("Segoe Fluent Icons")) {
            w!("Segoe Fluent Icons")
        } else {
            w!("Segoe MDL2 Assets")
        };
        let styled =
            |family: PCWSTR, weight: DWRITE_FONT_WEIGHT, style: DWRITE_FONT_STYLE, size: f32| -> Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(
                    family,
                    None,
                    weight,
                    style,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                if let Ok(sign) = dw.CreateEllipsisTrimmingSign(&f) {
                    let _ = f.SetTrimming(&trim, &sign);
                }
                Ok(f)
            };
        let text = |family: PCWSTR, weight: DWRITE_FONT_WEIGHT, size: f32| styled(family, weight, DWRITE_FONT_STYLE_NORMAL, size);
        let ui = w!("Segoe UI");
        Ok(Fonts {
            title: text(ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 17.0)?,
            body: text(ui, DWRITE_FONT_WEIGHT_NORMAL, 14.0)?,
            small: text(ui, DWRITE_FONT_WEIGHT_NORMAL, 12.0)?,
            small_bold: text(ui, DWRITE_FONT_WEIGHT_BOLD, 12.0)?,
            small_italic: styled(ui, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_ITALIC, 12.0)?,
            menu: text(ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0)?,
            tiny: text(ui, DWRITE_FONT_WEIGHT_NORMAL, 11.0)?,
            big: text(ui, DWRITE_FONT_WEIGHT_LIGHT, 34.0)?,
            icon14: text(icon_family, DWRITE_FONT_WEIGHT_NORMAL, 14.0)?,
            icon18: text(icon_family, DWRITE_FONT_WEIGHT_NORMAL, 18.0)?,
            icon22: text(icon_family, DWRITE_FONT_WEIGHT_NORMAL, 22.0)?,
        })
    }
}

fn font_exists(dw: &IDWriteFactory, family: PCWSTR) -> bool {
    unsafe {
        let mut coll: Option<IDWriteFontCollection> = None;
        if dw.GetSystemFontCollection(&mut coll, false).is_err() {
            return false;
        }
        let Some(coll) = coll else { return false };
        let mut index = 0u32;
        let mut exists = BOOL(0);
        if coll
            .FindFamilyName(family, &mut index, &mut exists)
            .is_err()
        {
            return false;
        }
        exists.as_bool()
    }
}

#[cfg(test)]
mod lost_target_tests {
    use super::*;

    const LOST: Lost = Lost(D2DERR_RECREATE_TARGET);

    /// Runs the decision with a target that fails `bad` times; returns (outcome, draws, recreates).
    fn run(bad: u32, can_recreate: bool) -> (Outcome, u32, u32) {
        let mut c = (0u32, 0u32);
        let out = draw_or_recreate(
            &mut c,
            |c| {
                c.0 += 1;
                if c.0 <= bad { Err(LOST) } else { Ok(()) }
            },
            |c| {
                c.1 += 1;
                can_recreate
            },
        );
        (out, c.0, c.1)
    }

    #[test]
    fn a_good_target_is_never_recreated() {
        assert_eq!(run(0, true), (Outcome::Drawn, 1, 0));
    }

    #[test]
    fn a_lost_target_is_recreated_and_drawn_again_once() {
        assert_eq!(run(1, true), (Outcome::Recreated(LOST), 2, 1));
    }

    #[test]
    fn a_target_that_stays_lost_is_given_up_after_one_try() {
        assert_eq!(run(u32::MAX, true), (Outcome::GaveUp(LOST), 2, 1));
        assert_eq!(run(u32::MAX, false), (Outcome::GaveUp(LOST), 1, 1), "nothing to draw on: no second try");
    }

    #[test]
    fn only_a_lost_target_counts_as_lost() {
        assert!(is_lost(D2DERR_RECREATE_TARGET));
        assert!(is_lost(DXGI_ERROR_DEVICE_REMOVED));
        assert!(is_lost(DXGI_ERROR_DEVICE_RESET));
        assert!(!is_lost(D2DERR_WRONG_RESOURCE_DOMAIN), "a drawing mistake");
    }

    #[test]
    fn recreate_keeps_size_scale_and_opacity_and_draws() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let mut g = Gfx::new(40, 20, 1.25).expect("gfx");
        g.alpha.set(90); // faded by smart hide
        assert!(g.recreate());
        assert_eq!((g.dims, g.scale, g.alpha.get()), ((40, 20), 1.25, 90));
        g.begin_frame(40, 20).unwrap();
        g.fill_rrect(Rect::new(0.0, 0.0, 32.0, 16.0), 0.0, Color::white(1.0));
        g.end_frame().unwrap();
        let (w, h, px) = g.snapshot();
        assert_eq!(px[((h / 2 * w + w / 2) * 4) as usize], 255, "the new target draws");
    }
}
