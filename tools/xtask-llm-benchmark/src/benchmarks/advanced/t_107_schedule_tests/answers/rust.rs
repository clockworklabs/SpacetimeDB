use super::*;
use spacetimedb::test_utils::{TestAuth, TestContext};

pub fn check() {
    let test = TestContext::new().unwrap();
    let deadline = Timestamp::from_micros_since_unix_epoch(100);
    for id in [1, 2] {
        test.db.reservation().insert(Reservation {
            id,
            deadline,
            cancelled: id == 2,
            expired: false,
        });
    }
    for now in [99, 100, 101] {
        test.clock.set(Timestamp::from_micros_since_unix_epoch(now));
        test.with_reducer_tx(TestAuth::internal(), |ctx| {
            expire(
                ctx,
                Timer {
                    scheduled_id: 1,
                    scheduled_at: ScheduleAt::Time(deadline),
                },
            );
            Ok::<(), String>(())
        })
        .unwrap();
        assert_eq!(test.db.reservation().id().find(1).unwrap().expired, now >= 100);
        assert!(!test.db.reservation().id().find(2).unwrap().expired);
    }
}
