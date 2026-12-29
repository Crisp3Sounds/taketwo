using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.Templates;
using Avalonia.Input;
using Avalonia.Input.Platform;
using Avalonia.Layout;
using Avalonia.Markup.Xaml;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using Avalonia.Platform.Storage;
using Avalonia.Threading;
using Taketwo.Core;
using Taketwo.Win;
using Path = System.IO.Path;

namespace Taketwo;

public partial class MainWindow : Window
{
    /// <summary>Data only. The list may build a row's controls more than once, so controls must not be kept here.</summary>
    sealed class WindowRow(WindowTarget target)
    {
        IImage? picture;
        public WindowTarget Target => target;
        public IImage? Picture { get => picture; set { picture = value; Changed?.Invoke(); } }
        public event Action? Changed;
    }

    readonly Settings settings = Settings.Load();
    readonly DispatcherTimer thumbs; Tray? tray; Link? link; bool remote; List<WindowTarget> offered = []; bool quitting, updating, picking; AreaFrame? areaFrame; Update? update; DateTime lastCheck; RecordingBar? bar;
    readonly Dictionary<nint, Image> screenImages = [];
    List<MonitorTarget> monitors = []; nint pickedMonitor; List<(string Id, string Name)> mics = [];
    Recorder? recorder; Take? take; /* the whole recording, when take is a trimmed part of it */ Take? source; bool trimming; string? savedFile; bool starting, loading = true, closeWhenDone, exported, thumbsBusy; CancellationTokenSource? exporting;


    public MainWindow()
    {
        InitializeComponent();
        if (App.Arrival == "--background") { Opacity = 0; ShowActivated = false; ShowInTaskbar = false; } // started by another app: straight to the tray
        thumbs = new DispatcherTimer(TimeSpan.FromSeconds(2), DispatcherPriority.Background, (_, _) => RefreshThumbs()); thumbs.Stop();

        WindowList.ItemTemplate = new FuncDataTemplate<WindowRow>((r, _) => r is null ? null : Row(r));
        WindowList.SelectionChanged += (_, _) => Describe();
        FormatPick.ItemsSource = Format.All; FormatPick.SelectedItem = Format.Get(settings.Format);
        QualityPick.ItemsSource = new[] { "Small file", "Balanced", "High" }; QualityPick.SelectedIndex = settings.Quality;
        FpsPick.ItemsSource = Settings.Rates.Select(r => r + " fps").ToList(); FpsPick.SelectedIndex = Array.IndexOf(Settings.Rates, settings.Fps);
        CursorTile.IsChecked = settings.Cursor; SoundTile.IsChecked = settings.SystemSound; MicTile.IsChecked = settings.Microphone; CopyCheck.IsChecked = settings.CopyWhenDone;
        (settings.Mode switch { "monitor" => ModeMonitor, "window" => ModeWindow, "area" => ModeArea, _ => ModeFull }).IsChecked = true;
        loading = false;

        foreach (var m in new[] { ModeFull, ModeMonitor, ModeWindow, ModeArea }) m.IsCheckedChanged += (_, _) => { if (m.IsChecked == true) ModeChanged(); };
        foreach (var t in new[] { CursorTile, SoundTile, MicTile }) t.IsCheckedChanged += (_, _) => OptionsChanged();
        foreach (var c in new[] { FormatPick, MicPick, QualityPick, FpsPick }) c.SelectionChanged += (_, _) => OptionsChanged();
        RecordButton.Click += (_, _) => StartRecording();
        AgainButton.Click += (_, _) => ShowSetup();
        CancelButton.Click += (_, _) => exporting?.Cancel();
        PlayButton.Click += (_, _) => Open(savedFile!);
        ShowButton.Click += (_, _) => { try { Process.Start("explorer.exe", $"/select,\"{savedFile}\""); } catch (Exception e) { Log.Write(e.Message); } };
        FluxerButton.Click += (_, _) => { if (savedFile is null) return; Native.AllowSetForegroundWindow(-1); link?.Tell(SavedClip("send")); };
        TrimButton.Click += async (_, _) => { if ((source ?? take) is { } t) await Trim(t); };
        OpenTrimButton.Click += async (_, _) => await OpenAndTrim();
        NewsButton.Click += async (_, _) => await new ChangeLog().ShowDialog(this);
        CopyCheck.IsCheckedChanged += (_, _) => { if (loading) return; settings.CopyWhenDone = CopyCheck.IsChecked == true; settings.Save(); };
        CopyButton.Click += async (_, _) => await CopyFile();
        UpdateButton.Click += async (_, _) => { if (update is not null) await InstallUpdate(); else await CheckForUpdate(true); };
        AreaButton.Click += async (_, _) => await PickArea();
        FolderButton.Click += async (_, _) => await PickFolder();
        foreach (var f in Format.All)
        {
            var b = new Button { Content = f.Name, Tag = f, FontSize = 13, Padding = new Thickness(11, 6) }; b.Classes.Add("plain");
            b.Click += async (_, _) => await Export(f); FormatChips.Children.Add(b);
        }

        Activated += async (_, _) =>
        {
            if (recorder is not null || !Setup.IsVisible) return;
            LoadTargets(); if (thumbs.IsEnabled && update is null && DateTime.Now - lastCheck > TimeSpan.FromHours(6)) await CheckForUpdate(false);
        };
        Closing += OnClosing;
        Opened += async (_, _) =>
        {
            if (thumbs.IsEnabled) return; // also raised each time the window comes back after a recording
            FitScreen(); LoadTargets(); OptionsChanged(); thumbs.Start();
            _ = Task.Run(() => { try { Ffmpeg.Path(); _ = Ffmpeg.BestEncoder(); } catch (Exception e) { Log.Write("FFmpeg: " + e); } });
            if (!Hotkeys.Register(this, () => Dispatcher.UIThread.Post(HotkeyRecord), () => Dispatcher.UIThread.Post(TogglePause), () => Dispatcher.UIThread.Post(() => _ = PickArea())))
                KeysHint.Text = "Another app is using Ctrl+Shift+F8, F9 or F10, so shortcuts may not work";
            try { tray = new Tray(this, Asset("icon.ico"), Asset("recording.ico"), TrayMenu, () => { if (recorder is null) ComeForward(); }); } catch (Exception e) { Log.Write("Tray: " + e); }
            ShowVersion(App.Arrival switch { "--updated" => $"Updated to Taketwo {Updater.Current}", "--update-failed" => $"The update didn't go through. This is still Taketwo {Updater.Current}", _ => null });
            _ = Task.Run(Updater.CleanUp);
            Link.LeaveAddress(); link = new Link(Answer, () => Dispatcher.UIThread.Post(() => FluxerButton.IsVisible = link?.Connected == true));
            if (App.Arrival == "--background")
            {
                Hide(); Opacity = 1; ShowActivated = true; ShowInTaskbar = true;
            }
            await Recover();
            if (App.Arrival is null or "--background") await CheckForUpdate(false);
        };
    }

