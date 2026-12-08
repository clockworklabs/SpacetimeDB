// @vitest-environment jsdom
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { act, createElement, StrictMode, useEffect } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { ConnectionId } from '../src';
import { SpacetimeDBProvider } from '../src/react/SpacetimeDBProvider';
import { useSpacetimeDB } from '../src/react/useSpacetimeDB';
import type { ConnectionState } from '../src/react/connection_state';
import { ConnectionManager } from '../src/sdk/connection_manager';
import { ServerMessage } from '../src/sdk/client_api/types';
import { WebsocketTestAdapterFactory } from '../src/sdk/websocket_test_adapter';
import { DbConnection } from '../test-app/src/module_bindings';
import { anIdentity } from './utils';

let databaseCounter = 0;
let root: Root;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  root = createRoot(document.createElement('div'));
});
afterEach(async () => {
  await act(async () => root.unmount());
  vi.unstubAllGlobals();
});

// Each test gets its own database name, so a connection whose release is
// still pending from an earlier test is never reused.
function setup() {
  const factory = new WebsocketTestAdapterFactory();
  const databaseName = `react-reconnect-${++databaseCounter}`;
  const builder = (token: string) =>
    DbConnection.builder()
      .withUri('ws://127.0.0.1:1234')
      .withDatabaseName(databaseName)
      .withWSFn(factory.openWebSocket)
      .withToken(token);
  const key = ConnectionManager.getKey(
    builder('').getUri(),
    builder('').getModuleName()
  );
  const settle = async () => {
    await ConnectionManager.getConnection<DbConnection>(key)?.['wsPromise'];
  };
  return { factory, builder, settle };
}

test('reconnect(builder) connects again with the new builder token', async () => {
  const { factory, builder, settle } = setup();
  let context!: ConnectionState;
  function Consumer() {
    context = useSpacetimeDB();
    return null;
  }
  await act(async () =>
    root.render(
      createElement(
        SpacetimeDBProvider,
        { connectionBuilder: builder('signed-out-token') },
        createElement(Consumer)
      )
    )
  );
  await settle();
  expect(factory.current.connectArgs?.authToken).toBe('signed-out-token');

  // The server issues its own token. A rebuild from the retained builder would
  // resume it; `reconnect` is for changing identity, so the new token wins.
  await act(async () => {
    factory.current.acceptConnection();
    factory.current.sendToClient(
      ServerMessage.InitialConnection({
        identity: anIdentity,
        connectionId: ConnectionId.random(),
        token: 'server-issued-token',
      })
    );
  });

  await act(async () => context.reconnect(builder('signed-in-token')));
  await settle();
  expect(factory.sockets).toHaveLength(2);
  expect(factory.current.connectArgs?.authToken).toBe('signed-in-token');
});

// A child's effects run before its parent's, so a child that reconnects on
// mount does so before the provider has retained its connection.
function ReconnectOnMount({ builder }: { builder: () => unknown }) {
  const { reconnect } = useSpacetimeDB();
  useEffect(() => {
    reconnect(builder() as Parameters<typeof reconnect>[0]);
  }, [reconnect, builder]);
  return null;
}

test('reconnect(builder) from a child mount effect connects with the new builder only', async () => {
  const { factory, builder, settle } = setup();
  const signedIn = () => builder('signed-in-token');
  await act(async () =>
    root.render(
      createElement(
        SpacetimeDBProvider,
        { connectionBuilder: builder('signed-out-token') },
        createElement(ReconnectOnMount, { builder: signedIn })
      )
    )
  );
  await settle();
  // The provider's builder is never connected, so no socket is wasted on it.
  expect(factory.sockets).toHaveLength(1);
  expect(factory.current.connectArgs?.authToken).toBe('signed-in-token');
});

test('reconnect(builder) from a child mount effect survives StrictMode remounting', async () => {
  const { factory, builder, settle } = setup();
  const signedIn = () => builder('signed-in-token');
  await act(async () =>
    root.render(
      createElement(
        StrictMode,
        null,
        createElement(
          SpacetimeDBProvider,
          { connectionBuilder: builder('signed-out-token') },
          createElement(ReconnectOnMount, { builder: signedIn })
        )
      )
    )
  );
  await settle();
  expect(factory.current.connectArgs?.authToken).toBe('signed-in-token');
  expect(
    factory.sockets.map(socket => socket.connectArgs?.authToken)
  ).not.toContain('signed-out-token');
});
