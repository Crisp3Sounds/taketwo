using System.Runtime.InteropServices;
using System.Text;

namespace Taketwo.Win;

[StructLayout(LayoutKind.Sequential)]
public struct Rect
{
    public int Left, Top, Right, Bottom;
    public readonly int Width => Right - Left;
    public readonly int Height => Bottom - Top;
}

public static class Native
{
    [DllImport("user32")] public static extern bool AllowSetForegroundWindow(int process);
    [DllImport("user32")] public static extern bool EnumChildWindows(nint parent, WindowProc proc, nint data);
    [DllImport("user32")] public static extern bool SetWindowPos(nint w, nint after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32", EntryPoint = "SetWindowLongPtrW")] public static extern nint SetWindowLongPtr(nint w, int index, nint value);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct NotifyIcon
    {
        public int Size; public nint Window; public int Id, Flags, Message; public nint Icon;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string Tip;
        public int State, StateMask;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Info;
        public int Version;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string InfoTitle;
        public int InfoFlags; public Guid Guid; public nint BalloonIcon;
    }
    [DllImport("shell32", CharSet = CharSet.Unicode)] public static extern bool Shell_NotifyIconW(int message, ref NotifyIcon data);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern uint RegisterWindowMessageW(string name);
    [DllImport("user32")] public static extern int GetSystemMetrics(int index);
    [DllImport("user32")] public static extern nint CreateIconFromResourceEx(byte[] bits, int size, bool icon, uint version, int w, int h, uint flags);
    [DllImport("user32")] public static extern nint CreatePopupMenu();
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern bool AppendMenuW(nint menu, uint flags, nint id, string? text);
    [DllImport("user32")] public static extern bool DestroyMenu(nint menu);
    [DllImport("user32", SetLastError = true)] public static extern int TrackPopupMenuEx(nint menu, uint flags, int x, int y, nint window, nint extra);
    [DllImport("user32")] public static extern bool GetCursorPos(out Point p);
    [DllImport("user32")] public static extern bool PostMessageW(nint w, uint message, nint a, nint b);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern bool EnumDisplaySettingsW(string device, int mode, byte[] devmode);

    public delegate bool MonitorProc(nint monitor, nint dc, ref Rect rect, nint data);
    public delegate bool WindowProc(nint window, nint data);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct MonitorInfo { public int Size; public Rect Monitor, Work; public int Flags; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Device; }
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] public struct CursorInfo { public int Size, Flags; public nint Cursor; public Point Pos; }
    [StructLayout(LayoutKind.Sequential)] public struct IconInfo { public int Icon, HotX, HotY; public nint Mask, Color; }
    [StructLayout(LayoutKind.Sequential)] public struct Msg { public nint Hwnd; public uint Message; public nint W, L; public uint Time; public Point P; }
    [StructLayout(LayoutKind.Sequential)]
    public struct BitmapInfoHeader { public int Size, Width, Height; public short Planes, BitCount; public int Compression, SizeImage, XPels, YPels, ClrUsed, ClrImportant; }

    [DllImport("user32")] public static extern bool EnumDisplayMonitors(nint dc, nint clip, MonitorProc proc, nint data);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern bool GetMonitorInfoW(nint monitor, ref MonitorInfo info);
    [DllImport("user32")] public static extern bool EnumWindows(WindowProc proc, nint data);
    [DllImport("user32")] public static extern bool IsWindowVisible(nint w);
    [DllImport("user32")] public static extern bool IsWindow(nint w);
    [DllImport("user32")] public static extern bool IsIconic(nint w);
    [DllImport("user32")] public static extern bool IsHungAppWindow(nint w);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(nint w, StringBuilder text, int max);
    [DllImport("user32", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(nint w, StringBuilder text, int max);
    [DllImport("user32", EntryPoint = "GetWindowLongPtrW")] public static extern nint GetWindowLongPtr(nint w, int index);
    [DllImport("user32")] public static extern uint GetWindowThreadProcessId(nint w, out int pid);
    [DllImport("user32")] public static extern bool GetWindowRect(nint w, out Rect rect);
    [DllImport("user32")] public static extern bool ShowWindow(nint w, int cmd);
    [DllImport("user32")] public static extern bool SetForegroundWindow(nint w);
    [DllImport("user32")] public static extern bool SetWindowDisplayAffinity(nint w, uint affinity);
    [DllImport("user32")] public static extern bool PrintWindow(nint w, nint dc, uint flags);
    [DllImport("user32")] public static extern nint GetDC(nint w);
    [DllImport("user32")] public static extern int ReleaseDC(nint w, nint dc);
    [DllImport("user32")] public static extern bool GetCursorInfo(ref CursorInfo info);
    [DllImport("user32")] public static extern nint LoadCursorW(nint instance, nint name);
    [DllImport("user32")] public static extern bool GetIconInfo(nint icon, out IconInfo info);
    [DllImport("user32")] public static extern bool DrawIconEx(nint dc, int x, int y, nint icon, int w, int h, uint step, nint brush, uint flags);
    [DllImport("user32", SetLastError = true)] public static extern bool RegisterHotKey(nint w, int id, uint mods, uint key);
    [DllImport("user32")] public static extern int GetMessageW(out Msg msg, nint w, uint min, uint max);
    [DllImport("dwmapi")] public static extern int DwmGetWindowAttribute(nint w, int attr, out Rect value, int size);
    [DllImport("dwmapi")] public static extern int DwmGetWindowAttribute(nint w, int attr, out int value, int size);
    [DllImport("gdi32")] public static extern nint CreateCompatibleDC(nint dc);
    [DllImport("gdi32")] public static extern bool DeleteDC(nint dc);
    [DllImport("gdi32")] public static extern nint SelectObject(nint dc, nint obj);
    [DllImport("gdi32")] public static extern bool DeleteObject(nint obj);
    [DllImport("gdi32")] public static extern nint CreateDIBSection(nint dc, ref BitmapInfoHeader info, uint usage, out nint bits, nint section, uint offset);
    [DllImport("gdi32")] public static extern bool BitBlt(nint dst, int x, int y, int w, int h, nint src, int sx, int sy, uint op);
    [DllImport("gdi32")] public static extern bool StretchBlt(nint dst, int x, int y, int w, int h, nint src, int sx, int sy, int sw, int sh, uint op);
    [DllImport("gdi32")] public static extern int SetStretchBltMode(nint dc, int mode);
    [DllImport("gdi32")] public static extern bool GdiFlush();
    [DllImport("winmm")] public static extern uint timeBeginPeriod(uint ms);
    [DllImport("winmm")] public static extern uint timeEndPeriod(uint ms);
    [DllImport("kernel32")] public static extern uint SetThreadExecutionState(uint flags);
}

/// <summary>A 32-bit top-down bitmap that GDI can draw into and we can read directly.</summary>
public sealed class Dib : IDisposable
{
    public readonly nint Dc, Bits; public readonly int Width, Height;
    readonly nint bitmap, old;

    public Dib(int width, int height)
    {
        Width = width; Height = height;
        Dc = Native.CreateCompatibleDC(0);
        var h = new Native.BitmapInfoHeader { Size = 40, Width = width, Height = -height, Planes = 1, BitCount = 32 };
        bitmap = Native.CreateDIBSection(Dc, ref h, 0, out Bits, 0, 0);
        if (bitmap == 0) { Native.DeleteDC(Dc); throw new InvalidOperationException("Windows could not create a capture buffer."); }
        old = Native.SelectObject(Dc, bitmap);
    }

    public void Dispose() { Native.SelectObject(Dc, old); Native.DeleteObject(bitmap); Native.DeleteDC(Dc); }
}