    // ---- Choosing what to record ----

    static Control Row(WindowRow r)
    {
        var g = new Grid { ColumnDefinitions = new ColumnDefinitions("76,12,*") };
        var frame = new Border { Width = 76, Height = 44, CornerRadius = new CornerRadius(4), ClipToBounds = true };
        frame.Bind(Border.BackgroundProperty, frame.GetResourceObservable("Raised"));
        var image = new Image { Stretch = Stretch.UniformToFill }; frame.Child = image;
        void Update() => image.Source = r.Picture;
        image.AttachedToVisualTree += (_, _) => { r.Changed -= Update; r.Changed += Update; Update(); };
        image.DetachedFromVisualTree += (_, _) => r.Changed -= Update;
        var text = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
        text.Children.Add(new TextBlock { Text = r.Target.Title, FontWeight = FontWeight.SemiBold, TextTrimming = TextTrimming.CharacterEllipsis });
        var app = new TextBlock { Text = r.Target.App, TextTrimming = TextTrimming.CharacterEllipsis }; app.Classes.Add("quiet"); text.Children.Add(app);
        Grid.SetColumn(text, 2); g.Children.Add(frame); g.Children.Add(text); return g;
    }

    string Mode => ModeWindow.IsChecked == true ? "window" : ModeMonitor.IsChecked == true ? "monitor" : ModeArea.IsChecked == true ? "area" : "full";

    void ModeChanged() { if (loading) return; settings.Mode = Mode; settings.Save(); LoadTargets(); }

    void LoadTargets()
    {
        var window = Mode == "window";
        monitors = Targets.Monitors();
        if (monitors.All(m => m.Handle != pickedMonitor)) pickedMonitor = monitors.FirstOrDefault(m => m.Primary)?.Handle ?? monitors.FirstOrDefault()?.Handle ?? 0;
        Map.IsVisible = !window; WindowList.IsVisible = window; NoWindows.IsVisible = false;
        if (window) LoadWindows(); else DrawMap();
        Describe(); RefreshThumbs();
    }

    void LoadWindows()
    {
        var chosen = (WindowList.SelectedItem as WindowRow)?.Target.Handle;
        var before = (WindowList.ItemsSource as IEnumerable<WindowRow>)?.ToList() ?? [];
        var now = Targets.Windows();
        NoWindows.IsVisible = now.Count == 0;
        if (before.Select(b => b.Target).SequenceEqual(now)) return;
        var rows = now.Select(t => { var r = new WindowRow(t); r.Picture = before.FirstOrDefault(b => b.Target.Handle == t.Handle)?.Picture; return r; }).ToList();
        WindowList.ItemsSource = rows; WindowList.SelectedItem = rows.FirstOrDefault(r => r.Target.Handle == chosen) ?? rows.FirstOrDefault();
    }

