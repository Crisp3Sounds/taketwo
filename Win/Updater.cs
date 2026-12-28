using System.Diagnostics;
using System.IO.Compression;
using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace Taketwo.Win;

/// <summary>A newer version, either published on GitHub or already sitting in Downloads.</summary>
public sealed record Update(Version Version, string? Url, string? Sha256, long Size, string? LocalZip);

public static class Updater
{
#if TESTFEED
    const string Repo = "http://127.0.0.1:8099/repos/Crisp3Sounds/taketwo";
#else
    const string Repo = "https://api.github.com/repos/Crisp3Sounds/taketwo";
#endif
    const string Package = "Taketwo.zip", Program = "Taketwo.exe";
    static readonly string Staging = Path.Combine(Ffmpeg.Home, "update"), KeyFile = Path.Combine(Ffmpeg.Home, "github.key");
    public const string KeyPage = "https://github.com/settings/personal-access-tokens/new";

    /// <summary>The read-only GitHub key for the private repository, encrypted so only this Windows account can read it.</summary>
    static string? Key()
    {
        try { return File.Exists(KeyFile) ? Encoding.UTF8.GetString(ProtectedData.Unprotect(File.ReadAllBytes(KeyFile), null, DataProtectionScope.CurrentUser)) : null; }
        catch (Exception e) { Log.Write("GitHub key could not be read: " + e.Message); return null; }
    }

    public static void SaveKey(string key)
    {
        Directory.CreateDirectory(Ffmpeg.Home);
        File.WriteAllBytes(KeyFile, ProtectedData.Protect(Encoding.UTF8.GetBytes(key.Trim()), null, DataProtectionScope.CurrentUser));
    }

    public static Version Current { get; } = Trim(typeof(Updater).Assembly.GetName().Version!);
    static Version Trim(Version v) => new(v.Major, v.Minor, Math.Max(0, v.Build));
    static Version? Parse(string? s) => Version.TryParse(s?.Trim().TrimStart('v', 'V'), out var v) ? Trim(v) : null;

    static HttpClient Client()
    {
        var c = new HttpClient { Timeout = Timeout.InfiniteTimeSpan }; c.DefaultRequestHeaders.UserAgent.ParseAdd("Taketwo/" + Current);
        // .NET drops this header when GitHub redirects the download to its file storage, so the key only ever goes to GitHub's API.
        if (Key() is { Length: > 0 } key) c.DefaultRequestHeaders.Authorization = new AuthenticationHeaderValue("Bearer", key);
        return c;
    }

    /// <returns>The newest update found, and a plain sentence when GitHub could not answer.</returns>
    public static async Task<(Update? Update, string? Problem, bool NeedsKey)> Check()
    {
        var local = await Task.Run(InDownloads); Update? online = null; string? problem = null; var needsKey = false;
        try
        {
            using var c = Client(); using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
            using var r = await c.GetAsync(Repo + "/releases/latest", limit.Token);
            var hasKey = c.DefaultRequestHeaders.Authorization is not null;
            if (r.StatusCode is HttpStatusCode.Unauthorized) { problem = "GitHub no longer accepts your key. Add a new one"; needsKey = true; }
            else if (r.StatusCode is HttpStatusCode.NotFound or HttpStatusCode.Forbidden)
            {
                // GitHub also answers "not found" for a private repository it won't show you, so ask about the repository itself.
                using var repo = hasKey ? await c.GetAsync(Repo, limit.Token) : null;
                if (repo?.IsSuccessStatusCode == true) problem = "No updates have been published yet";
                else { needsKey = true; problem = hasKey ? "Your GitHub key can't see the taketwo repository" : "Add a GitHub key to get updates online"; }
            }
            else
            {
                r.EnsureSuccessStatusCode();
                using var json = JsonDocument.Parse(await r.Content.ReadAsStringAsync(limit.Token)); var root = json.RootElement;
                if (Parse(root.GetProperty("tag_name").GetString()) is { } v && v > Current)
                    foreach (var a in root.GetProperty("assets").EnumerateArray())
                        if (a.GetProperty("name").GetString() == Package)
                        {
                            var url = a.GetProperty("url").GetString()!; var digest = a.TryGetProperty("digest", out var d) ? d.GetString() : null;
                            if (url.StartsWith(Repo + "/releases/assets/", StringComparison.OrdinalIgnoreCase) && digest?.StartsWith("sha256:") == true) online = new(v, url, digest[7..], a.GetProperty("size").GetInt64(), null);
                            else Log.Write($"Update {v} ignored: unexpected address or no checksum.");
                        }
            }
        }
        catch (Exception e) { Log.Write("Update check: " + e.Message); problem = "Couldn't reach GitHub to check for updates"; }
        return local is not null && (online is null || local.Version >= online.Version) ? (local, null, false) : (online, online is null ? problem : null, needsKey);
    }

