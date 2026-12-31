namespace SpacetimeDB;

using System;
using System.Collections.Generic;
using System.Diagnostics.CodeAnalysis;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

public sealed partial class Ai
{
    public Result<ChatStream, AiError> ChatStream(ChatRequest request) =>
        Ai.Call(() =>
        {
            var body = ChatBody(request);
            body["stream"] = true;
            var stream = http.OpenStream(Request("chat/completions", body));
            try
            {
                var status = stream.Response.StatusCode;
                if (status is < 200 or >= 300)
                {
                    using var bytes = new MemoryStream();
                    while (stream.Read() is { } chunk)
                        bytes.Write(chunk);
                    JsonObject? error = null;
                    try
                    {
                        error =
                            (JsonNode.Parse(bytes.ToArray()) as JsonObject)?["error"] as JsonObject;
                    }
                    catch (JsonException) { }
                    throw Ai.ReplyError(error, status, openRouterKey is not null);
                }
                return new ChatStream(stream, openRouterKey is not null);
            }
            catch
            {
                stream.Dispose();
                throw;
            }
        });
}

/// <summary>Dispose the stream to stop reading. A completed call can still incur a charge.</summary>
[Experimental("STDB_UNSTABLE")]
public sealed class ChatStream : IDisposable
{
    private readonly HttpStream stream;
    private readonly bool fromOpenRouter;
    private readonly IEnumerator<string> events;
    private readonly SortedDictionary<
        int,
        (string Id, string Name, StringBuilder Arguments)
    > tools = [];
    private readonly StringBuilder text = new();
    private ChatUsage usage;
    private string reason = "";
    private JsonObject? last;
    private bool done;
    private bool closed;

    internal ChatStream(HttpStream stream, bool fromOpenRouter)
    {
        this.stream = stream;
        this.fromOpenRouter = fromOpenRouter;
        events = Events(stream).GetEnumerator();
    }

    private static IEnumerable<string> Events(HttpStream source)
    {
        using var bytes = new MemoryStream();
        var utf8 = new UTF8Encoding(false, true);
        while (source.Read() is { } chunk)
        {
            foreach (var b in chunk)
            {
                if (b == '\r')
                    continue;
                if (b == '\n' && bytes.Length > 0 && bytes.GetBuffer()[bytes.Length - 1] == '\n')
                {
                    var lines = utf8.GetString(bytes.GetBuffer(), 0, (int)bytes.Length).Split('\n');
                    bytes.SetLength(0);
                    var data = string.Join(
                        "\n",
                        lines
                            .Where(line => line.StartsWith("data:", StringComparison.Ordinal))
                            .Select(line => line[5..].TrimStart())
                    );
                    if (data.Length > 0)
                        yield return data;
                }
                else
                {
                    bytes.WriteByte(b);
                }
            }
        }
    }

    /// <summary>Read the next text fragment. A null value indicates completion.</summary>
    public Result<string?, AiError> ReadNext() => Ai.Call(Read);

    /// <summary>Read any remaining events and return the assembled response.</summary>
    public Result<ChatResponse, AiError> Response() =>
        Ai.Call(() =>
        {
            while (Read() is not null) { }
            return new ChatResponse
            {
                Text = text.Length > 0 ? text.ToString() : null,
                ToolCalls =
                [
                    .. tools.Values.Select(t => new ToolCall(t.Id, t.Name, t.Arguments.ToString())),
                ],
                FinishReason = reason,
                Usage = usage,
                Body = last,
            };
        });

    private string? Read()
    {
        if (done)
            return null;
        try
        {
            while (!closed && events.MoveNext())
            {
                var data = events.Current;
                if (data == "[DONE]")
                {
                    done = true;
                    Dispose();
                    return null;
                }
                last =
                    JsonNode.Parse(data) as JsonObject
                    ?? throw Ai.UpstreamError("Invalid chat event.");
                if (last["error"] is not null)
                    throw Ai.ReplyError(last["error"] as JsonObject, 502, fromOpenRouter);
                usage = Ai.ChatUsageOf(last, usage);
                var choice = (last["choices"] as JsonArray)?.FirstOrDefault() as JsonObject;
                reason = Ai.StringOf(choice?["finish_reason"]) ?? reason;
                var delta = choice?["delta"] as JsonObject;
                foreach (var part in delta?["tool_calls"] as JsonArray ?? [])
                {
                    var index = part?["index"]?.GetValue<int>() ?? 0;
                    if (!tools.TryGetValue(index, out var call))
                        call = ("", "", new StringBuilder());
                    var function = part?["function"] as JsonObject;
                    tools[index] = (
                        call.Id.Length > 0 ? call.Id : Ai.StringOf(part?["id"]) ?? "",
                        call.Name.Length > 0 ? call.Name : Ai.StringOf(function?["name"]) ?? "",
                        call.Arguments.Append(Ai.StringOf(function?["arguments"]))
                    );
                }
                var content = Ai.StringOf(delta?["content"]) ?? "";
                if (content.Length > 0)
                {
                    text.Append(content);
                    return content;
                }
            }
            throw Ai.UpstreamError("Incomplete chat stream.");
        }
        catch (Exception error)
        {
            Dispose();
            throw error as AiError ?? Ai.UpstreamError("The chat stream failed.");
        }
    }

    public void Dispose()
    {
        closed = true;
        events.Dispose();
        stream.Dispose();
    }
}