    void DrawMap()
    {
        var map = Map; map.Children.Clear();
        var old = new Dictionary<nint, IImage?>(); foreach (var (h, i) in screenImages) old[h] = i.Source;
        screenImages.Clear();
        if (monitors.Count == 0) return;
        var all = Targets.Union(monitors); var k = Math.Min(map.Width / all.Width, map.Height / all.Height);
        double ox = (map.Width - all.Width * k) / 2, oy = (map.Height - all.Height * k) / 2;
        foreach (var m in monitors)
        {
            var img = new Image { Stretch = Stretch.UniformToFill, Source = old.GetValueOrDefault(m.Handle) }; screenImages[m.Handle] = img;
            var tag = new Border { Child = new TextBlock { Text = m.Label, Foreground = Brushes.White, FontSize = 12, FontWeight = FontWeight.SemiBold } }; tag.Classes.Add("tag");
            var b = new Avalonia.Controls.Primitives.ToggleButton
            {
                Width = m.Bounds.Width * k - 4, Height = m.Bounds.Height * k - 4, Content = new Panel { Children = { img, tag } },
                IsChecked = Mode == "full" || Mode == "monitor" && m.Handle == pickedMonitor,
            };
            b.Classes.Add("screen"); Avalonia.Automation.AutomationProperties.SetName(b, m.Label);
            Canvas.SetLeft(b, ox + (m.Bounds.Left - all.Left) * k + 2); Canvas.SetTop(b, oy + (m.Bounds.Top - all.Top) * k + 2);
            b.Click += (_, _) => { if (Mode == "area") { b.IsChecked = false; _ = PickArea(); return; } pickedMonitor = m.Handle; if (Mode == "monitor") { DrawMap(); Describe(); } else ModeMonitor.IsChecked = true; };
            map.Children.Add(b);
        }
        if (Mode == "area" && Area is { } a)
        {
            var mark = new Border { Width = Math.Max(4, a.Width * k), Height = Math.Max(4, a.Height * k), BorderThickness = new Thickness(2), IsHitTestVisible = false, Background = new SolidColorBrush(Color.Parse("#402340E8")) };
            mark.Bind(Border.BorderBrushProperty, mark.GetResourceObservable("Signal")); Canvas.SetLeft(mark, ox + (a.Left - all.Left) * k); Canvas.SetTop(mark, oy + (a.Top - all.Top) * k); map.Children.Add(mark);
        }
    }

    /// <summary>The saved area, if it is still on a screen.</summary>
    Win.Rect? Area
    {
        get
        {
            if (settings.Area is not { Length: 4 } a || a[2] < 2 || a[3] < 2) return null; var r = new Win.Rect { Left = a[0], Top = a[1], Right = a[0] + a[2], Bottom = a[1] + a[3] };
            return monitors.Any(m => r.Left >= m.Bounds.Left && r.Top >= m.Bounds.Top && r.Right <= m.Bounds.Right && r.Bottom <= m.Bounds.Bottom) ? r : null;
        }
    }

    async Task PickArea(bool from = false)
    {
        if (picking || recorder is not null || starting || updating || trimming || exporting is not null) return;
        picking = true; TellState(); var wasOpen = IsVisible; monitors = Targets.Monitors(); (AreaAction Action, Win.Rect Area) r = default;
        try { Hide(); await Task.Delay(250); r = await AreaPicker.Pick(monitors); } // the pause lets this window and the tray menu fade first
        catch (Exception e) { Log.Write("Area: " + e); }
        picking = false; TellState();
        if (r.Action != AreaAction.Cancel) { settings.Area = [r.Area.Left, r.Area.Top, r.Area.Width, r.Area.Height]; settings.Save(); }
        if (r.Action == AreaAction.Record) { StartRecording(CaptureTarget.Part(r.Area, monitors), from); return; }
        if (r.Action == AreaAction.Keep) { if (!Setup.IsVisible) ShowSetup(); ModeArea.IsChecked = true; }
        if (wasOpen || r.Action == AreaAction.Keep) ComeForward();
        if (Setup.IsVisible) LoadTargets();
    }

    void Describe()
    {
        string Size(Win.Rect r) => $"{r.Width} × {r.Height}";
        AreaButton.IsVisible = Mode == "area"; AreaButton.Content = Area is null ? "Choose area" : "Change area";
        TargetText.Text = Mode switch
        {
            "area" => Area is { } a ? $"Your area, {Size(a)}" : "No area chosen yet",
            "window" => WindowList.SelectedItem is WindowRow ? "Only this window is recorded" : "Pick a window",
            "monitor" => monitors.FirstOrDefault(m => m.Handle == pickedMonitor) is { } m ? $"{m.Label}, {Size(m.Bounds)}" : "",
            _ => monitors.Count switch { 0 => "", 1 => $"Everything on screen, {Size(monitors[0].Bounds)}", 2 => $"Both monitors in one video, {Size(Targets.Union(monitors))}", var n => $"All {n} monitors in one video, {Size(Targets.Union(monitors))}" },
        };
        Problem.IsVisible = false;
    }

