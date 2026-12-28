using System.Globalization;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Layout;
using Avalonia.Media;
using Avalonia.Media.Imaging;
using Avalonia.Platform;
using Avalonia.Threading;
using Taketwo.Win;
using R = Taketwo.Win.Rect;

namespace Taketwo;

public enum AreaAction { Cancel, Keep, Record }

/// <summary>Covers every monitor with a still of itself so an area can be snapped to or drawn.</summary>
public sealed class AreaPicker
{
    readonly List<Overlay> overlays = []; readonly TaskCompletionSource<(AreaAction, R)> result = new(); readonly Sections sections;
    readonly Dictionary<nint, List<R>> parts = []; readonly HashSet<int> xs = [], ys = [];

    AreaPicker(List<MonitorTarget> monitors)
    {
        sections = new Sections((w, found) => Dispatcher.UIThread.Post(() => { parts[w] = found; foreach (var r in found) Edges(r); foreach (var o in overlays) o.Refresh(); }));
        foreach (var f in sections.Frames.Concat(monitors.Select(m => m.Bounds))) Edges(f);
        foreach (var m in monitors) overlays.Add(new Overlay(this, m, Targets.Thumbnail(m.Bounds, m.Bounds.Width, m.Bounds.Height)));
    }

    void Edges(R r) { xs.Add(r.Left); xs.Add(r.Right); ys.Add(r.Top); ys.Add(r.Bottom); }

    public static async Task<(AreaAction Action, R Area)> Pick(List<MonitorTarget> monitors)
    {
        var p = new AreaPicker(monitors);
        try { foreach (var o in p.overlays) o.Open(); return await p.result.Task; }
        finally { p.sections.Dispose(); foreach (var o in p.overlays) o.Close(); }
    }

    void Finish(AreaAction a, R r) => result.TrySetResult((a, r));
    void StartedOn(Overlay o) { foreach (var x in overlays) if (x != o) x.Reset(); }

    /// <summary>Snap choices at a point, smallest first: parts of the window, the window, then the whole monitor.</summary>
    List<R> Choices(int x, int y, R screen)
    {
        var list = new List<R>();
        if (sections.At(x, y) is { } hit)
        {
            list.AddRange(hit.Panels); if (parts.TryGetValue(hit.Window, out var more)) list.AddRange(more);
            list = list.Select(r => Clip(Clip(r, hit.Frame), screen)).Where(r => r.Width >= 80 && r.Height >= 50 && x >= r.Left && x < r.Right && y >= r.Top && y < r.Bottom).ToList();
            list.Add(Clip(hit.Frame, screen));
        }
        list.Add(screen);
        var tidy = new List<R>();
        foreach (var r in list.OrderBy(r => (long)r.Width * r.Height)) if (!tidy.Any(t => Near(t, r))) tidy.Add(r);
        return tidy;
    }

    static bool Near(R a, R b) => Math.Abs(a.Left - b.Left) < 7 && Math.Abs(a.Top - b.Top) < 7 && Math.Abs(a.Right - b.Right) < 7 && Math.Abs(a.Bottom - b.Bottom) < 7;
    static R Clip(R a, R b) => new() { Left = Math.Max(a.Left, b.Left), Top = Math.Max(a.Top, b.Top), Right = Math.Min(a.Right, b.Right), Bottom = Math.Min(a.Bottom, b.Bottom) };
    static int Snap(int v, HashSet<int> edges, int reach) { var best = v; var d = reach + 1; foreach (var e in edges) if (Math.Abs(e - v) < d) { d = Math.Abs(e - v); best = e; } return best; }

    sealed class Overlay : Window
    {
        const int Least = 32;
        readonly AreaPicker owner; readonly MonitorTarget monitor; readonly WriteableBitmap still; readonly View view; readonly StackPanel bar; readonly Border hint;
        List<R> choices = []; int level = -1; R? chosen; Point? press; string drag = ""; R start; (int X, int Y) mouse = (int.MinValue, 0); bool alt;

