using System;
using System.Text;
using System.Collections.Generic;
using System.Diagnostics;
using System.Data;

namespace SpacetimeDB
{
    /// <summary>
    /// A dictionary that may have multiple copies of a key-value pair.
    /// Note that a particular key only maps to one value -- it is a logical error
    /// to insert the same key with different values.
    /// 
    /// You MUST use the <c>MultiDictionary(IEqualityComparer<TKey> keyComparer, IEqualityComparer<TValue> valueComparer)</c>
    /// constructor to construct this -- it is a struct for performance reasons, but the default constructor creates an invalid state.
    /// </summary>
    /// <typeparam name="TKey"></typeparam>
    /// <typeparam name="TValue"></typeparam>
    internal struct MultiDictionary<TKey, TValue> : IEquatable<MultiDictionary<TKey, TValue>>
    {
        // The actual data.
        readonly Dictionary<TKey, (TValue Value, uint Multiplicity)> RawDict;
        readonly IEqualityComparer<TValue> ValueComparer;

        /// <summary>
        /// Construct a MultiDictionary.
        /// 
        /// This is the only valid constructor for a Multidictionary - using the parameterless constructor
        /// will result in null pointer errors. But we can't enforce this because of Unity.
        /// </summary>
        /// <param name="keyComparer"></param>
        public MultiDictionary(IEqualityComparer<TKey> keyComparer, IEqualityComparer<TValue> valueComparer)
        {
            RawDict = new(keyComparer);
            ValueComparer = valueComparer;
        }

        public static MultiDictionary<TKey, TValue> FromEnumerable(IEnumerable<KeyValuePair<TKey, TValue>> enumerable, IEqualityComparer<TKey> keyComparer, IEqualityComparer<TValue> valueComparer)
        {
            var result = new MultiDictionary<TKey, TValue>(keyComparer, valueComparer);
            foreach (var item in enumerable)
            {
                result.Add(item.Key, item.Value);
            }
            return result;
        }

        /// <summary>
        /// Return the count WITHOUT multiplicities.
        /// This is mathematically unnatural, but cheap.
        /// </summary>
        public readonly uint CountDistinct => (uint)RawDict.Count;

        /// <summary>
        /// Return the count WITH multiplicities.
        /// </summary>
        public readonly uint Count
        {
            get
            {
                uint count = 0;
                foreach (var item in RawDict)
                {
                    count += item.Value.Multiplicity;
                }
                return count;
            }
        }

        /// <summary>
        /// Add a key-value-pair to the multidictionary.
        /// If the key is already present, its associated value must satisfy
        /// keyComparer.Equals(value, item.Value).
        /// </summary>
        /// <param name="item"></param>
        /// <returns>Whether the key is entirely new to the dictionary. If it was already present, we assert that the old value is equal to the new value.</returns>
        public bool Add(TKey key, TValue value)
        {
            if (value == null)
            {
                throw new NullReferenceException("Null values are forbidden in multidictionary");
            }
            Debug.Assert(RawDict != null);
            Debug.Assert(key != null);
            if (RawDict.TryGetValue(key, out var result))
            {
                Debug.Assert(ValueComparer.Equals(value, result.Value));
                RawDict[key] = (value, result.Multiplicity + 1);
                return false;
            }
            else
            {
                RawDict[key] = (value, 1);
                return true;
            }
        }

        /// <summary>
        /// Completely clear the multidictionary.
        /// </summary>
        public void Clear()
        {
            RawDict.Clear();
        }

        /// <summary>
        /// Whether the multidictionary contains any copies of an item.
        /// </summary>
        /// <param name="item"></param>
        /// <returns></returns>
        public bool Contains(KeyValuePair<TKey, TValue> item)
        {
            if (RawDict.TryGetValue(item.Key, out var result))
            {
                return ValueComparer.Equals(item.Value, result.Value);
            }
            return false;
        }

        /// <summary>
        /// The number of times a key occurs in the multidictionary.
        /// All of these occurrences must map to the same value.
        /// </summary>
        /// <param name="key"></param>
        /// <returns></returns>
        public uint Multiplicity(TKey key) =>
            RawDict.TryGetValue(key, out var result) ? result.Multiplicity : 0;

