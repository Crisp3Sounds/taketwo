using System.Runtime.InteropServices;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using Avalonia.Threading;
using Taketwo.Win;

namespace Taketwo;

/// <summary>Picks the part of a video to keep and makes a new master recording from it. Closes with that recording, or null.</summary>
public partial class TrimWindow : Window
{
    const int W = 960, H = 540;
    readonly Take source; readonly double fps; readonly Player player; readonly WriteableBitmap still = new(new PixelSize(W, H), new Vector(96, 96), PixelFormat.Bgra8888, AlphaFormat.Opaque);
    readonly CancellationTokenSource closing = new(); CancellationTokenSource? saving;

    public TrimWindow() : this(new Take("", false, 1, null), 30) { }

    public TrimWindow(Take source, double fps)
    {
        this.source = source; this.fps = fps; InitializeComponent();
        Picture.Source = still; Bar.Length = source.Seconds; Bar.End = source.Seconds; Bar.Least = Math.Min(0.1, source.Seconds);
        player = new Player(source.Master, source.HasAudio, W, H, px => Dispatcher.UIThread.Post(() => Draw(px)), t => Dispatcher.UIThread.Post(() => { if (player!.Playing) { Bar.Now = t; Say(); } }), () => Dispatcher.UIThread.Post(Stopped));
        Bar.Changed += t => { Pause(); Bar.Now = t; Say(); player.Seek(Math.Min(t, source.Seconds - 1 / fps)); };
        PlayButton.Click += (_, _) => Toggle(); StartButton.Click += (_, _) => SetStart(); EndButton.Click += (_, _) => SetEnd();
        SaveButton.Click += async (_, _) => await Save(); CancelButton.Click += (_, _) => { if (saving is { } s) s.Cancel(); else Close(null); };
        Closing += (_, e) => { if (saving is { } s && e.CloseReason == WindowCloseReason.WindowClosing) { e.Cancel = true; s.Cancel(); } };
        Closed += (_, _) => { closing.Cancel(); saving?.Cancel(); player.Dispose(); };
        Opened += (_, _) =>
        {
            if (Screens.ScreenFromWindow(this) is { } s) MaxHeight = Math.Max(400, s.WorkingArea.Height / s.Scaling - 40);
            player.Seek(0); Say(); _ = Task.Run(LoadStrip);
        };
    }

    void LoadStrip()
    {
        const int n = 12;
        for (var i = 0; i < n && !closing.IsCancellationRequested; i++)
            try
            {
                if (Player.Still(source.Master, source.Seconds * (i + 0.5) / n, 160, 90, false) is not { } px) continue;
                var at = i; Dispatcher.UIThread.Post(() => { Bar.Strip[at] = MainWindow.Picture(px, 160, 90); Bar.InvalidateVisual(); });
            }
            catch (Exception e) { Log.Write("Strip: " + e.Message); return; }
    }

    void Draw(byte[] px)
    {
        using (var l = still.Lock()) for (var y = 0; y < H; y++) Marshal.Copy(px, y * W * 4, l.Address + y * l.RowBytes, W * 4);
        Picture.InvalidateVisual();
    }

    static string Clock(double s) { var t = TimeSpan.FromSeconds(Math.Max(0, Math.Round(s, 1))); return t.TotalHours >= 1 ? t.ToString(@"h\:mm\:ss\.f") : t.ToString(@"m\:ss\.f"); }
    void Say() { LengthText.Text = $"Keeping {Clock(Bar.End - Bar.Start)} of {Clock(source.Seconds)}"; RangeText.Text = $"Now at {Clock(Bar.Now)}"; }

    void Toggle()
    {
        if (saving is not null) return; if (player.Playing) { Pause(); return; }
        // Plays only what will be kept, starting over if the playhead is outside it or at the end.
        var from = Bar.Now < Bar.Start || Bar.Now > Bar.End - 0.1 ? Bar.Start : Bar.Now; Bar.Now = from; PlayButton.Content = "Pause"; player.Play(from, Bar.End);
    }
    void Pause() { player.Stop(); PlayButton.Content = "Play"; }
    void Stopped() { if (!player.Playing) PlayButton.Content = "Play"; }
    void SetStart() { if (saving is not null) return; Pause(); Bar.Start = Math.Clamp(Bar.Now, 0, Bar.End - Bar.Least); Say(); }
    void SetEnd() { if (saving is not null) return; Pause(); Bar.End = Math.Clamp(Bar.Now, Bar.Start + Bar.Least, Bar.Length); Say(); }
    void Step(double by) { if (saving is not null) return; Pause(); Bar.Now = Math.Clamp(Bar.Now + by, 0, source.Seconds); Say(); player.Seek(Math.Min(Bar.Now, source.Seconds - 1 / fps)); }

    protected override void OnKeyDown(KeyEventArgs e)
    {
        var big = e.KeyModifiers.HasFlag(KeyModifiers.Shift);
        switch (e.Key)
        {
            case Key.Space: Toggle(); break;
            case Key.I: SetStart(); break;
            case Key.O: SetEnd(); break;
            case Key.Left: Step(big ? -1 : -1 / fps); break;
            case Key.Right: Step(big ? 1 : 1 / fps); break;
            case Key.Escape: if (saving is { } s) s.Cancel(); else Close(null); break;
            default: base.OnKeyDown(e); return;
        }
        e.Handled = true;
    }

