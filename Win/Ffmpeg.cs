using System.Diagnostics;
using System.Globalization;
using System.IO.Compression;
using System.Reflection;
using System.Text;
using System.Text.RegularExpressions;
using Taketwo.Core;

namespace Taketwo.Win;

public static class Ffmpeg
{
    public static readonly string Home = System.IO.Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Taketwo");
    public static readonly string Session = System.IO.Path.Combine(Home, "session");
    static string? path; static Task<string>? encoder; static readonly object gate = new();

    /// <summary>Unpacks the bundled FFmpeg the first time the app runs.</summary>
    public static string Path()
    {
        lock (gate)
        {
            if (path is not null) return path;
            var bin = System.IO.Path.Combine(Home, "bin"); Directory.CreateDirectory(bin); Directory.CreateDirectory(Session);
            var exe = System.IO.Path.Combine(bin, "ffmpeg-9.0.2.exe");
            if (!File.Exists(exe))
            {
                var temp = exe + "." + Environment.ProcessId;
                using (var packed = Assembly.GetExecutingAssembly().GetManifestResourceStream("ffmpeg.br")!)
                using (var plain = new BrotliStream(packed, CompressionMode.Decompress))
                using (var file = File.Create(temp)) plain.CopyTo(file, 1 << 20);
                File.Move(temp, exe, true);
            }
            return path = exe;
        }
    }

    public static Process Start(IEnumerable<string> args, bool readOutput)
    {
        var i = new ProcessStartInfo(Path()) { UseShellExecute = false, CreateNoWindow = true, RedirectStandardError = true, RedirectStandardOutput = readOutput, StandardErrorEncoding = Encoding.UTF8, WorkingDirectory = Session };
        foreach (var a in args) i.ArgumentList.Add(a);
        return Process.Start(i) ?? throw new InvalidOperationException("The video encoder could not start.");
    }

    /// <summary>The graphics card's H.264 encoder if it really works on this PC, otherwise the CPU one.</summary>
    public static Task<string> BestEncoder() { lock (gate) return encoder ??= Task.Run(Detect); }
    public static void DistrustHardware() { lock (gate) encoder = Task.FromResult("libx264"); }

    static string Detect()
    {
        foreach (var name in new[] { "h264_nvenc", "h264_amf", "h264_qsv" })
            try
            {
                using var p = Start(["-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=60:d=0.2,format=nv12", .. FfmpegArgs.Encoder(name, 1, 60), "-f", "null", "-"], false);
                var err = p.StandardError.ReadToEndAsync();
                if (!p.WaitForExit(8000)) { p.Kill(); continue; }
                if (p.ExitCode == 0 && err.Result.Trim().Length == 0) return name;
            }
            catch (Exception) { }
        return "libx264";
    }

    public static async Task Export(string master, string output, Format format, bool audio, double seconds, Action<double> progress, CancellationToken cancel)
    {
        var partial = System.IO.Path.Combine(System.IO.Path.GetDirectoryName(output)!, "." + System.IO.Path.GetFileNameWithoutExtension(output) + ".partial" + format.Ext);
        var palette = System.IO.Path.Combine(Session, "palette.png");
        try
        {
            var runs = FfmpegArgs.Export(master, partial, format.Id, audio, palette);
            for (var n = 0; n < runs.Length; n++)
                await Follow(runs[n], seconds, p => progress((n + p) / runs.Length), cancel, $"The {format.Name} file could not be made.");
            File.Move(partial, output, true);
        }
        finally
        {
            try { File.Delete(partial); File.Delete(palette); } catch { }
        }
    }