        public Overlay(AreaPicker owner, MonitorTarget monitor, byte[] pixels)
        {
            this.owner = owner; this.monitor = monitor; still = MainWindow.Picture(pixels, monitor.Bounds.Width, monitor.Bounds.Height);
            Title = "Choose an area"; SystemDecorations = SystemDecorations.None; Topmost = true; ShowInTaskbar = false; CanResize = false; WindowStartupLocation = WindowStartupLocation.Manual;
            Background = Brushes.Black; Position = new PixelPoint(monitor.Bounds.Left, monitor.Bounds.Top); Cursor = new Cursor(StandardCursorType.Cross);

            Button B(string text, string look, AreaAction a)
            {
                var b = new Button { Content = text, Cursor = new Cursor(StandardCursorType.Hand) }; b.Classes.Add(look); if (look == "rec") { b.FontSize = 14; b.Padding = new Thickness(18, 8); }
                b.Click += (_, _) => End(a); return b;
            }
            bar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, IsVisible = false, HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Top, Cursor = new Cursor(StandardCursorType.Arrow),
                Children = { B("Start recording", "rec", AreaAction.Record), B("Keep for later", "plain", AreaAction.Keep), B("Cancel", "plain", AreaAction.Cancel) } };
            hint = new Border { Background = new SolidColorBrush(Color.Parse("#E6141A33")), CornerRadius = new CornerRadius(8), Padding = new Thickness(16, 10), Margin = new Thickness(0, 28, 0, 0), HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Top, IsHitTestVisible = false,
                Child = new TextBlock { Foreground = Brushes.White, Text = "Click to snap, or drag to draw your own area. Scroll for a bigger or smaller part. Esc cancels." } };
            view = new View(this); Content = new Panel { Children = { view, hint, bar } };
        }

        public void Open()
        {
            Show(); // then exact pixels, whatever this monitor's scaling
            if (TryGetPlatformHandle() is { } h) Native.SetWindowPos(h.Handle, -1, monitor.Bounds.Left, monitor.Bounds.Top, monitor.Bounds.Width, monitor.Bounds.Height, 0x0040);
            if (monitor.Primary) Activate();
        }

        double Scale => Bounds.Width > 0 ? monitor.Bounds.Width / Bounds.Width : RenderScaling;
        (int X, int Y) Pixel(Point p) => (monitor.Bounds.Left + Math.Clamp((int)Math.Round(p.X * Scale), 0, monitor.Bounds.Width), monitor.Bounds.Top + Math.Clamp((int)Math.Round(p.Y * Scale), 0, monitor.Bounds.Height));
        Avalonia.Rect Local(R r) => new((r.Left - monitor.Bounds.Left) / Scale, (r.Top - monitor.Bounds.Top) / Scale, r.Width / Scale, r.Height / Scale);

        /// <summary>Usually the smallest useful part; scrolling moves up and down from there.</summary>
        int Level => choices.Count == 0 ? 0 : Math.Clamp(level >= 0 ? level : Math.Min(Math.Max(0, choices.FindIndex(r => r.Width >= 200 && r.Height >= 120)), Math.Max(0, choices.Count - 2)), 0, choices.Count - 1);
        R? Current => chosen ?? (choices.Count > 0 ? choices[Level] : null);

        public void Reset() { chosen = null; choices = []; press = null; drag = ""; level = -1; Update(); }
        public void Refresh() { if (chosen is null && press is null && choices.Count > 0) { choices = owner.Choices(mouse.X, mouse.Y, monitor.Bounds); Update(); } }

        void End(AreaAction a)
        {
            var r = Current ?? default; r.Right -= r.Width & 1; r.Bottom -= r.Height & 1; // video needs even sizes
            owner.Finish(a, r);
        }

