namespace SpacetimeDB;

using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json.Nodes;

// Model calls from procedures: `ctx.Ai.Chat` and `ctx.Ai.Embed`.
//
// Requests go to the reserved address `https://ai.spacetime.internal/v1`, which the host
// sends to the Spacetime AI gateway. `ctx.Ai.OpenRouter(key)` sends them straight to OpenRouter
// with the developer's own key instead.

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

    /// <summary>Text, or null for an assistant turn that only calls tools.</summary>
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

/// <summary><c>Arguments</c> is the arguments as JSON text, as the model wrote them.</summary>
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

    /// <summary>Any other field the provider accepts, sent as is.</summary>
    public JsonObject? Extra { get; init; }
}

/// <summary><c>EnergyTev</c> is the energy the call was charged, in TeV. Zero for calls made with the developer's own key.</summary>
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

/// <summary><c>EnergyTev</c> is the energy the call was charged, in TeV. Zero for calls made with the developer's own key.</summary>
public readonly record struct EmbedUsage(ulong PromptTokens, double EnergyTev);

public sealed class EmbedReply
{
    public List<float[]> Embeddings { get; init; } = [];
    public EmbedUsage Usage { get; init; }
    public JsonNode? Body { get; init; }
}

/// <summary>
/// Calls OpenRouter straight with the developer's own key, instead of through the gateway.
/// Get one with <c>ctx.Ai.OpenRouter(key)</c>.
/// </summary>
public sealed class OpenRouterAi
{
    private readonly Ai ai;
    private readonly string apiKey;

    internal OpenRouterAi(Ai ai, string? apiKey)
    {
        this.ai = ai;
        // An unset `ctx.Env` key must still go to OpenRouter, where it's refused.
        this.apiKey = apiKey ?? "";
    }

    public Result<ChatReply, AiError> Chat(ChatRequest request) =>
        ai.ChatCall(request, apiKey)
            .Match(Result<ChatReply, AiError>.Ok, FromOpenRouter<ChatReply>);

    public Result<EmbedReply, AiError> Embed(EmbedRequest request) =>
        ai.EmbedCall(request, apiKey)
            .Match(Result<EmbedReply, AiError>.Ok, FromOpenRouter<EmbedReply>);

    /// <summary>Marks the error, so an empty OpenRouter balance isn't mistaken for a Spacetime cap.</summary>
    private static Result<T, AiError> FromOpenRouter<T>(AiError error) =>
        Result<T, AiError>.Err(new AiError(error.Code, $"OpenRouter: {error.Message}"));
}

/// <summary>
/// A refused or failed call. <c>Code</c> is one of <c>not_enabled</c>, <c>insufficient_quota</c>,
/// <c>rate_limit_exceeded</c>, <c>invalid_request</c>, <c>timeout</c>, <c>upstream_error</c>, or
/// <c>invalid_key</c> when OpenRouter refuses the developer's own key.
/// </summary>
public sealed class AiError(string code, string message) : Exception(message)
{
    public string Code { get; } = code;

    public override string ToString() => $"{Code}: {Message}";
}

/// <summary>Model calls. Access it through <c>ProcedureContext.Ai</c>.</summary>
/// <remarks>Like <c>ctx.Http</c>, it can't be used inside <c>WithTx</c>.</remarks>
public sealed class Ai
{
    private const string GatewayBaseUrl = "https://ai.spacetime.internal/v1";
    private const string OpenRouterBaseUrl = "https://openrouter.ai/api/v1";

    /// <summary>The longest timeout the host allows; it clamps longer ones.</summary>
    private static readonly TimeSpan RequestTimeout = TimeSpan.FromSeconds(180);

    private static readonly string[] KnownCodes =
    [
        "not_enabled",
        "insufficient_quota",
        "rate_limit_exceeded",
        "invalid_request",
        "timeout",
        "upstream_error",
    ];

    private readonly HttpClient http;

    internal Ai(HttpClient http) => this.http = http;

    public Result<ChatReply, AiError> Chat(ChatRequest request) => ChatCall(request, null);

    public Result<EmbedReply, AiError> Embed(EmbedRequest request) => EmbedCall(request, null);

    /// <summary>
    /// Calls OpenRouter straight with the developer's own key. Read the key from <c>ctx.Env</c>.
    /// </summary>
    public OpenRouterAi OpenRouter(string apiKey) => new(this, apiKey);

    internal Result<ChatReply, AiError> ChatCall(ChatRequest request, string? apiKey)
    {
        if (AsksForStream(request.Extra))
        {
            return Result<ChatReply, AiError>.Err(
                new AiError("invalid_request", "Streamed replies aren't supported.")
            );
        }
        return Call("/chat/completions", ChatBody(request), apiKey)
            .Match(ParseChatReply, Result<ChatReply, AiError>.Err);
    }

