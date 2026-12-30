namespace SpacetimeDB.Testing.Tests;

using System.Text.Json.Nodes;
using TestingModule;

#pragma warning disable STDB_UNSTABLE

public class AiTests
{
    private JsonNode? sent;
    private string? sentUri;
    private HttpRequest? sentRequest;

    private Result<T, AiError> Call<T>(
        string reply,
        Func<Ai, Result<T, AiError>> call,
        ushort status = 200
    )
    {
        using var test = ModuleTestContext.Create(typeof(Entry).Assembly);
        var procedure = test.CreateProcedureContextBuilder(TestAuth.Internal())
            .Http(
                (_, request) =>
                {
                    sent = JsonNode.Parse(request.Body.Bytes);
                    sentUri = request.Uri;
                    sentRequest = request;
                    var body = HttpBody.FromString(reply);
                    return new HttpResponse(status, HttpVersion.Http11, [], body);
                }
            )
            .Build();
        return call(procedure.Ai);
    }

    [Fact]
    public void ChatStreamCases()
    {
        var file = Path.Combine(AppContext.BaseDirectory, "chat-stream.json");
        foreach (var test in JsonNode.Parse(File.ReadAllText(file))!.AsArray())
        {
            var events =
                ": ping\r\n\r\n"
                + string.Concat(test!["events"]!.AsArray().Select(e => $"data: {e}\r\n\r\n"));
            using var chat = Call(events, ai => ai.ChatStream(Hi)).UnwrapOrThrow();
            Assert.True(sent!["stream"]!.GetValue<bool>());
            if (test["error"] is { } error)
            {
                Assert.Equal(error.ToString(), chat.Reply().Match<string?>(_ => null, e => e.Code));
                continue;
            }
            if (test["text"] is { } text)
            {
                Assert.Equal("Hi 🌍", chat.ReadNext().UnwrapOrThrow());
                var reply = chat.Reply().UnwrapOrThrow();
                Assert.Equal(text.ToString(), reply.Text);
                Assert.Equal(new ToolCall("a", "get", "{}"), Assert.Single(reply.ToolCalls));
                Assert.Equal(2, reply.Usage.EnergyTev);
                Assert.Equal(3UL, reply.Usage.PromptTokens);
                Assert.Equal(4UL, reply.Usage.CompletionTokens);
            }
            else
                Assert.True(chat.Reply().UnwrapOrThrow().Usage.BillingPending);
        }
    }

    [Fact]
    public void DirectChatRejectsOversizedReplies()
    {
        var reply =
            new string(' ', 8 * 1024 * 1024) + """{"choices":[{"message":{"content":"hi"}}]}""";
        var result = Call(reply, ai => ai.OpenRouter("mine").Chat(Hi));
        Assert.Equal("upstream_error", result.Match<string?>(_ => null, e => e.Code));
    }

    [Fact]
    public void StreamAssemblesInterleavedToolArguments()
    {
        const string start =
            """{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"get","arguments":"{\"x\":\""}},{"index":1,"id":"b","function":{"name":"set","arguments":"{\"y\":\""}}]}}]}""";
        const string part =
            """{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"b"}},{"index":0,"function":{"arguments":"界"}}]}}]}""";
        const string end =
            """{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"}"}},{"index":1,"function":{"arguments":"\"}"}}]},"finish_reason":"tool_calls"}]}""";
        var events =
            $"data: {start}\n\n"
            + string.Concat(Enumerable.Repeat($"data: {part}\n\n", 4096))
            + $"data: {end}\n\ndata: [DONE]\n\n";
        using var chat = Call(events, ai => ai.ChatStream(Hi)).UnwrapOrThrow();
        var tools = chat.Reply().UnwrapOrThrow().ToolCalls;
        Assert.Equal(
            new ToolCall("a", "get", "{\"x\":\"" + new string('界', 4096) + "\"}"),
            tools[0]
        );
        Assert.Equal(
            new ToolCall("b", "set", "{\"y\":\"" + new string('b', 4096) + "\"}"),
            tools[1]
        );
    }

