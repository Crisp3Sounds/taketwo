using System.Buffers.Binary;
using System.IO;
using System.Text;

namespace Taketwo.Core;

/// <summary>Writes raw NV12 video and float audio as a live Matroska stream, so FFmpeg gets exact timestamps for both.</summary>
public sealed class MkvWriter(Stream output, int width, int height, bool audio)
{
    public const int SampleRate = 48000;

    public void WriteHeader()
    {
        var ms = new MemoryStream();
        Element(ms, 0x1A45DFA3, b =>
        {
            UInt(b, 0x4286, 1); UInt(b, 0x42F7, 1); UInt(b, 0x42F2, 4); UInt(b, 0x42F3, 8);
            Str(b, 0x4282, "matroska"); UInt(b, 0x4287, 4); UInt(b, 0x4285, 2);
        });
        Id(ms, 0x18538067); ms.WriteByte(0x01); for (var i = 0; i < 7; i++) ms.WriteByte(0xFF); // unknown length
        Element(ms, 0x1549A966, b =>
        {
            UInt(b, 0x2AD7B1, 1_000_000); Str(b, 0x4D80, "Taketwo"); Str(b, 0x5741, "Taketwo");
        });
        Element(ms, 0x1654AE6B, tracks =>
        {
            Element(tracks, 0xAE, t =>
            {
                UInt(t, 0xD7, 1); UInt(t, 0x73C5, 1); UInt(t, 0x83, 1); UInt(t, 0x9C, 0);
                Str(t, 0x86, "V_UNCOMPRESSED");
                Element(t, 0xE0, v =>
                {
                    UInt(v, 0xB0, (ulong)width); UInt(v, 0xBA, (ulong)height);
                    Bytes(v, 0x2EB524, "NV12"u8);
                    Element(v, 0x55B0, c => { UInt(c, 0x55B1, 1); UInt(c, 0x55B9, 1); UInt(c, 0x55BA, 1); UInt(c, 0x55BB, 1); });
                });
            });
            if (audio)
                Element(tracks, 0xAE, t =>
                {
                    UInt(t, 0xD7, 2); UInt(t, 0x73C5, 2); UInt(t, 0x83, 2); UInt(t, 0x9C, 0);
                    Str(t, 0x86, "A_PCM/FLOAT/IEEE");
                    Element(t, 0xE1, a =>
                    {
                        Id(a, 0xB5); a.WriteByte(0x88);
                        Span<byte> d = stackalloc byte[8]; BinaryPrimitives.WriteDoubleBigEndian(d, SampleRate); a.Write(d);
                        UInt(a, 0x9F, 2); UInt(a, 0x6264, 32);
                    });
                });
        });
        output.Write(ms.GetBuffer(), 0, (int)ms.Length);
    }

    public void WriteBlock(int track, long timeMs, ReadOnlySpan<byte> payload)
    {
        // One cluster per block: Timecode (8 byte uint) + SimpleBlock.
        Span<byte> h = stackalloc byte[4 + 8 + 10 + 1 + 8 + 4];
        BinaryPrimitives.WriteUInt32BigEndian(h, 0x1F43B675);
        long blockSize = 4 + payload.Length;
        Size8(h[4..], 10 + 1 + 8 + blockSize);
        h[12] = 0xE7; h[13] = 0x88; BinaryPrimitives.WriteInt64BigEndian(h[14..], timeMs);
        h[22] = 0xA3; Size8(h[23..], blockSize);
        h[31] = (byte)(0x80 | track); h[32] = 0; h[33] = 0; h[34] = 0x80;
        output.Write(h);
        output.Write(payload);
    }

    static void Size8(Span<byte> s, long v) => BinaryPrimitives.WriteUInt64BigEndian(s, (ulong)v | 0x0100_0000_0000_0000UL);

    static void Id(Stream s, uint id)
    {
        for (var shift = 24; shift >= 0; shift -= 8) if (id >> shift != 0) s.WriteByte((byte)(id >> shift));
    }

    static void Element(Stream s, uint id, Action<MemoryStream> body)
    {
        var b = new MemoryStream(); body(b); Bytes(s, id, b.ToArray());
    }

    static void Bytes(Stream s, uint id, ReadOnlySpan<byte> data)
    {
        Id(s, id); Span<byte> size = stackalloc byte[8]; Size8(size, data.Length); s.Write(size); s.Write(data);
    }

    static void Str(Stream s, uint id, string v) => Bytes(s, id, Encoding.UTF8.GetBytes(v));

    static void UInt(Stream s, uint id, ulong v)
    {
        Span<byte> d = stackalloc byte[8]; BinaryPrimitives.WriteUInt64BigEndian(d, v); Bytes(s, id, d);
    }
}
