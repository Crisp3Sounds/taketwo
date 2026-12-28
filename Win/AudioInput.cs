using System.Runtime.InteropServices;
using NAudio.CoreAudioApi;
using NAudio.Wave;
using NAudio.Wave.SampleProviders;
using Taketwo.Core;

namespace Taketwo.Win;

/// <summary>Feeds one sound device (what the PC plays, or a microphone) into the recording timeline.</summary>
public sealed class AudioInput : IDisposable
{
    sealed class Queue(int rate) : ISampleProvider
    {
        readonly Queue<float> data = new();
        public WaveFormat WaveFormat { get; } = WaveFormat.CreateIeeeFloatWaveFormat(rate, 2);
        public void Add(float v) => data.Enqueue(v);
        public int Count => data.Count;
        public int Read(float[] buffer, int offset, int count)
        {
            var n = Math.Min(count, data.Count); for (var i = 0; i < n; i++) buffer[offset + i] = data.Dequeue(); return n;
        }
    }

    readonly bool loopback; readonly string? deviceId; readonly AudioTimeline timeline; readonly Func<double?> clock;
    readonly AudioTimeline.Source source = new(); readonly object gate = new();
    WasapiCapture? capture; bool disposed;

    /// <summary>True once the device has delivered any sound data.</summary>
    public bool Awake { get; private set; }
    public float Peak { get { var p = source.Peak; source.Peak = 0; return p; } }

    /// <param name="clock">Seconds into the recording, or null while paused.</param>
    public AudioInput(bool loopback, string? deviceId, AudioTimeline timeline, Func<double?> clock)
    {
        this.loopback = loopback; this.deviceId = deviceId; this.timeline = timeline; this.clock = clock; Open();
    }

    void Open()
    {
        using var devices = new MMDeviceEnumerator();
        MMDevice? device = null;
        if (!loopback && deviceId is not null) try { device = devices.GetDevice(deviceId); if (device.State != DeviceState.Active) device = null; } catch { }
        device ??= devices.GetDefaultAudioEndpoint(loopback ? DataFlow.Render : DataFlow.Capture, loopback ? Role.Multimedia : Role.Communications);
        var c = loopback ? new WasapiLoopbackCapture(device) : new WasapiCapture(device, false, 40);
        var f = c.WaveFormat; int ch = f.Channels, bytes = f.BitsPerSample / 8;
        var isFloat = f.Encoding == WaveFormatEncoding.IeeeFloat || f is WaveFormatExtensible { SubFormat: var g } && g == new Guid("00000003-0000-0010-8000-00aa00389b71");
        var queue = new Queue(f.SampleRate);
        ISampleProvider resampled = f.SampleRate == MkvWriter.SampleRate ? queue : new WdlResamplingSampleProvider(queue, MkvWriter.SampleRate);
        var scratch = new float[MkvWriter.SampleRate * 2];
        c.DataAvailable += (_, e) =>
        {
            var now = clock(); var frames = e.BytesRecorded / (bytes * ch);
            if (frames == 0) return;
            Awake = true;
            var data = e.Buffer.AsSpan(0, e.BytesRecorded);
            float At(ReadOnlySpan<byte> d, int i) => bytes switch
            {
                4 when isFloat => MemoryMarshal.Read<float>(d[(i * 4)..]),
                4 => MemoryMarshal.Read<int>(d[(i * 4)..]) / 2147483648f,
                3 => ((d[i * 3] << 8 | d[i * 3 + 1] << 16 | d[i * 3 + 2] << 24) >> 8) / 8388608f,
                2 => MemoryMarshal.Read<short>(d[(i * 2)..]) / 32768f,
                _ => 0,
            };
            for (var i = 0; i < frames; i++)
            {
                var k = i * ch; float l = At(data, k), r = ch > 1 ? At(data, k + 1) : l;
                if (ch >= 6) // 5.1 and 7.1: fold centre and surrounds in, skip the subwoofer
                {
                    var m = At(data, k + 2) * .7f; l += m + At(data, k + 4) * .5f; r += m + At(data, k + 5) * .5f;
                    if (ch >= 8) { l += At(data, k + 6) * .5f; r += At(data, k + 7) * .5f; }
                }
                queue.Add(l); queue.Add(r);
            }
            var got = resampled.Read(scratch, 0, Math.Min(scratch.Length, (int)((long)queue.Count / 2 * MkvWriter.SampleRate / f.SampleRate) * 2));
            if (now is { } t && got > 0) timeline.Add(source, (long)(t * MkvWriter.SampleRate), scratch.AsSpan(0, got));
        };
        c.RecordingStopped += (_, e) =>
        {
            // Headphones unplugged or default device switched: carry on with whatever is default now.
            if (disposed || e.Exception is null) return;
            _ = Task.Run(async () =>
            {
                for (var i = 0; i < 20 && !disposed; i++)
                {
                    await Task.Delay(500);
                    try { lock (gate) { if (disposed) return; try { capture?.Dispose(); } catch { } capture = null; Open(); } return; } catch { }
                }
            });
        };
        c.StartRecording(); capture = c;
    }

    public void Dispose()
    {
        lock (gate) { disposed = true; try { capture?.StopRecording(); capture?.Dispose(); } catch { } }
    }

    public static List<(string Id, string Name)> Microphones()
    {
        try
        {
            using var e = new MMDeviceEnumerator();
            return e.EnumerateAudioEndPoints(DataFlow.Capture, DeviceState.Active).Select(d => (d.ID, d.FriendlyName)).ToList();
        }
        catch { return []; }
    }
}
