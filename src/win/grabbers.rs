use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess,
    GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::{IDirect3DDevice, IDirect3DSurface};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CAPTUREBLT, DeleteObject, GdiFlush, GetDC, HDC, HGDIOBJ, HMONITOR, ReleaseDC, SRCCOPY,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, HICON, ICONINFO,
    IDC_ARROW, IsIconic, IsWindow, LoadCursorW,
};
use windows::core::Interface;

use super::log::Log;
use super::native::{Dib, Rect, windows_build_number};
use super::targets::{MonitorTarget, Targets, WindowTarget};

pub trait Grabber {
    fn width(&self) -> i32;
    fn height(&self) -> i32;
    fn ended(&self) -> bool;
    fn kind_name(&self) -> &'static str;
    /// Hands over the newest picture `(pixels, stride, width, height)`.
    /// Returns `false` when nothing changed since the last call.
    fn grab(&mut self, read: &mut dyn FnMut(*const u8, usize, i32, i32)) -> bool;
}

/// What to record: a window, or one or more monitors laid out as on the desk.
#[derive(Debug, Clone)]
pub struct CaptureTarget {
    pub window: isize,
    pub monitors: Vec<MonitorTarget>,
    pub area: Option<Rect>,
}

impl CaptureTarget {
    /// Part of the desktop, in screen pixels. It may touch more than one monitor.
    pub fn part(area: Rect, all: &[MonitorTarget]) -> Self {
        let monitors = all
            .iter()
            .filter(|m| {
                m.bounds.left < area.right
                    && m.bounds.right > area.left
                    && m.bounds.top < area.bottom
                    && m.bounds.bottom > area.top
            })
            .cloned()
            .collect();
        Self {
            window: 0,
            monitors,
            area: Some(area),
        }
    }

    pub fn of_window(w: &WindowTarget) -> Self {
        Self {
            window: w.handle,
            monitors: Vec::new(),
            area: None,
        }
    }

    pub fn of_monitors(monitors: Vec<MonitorTarget>) -> Self {
        Self {
            window: 0,
            monitors,
            area: None,
        }
    }
}

struct WgcSource {
    _item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    x: i32,
    y: i32,
}

/// Windows Graphics Capture: works with games, browsers and other GPU-drawn windows, even when covered.
pub struct WgcGrabber {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    sources: Vec<WgcSource>,
    is_window: bool,
    handle: isize,
    canvas: Option<ID3D11Texture2D>,
    staging: Option<ID3D11Texture2D>,
    width: i32,
    height: i32,
    ended: Arc<AtomicBool>,
}

