namespace Runtime.Tests;

using System.Text.Json.Nodes;
using SpacetimeDB;

public class AiTests
{
    private static JsonNode Parse(string json) => JsonNode.Parse(json)!;

    private static void AssertJson(string expected, JsonNode? actual) =>
        Assert.True(JsonNode.DeepEquals(Parse(expected), actual), actual?.ToJsonString());

    private static T Ok<T>(Result<T, AiError> result) =>
        result.Match(
            value => value,
            error => throw new Exception($"{error.Code}: {error.Message}")
        );

    private static AiError Err<T>(Result<T, AiError> result) =>
        result.Match(_ => throw new Exception("expected an error"), error => error);

    [Fact]
    public void ChatBodyHasOnlyTheFieldsGiven()
    {
        var body = Ai.ChatBody(
            new ChatRequest
            {
                Model = "a/b",
                Messages = [ChatMessage.System("s"), ChatMessage.User("u")],
            }
        );
        Assert.True(
            JsonNode.DeepEquals(
                body,
                Parse(
                    """{"model":"a/b","messages":[{"role":"system","content":"s"},{"role":"user","content":"u"}]}"""
                )
            ),
            body.ToJsonString()
        );
    }

    [Fact]
    public void ChatBodyCarriesToolsOptionsAndExtra()
    {
        var body = Ai.ChatBody(
            new ChatRequest
            {
                Model = "a/b",
                Messages = [ChatMessage.ToolResult("call_1", "{}")],
                Temperature = 0.2,
                MaxCompletionTokens = 10,
                Tools =
                [
                    new() { Name = "f", Parameters = (JsonObject)Parse("""{"type":"object"}""") },
                ],
                ToolChoice = ToolChoice.Name("f"),
                Extra = (JsonObject)Parse("""{"top_p":0.5}"""),
            }
        );
        AssertJson(
            """[{"role":"tool","content":"{}","tool_call_id":"call_1"}]""",
            body["messages"]!
        );
        Assert.Equal(0.2, body["temperature"]!.GetValue<double>());
        Assert.Equal(10u, body["max_completion_tokens"]!.GetValue<uint>());
        AssertJson(
            """[{"type":"function","function":{"name":"f","parameters":{"type":"object"}}}]""",
            body["tools"]!
        );
        AssertJson("""{"type":"function","function":{"name":"f"}}""", body["tool_choice"]!);
        Assert.Equal(0.5, body["top_p"]!.GetValue<double>());
    }

    [Fact]
    public void ChatReplyReadsTextToolCallsAndEnergy()
    {
        var reply = Ok(
            Ai.ParseChatReply(
                Parse(
                    """
                    {"choices":[{"message":{"content":null,"tool_calls":[
                      {"id":"c1","type":"function","function":{"name":"f","arguments":"{\"a\":1}"}}]},
                      "finish_reason":"tool_calls"}],
                     "usage":{"prompt_tokens":3,"completion_tokens":4,"energy_tev":0.25}}
                    """
                )
            )
        );
        Assert.Null(reply.Text);
        Assert.Equal("tool_calls", reply.FinishReason);
        Assert.Equal(new ToolCall("c1", "f", """{"a":1}"""), reply.ToolCalls.Single());
        Assert.Equal(3UL, reply.Usage.PromptTokens);
        Assert.Equal(4UL, reply.Usage.CompletionTokens);
        Assert.Equal(0.25, reply.Usage.EnergyTev);

        // The reply goes back into the conversation as an assistant message.
        var next = Ai.ChatBody(
            new ChatRequest { Model = "a/b", Messages = [ChatMessage.FromReply(reply)] }
        );
        AssertJson(
            """{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"f","arguments":"{\"a\":1}"}}]}""",
            next["messages"]![0]!
        );

        Assert.Equal("upstream_error", Err(Ai.ParseChatReply(Parse("{}"))).Code);
    }

    [Fact]
    public void EmbeddingsRoundTrip()
    {
        var body = Ai.EmbedBody(
            new EmbedRequest
            {
                Model = "e/m",
                Input = ["a", "b"],
                Dimensions = 2,
            }
        );
        AssertJson("""{"model":"e/m","input":["a","b"],"dimensions":2}""", body);

        var reply = Ok(
            Ai.ParseEmbedReply(
                Parse(
                    """{"data":[{"embedding":[0.5,1]},{"embedding":[0,-1]}],"usage":{"prompt_tokens":2,"energy_tev":0.01}}"""
                )
            )
        );
        Assert.Equal([0.5f, 1f], reply.Embeddings[0]);
        Assert.Equal([0f, -1f], reply.Embeddings[1]);
        Assert.Equal(2UL, reply.Usage.PromptTokens);
        Assert.Equal(0.01, reply.Usage.EnergyTev);
        Assert.Equal("upstream_error", Err(Ai.ParseEmbedReply(Parse("{}"))).Code);
    }

    [Theory]
    [InlineData("null")]
    [InlineData("[0.5,\"1\"]")]
    [InlineData("[0.5,null]")]
    public void EmbeddingThatIsNotNumbersIsRefused(string embedding)
    {
        var error = Err(Ai.ParseEmbedReply(Parse($$"""{"data":[{"embedding":{{embedding}}}]}""")));
        Assert.Equal("upstream_error", error.Code);
        Assert.Contains("an embedding is not a list of numbers", error.Message);
    }

    [Theory]
    [InlineData(
        402,
        """{"error":{"code":"insufficient_quota","message":"cap"}}""",
        "insufficient_quota",
        "cap"
    )]
    [InlineData(429, """{"error":{"code":429,"message":"slow"}}""", "rate_limit_exceeded", "slow")]
    [InlineData(400, """{"error":{"code":400,"message":"bad"}}""", "invalid_request", "bad")]
    [InlineData(408, "null", "timeout", "The call failed.")]
    [InlineData(500, "null", "upstream_error", "The call failed.")]
    public void ErrorsKeepOurCodesAndMapOthersByStatus(
        ushort status,
        string reply,
        string code,
        string message
    )
    {
        var error = Ai.ErrorFromReply(status, JsonNode.Parse(reply), false);
        Assert.Equal(code, error.Code);
        Assert.Equal(message, error.Message);
    }

    [Fact]
    public void ARefusedKeyIsInvalidKeyOnlyFromOpenRouter()
    {
        var gateway = JsonNode.Parse("""{"error":{"code":"invalid_token","message":"bad"}}""");
        Assert.Equal("upstream_error", Ai.ErrorFromReply(401, gateway, false).Code);
        Assert.Equal("invalid_key", Ai.ErrorFromReply(401, null, true).Code);
        Assert.Equal("upstream_error", Ai.ErrorFromReply(403, null, true).Code);
    }

    [Fact]
    public void OnlyStreamTrueIsRefused()
    {
        Assert.True(Ai.AsksForStream(new JsonObject { ["stream"] = true }));
        Assert.False(Ai.AsksForStream(new JsonObject { ["stream"] = false }));
        Assert.False(Ai.AsksForStream(null));
    }
}