    async Task Save()
    {
        if (saving is not null) return;
        double from = Bar.Start, length = Bar.End - Bar.Start; Pause(); saving = new();
        SaveButton.IsEnabled = PlayButton.IsEnabled = StartButton.IsEnabled = EndButton.IsEnabled = Bar.IsEnabled = false; Progress.Value = 0; Progress.IsVisible = true; Message.Text = "Trimming…";
        try
        {
            var made = await Ffmpeg.Trim(source, from, length, fps, p => Dispatcher.UIThread.Post(() => Progress.Value = p), saving.Token);
            saving = null; Close(made); return;
        }
        catch (OperationCanceledException) { Message.Text = "Cancelled. Nothing was saved."; }
        catch (Exception e) { Log.Write("Trim: " + e); Message.Text = "The video couldn't be trimmed: " + e.Message; }
        saving = null; Progress.IsVisible = false; SaveButton.IsEnabled = PlayButton.IsEnabled = StartButton.IsEnabled = EndButton.IsEnabled = Bar.IsEnabled = true;
    }
}

/// <summary>A strip of pictures from the video, with a handle at each end of the part to keep.</summary>
public sealed class TrimBar : Control
{
    const double Grip = 12, Edge = 14;
    public readonly Bitmap?[] Strip = new Bitmap?[12]; string drag = "";
    double start, end, now;
    public double Length = 1, Least = 0.1;
    public double Start { get => start; set { start = value; InvalidateVisual(); } }
    public double End { get => end; set { end = value; InvalidateVisual(); } }
    public double Now { get => now; set { now = value; InvalidateVisual(); } }
    /// <summary>The person moved something; the value is the time to show.</summary>
    public event Action<double>? Changed;

    double X(double t) => Edge + t / Length * Math.Max(1, Bounds.Width - 2 * Edge);
    double Time(double x) => Math.Clamp((x - Edge) / Math.Max(1, Bounds.Width - 2 * Edge) * Length, 0, Length);

    string At(double x) => x <= X(start) + 5 && x >= X(start) - Grip - 6 ? "start" : x >= X(end) - 5 && x <= X(end) + Grip + 6 ? "end" : "now";

    protected override void OnPointerPressed(PointerPressedEventArgs e) { base.OnPointerPressed(e); drag = At(e.GetPosition(this).X); e.Pointer.Capture(this); Move(e.GetPosition(this).X); }
    protected override void OnPointerMoved(PointerEventArgs e)
    {
        base.OnPointerMoved(e); var x = e.GetPosition(this).X; if (drag != "") Move(x); else Cursor = new Cursor(At(x) == "now" ? StandardCursorType.Hand : StandardCursorType.SizeWestEast);
    }
    protected override void OnPointerReleased(PointerReleasedEventArgs e) { base.OnPointerReleased(e); drag = ""; e.Pointer.Capture(null); }

    void Move(double x)
    {
        var t = Time(x); if (drag == "start") Start = t = Math.Min(t, end - Least); else if (drag == "end") End = t = Math.Max(t, start + Least); Changed?.Invoke(t);
    }

    IBrush Brush(string key) => this.TryFindResource(key, ActualThemeVariant, out var b) && b is IBrush x ? x : Brushes.Blue;

    public override void Render(DrawingContext g)
    {
        double w = Bounds.Width, h = Bounds.Height, top = 6, tall = h - 12; var area = new Avalonia.Rect(Edge, top, Math.Max(1, w - 2 * Edge), tall);
        g.FillRectangle(Brushes.Transparent, new(0, 0, w, h)); g.FillRectangle(Brush("Raised"), area);
        for (var i = 0; i < Strip.Length; i++)
            if (Strip[i] is { } b)
            {
                var cell = new Avalonia.Rect(area.X + area.Width * i / Strip.Length, top, area.Width / Strip.Length + 0.5, tall);
                var k = Math.Max(cell.Width / 160, cell.Height / 90); double sw = cell.Width / k, sh = cell.Height / k; // fill the cell, cropping the picture
                g.DrawImage(b, new((160 - sw) / 2, (90 - sh) / 2, sw, sh), cell);
            }
        double a = X(start), z = X(end); var dim = new SolidColorBrush(Color.Parse("#B30B1030")); var blue = new SolidColorBrush(Color.Parse("#2340E8"));
        if (a > area.X) g.FillRectangle(dim, new(area.X, top, a - area.X, tall)); if (z < area.Right) g.FillRectangle(dim, new(z, top, area.Right - z, tall));
        g.FillRectangle(blue, new(a, top, z - a, 3)); g.FillRectangle(blue, new(a, top + tall - 3, z - a, 3));
        g.DrawRectangle(blue, null, new RoundedRect(new(a - Grip, top, Grip, tall), new CornerRadius(5, 0, 0, 5))); g.DrawRectangle(blue, null, new RoundedRect(new(z, top, Grip, tall), new CornerRadius(0, 5, 5, 0)));
        foreach (var c in new[] { a - Grip / 2, z + Grip / 2 }) g.FillRectangle(Brushes.White, new(c - 1, top + tall / 2 - 9, 2, 18));
        var n = X(now); g.FillRectangle(new SolidColorBrush(Color.Parse("#66000000")), new(n - 2.5, 0, 5, h)); g.FillRectangle(Brushes.White, new(n - 1.5, 0, 3, h));
    }
}
