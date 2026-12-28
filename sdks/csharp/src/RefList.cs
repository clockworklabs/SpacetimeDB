using System;
using System.Collections;
using System.Collections.Generic;

#nullable enable
namespace SpacetimeDB
{
    /// <summary>
    /// A growable array that gives out references to its elements, so that struct rows can be read without copying them.
    /// <see cref="List{T}"/> can't: its indexer returns a copy, and <c>CollectionsMarshal.AsSpan</c> isn't in .NET Standard 2.1.
    /// </summary>
    internal sealed class RefList<T> : IEnumerable<T>
    {
        private T[] items = Array.Empty<T>();

        public int Count { get; private set; }

        public ref T this[int index]
        {
            get
            {
                if ((uint)index >= (uint)Count)
                {
                    throw new ArgumentOutOfRangeException(nameof(index));
                }
                return ref items[index];
            }
        }

        public void Add(in T item)
        {
            if (Count == items.Length)
            {
                EnsureCapacity(Count + 1);
            }
            items[Count++] = item;
        }

        /// <summary>
        /// Make room for <paramref name="capacity"/> elements without resizing.
        /// </summary>
        public void EnsureCapacity(int capacity)
        {
            if (capacity > items.Length)
            {
                Array.Resize(ref items, Math.Max(capacity, items.Length * 2));
            }
        }

        /// <summary>
        /// Remove every element. Keeps the capacity.
        /// </summary>
        public void Clear()
        {
            // Release what the elements refer to, such as a row's strings.
            Array.Clear(items, 0, Count);
            Count = 0;
        }

        public IEnumerator<T> GetEnumerator()
        {
            for (var i = 0; i < Count; i++)
            {
                yield return items[i];
            }
        }

        IEnumerator IEnumerable.GetEnumerator() => GetEnumerator();
    }
}
#nullable disable