        /// <summary>
        /// The value associated with a key.
        /// 
        /// Throws if the key is not present.
        /// </summary>
        /// <param name="key"></param>
        /// <returns></returns>
        public TValue this[TKey key] => RawDict[key].Value;

        /// <summary>
        /// Remove a key from the dictionary.
        /// </summary>
        /// <param name="key"></param>
        /// <returns>Whether the last copy of the key was removed.</returns>
        public bool Remove(TKey key, out TValue row)
        {
            if (RawDict.TryGetValue(key, out var result))
            {
                row = result.Value;
                if (result.Multiplicity == 1)
                {
                    RawDict.Remove(key);
                    return true;
                }
                else
                {
                    RawDict[key] = (result.Value, result.Multiplicity - 1);
                    return false;
                }
            }
            row = default!; // uhh, this might be null. Good thing it's an internal method?
            return false;
        }

        public bool Equals(MultiDictionary<TKey, TValue> other)
        {
            foreach (var item in RawDict)
            {
                var (key, (value, multiplicity)) = item;
                if (other.RawDict.TryGetValue(key, out var otherVM))
                {
                    var (otherValue, otherMultiplicity) = otherVM;
                    if (!(ValueComparer.Equals(value, otherValue) && multiplicity == otherMultiplicity))
                    {
                        return false;
                    }
                }
            }

            return true;
        }

        public readonly IEnumerable<TValue> Values
        {
            get
            {
                foreach (var item in RawDict)
                {
                    yield return item.Value.Value;
                }
            }
        }

        public readonly IEnumerable<KeyValuePair<TKey, TValue>> Entries
        {
            get
            {
                foreach (var item in RawDict)
                {
                    yield return new KeyValuePair<TKey, TValue>(item.Key, item.Value.Value);
                }
            }
        }

        /// <summary>
        /// Reads the values of a delta and receives what <see cref="Apply{TDeltaValue, TTarget}"/> changed.
        /// </summary>
        public interface IApplyTarget<TDeltaValue>
        {
            /// <summary>The value that a value of the delta stands for, by reference so that a struct isn't copied.</summary>
            ref readonly TValue Resolve(in TDeltaValue value);
            void Inserted(in TKey key, in TValue value);
            void Updated(in TKey key, in TValue oldValue, in TValue newValue);
            void Removed(in TKey key, in TValue value);
        }

        /// <summary>
        /// For a delta that holds the values themselves: collects the changes into lists.
        /// </summary>
        private readonly struct ListTarget : IApplyTarget<TValue>
        {
            private readonly List<KeyValuePair<TKey, TValue>> wasInserted;
            private readonly List<(TKey Key, TValue OldValue, TValue NewValue)> wasUpdated;
            private readonly List<KeyValuePair<TKey, TValue>> wasRemoved;

            public ListTarget(List<KeyValuePair<TKey, TValue>> wasInserted, List<(TKey Key, TValue OldValue, TValue NewValue)> wasUpdated, List<KeyValuePair<TKey, TValue>> wasRemoved)
            {
                this.wasInserted = wasInserted;
                this.wasUpdated = wasUpdated;
                this.wasRemoved = wasRemoved;
            }

            public ref readonly TValue Resolve(in TValue value) => ref value;
            public void Inserted(in TKey key, in TValue value) => wasInserted.Add(new(key, value));
            public void Updated(in TKey key, in TValue oldValue, in TValue newValue) => wasUpdated.Add((key, oldValue, newValue));
            public void Removed(in TKey key, in TValue value) => wasRemoved.Add(new(key, value));
        }

        /// <summary>
        /// The rows that will be removed when `delta` is applied.
        /// </summary>
        public readonly IEnumerable<KeyValuePair<TKey, TValue>> WillRemove(MultiDictionaryDelta<TKey, TValue> delta)
        {
            var willRemove = new List<KeyValuePair<TKey, TValue>>();
            WillRemove(delta, new ListTarget(null!, null!, willRemove));
            return willRemove;
        }