impl WgcGrabber {
    pub fn new(target: &CaptureTarget, cursor: bool, fps: i32) -> Result<Self, String> {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let supported = GraphicsCaptureSession::IsSupported().unwrap_or(false);
        if !supported {
            return Err("Windows Graphics Capture is not available.".to_string());
        }

        let levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let mut d3d_device: Option<ID3D11Device> = None;
        let mut d3d_context: Option<ID3D11DeviceContext> = None;
        unsafe {
            let hr = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            );
            if hr.is_err() {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut d3d_device),
                    None,
                    Some(&mut d3d_context),
                )
                .map_err(|e| format!("Direct3D 11 device creation failed: {e}"))?;
            }
        }
        let device = d3d_device.ok_or("No Direct3D 11 device")?;
        let context = d3d_context.ok_or("No Direct3D 11 context")?;

        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let dxgi: IDXGIDevice = device
            .cast()
            .map_err(|e| format!("DXGI device cast failed: {e}"))?;
        let inspectable = unsafe {
            CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
                .map_err(|e| format!("WinRT D3D11 device failed: {e}"))?
        };
        let winrt_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| format!("IDirect3DDevice cast failed: {e}"))?;

        let handle = target.window;
        let is_window = handle != 0;
        let ended = Arc::new(AtomicBool::new(false));

        let mut grabber = Self {
            device,
            context,
            winrt_device,
            sources: Vec::new(),
            is_window,
            handle,
            canvas: None,
            staging: None,
            width: 0,
            height: 0,
            ended,
        };

        if is_window {
            let item = create_capture_item(handle, false)?;
            grabber.add_source(item, 0, 0, cursor, fps)?;
            grabber.width = grabber.sources[0].size.Width;
            grabber.height = grabber.sources[0].size.Height;
        } else {
            if target.monitors.is_empty() {
                return Err("That area is no longer on any screen. Choose it again.".to_string());
            }
            let all = target
                .area
                .unwrap_or_else(|| Targets::union(&target.monitors));
            grabber.width = all.width();
            grabber.height = all.height();
            for m in &target.monitors {
                let item = create_capture_item(m.handle, true)?;
                grabber.add_source(
                    item,
                    m.bounds.left - all.left,
                    m.bounds.top - all.top,
                    cursor,
                    fps,
                )?;
            }
        }

        grabber.make_textures()?;
        for s in &grabber.sources {
            s.session
                .StartCapture()
                .map_err(|e| format!("StartCapture failed: {e}"))?;
        }

        Ok(grabber)
    }

    fn add_source(
        &mut self,
        item: GraphicsCaptureItem,
        x: i32,
        y: i32,
        cursor: bool,
        fps: i32,
    ) -> Result<(), String> {
        let size = item.Size().map_err(|e| e.to_string())?;
        if size.Width < 1 || size.Height < 1 {
            return Err("That window has nothing to record.".to_string());
        }

        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &self.winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            3,
            size,
        )
        .map_err(|e| format!("CreateFreeThreaded failed: {e}"))?;

        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|e| format!("CreateCaptureSession failed: {e}"))?;
        let _ = session.SetIsCursorCaptureEnabled(cursor);

        let build = windows_build_number();
        if build >= 20348 {
            if let Ok(op) =
                GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
            {
                let _ = op.get();
            }
            let _ = session.SetIsBorderRequired(false);
        }

        // Windows holds capture to ~60 fps unless told otherwise (Windows 11 24H2 build 26100+).
        if fps > 60 && build >= 26100 {
            // 1 millisecond = 10,000 ticks of 100ns
            if let Err(e) = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000 }) {
                Log::write(format!("Frame rate limit: {e}"));
            }
        }

        let ended_flag = Arc::clone(&self.ended);
        let _ = item.Closed(&TypedEventHandler::new(
            move |_: &Option<GraphicsCaptureItem>, _| {
                ended_flag.store(true, Ordering::Relaxed);
                Ok(())
            },
        ));

        self.sources.push(WgcSource {
            _item: item,
            pool,
            session,
            size,
            x,
            y,
        });
        Ok(())
    }

    fn make_textures(&mut self) -> Result<(), String> {
        self.canvas = None;
        self.staging = None;

        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: self.width.max(1) as u32,
            Height: self.height.max(1) as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };

        unsafe {
            // A single source can be copied straight into the staging texture. Only
            // multi-monitor layouts need the extra full-size canvas for compositing,
            // which saves one full-frame texture (~20 MB at 3440x1440) in the common case.
            if self.sources.len() > 1 {
                let mut canvas_tex: Option<ID3D11Texture2D> = None;
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut canvas_tex))
                    .map_err(|e| format!("CreateTexture2D canvas failed: {e}"))?;
                let canvas = canvas_tex.ok_or("Missing canvas texture")?;

                let mut rtv: Option<ID3D11RenderTargetView> = None;
                if self
                    .device
                    .CreateRenderTargetView(&canvas, None, Some(&mut rtv))
                    .is_ok()
                {
                    if let Some(view) = rtv {
                        self.context
                            .ClearRenderTargetView(&view, &[0.0, 0.0, 0.0, 1.0]);
                    }
                }
                self.canvas = Some(canvas);
            }

            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut staging_tex: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut staging_tex))
                .map_err(|e| format!("CreateTexture2D staging failed: {e}"))?;
            let staging = staging_tex.ok_or("Missing staging texture")?;
            self.staging = Some(staging);
        }
        Ok(())
    }
}

impl Grabber for WgcGrabber {
    fn width(&self) -> i32 {
        self.width
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
            || (self.is_window && !unsafe { IsWindow(HWND(self.handle as *mut _)).as_bool() })
    }

