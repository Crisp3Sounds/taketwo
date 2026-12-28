using Avalonia;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;

namespace Taketwo;

public class App : Application
{
    public static EventWaitHandle? ShowRequested;
    /// <summary>--updated or --update-failed, straight after an update.</summary>
    public static string? Arrival;
    public override void Initialize() => AvaloniaXamlLoader.Load(this);
    public override void OnFrameworkInitializationCompleted()
    {
        if (ApplicationLifetime is IClassicDesktopStyleApplicationLifetime d)
        {
            var w = new MainWindow(); d.MainWindow = w; d.ShutdownMode = Avalonia.Controls.ShutdownMode.OnMainWindowClose;
            Dispatcher.UIThread.UnhandledException += (_, x) => { Win.Log.Write("Interface error: " + x.Exception); x.Handled = true; }; // never lose a recording to a display glitch
            if (ShowRequested is { } e)
                ThreadPool.RegisterWaitForSingleObject(e, (_, _) => Dispatcher.UIThread.Post(w.ComeForward), null, -1, false);
        }
        base.OnFrameworkInitializationCompleted();
    }
}
