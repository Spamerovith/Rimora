//! Direct3D 11 (шейдер пузыря) + Direct2D/DirectWrite (интерфейс) + DirectComposition
//! (окно произвольной формы). Объект целиком уничтожается, когда окно спрятано.

use crate::sys::ICON;
use crate::theme::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use windows::core::{w, Interface, Result, PCWSTR};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows_numerics::{Matrix3x2, Vector2};

pub const MAX_ITEMS: usize = 40;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Scene {
    pub win: [f32; 2],
    pub scale: f32,
    pub time: f32,
    pub bc: [f32; 2],
    pub br: f32,
    pub wob: f32,
    pub mouse: [f32; 2],
    pub bulge: f32,
    pub ripple: f32,
    pub used: f32,
    pub cached: f32,
    pub thr: f32,
    pub load: f32,
    pub spin: f32,
    pub busy: f32,
    pub flash: f32,
    pub count: f32,
    pub ext: [f32; 4],
    pub item: [[f32; 4]; MAX_ITEMS],
    pub icol: [[f32; 4]; MAX_ITEMS],
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn grow(&self, d: f32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Gfx {
    ctx: ID3D11DeviceContext,
    swap: IDXGISwapChain1,
    rtv: ID3D11RenderTargetView,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    dc: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    dw: IDWriteFactory,
    formats: HashMap<Style, IDWriteTextFormat>,
    tnum: IDWriteTypography,
    icons: RefCell<HashMap<String, ID2D1Bitmap1>>,
    _comp: (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual),
    pub px: u32,
    pub scale: f32,
    /// Общая непрозрачность текущего экрана.
    pub alpha: Cell<f32>,
}

fn has_font(dw: &IDWriteFactory, name: PCWSTR) -> bool {
    unsafe {
        let mut col = None;
        if dw.GetSystemFontCollection(&mut col, false).is_err() {
            return false;
        }
        let (mut i, mut ok) = (0u32, windows::core::BOOL(0));
        col.is_some_and(|c| c.FindFamilyName(name, &mut i, &mut ok).is_ok() && ok.as_bool())
    }
}

impl Gfx {
    pub fn new(hwnd: HWND, px: u32) -> Result<Gfx> {
        unsafe {
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
            let (mut dev, mut ctx) = (None, None);
            let mut make = |kind| {
                D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE::default(),
                    flags,
                    Some(&[D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    Some(&mut ctx),
                )
            };
            make(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| make(D3D_DRIVER_TYPE_WARP))?;
            let dev: ID3D11Device = dev.unwrap();
            let ctx: ID3D11DeviceContext = ctx.unwrap();
            let dxgi: IDXGIDevice1 = dev.cast()?;
            let _ = dxgi.SetMaximumFrameLatency(1);
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;

            let swap = factory.CreateSwapChainForComposition(
                &dev,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: px,
                    Height: px,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    ..Default::default()
                },
                None,
            )?;

            let comp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = comp.CreateTargetForHwnd(hwnd, true)?;
            let visual = comp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            comp.Commit()?;

            let back: ID3D11Texture2D = swap.GetBuffer(0)?;
            let mut rtv = None;
            dev.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            let (mut vs, mut ps, mut cb) = (None, None, None);
            dev.CreateVertexShader(include_bytes!("../assets/vs.cso"), None, Some(&mut vs))?;
            dev.CreatePixelShader(include_bytes!("../assets/ps.cso"), None, Some(&mut ps))?;
            dev.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: size_of::<Scene>() as u32,
                    Usage: D3D11_USAGE_DYNAMIC,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut cb),
            )?;

            let d2f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = d2f.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let scale = px as f32 / W;
            let surface: IDXGISurface = back.cast()?;
            let bmp = dc.CreateBitmapFromDxgiSurface(
                &surface,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: pixel_format(),
                    dpiX: 96.0 * scale,
                    dpiY: 96.0 * scale,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                }),
            )?;
            dc.SetTarget(&bmp);
            dc.SetDpi(96.0 * scale, 96.0 * scale);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = dc.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;

            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let variable = has_font(&dw, w!("Segoe UI Variable Text"));
            let fluent = has_font(&dw, w!("Segoe Fluent Icons"));
            let mut formats = HashMap::new();
            for (st, size, weight) in STYLES {
                let family = match st {
                    Style::Icon | Style::IconSmall if fluent => w!("Segoe Fluent Icons"),
                    Style::Icon | Style::IconSmall => w!("Segoe MDL2 Assets"),
                    Style::Hero if variable => w!("Segoe UI Variable Display"),
                    _ if variable => w!("Segoe UI Variable Text"),
                    _ => w!("Segoe UI"),
                };
                let f = dw.CreateTextFormat(
                    family,
                    None,
                    DWRITE_FONT_WEIGHT(weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("ru-ru"),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                if !matches!(st, Style::Icon | Style::IconSmall) {
                    let sign = dw.CreateEllipsisTrimmingSign(&f)?;
                    f.SetTrimming(
                        &DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() },
                        &sign,
                    )?;
                }
                formats.insert(st, f);
            }
            let tnum = dw.CreateTypography()?;
            tnum.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;

            Ok(Gfx {
                ctx,
                swap,
                rtv: rtv.unwrap(),
                vs: vs.unwrap(),
                ps: ps.unwrap(),
                cb: cb.unwrap(),
                dc,
                brush,
                dw,
                formats,
                tnum,
                icons: RefCell::default(),
                _comp: (comp, target, visual),
                px,
                scale,
                alpha: Cell::new(1.0),
            })
        }
    }

    pub fn begin(&self, scene: &Scene) -> Result<()> {
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut m))?;
            std::ptr::copy_nonoverlapping(scene, m.pData as *mut Scene, 1);
            self.ctx.Unmap(&self.cb, 0);
            let vp = D3D11_VIEWPORT {
                Width: self.px as f32,
                Height: self.px as f32,
                MaxDepth: 1.0,
                ..Default::default()
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            self.ctx.IASetInputLayout(None);
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps, None);
            self.ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            self.ctx.OMSetBlendState(None, None, u32::MAX);
            self.ctx.Draw(3, 0);
            self.ctx.OMSetRenderTargets(None, None);
            self.dc.BeginDraw();
            self.alpha.set(1.0);
            Ok(())
        }
    }

    pub fn end(&self, interval: u32) -> Result<()> {
        unsafe {
            self.dc.EndDraw(None, None)?;
            self.swap.Present(interval, DXGI_PRESENT(0)).ok()
        }
    }

    fn color(&self, c: Rgb, a: f32) {
        let k = D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: (a * self.alpha.get()).clamp(0.0, 1.0) };
        unsafe { self.brush.SetColor(&k) }
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Rgb, a: f32) {
        self.color(c, a);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.dc.FillRoundedRectangle(&rr, &self.brush) }
    }

    pub fn stroke(&self, r: Rect, radius: f32, c: Rgb, a: f32, width: f32) {
        self.color(c, a);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.dc.DrawRoundedRectangle(&rr, &self.brush, width, None) }
    }

    pub fn scale_about(&self, x: f32, y: f32, s: f32) {
        let m = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: x * (1.0 - s), M32: y * (1.0 - s) };
        unsafe { self.dc.SetTransform(&m) }
    }

    pub fn reset(&self) {
        unsafe { self.dc.SetTransform(&Matrix3x2::identity()) }
    }

    pub fn clip(&self, r: Rect) {
        unsafe { self.dc.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) }
    }

    pub fn unclip(&self) {
        unsafe { self.dc.PopAxisAlignedClip() }
    }

    fn layout(&self, s: &str, st: Style, w: f32, h: f32) -> Result<IDWriteTextLayout> {
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let l = self.dw.CreateTextLayout(&u, &self.formats[&st], w.max(1.0), h.max(1.0))?;
            if !matches!(st, Style::Icon | Style::IconSmall) {
                l.SetTypography(&self.tnum, DWRITE_TEXT_RANGE { startPosition: 0, length: u.len() as u32 })?;
            }
            Ok(l)
        }
    }

    pub fn text(&self, s: &str, r: Rect, st: Style, c: Rgb, a: f32, al: Align) {
        let Ok(l) = self.layout(s, st, r.w, r.h) else { return };
        self.color(c, a);
        unsafe {
            let _ = l.SetTextAlignment(match al {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            self.dc.DrawTextLayout(Vector2 { X: r.x, Y: r.y }, &l, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    pub fn measure(&self, s: &str, st: Style) -> f32 {
        let mut m = DWRITE_TEXT_METRICS::default();
        match self.layout(s, st, 4000.0, 100.0) {
            Ok(l) if unsafe { l.GetMetrics(&mut m) }.is_ok() => m.widthIncludingTrailingWhitespace.ceil(),
            _ => 0.0,
        }
    }

    /// Рисует значок программы; растр создаётся один раз.
    pub fn app_icon(&self, key: &str, px: &[u8], x: f32, y: f32, size: f32, a: f32) {
        let mut cache = self.icons.borrow_mut();
        if !cache.contains_key(key) {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: pixel_format(),
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let sz = D2D_SIZE_U { width: ICON as u32, height: ICON as u32 };
            let made = unsafe { self.dc.CreateBitmap(sz, Some(px.as_ptr() as *const _), ICON as u32 * 4, &props) };
            let Ok(b) = made else { return };
            cache.insert(key.to_string(), b);
        }
        let dst = Rect::new(x - size / 2.0, y - size / 2.0, size, size).d2d();
        unsafe {
            self.dc.DrawBitmap(
                &cache[key],
                Some(&dst),
                a * self.alpha.get(),
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            );
        }
    }
}

fn pixel_format() -> D2D1_PIXEL_FORMAT {
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }
}