    internal Result<EmbedReply, AiError> EmbedCall(EmbedRequest request, string? apiKey)
    {
        return Call("/embeddings", EmbedBody(request), apiKey)
            .Match(ParseEmbedReply, Result<EmbedReply, AiError>.Err);
    }

    internal static bool AsksForStream(JsonObject? extra) =>
        extra?["stream"] is JsonValue stream && stream.TryGetValue<bool>(out var on) && on;

    internal static JsonObject EmbedBody(EmbedRequest request)
    {
        var body = new JsonObject
        {
            ["model"] = request.Model,
            ["input"] = new JsonArray(
                [.. request.Input.Select(i => (JsonNode?)JsonValue.Create(i))]
            ),
        };
        if (request.Dimensions is uint d)
        {
            body["dimensions"] = d;
        }
        MergeExtra(body, request.Extra);
        return body;
    }

    internal static Result<EmbedReply, AiError> ParseEmbedReply(JsonNode reply)
    {
        if (reply["data"] is not JsonArray data)
        {
            return Result<EmbedReply, AiError>.Err(BadReply("no data"));
        }
        var embeddings = new List<float[]>();
        foreach (var item in data)
        {
            var vector = new List<float>();
            if (item?["embedding"] is JsonArray values)
            {
                foreach (var x in values)
                {
                    if (x is not JsonValue number || !number.TryGetValue<double>(out var value))
                    {
                        break;
                    }
                    vector.Add((float)value);
                }
                if (vector.Count == values.Count)
                {
                    embeddings.Add([.. vector]);
                    continue;
                }
            }
            return Result<EmbedReply, AiError>.Err(
                BadReply("an embedding is not a list of numbers")
            );
        }
        return Result<EmbedReply, AiError>.Ok(
            new EmbedReply
            {
                Embeddings = embeddings,
                Usage = new(UsageNumber(reply, "prompt_tokens"), EnergyTev(reply)),
                Body = reply,
            }
        );
    }

    /// <summary>Sends one call, without retrying. With <c>apiKey</c>, it goes straight to OpenRouter.</summary>
    private Result<JsonNode, AiError> Call(string path, JsonObject body, string? apiKey)
    {
        var baseUrl = apiKey is null ? GatewayBaseUrl : OpenRouterBaseUrl;
        var headers = new List<HttpHeader> { new("content-type", "application/json") };
        if (apiKey is not null)
        {
            headers.Add(
                new HttpHeader(
                    "authorization",
                    System.Text.Encoding.ASCII.GetBytes($"Bearer {apiKey}"),
                    true
                )
            );
        }
        var result = http.Send(
            new HttpRequest
            {
                Uri = baseUrl + path,
                Method = HttpMethod.Post,
                Headers = headers,
                Body = HttpBody.FromString(body.ToJsonString()),
                Timeout = RequestTimeout,
            }
        );
        if (result is Result<HttpResponse, HttpError>.ErrR(var transportError))
        {
            // A dropped connection or other transport failure.
            return Result<JsonNode, AiError>.Err(
                new AiError("upstream_error", transportError.Message)
            );
        }
        var response = ((Result<HttpResponse, HttpError>.OkR)result).Value;
        JsonNode? reply;
        try
        {
            reply = JsonNode.Parse(response.Body.ToStringUtf8Lossy());
        }
        catch (System.Text.Json.JsonException)
        {
            reply = null;
        }
        if (response.StatusCode is >= 200 and < 300 && reply is not null)
        {
            return Result<JsonNode, AiError>.Ok(reply);
        }
        return Result<JsonNode, AiError>.Err(
            ErrorFromReply(response.StatusCode, reply, apiKey is not null)
        );
    }

    /// <summary>
    /// The host and the gateway send string codes. OpenRouter sends a numeric code, so its
    /// errors map by status.
    /// </summary>
    internal static AiError ErrorFromReply(ushort status, JsonNode? reply, bool openRouter)
    {
        var error = reply?["error"] as JsonObject;
        var message = StringOf(error?["message"]) ?? "The call failed.";
        var given = StringOf(error?["code"]);
        var code =
            given is not null && KnownCodes.Contains(given)
                ? given
                : status switch
                {
                    401 when openRouter => "invalid_key",
                    402 => "insufficient_quota",
                    408 => "timeout",
                    400 or 404 or 413 or 422 => "invalid_request",
                    429 => "rate_limit_exceeded",
                    _ => "upstream_error",
                };
        return new AiError(code, message);
    }

