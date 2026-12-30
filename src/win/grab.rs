//! Taking pictures of the screen, in two ways.

use super::{
    Handle, Problem, Result, log,
    targets::{self, Dib, Rect, Target},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use taketwo_core::pixels::Bgra;
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{Common::*, IDXGIDevice},
            Gdi::*,
        },
        System::{
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
            },
        },
        UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, HCURSOR, ICONINFO, IDC_ARROW, LoadCursorW},
    },
    core::Interface,
};

pub trait Grabber {
    fn size(&self) -> (usize, usize);
    /// True once the thing being recorded is gone.
    fn ended(&self) -> bool;
    /// Hands over the newest picture. Returns false when nothing changed since the last call.
    fn grab(&mut self, read: &mut dyn FnMut(Bgra)) -> Result<bool>;
    fn name(&self) -> &'static str;
}

struct Source {
    item: GraphicsCaptureItem,
    closed: i64,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    x: i32,
    y: i32,
}

/// Windows Graphics Capture: works with games, browsers and other GPU-drawn windows, even when covered.
pub struct Wgc {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    direct: IDirect3DDevice,
    sources: Vec<Source>,
    window: Option<Handle>,
    canvas: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    width: i32,
    height: i32,
    ended: Arc<AtomicBool>,
}

fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0];
    let create = |kind| {
        let (mut device, mut context) = (None, None);
        unsafe { D3D11CreateDevice(None, kind, Default::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&levels), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)) }?;
        device.zip(context).ok_or_else(windows::core::Error::empty)
    };
    Ok(create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| create(D3D_DRIVER_TYPE_WARP))?)
}

fn textures(device: &ID3D11Device, context: &ID3D11DeviceContext, width: i32, height: i32) -> Result<(ID3D11Texture2D, ID3D11Texture2D)> {
    let mut desc = D3D11_TEXTURE2D_DESC {
        Width: width as u32,
        Height: height as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    unsafe {
        let (mut canvas, mut view, mut staging) = (None, None, None);
        device.CreateTexture2D(&desc, None, Some(&mut canvas))?;
        let canvas: ID3D11Texture2D = canvas.ok_or("No memory for the picture.")?;
        device.CreateRenderTargetView(&canvas, None, Some(&mut view))?;
        if let Some(v) = &view {
            context.ClearRenderTargetView(v, &[0.0, 0.0, 0.0, 1.0]);
        }
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        Ok((canvas, staging.ok_or("No memory for the picture.")?))
    }
}

impl Wgc {
    pub fn new(target: &Target, cursor: bool, fps: u32) -> Result<Self> {
        if !GraphicsCaptureSession::IsSupported()? {
            return Err("Windows Graphics Capture is not available.".into());
        }
        let (device, context) = create_device()?;
        unsafe {
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let direct: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let ended = Arc::new(AtomicBool::new(false));
            let mut sources = Vec::new();
            let mut add = |item: GraphicsCaptureItem, x, y| -> Result<SizeInt32> {
                let s = open(item, &direct, x, y, cursor, fps, &ended)?;
                let size = s.size;
                sources.push(s);
                Ok(size)
            };
            let (window, width, height) = match target {
                Target::Window(w) => {
                    let size = add(interop.CreateForWindow(w.window())?, 0, 0)?;
                    (Some(*w), size.Width, size.Height)
                }
                Target::Monitors(all) => {
                    if all.is_empty() {
                        return Err("That screen is no longer connected.".into());
                    }
                    let whole = targets::union(all);
                    for m in all {
                        add(interop.CreateForMonitor(m.handle.monitor())?, m.bounds.left - whole.left, m.bounds.top - whole.top)?;
                    }
                    (None, whole.width(), whole.height())
                }
            };
            let (canvas, staging) = textures(&device, &context, width, height)?;
            let me = Self { device, context, direct, sources, window, canvas, staging, width, height, ended };
            for s in &me.sources {
                s.session.StartCapture()?;
            }
            Ok(me)
        }
    }
}

fn open(item: GraphicsCaptureItem, direct: &IDirect3DDevice, x: i32, y: i32, cursor: bool, fps: u32, ended: &Arc<AtomicBool>) -> Result<Source> {
    let size = item.Size()?;
    if size.Width < 1 || size.Height < 1 {
        return Err("That window has nothing to record.".into());
    }
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(direct, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)?;
    let session = pool.CreateCaptureSession(&item)?;
    session.SetIsCursorCaptureEnabled(cursor)?;
    // Without the yellow border where Windows allows that. Older versions simply keep it.
    if let Ok(asked) = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless) {
        let _ = asked.join();
        let _ = session.SetIsBorderRequired(false);
    }
    if fps > 60 {
        // Windows holds capture to about 60 fps unless told otherwise. The setting exists from Windows 11 24H2.
        if let Err(e) = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000 }) {
            log::write(format_args!("Frame rate limit: {}", e.message()));
        }
    }
    let flag = ended.clone();
    let closed = item.Closed(&TypedEventHandler::new(move |_, _| {
        flag.store(true, Ordering::Relaxed);
        Ok(())
    }))?;
    Ok(Source { item, closed, pool, session, size, x, y })
}

