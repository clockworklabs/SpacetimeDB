using SpacetimeDB;
using Unity.Collections.LowLevel.Unsafe;

#pragma warning disable CA1050 // Declare types in namespaces - this is a test fixture, no need for a namespace.

// Burst-compatible client types, as `spacetime generate --burst` declares them.
// The stand-ins below play Unity's native collections and the Unity build of the client SDK,
// with just the members the generated code uses.

[SpacetimeDB.Type]
public partial struct NativeItem : INativeRow
{
    public int Id;
    public UnsafeText Label;
}

[SpacetimeDB.Type]
public partial struct NativeRowStruct : INativeRow
{
    public int Id;
    public UnsafeText Name;
    public UnsafeText? Nickname;
    public int? Score;
    public UnsafeList<int> Items;
    public UnsafeList<UnsafeText> Tags;
    public UnsafeList<NativeItem> Children;
    public NativeItem Best;
}

namespace Unity.Collections.LowLevel.Unsafe
{
    public struct UnsafeText
    {
        private static byte element;

        public int Length => 0;

        public ref byte ElementAt(int index) => ref element;

        public void Dispose() { }
    }

    public struct UnsafeList<T>
        where T : unmanaged
    {
        private static T element;

        public int Length => 0;

        public T this[int index] => element;

        public ref T ElementAt(int index) => ref element;

        public void Dispose() { }
    }
}

namespace SpacetimeDB
{
    public interface INativeRow
    {
        void Dispose();
    }

    public static class NativeRow
    {
        public static void Dispose<T>(ref T row)
            where T : struct, INativeRow => row.Dispose();
    }
}

namespace SpacetimeDB.BSATN
{
    public readonly struct UnsafeTextRW : IReadWrite<UnsafeText>
    {
        public static bool ContentEquals(UnsafeText a, UnsafeText b) => true;

        public static int ContentHash(UnsafeText text) => 0;

        public UnsafeText Read(System.IO.BinaryReader reader) => default;

        public void Write(System.IO.BinaryWriter writer, UnsafeText value) { }

        public AlgebraicType GetAlgebraicType(ITypeRegistrar registrar) =>
            new AlgebraicType.String(default);
    }

    public readonly struct UnsafeListRW<T, TRW> : IReadWrite<UnsafeList<T>>
        where T : unmanaged
        where TRW : IReadWrite<T>, new()
    {
        public UnsafeList<T> Read(System.IO.BinaryReader reader) => default;

        public void Write(System.IO.BinaryWriter writer, UnsafeList<T> value) { }

        public AlgebraicType GetAlgebraicType(ITypeRegistrar registrar) =>
            new AlgebraicType.Array(new TRW().GetAlgebraicType(registrar));
    }
}
