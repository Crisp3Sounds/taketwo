using System.Collections.Concurrent;
using System.Diagnostics;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using Taketwo.Core;

namespace Taketwo.Win;

public sealed record RecordOptions(CaptureTarget Target, bool Cursor, bool SystemSound, bool Microphone, string? MicrophoneId, int Fps, int Quality);
/// <param name="Name">What to call saved files; the time of recording when empty.</param>
public sealed record Take(string Master, bool HasAudio, double Seconds, string? Warning, string? Name = null);

/// <summary>Records to a high quality master file. Any export format is then made from that master.</summary>
public sealed class Recorder
{
    readonly RecordOptions options; readonly Stopwatch clock = new();
    volatile bool stopping, paused; volatile string? note;
    AudioInput? system, mic; readonly TaskCompletionSource started = new(TaskCreationOptions.RunContinuationsAsynchronously);

    public Task Started => started.Task;
    public Task<Take> Finished { get; }
    public TimeSpan Elapsed { get { lock (clock) return clock.Elapsed; } }
    public bool Paused => paused;
    public bool HasSound => options.SystemSound || options.Microphone;
    public float Peak => Math.Max(system?.Peak ?? 0, mic?.Peak ?? 0);

    public Recorder(RecordOptions options)
    {
        this.options = options;
        Finished = Task.Factory.StartNew(Run, CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);
        _ = Finished.ContinueWith(t => started.TrySetException(t.Exception!.InnerExceptions), TaskContinuationOptions.OnlyOnFaulted);
    }

    public void Stop() => stopping = true;
    public void SetPaused(bool value)
    {
        lock (clock) { if (!clock.IsRunning && !paused) return; paused = value; if (value) clock.Stop(); else clock.Start(); }
    }

    double? AudioClock() { lock (clock) return clock.IsRunning ? clock.Elapsed.TotalSeconds : null; }

    const string BasicNote = "This PC used basic capture, so anything covering the window was recorded too.";

    static IGrabber OpenGrabber(CaptureTarget target, bool cursor, int fps, out string? note)
    {
        note = null;
        try { return new WgcGrabber(target, cursor, fps); }
        catch (Exception e)
        {
            Log.Write("Graphics capture failed, using screen copy: " + e);
            if (target.Window != 0) note = BasicNote;
            return new GdiGrabber(target, cursor);
        }
    }

    Take Run()
    {
        var hardware = Ffmpeg.BestEncoder().GetAwaiter().GetResult();
        // A window that was minimized needs a moment to reach its real size.
        if (options.Target.Window != 0) for (var i = 0; i < 20 && Native.IsIconic(options.Target.Window); i++) Thread.Sleep(50);
        Thread.Sleep(250); // let our own window finish closing
        var basic = false;
        while (true)
        {
            string? n = null;
            using var grabber = basic ? new GdiGrabber(options.Target, options.Cursor) : OpenGrabber(options.Target, options.Cursor, options.Fps, out n);
            note = basic && options.Target.Window != 0 ? BasicNote : n;
            int w = grabber.Width & ~1, h = grabber.Height & ~1;
            if (w < 2 || h < 2) throw new InvalidOperationException("That window is too small to record.");
            var encoder = w > 4096 || h > 4096 || w < 256 || h < 256 ? "libx264" : hardware;
            try { return Record(grabber, w, h, encoder); }
            catch (EncoderException e) when (encoder != "libx264" && !stopping && Elapsed.TotalSeconds < 5)
            {
                Log.Write($"{encoder} failed, using the CPU encoder: {e.Message}");
                if (options.Fps <= 60) Ffmpeg.DistrustHardware(); hardware = "libx264"; lock (clock) { clock.Reset(); paused = false; }
            }
            catch (Exception e) when (e is not EncoderException && grabber is WgcGrabber && !stopping && !grabber.Ended && Elapsed.TotalSeconds < 5)
            {
                Log.Write("Graphics capture gave up, using screen copy: " + e.Message); basic = true; lock (clock) { clock.Reset(); paused = false; }
            }
        }
    }

    /// <summary>Work for the encoder thread: a new picture, a repeat of the last one, or sound up to a point in time.</summary>
    readonly record struct Block(long Time, byte[]? Picture, bool Repeat, double AudioUntil);

    sealed class EncoderException(string message) : Exception(message);

