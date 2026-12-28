using System.Linq;

namespace Taketwo.Core;

public sealed record Format(string Id, string Name, string Ext, string Hint, bool AudioOnly = false)
{
    public override string ToString() => Name;

    public static readonly Format[] All =
    [
        new("mp4", "MP4", ".mp4", "Plays everywhere. Saves instantly."),
        new("mkv", "MKV", ".mkv", "Good for editing and archiving. Saves instantly."),
        new("mov", "MOV", ".mov", "For Mac and Final Cut. Saves instantly."),
        new("webm", "WebM", ".webm", "For websites. Takes a while to convert."),
        new("avi", "AVI", ".avi", "For older software."),
        new("wmv", "WMV", ".wmv", "For older Windows software and PowerPoint."),
        new("gif", "GIF", ".gif", "Loops, no sound. Best under 30 seconds."),
        new("webp", "Animated WebP", ".webp", "Like GIF, but smaller and sharper."),
        new("mp3", "MP3", ".mp3", "Sound only.", true),
        new("m4a", "M4A", ".m4a", "Sound only.", true),
        new("wav", "WAV", ".wav", "Sound only, uncompressed.", true),
    ];

    public static Format Get(string? id) => All.FirstOrDefault(f => f.Id == id) ?? All[0];
}

public static class FfmpegArgs
{
    static readonly string[] Quiet = ["-hide_banner", "-loglevel", "error", "-nostdin", "-y"];

    /// <summary>quality: 0 small, 1 balanced, 2 high.</summary>
    public static string[] Encoder(string name, int quality, int fps)
    {
        string q = new[] { "28", "23", "18" }[quality], gop = (fps * 2).ToString();
        string[] v = name switch
        {
            "h264_nvenc" => ["-preset", fps > 60 ? "p2" : "p4", "-rc", "vbr", "-cq", q, "-b:v", "0"],
            "h264_amf" => ["-quality", fps > 60 ? "speed" : "balanced", "-rc", "cqp", "-qp_i", q, "-qp_p", q],
            "h264_qsv" => ["-preset", fps > 60 ? "veryfast" : "faster", "-global_quality", q],
            _ => ["-preset", fps > 120 ? "ultrafast" : fps > 60 ? "superfast" : "veryfast", "-crf", q],
        };
        return ["-c:v", name, .. v, "-g", gop];
    }

    public static string[] Record(string input, string output, string encoder, int quality, int fps, bool audio) =>
    [
        .. Quiet, "-probesize", "100M", "-analyzeduration", "0", "-f", "matroska", "-i", input,
        "-map", "0:v", .. audio ? new[] { "-map", "0:a" } : [],
        "-fps_mode", "cfr", "-r", fps.ToString(), .. Encoder(encoder, quality, fps),
        .. audio ? new[] { "-c:a", "pcm_s16le" } : [],
        "-max_muxing_queue_size", "4096", "-flush_packets", "1", "-f", "nut", output,
    ];

    /// <summary>One or more FFmpeg runs that turn the master recording into the requested format.</summary>
    public static string[][] Export(string master, string output, string format, bool audio, string scratch)
    {
        string[] input = [.. Quiet, "-progress", "pipe:1", "-i", master];
        string[] Sound(params string[] codec) => audio ? ["-map", "0:a", .. codec] : [];
        const string small = "scale='min(960,iw)':-2:flags=lanczos";
        return format switch
        {
            "mp4" => [[.. input, "-map", "0:v", .. Sound("-c:a", "aac", "-b:a", "192k"), "-c:v", "copy", "-movflags", "+faststart", output]],
            "mkv" => [[.. input, "-map", "0:v", .. Sound("-c:a", "aac", "-b:a", "192k"), "-c:v", "copy", output]],
            "mov" => [[.. input, "-map", "0:v", .. Sound("-c:a", "aac", "-b:a", "192k"), "-c:v", "copy", "-movflags", "+faststart", output]],
            "webm" => [[.. input, "-map", "0:v", .. Sound("-c:a", "libopus", "-b:a", "160k"), "-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0",
                        "-deadline", "realtime", "-cpu-used", "6", "-row-mt", "1", "-tile-columns", "2", output]],
            "avi" => [[.. input, "-map", "0:v", .. Sound("-c:a", "libmp3lame", "-b:a", "192k"), "-c:v", "mpeg4", "-vtag", "xvid", "-q:v", "3", output]],
            "wmv" => [[.. input, "-map", "0:v", .. Sound("-c:a", "wmav2", "-b:a", "192k"), "-c:v", "wmv2", "-q:v", "3", output]],
            "gif" =>
            [
                [.. input, "-vf", $"fps=15,{small},palettegen=stats_mode=diff", "-update", "1", "-frames:v", "1", scratch],
                [.. input, "-i", scratch, "-lavfi", $"fps=15,{small}[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle", "-an", output],
            ],
            "webp" => [[.. input, "-an", "-vf", $"fps=20,{small}", "-c:v", "libwebp_anim", "-quality", "75", "-compression_level", "3", "-loop", "0", output]],
            "mp3" => [[.. input, .. Sound("-c:a", "libmp3lame", "-q:a", "2"), output]],
            "m4a" => [[.. input, .. Sound("-c:a", "aac", "-b:a", "192k"), output]],
            "wav" => [[.. input, .. Sound("-c:a", "pcm_s16le"), output]],
            _ => throw new ArgumentException(format),
        };
    }
}