    async void RefreshThumbs()
    {
        if (thumbsBusy || recorder is not null || starting || !IsVisible || !Setup.IsVisible || WindowState == WindowState.Minimized) return;
        thumbsBusy = true;
        try
        {
            if (Mode == "window")
                foreach (var r in (WindowList.ItemsSource as IEnumerable<WindowRow>)?.ToList() ?? [])
                {
                    if (await Task.Run(() => { try { return Targets.Thumbnail(r.Target.Handle, 152, 88); } catch { return null; } }) is { } px) r.Picture = Picture(px, 152, 88);
                }
            else
                foreach (var m in monitors)
                {
                    int w = Math.Min(m.Bounds.Width, 640), h = Math.Max(1, w * m.Bounds.Height / m.Bounds.Width);
                    var px = await Task.Run(() => Targets.Thumbnail(m.Bounds, w, h));
                    if (screenImages.TryGetValue(m.Handle, out var img)) img.Source = Picture(px, w, h);
                }
        }
        catch (Exception e) { Log.Write("Preview: " + e.Message); }
        finally { thumbsBusy = false; }
    }

    internal static WriteableBitmap Picture(byte[] px, int w, int h)
    {
        var b = new WriteableBitmap(new PixelSize(w, h), new Vector(96, 96), PixelFormat.Bgra8888, AlphaFormat.Opaque);
        using var l = b.Lock(); for (var y = 0; y < h; y++) Marshal.Copy(px, y * w * 4, l.Address + y * l.RowBytes, w * 4);
        return b;
    }

    void OptionsChanged()
    {
        if (loading) return;
        var f = (Format)FormatPick.SelectedItem!;
        settings.Format = f.Id; settings.Cursor = CursorTile.IsChecked == true; settings.SystemSound = SoundTile.IsChecked == true; settings.Microphone = MicTile.IsChecked == true;
        settings.Quality = QualityPick.SelectedIndex; settings.Fps = Settings.Rates[Math.Max(0, FpsPick.SelectedIndex)];
        FormatHint.Text = f.Hint + RateHint(f); FolderText.Text = settings.Folder; Problem.IsVisible = false;
        if (settings.Microphone && mics.Count == 0)
        {
            loading = true;
            mics = [("", "Default microphone"), .. AudioInput.Microphones()];
            MicPick.ItemsSource = mics.Select(m => m.Name).ToList(); MicPick.SelectedIndex = Math.Max(0, mics.FindIndex(m => m.Id == (settings.MicrophoneId ?? "")));
            loading = false;
        }
        MicPick.IsVisible = settings.Microphone;
        if (settings.Microphone && MicPick.SelectedIndex >= 0) settings.MicrophoneId = mics[MicPick.SelectedIndex].Id is { Length: > 0 } id ? id : null;
        settings.Save();
    }

    string RateHint(Format f)
    {
        if (f.AudioOnly || settings.Fps <= 60) return "";
        if (f.Id is "gif" or "webp") return $" Saved at {(f.Id == "gif" ? 15 : 20)} fps.";
        if (monitors.Count > 0 && monitors.Max(m => m.Hertz) is var hz && hz < settings.Fps - 1) return $" Your screen shows {hz} fps, so {settings.Fps} will mostly repeat pictures.";
        return OperatingSystem.IsWindowsVersionAtLeast(10, 0, 26100) ? "" : " This version of Windows may limit recording to 60 fps.";
    }

    async Task PickFolder()
    {
        var r = await StorageProvider.OpenFolderPickerAsync(new FolderPickerOpenOptions { Title = "Save recordings to" });
        if (r.FirstOrDefault()?.TryGetLocalPath() is { } p) { settings.Folder = p; OptionsChanged(); }
    }

    // ---- Recording ----

    void HotkeyRecord()
    {
        if (recorder is not null) StopRecording();
        else if (exporting is null && !starting) StartRecording();
    }

    void Fail(string text) { var p = Problem; p.Text = text; p.IsVisible = true; }

