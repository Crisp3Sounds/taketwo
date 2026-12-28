using System.Runtime.InteropServices;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;
using Windows.Graphics.Capture;
using Windows.Graphics.DirectX;
using Windows.Graphics.DirectX.Direct3D11;
using WinRT;

namespace Taketwo.Win;

public delegate void FrameReader(nint pixels, int stride, int width, int height);

public interface IGrabber : IDisposable
{
    int Width { get; }
    int Height { get; }
    bool Ended { get; }
    /// <summary>Hands over the newest picture. Returns false when nothing changed since the last call.</summary>
    bool Grab(FrameReader read);
}

/// <summary>What to record: a window, or one or more monitors laid out as on the desk.</summary>
public sealed record CaptureTarget(nint Window, IReadOnlyList<MonitorTarget> Monitors, Rect? Area = null)
{
    /// <summary>Part of the desktop, in screen pixels. It may touch more than one monitor.</summary>
    public static CaptureTarget Part(Rect area, IEnumerable<MonitorTarget> all) =>
        new(0, all.Where(m => m.Bounds.Left < area.Right && m.Bounds.Right > area.Left && m.Bounds.Top < area.Bottom && m.Bounds.Bottom > area.Top).ToList(), area);
    public static CaptureTarget Of(WindowTarget w) => new(w.Handle, []);
    public static CaptureTarget Of(params MonitorTarget[] m) => new(0, m);
}

/// <summary>Windows Graphics Capture: works with games, browsers and other GPU-drawn windows, even when covered.</summary>
public sealed unsafe class WgcGrabber : IGrabber
{
    sealed class Source
    {
        public required GraphicsCaptureItem Item; public required Direct3D11CaptureFramePool Pool; public required GraphicsCaptureSession Session;
        public Windows.Graphics.SizeInt32 Size; public int X, Y;
    }

    readonly ID3D11Device device; readonly ID3D11DeviceContext context; readonly IDirect3DDevice winrtDevice;
    readonly List<Source> sources = []; readonly bool window; readonly nint handle;
    ID3D11Texture2D? canvas, staging;
    volatile bool ended;

    public int Width { get; private set; }
    public int Height { get; private set; }
    public bool Ended => ended || (window && !Native.IsWindow(handle));

    public WgcGrabber(CaptureTarget target, bool cursor, int fps)
    {
        RoInitialize(1); // multithreaded; harmless if already done
        if (!GraphicsCaptureSession.IsSupported()) throw new NotSupportedException("Windows Graphics Capture is not available.");
        FeatureLevel[] levels = [FeatureLevel.Level_11_1, FeatureLevel.Level_11_0, FeatureLevel.Level_10_1, FeatureLevel.Level_10_0];
        if (D3D11.D3D11CreateDevice(null, DriverType.Hardware, DeviceCreationFlags.BgraSupport, levels, out ID3D11Device? d).Failure)
            D3D11.D3D11CreateDevice(null, DriverType.Warp, DeviceCreationFlags.BgraSupport, levels, out d).CheckError();
        device = d!; context = device.ImmediateContext;
        try
        {
            using (var mt = device.QueryInterface<ID3D11Multithread>()) mt.SetMultithreadProtected(true);
            using (var dxgi = device.QueryInterface<IDXGIDevice>())
            {
                Marshal.ThrowExceptionForHR(CreateDirect3D11DeviceFromDXGIDevice(dxgi.NativePointer, out var p));
                winrtDevice = MarshalInterface<IDirect3DDevice>.FromAbi(p); Marshal.Release(p);
            }
            handle = target.Window; window = handle != 0;
            if (window)
            {
                Add(CreateItem(target.Window, false), 0, 0, cursor, fps);
                Width = sources[0].Size.Width; Height = sources[0].Size.Height;
            }
            else
            {
                if (target.Monitors.Count == 0) throw new InvalidOperationException("That area is no longer on any screen. Choose it again.");
                var all = target.Area ?? Targets.Union(target.Monitors); Width = all.Width; Height = all.Height;
                foreach (var m in target.Monitors) Add(CreateItem(m.Handle, true), m.Bounds.Left - all.Left, m.Bounds.Top - all.Top, cursor, fps);
            }
            MakeTextures();
            foreach (var s in sources) s.Session.StartCapture();
        }
        catch { Dispose(); throw; }
    }