        /// <summary>
        /// Report the rows that will be removed when `delta` is applied to <c>target.Removed</c>.
        /// </summary>
        public readonly void WillRemove<TDeltaValue, TTarget>(MultiDictionaryDelta<TKey, TDeltaValue> delta, TTarget target)
            where TTarget : struct, IApplyTarget<TDeltaValue>
        {
            foreach (var their in delta.Entries)
            {
                if (their.Value.IsValueChange)
                {
                    // Value changes are translated to Updates, not removals.
                    continue;
                }
                var theirNonValueChange = their.Value.NonValueChange;
                if (theirNonValueChange.Delta >= 0)
                {
                    // Adds can't result in removals.
                    continue;
                }
                if (RawDict.TryGetValue(their.Key, out var mine))
                {
                    var resultMultiplicity = (int)mine.Multiplicity + theirNonValueChange.Delta;
                    if (resultMultiplicity <= 0) // if < 0, we have a problem, but that's caught in Apply.
                    {
                        target.Removed(their.Key, in target.Resolve(in theirNonValueChange.Value));
                    }
                }
                else
                {
                    Log.Warn($"Want to remove row with key {their.Key}, but it doesn't exist!");
                }
            }
        }

        /// <summary>
        /// Apply a collection of changes to a multidictionary.
        /// </summary>
        /// <param name="delta">The changes to apply.</param>
        /// <param name="wasInserted">Will be populated with inserted KVPs.</param>
        /// <param name="wasUpdated">Will be populated with updated KVPs.</param>
        /// <param name="wasRemoved">Will be populated with removed KVPs.</param>
        public readonly void Apply(MultiDictionaryDelta<TKey, TValue> delta, List<KeyValuePair<TKey, TValue>> wasInserted, List<(TKey Key, TValue OldValue, TValue NewValue)> wasUpdated, List<KeyValuePair<TKey, TValue>> wasRemoved) =>
            Apply(delta, new ListTarget(wasInserted, wasUpdated, wasRemoved));

        /// <summary>
        /// Apply a collection of changes to a multidictionary, and report what changed to <paramref name="target"/>.
        /// </summary>
        public readonly void Apply<TDeltaValue, TTarget>(MultiDictionaryDelta<TKey, TDeltaValue> delta, TTarget target)
            where TTarget : struct, IApplyTarget<TDeltaValue>
        {
            // Each case does as few lookups in RawDict as it can: TryAdd for a new key, Remove for a deleted one.
            foreach (var (key, their) in delta.Entries)
            {
                if (their.IsValueChange)
                {
                    // Their update expects to change the value associated with this key.
                    if (!RawDict.TryGetValue(key, out var my))
                    {
                        PseudoThrow($"Internal error: Can't perform a value change on a nonexistent key {key} (change: {their}).");
                        continue;
                    }

                    var (before, after) = their.ValueChange;
                    Debug.Assert(ValueComparer.Equals(my.Value, target.Resolve(in before.Value)));
                    var reducedMultiplicity = (int)my.Multiplicity + before.Delta;
                    if (reducedMultiplicity != 0)
                    {
                        PseudoThrow($"Attempted to apply {their} to {my}, but this resulted in a multiplicity of {reducedMultiplicity}, failing to correctly remove the row before applying the update");
                    }
                    ref readonly var newValue = ref target.Resolve(in after.Value);
                    RawDict[key] = (newValue, (uint)after.Delta);

                    target.Updated(in key, in my.Value, in newValue);
                    continue;
                }

                // Their update does not expect to change the value associated with this key.
                // However, it may add the key-value pair, or remove it entirely.
                var theirDelta = their.NonValueChange;
                if (theirDelta.Delta > 0)
                {
                    ref readonly var value = ref target.Resolve(in theirDelta.Value);
                    if (RawDict.TryAdd(key, (value, (uint)theirDelta.Delta)))
                    {
                        target.Inserted(in key, in value);
                    }
                    else
                    {
                        // Already present: update the count, NOT dispatching an update event.

                        // It sort of matters if we use my.Value or their.Value here:
                        // They may satisfy `Equals` but not actually have equal pointers.
                        // We'd prefer to keep pointers stable if they don't need to change.
                        // So even though my.Value and theirValue are "equal", prefer using my.Value.
                        var my = RawDict[key];
                        Debug.Assert(ValueComparer.Equals(my.Value, value));
                        RawDict[key] = (my.Value, my.Multiplicity + (uint)theirDelta.Delta);
                    }
                }
                else if (theirDelta.Delta < 0)
                {
                    if (!RawDict.Remove(key, out var my))
                    {
                        PseudoThrow($"Internal error: Can't remove nonexistent key {theirDelta.Value}");
                        continue;
                    }

                    ref readonly var value = ref target.Resolve(in theirDelta.Value);
                    Debug.Assert(ValueComparer.Equals(my.Value, value));
                    var newMultiplicity = (int)my.Multiplicity + theirDelta.Delta;
                    if (newMultiplicity > 0)
                    {
                        // Some copies remain: put the entry back, keeping my.Value (see above).
                        RawDict.Add(key, (my.Value, (uint)newMultiplicity));
                    }
                    else
                    {
                        // This is a removal.
                        if (newMultiplicity < 0)
                        {
                            PseudoThrow($"Internal error: Removing row with key {key} {-theirDelta.Delta} times, but it is only present {my.Multiplicity} times.");
                        }
                        target.Removed(in key, in value);
                    }
                }
                // A delta of 0 changes nothing.
            }
        }

