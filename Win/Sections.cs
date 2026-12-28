using Interop.UIAutomationClient;

namespace Taketwo.Win;

/// <summary>Works out which windows, and which parts of them, sit under a point, so the area picker can snap to them.</summary>
public sealed class Sections : IDisposable
{
    readonly List<(nint Handle, Rect Frame)> windows; readonly Action<nint, List<Rect>> found;
    readonly AutoResetEvent wake = new(false); readonly object gate = new();
    (nint Window, int X, int Y)? wanted; volatile bool done;

    /// <param name="found">Called off the interface thread with the parts found inside a window.</param>
    public Sections(Action<nint, List<Rect>> found)
    {
        this.found = found;
        windows = Targets.Windows().Where(w => !Native.IsIconic(w.Handle)).Select(w => (w.Handle, Targets.Frame(w.Handle))).Where(w => w.Item2 is { Width: > 0, Height: > 0 }).ToList();
        new Thread(Search) { IsBackground = true, Name = "Sections" }.Start();
    }

    public IEnumerable<Rect> Frames => windows.Select(w => w.Frame);

    static bool Has(Rect r, int x, int y) => x >= r.Left && x < r.Right && y >= r.Top && y < r.Bottom;

    /// <summary>The front window at a point, with its built-in panels. App-drawn parts (web pages and the like) arrive later through the callback.</summary>
    public (nint Window, Rect Frame, List<Rect> Panels)? At(int x, int y)
    {
        var w = windows.FirstOrDefault(w => Has(w.Frame, x, y)); if (w.Handle == 0) return null;
        var panels = new List<Rect>();
        Native.EnumChildWindows(w.Handle, (c, _) => { if (Native.IsWindowVisible(c) && Native.GetWindowRect(c, out var r) && Has(r, x, y)) panels.Add(r); return true; }, 0);
        lock (gate) wanted = (w.Handle, x, y); wake.Set();
        return (w.Handle, w.Frame, panels);
    }

    void Search()
    {
        try
        {
            var ui = new CUIAutomation(); var all = ui.CreateTrueCondition(); var cache = ui.CreateCacheRequest(); cache.AddProperty(30001); // bounding rectangle
            while (!done)
            {
                wake.WaitOne(); if (done) return;
                (nint Window, int X, int Y) q; lock (gate) { if (wanted is not { } v) continue; q = v; wanted = null; }
                if (Native.IsHungAppWindow(q.Window)) continue;
                var parts = new List<Rect>();
                try
                {
                    var limit = Environment.TickCount64 + 600; var at = ui.ElementFromHandle(q.Window);
                    for (var depth = 0; depth < 30 && at is not null && Environment.TickCount64 < limit && !done; depth++)
                    {
                        var children = at.FindAllBuildCache(TreeScope.TreeScope_Children, all, cache); at = null; var smallest = long.MaxValue;
                        for (var i = 0; children is not null && i < Math.Min(children.Length, 400); i++)
                        {
                            var c = children.GetElement(i); var b = c.CachedBoundingRectangle; var r = new Rect { Left = b.left, Top = b.top, Right = b.right, Bottom = b.bottom };
                            if (!Has(r, q.X, q.Y) || (long)r.Width * r.Height >= smallest) continue;
                            smallest = (long)r.Width * r.Height; at = c; if (parts.Count <= depth) parts.Add(r); else parts[depth] = r;
                        }
                    }
                }
                catch (Exception) { /* the app doesn't describe itself; panels and the window still work */ }
                if (parts.Count > 0 && !done) found(q.Window, parts);
            }
        }
        catch (Exception e) { Log.Write("Section finder: " + e.Message); }
    }

    public void Dispose() { done = true; wake.Set(); }
}
