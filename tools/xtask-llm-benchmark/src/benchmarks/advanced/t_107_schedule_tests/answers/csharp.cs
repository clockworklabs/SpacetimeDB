using SpacetimeDB;
using SpacetimeDB.Testing;

public static class Tests
{
    public static void Check()
    {
        using var test = ModuleTestContext.Create(typeof(Module).Assembly);
        foreach (uint id in new uint[] { 1, 2 })
            test.Db.Reservation.Insert(new Module.Reservation {
                Id = id, Deadline = new Timestamp(100), Cancelled = id == 2
            });
        var timer = new Module.Timer { ScheduledId = 1, ScheduledAt = new ScheduleAt.Interval(new TimeDuration(1)) };
        foreach (var now in new[] { 99, 100, 101 })
        {
            test.Clock.Set(new Timestamp(now));
            test.WithReducerTx(TestAuth.Internal(), ctx => Module.Expire(ctx, timer));
            if (test.Db.Reservation.Id.Find(1)!.Value.Expired != (now >= 100)) throw new Exception("wrong expiry");
            if (test.Db.Reservation.Id.Find(2)!.Value.Expired) throw new Exception("cancelled");
        }
    }
}
