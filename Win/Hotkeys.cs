using Avalonia.Controls;

namespace Taketwo.Win;

/// <summary>System-wide shortcuts, so recording can be controlled from inside a game or full screen app.</summary>
public static class Hotkeys
{
    /// <returns>False when another app already uses one of the shortcuts.</returns>
    public static bool Register(Window window, Action record, Action pause, Action area)
    {
        if (window.TryGetPlatformHandle() is not { } h) return false;
        Win32Properties.AddWndProcHookCallback(window, (nint _, uint message, nint w, nint _, ref bool handled) =>
        {
            if (message == 0x0312 && w is (0x5301 or 0x5302 or 0x5303)) { handled = true; if (w == 0x5301) record(); else if (w == 0x5302) pause(); else area(); }
            return 0;
        });
        const uint mods = 0x0002 | 0x0004 | 0x4000; // Ctrl + Shift, no repeat
        return Native.RegisterHotKey(h.Handle, 0x5301, mods, 0x78) & Native.RegisterHotKey(h.Handle, 0x5302, mods, 0x79) & Native.RegisterHotKey(h.Handle, 0x5303, mods, 0x77); // F9, F10, F8
    }
}