    void Add(GraphicsCaptureItem item, int x, int y, bool cursor, int fps)
    {
        var size = item.Size;
        if (size.Width < 1 || size.Height < 1) throw new InvalidOperationException("That window has nothing to record.");
        var pool = Direct3D11CaptureFramePool.CreateFreeThreaded(winrtDevice, DirectXPixelFormat.B8G8R8A8UIntNormalized, 3, size);
        var session = pool.CreateCaptureSession(item);
        session.IsCursorCaptureEnabled = cursor;
        try
        {
            if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 20348))
            {
                GraphicsCaptureAccess.RequestAccessAsync(GraphicsCaptureAccessKind.Borderless).AsTask().Wait(2000);
                session.IsBorderRequired = false;
            }
        }
        catch { /* the yellow border stays */ }
        // Windows holds capture to about 60 fps unless told otherwise. The setting exists from Windows 11 24H2.
        try { if (fps > 60 && OperatingSystem.IsWindowsVersionAtLeast(10, 0, 26100)) session.MinUpdateInterval = TimeSpan.FromMilliseconds(1); }
        catch (Exception e) { Log.Write("Frame rate limit: " + e.Message); }
        item.Closed += (_, _) => ended = true;
        sources.Add(new Source { Item = item, Pool = pool, Session = session, Size = size, X = x, Y = y });
    }

    void MakeTextures()
    {
        canvas?.Dispose(); staging?.Dispose();
        var desc = new Texture2DDescription
        {
            Width = (uint)Width, Height = (uint)Height, MipLevels = 1, ArraySize = 1, Format = Vortice.DXGI.Format.B8G8R8A8_UNorm,
            SampleDescription = new SampleDescription(1, 0), Usage = ResourceUsage.Default, BindFlags = BindFlags.RenderTarget,
        };
        canvas = device.CreateTexture2D(desc);
        using (var view = device.CreateRenderTargetView(canvas)) context.ClearRenderTargetView(view, new Vortice.Mathematics.Color4(0, 0, 0, 1));
        desc.Usage = ResourceUsage.Staging; desc.BindFlags = BindFlags.None; desc.CPUAccessFlags = CpuAccessFlags.Read;
        staging = device.CreateTexture2D(desc);
    }

    public bool Grab(FrameReader read)
    {
        var changed = false;
        foreach (var s in sources)
        {
            Direct3D11CaptureFrame? newest = null;
            while (s.Pool.TryGetNextFrame() is { } f) { newest?.Dispose(); newest = f; }
            if (newest is null) continue;
            var size = newest.ContentSize;
            using (newest)
            {
                if (window && size.Width > 0 && size.Height > 0 && (size.Width != Width || size.Height != Height))
                {
                    Width = size.Width; Height = size.Height; MakeTextures();
                }
                using var texture = Texture(newest.Surface);
                var t = texture.Description;
                // A source that starts left of or above the recorded area is cut to the part inside it.
                int cutX = Math.Max(0, -s.X), cutY = Math.Max(0, -s.Y), toX = Math.Max(0, s.X), toY = Math.Max(0, s.Y);
                var w = Math.Min(Math.Min(size.Width, (int)t.Width) - cutX, Width - toX); var h = Math.Min(Math.Min(size.Height, (int)t.Height) - cutY, Height - toY);
                if (w > 0 && h > 0)
                {
                    context.CopySubresourceRegion(canvas!, 0, (uint)toX, (uint)toY, 0, texture, 0, new Vortice.Mathematics.Box(cutX, cutY, 0, cutX + w, cutY + h, 1));
                    changed = true;
                }
            }
            if ((size.Width != s.Size.Width || size.Height != s.Size.Height) && size.Width > 0 && size.Height > 0)
            {
                s.Size = size; s.Pool.Recreate(winrtDevice, DirectXPixelFormat.B8G8R8A8UIntNormalized, 3, size);
            }
        }
        if (!changed) return false;
        context.CopyResource(staging!, canvas!);
        var map = context.Map(staging!, 0, MapMode.Read);
        try { read(map.DataPointer, (int)map.RowPitch, Width, Height); }
        finally { context.Unmap(staging!, 0); }
        return true;
    }

    static ID3D11Texture2D Texture(IDirect3DSurface surface)
    {
        var access = new Guid("A9B3D012-3DF2-4EE3-B8D1-8695F457D3C1"); // IDirect3DDxgiInterfaceAccess
        var unknown = MarshalInspectable<IDirect3DSurface>.FromManaged(surface);
        try
        {
            Marshal.ThrowExceptionForHR(Marshal.QueryInterface(unknown, in access, out var a));
            try
            {
                var iid = new Guid("6f15aaf2-d208-4e89-9ab4-489535d34f9c"); nint result;
                Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<nint, Guid*, nint*, int>)(*(void***)a)[3])(a, &iid, &result));
                return new ID3D11Texture2D(result);
            }
            finally { Marshal.Release(a); }
        }
        finally { Marshal.Release(unknown); }
    }

    static GraphicsCaptureItem CreateItem(nint handle, bool monitor)
    {
        const string name = "Windows.Graphics.Capture.GraphicsCaptureItem";
        Guid interop = new("3628E81B-3CAC-4C60-B7F4-23CE0E0C3356"), item = new("79C3F95B-31F7-4EC2-A464-632EF5D30760");
        Marshal.ThrowExceptionForHR(WindowsCreateString(name, name.Length, out var s));
        try
        {
            Marshal.ThrowExceptionForHR(RoGetActivationFactory(s, in interop, out var factory));
            try
            {
                nint result; // vtable: IUnknown (0-2), CreateForWindow, CreateForMonitor
                Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<nint, nint, Guid*, nint*, int>)(*(void***)factory)[monitor ? 4 : 3])(factory, handle, &item, &result));
                try { return GraphicsCaptureItem.FromAbi(result); } finally { Marshal.Release(result); }
            }
            finally { Marshal.Release(factory); }
        }
        finally { WindowsDeleteString(s); }
    }

    public void Dispose()
    {
        foreach (var s in sources) { try { s.Session.Dispose(); s.Pool.Dispose(); } catch { } }
        sources.Clear(); canvas?.Dispose(); staging?.Dispose(); (winrtDevice as IDisposable)?.Dispose(); context.Dispose(); device.Dispose();
    }

    [DllImport("combase")] static extern int RoInitialize(int type);
    [DllImport("d3d11")] static extern int CreateDirect3D11DeviceFromDXGIDevice(nint dxgi, out nint device);
    [DllImport("combase", CharSet = CharSet.Unicode)] static extern int WindowsCreateString(string s, int length, out nint h);
    [DllImport("combase")] static extern int WindowsDeleteString(nint h);
    [DllImport("combase")] static extern int RoGetActivationFactory(nint name, in Guid iid, out nint factory);
}