    [Theory]
    [InlineData("", 0)]
    [InlineData("", 1)]
    [InlineData("界", 0)]
    [InlineData("界", 1)]
    public void StreamLimitsTotalOutputBytes(string text, int extra)
    {
        var events = new System.Text.StringBuilder();
        for (var i = 0; i < 16; i++)
        {
            const string json = """{"x":"界"}""";
            var id = $"界{i}";
            const string name = "get";
            var bytes = System.Text.Encoding.UTF8.GetByteCount(text + id + name + json);
            var args = json + new string(' ', 512 * 1024 - bytes + (i == 15 ? extra : 0));
            var tool = new
            {
                index = i,
                id,
                function = new { name, arguments = args },
            };
            var delta = new { content = text, tool_calls = new[] { tool } };
            var data = System.Text.Json.JsonSerializer.Serialize(
                new { choices = new[] { new { delta } } }
            );
            events.Append($"data: {data}\n\n");
        }
        events.Append(
            """data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"界0","function":{"name":"get"}}]},"finish_reason":"tool_calls"}]}"""
                + "\n\ndata: [DONE]\n\n"
        );
        using var chat = Call(events.ToString(), ai => ai.OpenRouter("mine").ChatStream(Hi))
            .UnwrapOrThrow();
        var result = chat.Reply();
        if (extra == 0)
            Assert.Equal(16, result.UnwrapOrThrow().ToolCalls.Count);
        else
            Assert.Equal("upstream_error", result.Match<string?>(_ => null, e => e.Code));
    }

    [Fact]
    public void SplitUtf8AndEarlyDispose()
    {
        var bytes = System.Text.Encoding.UTF8.GetBytes(
            "data: {\"choices\":[{\"delta\":{\"content\":\"🌍\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n"
        );
        var offset = 0;
        var closed = 0;
        using var stream = new ChatStream(
            new HttpStream(default, () => [bytes[offset++]], () => closed++),
            false
        );
        Assert.Equal("🌍", stream.ReadNext().UnwrapOrThrow());
        Assert.True(offset < bytes.Length);
        stream.Dispose();
        stream.Dispose();
        Assert.Equal(1, closed);
        Assert.Equal("upstream_error", stream.Reply().Match<string?>(_ => null, e => e.Code));
    }

    [Fact]
    public void HttpStreamReturnsHeadersThenBody()
    {
        var http = new HttpClient(_ => new HttpResponse(
            403,
            HttpVersion.Http11,
            [],
            HttpBody.FromString("error")
        ));
        using var stream = http.SendStreaming(new HttpRequest { Uri = "https://example.test/" })
            .UnwrapOrThrow();
        Assert.Equal(403, stream.Response.StatusCode);
        Assert.Empty(stream.Response.Body.Bytes);
        Assert.Equal("error"u8.ToArray(), stream.ReadNext().UnwrapOrThrow());
        Assert.Null(stream.ReadNext().UnwrapOrThrow());
        Assert.Null(stream.ReadNext().UnwrapOrThrow());
    }

    [Fact]
    public void HttpStreamClosesOnError()
    {
        var closed = 0;
        using var stream = new HttpStream(
            default,
            () => throw new HttpError("failed"),
            () => closed++
        );
        Assert.Equal("failed", stream.ReadNext().Match<string?>(_ => null, e => e.Message));
        Assert.Null(stream.ReadNext().UnwrapOrThrow());
        Assert.Equal(1, closed);
    }

    [Fact]
    public void DirectStreamReportsJsonErrors()
    {
        var http = new HttpClient(_ => new HttpResponse(
            200,
            HttpVersion.Http11,
            [new HttpHeader("content-type", "Application/JSON; charset=utf-8")],
            HttpBody.FromString("""{"error":{"code":429,"message":"slow down"}}""")
        ));
        var result = new Ai(http).OpenRouter("mine").ChatStream(Hi);
        Assert.Equal("rate_limit_exceeded", result.Match<string?>(_ => null, e => e.Code));
    }

    [Fact]
    public void ClosedChatCannotFinish()
    {
        using var stream = Call(
                "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                ai => ai.ChatStream(Hi)
            )
            .UnwrapOrThrow();
        stream.Dispose();
        Assert.Equal("upstream_error", stream.Reply().Match<string?>(_ => null, e => e.Code));
    }

