using System.Diagnostics;
using System.Text;

namespace Taketwo.Win;

public sealed record MonitorTarget(nint Handle, Rect Bounds, bool Primary, int Number, int Hertz)
{
    public string Label => $"Monitor {Number}";
}

public sealed record WindowTarget(nint Handle, string Title, string App);

public static class Targets
{
    public static List<MonitorTarget> Monitors()
    {
        var found = new List<(nint h, Native.MonitorInfo i)>();
        Native.EnumDisplayMonitors(0, 0, (nint h, nint _, ref Rect _, nint _) =>
        {
            var i = new Native.MonitorInfo { Size = System.Runtime.InteropServices.Marshal.SizeOf<Native.MonitorInfo>() };
            if (Native.GetMonitorInfoW(h, ref i)) found.Add((h, i));
            return true;
        }, 0);
        return found.OrderBy(f => f.i.Monitor.Left).ThenBy(f => f.i.Monitor.Top)
            .Select((f, n) => new MonitorTarget(f.h, f.i.Monitor, (f.i.Flags & 1) != 0, n + 1, Hertz(f.i.Device))).ToList();
    }

    static int Hertz(string device)
    {
        var mode = new byte[220]; BitConverter.TryWriteBytes(mode.AsSpan(68), (short)220); // DEVMODEW: dmSize at 68, dmDisplayFrequency at 184
        return Native.EnumDisplaySettingsW(device, -1, mode) && BitConverter.ToInt32(mode, 184) is > 1 and var hz ? hz : 60;
    }

    public static List<WindowTarget> Windows()
    {
        var list = new List<WindowTarget>();
        Native.EnumWindows((w, _) =>
        {
            if (!Native.IsWindowVisible(w)) return true;
            Native.GetWindowThreadProcessId(w, out var pid);
            if (pid == Environment.ProcessId) return true;
            if ((Native.GetWindowLongPtr(w, -20) & 0x80) != 0) return true; // tool windows
            if (Native.DwmGetWindowAttribute(w, 14, out int cloaked, 4) == 0 && cloaked != 0) return true; // on another desktop, or suspended
            var text = new StringBuilder(512); Native.GetWindowTextW(w, text, 512);
            if (text.Length == 0) return true;
            var cls = new StringBuilder(128); Native.GetClassNameW(w, cls, 128);
            if (cls.ToString() is "Progman" or "WorkerW" or "Shell_TrayWnd") return true;
            if (!Native.IsIconic(w) && Native.GetWindowRect(w, out var r) && (r.Width < 40 || r.Height < 40)) return true;
            var app = ""; try { using var p = Process.GetProcessById(pid); app = p.ProcessName; } catch { }
            list.Add(new(w, text.ToString(), app));
            return true;
        }, 0);
        return list;
    }

    /// <summary>The visible frame of a window, without the invisible resize border.</summary>
    public static Rect Frame(nint window)
    {
        if (Native.DwmGetWindowAttribute(window, 9, out Rect r, 16) == 0 && r.Width > 0) return r;
        Native.GetWindowRect(window, out r); return r;
    }

    public static Rect Union(IEnumerable<MonitorTarget> monitors)
    {
        var m = monitors.Select(x => x.Bounds).ToList();
        return new Rect { Left = m.Min(b => b.Left), Top = m.Min(b => b.Top), Right = m.Max(b => b.Right), Bottom = m.Max(b => b.Bottom) };
    }

    const uint SrcCopy = 0x00CC0020;

    public static byte[] Thumbnail(Rect area, int w, int h)
    {
        using var d = new Dib(w, h); var screen = Native.GetDC(0);
        try { Native.SetStretchBltMode(d.Dc, 4); Native.StretchBlt(d.Dc, 0, 0, w, h, screen, area.Left, area.Top, area.Width, area.Height, SrcCopy); }
        finally { Native.ReleaseDC(0, screen); }
        return Opaque(d);
    }

    public static byte[]? Thumbnail(nint window, int w, int h)
    {
        if (Native.IsIconic(window) || Native.IsHungAppWindow(window) || !Native.GetWindowRect(window, out var r) || r.Width < 1 || r.Height < 1 || r.Width > 8000 || r.Height > 8000) return null;
        using var full = new Dib(r.Width, r.Height);
        if (!Native.PrintWindow(window, full.Dc, 2)) return null;
        using var d = new Dib(w, h);
        var k = Math.Max((double)w / r.Width, (double)h / r.Height); int sw = (int)(w / k), sh = (int)(h / k);
        Native.SetStretchBltMode(d.Dc, 4);
        Native.StretchBlt(d.Dc, 0, 0, w, h, full.Dc, (r.Width - sw) / 2, 0, sw, sh, SrcCopy);
        return Opaque(d);
    }

    static byte[] Opaque(Dib d)
    {
        Native.GdiFlush();
        var px = new byte[d.Width * d.Height * 4]; System.Runtime.InteropServices.Marshal.Copy(d.Bits, px, 0, px.Length);
        for (var i = 3; i < px.Length; i += 4) px[i] = 255;
        return px;
    }
}