impl Grabber for Wgc {
    fn size(&self) -> (usize, usize) {
        (self.width as usize, self.height as usize)
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed) || self.window.is_some_and(|w| !targets::exists(w))
    }

    fn grab(&mut self, read: &mut dyn FnMut(Bgra)) -> Result<bool> {
        let mut changed = false;
        for s in &mut self.sources {
            let mut newest = None;
            while let Ok(f) = s.pool.TryGetNextFrame() {
                if let Some(old) = newest.replace(f) {
                    let _ = Direct3D11CaptureFrame::Close(&old);
                }
            }
            let Some(frame) = newest else { continue };
            let size = frame.ContentSize()?;
            if self.window.is_some() && size.Width > 0 && size.Height > 0 && (size.Width, size.Height) != (self.width, self.height) {
                (self.width, self.height) = (size.Width, size.Height);
                (self.canvas, self.staging) = textures(&self.device, &self.context, self.width, self.height)?;
            }
            unsafe {
                let texture: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
                let mut t = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut t);
                let w = size.Width.min(t.Width as i32).min(self.width - s.x);
                let h = size.Height.min(t.Height as i32).min(self.height - s.y);
                if w > 0 && h > 0 {
                    let part = D3D11_BOX { left: 0, top: 0, front: 0, right: w as u32, bottom: h as u32, back: 1 };
                    self.context.CopySubresourceRegion(&self.canvas, 0, s.x as u32, s.y as u32, 0, &texture, 0, Some(&part));
                    changed = true;
                }
            }
            frame.Close()?;
            if size != s.size && size.Width > 0 && size.Height > 0 {
                s.size = size;
                s.pool.Recreate(&self.direct, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)?;
            }
        }
        if !changed {
            return Ok(false);
        }
        unsafe {
            self.context.CopyResource(&self.staging, &self.canvas);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let (width, height, stride) = (self.width as usize, self.height as usize, map.RowPitch as usize);
            let data = std::slice::from_raw_parts(map.pData.cast::<u8>(), stride * (height - 1) + width * 4);
            read(Bgra { data, stride, width, height });
            self.context.Unmap(&self.staging, 0);
        }
        Ok(true)
    }

    fn name(&self) -> &'static str {
        "graphics capture"
    }
}

impl Drop for Wgc {
    fn drop(&mut self) {
        for s in &self.sources {
            let _ = s.item.RemoveClosed(s.closed);
            let _ = s.session.Close();
            let _ = s.pool.Close();
        }
    }
}

/// Plain screen copy, for PCs where Windows Graphics Capture is unavailable.
pub struct Gdi {
    target: Target,
    cursor: bool,
    dib: Dib,
    area: Rect,
}

fn area(target: &Target) -> Rect {
    match target {
        Target::Window(w) => targets::frame(*w),
        Target::Monitors(all) => targets::union(all),
    }
}

impl Gdi {
    pub fn new(target: &Target, cursor: bool) -> Result<Self> {
        let area = area(target);
        if area.width() < 1 || area.height() < 1 {
            return Err("That window has nothing to record.".into());
        }
        let dib = Dib::new(area.width(), area.height()).map_err(Problem::from)?;
        Ok(Self { target: target.clone(), cursor, dib, area })
    }

    fn draw_cursor(&self) {
        unsafe {
            let mut c = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
            if GetCursorInfo(&mut c).is_err() || c.flags.0 & CURSOR_SHOWING.0 == 0 {
                return;
            }
            let info = |h: HCURSOR| {
                let mut i = ICONINFO::default();
                GetIconInfo(h.into(), &mut i).ok().map(|()| (h, i))
            };
            let Some((shape, i)) = info(c.hCursor).or_else(|| info(LoadCursorW(None, IDC_ARROW).ok()?)) else { return };
            let (x, y) = (c.ptScreenPos.x - self.area.left - i.xHotspot as i32, c.ptScreenPos.y - self.area.top - i.yHotspot as i32);
            let _ = DrawIconEx(self.dib.dc, x, y, shape.into(), 0, 0, 0, None, DI_NORMAL);
            for b in [i.hbmMask, i.hbmColor] {
                if !b.is_invalid() {
                    let _ = DeleteObject(b.into());
                }
            }
        }
    }
}

impl Grabber for Gdi {
    fn size(&self) -> (usize, usize) {
        (self.area.width() as usize, self.area.height() as usize)
    }

    fn ended(&self) -> bool {
        matches!(self.target, Target::Window(w) if !targets::exists(w))
    }

    fn grab(&mut self, read: &mut dyn FnMut(Bgra)) -> Result<bool> {
        if let Target::Window(w) = self.target {
            let now = area(&self.target);
            if self.ended() || targets::minimized(w) || now.width() < 1 || now.height() < 1 {
                return Ok(false);
            }
            self.area = now;
            if (now.width(), now.height()) != (self.dib.width, self.dib.height) {
                self.dib = Dib::new(now.width(), now.height())?;
            }
        }
        unsafe {
            let screen = GetDC(None);
            let copied = BitBlt(self.dib.dc, 0, 0, self.dib.width, self.dib.height, Some(screen), self.area.left, self.area.top, SRCCOPY | CAPTUREBLT);
            ReleaseDC(None, screen);
            if copied.is_err() {
                return Ok(false);
            }
        }
        if self.cursor {
            self.draw_cursor();
        }
        let (width, height) = self.size();
        read(Bgra { data: self.dib.pixels(), stride: width * 4, width, height });
        Ok(true)
    }

    fn name(&self) -> &'static str {
        "screen copy"
    }
}