    /// <param name="chosen">Picked from the tray menu; otherwise whatever is selected in the window.</param>
    /// <param name="from">Started by a connected app, so this window stays out of the way.</param>
    async void StartRecording(CaptureTarget? chosen = null, bool from = false)
    {
        if (recorder is not null || starting || exporting is not null || updating || picking || trimming) return;
        if (!Setup.IsVisible) ShowSetup();
        LoadTargets();
        if (Format.Get(settings.Format).AudioOnly && !settings.SystemSound && !settings.Microphone) { ComeForward(); Fail("Turn on PC sound or Microphone to save sound only."); return; }
        CaptureTarget target;
        if (chosen is not null)
        {
            target = chosen; var w = target.Window;
            if (w != 0) { if (Native.IsIconic(w)) Native.ShowWindow(w, 9); Native.SetForegroundWindow(w); }
        }
        else if (Mode == "window")
        {
            if (WindowList.SelectedItem is not WindowRow r) { ComeForward(); Fail("Pick a window to record first."); return; }
            if (!Native.IsWindow(r.Target.Handle)) { LoadTargets(); ComeForward(); Fail("That window has closed. Pick another one."); return; }
            if (Native.IsIconic(r.Target.Handle)) Native.ShowWindow(r.Target.Handle, 9);
            Native.SetForegroundWindow(r.Target.Handle); target = CaptureTarget.Of(r.Target);
        }
        else if (Mode == "area")
        {
            if (Area is not { } a) { await PickArea(); return; }
            target = CaptureTarget.Part(a, monitors);
        }
        else target = CaptureTarget.Of(Mode == "full" ? [.. monitors] : [monitors.First(m => m.Handle == pickedMonitor)]);

        remote = from; starting = true; TellState(); var button = RecordButton; button.IsEnabled = false; button.Content = "Starting…";
        DeleteMaster();
        var r2 = new Recorder(new(target, settings.Cursor, settings.SystemSound, settings.Microphone, settings.MicrophoneId, settings.Fps, settings.Quality));
        try
        {
            recorder = r2; bar = new RecordingBar(r2); bar.PauseChanged += TellState; bar.ShowAt(Screens.ScreenFromWindow(this)); Hidden(true); Hide(); if (target.Area is { } marked) areaFrame = new AreaFrame(marked); tray?.SetRecording(true);
            await r2.Started;
        }
        catch { /* reported when the recording task finishes */ }
        starting = false; button.IsEnabled = true; button.Content = "Start recording"; TellState();
        try { take = await r2.Finished; }
        catch (Exception e)
        {
            Log.Write("Recording: " + e); BackFromRecording(); ShowSetup();
            if (closeWhenDone) Quit(); else Fail(e.Message); link?.Tell(new() { ["event"] = "problem", ["text"] = e.Message }); TellState();
            return;
        }
        BackFromRecording(); exported = false;
        await ShowDone(take, null);
    }

    void BackFromRecording() { recorder = null; areaFrame?.Close(); areaFrame = null; tray?.SetRecording(false); Hidden(false); if (!remote) Show(); bar?.Finish(); bar = null; if (!remote) Activate(); TellState(); }
    void Hidden(bool on) { if (TryGetPlatformHandle() is { } h) Native.SetWindowDisplayAffinity(h.Handle, on ? 0x11u : 0); }
    void StopRecording() => bar?.Stop();
    void TogglePause() => bar?.TogglePause();

    // ---- Saving ----

    async Task ShowDone(Take t, string? title)
    {
        Page(true); savedFile = null; take = t; DoneNote.Text = t.Warning; DoneNote.IsVisible = t.Warning is not null;
        DoneTitle.Text = title ?? "Recording finished"; DoneText.Text = Length(t.Seconds);
        foreach (Button b in FormatChips.Children) b.IsVisible = t.HasAudio || !((Format)b.Tag!).AudioOnly;
        StillImage.Source = await Still(t.Master);
        if (title is null)
        {
            var format = Format.Get(settings.Format); await Export(format.AudioOnly && !t.HasAudio ? Format.All[0] : format);
            if (savedFile is not null) link?.Tell(SavedClip("saved")); TellState();
            if (settings.CopyWhenDone && savedFile is not null) DoneText.Text += await PutOnClipboard() ? "\nCopied. Paste it anywhere with Ctrl+V." : "\nIt couldn't be copied. Press Copy file to try again.";
        }
        else SetBusy(false);
        if (closeWhenDone) Quit();
    }

    static string Length(double s) => s < 60 ? $"{s:0.0} seconds" : $"{(int)(s / 60)} min {(int)(s % 60)} sec";
    static string Bytes(long b) => b >= 1 << 30 ? $"{b / 1073741824.0:0.0} GB" : b >= 1 << 20 ? $"{b / 1048576.0:0.0} MB" : $"{Math.Max(1, b / 1024)} KB";