        /// <summary>
        /// Raise a debug assertion failure in debug mode, otherwise just warn and keep going.
        /// </summary>
        /// <param name="message"></param>
        private static void PseudoThrow(string message)
        {
            Log.Warn(message);
            Debug.Assert(false, message);
        }

        public override string ToString()
        {
            StringBuilder result = new();
            result.Append("SpacetimeDB.MultiDictionary { ");
            foreach (var item in RawDict)
            {
                result.Append($"({item.Key}: {item.Value.Value}) x {item.Value.Multiplicity}, ");
            }
            result.Append("}");
            return result.ToString();
        }

    }

    /// <summary>
    /// A bulk change to a multidictionary. Allows both adding and removing rows.
    /// 
    /// You MUST use the <c>MultiDictionaryDelta(IEqualityComparer<TKey> keyComparer, IEqualityComparer<TValue> valueComparer)</c>
    /// to construct this -- it is a struct for performance reasons, but the default constructor creates an invalid collection!
    /// 
    /// Can be applied to a multidictionary, and also inspected before application to see
    /// what rows will be deleted. (This is used for OnBeforeDelete.)
    /// 
    /// The order of operations applied to a MultiDictionaryDelta does not matter.
    /// No matter the order of Add and Remove calls on a delta, when the Delta is applied,
    /// the result will be the same, as long as the Add and Remove *counts* for each KeyValuePair are
    /// the same.
    /// (This means that this is a "conflict-free replicated data type", unlike MultiDictionary.)
    /// (MultiDictionary would also be "conflict-free" if it didn't support Remove.)
    ///
    /// The delta may include value updates.
    /// When applied, the delta must maintain the invariant of MultiDictionary that each key maps to exactly one value.
    /// For example, if the target dictionary has the state:
    /// <c>(k1: v1) (k1: v1)</c>
    /// Then a delta must remove both of these key-value pairs if it wishes to assign a new value to <c>k1</c>.
    ///
    /// Each key can be associated with at most two values in a MultiDictionaryDelta.
    /// For example, <c>-(k1: v1) +(k1: v2) -(k1: v2) +(k1: v3)</c> is NOT a valid MultiDictionaryDelta.
    /// 
    /// When removing a row for an update, it is legal for the passed value to be equal to EITHER the old value or the new value. 
    /// (This is because I'm not sure what SpacetimeDB core does.)
    /// </summary>
    /// <typeparam name="TKey"></typeparam>
    /// <typeparam name="TValue"></typeparam>
    internal struct MultiDictionaryDelta<TKey, TValue> : IEquatable<MultiDictionaryDelta<TKey, TValue>>
    {
        /// <summary>
        /// A change to an individual value associated to a key.
        /// </summary>
        public struct ValueDelta
        {
            /// <summary>
            /// The value stored.
            /// </summary>
            public TValue Value;

            /// <summary>
            /// The change in multiplicity of the value.
            /// </summary>
            public int Delta;

