namespace SpacetimeDB;

using System;
using System.Collections.Generic;
using System.Diagnostics.CodeAnalysis;
using System.Linq;
using System.Text.Json;
using System.Text.Json.Nodes;

public enum ChatRole
{
    System,
    User,
    Assistant,
    Tool,
}

public sealed class ChatMessage
{
    public required ChatRole Role { get; init; }

    /// <summary>Null for an assistant message that only calls tools.</summary>
    public string? Content { get; init; }

    /// <summary>A list of content parts, such as images. Sent instead of <see cref="Content"/> when set.</summary>
    public JsonArray? Parts { get; init; }

    public List<ToolCall> ToolCalls { get; init; } = [];
    public string? ToolCallId { get; init; }

    public static ChatMessage System(string text) =>
        new() { Role = ChatRole.System, Content = text };

    public static ChatMessage User(string text) => new() { Role = ChatRole.User, Content = text };

    public static ChatMessage Assistant(string text) =>
        new() { Role = ChatRole.Assistant, Content = text };

    /// <summary>The assistant turn of a reply, including its tool calls, to send back with the tool results.</summary>
    public static ChatMessage FromReply(ChatReply reply) =>
        new()
        {
            Role = ChatRole.Assistant,
            Content = reply.Text,
            ToolCalls = [.. reply.ToolCalls],
        };

    /// <summary>The result of a tool call.</summary>
    public static ChatMessage ToolResult(string toolCallId, string text) =>
        new()
        {
            Role = ChatRole.Tool,
            Content = text,
            ToolCallId = toolCallId,
        };
}

public sealed class Tool
{
    public required string Name { get; init; }
    public string? Description { get; init; }

    /// <summary>A JSON Schema for the arguments.</summary>
    public required JsonObject Parameters { get; init; }
}

/// <remarks><c>Arguments</c> is JSON text, exactly as the model wrote it.</remarks>
public sealed record ToolCall(string Id, string Name, string Arguments);

/// <summary><c>auto</c>, <c>none</c>, <c>required</c>, or the name of one tool to call.</summary>
public readonly record struct ToolChoice(string Value, bool IsName)
{
    public static readonly ToolChoice Auto = new("auto", false);
    public static readonly ToolChoice None = new("none", false);
    public static readonly ToolChoice Required = new("required", false);

    public static ToolChoice Name(string name) => new(name, true);
}

public sealed class ChatRequest
{
    public required string Model { get; init; }
    public required List<ChatMessage> Messages { get; init; }
    public double? Temperature { get; init; }
    public uint? MaxCompletionTokens { get; init; }
    public List<string>? Stop { get; init; }
    public long? Seed { get; init; }
    public List<Tool>? Tools { get; init; }
    public ToolChoice? ToolChoice { get; init; }
    public JsonNode? ResponseFormat { get; init; }

    /// <summary>Any other field the provider accepts. Overrides the fields above.</summary>
    public JsonObject? Extra { get; init; }
}

/// <remarks><c>EnergyTev</c> is the energy the call was charged, in TeV.</remarks>
public readonly record struct ChatUsage(
    ulong PromptTokens,
    ulong CompletionTokens,
    double EnergyTev
);

public sealed class ChatReply
{
    public string? Text { get; init; }
    public List<ToolCall> ToolCalls { get; init; } = [];
    public string FinishReason { get; init; } = "";
    public ChatUsage Usage { get; init; }

    /// <summary>The provider's whole reply.</summary>
    public JsonNode? Body { get; init; }
}

public sealed class EmbedRequest
{
    public required string Model { get; init; }
    public required List<string> Input { get; init; }
    public uint? Dimensions { get; init; }
    public JsonObject? Extra { get; init; }
}

/// <remarks><c>EnergyTev</c> is the energy the call was charged, in TeV.</remarks>
public readonly record struct EmbedUsage(ulong PromptTokens, double EnergyTev);

public sealed class EmbedReply
{
    public List<float[]> Embeddings { get; init; } = [];
    public EmbedUsage Usage { get; init; }
    public JsonNode? Body { get; init; }
}

/// <summary>
/// A refused or failed call. <c>Code</c> is <c>not_enabled</c>, <c>insufficient_quota</c>,
/// <c>rate_limit_exceeded</c>, <c>invalid_request</c>, <c>timeout</c> or <c>upstream_error</c>.
/// </summary>
public sealed class AiError(string code, string message) : Exception(message)
{
    public string Code { get; } = code;

    public override string ToString() => $"{Code}: {Message}";
}

/// <summary>Model calls. Access it through <c>ProcedureContext.Ai</c>.</summary>
[Experimental("STDB_UNSTABLE")]
public sealed class Ai
{
    private readonly HttpClient http;

    internal Ai(HttpClient http) => this.http = http;

    public Result<ChatReply, AiError> Chat(ChatRequest request) =>
        Call(() => ParseChatReply(Post("chat/completions", ChatBody(request))));

    public Result<EmbedReply, AiError> Embed(EmbedRequest request) =>
        Call(() => ParseEmbedReply(Post("embeddings", EmbedBody(request))));

    private static Result<T, AiError> Call<T>(Func<T> call)
    {
        try
        {
            return call();
        }
        catch (AiError error)
        {
            return error;
        }
    }

    private JsonNode? Post(string path, JsonObject body)
    {
        var response = http.Send(
                new HttpRequest
                {
                    Uri = $"https://ai.spacetime.internal/v1/{path}",
                    Method = HttpMethod.Post,
                    Body = HttpBody.FromString(body.ToJsonString()),
                }
            )
            .UnwrapOrElse(error => throw UpstreamError(error.Message));
        JsonNode? reply = null;
        try
        {
            reply = JsonNode.Parse(response.Body.Bytes);
        }
        catch (JsonException) { }
        if (response.StatusCode is >= 200 and < 300)
        {
            return reply;
        }
        var error = (reply as JsonObject)?["error"] as JsonObject;
        throw new AiError(
            StringOf(error?["code"]) ?? "upstream_error",
            StringOf(error?["message"]) ?? "The AI call failed."
        );
    }

