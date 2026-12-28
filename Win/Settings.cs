using System.Text.Json;

namespace Taketwo.Win;

public sealed class Settings
{
    public static readonly int[] Rates = [30, 60, 90, 120, 144, 165, 240];
    /// <summary>Last chosen area: left, top, width, height in screen pixels.</summary>
    public int[]? Area { get; set; }
    public bool TrayHintShown { get; set; }
    /// <summary>Put each finished recording on the clipboard, ready to paste into a chat.</summary>
    public bool CopyWhenDone { get; set; } = true;
    public string Mode { get; set; } = "full";
    public bool Cursor { get; set; } = true;
    public bool SystemSound { get; set; } = true;
    public bool Microphone { get; set; }
    public string? MicrophoneId { get; set; }
    public string Format { get; set; } = "mp4";
    public int Quality { get; set; } = 1;
    public int Fps { get; set; } = 60;
    public string Folder { get; set; } = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyVideos), "Taketwo");

    static string File => Path.Combine(Ffmpeg.Home, "settings.json");
    /// <summary>The app was first called Screentake. Bring its settings, and any unsaved recording, along.</summary>
    public static void MoveFromOldName()
    {
        try
        {
            var old = Path.Combine(Path.GetDirectoryName(Ffmpeg.Home)!, "Screentake");
            if (!Directory.Exists(old) || Directory.Exists(Ffmpeg.Home)) return;
            Directory.Move(old, Ffmpeg.Home);
            var s = Load(); var videos = Environment.GetFolderPath(Environment.SpecialFolder.MyVideos);
            if (s.Folder == Path.Combine(videos, "Screentake")) { s.Folder = Path.Combine(videos, "Taketwo"); s.Save(); }
        }
        catch (Exception e) { Log.Write("Moving old settings: " + e.Message); }
    }

    public static Settings Load()
    {
        try
        {
            var s = JsonSerializer.Deserialize<Settings>(System.IO.File.ReadAllText(File)) ?? new();
            s.Quality = Math.Clamp(s.Quality, 0, 2); if (s.Area is not { Length: 4 }) s.Area = null; if (!Rates.Contains(s.Fps)) s.Fps = 60; return s;
        }
        catch { return new(); }
    }
    public void Save()
    {
        try { Directory.CreateDirectory(Ffmpeg.Home); System.IO.File.WriteAllText(File, JsonSerializer.Serialize(this)); } catch (Exception e) { Log.Write(e.Message); }
    }
}
