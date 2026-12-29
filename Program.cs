using Avalonia;
using Taketwo;
using Taketwo.Win;

static class Program
{
    [STAThread]
    public static void Main(string[] args)
    {
        if (args is ["--replace", var target, var old]) { Updater.Replace(target, int.Parse(old)); return; }
        App.Arrival = args.FirstOrDefault();
        using var show = new EventWaitHandle(false, EventResetMode.AutoReset, "Taketwo.Show", out var first);
        if (!first) { if (App.Arrival != "--background") show.Set(); return; } // already running: bring that window forward
        Settings.MoveFromOldName();
        App.ShowRequested = show;
        AppDomain.CurrentDomain.UnhandledException += (_, e) => Log.Write("Crash: " + e.ExceptionObject);
        AppBuilder.Configure<App>().UsePlatformDetect().StartWithClassicDesktopLifetime(args);
    }
}
