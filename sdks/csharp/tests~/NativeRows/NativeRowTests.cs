// Tests the SDK's native rows (src/NativeRows.cs) and the code BSATN.Codegen generates for INativeRow types,
// against the stand-ins for Unity's collections in UnityStandIns.cs.
namespace SpacetimeDB.Tests;

using SpacetimeDB.BSATN;
using Unity.Collections;
using Unity.Collections.LowLevel.Unsafe;
using Xunit;

[SpacetimeDB.Type]
public partial struct NativeTag : INativeRow
{
    public int Id;
    public UnsafeText Label;
}

/// <summary>A row as <c>spacetime generate --burst</c> declares it.</summary>
[SpacetimeDB.Type]
public partial struct NativePlayer : INativeRow
{
    public uint Id;
    public UnsafeText Name;
    public UnsafeText? Nickname;
    public int? Score;
    public UnsafeList<int> Items;
    public UnsafeList<UnsafeText> Tags;
    public UnsafeList<NativeTag> Children;
    public NativeTag Best;
}

/// <summary>The same row with managed fields, as the bindings declare it without <c>--burst</c>.</summary>
[SpacetimeDB.Type]
public partial class ManagedTag
{
    public int Id;
    public string Label = "";
}

[SpacetimeDB.Type]
public partial class ManagedPlayer
{
    public uint Id;
    public string Name = "";
    public string? Nickname;
    public int? Score;
    public List<int> Items = new();
    public List<string> Tags = new();
    public List<ManagedTag> Children = new();
    public ManagedTag Best = new();
}

// The stand-ins count live allocations globally, so these tests don't run in parallel with each other.
[Collection(nameof(NativeRowTests))]
public class NativeRowTests
{
    private static ManagedPlayer Player(string name = "Bradley") => new()
    {
        Id = 7,
        Name = name,
        Nickname = "Brad ✓",
        Score = null,
        Items = new() { 1, 2, 3 },
        Tags = new() { "", "tag" },
        Children = new() { new() { Id = 1, Label = "one" }, new() { Id = 2, Label = "" } },
        Best = new() { Id = 3, Label = "best" },
    };

    private static NativePlayer Read(ManagedPlayer player) =>
        IStructuralReadWrite.Read<NativePlayer>(new BinaryReader(new MemoryStream(IStructuralReadWrite.ToBytes(player))));

    private static void Free(ref NativePlayer player) => NativeRow.Dispose(ref player);

    [Fact]
    public void RoundTripsAndFreesEverything()
    {
        var before = Allocations.Count;
        var managed = Player();
        var native = Read(managed);
        try
        {
            Assert.Equal(7u, native.Id);
            Assert.Equal("Bradley", native.Name.ToString());
            Assert.Equal("Brad ✓", native.Nickname?.ToString());
            Assert.Null(native.Score);
            Assert.Equal(new[] { 1, 2, 3 }, Enumerable.Range(0, native.Items.Length).Select(i => native.Items[i]));
            Assert.Equal(new[] { "", "tag" }, Enumerable.Range(0, native.Tags.Length).Select(i => native.Tags[i].ToString()));
            Assert.Equal("one", native.Children[0].Label.ToString());
            Assert.Equal("best", native.Best.Label.ToString());

            // Both write the same BSATN.
            Assert.Equal(IStructuralReadWrite.ToBytes(managed), IStructuralReadWrite.ToBytes(native));
        }
        finally
        {
            Free(ref native);
        }
        Assert.Equal(before, Allocations.Count);
    }

    [Fact]
    public void ComparesAndHashesByContent()
    {
        var a = Read(Player());
        var b = Read(Player());
        var c = Read(Player("Alice"));
        try
        {
            // Different buffers with the same contents.
            Assert.True(a.Equals(b));
            Assert.True(a == b);
            Assert.Equal(a.GetHashCode(), b.GetHashCode());
            Assert.False(a.Equals(c));

            b.Nickname = null;
            Assert.False(a.Equals(b));
        }
        finally
        {
            Free(ref a);
            Free(ref b);
            Free(ref c);
        }
    }

    [Fact]
    public void TextThatWasNeverCreatedIsEmpty()
    {
        var empty = new UnsafeText(0, Allocator.Persistent);
        try
        {
            Assert.True(UnsafeTextRW.ContentEquals(default, empty));
            Assert.Equal(UnsafeTextRW.ContentHash(empty), UnsafeTextRW.ContentHash(default));

            // A row left at its default writes empty strings and lists.
            var row = new NativePlayer { Best = new NativeTag() };
            var expected = new ManagedPlayer { Name = "", Best = new ManagedTag { Label = "" } };
            Assert.Equal(IStructuralReadWrite.ToBytes(expected), IStructuralReadWrite.ToBytes(row));
        }
        finally
        {
            empty.Dispose();
        }
    }

    [Fact]
    public void TruncatedTextIsFreed()
    {
        var before = Allocations.Count;
        var bytes = IStructuralReadWrite.ToBytes(new SpacetimeDB.BSATN.String(), "Bradley");
        var reader = new BinaryReader(new MemoryStream(bytes[..^1]));
        Assert.Throws<EndOfStreamException>(() => new UnsafeTextRW().Read(reader));
        Assert.Equal(before, Allocations.Count);
    }
}