        void Update()
        {
            bar.IsVisible = chosen is not null && press is null; hint.IsVisible = chosen is null && press is null;
            if (chosen is { } c)
            {
                var r = Local(c); bar.Margin = default; bar.Measure(Size.Infinity); var s = bar.DesiredSize;
                var y = r.Bottom + 12; if (y + s.Height > Bounds.Height - 8) y = r.Top - s.Height - 12; if (y < 8) y = Math.Max(8, r.Bottom - s.Height - 16);
                bar.Margin = new Thickness(Math.Clamp(r.Center.X - s.Width / 2, 8, Math.Max(8, Bounds.Width - s.Width - 8)), y, 0, 0);
            }
            view.InvalidateVisual();
        }

        /// <summary>Which edge or corner is under the pointer: some of l, r, t, b; "move" inside; "" outside.</summary>
        string Grip(Point p)
        {
            if (chosen is not { } c) return ""; var r = Local(c); const double n = 9;
            if (!r.Inflate(n).Contains(p)) return "";
            var g = (Math.Abs(p.X - r.Left) <= n ? "l" : Math.Abs(p.X - r.Right) <= n ? "r" : "") + (Math.Abs(p.Y - r.Top) <= n ? "t" : Math.Abs(p.Y - r.Bottom) <= n ? "b" : "");
            return g.Length > 0 ? g : "move";
        }

        static StandardCursorType Shape(string g) => g switch
        {
            "l" or "r" => StandardCursorType.SizeWestEast, "t" or "b" => StandardCursorType.SizeNorthSouth, "lt" or "rb" => StandardCursorType.TopLeftCorner,
            "rt" or "lb" => StandardCursorType.TopRightCorner, "move" => StandardCursorType.SizeAll, _ => StandardCursorType.Cross,
        };

        protected override void OnPointerPressed(PointerPressedEventArgs e)
        {
            base.OnPointerPressed(e); if (e.Handled || bar.IsPointerOver) return;
            var p = e.GetCurrentPoint(this); if (p.Properties.IsRightButtonPressed) { Back(); return; }
            if (!p.Properties.IsLeftButtonPressed) return;
            Activate(); owner.StartedOn(this); press = p.Position; drag = Grip(p.Position);
            if (e.ClickCount == 2 && drag == "move") { press = null; End(AreaAction.Record); return; }
            if (chosen is { } c && drag != "") start = c; else { var (x, y) = Pixel(p.Position); start = new() { Left = x, Top = y, Right = x, Bottom = y }; }
            e.Pointer.Capture(view); Update();
        }

        protected override void OnPointerMoved(PointerEventArgs e)
        {
            base.OnPointerMoved(e); var p = e.GetPosition(this); alt = e.KeyModifiers.HasFlag(KeyModifiers.Alt); var at = Pixel(p);
            if (press is not { } from)
            {
                if (chosen is not null) { Cursor = new Cursor(Shape(Grip(p))); return; }
                if (at == mouse) return; mouse = at; if (choices.Count == 0 || !Same(at)) level = -1;
                choices = owner.Choices(at.X, at.Y, monitor.Bounds); Update(); return;
            }
            if (drag == "" && Math.Abs(p.X - from.X) < 5 && Math.Abs(p.Y - from.Y) < 5) return; // still a click
            var b = monitor.Bounds; var reach = alt ? 0 : (int)(9 * Scale);
            int X(int v) => Math.Clamp(Snap(v, owner.xs, reach), b.Left, b.Right); int Y(int v) => Math.Clamp(Snap(v, owner.ys, reach), b.Top, b.Bottom);
            var r = start; int dx = (int)((p.X - from.X) * Scale), dy = (int)((p.Y - from.Y) * Scale);
            if (drag == "move")
            {
                int l = start.Left + dx, t = start.Top + dy; int sl = Snap(l, owner.xs, reach), sr = Snap(l + r.Width, owner.xs, reach), st = Snap(t, owner.ys, reach), sb = Snap(t + r.Height, owner.ys, reach);
                l = sl != l ? sl : sr - r.Width; t = st != t ? st : sb - r.Height; int w = r.Width, h = r.Height;
                l = Math.Clamp(l, b.Left, b.Right - w); t = Math.Clamp(t, b.Top, b.Bottom - h); r = new() { Left = l, Top = t, Right = l + w, Bottom = t + h };
            }
            else if (drag == "")
            {
                int x0 = X(start.Left), y0 = Y(start.Top), x1 = X(at.X), y1 = Y(at.Y);
                r = new() { Left = Math.Min(x0, x1), Top = Math.Min(y0, y1), Right = Math.Max(x0, x1), Bottom = Math.Max(y0, y1) };
            }
            else
            {
                if (drag.Contains('l')) r.Left = Math.Min(X(start.Left + dx), r.Right - Least); if (drag.Contains('r')) r.Right = Math.Max(X(start.Right + dx), r.Left + Least);
                if (drag.Contains('t')) r.Top = Math.Min(Y(start.Top + dy), r.Bottom - Least); if (drag.Contains('b')) r.Bottom = Math.Max(Y(start.Bottom + dy), r.Top + Least);
            }
            chosen = r; Update();
        }