            public ValueDelta(TValue Value, int Delta)
            {
                this.Value = Value;
                this.Delta = Delta;
            }

            public override string ToString()
            {
                return $"{Value} x ({Delta})";
            }

            public bool Equals(ValueDelta other, IEqualityComparer<TValue> equalityComparer) =>
                equalityComparer.Equals(Value, other.Value) && Delta == other.Delta;
        }

        /// <summary>
        /// A change to a key-value pair.
        /// 
        /// - If the value associated to the key does not change, then <c>.IsValueChange == false</c>;
        ///     the key-value pair can only have multiplicity changes.
        ///     Use <c>.NonValueChange</c> to get at this multiplicity information.
        /// 
        /// - If the value associated to the key does change, then <c>.IsValueChange == true</c>;
        ///     use <c>.ValueChange</c> to get the values before and after the change, together with multiplicity information.
        /// </summary>
        public struct KeyDelta
        {
            // The (one | two) ValueDeltas associated with this key.
            //
            // You can think of this struct as a HashSet with signed multiplicities that stores at most two values.
            // 
            // While we are accumulating changes to this key, we don't know which of the values we've
            // seen so far is the old value, and which is the new value.
            // (We can't look incoming values up in the existing dictionary for thread-safety reasons.)
            //
            // Once all changes are accumulated, we expect either:
            // - There is only one value (NonValueChange)
            // - There are two values:
            //      - One with (-), one with (+) delta (ValueChange)
            //      - One with 0, one with non-0 delta (This is odd, but we treat it as NonValueChange.)
            //      - Both with the same delta sign. This represents an unrecoverable error, so we throw an exception.
            //
            // Invariant: If D2 is present, its (signed) Delta should be >= the Delta for D1.
            // This is enforced by the Normalize method, which should be called after
            // any other method that modifies this struct. This ensures that D1 holds the old value,
            // and D2 holds the new value. But this guarantee is only present after all changes have been accumulated.
            ValueDelta D1;
            ValueDelta? D2;

            private void Normalize()
            {
                if (D2 != null && D2.Value.Delta < D1.Delta)
                {
                    var tmp = D2.Value;
                    D2 = D1;
                    D1 = tmp;
                }
            }

            /// <summary>
            /// Construct a KeyDelta from a single ValueDelta.
            /// </summary>
            /// <param name="delta"></param>
            public KeyDelta(ValueDelta delta)
            {
                D1 = delta;
                D2 = null;
            }

            /// <summary>
            /// If this KeyDelta is a value change -- that is, it removes one value some number of times and adds another some number of times.
            /// (If it isn't a value change, it just will consist of adds or removes for a single value).
            /// </summary>
            public bool IsValueChange
            {
                get => D2 != null && D1.Delta < 0 && D2.Value.Delta > 0;
            }

            /// <summary>
            /// The deltas in the case of this KeyDelta being a value change.
            /// Guarantees <c>Before.Delta < 0 && After.Delta > 0</c>.
            /// </summary>
            public (ValueDelta Before, ValueDelta After) ValueChange
            {
                get
                {
                    if (!IsValueChange)
                    {
                        throw new InvalidOperationException($"KeyDelta {this} is not a ValueChange");
                    }
                    return (D1, D2!.Value);
                }
            }

            /// <summary>
            /// If !IsUpdate, this gives you the single relevant ValueDelta for this key.
            /// </summary>
            public ValueDelta NonValueChange
            {
                get
                {
                    if (IsValueChange)
                    {
                        throw new Exception($"KeyDelta {this} is a ValueChange");
                    }

                    if (D2 == null)
                    {
                        return D1;
                    }
                    else
                    {
                        // Now we're in a weird place.
                        // We're not an update, but D2 is initialized.
                        // This means that at least one of D1 or D2 has Delta == 0.
                        // If exactly one of them has Delta == 0, we're okay:
                        if (D1.Delta == 0 && D2.Value.Delta != 0)
                        {
                            return D2.Value;
                        }
                        else if (D1.Delta != 0 && D2.Value.Delta == 0)
                        {
                            return D1;
                        }
                        else
                        {
                            // In this case, something strange is going on: both values have the same sign.
                            // There's nothing sensible to do here, and this represents a server-side error, so just throw.
                            throw new InvalidOperationException($"Called NonValueChange on a ValueDelta in an ambiguous state: {this}");
                        }
                    }
                }
            }

