import { useEffect, useState } from 'react';
import { useSpacetimeDB } from 'spacetimedb/react';
import {
  tables,
  type DbConnection,
  type EventContext,
} from './module_bindings';
import { CODE_PATTERN } from '../spacetimedb/src/limits';

function roomViews(db: DbConnection['db'], code: string) {
  // The cache can still contain rows from the room we just left.
  const inRoom = (row: { code: string }) => row.code === code;
  return {
    roomByCode: () => [...db.roomByCode.iter()].find(inRoom),
    roomPolls: () =>
      [...db.roomPolls.iter()]
        .filter(inRoom)
        .sort(
          (a, b) =>
            Number(
              b.openedAt.microsSinceUnixEpoch - a.openedAt.microsSinceUnixEpoch
            ) || Number(b.id - a.id)
        ),
    myDrafts: () =>
      [...db.myDrafts.iter()]
        .filter(inRoom)
        .sort((a, b) => Number(a.id - b.id)),
    roomAttendance: () =>
      [...db.roomAttendance.iter()].find(inRoom) ?? {
        code,
        online: 0,
        voted: 0,
        counts: [],
        total: 0,
        pollId: undefined,
      },
    roomQuestions: () => {
      const ranked = [...db.roomQuestions.iter()]
        .filter(inRoom)
        .sort((a, b) => b.upvotes - a.upvotes || Number(b.id - a.id));
      return {
        open: ranked.filter(q => !q.answered),
        answered: ranked.filter(q => q.answered),
      };
    },
    myVotes: () => [...db.myVotes.iter()].filter(inRoom),
    myUpvotes: () => [...db.myUpvotes.iter()].filter(inRoom),
  };
}

type Views = ReturnType<typeof roomViews>;
type RoomData = { [K in keyof Views]: ReturnType<Views[K]> };

export function useRoom(code: string) {
  const { getConnection, isActive } = useSpacetimeDB();
  const connection = getConnection() as DbConnection | null;
  const [data, setData] = useState<RoomData>();
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!connection || !CODE_PATTERN.test(code)) return;

    const read = roomViews(connection.db, code);
    const keys = Object.keys(read) as (keyof Views)[];
    let ready = false;
    const listeners = keys.map(key => {
      const table = connection.db[key];
      let lastEvent: EventContext['event']['id'] | undefined;
      const refresh = ({ event }: EventContext) => {
        // The cache already has the whole transaction. Read each changed view once.
        if (!ready || event.id === lastEvent) return;
        lastEvent = event.id;
        const value = read[key]();
        setData(current => current && { ...current, [key]: value });
      };
      table.onInsert(refresh);
      table.onDelete(refresh);
      return () => {
        table.removeOnInsert(refresh);
        table.removeOnDelete(refresh);
      };
    });

    // Parameterized views need SQL. Only the validated room code goes into it.
    const subscription = connection
      .subscriptionBuilder()
      .onApplied(() => {
        ready = true;
        setFailed(false);
        setData(
          Object.fromEntries(keys.map(key => [key, read[key]()])) as RoomData
        );
      })
      .onError(() => setFailed(true))
      .subscribe(
        keys.map(key => `SELECT * FROM ${tables[key].sourceName}('${code}')`)
      );

    return () => {
      for (const remove of listeners) remove();
      if (!subscription.isEnded()) subscription.unsubscribe();
    };
  }, [connection, code]);

  const joinedCode = data?.roomByCode?.code;
  useEffect(() => {
    if (!connection || !joinedCode || !isActive) return;
    let cancelled = false;
    connection.reducers.joinRoom({ code: joinedCode }).catch(() => {
      if (!cancelled && connection.isActive) setFailed(true);
    });
    return () => {
      cancelled = true;
      // The server also drops this connection's attendance on disconnect.
      if (connection.isActive)
        void connection.reducers
          .leaveRoom({ code: joinedCode })
          .catch(error => {
            if (connection.isActive)
              console.warn('Could not leave room', error);
          });
    };
  }, [connection, joinedCode, isActive]);

  return { data, failed };
}
