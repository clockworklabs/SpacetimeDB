namespace SpacetimeDB.Testing.Tests;

using SpacetimeDB.Internal;
using TestingModule;

public class DirectIndexTests
{
    [Fact]
    public void DirectIndexesAreEmittedOnlyForTheSelectedTable()
    {
        var builder = new ModuleBuilder();
        Schema.Register(builder);
        var sections = builder.BuildModuleDefinition().Sections;
        var tables = sections.OfType<RawModuleDefV10Section.Tables>().Single().Tables_;
        var direct = tables.Single(table => table.SourceName == "DirectEntries");
        var byId = direct.Indexes.Single(index => index.AccessorName == "ById");
        Assert.Equal("DirectEntries_Id_idx_direct", byId.SourceName);
        Assert.Equal(new RawIndexAlgorithm.Direct(1), byId.Algorithm);
        var indexNames = sections
            .OfType<RawModuleDefV10Section.ExplicitNames>()
            .Single()
            .ExplicitNames_.Entries;
        Assert.Contains(
            indexNames.OfType<ExplicitNameEntry.Index>(),
            entry =>
                entry.Index_.SourceName == byId.SourceName
                && entry.Index_.CanonicalName == "dense_entry_id"
        );
        Assert.Equal(
            new RawIndexAlgorithm.Direct(2),
            direct.Indexes.Single(index => index.AccessorName == "Code").Algorithm
        );

        var btree = tables.Single(table => table.SourceName == "BTreeEntries");
        var byBTreeId = Assert.Single(btree.Indexes);
        Assert.Equal("ByBTreeId", byBTreeId.AccessorName);
        Assert.IsType<RawIndexAlgorithm.BTree>(byBTreeId.Algorithm);
    }

    [Fact]
    public void DirectIndexesSupportPointOperations()
    {
        using var test = ModuleTestContext.Create(typeof(IndexedEntry).Assembly);
        var first = new IndexedEntry
        {
            Id = 0,
            Text = "first",
            Code = 10,
        };
        var second = new IndexedEntry
        {
            Id = 1,
            Text = "second",
            Code = 11,
        };
        test.Db.DirectEntries.Insert(first);
        test.Db.DirectEntries.Insert(second);

        var direct = test.Db.DirectEntries;
        Assert.Equal(first, direct.ById.Find(0));
        Assert.Null(direct.ById.Find(2));
        Assert.Equal(second, direct.Code.Find(11));
        var readOnly = new LocalReadOnly(test.Db.Access!);
        Assert.Equal(second, readOnly.DirectEntries.ById.Find(1));
        Assert.Null(readOnly.DirectEntries.ById.Find(2));

        first.Text = "updated";
        Assert.Equal(first, direct.ById.Update(first));
        Assert.Equal(first, Assert.Single(direct.ByTextAndId.Filter("updated")));
        Assert.True(direct.Code.Delete(10));
        Assert.False(direct.Code.Delete(10));
        Assert.Null(direct.ById.Find(0));

        test.Db.BTreeEntries.Insert(first);
        Assert.Equal(first, test.Db.BTreeEntries.ByBTreeId.Find(0));
    }
}