            /// <summary>
            /// Add a copy of this Value to this KeyDelta.
            /// </summary>
            /// <param name="value"></param>
            /// <param name="equalityComparer"></param>
            public void Add(TValue value, IEqualityComparer<TValue> equalityComparer)
            {
                if (equalityComparer.Equals(value, D1.Value))
                {
                    D1.Delta += 1;
                }
                else if (D2 == null)
                {
                    D2 = new(value, +1);
                }
                else
                {
                    var d2 = D2.Value;
                    Debug.Assert(equalityComparer.Equals(value, d2.Value));
                    // In release mode, the above assert won't fire.
                    // This means that if we get more than two values, the first two distinct values seen
                    // will be the ones stored in the KeyDelta.
                    d2.Delta += 1;
                    D2 = d2;
                }
                Normalize();
            }

            /// <summary>
            /// Remove a copy of this Value from this KeyDelta.
            /// </summary>
            /// <param name="value"></param>
            /// <param name="equalityComparer"></param>
            public void Remove(TValue value, IEqualityComparer<TValue> equalityComparer)
            {
                if (equalityComparer.Equals(value, D1.Value))
                {
                    D1.Delta -= 1;
                }
                else if (D2 == null)
                {
                    D2 = new(value, -1);
                }
                else
                {
                    var newD2 = D2.Value;
                    Debug.Assert(equalityComparer.Equals(value, newD2.Value));
                    // In release mode, the above assert won't fire.
                    // This means that if we get more than two values, the first two distinct values seen
                    // will be the ones stored in the KeyDelta.
                    newD2.Delta -= 1;
                    D2 = newD2;
                }
                Normalize();
            }

            /// <summary>
            /// Check if two KeyDeltas are equal.
            /// 
            /// If either is in an invalid state, this throws.
            /// That means you should avoid comparing KeyDeltas
            /// (and therefore MultiDictionaryDeltas) unless you are sure they are valid, i.e. until they have
            /// absorbed all the necessary Adds and Removes.
            /// </summary>
            /// <param name="other"></param>
            /// <param name="equalityComparer"></param>
            /// <returns></returns>
            public bool Equals(KeyDelta other, IEqualityComparer<TValue> equalityComparer)
            {
                if (IsValueChange != other.IsValueChange) return false;
                if (IsValueChange)
                {
                    var asUpdate = ValueChange;
                    var otherAsUpdate = other.ValueChange;
                    return asUpdate.Before.Equals(otherAsUpdate.Before, equalityComparer) &&
                        asUpdate.After.Equals(otherAsUpdate.After, equalityComparer);
                }
                else
                {
                    return NonValueChange.Equals(other.NonValueChange, equalityComparer);
                }
            }

            public override string ToString()
            {
                if (D2 == null)
                {
                    return D1.ToString();
                }
                else
                {
                    return $"({D1}, {D2})";
                }
            }
        }

        /// <summary>
        /// For each key, track its value (or its old and new values).
        /// Also track the deltas associated to the values for this key.
        /// </summary>
        readonly Dictionary<TKey, KeyDelta> RawDict;

        readonly IEqualityComparer<TValue> ValueComparer;

        /// <summary>
        /// Construct a MultiDictionaryDelta.
        /// 
        /// This is the ONLY valid constructor for a MultiDictionaryDelta - using the parameterless constructor
        /// will result in null pointer errors. But we can't enforce this because of Unity.
        /// </summary>
        /// <param name="keyComparer"></param>

        public MultiDictionaryDelta(IEqualityComparer<TKey> keyComparer, IEqualityComparer<TValue> valueComparer)
        {
            RawDict = new(keyComparer);
            ValueComparer = valueComparer;
        }

