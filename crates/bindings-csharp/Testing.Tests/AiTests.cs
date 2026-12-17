namespace SpacetimeDB.Testing.Tests;

using System.Text.Json.Nodes;
using TestingModule;

#pragma warning disable STDB_UNSTABLE

public class AiTests
{
    private JsonNode? sent;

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
                    var body = HttpBody.FromString(reply);
                    return new HttpResponse(status, HttpVersion.Http11, [], body);
                }
            )
            .Build();
        return call(procedure.Ai);
    }

    private void AssertSent(string expected) =>
        Assert.True(JsonNode.DeepEquals(JsonNode.Parse(expected), sent), sent?.ToJsonString());

    private static readonly ChatRequest Hi = new()
    {
        Model = "a/b",
        Messages = [ChatMessage.User("hi")],
    };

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
        Assert.Equal("hello", reply.Text);
        Assert.Equal("stop", reply.FinishReason);
        Assert.Equal(new ChatUsage(3, 4, 0.25), reply.Usage);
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
            Tools = [new() { Name = "f", Parameters = new() { ["type"] = "object" } }],
            ToolChoice = ToolChoice.Name("f"),
            ResponseFormat = new JsonObject { ["type"] = "json_object" },
            Extra = new() { ["top_p"] = 0.5, ["seed"] = 8 },
        };
        Call("""{"choices":[{"message":{}}]}""", ai => ai.Chat(request)).UnwrapOrThrow();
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
        Assert.Equal([0.5f, 1f], Assert.Single(reply.Embeddings));
        Assert.Equal(new EmbedUsage(2, 0.01), reply.Usage);
    }

    [Theory]
    [InlineData(402, """{"error":{"code":"insufficient_quota"}}""", "insufficient_quota")]
    [InlineData(502, "<html>", "upstream_error")]
    [InlineData(200, "{}", "upstream_error")]
    [InlineData(200, """{"data":[{"embedding":[0.5,null]}]}""", "upstream_error")]
    public void BadRepliesAreErrors(ushort status, string reply, string code)
    {
        var request = new EmbedRequest { Model = "e/m", Input = ["a"] };
        Assert.Equal(
            code,
            Call(reply, ai => ai.Embed(request), status).Match(_ => "", error => error.Code)
        );
        Assert.Equal(
            code,
            Call(reply, ai => ai.Chat(Hi), status).Match(_ => "", error => error.Code)
        );
    }
}
