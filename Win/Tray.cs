using System.Runtime.InteropServices;
using Avalonia.Controls;

namespace Taketwo.Win;

/// <summary>One line of the tray menu. No text means a divider; Items makes it a submenu.</summary>
public sealed record TrayItem(string? Text, Action? Run = null, bool Checked = false, bool Enabled = true, List<TrayItem>? Items = null, bool Default = false);

/// <summary>The icon by the clock, with a right-click menu that is built fresh each time it opens.</summary>
public sealed class Tray : IDisposable
{
    const uint Callback = 0x8000 + 77;
    readonly nint window, idle, recording; readonly Func<List<TrayItem>> build; readonly Action open; readonly uint taskbarCreated = Native.RegisterWindowMessageW("TaskbarCreated");
    bool red, menuOpen; string tip = "Taketwo";

    public Tray(Window owner, byte[] idleIcon, byte[] recordingIcon, Func<List<TrayItem>> build, Action open)
    {
        window = owner.TryGetPlatformHandle()!.Handle; this.build = build; this.open = open;
        idle = Load(idleIcon); recording = Load(recordingIcon);
        Win32Properties.AddWndProcHookCallback(owner, (nint _, uint message, nint _, nint l, ref bool handled) =>
        {
            if (message == taskbarCreated) Send(0); // Explorer restarted
            if (message != Callback) return 0;
            handled = true;
            switch ((int)l & 0xFFFF)
            {
                case 0x0202: Later(open); break; // left click
                case 0x0205: Later(ShowMenu); break; // right click
            }
            return 0;
        });
        Send(0);
    }

    static void Later(Action a) => Avalonia.Threading.Dispatcher.UIThread.Post(a);

    /// <summary>Picks the best size out of an .ico file.</summary>
    static nint Load(byte[] ico)
    {
        var want = Native.GetSystemMetrics(49); int count = BitConverter.ToInt16(ico, 4), best = 0, bestScore = int.MaxValue;
        for (var i = 0; i < count; i++)
        {
            int w = ico[6 + i * 16]; if (w == 0) w = 256;
            var score = w >= want ? w - want : 1000 + want - w; if (score < bestScore) (best, bestScore) = (i, score);
        }
        int size = BitConverter.ToInt32(ico, 6 + best * 16 + 8), at = BitConverter.ToInt32(ico, 6 + best * 16 + 12);
        return Native.CreateIconFromResourceEx(ico.AsSpan(at, size).ToArray(), size, true, 0x00030000, want, want, 0);
    }

    bool Send(int message, string? title = null, string? info = null)
    {
        var d = new Native.NotifyIcon
        {
            Size = Marshal.SizeOf<Native.NotifyIcon>(), Window = window, Id = 1, Flags = 1 | 2 | 4 | (info is null ? 0 : 16), Message = (int)Callback,
            Icon = red ? recording : idle, Tip = tip, Info = info ?? "", InfoTitle = title ?? "", InfoFlags = 1,
        };
        return Native.Shell_NotifyIconW(message, ref d);
    }

    public void SetRecording(bool on) { red = on; tip = on ? "Taketwo is recording" : "Taketwo"; Send(1); }
    public void Say(string title, string text) => Send(1, title, text);

    void ShowMenu()
    {
        if (menuOpen) return;
        var actions = new List<Action?>(); var menu = Fill(build(), actions); menuOpen = true; int picked;
        try
        {
            Native.GetCursorPos(out var p); Native.SetForegroundWindow(window); // otherwise the menu won't close when you click elsewhere
            picked = Native.TrackPopupMenuEx(menu, 0x0100 | 0x0080 | 0x0002, p.X, p.Y, window, 0);
            Native.PostMessageW(window, 0, 0, 0);
        }
        finally { menuOpen = false; Native.DestroyMenu(menu); }
        if (picked > 0) actions[picked - 1]?.Invoke();
    }

    static nint Fill(List<TrayItem> items, List<Action?> actions)
    {
        var menu = Native.CreatePopupMenu();
        foreach (var i in items)
        {
            if (i.Text is null) { Native.AppendMenuW(menu, 0x800, 0, null); continue; }
            var flags = (i.Checked ? 8u : 0) | (i.Enabled ? 0 : 1u);
            var text = i.Text.Replace("&", "&&"); // a single & would underline the next letter
            if (i.Items is not null) Native.AppendMenuW(menu, flags | 0x10, Fill(i.Items, actions), text);
            else { actions.Add(i.Run); Native.AppendMenuW(menu, flags, actions.Count, text); }
        }
        return menu;
    }

    public void Dispose() => Send(2);
}
