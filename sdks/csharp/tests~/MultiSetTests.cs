using CsCheck;
using SpacetimeDB;
using Xunit;

public class MultiSetTests
{
    [Fact]
    public void ChunkedDeltasMatchCounts()
    {
        // Apply random adds and removes to a MultiSet in randomly sized chunks, one MultiSetDelta per chunk,
        // and check it against a plain count of each value, along with what WillRemove and Apply report.
        Gen.Select(Gen.Select(Gen.Byte[1, 10], Gen.Bool).List[0, 64], Gen.Int[0, 64].List[0, 5]).Sample((ops, cuts) =>
        {
            cuts.Add(0);
            cuts.Add(ops.Count);
            cuts = cuts.Select(cut => int.Min(cut, ops.Count)).Distinct().ToList();
            cuts.Sort();

            var counts = new Dictionary<byte, uint>();
            var set = new MultiSet<byte>(EqualityComparer<byte>.Default);

            foreach (var (start, end) in cuts.Zip(cuts.Skip(1)))
            {
                var countsBefore = new Dictionary<byte, uint>(counts);
                var delta = new MultiSetDelta<byte>(EqualityComparer<byte>.Default);
                foreach (var (value, remove) in ops[start..end])
                {
                    // Removing a value that isn't there is an error, so only remove what we have.
                    if (remove && counts.GetValueOrDefault(value) > 0)
                    {
                        counts[value]--;
                        delta.Remove(value);
                    }
                    else
                    {
                        counts[value] = counts.GetValueOrDefault(value) + 1;
                        delta.Add(value);
                    }
                }

                var expectedRemoved = countsBefore.Where(kv => kv.Value > 0 && counts[kv.Key] == 0).Select(kv => kv.Key).OrderBy(v => v).ToList();
                var expectedInserted = counts.Where(kv => kv.Value > 0 && countsBefore.GetValueOrDefault(kv.Key) == 0).Select(kv => kv.Key).OrderBy(v => v).ToList();

                var willRemove = new RefList<byte>();
                set.WillRemove(delta, willRemove);
                Assert.Equal(expectedRemoved, willRemove.OrderBy(v => v));

                var wasInserted = new RefList<byte>();
                var wasRemoved = new RefList<byte>();
                set.Apply(delta, wasInserted, wasRemoved);

                Assert.Equal(expectedInserted, wasInserted.OrderBy(v => v));
                Assert.Equal(expectedRemoved, wasRemoved.OrderBy(v => v));
                foreach (var (value, count) in counts)
                {
                    Assert.Equal(count, set.Multiplicity(value));
                }
                Assert.Equal(counts.Count(kv => kv.Value > 0), (int)set.CountDistinct);
                Assert.Equal(counts.Where(kv => kv.Value > 0).Select(kv => kv.Key).OrderBy(v => v), set.Values.OrderBy(v => v));
            }
        }, iter: 10_000);
    }
}