    private static JsonObject ChatBody(ChatRequest request)
    {
        var tools = request.Tools?.Select(tool =>
            Function(
                new()
                {
                    ["name"] = tool.Name,
                    ["description"] = tool.Description,
                    ["parameters"] = tool.Parameters.DeepClone(),
                }
            )
        );
        var body = new JsonObject
        {
            ["model"] = request.Model,
            ["messages"] = Array(request.Messages.Select(Message)),
            ["temperature"] = request.Temperature,
            ["max_completion_tokens"] = request.MaxCompletionTokens,
            ["stop"] = request.Stop is null ? null : Strings(request.Stop),
            ["seed"] = request.Seed,
            ["tools"] = tools is null ? null : Array(tools),
            ["tool_choice"] = request.ToolChoice switch
            {
                { IsName: true, Value: var name } => Function(new() { ["name"] = name }),
                var choice => choice?.Value,
            },
            ["response_format"] = request.ResponseFormat?.DeepClone(),
        };
        return Finish(body, request.Extra);
    }

    private static JsonObject EmbedBody(EmbedRequest request) =>
        Finish(
            new()
            {
                ["model"] = request.Model,
                ["input"] = Strings(request.Input),
                ["dimensions"] = request.Dimensions,
            },
            request.Extra
        );

    private static JsonObject Message(ChatMessage message)
    {
        var json = new JsonObject
        {
            ["role"] = message.Role.ToString().ToLowerInvariant(),
            // An assistant message that only calls tools has null content.
            ["content"] = message.Parts?.DeepClone() ?? message.Content,
        };
        if (message.ToolCalls.Count > 0)
        {
            json["tool_calls"] = Array(
                message.ToolCalls.Select(call =>
                {
                    var item = Function(
                        new() { ["name"] = call.Name, ["arguments"] = call.Arguments }
                    );
                    item["id"] = call.Id;
                    return item;
                })
            );
        }
        if (message.ToolCallId is { } id)
        {
            json["tool_call_id"] = id;
        }
        return json;
    }

    private static JsonObject Function(JsonObject function) =>
        new() { ["type"] = "function", ["function"] = Finish(function) };

    private static JsonArray Array(IEnumerable<JsonObject> items) => new([.. items]);

    private static JsonArray Strings(List<string> items) =>
        new([.. items.Select(item => JsonValue.Create(item))]);

    /// <summary>Leaves out the fields that weren't set, then adds <paramref name="extra"/>.</summary>
    private static JsonObject Finish(JsonObject body, JsonObject? extra = null)
    {
        foreach (var (name, value) in body.ToList())
        {
            if (value is null)
            {
                body.Remove(name);
            }
        }
        foreach (var (name, value) in extra ?? [])
        {
            body[name] = value?.DeepClone();
        }
        return body;
    }

    private static ChatReply ParseChatReply(JsonNode? body)
    {
        var choice = ArrayOf(body, "choices")?.FirstOrDefault();
        if ((choice as JsonObject)?["message"] is not JsonObject message)
        {
            throw UpstreamError("The provider returned no message.");
        }
        var calls = message["tool_calls"] as JsonArray ?? [];
        return new()
        {
            Text = StringOf(message["content"]),
            ToolCalls =
            [
                .. calls.Select(call =>
                {
                    var function = (call as JsonObject)?["function"] as JsonObject;
                    return new ToolCall(
                        StringOf((call as JsonObject)?["id"]) ?? "",
                        StringOf(function?["name"]) ?? "",
                        StringOf(function?["arguments"]) ?? ""
                    );
                }),
            ],
            FinishReason = StringOf(choice["finish_reason"]) ?? "",
            Usage = new(
                Tokens(body, "prompt_tokens"),
                Tokens(body, "completion_tokens"),
                Usage(body, "energy_tev")
            ),
            Body = body,
        };
    }

    private static EmbedReply ParseEmbedReply(JsonNode? body)
    {
        var embeddings = ArrayOf(body, "data")?.Select(item => ArrayOf(item, "embedding")).ToList();
        if (embeddings is null || !embeddings.All(vector => vector?.All(IsNumber) ?? false))
        {
            throw UpstreamError("The provider returned no embeddings.");
        }
        return new()
        {
            Embeddings =
            [
                .. embeddings.Select(vector => vector!.Select(x => x!.GetValue<float>()).ToArray()),
            ],
            Usage = new(Tokens(body, "prompt_tokens"), Usage(body, "energy_tev")),
            Body = body,
        };
    }

    private static JsonArray? ArrayOf(JsonNode? node, string name) =>
        (node as JsonObject)?[name] as JsonArray;

    private static bool IsNumber(JsonNode? node) => node?.GetValueKind() is JsonValueKind.Number;

    private static string? StringOf(JsonNode? node) =>
        node?.GetValueKind() is JsonValueKind.String ? node.GetValue<string>() : null;

    private static ulong Tokens(JsonNode? body, string name) =>
        Usage(body, name) is var count and > 0 and < 1e18 ? (ulong)count : 0;

    private static double Usage(JsonNode? body, string name) =>
        body?["usage"] is JsonObject usage && IsNumber(usage[name])
            ? usage[name]!.GetValue<double>()
            : 0;

    private static AiError UpstreamError(string message) => new("upstream_error", message);
}
