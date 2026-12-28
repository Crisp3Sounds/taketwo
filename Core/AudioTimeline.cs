namespace Taketwo.Core;

/// <summary>
/// Mixes several live sources onto the recording clock. Each source appends contiguously; when it goes quiet
/// (Windows sends nothing while no sound plays) or drifts, it is re-placed at the time its data arrived.
/// </summary>
public sealed class AudioTimeline
{
    const int Rate = MkvWriter.SampleRate, Tolerance = Rate * 80 / 1000;
    readonly float[] ring = new float[Rate * 20 * 2];
    readonly object gate = new();
    long read;

    public sealed class Source { internal long Next = long.MinValue; public float Peak; }

    int Capacity => ring.Length / 2;
    public long Position { get { lock (gate) return read; } }

    /// <param name="end">Clock position, in samples, at which the last of these samples was heard.</param>
    public void Add(Source source, long end, ReadOnlySpan<float> stereo)
    {
        var count = stereo.Length / 2; var peak = 0f;
        lock (gate)
        {
            var start = end - count;
            if (source.Next == long.MinValue || Math.Abs(start - source.Next) > Tolerance) source.Next = Math.Max(start, source.Next);
            // A source running ahead of the clock is trimmed instead of being pushed ever later.
            var at = source.Next;
            for (var i = 0; i < count; i++, at++)
            {
                float l = stereo[i * 2], r = stereo[i * 2 + 1];
                peak = Math.Max(peak, Math.Max(Math.Abs(l), Math.Abs(r)));
                if (at < read) continue;
                if (at >= read + Capacity || at > end + Tolerance) break;
                var k = (int)(at % Capacity) * 2; ring[k] += l; ring[k + 1] += r;
            }
            source.Next = at; source.Peak = peak;
        }
    }

    /// <summary>Takes the next samples as interleaved stereo, silence included.</summary>
    public void Read(Span<float> stereo)
    {
        lock (gate)
            for (var i = 0; i < stereo.Length; i += 2, read++)
            {
                var k = (int)(read % Capacity) * 2;
                stereo[i] = Math.Clamp(ring[k], -1, 1); stereo[i + 1] = Math.Clamp(ring[k + 1], -1, 1);
                ring[k] = ring[k + 1] = 0;
            }
    }
}
