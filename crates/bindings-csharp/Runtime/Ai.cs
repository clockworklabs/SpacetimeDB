namespace SpacetimeDB;

using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json.Nodes;

// Model calls from procedures: `ctx.Ai.Chat` and `ctx.Ai.Embed`.
//
// Requests go to the reserved address `https://ai.spacetime.internal/v1`, which the host
// sends to the Spacetime AI gateway, or straight to a provider with the developer's own key.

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
/// Sends the call straight to a provider with the developer's own key, instead of through the gateway.
/// <c>Model</c> must then be the provider's own model name.
/// </summary>
public sealed record OwnKey(string BaseUrl, string ApiKey);

/// <summary>
/// A refused or failed call. <c>Code</c> is one of <c>not_enabled</c>, <c>insufficient_quota</c>,
/// <c>rate_limit_exceeded</c>, <c>invalid_request</c>, <c>timeout</c> or <c>upstream_error</c>.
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

    public Result<ChatReply, AiError> Chat(ChatRequest request, OwnKey? key = null)
    {
        return Call("/chat/completions", ChatBody(request), key)
            .Match(ParseChatReply, Result<ChatReply, AiError>.Err);
    }

    public Result<EmbedReply, AiError> Embed(EmbedRequest request, OwnKey? key = null)
    {
        return Call("/embeddings", EmbedBody(request), key)
            .Match(ParseEmbedReply, Result<EmbedReply, AiError>.Err);
    }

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
            if (item?["embedding"] is not JsonArray vector)
            {
                return Result<EmbedReply, AiError>.Err(BadReply("no embedding"));
            }
            embeddings.Add([.. vector.Select(x => (float)(x?.GetValue<double>() ?? 0))]);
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

    /// <summary>Sends one call. The gateway retries failed calls, so the library doesn't.</summary>
    private Result<JsonNode, AiError> Call(string path, JsonObject body, OwnKey? key)
    {
        var baseUrl = key is null ? GatewayBaseUrl : key.BaseUrl.TrimEnd('/');
        var headers = new List<HttpHeader> { new("content-type", "application/json") };
        if (key is not null)
        {
            headers.Add(
                new HttpHeader(
                    "authorization",
                    System.Text.Encoding.ASCII.GetBytes($"Bearer {key.ApiKey}"),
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
        return Result<JsonNode, AiError>.Err(ErrorFromReply(response.StatusCode, reply));
    }

    internal static AiError ErrorFromReply(ushort status, JsonNode? reply)
    {
        // Google's compatibility endpoint wraps the error in a one-element array.
        if (reply is JsonArray { Count: 1 } wrapped)
        {
            reply = wrapped[0];
        }
        var error = reply?["error"] as JsonObject;
        var message = StringOf(error?["message"]) ?? "The call failed.";
        var given = StringOf(error?["code"]);
        var code =
            given is not null && KnownCodes.Contains(given)
                ? given
                : status switch
                {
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
