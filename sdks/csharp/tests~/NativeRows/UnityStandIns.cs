// Stand-ins for the parts of Unity's com.unity.collections that the SDK's native rows use
// (src/NativeRows.cs and the code generated for INativeRow types), so that they can be tested on .NET.
// They follow the signatures of Collections 2.1, and allocate real native memory.
// Allocations counts the memory blocks that are still allocated, to find leaks and double frees.
using System;
using System.Runtime.InteropServices;
using System.Threading;

namespace Unity.Collections
{
    public enum Allocator
    {
        Invalid = 0,
        None = 1,
        Temp = 2,
        TempJob = 3,
        Persistent = 4,
    }

    public static class AllocatorManager
    {
        public struct AllocatorHandle
        {
            public Allocator Value;

            public static implicit operator AllocatorHandle(Allocator allocator) => new() { Value = allocator };
        }
    }

    public enum NativeArrayOptions
    {
        UninitializedMemory = 0,
        ClearMemory = 1,
    }
}

namespace Unity.Collections.LowLevel.Unsafe
{
    public static unsafe class UnsafeUtility
    {
        public static int MemCmp(void* ptr1, void* ptr2, long size) =>
            new ReadOnlySpan<byte>(ptr1, (int)size).SequenceCompareTo(new ReadOnlySpan<byte>(ptr2, (int)size));
    }

    /// <summary>Live native memory blocks, across the stand-ins.</summary>
    public static class Allocations
    {
        private static int count;

        public static int Count => Volatile.Read(ref count);

        internal static unsafe void* Allocate(int bytes)
        {
            Interlocked.Increment(ref count);
            return NativeMemory.AllocZeroed((nuint)Math.Max(bytes, 1));
        }

        internal static unsafe void Free(void* ptr)
        {
            if (Interlocked.Decrement(ref count) < 0)
            {
                throw new InvalidOperationException("Freed more blocks than were allocated");
            }
            NativeMemory.Free(ptr);
        }
    }

    public unsafe struct UnsafeList<T>
        where T : unmanaged
    {
        public T* Ptr;
        public int m_length;
        public int m_capacity;

        public UnsafeList(int initialCapacity, AllocatorManager.AllocatorHandle allocator, NativeArrayOptions options = NativeArrayOptions.UninitializedMemory)
        {
            m_capacity = Math.Max(initialCapacity, 1);
            Ptr = (T*)Allocations.Allocate(m_capacity * sizeof(T));
            m_length = 0;
        }

        public readonly bool IsCreated => Ptr != null;

        public int Length
        {
            readonly get => m_length;
            set
            {
                if (value > m_capacity)
                {
                    var bigger = (T*)Allocations.Allocate(value * sizeof(T));
                    new Span<T>(Ptr, m_length).CopyTo(new Span<T>(bigger, value));
                    Allocations.Free(Ptr);
                    Ptr = bigger;
                    m_capacity = value;
                }
                m_length = value;
            }
        }

        public T this[int index]
        {
            readonly get => Ptr[CheckIndex(index)];
            set => Ptr[CheckIndex(index)] = value;
        }

        public ref T ElementAt(int index) => ref Ptr[CheckIndex(index)];

        public void Add(in T value)
        {
            var index = m_length;
            Length = m_length + 1;
            Ptr[index] = value;
        }

        public void Dispose()
        {
            if (Ptr != null)
            {
                Allocations.Free(Ptr);
                Ptr = null;
                m_length = 0;
                m_capacity = 0;
            }
        }

        private readonly int CheckIndex(int index) =>
            (uint)index < (uint)m_length ? index : throw new IndexOutOfRangeException($"Index {index} is out of range of '{m_length}' Length.");
    }

    /// <summary>UTF-8 text, kept null-terminated as Unity's is.</summary>
    public unsafe struct UnsafeText
    {
        private UnsafeList<byte> bytes;

        public UnsafeText(int capacity, AllocatorManager.AllocatorHandle allocator)
        {
            bytes = new UnsafeList<byte>(capacity + 1, allocator);
            bytes.Length = 1;
        }

        public readonly bool IsCreated => bytes.IsCreated;

        public int Length
        {
            readonly get => bytes.Length - 1;
            set
            {
                bytes.Length = value + 1;
                bytes[value] = 0;
            }
        }

        public readonly byte* GetUnsafePtr() => bytes.Ptr;

        public ref byte ElementAt(int index) => ref bytes.ElementAt(index);

        public void Dispose() => bytes.Dispose();

        public override readonly string ToString() =>
            IsCreated ? System.Text.Encoding.UTF8.GetString(bytes.Ptr, Length) : "";
    }
}
