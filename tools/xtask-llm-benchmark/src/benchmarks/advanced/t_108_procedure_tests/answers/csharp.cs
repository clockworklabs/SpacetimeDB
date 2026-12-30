using SpacetimeDB;
using SpacetimeDB.Testing;

public static class Tests
{
    public static void Check()
    {
        foreach (ushort code in new ushort[] { 200, 503, 0 })
        {
            using var test = ModuleTestContext.Create(typeof(Module).Assembly);
            var requests = new List<string>();
            var ctx = test.CreateProcedureContextBuilder(TestAuth.Internal()).Http((_, request) =>
            {
                requests.Add(request.Uri);
                return code == 0
                    ? Result<HttpResponse, HttpError>.Err(new HttpError("offline"))
                    : Result<HttpResponse, HttpError>.Ok(
                        new HttpResponse(code, SpacetimeDB.HttpVersion.Http11, [], HttpBody.Empty));
            }).Build();
            Module.Probe(ctx);
            if (requests.Single() != "https://example.invalid/status") throw new Exception("wrong request");
            if (test.Db.Failure.Count != (code == 200 ? 0UL : 1UL)) throw new Exception("wrong failure count");
        }
    }
}