    [Theory]
    [InlineData("{\"stream\":true}")]
    [InlineData("{\"n\":2}")]
    [InlineData("""{"tool_choice":"required","tools":[]}""")]
    [InlineData(
        """{"tool_choice":{"type":"function","function":{"name":"set"}},"tools":[{"type":"function","function":{"name":"get"}}]}"""
    )]
    public void InvalidOptionsFailBeforeSending(string extra)
    {
        var request = new ChatRequest
        {
            Model = "a/b",
            Messages = [],
            Extra = JsonNode.Parse(extra)!.AsObject(),
        };
        var result = Call("{}", ai => ai.Chat(request));
        Assert.Equal("invalid_request", result.Match<string?>(_ => null, e => e.Code));
        var stream = Call("{}", ai => ai.OpenRouter("mine").ChatStream(request));
        Assert.Equal("invalid_request", stream.Match<string?>(_ => null, e => e.Code));
        Assert.Null(sent);
    }

    [Fact]
    public void RejectBase64BeforeSending()
    {
        var request = new EmbedRequest
        {
            Model = "a/b",
            Input = ["hi"],
            Extra = new() { ["encoding_format"] = "base64" },
        };
        var result = Call("{}", ai => ai.Embed(request));
        Assert.Equal("invalid_request", result.Match<string?>(_ => null, e => e.Code));
        Assert.Null(sent);
    }

    private void AssertSent(string expected) =>
        Assert.True(JsonNode.DeepEquals(JsonNode.Parse(expected), sent), sent?.ToJsonString());

    private static readonly ChatRequest Hi =
        new() { Model = "a/b", Messages = [ChatMessage.User("hi")] };

    [Fact]
    public void ChatSendsOnlyTheFieldsGiven()
    {
        var reply = Call(
                """
                {"choices":[{"message":{"content":"hello"},"finish_reason":"stop"}],
                 "usage":{"prompt_tokens":3,"completion_tokens":4,"energy_tev":0.25}}
                """,
                ai => ai.Chat(Hi)
            )
            .UnwrapOrThrow();
        AssertSent("""{"model":"a/b","messages":[{"role":"user","content":"hi"}]}""");
        Assert.Equal("https://ai.spacetime.internal/v1/chat/completions", sentUri);
        Assert.Equal("hello", reply.Text);
        Assert.Equal("stop", reply.FinishReason);
        Assert.Equal(new ChatUsage(3, 4, 0.25), reply.Usage);
    }

    [Fact]
    public void BillingCanFinishAfterTheReply()
    {
        var chat = Call(
                """{"choices":[{"message":{"content":"hi"}}],"usage":{"billing_pending":true}}""",
                ai => ai.Chat(Hi)
            )
            .UnwrapOrThrow();
        var embed = Call(
                """{"data":[{"embedding":[1]}],"usage":{"billing_pending":true}}""",
                ai => ai.Embed(new() { Model = "e/m", Input = ["a"] })
            )
            .UnwrapOrThrow();
        Assert.True(chat.Usage.BillingPending);
        Assert.True(embed.Usage.BillingPending);
    }

    [Fact]
    public void ChatCarriesEveryField()
    {
        var request = new ChatRequest
        {
            Model = "a/b",
            Messages = [ChatMessage.ToolResult("c1", "{}")],
            Temperature = 0.2,
            MaxCompletionTokens = 10,
            Stop = ["x"],
            Seed = 7,
            Tools =
            [
                new()
                {
                    Name = "f",
                    Parameters = new() { ["type"] = "object" },
                },
            ],
            ToolChoice = ToolChoice.Name("f"),
            ResponseFormat = new JsonObject { ["type"] = "json_object" },
            Extra = new() { ["top_p"] = 0.5, ["seed"] = 8 },
        };
        Call("""{"choices":[{"message":{"content":"ok"}}]}""", ai => ai.Chat(request))
            .UnwrapOrThrow();
        AssertSent(
            """
            {"model":"a/b","messages":[{"role":"tool","content":"{}","tool_call_id":"c1"}],
             "temperature":0.2,"max_completion_tokens":10,"stop":["x"],"seed":8,
             "tools":[{"type":"function","function":{"name":"f","parameters":{"type":"object"}}}],
             "tool_choice":{"type":"function","function":{"name":"f"}},
             "response_format":{"type":"json_object"},"top_p":0.5}
            """
        );
    }

