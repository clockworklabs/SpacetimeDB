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

    public string? Content { get; init; }

    /// <summary>Images and other parts. Sent instead of <see cref="Content"/>.</summary>
    public JsonArray? Parts { get; init; }

    public List<ToolCall> ToolCalls { get; init; } = [];
    public string? ToolCallId { get; init; }

    public static ChatMessage System(string text) =>
        new() { Role = ChatRole.System, Content = text };

    public static ChatMessage User(string text) => new() { Role = ChatRole.User, Content = text };

    public static ChatMessage Assistant(string text) =>
        new() { Role = ChatRole.Assistant, Content = text };

    /// <summary>Send this back with the tool results.</summary>
    public static ChatMessage FromReply(ChatReply reply) =>
        new()
        {
            Role = ChatRole.Assistant,
            Content = reply.Text,
            ToolCalls = [.. reply.ToolCalls],
        };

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

    /// <summary>JSON Schema.</summary>
    public required JsonObject Parameters { get; init; }
}

/// <remarks><c>Arguments</c> is JSON text.</remarks>
public sealed record ToolCall(string Id, string Name, string Arguments);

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

    /// <summary>Other fields to send. Overrides the fields above.</summary>
    public JsonObject? Extra { get; init; }
}

public readonly record struct ChatUsage(
    ulong PromptTokens,
    ulong CompletionTokens,
    double EnergyTev,
    bool BillingPending = false
);

public sealed class ChatReply
{
    public string? Text { get; init; }
    public List<ToolCall> ToolCalls { get; init; } = [];
    public string FinishReason { get; init; } = "";
    public ChatUsage Usage { get; init; }

    public JsonNode? Body { get; init; }
}

public sealed class EmbedRequest
{
    public required string Model { get; init; }
    public required List<string> Input { get; init; }
    public uint? Dimensions { get; init; }
    public JsonObject? Extra { get; init; }
}

public readonly record struct EmbedUsage(
    ulong PromptTokens,
    double EnergyTev,
    bool BillingPending = false
);

public sealed class EmbedReply
{
    public List<float[]> Embeddings { get; init; } = [];
    public EmbedUsage Usage { get; init; }
    public JsonNode? Body { get; init; }
}

/// <summary>
/// <c>Code</c> is <c>not_enabled</c>, <c>insufficient_quota</c>,
/// <c>rate_limit_exceeded</c>, <c>invalid_request</c>, <c>timeout</c> or <c>upstream_error</c>.
/// With your own OpenRouter key, also <c>invalid_key</c>.
/// </summary>
public sealed class AiError(string code, string message) : Exception(message)
{
    public string Code { get; } = code;

    public override string ToString() => $"{Code}: {Message}";
}

[Experimental("STDB_UNSTABLE")]
public sealed partial class Ai
{
    /// <summary>The longest that <c>ctx.Http</c> allows.</summary>
    private static readonly TimeSpan OpenRouterTimeout = TimeSpan.FromSeconds(180);
    internal const int MaxReplyBytes = 8 * 1024 * 1024;

    private readonly HttpClient http;
    private readonly string? openRouterKey;

    internal Ai(HttpClient http, string? openRouterKey = null)
    {
        this.http = http;
        this.openRouterKey = openRouterKey;
    }

    /// <summary>Calls OpenRouter directly with your own key. These calls cost no energy.</summary>
    // An unset key must not send the call to the gateway, which charges energy.
    public Ai OpenRouter(string? apiKey) => new(http, apiKey ?? "");

    public Result<ChatReply, AiError> Chat(ChatRequest request) =>
        Call(() => ParseChatReply(Post("chat/completions", ChatBody(request))));

    public Result<EmbedReply, AiError> Embed(EmbedRequest request) =>
        Call(() =>
        {
            if (request.Extra?["encoding_format"] is { } format && StringOf(format) != "float")
                throw new AiError("invalid_request", "Only float embeddings are supported.");
            return ParseEmbedReply(Post("embeddings", EmbedBody(request)));
        });

