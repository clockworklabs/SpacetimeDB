using SpacetimeDB;
using SpacetimeDB.Testing;

public static class Tests
{
    public static void Check()
    {
        using var test = ModuleTestContext.Create(typeof(Module).Assembly);
        var alice = TestAuth.FromJwtPayload("""{"iss":"test","sub":"alice"}""",
            ConnectionId.FromHexString("00000000000000000000000000000001")!.Value);
        var bob = TestAuth.FromJwtPayload("""{"iss":"test","sub":"bob"}""",
            ConnectionId.FromHexString("00000000000000000000000000000002")!.Value);
        void Verify(string text)
        {
            var row = test.Db.Note.Id.Find(7)!.Value;
            if (!row.Owner.Equals(alice.Sender!.Value) || row.Text != text) throw new Exception("wrong note");
        }
        foreach (var text in new[] { "one", "two" })
        {
            test.WithReducerTx(alice, ctx => Module.Save(ctx, 7, text));
            Verify(text);
        }
        bool rejected = false;
        try { test.WithReducerTx(bob, ctx => Module.Save(ctx, 7, "bad")); }
        catch (Exception) { rejected = true; }
        if (!rejected) throw new Exception("accepted foreign edit");
        Verify("two");
    }
}