    [Fact]
    public void ToolCallsGoBackIntoTheConversation()
    {
        var message = """
            {"role":"assistant","content":null,
             "tool_calls":[{"id":"c1","type":"function","function":{"name":"f","arguments":"{\"a\":1}"}}]}
            """;
        var body = $$"""{"choices":[{"message":{{message}}}]}""";
        var reply = Call(body, ai => ai.Chat(Hi)).UnwrapOrThrow();
        Assert.Equal(new ToolCall("c1", "f", """{"a":1}"""), Assert.Single(reply.ToolCalls));

        var next = new ChatRequest { Model = "a/b", Messages = [ChatMessage.FromReply(reply)] };
        Call(body, ai => ai.Chat(next)).UnwrapOrThrow();
        AssertSent($$"""{"model":"a/b","messages":[{{message}}]}""");
    }

    [Fact]
    public void EmbedReadsTheVectors()
    {
        var reply = Call(
                """{"data":[{"embedding":[0.5,1]}],"usage":{"prompt_tokens":2,"energy_tev":0.01}}""",
                ai => ai.Embed(new() { Model = "e/m", Input = ["a"] })
            )
            .UnwrapOrThrow();
        AssertSent("""{"model":"e/m","input":["a"]}""");
        Assert.Equal("https://ai.spacetime.internal/v1/embeddings", sentUri);
        Assert.Equal([0.5f, 1f], Assert.Single(reply.Embeddings));
        Assert.Equal(new EmbedUsage(2, 0.01), reply.Usage);
    }

    [Theory]
    [InlineData("my-key")]
    [InlineData(null)]
    public void YourOwnKeyGoesToOpenRouter(string? key)
    {
        var reply = Call(
                """{"choices":[{"message":{"content":"hello"}}]}""",
                ai => ai.OpenRouter(key).Chat(Hi)
            )
            .UnwrapOrThrow();
        Assert.Equal("hello", reply.Text);
        Assert.Equal("https://openrouter.ai/api/v1/chat/completions", sentUri);
        var headers = sentRequest!.Headers.ToDictionary(
            header => header.Name,
            header => System.Text.Encoding.ASCII.GetString(header.Value)
        );
        Assert.Equal($"Bearer {key}", headers["authorization"]);
        Assert.Equal("application/json", headers["content-type"]);
        Assert.Equal(TimeSpan.FromSeconds(180), sentRequest.Timeout);
    }

    [Theory]
    [InlineData(401, """{"error":{"code":401,"message":"no"}}""", "invalid_key", "no")]
    [InlineData(402, """{"error":{"code":402,"message":"x"}}""", "insufficient_quota", "x")]
    [InlineData(200, """{"error":{"code":429,"message":"x"}}""", "rate_limit_exceeded", "x")]
    [InlineData(504, "<html>", "timeout", "The AI call failed.")]
    public void OpenRouterErrorsHaveOurCodes(
        ushort status,
        string reply,
        string code,
        string message
    )
    {
        var error = Call(reply, ai => ai.OpenRouter("my-key").Chat(Hi), status)
            .Match<AiError?>(_ => null, error => error);
        Assert.Equal($"{code}: OpenRouter: {message}", error?.ToString());
    }

    [Theory]
    [InlineData(
        402,
        """{"error":{"code":"insufficient_quota","message":"over"}}""",
        "insufficient_quota",
        "over"
    )]
    [InlineData(
        429,
        """{"error":{"code":429,"message":{}}}""",
        "upstream_error",
        "The AI call failed."
    )]
    [InlineData(502, "<html>", "upstream_error", "The AI call failed.")]
    [InlineData(200, """{"choices":[{"message":{}}],"data":[]}""", "upstream_error", null)]
    [InlineData(
        200,
        """{"choices":[{"message":{"content":"partial"},"finish_reason":"error"}],"data":[{"embedding":[]}]}""",
        "upstream_error",
        null
    )]
    [InlineData(200, "{}", "upstream_error", null)]
    [InlineData(200, """{"choices":[{"message":"x"}],"data":{}}""", "upstream_error", null)]
    [InlineData(200, """{"data":[{"embedding":[0.5,null]}]}""", "upstream_error", null)]
    public void BadRepliesAreErrors(ushort status, string reply, string code, string? message)
    {
        var request = new EmbedRequest { Model = "e/m", Input = ["a"] };
        foreach (
            var error in new[]
            {
                Call(reply, ai => ai.Embed(request), status)
                    .Match<AiError?>(_ => null, error => error),
                Call(reply, ai => ai.Chat(Hi), status).Match<AiError?>(_ => null, error => error),
            }
        )
        {
            Assert.Equal(code, error?.Code);
            if (message is not null)
            {
                Assert.Equal(message, error?.Message);
            }
        }
    }
}
