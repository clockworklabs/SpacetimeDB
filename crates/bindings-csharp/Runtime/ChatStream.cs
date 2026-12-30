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
                if (
                    status is < 200 or >= 300
                    || stream.Response.Headers.Any(header =>
                        header.Name.Equals("content-type", StringComparison.OrdinalIgnoreCase)
                        && Encoding
                            .ASCII.GetString(header.Value)
                            .Split(';')[0]
                            .Trim()
                            .Equals("application/json", StringComparison.OrdinalIgnoreCase)
                    )
                )
                {
                    using var bytes = new MemoryStream();
                    while (stream.Read() is { } chunk)
                    {
                        if (bytes.Length + chunk.Length > 1024 * 1024)
                            throw Ai.UpstreamError("Response too large.");
                        bytes.Write(chunk);
                    }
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
    private readonly bool direct;
    private readonly IEnumerator<string> events;
    private readonly List<(string Id, string Name, StringBuilder Arguments)> tools = [];
    private int outputBytes;
    private readonly StringBuilder text = new();
    private ChatUsage usage;
    private string reason = "";
    private JsonObject? last;
    private List<ToolCall>? completedTools;
    private bool closed;

    internal ChatStream(HttpStream stream, bool direct)
    {
        this.stream = stream;
        this.direct = direct;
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
                    if (bytes.Length > 1024 * 1024)
                        throw Ai.UpstreamError("Chat event too large.");
                    bytes.WriteByte(b);
                }
            }
        }
    }

    /// <summary>Read the next text fragment. A null value indicates completion.</summary>
    public Result<string?, AiError> ReadNext() => Ai.Call(Read);

    /// <summary>Read any remaining events and return the assembled reply.</summary>
    public Result<ChatReply, AiError> Reply() =>
        Ai.Call(() =>
        {
            while (Read() is not null) { }
            return new ChatReply
            {
                Text = text.Length > 0 ? text.ToString() : null,
                ToolCalls = completedTools!,
                FinishReason = reason,
                Usage = usage,
                Body = last,
            };
        });

    // OpenRouter repeats the finish reason in its final usage event.
    private bool IsFinalUsage(JsonObject choice, string? finish) =>
        finish == reason
        && last?["usage"] is JsonObject counts
        && (
            counts["cost"]?.GetValueKind() == JsonValueKind.Number
            || counts["prompt_tokens"]?.GetValueKind() == JsonValueKind.Number
            || counts["completion_tokens"]?.GetValueKind() == JsonValueKind.Number
        )
        && choice["delta"] is JsonObject delta
        && Ai.StringOf(delta["content"]) == ""
        && delta.All(field => field.Key is "content" or "role");

    private string? Read()
    {
        if (completedTools is not null)
            return null;
        try
        {
            while (!closed && events.MoveNext())
            {
                var data = events.Current;
                if (data == "[DONE]")
                {
                    var calls = tools.ConvertAll(t => new ToolCall(
                        t.Id,
                        t.Name,
                        t.Arguments.ToString()
                    ));
                    if (reason.Length == 0 || !Ai.HasOutput(text.Length > 0, calls))
                        break;
                    completedTools = calls;
                    tools.Clear();
                    Dispose();
                    return null;
                }
                last =
                    JsonNode.Parse(data) as JsonObject
                    ?? throw Ai.UpstreamError("Invalid chat event.");
                var choices = last["choices"] as JsonArray;
                var choice = choices?.FirstOrDefault() as JsonObject;
                var finish = Ai.StringOf(choice?["finish_reason"]);
                if (last["error"] is not null || finish == "error")
                    throw Ai.ReplyError(last["error"] as JsonObject, 502, direct);
                if (
                    choices is null
                    || choices.Count > 1
                    || (choice is not null && reason.Length > 0 && !IsFinalUsage(choice, finish))
                    || (choices.Count == 1 && choice is null)
                    || (
                        choice?.ContainsKey("index") == true
                        && choice["index"]?.GetValue<int>() != 0
                    )
                    || (choice?["finish_reason"] is not null && string.IsNullOrWhiteSpace(finish))
                )
                    throw Ai.UpstreamError("Invalid chat choice.");
                reason = finish ?? reason;
                if (last["usage"] is JsonObject)
                    usage = Ai.ChatUsageOf(last, usage);
                var delta = choice?["delta"] as JsonObject;
                foreach (var part in delta?["tool_calls"] as JsonArray ?? [])
                {
                    var index = part?["index"]?.GetValue<int>() ?? -1;
                    if (index < 0 || index > tools.Count)
                        throw Ai.UpstreamError("Invalid tool call index.");
                    if (index == tools.Count)
                        tools.Add(("", "", new StringBuilder()));
                    var call = tools[index];
                    var function = part?["function"] as JsonObject;
                    var id = Ai.StringOf(part?["id"]);
                    var name = Ai.StringOf(function?["name"]);
                    if (
                        (id is { Length: > 0 } && call.Id.Length > 0 && id != call.Id)
                        || (name is { Length: > 0 } && call.Name.Length > 0 && name != call.Name)
                    )
                        throw Ai.UpstreamError("Tool call ID or name changed.");
                    if (call.Id.Length == 0 && id is not null)
                        outputBytes += Encoding.UTF8.GetByteCount(id);
                    if (call.Name.Length == 0 && name is not null)
                        outputBytes += Encoding.UTF8.GetByteCount(name);
                    var arguments = Ai.StringOf(function?["arguments"]) ?? "";
                    outputBytes += Encoding.UTF8.GetByteCount(arguments);
                    tools[index] = (
                        call.Id.Length > 0 ? call.Id : id ?? "",
                        call.Name.Length > 0 ? call.Name : name ?? "",
                        call.Arguments.Append(arguments)
                    );
                }
                var content = Ai.StringOf(delta?["content"]) ?? "";
                outputBytes += Encoding.UTF8.GetByteCount(content);
                if (outputBytes > Ai.MaxReplyBytes)
                    throw Ai.UpstreamError("Chat output too large.");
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
