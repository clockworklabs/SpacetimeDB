using System.Reflection;
using BenchmarkDotNet.Attributes;
using SpacetimeDB;
using SpacetimeDB.BSATN;
using SpacetimeDB.ClientApi;
using SpacetimeDB.Types;

/// <summary>
/// Measures how the client cache applies server updates: decoding rows, updating the cache and its indexes,
/// and invoking row callbacks. It uses the chat template's generated tables: <c>User</c> has a primary key,
/// <c>Message</c> has none.
///
/// The generated types are classes unless the build defines <c>SPACETIME_STRUCT_TYPES</c>. To compare, run it twice:
/// <code>
/// dotnet run -c Release -- --filter '*TableApply*'
/// DefineConstants=SPACETIME_STRUCT_TYPES dotnet run -c Release -- --filter '*TableApply*'
/// </code>
/// Pass the define as an environment variable: <c>-p:DefineConstants=...</c> would replace the project's other defines.
/// The benchmark runs in process, so it measures the build that was just made.
/// </summary>
[MemoryDiagnoser]
[InProcess]
public class TableApplyBenchmarks
{
    [Params(100, 10_000)]
    public int RowCount { get; set; }

    /// <summary>Whether each table has a no-op <c>OnInsert</c>, <c>OnDelete</c> and <c>OnUpdate</c> listener.</summary>
    [Params(false, true)]
    public bool Listeners { get; set; }

    private DbConnection conn = null!;
    private IEventContext context = null!;
    private IRemoteTableHandle users = null!;
    private IRemoteTableHandle messages = null!;

    private TableUpdate insertUsers = null!;
    private TableUpdate deleteUsers = null!;
    private TableUpdate renameUsers = null!;
    private TableUpdate renameUsersBack = null!;
    private TableUpdate insertMessages = null!;
    private TableUpdate deleteMessages = null!;

    [GlobalSetup]
    public void GlobalSetup()
    {
        Console.WriteLine($"// Generated rows are {(typeof(User).IsValueType ? "structs" : "classes")}");

        DbConnection.IsTesting = true;
        conn = DbConnection.Builder().WithUri("wss://example.invalid").WithDatabaseName("benchmark").Build();
        // The cache only accepts the generated `EventContext`, whose constructor is internal to the bindings.
        var toEventContext = typeof(DbConnection).GetMethod("ToEventContext", BindingFlags.Instance | BindingFlags.NonPublic)!;
        context = (IEventContext)toEventContext.Invoke(conn, [new Event<Reducer>.Transaction()])!;
        users = conn.Db.User;
        messages = conn.Db.Message;

        if (Listeners)
        {
            conn.Db.User.OnInsert += (_, _) => { };
            conn.Db.User.OnDelete += (_, _) => { };
            conn.Db.User.OnUpdate += (_, _, _) => { };
            conn.Db.Message.OnInsert += (_, _) => { };
            conn.Db.Message.OnDelete += (_, _) => { };
        }

        var identities = Enumerable.Range(0, RowCount).Select(MakeIdentity).ToList();
        var named = identities.Select(id => new User(id, "name", true)).ToList();
        var renamed = identities.Select(id => new User(id, "renamed", true)).ToList();
        var sent = Enumerable.Range(0, RowCount)
            .Select(i => new Message(identities[i], new Timestamp(i), "hello"))
            .ToList();

        insertUsers = MakeUpdate("user", inserts: named, deletes: []);
        deleteUsers = MakeUpdate("user", inserts: [], deletes: named);
        renameUsers = MakeUpdate("user", inserts: renamed, deletes: named);
        renameUsersBack = MakeUpdate("user", inserts: named, deletes: renamed);
        insertMessages = MakeUpdate("message", inserts: sent, deletes: []);
        deleteMessages = MakeUpdate("message", inserts: [], deletes: sent);

        // Check that each update really changes the cache, so the benchmarks measure real work.
        Apply(users, insertUsers);
        Check(conn.Db.User.Count == RowCount, "inserting users");
        Apply(users, renameUsers);
        Check(conn.Db.User.Count == RowCount && conn.Db.User.Iter().All(u => u.Name == "renamed"), "updating users");
        Apply(users, renameUsersBack);
        Apply(users, deleteUsers);
        Check(conn.Db.User.Count == 0, "deleting users");
        Apply(messages, insertMessages);
        Check(conn.Db.Message.Count == RowCount, "inserting messages");
        Apply(messages, deleteMessages);
        Check(conn.Db.Message.Count == 0, "deleting messages");
    }

    /// <summary>
    /// Stops the connection's message-parsing thread. It isn't a background thread, so it would keep the process
    /// running after the benchmarks finish.
    /// </summary>
    [GlobalCleanup]
    public void GlobalCleanup() => conn.Disconnect();

    private static void Check(bool condition, string what)
    {
        if (!condition)
        {
            throw new InvalidOperationException($"Benchmark setup failed while {what}");
        }
    }

    [IterationSetup(Target = nameof(UpdateUsers))]
    public void InsertUsersForUpdate() => Apply(users, insertUsers);

    [IterationCleanup(Target = nameof(UpdateUsers))]
    public void DeleteUsersAfterUpdate() => Apply(users, deleteUsers);

    /// <summary>Inserts every user, then deletes them. Rows are keyed by their primary key.</summary>
    [Benchmark]
    public void InsertDeleteUsers()
    {
        Apply(users, insertUsers);
        Apply(users, deleteUsers);
    }

    /// <summary>Inserts every message, then deletes them. Rows are keyed by the whole row.</summary>
    [Benchmark]
    public void InsertDeleteMessages()
    {
        Apply(messages, insertMessages);
        Apply(messages, deleteMessages);
    }

    /// <summary>Updates every user, then updates them back, so the cache ends as it started.</summary>
    [Benchmark]
    public void UpdateUsers()
    {
        Apply(users, renameUsers);
        Apply(users, renameUsersBack);
    }

    /// <summary>
    /// Does what the connection does with one table's update: parse it, apply it in three phases, then give it back.
    /// </summary>
    private void Apply(IRemoteTableHandle table, TableUpdate update)
    {
        var parsed = ParsedDatabaseUpdate.New();
        table.Parse(update, parsed);
        var tableUpdate = parsed.Updates[table];
        table.PreApply(context, tableUpdate);
        table.Apply(context, tableUpdate);
        table.PostApply(context);
        parsed.Release();
    }

    private static Identity MakeIdentity(int i)
    {
        var bytes = new byte[32];
        BitConverter.TryWriteBytes(bytes, i);
        return Identity.From(bytes);
    }

    private static TableUpdate MakeUpdate<T>(string table, List<T> inserts, List<T> deletes)
        where T : IStructuralReadWrite =>
        new()
        {
            TableName = table,
            Rows = [new TableUpdateRows.PersistentTable(new PersistentTableRows { Inserts = EncodeRows(inserts), Deletes = EncodeRows(deletes) })],
        };

    private static BsatnRowList EncodeRows<T>(List<T> rows)
        where T : IStructuralReadWrite
    {
        var offsets = new List<ulong>();
        using var stream = new MemoryStream();
        using var writer = new BinaryWriter(stream);
        foreach (var row in rows)
        {
            offsets.Add((ulong)stream.Length);
            row.WriteFields(writer);
        }
        return new BsatnRowList { RowsData = stream.ToArray().ToList(), SizeHint = new RowSizeHint.RowOffsets(offsets) };
    }
}
