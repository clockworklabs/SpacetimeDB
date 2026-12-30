import { QueryClient } from '@tanstack/react-query';
import { expect, test, vi } from 'vitest';
import { ConnectionId, Identity } from '../src';
import { ServerMessage } from '../src/sdk/client_api/types';
import WebsocketTestAdapter from '../src/sdk/websocket_test_adapter';
import { SpacetimeDBQueryClient, spacetimeDBQuery } from '../src/tanstack';
import { DbConnection, tables } from '../test-app/src/module_bindings';
import {
  anIdentity,
  encodeUser,
  makeQueryRows,
  makeQuerySetUpdate,
} from './utils';

const user = (id: bigint, username: string) =>
  encodeUser({ identity: new Identity(id), username });

test.each([
  ['whole table', tables.user, ['Bobby', 'Carol', 'Dave', 'Eve']],
  [
    'filtered table',
    tables.user.where(row => row.username.ne('Dave')),
    ['Bobby', 'Carol', 'Eve'],
  ],
])(
  'updates the query once per transaction (%s)',
  async (_name, query, expected) => {
    const ws = new WebsocketTestAdapter();
    const connection = DbConnection.builder()
      .withUri('ws://localhost:1234')
      .withDatabaseName('db')
      .withWSFn(ws.openWebSocket)
      .withPingInterval(0)
      .build();
    const queryClient = new QueryClient();
    const stdbClient = new SpacetimeDBQueryClient();
    try {
      await connection['wsPromise'];
      ws.acceptConnection();
      ws.sendToClient(
        ServerMessage.InitialConnection({
          identity: anIdentity,
          connectionId: ConnectionId.random(),
          token: 'token',
        })
      );
      stdbClient.connect(queryClient);
      stdbClient.setConnection(connection);

      const options = spacetimeDBQuery(query);
      const initial = queryClient.fetchQuery({
        ...options,
        queryFn: stdbClient.queryFn,
      });
      await vi.waitFor(() =>
        expect(ws.outgoingMessages.at(-1)?.tag).toBe('Subscribe')
      );
      const subscribe = ws.outgoingMessages.at(-1)!;
      if (subscribe.tag !== 'Subscribe') throw new Error('Expected Subscribe');
      const { requestId, querySetId } = subscribe.value;
      ws.sendToClient(
        ServerMessage.SubscribeApplied({
          requestId,
          querySetId,
          rows: makeQueryRows('user', [user(1n, 'Alice'), user(2n, 'Bob')]),
        })
      );
      await initial;

      const setQueryData = vi.spyOn(queryClient, 'setQueryData');
      const names = () =>
        queryClient
          .getQueryData<{ username: string }[]>(options.queryKey)!
          .map(row => row.username)
          .sort();
      const transact = (inserts: Uint8Array[], deletes: Uint8Array[]) =>
        ws.sendToClient(
          ServerMessage.TransactionUpdate({
            querySets: [
              makeQuerySetUpdate(querySetId.id, 'user', inserts, deletes),
            ],
          })
        );

      // Three inserts, one update and one delete.
      transact(
        [
          user(2n, 'Bobby'),
          user(3n, 'Carol'),
          user(4n, 'Dave'),
          user(5n, 'Eve'),
        ],
        [user(1n, 'Alice'), user(2n, 'Bob')]
      );
      expect(setQueryData).toHaveBeenCalledTimes(1);
      expect(names()).toEqual(expected);

      transact([], [user(3n, 'Carol'), user(5n, 'Eve')]);
      expect(setQueryData).toHaveBeenCalledTimes(2);
      expect(names()).toEqual(
        expected.filter(name => name !== 'Carol' && name !== 'Eve')
      );
    } finally {
      stdbClient.disconnect();
      connection.disconnect();
      queryClient.clear();
    }
  }
);