        bool Same((int X, int Y) p) => Current is { } r && p.X >= r.Left && p.X < r.Right && p.Y >= r.Top && p.Y < r.Bottom;

        protected override void OnPointerReleased(PointerReleasedEventArgs e)
        {
            base.OnPointerReleased(e); if (press is not { } from) return; var p = e.GetPosition(this); press = null; e.Pointer.Capture(null);
            if (drag == "" && Math.Abs(p.X - from.X) < 5 && Math.Abs(p.Y - from.Y) < 5)
            {
                // A click takes the highlighted part. Clicking away from a finished area starts over.
                if (chosen is null) { mouse = Pixel(p); if (choices.Count == 0) choices = owner.Choices(mouse.X, mouse.Y, monitor.Bounds); chosen = Current; } else Reset();
            }
            else if (chosen is { } c && (c.Width < Least || c.Height < Least)) Reset();
            drag = ""; Update();
        }

        protected override void OnPointerWheelChanged(PointerWheelEventArgs e)
        {
            base.OnPointerWheelChanged(e); if (press is not null || choices.Count == 0) return;
            level = Math.Clamp(Level + (e.Delta.Y > 0 ? 1 : -1), 0, choices.Count - 1); if (chosen is not null) chosen = choices[level]; Update();
        }

        protected override void OnPointerExited(PointerEventArgs e) { base.OnPointerExited(e); if (chosen is null && press is null) { choices = []; mouse = (int.MinValue, 0); Update(); } }
        protected override void OnPointerEntered(PointerEventArgs e) { base.OnPointerEntered(e); if (!IsActive && owner.overlays.All(o => o.chosen is null)) Activate(); }

        void Back() { if (chosen is not null) Reset(); else owner.Finish(AreaAction.Cancel, default); }

        protected override void OnKeyDown(KeyEventArgs e)
        {
            var step = e.KeyModifiers.HasFlag(KeyModifiers.Control) ? 10 : 1; int dx = e.Key == Key.Left ? -step : e.Key == Key.Right ? step : 0, dy = e.Key == Key.Up ? -step : e.Key == Key.Down ? step : 0;
            if (e.Key == Key.Escape) Back();
            else if (e.Key == Key.Enter && Current is not null) End(AreaAction.Record);
            else if (chosen is { } c && (dx | dy) != 0)
            {
                var b = monitor.Bounds;
                if (e.KeyModifiers.HasFlag(KeyModifiers.Shift)) { c.Right = Math.Clamp(c.Right + dx, c.Left + Least, b.Right); c.Bottom = Math.Clamp(c.Bottom + dy, c.Top + Least, b.Bottom); }
                else { dx = Math.Clamp(dx, b.Left - c.Left, b.Right - c.Right); dy = Math.Clamp(dy, b.Top - c.Top, b.Bottom - c.Bottom); c.Left += dx; c.Right += dx; c.Top += dy; c.Bottom += dy; }
                chosen = c; Update();
            }
            else { base.OnKeyDown(e); return; }
            e.Handled = true;
        }