    fn kind_name(&self) -> &'static str {
        "WgcGrabber"
    }

    fn grab(&mut self, read: &mut dyn FnMut(*const u8, usize, i32, i32)) -> bool {
        let mut changed = false;
        let mut resize_to: Option<(i32, i32)> = None;

        for idx in 0..self.sources.len() {
            let mut newest: Option<Direct3D11CaptureFrame> = None;
            while let Ok(frame) = self.sources[idx].pool.TryGetNextFrame() {
                if let Some(prev) = newest.take() {
                    let _ = prev.Close();
                }
                newest = Some(frame);
            }
            let Some(frame) = newest else {
                continue;
            };
            let Ok(size) = frame.ContentSize() else {
                let _ = frame.Close();
                continue;
            };

            if self.is_window
                && size.Width > 0
                && size.Height > 0
                && (size.Width != self.width || size.Height != self.height)
            {
                resize_to = Some((size.Width, size.Height));
            }

            if let Some((nw, nh)) = resize_to.take() {
                self.width = nw;
                self.height = nh;
                if self.make_textures().is_err() {
                    let _ = frame.Close();
                    return false;
                }
            }

            if let Ok(surface) = frame.Surface() {
                if let Ok(texture) = surface_to_texture(&surface) {
                    let mut t_desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe {
                        texture.GetDesc(&mut t_desc);
                    }
                    let sx = self.sources[idx].x;
                    let sy = self.sources[idx].y;
                    let cut_x = (-sx).max(0);
                    let cut_y = (-sy).max(0);
                    let to_x = sx.max(0);
                    let to_y = sy.max(0);
                    let w = (size.Width.min(t_desc.Width as i32) - cut_x).min(self.width - to_x);
                    let h = (size.Height.min(t_desc.Height as i32) - cut_y).min(self.height - to_y);
                    if w > 0 && h > 0 {
                        let single = self.sources.len() == 1;
                        let dest = if single {
                            self.staging.as_ref()
                        } else {
                            self.canvas.as_ref()
                        };
                        if let Some(dest_tex) = dest {
                            let src_box = D3D11_BOX {
                                left: cut_x as u32,
                                top: cut_y as u32,
                                front: 0,
                                right: (cut_x + w) as u32,
                                bottom: (cut_y + h) as u32,
                                back: 1,
                            };
                            let (dst_x, dst_y) = if single { (0, 0) } else { (to_x, to_y) };
                            unsafe {
                                self.context.CopySubresourceRegion(
                                    dest_tex,
                                    0,
                                    dst_x as u32,
                                    dst_y as u32,
                                    0,
                                    &texture,
                                    0,
                                    Some(&src_box),
                                );
                            }
                            changed = true;
                        }
                    }
                }
            }
            let _ = frame.Close();

            let s = &mut self.sources[idx];
            if (size.Width != s.size.Width || size.Height != s.size.Height)
                && size.Width > 0
                && size.Height > 0
            {
                s.size = size;
                let _ = s.pool.Recreate(
                    &self.winrt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    3,
                    size,
                );
            }
        }

        if !changed {
            return false;
        }

        let Some(staging) = &self.staging else {
            return false;
        };

        unsafe {
            if self.sources.len() > 1 {
                let Some(canvas) = &self.canvas else {
                    return false;
                };
                self.context.CopyResource(staging, canvas);
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if self
                .context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .is_err()
            {
                return false;
            }
            read(
                mapped.pData as *const u8,
                mapped.RowPitch as usize,
                self.width,
                self.height,
            );
            self.context.Unmap(staging, 0);
        }
        true
    }
}

impl Drop for WgcGrabber {
    fn drop(&mut self) {
        for s in self.sources.drain(..) {
            let _ = s.session.Close();
            let _ = s.pool.Close();
        }
    }
}

fn surface_to_texture(surface: &IDirect3DSurface) -> Result<ID3D11Texture2D, String> {
    let access: IDirect3DDxgiInterfaceAccess = surface
        .cast()
        .map_err(|e| format!("DxgiInterfaceAccess cast failed: {e}"))?;
    unsafe {
        access
            .GetInterface::<ID3D11Texture2D>()
            .map_err(|e| format!("GetInterface ID3D11Texture2D failed: {e}"))
    }
}