/// <summary>Plain screen copy, for PCs where Windows Graphics Capture is unavailable.</summary>
public sealed class GdiGrabber : IGrabber
{
    readonly CaptureTarget target; readonly bool cursor; readonly nint screen; Dib dib; Rect area;

    public int Width => area.Width;
    public int Height => area.Height;
    public bool Ended => target.Window != 0 && !Native.IsWindow(target.Window);

    public GdiGrabber(CaptureTarget target, bool cursor)
    {
        this.target = target; this.cursor = cursor;
        area = Area(); if (area.Width < 1 || area.Height < 1) throw new InvalidOperationException("That window has nothing to record.");
        dib = new Dib(Width, Height); screen = Native.GetDC(0);
    }

    Rect Area() => target.Window != 0 ? Targets.Frame(target.Window) : target.Area ?? Targets.Union(target.Monitors);

    public bool Grab(FrameReader read)
    {
        if (target.Window != 0)
        {
            if (Ended || Native.IsIconic(target.Window)) return false;
            var now = Area(); if (now.Width < 1 || now.Height < 1) return false;
            area = now; if (Width != dib.Width || Height != dib.Height) { dib.Dispose(); dib = new Dib(Width, Height); }
        }
        if (!Native.BitBlt(dib.Dc, 0, 0, Width, Height, screen, area.Left, area.Top, 0x00CC0020 | 0x40000000)) return false;
        if (cursor) DrawCursor();
        Native.GdiFlush();
        read(dib.Bits, Width * 4, Width, Height);
        return true;
    }

    void DrawCursor()
    {
        var c = new Native.CursorInfo { Size = Marshal.SizeOf<Native.CursorInfo>() };
        if (!Native.GetCursorInfo(ref c) || (c.Flags & 1) == 0) return;
        if (!Native.GetIconInfo(c.Cursor, out var i)) { c.Cursor = Native.LoadCursorW(0, 32512); if (!Native.GetIconInfo(c.Cursor, out i)) return; } // plain arrow
        Native.DrawIconEx(dib.Dc, c.Pos.X - area.Left - i.HotX, c.Pos.Y - area.Top - i.HotY, c.Cursor, 0, 0, 0, 0, 3);
        if (i.Mask != 0) Native.DeleteObject(i.Mask);
        if (i.Color != 0) Native.DeleteObject(i.Color);
    }

    public void Dispose() { dib.Dispose(); Native.ReleaseDC(0, screen); }
}