    /// <summary>Runs FFmpeg to the end, reporting progress from 0 to 1.</summary>
    static async Task Follow(string[] args, double seconds, Action<double> progress, CancellationToken cancel, string failure)
    {
        using var p = Start(args, true);
        using var stop = cancel.Register(() => { try { p.Kill(); } catch { } });
        var err = p.StandardError.ReadToEndAsync(CancellationToken.None);
        while (await p.StandardOutput.ReadLineAsync(CancellationToken.None) is { } line)
            if (line.StartsWith("out_time_us=") && long.TryParse(line.AsSpan(12), NumberStyles.Integer, CultureInfo.InvariantCulture, out var us) && us > 0 && seconds > 0)
                progress(Math.Min(1, us / 1e6 / seconds));
        await p.WaitForExitAsync(CancellationToken.None);
        cancel.ThrowIfCancellationRequested();
        if (p.ExitCode != 0) throw new InvalidOperationException(LastLine(await err) ?? failure);
    }

    public sealed record Details(double Seconds, bool HasAudio, int Width, int Height, double Fps);

    /// <summary>Length, size and frame rate of a video, or null when it isn't one.</summary>
    public static Details? Probe(string file)
    {
        using var p = Start(["-hide_banner", "-nostdin", "-i", file], false); var info = p.StandardError.ReadToEnd(); p.WaitForExit();
        double N(string s) => double.Parse(s, CultureInfo.InvariantCulture);
        var v = Regex.Match(info, @"Stream #0.*?Video: .*"); if (!v.Success) return null;
        var size = Regex.Match(v.Value, @"[ ,](\d{2,5})x(\d{2,5})"); var rate = Regex.Match(v.Value, @"([\d.]+) fps"); var d = Regex.Match(info, @"Duration: (\d+):(\d+):([\d.]+)");
        return new(d.Success ? N(d.Groups[1].Value) * 3600 + N(d.Groups[2].Value) * 60 + N(d.Groups[3].Value) : 0, Regex.IsMatch(info, "Stream #0.*Audio:"),
            size.Success ? (int)N(size.Groups[1].Value) : 0, size.Success ? (int)N(size.Groups[2].Value) : 0, rate.Success ? Math.Clamp(N(rate.Groups[1].Value), 1, 240) : 60);
    }

    /// <summary>
    /// Makes a new master holding only the chosen part. The picture is encoded again rather than copied: copying can only start at
    /// certain frames, and would leave the moments you cut off hidden inside the file.
    /// </summary>
    public static async Task<Take> Trim(Take source, double from, double length, double fps, Action<double> progress, CancellationToken cancel)
    {
        var output = System.IO.Path.Combine(Session, $"{DateTime.Now:yyyyMMdd-HHmmss-fff}-trim.nut"); var size = await Task.Run(() => Probe(source.Master));
        var encoder = size is null || size.Width > 4096 || size.Height > 4096 || size.Width < 256 || size.Height < 256 ? "libx264" : await BestEncoder();
        string T(double v) => v.ToString("0.######", CultureInfo.InvariantCulture);
        string[] Args(string e) =>
        [
            "-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-progress", "pipe:1", "-ss", T(from), "-i", source.Master, "-t", T(length), "-map", "0:v:0", .. source.HasAudio ? new[] { "-map", "0:a:0" } : [],
            "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2,setsar=1,format=nv12", "-fps_mode", "cfr", "-r", T(fps), .. FfmpegArgs.Encoder(e, 2, (int)Math.Ceiling(fps)),
            .. source.HasAudio ? new[] { "-c:a", "pcm_s16le", "-ar", "48000", "-ac", "2" } : [], "-map_metadata", "-1", "-f", "nut", output,
        ];
        try
        {
            try { await Follow(Args(encoder), length, progress, cancel, "The video could not be trimmed."); }
            catch (InvalidOperationException e) when (encoder != "libx264") { Log.Write($"Trim with {encoder} failed, using the CPU encoder: {e.Message}"); await Follow(Args("libx264"), length, progress, cancel, "The video could not be trimmed."); }
        }
        catch { try { File.Delete(output); } catch { } throw; }
        return new Take(output, source.HasAudio, length, null, source.Name);
    }

    public static string? LastLine(string text) => text.Split('\n').Select(l => l.Trim()).LastOrDefault(l => l.Length > 0);
}