fn create_capture_item(handle: isize, monitor: bool) -> Result<GraphicsCaptureItem, String> {
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| format!("GraphicsCaptureItem factory failed: {e}"))?;
    unsafe {
        if monitor {
            interop
                .CreateForMonitor(HMONITOR(handle as *mut _))
                .map_err(|e| format!("CreateForMonitor failed: {e}"))
        } else {
            interop
                .CreateForWindow(HWND(handle as *mut _))
                .map_err(|e| format!("CreateForWindow failed: {e}"))
        }
    }
}

/// Plain screen copy, for PCs where Windows Graphics Capture is unavailable.
pub struct GdiGrabber {
    target: CaptureTarget,
    cursor: bool,
    screen: HDC,
    dib: Dib,
    area: Rect,
}

impl GdiGrabber {
    pub fn new(target: &CaptureTarget, cursor: bool) -> Result<Self, String> {
        let area = Self::calc_area(target);
        if area.width() < 1 || area.height() < 1 {
            return Err("That window has nothing to record.".to_string());
        }
        let dib = Dib::new(area.width(), area.height())?;
        let screen = unsafe { GetDC(HWND::default()) };
        Ok(Self {
            target: target.clone(),
            cursor,
            screen,
            dib,
            area,
        })
    }

    fn calc_area(target: &CaptureTarget) -> Rect {
        if target.window != 0 {
            Targets::frame(target.window)
        } else {
            target
                .area
                .unwrap_or_else(|| Targets::union(&target.monitors))
        }
    }

    fn draw_cursor(&self) {
        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_err() || (ci.flags.0 & CURSOR_SHOWING.0) == 0 {
                return;
            }
            let mut ii = ICONINFO::default();
            if GetIconInfo(HICON(ci.hCursor.0), &mut ii).is_err() {
                let Ok(arrow) = LoadCursorW(None, IDC_ARROW) else {
                    return;
                };
                ci.hCursor = arrow;
                if GetIconInfo(HICON(ci.hCursor.0), &mut ii).is_err() {
                    return;
                }
            }
            let _ = DrawIconEx(
                self.dib.dc,
                ci.ptScreenPos.x - self.area.left - ii.xHotspot as i32,
                ci.ptScreenPos.y - self.area.top - ii.yHotspot as i32,
                HICON(ci.hCursor.0),
                0,
                0,
                0,
                None,
                DI_NORMAL,
            );
            if !ii.hbmMask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
            }
            if !ii.hbmColor.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
            }
        }
    }
}

impl Grabber for GdiGrabber {
    fn width(&self) -> i32 {
        self.area.width()
    }

    fn height(&self) -> i32 {
        self.area.height()
    }

    fn ended(&self) -> bool {
        self.target.window != 0
            && !unsafe { IsWindow(HWND(self.target.window as *mut _)).as_bool() }
    }

    fn kind_name(&self) -> &'static str {
        "GdiGrabber"
    }

    fn grab(&mut self, read: &mut dyn FnMut(*const u8, usize, i32, i32)) -> bool {
        if self.target.window != 0 {
            if self.ended() || unsafe { IsIconic(HWND(self.target.window as *mut _)).as_bool() } {
                return false;
            }
            let now = Self::calc_area(&self.target);
            if now.width() < 1 || now.height() < 1 {
                return false;
            }
            self.area = now;
            if self.area.width() != self.dib.width || self.area.height() != self.dib.height {
                let Ok(new_dib) = Dib::new(self.area.width(), self.area.height()) else {
                    return false;
                };
                self.dib = new_dib;
            }
        }

        unsafe {
            if BitBlt(
                self.dib.dc,
                0,
                0,
                self.area.width(),
                self.area.height(),
                self.screen,
                self.area.left,
                self.area.top,
                SRCCOPY | CAPTUREBLT,
            )
            .is_err()
            {
                return false;
            }
            if self.cursor {
                self.draw_cursor();
            }
            let _ = GdiFlush();
        }
        let w = self.area.width();
        let h = self.area.height();
        read(self.dib.bits as *const u8, (w * 4) as usize, w, h);
        true
    }
}

impl Drop for GdiGrabber {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(HWND::default(), self.screen);
        }
    }
}
