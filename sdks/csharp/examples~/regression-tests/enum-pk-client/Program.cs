// Plain enum primary keys in generated C# bindings (#6766).
// Run through tools~/run-regression-tests.sh.

using RegressionTests.Shared;
using SpacetimeDB;
using SpacetimeDB.Types;

string HOST = Environment.GetEnvironmentVariable("SPACETIMEDB_SERVER_URL") ?? "http://localhost:3000";
const string DBNAME = "enum-pk-tests";

var done = false;

void Require(bool condition, string message) => RegressionTestHarness.Require(condition, message);

void OnConnected(DbConnection conn, Identity identity, string authToken)
{
    conn.Db.EnumPk.OnInsert += (ctx, row) =>
    {
        if (row.Kind == ItemKind.Sword)
        {
            // Insert a second key, so lookups have to tell the variants apart.
            conn.Reducers.InsertEnumPk(ItemKind.Shield, 2);
            return;
        }

        Require(ctx.Db.EnumPk.Count == 2, "expected two rows");
        Require(ctx.Db.EnumPk.Kind.Find(ItemKind.Sword)?.Value == 1, "wrong row for Sword");
        Require(ctx.Db.EnumPk.Kind.Find(ItemKind.Shield)?.Value == 2, "wrong row for Shield");
        conn.Reducers.UpdateEnumPk(ItemKind.Sword, 10);
    };

    // OnUpdate fires only if the client matches old and new rows by primary key.
    conn.Db.EnumPk.OnUpdate += (ctx, oldRow, newRow) =>
    {
        Require(oldRow.Kind == ItemKind.Sword && newRow.Kind == ItemKind.Sword, "wrong key updated");
        Require(oldRow.Value == 1 && newRow.Value == 10, "wrong values in update");
        Require(ctx.Db.EnumPk.Kind.Find(ItemKind.Sword)?.Value == 10, "index not updated");
        conn.Reducers.DeleteEnumPk(ItemKind.Sword);
    };

    conn.Db.EnumPk.OnDelete += (ctx, row) =>
    {
        Require(row.Kind == ItemKind.Sword, "wrong key deleted");
        Require(ctx.Db.EnumPk.Kind.Find(ItemKind.Sword) == null, "deleted key still found");
        Require(ctx.Db.EnumPk.Kind.Find(ItemKind.Shield)?.Value == 2, "other key was affected");
        done = true;
    };

    conn.OnUnhandledReducerError += (_, error) => throw error;

    conn.SubscriptionBuilder()
        .OnApplied(_ => conn.Reducers.InsertEnumPk(ItemKind.Sword, 1))
        .OnError((_, error) => throw error)
        .SubscribeToAllTables();
}

RegressionTestHarness.RegisterUnhandledExceptionExitHandler();
var db = RegressionTestHarness.ConnectToDatabase(HOST, DBNAME, OnConnected);
RegressionTestHarness.FrameTickUntilComplete(db, () => done, timeoutSeconds: 20);
Log.Info("Success");
Environment.Exit(0);