        /// <summary>
        /// Add a key-value-pair to the multidictionary.
        /// If the key is already present, its associated value must satisfy
        /// keyComparer.Equals(value, item.Value).
        /// </summary>
        /// <param name="item"></param>
        public void Add(TKey key, TValue value)
        {
            if (value == null)
            {
                throw new NullReferenceException("Null values are forbidden in multidictionary");
            }
            Debug.Assert(RawDict != null);
            Debug.Assert(key != null);
            KeyDelta result;
            if (RawDict.TryGetValue(key, out result))
            {
                result.Add(value, ValueComparer);
            }
            else
            {
                result = new(new(value, +1));
            }
            RawDict[key] = result;
        }

        /// <summary>
        /// Completely clear the multidictionary.
        /// </summary>
        public void Clear()
        {
            RawDict.Clear();
        }

        /// <summary>
        /// The number of keys with changes.
        /// </summary>
        public readonly int Count => RawDict.Count;

        /// <summary>
        /// Make room for <paramref name="capacity"/> keys without resizing.
        /// </summary>
        public readonly void EnsureCapacity(int capacity) => RawDict.EnsureCapacity(capacity);

        /// <summary>
        /// Remove a key from the dictionary.
        /// </summary>
        /// <param name="key"></param>
        public void Remove(TKey key, TValue value)
        {
            KeyDelta result;
            if (RawDict.TryGetValue(key, out result))
            {
                result.Remove(value, ValueComparer);
            }
            else
            {
                result = new(new(value, -1));
            }
            RawDict[key] = result;
        }

        public override string ToString()
        {
            StringBuilder result = new();
            result.Append("SpacetimeDB.MultiDictionaryDelta { ");
            foreach (var item in RawDict)
            {
                result.Append($"({item.Key}: {item.Value}, ");
            }
            result.Append("}");
            return result.ToString();
        }

        public bool Equals(MultiDictionaryDelta<TKey, TValue> other)
        {
            foreach (var item in RawDict)
            {
                var (key, my) = item;
                if (other.RawDict.TryGetValue(key, out var their))
                {
                    if (!their.Equals(my, ValueComparer))
                    {
                        return false;
                    }
                }
                else
                {
                    return false;
                }
            }

            return true;
        }

        public readonly IEnumerable<KeyValuePair<TKey, KeyDelta>> Entries
        {
            get
            {
                return RawDict;
            }
        }
    }