    internal static Result<T, AiError> Call<T>(Func<T> call)
    {
        try
        {
            return call();
        }
        catch (AiError error)
        {
            return error;
        }
        catch (HttpError error)
        {
            return UpstreamError(error.Message);
        }
    }

    private HttpRequest Request(string path, JsonObject body)
    {
        var content = HttpBody.FromString(body.ToJsonString());
        return openRouterKey is null
            ? new HttpRequest
            {
                Uri = $"https://ai.spacetime.internal/v1/{path}",
                Method = HttpMethod.Post,
                Body = content,
            }
            : new HttpRequest
            {
                Uri = $"https://openrouter.ai/api/v1/{path}",
                Method = HttpMethod.Post,
                Headers =
                [
                    new("authorization", $"Bearer {openRouterKey}"),
                    new("content-type", "application/json"),
                ],
                Body = content,
                Timeout = OpenRouterTimeout,
            };
    }

    private JsonNode? Post(string path, JsonObject body)
    {
        var response = http.Send(Request(path, body))
            .UnwrapOrElse(error => throw UpstreamError(error.Message));
        if (openRouterKey is not null && response.Body.Bytes.Length > MaxReplyBytes)
            throw UpstreamError("Response too large.");
        JsonNode? reply = null;
        try
        {
            reply = JsonNode.Parse(response.Body.Bytes);
        }
        catch (JsonException) { }
        var error = (reply as JsonObject)?["error"] as JsonObject;
        if (response.StatusCode is >= 200 and < 300 && error is null)
        {
            return reply;
        }
        throw ReplyError(error, response.StatusCode, openRouterKey is not null);
    }

    internal static AiError ReplyError(JsonObject? error, ushort statusCode, bool direct)
    {
        var message = StringOf(error?["message"]) ?? "The AI call failed.";
        if (direct)
        {
            // OpenRouter can report an error in a 200 reply. Its code is then the real status.
            var status = IsNumber(error?["code"]) ? error!["code"]!.GetValue<double>() : statusCode;
            return new AiError(OpenRouterErrorCode(status), $"OpenRouter: {message}");
        }
        return new AiError(StringOf(error?["code"]) ?? "upstream_error", message);
    }

    private static string OpenRouterErrorCode(double status) =>
        status switch
        {
            400 or 404 or 413 or 422 => "invalid_request",
            401 => "invalid_key",
            402 => "insufficient_quota",
            408 or 504 => "timeout",
            429 => "rate_limit_exceeded",
            _ => "upstream_error",
        };

    private static JsonObject ChatBody(ChatRequest request)
    {
        var extra = request.Extra;
        if (
            extra?.ContainsKey("stream") == true
            || (extra?["n"] is { } n && !JsonNode.DeepEquals(n, JsonValue.Create(1)))
        )
            throw new AiError(
                "invalid_request",
                "Use ChatStream for streaming and request one choice."
            );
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
        WithExtra(WithoutNulls(body), request.Extra);
        var selected = body["tool_choice"];
        var required = StringOf(selected) == "required";
        if (required || selected is JsonObject)
        {
            static string? ToolName(JsonNode? tool) =>
                tool is JsonObject obj && obj["function"] is JsonObject fn
                    ? StringOf(fn["name"])
                    : null;

            var name = ToolName(selected);
            if (
                body["tools"] is not JsonArray available
                || !available
                    .Select(ToolName)
                    .Any(t => !string.IsNullOrWhiteSpace(t) && (required || t == name))
            )
                throw new AiError("invalid_request", "Tool choice requires a matching tool.");
        }
        return body;
    }

