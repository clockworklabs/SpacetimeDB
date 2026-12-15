namespace SpacetimeDB;

using Xunit;

public static partial class EqualityTests
{
    [Type]
    public partial struct Cell
    {
        public int X;
        public int Y;
    }

    [Fact]
    public static void GeneratedStructObjectEquality()
    {
        var cell = new Cell { X = 1, Y = 2 };
        object equal = new Cell { X = 1, Y = 2 };
        object different = new Cell { X = 1, Y = 3 };
        Cell? nullable = new Cell { X = 1, Y = 2 };
        Cell? empty = null;

        Assert.True(cell.Equals(equal));
        Assert.False(cell.Equals(different));
        Assert.False(cell.Equals((object?)null));
        Assert.False(cell.Equals(new object()));
        Assert.True(object.Equals(cell, equal));
        Assert.False(object.Equals(cell, different));
        Assert.True(object.Equals(cell, nullable));
        Assert.False(object.Equals(cell, empty));
        Assert.True(EqualityComparer<object>.Default.Equals(cell, equal));
        Assert.False(EqualityComparer<object>.Default.Equals(cell, different));
        Assert.Contains(equal, new HashSet<object> { cell });
    }

    // `different` must differ from `a` in a single field, so each call checks that field is compared.
    static void AssertEqualityContract<T>(T a, T same, T different)
        where T : struct, IEquatable<T>
    {
        Assert.True(a.Equals(same));
        Assert.Equal(a.GetHashCode(), same.GetHashCode());
        Assert.False(a.Equals(different));
    }

    [Fact]
    public static void U128AndI128Equality()
    {
        AssertEqualityContract(new U128(1, 2), new U128(1, 2), new U128(1, 3));
        AssertEqualityContract(new U128(1, 2), new U128(1, 2), new U128(4, 2));
        AssertEqualityContract(new I128(1, 2), new I128(1, 2), new I128(1, 3));
        AssertEqualityContract(new I128(1, 2), new I128(1, 2), new I128(4, 2));
    }

    [Fact]
    public static void U256AndI256Equality()
    {
        var u = new U256(new U128(1, 2), new U128(3, 4));
        AssertEqualityContract(
            u,
            new U256(new U128(1, 2), new U128(3, 4)),
            new U256(new U128(9, 2), new U128(3, 4))
        );
        AssertEqualityContract(
            u,
            new U256(new U128(1, 2), new U128(3, 4)),
            new U256(new U128(1, 2), new U128(9, 4))
        );

        var i = new I256(new U128(1, 2), new U128(3, 4));
        AssertEqualityContract(
            i,
            new I256(new U128(1, 2), new U128(3, 4)),
            new I256(new U128(9, 2), new U128(3, 4))
        );
        AssertEqualityContract(
            i,
            new I256(new U128(1, 2), new U128(3, 4)),
            new I256(new U128(1, 2), new U128(9, 4))
        );
    }

    // These types delegate to the U128/U256 they wrap, so one differing value each is enough.
    [Fact]
    public static void WrapperTypeEquality()
    {
        static byte[] Bytes(int length, byte first)
        {
            var bytes = new byte[length];
            bytes[0] = first;
            return bytes;
        }

        AssertEqualityContract(
            Identity.From(Bytes(32, 1)),
            Identity.From(Bytes(32, 1)),
            Identity.From(Bytes(32, 2))
        );
        // `ConnectionId.From` returns null for all-zero bytes, so none of these are zero.
        AssertEqualityContract(
            ConnectionId.From(Bytes(16, 1))!.Value,
            ConnectionId.From(Bytes(16, 1))!.Value,
            ConnectionId.From(Bytes(16, 2))!.Value
        );
        AssertEqualityContract(Uuid.NIL, new Uuid(new U128()), Uuid.MAX);
    }

    [Fact]
    public static void TimestampAndTimeDurationEquality()
    {
        AssertEqualityContract(new Timestamp(42), new Timestamp(42), new Timestamp(43));
        AssertEqualityContract(new TimeDuration(42), new TimeDuration(42), new TimeDuration(43));
    }
}