    Take Record(IGrabber grabber, int w, int h, string encoder)
    {
        var master = Path.Combine(Ffmpeg.Session, $"{DateTime.Now:yyyyMMdd-HHmmss-fff}.nut");
        var pipeName = "taketwo-" + Guid.NewGuid().ToString("N");
        var timeline = new AudioTimeline(); byte[]? fitted = null; var size = w * h * 3 / 2;
        var buffers = Math.Clamp((int)(300_000_000L / size), 3, 12);
        using var free = new BlockingCollection<byte[]>(); using var ready = new BlockingCollection<Block>();
        byte[]? frame = new byte[size]; var made = 1; Task? writer = null;
        const int chunk = MkvWriter.SampleRate / 100; // 10 ms
        var samples = new float[chunk * 2]; long audioMs = 0; var ended = false;

        using var pipe = new NamedPipeServerStream(pipeName, PipeDirection.Out, 1, PipeTransmissionMode.Byte, PipeOptions.Asynchronous, 0, Math.Clamp(size * 2, 1 << 20, 64 << 20));
        using var ff = Ffmpeg.Start(FfmpegArgs.Record(@"\\.\pipe\" + pipeName, master, encoder, options.Quality, options.Fps, HasSound), false);
        var errors = ff.StandardError.ReadToEndAsync();
        Native.timeBeginPeriod(1); Native.SetThreadExecutionState(0x80000003); // keep the screen awake
        try
        {
            OpenSound(timeline); // devices take a moment to wake, and nothing is kept until the clock starts
            using (var wait = new CancellationTokenSource(TimeSpan.FromSeconds(20)))
            {
                var connect = pipe.WaitForConnectionAsync(wait.Token);
                while (!connect.IsCompleted) { if (ff.HasExited) throw new IOException(); Thread.Sleep(5); }
                connect.GetAwaiter().GetResult();
            }

            void Convert(nint px, int stride, int gw, int gh)
            {
                if ((gw & ~1) == w && (gh & ~1) == h) { Pixels.BgraToNv12(px, stride, w, h, frame!); return; }
                fitted ??= new byte[w * h * 4];
                Pixels.FitInto(px, stride, gw, gh, fitted, w, h);
                unsafe { fixed (byte* p = fitted) Pixels.BgraToNv12((nint)p, w * 4, w, h, frame!); }
            }

            // A sleeping microphone can take a moment; don't start the clock and lose the first words.
            for (var i = 0; i < 150 && mic is { Awake: false } && !stopping; i++) Thread.Sleep(10);

            // Time zero is the first real picture, so recordings never open on black.
            var patience = Stopwatch.StartNew();
            while (!grabber.Grab(Convert))
            {
                if (stopping || grabber.Ended) throw new InvalidOperationException("Nothing was recorded.");
                if (patience.Elapsed.TotalSeconds > 3) throw new InvalidOperationException("That window isn't showing anything to record. Open it on screen and try again.");
                Thread.Sleep(5);
            }

            var mkv = new MkvWriter(pipe, w, h, HasSound);
            void WriteAudio(double until)
            {
                if (!HasSound) return;
                while (audioMs + 10 <= until)
                {
                    timeline.Read(samples); mkv.WriteBlock(2, audioMs, MemoryMarshal.AsBytes(samples.AsSpan())); audioMs += 10;
                }
            }

            // Sending pictures to the encoder happens on its own thread, so a slow moment there doesn't hold up capturing.
            writer = Task.Factory.StartNew(() =>
            {
                mkv.WriteHeader();
                byte[]? last = null;
                foreach (var b in ready.GetConsumingEnumerable())
                {
                    if (b.Picture is { } picture) { if (last is not null) free.Add(last); last = picture; }
                    if ((b.Picture is not null || b.Repeat) && last is not null) mkv.WriteBlock(1, b.Time, last);
                    WriteAudio(b.AudioUntil);
                }
            }, CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);

            lock (clock) clock.Start();
            ready.Add(new(0, frame, false, 0)); frame = null!;
            started.TrySetResult();

            byte[]? Buffer()
            {
                if (free.TryTake(out var b)) return b;
                if (made < buffers) { made++; return new byte[size]; }
                return null;
            }

            long tick = 0, lastMs = 0, late = 0, pictures = 0; double audioSent = 0; var interval = 1000.0 / options.Fps;
            while (!stopping)
            {
                if (grabber.Ended) { ended = true; break; }
                if (ff.HasExited || writer.IsFaulted) throw new IOException();
                if (paused) { Thread.Sleep(10); continue; }
                var ms = Elapsed.TotalMilliseconds; var due = (tick + 1) * interval;
                if (ms < due)
                {
                    Thread.Sleep(due - ms > 1.6 ? Math.Max(1, (int)(due - ms) - 1) : 0);
                    if (due - ms > 0.2) continue;
                }
                var now = Math.Max(tick + 1, (long)(ms / interval)); late += now - tick - 1; tick = now;
                var stamp = (long)Math.Round(tick * interval);
                if (frame is null && (frame = Buffer()) is null) late++; // the encoder is behind, so skip this picture
                else if (grabber.Grab(Convert)) { pictures++; ready.Add(new(stamp, frame, false, 0)); frame = null; lastMs = stamp; }
                // An unchanged screen is only repeated now and then, which keeps idle recording cheap.
                else if (stamp - lastMs >= 200) { ready.Add(new(stamp, null, true, 0)); lastMs = stamp; }
                if (ms - audioSent >= 50) { audioSent = ms; ready.Add(new(0, null, false, ms - 300)); }
            }
            SetPaused(true);
            var total = Elapsed.TotalMilliseconds;
            CloseSound();
            ready.Add(new((long)Math.Max(total, lastMs + 1), null, true, total)); ready.CompleteAdding();
            try { writer.Wait(); } catch (AggregateException) { throw new IOException(); }
            pipe.Flush(); pipe.WaitForPipeDrain(); pipe.Dispose();
            if (!ff.WaitForExit(60000)) ff.Kill();
            if (ff.ExitCode != 0) throw new IOException();
            Log.Write($"Recorded {w}x{h}, {options.Fps} fps, {encoder}, {grabber.GetType().Name}: {total / 1000:0.0}s, {pictures} new pictures, {late} of {tick} late");
            if (ended) note = "The window was closed, so recording stopped there.";
            else if (tick > options.Fps && late > tick / 10)
                note ??= $"Your PC kept up with about {options.Fps * (tick - late) / tick} of {options.Fps} fps. Try a lower frame rate, or record one window or monitor.";
            return new Take(master, HasSound, total / 1000, note);
        }
        catch (Exception e)
        {
            CloseSound(); ready.CompleteAdding();
            try { if (e is not IOException) writer?.Wait(3000); } catch { }
            pipe.Dispose(); // lets the encoder finish the file properly
            try { writer?.Wait(3000); } catch { }
            if (!ff.WaitForExit(8000)) { ff.Kill(); ff.WaitForExit(2000); }
            var encoding = e is IOException;
            var why = encoding ? Ffmpeg.LastLine(errors.GetAwaiter().GetResult()) ?? "the encoder quit" : e.Message;
            Log.Write($"{encoder} {w}x{h} stopped after {Elapsed.TotalSeconds:0.0}s: {why} {(encoding ? "" : e)}");
            // A full disk or graphics driver reset part-way still leaves a playable recording behind.
            if (Elapsed.TotalSeconds >= 5 && File.Exists(master) && new FileInfo(master).Length > 20_000)
                return new Take(master, HasSound, Elapsed.TotalSeconds, "Recording stopped early (" + why.TrimEnd('.') + "). Everything up to then was kept.");
            try { File.Delete(master); } catch { }
            if (encoding) throw new EncoderException("The video encoder stopped: " + why);
            throw;
        }
        finally { Native.timeEndPeriod(1); Native.SetThreadExecutionState(0x80000000); }
    }

    void OpenSound(AudioTimeline timeline)
    {
        if (options.SystemSound)
            try { system = new AudioInput(true, null, timeline, AudioClock); }
            catch (Exception e) { Log.Write("System sound: " + e); note = "PC sound could not be recorded. Check that a speaker or headset is connected."; }
        if (options.Microphone)
            try { mic = new AudioInput(false, options.MicrophoneId, timeline, AudioClock); }
            catch (Exception e) { Log.Write("Microphone: " + e); note = "The microphone could not be recorded. Check Windows Settings, Privacy, Microphone."; }
    }

    void CloseSound() { system?.Dispose(); mic?.Dispose(); system = mic = null; }
}

public static class Log
{
    static readonly object gate = new();
    public static void Write(string text)
    {
        try
        {
            lock (gate)
            {
                Directory.CreateDirectory(Ffmpeg.Home); var file = Path.Combine(Ffmpeg.Home, "log.txt");
                if (File.Exists(file) && new FileInfo(file).Length > 1_000_000) File.Delete(file);
                File.AppendAllText(file, $"{DateTime.Now:yyyy-MM-dd HH:mm:ss} {text}{Environment.NewLine}");
            }
        }
        catch { }
    }
}