    /// <summary>
    /// A set that may hold several copies of each value: the cache of a table without a primary key.
    /// A <see cref="MultiDictionary{TKey, TValue}"/> keyed by the row itself would store each row twice, as key and as value.
    ///
    /// You MUST use the <c>MultiSet(IEqualityComparer&lt;T&gt; comparer)</c> constructor:
    /// it is a struct for performance reasons, but the default constructor creates an invalid state.
    /// </summary>
    internal readonly struct MultiSet<T>
        where T : notnull
    {
        // Each value, with its number of copies (always > 0).
        readonly Dictionary<T, uint> RawDict;

        public MultiSet(IEqualityComparer<T> comparer)
        {
            RawDict = new(comparer);
        }

        /// <summary>
        /// Return the count WITHOUT multiplicities.
        /// </summary>
        public uint CountDistinct => (uint)RawDict.Count;

        /// <summary>
        /// The number of copies of a value.
        /// </summary>
        public uint Multiplicity(T value) => RawDict.TryGetValue(value, out var multiplicity) ? multiplicity : 0;

        public IEnumerable<T> Values => RawDict.Keys;

        /// <summary>
        /// Each value, with its number of copies.
        /// </summary>
        public IEnumerable<KeyValuePair<T, uint>> Entries => RawDict;

        /// <summary>
        /// Add the values that will be removed when `delta` is applied to <paramref name="willRemove"/>.
        /// </summary>
        public void WillRemove(MultiSetDelta<T> delta, RefList<T> willRemove)
        {
            foreach (var (value, change) in delta.Entries)
            {
                if (change >= 0)
                {
                    // Adds can't result in removals.
                    continue;
                }
                if (RawDict.TryGetValue(value, out var multiplicity))
                {
                    if (multiplicity + change <= 0) // if < 0, we have a problem, but that's caught in Apply.
                    {
                        willRemove.Add(value);
                    }
                }
                else
                {
                    Log.Warn($"Want to remove row {value}, but it doesn't exist!");
                }
            }
        }

        /// <summary>
        /// Apply a collection of changes to the multiset.
        /// </summary>
        /// <param name="delta">The changes to apply.</param>
        /// <param name="wasInserted">Will be populated with the values that weren't present before.</param>
        /// <param name="wasRemoved">Will be populated with the values that are no longer present.</param>
        public void Apply(MultiSetDelta<T> delta, RefList<T> wasInserted, RefList<T> wasRemoved)
        {
            // Each case does as few lookups in RawDict as it can: TryAdd for a new value, Remove for a deleted one.
            foreach (var (value, change) in delta.Entries)
            {
                if (change > 0)
                {
                    if (RawDict.TryAdd(value, (uint)change))
                    {
                        wasInserted.Add(value);
                    }
                    else
                    {
                        // Setting an existing key keeps the stored key, so a cached class row keeps its identity.
                        RawDict[value] += (uint)change;
                    }
                }
                else if (change < 0)
                {
                    if (!RawDict.Remove(value, out var multiplicity))
                    {
                        PseudoThrow($"Internal error: Can't remove nonexistent row {value}");
                        continue;
                    }
                    var newMultiplicity = multiplicity + change;
                    if (newMultiplicity > 0)
                    {
                        // Some copies remain: put the value back. (A cached class row is replaced by an equal one.)
                        RawDict.Add(value, (uint)newMultiplicity);
                    }
                    else
                    {
                        if (newMultiplicity < 0)
                        {
                            PseudoThrow($"Internal error: Removing row {value} {-change} times, but it is only present {multiplicity} times.");
                        }
                        wasRemoved.Add(value);
                    }
                }
            }
        }

        /// <summary>
        /// Raise a debug assertion failure in debug mode, otherwise just warn and keep going.
        /// </summary>
        private static void PseudoThrow(string message)
        {
            Log.Warn(message);
            Debug.Assert(false, message);
        }

        public override string ToString()
        {
            StringBuilder result = new();
            result.Append("SpacetimeDB.MultiSet { ");
            foreach (var (value, multiplicity) in RawDict)
            {
                result.Append($"{value} x {multiplicity}, ");
            }
            result.Append("}");
            return result.ToString();
        }
    }

    /// <summary>
    /// A bulk change to a <see cref="MultiSet{T}"/>: the net change in the number of copies of each value.
    /// As with <see cref="MultiDictionaryDelta{TKey, TValue}"/>, the order of Add and Remove calls doesn't matter.
    ///
    /// You MUST use the <c>MultiSetDelta(IEqualityComparer&lt;T&gt; comparer)</c> constructor:
    /// it is a struct for performance reasons, but the default constructor creates an invalid state.
    /// </summary>
    internal readonly struct MultiSetDelta<T>
        where T : notnull
    {
        readonly Dictionary<T, long> RawDict;

        public MultiSetDelta(IEqualityComparer<T> comparer)
        {
            RawDict = new(comparer);
        }

        public void Add(in T value) => Change(in value, +1);

        public void Remove(in T value) => Change(in value, -1);

        /// <summary>
        /// The number of values with changes.
        /// </summary>
        public int Count => RawDict.Count;

        /// <summary>
        /// Make room for <paramref name="capacity"/> values without resizing.
        /// </summary>
        public void EnsureCapacity(int capacity) => RawDict.EnsureCapacity(capacity);

        /// <summary>
        /// Remove every change. Keeps the capacity.
        /// </summary>
        public void Clear() => RawDict.Clear();

        private void Change(in T value, long by)
        {
            RawDict.TryGetValue(value, out var change);
            RawDict[value] = change + by;
        }

        /// <summary>
        /// Each value, with the net change in its number of copies.
        /// </summary>
        public IEnumerable<KeyValuePair<T, long>> Entries => RawDict;

        public override string ToString()
        {
            StringBuilder result = new();
            result.Append("SpacetimeDB.MultiSetDelta { ");
            foreach (var (value, change) in RawDict)
            {
                result.Append($"{value} x ({change}), ");
            }
            result.Append("}");
            return result.ToString();
        }
    }
}
