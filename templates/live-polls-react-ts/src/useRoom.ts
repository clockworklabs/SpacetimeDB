import { useEffect, useState } from 'react';
import { useSpacetimeDB } from 'spacetimedb/react';
import type { DbConnection, EventContext } from './module_bindings';
import { CODE_PATTERN } from '../spacetimedb/src/limits';

function snapshot({ db }: DbConnection, code: string) {
  const inRoom = (row: { code: string }) => row.code === code;
  return {
    room: [...db.roomByCode.iter()].find(inRoom),
    polls: [...db.roomPolls.iter()].filter(inRoom),
    drafts: [...db.myDrafts.iter()]
      .filter(inRoom)
      .sort((a, b) => Number(a.id - b.id)),
    attendance: [...db.roomAttendance.iter()].find(inRoom) ?? {
      code,
      online: 0,
      voted: 0,
      pollId: undefined,
    },
    questions: [...db.roomQuestions.iter()].filter(inRoom),
    votes: [...db.myVotes.iter()].filter(inRoom),
    upvotes: [...db.myUpvotes.iter()].filter(inRoom),
  };
}

export function useRoom(code: string) {
  const { getConnection, isActive } = useSpacetimeDB();
  const connection = getConnection() as DbConnection | null;
  const [data, setData] = useState<ReturnType<typeof snapshot>>();
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!connection || !CODE_PATTERN.test(code)) return;

    // Parameterized views need SQL. Only the validated six-character code goes into it.
    const views = [
      'room_by_code',
      'room_polls',
      'room_questions',
      'my_drafts',
      'room_attendance',
      'my_votes',
      'my_upvotes',
    ];
    let ready = false;
    let lastEvent: EventContext['event']['id'] | undefined;
    const refresh = ({ event }: EventContext) => {
      // The cache already contains all changes from this transaction.
      if (!ready || event.id === lastEvent) return;
      lastEvent = event.id;
      setData(snapshot(connection, code));
    };
    const {
      roomByCode,
      roomPolls,
      roomQuestions,
      myDrafts,
      myUpvotes,
      myVotes,
      roomAttendance,
    } = connection.db;
    const tables = [
      roomByCode,
      roomPolls,
      roomQuestions,
      myDrafts,
      myUpvotes,
      myVotes,
      roomAttendance,
    ];
    for (const table of tables) {
      table.onInsert(refresh);
      table.onDelete(refresh);
    }
    const subscription = connection
      .subscriptionBuilder()
      .onApplied(() => {
        ready = true;
        setFailed(false);
        setData(snapshot(connection, code));
      })
      .onError(() => setFailed(true))
      .subscribe(views.map(view => `SELECT * FROM ${view}('${code}')`));

    return () => {
      for (const table of tables) {
        table.removeOnInsert(refresh);
        table.removeOnDelete(refresh);
      }
      if (!subscription.isEnded()) subscription.unsubscribe();
    };
  }, [connection, code]);

  const joinedCode = data?.room?.code;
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
