using System.Text.Json.Nodes;
using SpacetimeDB;

#pragma warning disable STDB_UNSTABLE
public static partial class Module
{
    [SpacetimeDB.Procedure]
    public static string live_chat(ProcedureContext ctx, bool tool)
    {
        using var stream = ctx.Ai.ChatStream(new ChatRequest
        {
            Model = "openai/gpt-4.1-nano",
            Messages = [ChatMessage.User(tool ? "Call square with x=7." : "Count from 1 to 8. Digits and spaces only.")],
            Temperature = 0,
            MaxCompletionTokens = 48,
            Tools = tool ? [new Tool
            {
                Name = "square",
                Parameters = JsonNode.Parse("""{"type":"object","properties":{"x":{"type":"integer"}},"required":["x"]}""")!.AsObject(),
            }] : null,
            ToolChoice = tool ? ToolChoice.Required : null,
        }).UnwrapOrThrow();
        var parts = new JsonArray();
        while (stream.ReadNext().UnwrapOrThrow() is { } part)
            parts.Add((JsonNode)part);
        var reply = stream.Response().UnwrapOrThrow();
        var output = new JsonObject { ["parts"] = parts, ["text"] = reply.Text };
        if (tool)
        {
            var call = reply.ToolCalls.Single();
            output = new JsonObject { ["id"] = call.Id, ["name"] = call.Name, ["arguments"] = call.Arguments };
        }
        return new JsonObject
        {
            ["energy"] = reply.Usage.EnergyTev,
            ["pending"] = reply.Usage.BillingPending,
            ["finish"] = reply.FinishReason,
            ["output"] = output,
        }.ToJsonString();
    }

    [SpacetimeDB.Procedure]
    public static string live_embed(ProcedureContext ctx)
    {
        var reply = ctx.Ai.Embed(new EmbedRequest
        {
            Model = "openai/text-embedding-3-small",
            Input = ["red", "blue"],
            Dimensions = 8,
        }).UnwrapOrThrow();
        var vectors = new JsonArray();
        foreach (var vector in reply.Embeddings)
        {
            var row = new JsonArray();
            foreach (var component in vector)
                row.Add((JsonNode)component);
            vectors.Add((JsonNode)row);
        }
        return new JsonObject
        {
            ["energy"] = reply.Usage.EnergyTev,
            ["pending"] = reply.Usage.BillingPending,
            ["output"] = vectors,
        }.ToJsonString();
    }
}