    static Update? InDownloads()
    {
        Update? best = null;
        try
        {
            if (SHGetKnownFolderPath(new Guid("374DE290-123F-4565-9164-39C4925E467B"), 0, 0, out var folder) != 0) return null;
            foreach (var zip in Directory.EnumerateFiles(folder, "Taketwo*.zip"))
                try
                {
                    using var z = ZipFile.OpenRead(zip);
                    var note = z.Entries.FirstOrDefault(e => e.Name == "version.txt"); if (note is null || note.Length > 100) continue;
                    using var r = new StreamReader(note.Open());
                    if (Parse(r.ReadToEnd()) is { } v && v > (best?.Version ?? Current)) best = new(v, null, null, new FileInfo(zip).Length, zip);
                }
                catch { /* still downloading, or not ours */ }
        }
        catch (Exception e) { Log.Write("Downloads: " + e.Message); }
        return best;
    }

    /// <summary>Downloads and checks the new version, then hands over to it. The caller must quit straight afterwards.</summary>
    public static async Task Install(Update u, Action<double> progress)
    {
        var target = Environment.ProcessPath!; var folder = Path.GetDirectoryName(target)!;
        try { var probe = Path.Combine(folder, ".taketwo-write-test"); File.WriteAllText(probe, ""); File.Delete(probe); }
        catch { throw new InvalidOperationException("Windows won't let Taketwo change files in its folder. Move Taketwo somewhere like Documents, then try again."); }

        Directory.CreateDirectory(Staging); var zip = u.LocalZip ?? Path.Combine(Staging, Package);
        if (u.Url is not null)
        {
            using var c = Client(); c.DefaultRequestHeaders.Accept.ParseAdd("application/octet-stream"); // the file, not its description
            using var r = await c.GetAsync(u.Url, HttpCompletionOption.ResponseHeadersRead); r.EnsureSuccessStatusCode();
            using var hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
            using (var from = await r.Content.ReadAsStreamAsync()) using (var to = File.Create(zip))
            {
                var buffer = new byte[1 << 17]; long done = 0;
                while (true)
                {
                    using var stall = new CancellationTokenSource(TimeSpan.FromSeconds(60));
                    var n = await from.ReadAsync(buffer, stall.Token); if (n == 0) break;
                    hash.AppendData(buffer, 0, n); await to.WriteAsync(buffer.AsMemory(0, n)); done += n; progress((double)done / Math.Max(1, u.Size));
                }
            }
            if (!Convert.ToHexString(hash.GetHashAndReset()).Equals(u.Sha256, StringComparison.OrdinalIgnoreCase)) { File.Delete(zip); throw new InvalidOperationException("The download was damaged. Try again."); }
        }

        var next = Path.Combine(Staging, "Taketwo-new.exe");
        await Task.Run(() =>
        {
            using var z = ZipFile.OpenRead(zip);
            (z.Entries.FirstOrDefault(e => e.Name == Program) ?? throw new InvalidOperationException("That update file has no Taketwo in it.")).ExtractToFile(next, true);
        });
        var info = FileVersionInfo.GetVersionInfo(next);
        if (info.ProductName != "Taketwo" || new Version(info.FileMajorPart, info.FileMinorPart, info.FileBuildPart) != u.Version) { File.Delete(next); throw new InvalidOperationException("That update file isn't the version it says it is."); }

        // The new version does the swap once this one has closed. If it can't even start, nothing has changed.
        var start = new ProcessStartInfo(next) { UseShellExecute = false };
        foreach (var a in new[] { "--replace", target, Environment.ProcessId.ToString() }) start.ArgumentList.Add(a);
        using var p = Process.Start(start);
    }

    /// <summary>Runs in the new version: puts itself where the old one was and starts it from there.</summary>
    public static void Replace(string target, int oldProcess)
    {
        var backup = target + ".old"; var result = "--updated";
        try
        {
            try { using var p = Process.GetProcessById(oldProcess); p.WaitForExit(120_000); } catch (ArgumentException) { }
            var incoming = target + ".new"; File.Copy(Environment.ProcessPath!, incoming, true);
            for (var tries = 0; ; tries++)
                try { File.Move(target, backup, true); break; } catch (Exception) when (tries < 40) { Thread.Sleep(250); } // antivirus may hold it briefly
            try { File.Move(incoming, target); } catch { File.Move(backup, target); throw; }
        }
        catch (Exception e) { Log.Write("Update: " + e); result = "--update-failed"; }
        try { Process.Start(new ProcessStartInfo(target) { UseShellExecute = false, ArgumentList = { result, Environment.ProcessId.ToString() } })?.Dispose(); }
        catch (Exception e)
        {
            Log.Write("New version would not start, going back: " + e.Message);
            if (File.Exists(backup)) { File.Move(backup, target, true); Process.Start(target, "--update-failed")?.Dispose(); }
        }
    }

    /// <summary>Removes what an update leaves behind.</summary>
    public static void CleanUp()
    {
        var target = Environment.ProcessPath!;
        for (var i = 0; i < 20; i++)
        {
            try
            {
                File.Delete(target + ".old"); File.Delete(target + ".new"); if (Directory.Exists(Staging)) Directory.Delete(Staging, true); return;
            }
            catch { Thread.Sleep(500); }
        }
    }

    [DllImport("shell32")] static extern int SHGetKnownFolderPath(in Guid id, uint flags, nint token, [MarshalAs(UnmanagedType.LPWStr)] out string path);
}
