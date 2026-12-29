using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Taketwo.Win;

/// <summary>
/// A private line other apps on this PC can use to control Taketwo, such as a chat app with a record button.
/// Only programs running as the same Windows user can connect. Each message is one line of JSON.
/// </summary>
public sealed class Link : IDisposable
{
    public const string Name = "taketwo-control";
    const int LongestLine = 4096;

    sealed class Client(NamedPipeServerStream pipe) { public readonly NamedPipeServerStream Pipe = pipe; public readonly SemaphoreSlim Turn = new(1); }

    readonly List<Client> clients = []; readonly CancellationTokenSource closing = new(); readonly Func<string, long, JsonObject?> handle; readonly Action changed;

    /// <param name="handle">Carries out a command and returns the answer, or null when there is none. Called off the interface thread.</param>
    /// <param name="changed">An app connected or left.</param>
    public Link(Func<string, long, JsonObject?> handle, Action changed) { this.handle = handle; this.changed = changed; _ = Task.Run(Listen); }

    public bool Connected { get { lock (clients) return clients.Count > 0; } }

    /// <summary>Leaves a note of where this copy of Taketwo is, so a connected app can start it.</summary>
    public static void LeaveAddress()
    {
        try { File.WriteAllText(Path.Combine(Ffmpeg.Home, "app.json"), new JsonObject { ["path"] = Environment.ProcessPath, ["version"] = Updater.Current.ToString() }.ToJsonString()); }
        catch (Exception e) { Log.Write("Address: " + e.Message); }
    }

    async Task Listen()
    {
        while (!closing.IsCancellationRequested)
        {
            NamedPipeServerStream? pipe = null;
            try
            {
                pipe = new NamedPipeServerStream(Name, PipeDirection.InOut, NamedPipeServerStream.MaxAllowedServerInstances, PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
                await pipe.WaitForConnectionAsync(closing.Token); _ = Serve(new Client(pipe));
            }
            catch (OperationCanceledException) { pipe?.Dispose(); return; }
            catch (Exception e) { pipe?.Dispose(); Log.Write("Link: " + e.Message); await Task.Delay(5000); }
        }
    }

    async Task Serve(Client c)
    {
        lock (clients) clients.Add(c); changed();
        try
        {
            if (handle("state", 0) is { } hello) await Write(c, hello);
            var buffer = new byte[1024]; var line = new MemoryStream();
            while (await c.Pipe.ReadAsync(buffer, closing.Token) is > 0 and var n)
                for (var i = 0; i < n; i++)
                {
                    if (buffer[i] != '\n') { if (line.Length >= LongestLine) return; line.WriteByte(buffer[i]); continue; }
                    var text = Encoding.UTF8.GetString(line.ToArray()); line.SetLength(0);
                    JsonObject? ask; try { ask = JsonNode.Parse(text) as JsonObject; } catch (JsonException) { return; }
                    string what; long id; try { what = ask?["do"]?.GetValue<string>() ?? ""; id = ask?["id"]?.GetValue<long>() ?? 0; } catch (Exception e) when (e is InvalidOperationException or FormatException) { return; }
                    if (handle(what, id) is { } answer) await Write(c, answer);
                }
        }
        catch (Exception e) when (e is IOException or OperationCanceledException or ObjectDisposedException) { }
        catch (Exception e) { Log.Write("Link: " + e.Message); }
        finally { lock (clients) clients.Remove(c); c.Pipe.Dispose(); if (!closing.IsCancellationRequested) changed(); }
    }

    static async Task Write(Client c, JsonObject message)
    {
        var bytes = Encoding.UTF8.GetBytes(message.ToJsonString() + "\n"); await c.Turn.WaitAsync();
        try { using var limit = new CancellationTokenSource(5000); await c.Pipe.WriteAsync(bytes, limit.Token); }
        catch (Exception e) when (e is IOException or OperationCanceledException or ObjectDisposedException or InvalidOperationException) { }
        finally { c.Turn.Release(); }
    }

    public void Tell(JsonObject message) { List<Client> now; lock (clients) now = [.. clients]; foreach (var c in now) _ = Write(c, message); }

    public void Dispose() { closing.Cancel(); lock (clients) foreach (var c in clients) c.Pipe.Dispose(); }
}
