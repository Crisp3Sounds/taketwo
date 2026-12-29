using Avalonia;
using Avalonia.Controls;
using Avalonia.Threading;
using Taketwo.Win;

namespace Taketwo;

/// <summary>The small always-on-top strip shown while recording.</summary>
public partial class RecordingBar : Window
{
    readonly Recorder recorder; readonly DispatcherTimer timer; bool finished;
    public event Action? PauseChanged;

    public RecordingBar() : this(null!) { }

    public RecordingBar(Recorder recorder)
    {
        this.recorder = recorder; InitializeComponent();
        timer = new DispatcherTimer(TimeSpan.FromMilliseconds(60), DispatcherPriority.Normal, (_, _) => Tick());
        StopButton.Click += (_, _) => Stop();
        PauseButton.Click += (_, _) => TogglePause();
        Live.PointerPressed += (_, e) => BeginMoveDrag(e);
        Meter.IsVisible = recorder.HasSound;
        Opened += (_, _) =>
        {
            // Stays visible to you but is left out of the video (Windows 10 2004 and later).
            if (TryGetPlatformHandle() is { } h) Native.SetWindowDisplayAffinity(h.Handle, 0x11);
        };
        Closing += (_, e) => { if (!finished) { e.Cancel = true; Stop(); } };
    }

    public void ShowAt(Avalonia.Platform.Screen? screen)
    {
        if (screen is { } s) Position = new PixelPoint(s.WorkingArea.Right - (int)(390 * s.Scaling), s.WorkingArea.Bottom - (int)(82 * s.Scaling));
        Show(); Tick(); timer.Start();
    }

    public void Finish() { finished = true; timer.Stop(); Close(); }
    public void Stop() { recorder.Stop(); StopButton.IsEnabled = PauseButton.IsEnabled = false; }
    public void TogglePause() { recorder.SetPaused(!recorder.Paused); Tick(); PauseChanged?.Invoke(); }

    void Tick()
    {
        var t = recorder.Elapsed; Clock.Text = t.TotalHours >= 1 ? t.ToString(@"h\:mm\:ss") : t.ToString(@"m\:ss");
        PauseButton.Content = recorder.Paused ? "Resume" : "Pause"; Dot.Opacity = recorder.Paused ? 0.3 : 1;
        if (!recorder.HasSound) return;
        var peak = recorder.Peak; var level = peak <= 0 ? 0 : Math.Clamp(1 + Math.Log10(peak) / 2.5, 0, 1);
        MeterFill.Width = recorder.Paused ? 0 : Math.Max(level * Meter.Width, MeterFill.Width * 0.85);
    }
}
