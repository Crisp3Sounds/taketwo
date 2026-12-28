using System.Runtime.Intrinsics;
using System.Threading.Tasks;

namespace Taketwo.Core;

public static unsafe class Pixels
{
    static readonly ParallelOptions Threads = new() { MaxDegreeOfParallelism = Math.Clamp(Environment.ProcessorCount / 2, 1, 4) };

    static void Bands(int rows, int step, Action<int, int> work)
    {
        int n = Threads.MaxDegreeOfParallelism, units = rows / step;
        if (n == 1 || rows < 200) { work(0, rows); return; }
        Parallel.For(0, n, Threads, i => work(units * i / n * step, i == n - 1 ? rows : units * (i + 1) / n * step));
    }

    /// <summary>BGRA to NV12, BT.709 limited range. Width and height must be even.</summary>
    public static void BgraToNv12(nint srcPtr, int stride, int w, int h, byte[] dst)
    {
        if (dst.Length < w * h * 3 / 2) throw new ArgumentException("buffer too small");
        fixed (byte* pinned = dst)
        {
            var d = pinned;
            Bands(h, 2, (from, to) =>
            {
                var src = (byte*)srcPtr;
                for (var y = from; y < to; y++) Luma((uint*)(src + (long)y * stride), d + (long)y * w, w);
                for (var y = from; y < to; y += 2)
                {
                    var a = (uint*)(src + (long)y * stride); var b = (uint*)((byte*)a + stride);
                    var uv = d + (long)w * h + (long)(y / 2) * w;
                    for (var x = 0; x < w; x += 2)
                    {
                        uint p = a[x], q = a[x + 1], r = b[x], s = b[x + 1];
                        var rb = (p & 0xFF00FF) + (q & 0xFF00FF) + (r & 0xFF00FF) + (s & 0xFF00FF);
                        var g = (int)(((p >> 8) & 0xFF) + ((q >> 8) & 0xFF) + ((r >> 8) & 0xFF) + ((s >> 8) & 0xFF));
                        int bl = (int)(rb & 0xFFFF), rd = (int)(rb >> 16);
                        uv[x] = (byte)((-26 * rd - 86 * g + 112 * bl + 512 + 131072) >> 10);
                        uv[x + 1] = (byte)((112 * rd - 102 * g - 10 * bl + 512 + 131072) >> 10);
                    }
                }
            });
        }
    }

    static void Luma(uint* s, byte* d, int w)
    {
        var x = 0;
        if (Vector256.IsHardwareAccelerated)
        {
            var mask = Vector256.Create(0xFFu); var bias = Vector256.Create(16u * 256 + 128);
            Vector256<uint> Y(uint* p)
            {
                var v = Vector256.Load(p);
                return ((v & mask) * 16u + ((v >>> 8) & mask) * 157u + ((v >>> 16) & mask) * 47u + bias) >>> 8;
            }
            for (; x <= w - 32; x += 32)
                Vector256.Narrow(Vector256.Narrow(Y(s + x), Y(s + x + 8)), Vector256.Narrow(Y(s + x + 16), Y(s + x + 24))).Store(d + x);
        }
        for (; x < w; x++)
        {
            var p = s[x];
            d[x] = (byte)(((p & 0xFF) * 16 + ((p >> 8) & 0xFF) * 157 + ((p >> 16) & 0xFF) * 47 + 16 * 256 + 128) >> 8);
        }
    }

    /// <summary>Scales a frame to fit inside the output, keeping its shape, with black bars. Used when a recorded window is resized.</summary>
    public static void FitInto(nint srcPtr, int stride, int sw, int sh, byte[] dst, int w, int h)
    {
        Array.Clear(dst, 0, w * h * 4);
        if (sw < 1 || sh < 1) return;
        var k = Math.Min((double)w / sw, (double)h / sh);
        int ow = Math.Clamp((int)Math.Round(sw * k), 1, w), oh = Math.Clamp((int)Math.Round(sh * k), 1, h), ox = (w - ow) / 2, oy = (h - oh) / 2;
        fixed (byte* pinned = dst)
        {
            var d = pinned;
            Bands(oh, 1, (from, to) =>
            {
                for (var y = from; y < to; y++)
                {
                    var fy = Math.Clamp((int)(((y + 0.5) * sh / oh - 0.5) * 256), 0, (sh - 1) * 256);
                    int y0 = fy >> 8, wy = fy & 255, y1 = Math.Min(y0 + 1, sh - 1);
                    byte* r0 = (byte*)srcPtr + (long)y0 * stride, r1 = (byte*)srcPtr + (long)y1 * stride;
                    var o = d + ((long)(y + oy) * w + ox) * 4;
                    for (var x = 0; x < ow; x++, o += 4)
                    {
                        var fx = Math.Clamp((int)(((x + 0.5) * sw / ow - 0.5) * 256), 0, (sw - 1) * 256);
                        int x0 = (fx >> 8) * 4, wx = fx & 255, x1 = Math.Min(x0 + 4, (sw - 1) * 4);
                        for (var c = 0; c < 3; c++)
                        {
                            var t = r0[x0 + c] * (256 - wx) + r0[x1 + c] * wx; var b = r1[x0 + c] * (256 - wx) + r1[x1 + c] * wx;
                            o[c] = (byte)((t * (256 - wy) + b * wy + 32768) >> 16);
                        }
                    }
                }
            });
        }
    }
}