    internal static JsonObject ChatBody(ChatRequest request)
    {
        var body = new JsonObject
        {
            ["model"] = request.Model,
            ["messages"] = new JsonArray([.. request.Messages.Select(ToWire)]),
        };
        if (request.Temperature is double temperature)
        {
            body["temperature"] = temperature;
        }
        if (request.MaxCompletionTokens is uint max)
        {
            body["max_completion_tokens"] = max;
        }
        if (request.Stop is { } stop)
        {
            body["stop"] = new JsonArray([.. stop.Select(s => (JsonNode?)JsonValue.Create(s))]);
        }
        if (request.Seed is long seed)
        {
            body["seed"] = seed;
        }
        if (request.Tools is { } tools)
        {
            body["tools"] = new JsonArray(
                [
                    .. tools.Select(t =>
                    {
                        var function = new JsonObject { ["name"] = t.Name };
                        if (t.Description is not null)
                        {
                            function["description"] = t.Description;
                        }
                        function["parameters"] = t.Parameters.DeepClone();
                        return (JsonNode?)
                            new JsonObject { ["type"] = "function", ["function"] = function };
                    }),
                ]
            );
        }
        if (request.ToolChoice is ToolChoice choice)
        {
            body["tool_choice"] = choice.IsName
                ? new JsonObject
                {
                    ["type"] = "function",
                    ["function"] = new JsonObject { ["name"] = choice.Value },
                }
                : choice.Value;
        }
        if (request.ResponseFormat is not null)
        {
            body["response_format"] = request.ResponseFormat.DeepClone();
        }
        MergeExtra(body, request.Extra);
        return body;
    }

    private static JsonNode? ToWire(ChatMessage m)
    {
        var message = new JsonObject
        {
            ["role"] = m.Role switch
            {
                ChatRole.System => "system",
                ChatRole.User => "user",
                ChatRole.Assistant => "assistant",
                _ => "tool",
            },
            ["content"] =
                m.Parts is not null ? m.Parts.DeepClone()
                : m.Content is null ? null
                : JsonValue.Create(m.Content),
        };
        if (m.ToolCalls.Count > 0)
        {
            message["tool_calls"] = new JsonArray(
                [
                    .. m.ToolCalls.Select(c =>
                        (JsonNode?)
                            new JsonObject
                            {
                                ["id"] = c.Id,
                                ["type"] = "function",
                                ["function"] = new JsonObject
                                {
                                    ["name"] = c.Name,
                                    ["arguments"] = c.Arguments,
                                },
                            }
                    ),
                ]
            );
        }
        if (m.ToolCallId is not null)
        {
            message["tool_call_id"] = m.ToolCallId;
        }
        return message;
    }

    internal static Result<ChatReply, AiError> ParseChatReply(JsonNode body)
    {
        if (
            body["choices"] is not JsonArray { Count: > 0 } choices
            || choices[0]?["message"] is not JsonObject message
        )
        {
            return Result<ChatReply, AiError>.Err(BadReply("no choices"));
        }
        var toolCalls = new List<ToolCall>();
        if (message["tool_calls"] is JsonArray calls)
        {
            foreach (var c in calls)
            {
                toolCalls.Add(
                    new ToolCall(
                        StringOf(c?["id"]) ?? "",
                        StringOf(c?["function"]?["name"]) ?? "",
                        StringOf(c?["function"]?["arguments"]) ?? ""
                    )
                );
            }
        }
        return Result<ChatReply, AiError>.Ok(
            new ChatReply
            {
                Text = StringOf(message["content"]),
                ToolCalls = toolCalls,
                FinishReason = StringOf(choices[0]?["finish_reason"]) ?? "",
                Usage = new(
                    UsageNumber(body, "prompt_tokens"),
                    UsageNumber(body, "completion_tokens"),
                    EnergyTev(body)
                ),
                Body = body,
            }
        );
    }

    private static void MergeExtra(JsonObject body, JsonObject? extra)
    {
        if (extra is null)
        {
            return;
        }
        foreach (var (name, value) in extra)
        {
            body[name] = value?.DeepClone();
        }
    }

    private static string? StringOf(JsonNode? node) =>
        node is JsonValue value && value.TryGetValue<string>(out var s) ? s : null;

    private static double NumberOf(JsonNode? node) =>
        node is JsonValue value && value.TryGetValue<double>(out var d) ? d : 0;

    private static ulong UsageNumber(JsonNode body, string name) =>
        (ulong)NumberOf(body["usage"]?[name]);

    /// <summary>The energy the gateway charged, which it puts in the reply's usage.</summary>
    private static double EnergyTev(JsonNode body) => NumberOf(body["usage"]?["energy_tev"]);

    private static AiError BadReply(string what) =>
        new("upstream_error", $"The provider's reply could not be read: {what}.");
}