    static async Task<Bitmap?> Still(string master)
    {
        var png = Path.Combine(Ffmpeg.Session, "still.png");
        try
        {
            File.Delete(png);
            using var p = Ffmpeg.Start(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i", master, "-frames:v", "1", "-vf", "scale=920:420:force_original_aspect_ratio=decrease", png], false);
            _ = p.StandardError.ReadToEndAsync(); await p.WaitForExitAsync(); using var s = File.OpenRead(png); return new Bitmap(s);
        }
        catch { return null; }
    }

    void SetBusy(bool busy)
    {
        Busy.IsVisible = busy; FileButtons.IsVisible = !busy && savedFile is not null;
        FormatChips.IsEnabled = !busy; AgainButton.IsEnabled = !busy;
    }

    async Task Export(Format format)
    {
        if (take is not { } t || exporting is not null) return;
        var title = DoneTitle; var text = DoneText; 
        exporting = new(); Progress.Value = 0; SetBusy(true); title.Text = $"Saving {format.Name}"; text.Text = Length(t.Seconds);
        try
        {
            Directory.CreateDirectory(settings.Folder);
            var stem = NameOf(t); var file = Path.Combine(settings.Folder, stem + format.Ext);
            for (var n = 2; File.Exists(file); n++) file = Path.Combine(settings.Folder, $"{stem} ({n}){format.Ext}");
            await Ffmpeg.Export(t.Master, file, format, t.HasAudio, t.Seconds, p => Dispatcher.UIThread.Post(() => Progress.Value = p), exporting.Token);
            savedFile = file; exported = true; title.Text = $"{format.Name} saved";
            text.Text = $"{Path.GetFileName(file)}\n{Length(t.Seconds)}, {Bytes(new FileInfo(file).Length)}";
        }
        catch (OperationCanceledException) { title.Text = "Saving cancelled"; text.Text = "The recording is still here. Pick a format below to save it."; }
        catch (Exception e)
        {
            Log.Write($"Export {format.Id}: {e}"); title.Text = $"{format.Name} could not be saved";
            text.Text = e.Message + "\nThe recording is still here. Try another format, or change the folder.";
        }
        exporting = null; SetBusy(false);
    }

    async Task CopyFile()
    {
        var b = CopyButton; b.Content = await PutOnClipboard() ? "Copied" : "Try again"; await Task.Delay(1500); b.Content = "Copy file";
    }

    /// <summary>Copies the saved file itself, as if you had pressed Ctrl+C on it in its folder.</summary>
    async Task<bool> PutOnClipboard()
    {
        if (savedFile is null || Clipboard is not { } c) return false;
        for (var tries = 0; ; tries++)
            try
            {
                if (await StorageProvider.TryGetFileFromPathAsync(savedFile) is not { } f) return false;
                await c.SetFilesAsync([f]); await c.FlushAsync(); // Windows keeps its own copy, so it still pastes after Taketwo quits
                return true;
            }
            catch (Exception e)
            {
                if (tries >= 5) { Log.Write("Copy: " + e.Message); return false; }
                await Task.Delay(150); // another program is using the clipboard
            }
    }

    static void Open(string file) { try { Process.Start(new ProcessStartInfo(file) { UseShellExecute = true }); } catch (Exception e) { Log.Write("Open: " + e.Message); } }

    /// <summary>If the PC or app went down mid-recording, offer what was captured.</summary>
    async Task Recover()
    {
        try
        {
            if (!Directory.Exists(Ffmpeg.Session)) return;
            foreach (var f in new DirectoryInfo(Ffmpeg.Session).GetFiles().Where(f => f.Extension is ".nut" or ".mkv").OrderByDescending(f => f.CreationTime))
            {
                if (f.Length < 100_000) { try { f.Delete(); } catch { } continue; }
                var (seconds, audio) = await Task.Run(() =>
                {
                    using var p = Ffmpeg.Start(["-hide_banner", "-nostdin", "-i", f.FullName, "-map", "0:v", "-c", "copy", "-f", "null", "-"], false);
                    var info = p.StandardError.ReadToEnd(); p.WaitForExit();
                    var m = Regex.Matches(info, @"time=(\d+):(\d+):(\d+\.\d+)").LastOrDefault();
                    double N(int g) => double.Parse(m!.Groups[g].Value, CultureInfo.InvariantCulture);
                    return (m is null ? 0 : N(1) * 3600 + N(2) * 60 + N(3), info.Contains("Audio:"));
                });
                if (seconds <= 0 || recorder is not null || starting) continue;
                exported = false; await ShowDone(new Take(f.FullName, audio, seconds, null), "Unsaved recording found");
                DoneText.Text = $"{Length(seconds)} from {f.CreationTime:g}. Pick a format below to save it.";
                return;
            }
        }
        catch (Exception e) { Log.Write("Recover: " + e.Message); }
    }

    /// <summary>Clears working copies. Videos opened from elsewhere are the person's own files and are never touched.</summary>
    void DeleteMaster()
    {
        foreach (var t in new[] { take, source }) if (t is not null) DeleteWorking(t);
        take = source = null;
    }

    static void DeleteWorking(Take t)
    {
        if (string.Equals(Path.GetDirectoryName(Path.GetFullPath(t.Master)), Path.GetFullPath(Ffmpeg.Session), StringComparison.OrdinalIgnoreCase)) try { File.Delete(t.Master); } catch { }
    }

    // ---- Trimming ----

    static string NameOf(Take t) => t.Name ?? "Recording " + File.GetCreationTime(t.Master).ToString("yyyy-MM-dd HH-mm-ss", CultureInfo.InvariantCulture);

    async Task Trim(Take whole)
    {
        if (trimming || exporting is not null || recorder is not null || starting) return;
        trimming = true; Take? part = null;
        try
        {
            var info = await Task.Run(() => Ffmpeg.Probe(whole.Master));
            part = await new TrimWindow(whole with { Name = NameOf(whole) }, info?.Fps ?? 60).ShowDialog<Take?>(this);
        }
        catch (Exception e) { Log.Write("Trim: " + e); }
        trimming = false; if (part is null) return;
        // Clear an earlier trim, or an earlier recording once it has been saved. Anything unsaved stays and is offered next time.
        if (exported) foreach (var old in new[] { take, source }) if (old is not null && old != whole) DeleteWorking(old);
        source = whole; exported = false; await ShowDone(part with { Name = part.Name + " trimmed" }, null);
    }

    async Task OpenAndTrim()
    {
        if (trimming || starting || updating || recorder is not null) return;
        var picked = await StorageProvider.OpenFilePickerAsync(new FilePickerOpenOptions
        {
            Title = "Choose a video to trim", FileTypeFilter = [new("Videos") { Patterns = ["*.mp4", "*.mkv", "*.mov", "*.webm", "*.avi", "*.wmv", "*.m4v", "*.gif"] }, FilePickerFileTypes.All],
        });
        if (picked.FirstOrDefault()?.TryGetLocalPath() is not { } file) return;
        var info = await Task.Run(() => { try { return Ffmpeg.Probe(file); } catch { return null; } });
        if (info is null || info.Seconds <= 0) { Fail("That file couldn't be opened as a video."); return; }
        Problem.IsVisible = false; await Trim(new Take(file, info.HasAudio, info.Seconds, null, Path.GetFileNameWithoutExtension(file)));
    }

    // ---- Window ----

    void Page(bool done) { Setup.IsVisible = !done; Done.IsVisible = done; }

    void ShowSetup() { if (exporting is not null) return; DeleteMaster(); Page(false); LoadTargets(); }

    public void ComeForward() { if (recorder is not null || picking) return; Show(); if (WindowState == WindowState.Minimized) WindowState = WindowState.Normal; Activate(); }

    // ---- Updates ----

    void ShowVersion(string? text = null) => UpdateText.Text = text ?? $"Taketwo {Updater.Current}";

    /// <param name="asked">You pressed the button, so say what happened even when there is nothing new.</param>
    async Task CheckForUpdate(bool asked)
    {
        if (updating || !UpdateButton.IsEnabled) return;
        lastCheck = DateTime.Now; UpdateButton.IsEnabled = false; if (asked) ShowVersion("Checking…");
        var (found, problem) = await Updater.Check(); update = found; UpdateButton.IsEnabled = true;
        UpdateButton.Content = "Check for updates";
        if (found is not null)
        {
            ShowVersion($"Taketwo {found.Version} is ready" + (found.LocalZip is { } z ? $" ({Path.GetFileName(z)} in Downloads)" : "")); UpdateButton.Content = "Update now";
        }
        else if (asked) ShowVersion(problem ?? $"Taketwo {Updater.Current} is the latest version");
    }

    async Task InstallUpdate()
    {
        if (update is not { } u || updating || recorder is not null || starting || exporting is not null || trimming) return;
        if (!Setup.IsVisible) ShowSetup();
        updating = true; UpdateButton.IsVisible = false; RecordButton.IsEnabled = false; ShowVersion(u.Url is null ? "Installing…" : "Downloading…");
        try
        {
            await Updater.Install(u, p => Dispatcher.UIThread.Post(() => { if (updating) ShowVersion(p >= 1 ? "Installing…" : $"Downloading {p:P0}"); }));
            Quit();
        }
        catch (Exception e)
        {
            Log.Write("Update: " + e); updating = false; UpdateButton.IsVisible = true; RecordButton.IsEnabled = true;
            UpdateButton.Content = "Try again"; ShowVersion(e is InvalidOperationException ? e.Message : "The update couldn't be downloaded. Check your connection and try again.");
        }
    }

    /// <summary>On small or heavily scaled screens the window scrolls instead of running off the bottom.</summary>
    void FitScreen() { if (Screens.ScreenFromWindow(this) is { } s) MaxHeight = Math.Max(400, s.WorkingArea.Height / s.Scaling - 40); }

    // ---- Connected apps ----

    void TellState() => link?.Tell(State());

    JsonObject State() => new()
    {
        ["event"] = "state", ["version"] = Updater.Current.ToString(), ["seconds"] = Math.Round(recorder?.Elapsed.TotalSeconds ?? 0, 1),
        ["state"] = recorder is { } r && !starting ? r.Paused ? "paused" : "recording" : starting || exporting is not null || picking || trimming || updating ? "busy" : "idle",
    };

    JsonObject SavedClip(string what) => new() { ["event"] = what, ["file"] = savedFile, ["seconds"] = Math.Round(take?.Seconds ?? 0, 1), ["started"] = remote };

    /// <summary>Carries out what a connected app asked for. Runs on the interface thread, like a click would.</summary>
    JsonObject? Answer(string what, long id)
    {
        try { return Dispatcher.UIThread.Invoke(() => Carry(what, id)); } catch (Exception e) { Log.Write("Link: " + e.Message); return null; }
    }

    JsonObject? Carry(string what, long id)
    {
        var ready = recorder is null && !starting && exporting is null && !updating && !picking && !trimming;
        switch (what)
        {
            case "state": return State();
            case "windows":
                offered = Targets.Windows().Take(40).ToList();
                return new() { ["event"] = "windows", ["windows"] = new JsonArray([.. offered.Select(w => (JsonNode)new JsonObject { ["id"] = (long)w.Handle, ["title"] = Short(w.Title), ["app"] = w.App })]) };
            case "stop": StopRecording(); return null;
            case "pause": TogglePause(); return null;
            case "open": ComeForward(); return null;
        }
        if (!ready) return new() { ["event"] = "problem", ["text"] = "Taketwo is busy. Try again in a moment." };
        switch (what)
        {
            case "full": monitors = Targets.Monitors(); StartRecording(CaptureTarget.Of([.. monitors]), true); break;
            case "area": _ = PickArea(true); break;
            case "window":
                if (offered.FirstOrDefault(w => w.Handle == (nint)id) is not { } picked || !Native.IsWindow(picked.Handle)) return new() { ["event"] = "problem", ["text"] = "That window has closed." };
                StartRecording(CaptureTarget.Of(picked), true); break;
        }
        return null;
    }

    static byte[] Asset(string name)
    {
        using var s = AssetLoader.Open(new Uri("avares://Taketwo/Assets/" + name)); using var m = new MemoryStream(); s.CopyTo(m); return m.ToArray();
    }

    List<TrayItem> TrayMenu()
    {
        var divider = new TrayItem(null);
        if (recorder is { } r)
            return [new("Stop recording", StopRecording), new(r.Paused ? "Resume" : "Pause", TogglePause), divider, new("Stop, save and quit", Quit)];

        var ready = exporting is null && !starting && !updating && !picking && !trimming; var screens = Targets.Monitors();
        var items = new List<TrayItem> { new("Record full screen", () => StartRecording(CaptureTarget.Of([.. screens])), Enabled: ready) };
        if (screens.Count > 1)
            items.Add(new("Record one monitor", Enabled: ready, Items: screens.Select(m => new TrayItem($"{m.Label}, {m.Bounds.Width} × {m.Bounds.Height}", () => StartRecording(CaptureTarget.Of(m)))).ToList()));
        var windows = Targets.Windows().Take(30).Select(w => new TrayItem(Short(w.Title), () => StartRecording(CaptureTarget.Of(w)))).ToList();
        items.Add(new("Record a window", Enabled: ready && windows.Count > 0, Items: windows));
        monitors = screens; items.Add(new("Record an area…", () => _ = PickArea(), Enabled: ready));
        if (Area is { } last) items.Add(new($"Record last area, {last.Width} × {last.Height}", () => StartRecording(CaptureTarget.Part(last, screens)), Enabled: ready));
        items.AddRange([divider,
            new("Cursor", () => CursorTile.IsChecked = !settings.Cursor, settings.Cursor), new("PC sound", () => SoundTile.IsChecked = !settings.SystemSound, settings.SystemSound),
            new("Microphone", () => MicTile.IsChecked = !settings.Microphone, settings.Microphone),
            new("Copy when finished", () => CopyCheck.IsChecked = !settings.CopyWhenDone, settings.CopyWhenDone), divider,
            new("Open Taketwo", ComeForward), new("Trim a video…", () => { ComeForward(); _ = OpenAndTrim(); }, Enabled: ready),
            update is { } u ? new($"Update to {u.Version}", () => { ComeForward(); _ = InstallUpdate(); }, Enabled: ready && !updating) : new("Check for updates", () => { ComeForward(); _ = CheckForUpdate(true); }, Enabled: !updating), new("Open recordings folder", () => { try { Directory.CreateDirectory(settings.Folder); } catch { } Open(settings.Folder); }), divider, new("Quit", Quit, Enabled: !trimming)]);
        return items;
    }

    static string Short(string s) => s.Length > 60 ? s[..57] + "…" : s;

    /// <summary>Finishes and saves anything in progress first.</summary>
    void Quit()
    {
        quitting = true;
        if (recorder is not null || starting) { closeWhenDone = true; if (recorder is not null) StopRecording(); return; }
        if (exporting is not null) { closeWhenDone = true; return; }
        if (exported) DeleteMaster();
        tray?.Dispose(); tray = null; link?.Dispose();
        (Application.Current!.ApplicationLifetime as Avalonia.Controls.ApplicationLifetimes.IClassicDesktopStyleApplicationLifetime)?.Shutdown();
    }

    void OnClosing(object? sender, WindowClosingEventArgs e)
    {
        if (quitting || tray is null && recorder is null && exporting is null || e.CloseReason is WindowCloseReason.OSShutdown or WindowCloseReason.ApplicationShutdown) { tray?.Dispose(); return; }
        e.Cancel = true; Hide(); // the X tucks the app away by the clock
        if (!settings.TrayHintShown) { settings.TrayHintShown = true; settings.Save(); tray?.Say("Taketwo is still here", "Right-click this icon to record or quit."); }
    }
}