    private static JsonObject EmbedBody(EmbedRequest request) =>
        WithExtra(
            WithoutNulls(
                new()
                {
                    ["model"] = request.Model,
                    ["input"] = Strings(request.Input),
                    ["dimensions"] = request.Dimensions,
                }
            ),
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
        new() { ["type"] = "function", ["function"] = WithoutNulls(function) };

    private static JsonArray Array(IEnumerable<JsonObject> items) => new([.. items]);

    private static JsonArray Strings(List<string> items) =>
        new([.. items.Select(item => JsonValue.Create(item))]);

    private static JsonObject WithoutNulls(JsonObject json)
    {
        foreach (var (name, value) in json.ToList())
        {
            if (value is null)
            {
                json.Remove(name);
            }
        }
        return json;
    }

    private static JsonObject WithExtra(JsonObject body, JsonObject? extra)
    {
        foreach (var (name, value) in extra ?? [])
        {
            body[name] = value?.DeepClone();
        }
        return body;
    }

    internal static bool HasOutput(bool hasText, List<ToolCall> tools) =>
        (hasText || tools.Count > 0)
        && tools.All(t => t.Id.Length > 0 && t.Name.Length > 0 && t.Arguments.Length > 0);

    private static ChatReply ParseChatReply(JsonNode? body)
    {
        var choices = ArrayOf(body, "choices");
        var choice = choices?.Count == 1 ? choices[0] : null;
        if ((choice as JsonObject)?["message"] is not JsonObject message)
        {
            throw UpstreamError("The provider returned no message.");
        }
        var calls = message["tool_calls"] as JsonArray ?? [];
        var finish = StringOf(choice["finish_reason"]);
        if (
            (
                choice["finish_reason"] is not null
                && (string.IsNullOrWhiteSpace(finish) || finish == "error")
            )
            || (choice["index"] is { } index && (!IsNumber(index) || index.GetValue<double>() != 0))
        )
            throw UpstreamError("Invalid chat choice.");
        var reply = new ChatReply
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
            FinishReason = finish ?? "",
            Usage = ChatUsageOf(body),
            Body = body,
        };
        if (!HasOutput(!string.IsNullOrEmpty(reply.Text), reply.ToolCalls))
            throw UpstreamError("Incomplete chat reply.");
        return reply;
    }

    internal static ChatUsage ChatUsageOf(JsonNode? body, ChatUsage previous = default)
    {
        if (body?["usage"] is not JsonObject fields)
            return previous;
        return new(
            fields["prompt_tokens"] is null ? previous.PromptTokens : Tokens(body, "prompt_tokens"),
            fields["completion_tokens"] is null
                ? previous.CompletionTokens
                : Tokens(body, "completion_tokens"),
            fields["energy_tev"] is null ? previous.EnergyTev : Usage(body, "energy_tev"),
            fields["billing_pending"] is null ? previous.BillingPending : BillingPending(body)
        );
    }

    private static EmbedReply ParseEmbedReply(JsonNode? body)
    {
        var embeddings = ArrayOf(body, "data")?.Select(item => ArrayOf(item, "embedding")).ToList();
        if (
            embeddings is not { Count: > 0 }
            || !embeddings.All(vector => vector is { Count: > 0 } && vector.All(IsNumber))
        )
        {
            throw UpstreamError("The provider returned no embeddings.");
        }
        return new()
        {
            Embeddings =
            [
                .. embeddings.Select(vector => vector!.Select(x => x!.GetValue<float>()).ToArray()),
            ],
            Usage = new(
                Tokens(body, "prompt_tokens"),
                Usage(body, "energy_tev"),
                BillingPending(body)
            ),
            Body = body,
        };
    }

    private static JsonArray? ArrayOf(JsonNode? node, string name) =>
        (node as JsonObject)?[name] as JsonArray;

    private static bool IsNumber(JsonNode? node) => node?.GetValueKind() is JsonValueKind.Number;

    internal static string? StringOf(JsonNode? node) =>
        node?.GetValueKind() is JsonValueKind.String ? node.GetValue<string>() : null;

    private static ulong Tokens(JsonNode? body, string name) =>
        Usage(body, name) is var count and > 0 and < 1e18 ? (ulong)count : 0;

    private static bool BillingPending(JsonNode? body) =>
        body?["usage"] is JsonObject usage
        && usage["billing_pending"]?.GetValueKind() is JsonValueKind.True;

    private static double Usage(JsonNode? body, string name) =>
        body?["usage"] is JsonObject usage && IsNumber(usage[name])
            ? usage[name]!.GetValue<double>()
            : 0;

    internal static AiError UpstreamError(string message) => new("upstream_error", message);
}
