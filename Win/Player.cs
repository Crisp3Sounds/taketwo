using System.Diagnostics;
using System.Globalization;
using NAudio.CoreAudioApi;
using NAudio.Wave;

namespace Taketwo.Win;

/// <summary>Shows single pictures from a video and plays parts of it, using the bundled FFmpeg.</summary>
public sealed class Player(string file, bool audio, int width, int height, Action<byte[]> show, Action<double> moved, Action stopped) : IDisposable
{
    const int Rate = 30, Delay = 150;
    readonly object gate = new(); double? wanted; bool working, disposed; CancellationTokenSource? playing;

    static string T(double s) => Math.Max(0, s).ToString("0.###", CultureInfo.InvariantCulture);
    static string Fit(int w, int h) => $"scale={w}:{h}:force_original_aspect_ratio=decrease:flags=fast_bilinear,pad={w}:{h}:-1:-1,setsar=1,format=bgra";
    static readonly string[] Quiet = ["-hide_banner", "-loglevel", "error", "-nostdin"];

    public bool Playing => playing is not null;

    /// <summary>One picture. Null when the file has none at that time.</summary>
    public static byte[]? Still(string file, double at, int w, int h, bool exact = true)
    {
        using var p = Ffmpeg.Start([.. Quiet, .. exact ? Array.Empty<string>() : ["-noaccurate_seek"], "-ss", T(at), "-i", file, "-map", "0:v:0", "-frames:v", "1", "-vf", Fit(w, h), "-f", "rawvideo", "pipe:1"], true);
        _ = p.StandardError.ReadToEndAsync(); var px = new byte[w * h * 4];
        var n = p.StandardOutput.BaseStream.ReadAtLeast(px, px.Length, false); p.WaitForExit(); return n == px.Length ? px : null;
    }

    /// <summary>Shows the picture at a time. While dragging, only the newest request matters.</summary>
    public void Seek(double at)
    {
        lock (gate) { wanted = at; if (working || disposed) return; working = true; }
        Task.Run(() =>
        {
            while (true)
            {
                double t; lock (gate) { if (wanted is not { } w || disposed) { working = false; return; } t = w; wanted = null; }
                try { if (Still(file, t, width, height) is { } px && !Playing) show(px); } catch (Exception e) { Log.Write("Preview: " + e.Message); }
            }
        });
    }

    public void Play(double from, double to)
    {
        Stop(); var c = playing = new CancellationTokenSource();
        Task.Factory.StartNew(() =>
        {
            try { Run(from, to, c.Token); } catch (Exception e) { if (!c.IsCancellationRequested) Log.Write("Play: " + e.Message); }
            if (playing == c) { playing = null; stopped(); }
        }, CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);
    }

    public void Stop() { var c = playing; playing = null; c?.Cancel(); }

    void Run(double from, double to, CancellationToken stop)
    {
        using var video = Ffmpeg.Start([.. Quiet, "-ss", T(from), "-i", file, "-t", T(to - from), "-map", "0:v:0", "-vf", $"fps={Rate}," + Fit(width, height), "-f", "rawvideo", "pipe:1"], true);
        _ = video.StandardError.ReadToEndAsync(); using var k1 = stop.Register(() => Kill(video));
        Process? sound = null; WasapiOut? speaker = null;
        try
        {
            if (audio)
                try
                {
                    sound = Ffmpeg.Start([.. Quiet, "-ss", T(from), "-i", file, "-t", T(to - from), "-map", "0:a:0", "-ar", "48000", "-ac", "2", "-f", "s16le", "pipe:1"], true);
                    _ = sound.StandardError.ReadToEndAsync(); speaker = new WasapiOut(AudioClientShareMode.Shared, Delay);
                    speaker.Init(new RawSourceWaveStream(new Filled(sound.StandardOutput.BaseStream), new WaveFormat(48000, 16, 2)));
                }
                catch (Exception e) { Log.Write("Preview sound: " + e.Message); speaker?.Dispose(); speaker = null; }

            var pipe = video.StandardOutput.BaseStream; var px = new byte[width * height * 4]; Stopwatch? clock = null;
            for (var n = 0; !stop.IsCancellationRequested; n++)
            {
                if (pipe.ReadAtLeast(px, px.Length, false) < px.Length) break;
                if (clock is null) { speaker?.Play(); clock = Stopwatch.StartNew(); }
                var due = n * 1000.0 / Rate + (speaker is null ? 0 : Delay); // the speaker runs about this far behind
                var wait = due - clock.Elapsed.TotalMilliseconds; if (wait < -200) continue; // behind: skip pictures to stay with the sound
                if (wait > 1 && stop.WaitHandle.WaitOne((int)wait)) return;
                show(px.ToArray()); moved(Math.Min(to, from + (double)n / Rate));
            }
            if (!stop.IsCancellationRequested) moved(to);
            // Let the last of the sound finish.
            for (var i = 0; i < 60 && speaker?.PlaybackState == PlaybackState.Playing && !stop.WaitHandle.WaitOne(10); i++) { }
        }
        finally { try { speaker?.Stop(); speaker?.Dispose(); } catch { } if (sound is not null) { Kill(sound); sound.Dispose(); } Kill(video); }
    }

    static void Kill(Process p) { try { if (!p.HasExited) p.Kill(); } catch { } }

    public void Dispose() { lock (gate) { disposed = true; wanted = null; } Stop(); }

    /// <summary>Pipes hand over sound in small pieces. A speaker reads a short piece as the end, so fill each request.</summary>
    sealed class Filled(Stream inner) : Stream
    {
        public override int Read(byte[] b, int o, int n) => inner.ReadAtLeast(b.AsSpan(o, n), n, false);
        public override bool CanRead => true; public override bool CanSeek => false; public override bool CanWrite => false;
        public override long Length => long.MaxValue; public override long Position { get => 0; set { } }
        public override void Flush() { } public override long Seek(long o, SeekOrigin s) => throw new NotSupportedException();
        public override void SetLength(long v) => throw new NotSupportedException(); public override void Write(byte[] b, int o, int n) => throw new NotSupportedException();
    }
}
