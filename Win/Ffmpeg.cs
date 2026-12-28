using System.Diagnostics;
using System.Globalization;
using System.IO.Compression;
using System.Reflection;
using System.Text;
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
            {
                using var p = Start(runs[n], true);
                using var stop = cancel.Register(() => { try { p.Kill(); } catch { } });
                var err = p.StandardError.ReadToEndAsync(CancellationToken.None);
                while (await p.StandardOutput.ReadLineAsync(CancellationToken.None) is { } line)
                    if (line.StartsWith("out_time_us=") && long.TryParse(line.AsSpan(12), NumberStyles.Integer, CultureInfo.InvariantCulture, out var us) && us > 0 && seconds > 0)
                        progress(Math.Min(1, (n + Math.Min(1, us / 1e6 / seconds)) / runs.Length));
                await p.WaitForExitAsync(CancellationToken.None);
                cancel.ThrowIfCancellationRequested();
                if (p.ExitCode != 0) throw new InvalidOperationException(LastLine(await err) ?? $"The {format.Name} file could not be made.");
            }
            File.Move(partial, output, true);
        }
        finally
        {
            try { File.Delete(partial); File.Delete(palette); } catch { }
        }
    }

    public static string? LastLine(string text) => text.Split('\n').Select(l => l.Trim()).LastOrDefault(l => l.Length > 0);
}
