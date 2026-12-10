namespace SpacetimeDB.Testing.Tests;

using SpacetimeDB.Internal;
using TestingModule;

public class UniqueIndexTests
{
    [Fact]
    public void StructIndexesUseTheOwningTransaction()
    {
        using var test = ModuleTestContext.Create(typeof(Entry).Assembly);
        var first = test.Db.Entries.Insert(new Entry { Text = "first" });
        var second = test.Db.Entries.Insert(new Entry { Text = "second" });
        Assert.Null(test.Db.Entries.Id.Find(0));
        var updated = test.Db.Entries.Id.Update(new Entry { Id = first.Id, Text = "updated" });
        Assert.Equal(updated, test.Db.Entries.Id.Find(first.Id));

        Assert.Throws<InvalidOperationException>(
            () =>
                test.WithReducerTx(
                    TestAuth.Internal(),
                    ctx =>
                    {
                        ctx.Db.Entries.Id.Update(new Entry { Id = first.Id, Text = "rolled back" });
                        Assert.Equal("rolled back", ctx.Db.Entries.Id.Find(first.Id)!.Value.Text);
                        Assert.True(ctx.Db.Entries.Id.Delete(second.Id));
                        throw new InvalidOperationException("rollback");
                    }
                )
        );
        Assert.Equal(updated, test.Db.Entries.Id.Find(first.Id));
        Assert.Equal(second, test.Db.Entries.Id.Find(second.Id));

        Assert.True(test.Db.Entries.Id.Delete(first.Id));
        Assert.False(test.Db.Entries.Id.Delete(first.Id));
    }

    [Fact]
    public void ClassIndexesPreserveConstraintsAndGeneratedColumns()
    {
        using var test = ModuleTestContext.Create(typeof(Account).Assembly);
        var first = test.Db.Accounts.Insert(new Account { Id = 1, Name = "first" });
        test.Db.Accounts.Insert(new Account { Id = 2, Name = "second" });
        var updated = test.Db.Accounts.Id.Update(new Account { Id = 1, Name = "updated" });
        Assert.True(updated.Serial > first.Serial);
        Assert.Equal(updated.Serial, test.Db.Accounts.Id.Find(1)!.Serial);
        Assert.Null(test.Db.Accounts.Name.Find("first"));
        Assert.Equal(updated.Id, test.Db.Accounts.Name.Find("updated")!.Id);
        Assert.Throws<UniqueConstraintViolationException>(
            () =>
                test.Db.Accounts.Id.Update(
                    new Account
                    {
                        Id = 1,
                        Serial = updated.Serial,
                        Name = "second",
                    }
                )
        );
        Assert.Equal("updated", test.Db.Accounts.Id.Find(1)!.Name);

        var readOnly = new LocalReadOnly(test.Db.Access!);
        Assert.Equal(updated.Serial, readOnly.Accounts.Name.Find("updated")!.Serial);
        Assert.Null(readOnly.Accounts.Name.Find("missing"));
        Assert.True(test.Db.Accounts.Name.Delete("updated"));
        Assert.False(test.Db.Accounts.Name.Delete("updated"));
        Assert.Equal(2UL, Assert.Single(test.Db.Accounts.Iter()).Id);
    }

    [Fact]
    public void StructIndexesUpsert()
    {
        using var test = ModuleTestContext.Create(typeof(Entry).Assembly);

        // No row has this key, so upsert inserts and fills in the generated id.
        var first = test.Db.Entries.Id.Upsert(new Entry { Text = "first" });
        Assert.NotEqual(0UL, first.Id);
        Assert.Equal(first, test.Db.Entries.Id.Find(first.Id));

        // A row has this key, so upsert replaces it.
        var updated = test.Db.Entries.Id.Upsert(new Entry { Id = first.Id, Text = "updated" });
        Assert.Equal(new Entry { Id = first.Id, Text = "updated" }, updated);
        Assert.Equal(updated, Assert.Single(test.Db.Entries.Iter()));

        Assert.Throws<InvalidOperationException>(
            () =>
                test.WithReducerTx(
                    TestAuth.Internal(),
                    ctx =>
                    {
                        ctx.Db.Entries.Id.Upsert(new Entry { Id = first.Id, Text = "rolled back" });
                        ctx.Db.Entries.Id.Upsert(new Entry { Text = "rolled back" });
                        Assert.Equal(2UL, ctx.Db.Entries.Count);
                        throw new InvalidOperationException("rollback");
                    }
                )
        );
        Assert.Equal(updated, Assert.Single(test.Db.Entries.Iter()));
    }

    [Fact]
    public void ClassIndexesUpsertThroughAnyUniqueColumn()
    {
        using var test = ModuleTestContext.Create(typeof(Account).Assembly);
        var first = test.Db.Accounts.Id.Upsert(new Account { Id = 1, Name = "first" });
        Assert.NotEqual(0UL, first.Serial);
        test.Db.Accounts.Name.Upsert(new Account { Id = 2, Name = "second" });
        Assert.Equal(2UL, test.Db.Accounts.Count);

        // Upserting through the primary key keeps the row's place and can rename it.
        var renamed = test.Db.Accounts.Id.Upsert(
            new Account
            {
                Id = 1,
                Serial = first.Serial,
                Name = "renamed",
            }
        );
        Assert.Equal(first.Serial, renamed.Serial);
        Assert.Null(test.Db.Accounts.Name.Find("first"));
        Assert.Equal(1UL, test.Db.Accounts.Name.Find("renamed")!.Id);

        // Upserting through a unique column that isn't the primary key replaces the row with that name.
        var moved = test.Db.Accounts.Name.Upsert(
            new Account
            {
                Id = 3,
                Serial = first.Serial,
                Name = "renamed",
            }
        );
        Assert.Equal(3UL, moved.Id);
        Assert.Null(test.Db.Accounts.Id.Find(1));
        Assert.Equal(2UL, test.Db.Accounts.Count);

        // A failed upsert leaves the table unchanged, whether it would have updated or inserted.
        Assert.Throws<UniqueConstraintViolationException>(
            () =>
                test.Db.Accounts.Id.Upsert(
                    new Account
                    {
                        Id = 3,
                        Serial = first.Serial,
                        Name = "second",
                    }
                )
        );
        Assert.Throws<UniqueConstraintViolationException>(
            () => test.Db.Accounts.Id.Upsert(new Account { Id = 4, Name = "second" })
        );
        Assert.Equal(2UL, test.Db.Accounts.Count);
        Assert.Equal("renamed", test.Db.Accounts.Id.Find(3)!.Name);
        Assert.Equal(2UL, test.Db.Accounts.Name.Find("second")!.Id);

        // The same holds for a row that the failing transaction itself wrote.
        test.WithReducerTx(
            TestAuth.Internal(),
            ctx =>
            {
                ctx.Db.Accounts.Id.Upsert(
                    new Account
                    {
                        Id = 3,
                        Serial = first.Serial,
                        Name = "pending",
                    }
                );
                Assert.Throws<UniqueConstraintViolationException>(
                    () =>
                        ctx.Db.Accounts.Id.Upsert(
                            new Account
                            {
                                Id = 3,
                                Serial = first.Serial,
                                Name = "second",
                            }
                        )
                );
                Assert.Equal("pending", ctx.Db.Accounts.Id.Find(3)!.Name);
                Assert.Equal(2UL, ctx.Db.Accounts.Count);
            }
        );
    }
}