        sealed class View(Overlay o) : Control
        {
            static readonly IBrush Dim = new SolidColorBrush(Color.Parse("#8C0B1030")), Blue = new SolidColorBrush(Color.Parse("#2340E8"));

            public override void Render(DrawingContext g)
            {
                var all = new Avalonia.Rect(Bounds.Size); g.DrawImage(o.still, all);
                if (o.Current is not { } c) { g.FillRectangle(Dim, all); return; }
                var r = o.Local(c);
                g.FillRectangle(Dim, new(0, 0, all.Width, r.Top)); g.FillRectangle(Dim, new(0, r.Bottom, all.Width, Math.Max(0, all.Height - r.Bottom)));
                g.FillRectangle(Dim, new(0, r.Top, r.Left, r.Height)); g.FillRectangle(Dim, new(r.Right, r.Top, Math.Max(0, all.Width - r.Right), r.Height));
                g.DrawRectangle(new Pen(Brushes.White, 4), r); g.DrawRectangle(new Pen(Blue, 2), r);
                if (o.chosen is not null)
                    foreach (var p in new[] { r.TopLeft, r.TopRight, r.BottomLeft, r.BottomRight, new(r.Center.X, r.Top), new(r.Center.X, r.Bottom), new(r.Left, r.Center.Y), new(r.Right, r.Center.Y) })
                        g.DrawEllipse(Brushes.White, new Pen(Blue, 2), p, 6, 6);
                var text = new FormattedText($"{c.Width} × {c.Height}", CultureInfo.CurrentCulture, FlowDirection.LeftToRight, new Typeface(o.FontFamily, weight: FontWeight.SemiBold), 13, Brushes.White);
                var tag = new Avalonia.Rect(Math.Max(4, r.Left), r.Top >= 34 ? r.Top - 32 : r.Top + 8, text.Width + 16, 24); if (r.Top < 34) tag = tag.Translate(new Vector(8, 0));
                g.DrawRectangle(Blue, null, new RoundedRect(tag, 4)); g.DrawText(text, new Point(tag.X + 8, tag.Y + (24 - text.Height) / 2));
            }
        }
    }
}

/// <summary>Thin red lines just outside the area being recorded. Clicks go straight through them.</summary>
public sealed class AreaFrame
{
    readonly List<Window> sides = [];

    public AreaFrame(R a)
    {
        const int t = 3;
        foreach (var (x, y, w, h) in new[] { (a.Left - t, a.Top - t, a.Width + 2 * t, t), (a.Left - t, a.Bottom, a.Width + 2 * t, t), (a.Left - t, a.Top, t, a.Height), (a.Right, a.Top, t, a.Height) })
        {
            var s = new Window { SystemDecorations = SystemDecorations.None, Background = new SolidColorBrush(Color.Parse("#D91F2B")), Topmost = true, ShowInTaskbar = false, ShowActivated = false, CanResize = false, IsHitTestVisible = false,
                MinWidth = 0, MinHeight = 0, Width = 3, Height = 3, WindowStartupLocation = WindowStartupLocation.Manual, Position = new PixelPoint(x, y), Title = "Recorded area" };
            s.Show(); sides.Add(s);
            if (s.TryGetPlatformHandle() is not { } p) continue;
            Native.SetWindowLongPtr(p.Handle, -20, Native.GetWindowLongPtr(p.Handle, -20) | 0x20 | 0x80 | 0x80000 | 0x8000000); // click-through, no taskbar button, never active
            Native.SetWindowDisplayAffinity(p.Handle, 0x11); Native.SetWindowPos(p.Handle, -1, x, y, w, h, 0x0010);
        }
    }

    public void Close() { foreach (var s in sides) s.Close(); }
}
