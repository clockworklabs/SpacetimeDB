import {
  DbConnectionBuilder,
  type DbConnectionImpl,
} from '../sdk/db_connection_impl.ts';
import * as React from 'react';
import { SpacetimeDBContext } from './useSpacetimeDB.ts';
import type { ConnectionState } from './connection_state.ts';
import { ConnectionId } from '../lib/connection_id.ts';
import {
  ConnectionManager,
  type ConnectionState as ManagerConnectionState,
} from '../sdk/connection_manager.ts';

export interface SpacetimeDBProviderProps<
  DbConnection extends DbConnectionImpl<any>,
> {
  connectionBuilder: DbConnectionBuilder<DbConnection>;
  children?: React.ReactNode;
}

export function SpacetimeDBProvider<
  DbConnection extends DbConnectionImpl<any>,
>({
  connectionBuilder,
  children,
}: SpacetimeDBProviderProps<DbConnection>): React.JSX.Element {
  const uri = connectionBuilder.getUri();
  const moduleName = connectionBuilder.getModuleName();
  const key = React.useMemo(
    () => ConnectionManager.getKey(uri, moduleName),
    [uri, moduleName]
  );

  const fallbackStateRef = React.useRef<ManagerConnectionState>({
    isActive: false,
    identity: undefined,
    token: undefined,
    connectionId: ConnectionId.random(),
    connectionError: undefined,
  });

  const subscribe = React.useCallback(
    (onStoreChange: () => void) =>
      ConnectionManager.subscribe(key, onStoreChange),
    [key]
  );
  const getSnapshot = React.useCallback(
    () => ConnectionManager.getSnapshot(key) ?? fallbackStateRef.current,
    [key]
  );
  const getServerSnapshot = React.useCallback(
    () => fallbackStateRef.current,
    []
  );

  const state = React.useSyncExternalStore(
    subscribe,
    getSnapshot,
    getServerSnapshot
  );

  const getConnection = React.useCallback(
    () => ConnectionManager.getConnection<DbConnection>(key),
    [key]
  );

  // A child's effects run before this provider's, so a child that calls
  // `reconnect` on mount does so before the effect below has retained the
  // connection, and `rebuild` has nothing to replace. Hold the builder until
  // that effect runs.
  const pendingReconnectRef = React.useRef<{
    key: string;
    builder: DbConnectionBuilder<DbConnection>;
  } | null>(null);

  const reconnect = React.useCallback(
    (builder: DbConnectionBuilder<DbConnection>) => {
      if (ConnectionManager.rebuild(key, builder) === null) {
        pendingReconnectRef.current = { key, builder };
      }
    },
    [key]
  );

  const contextValue = React.useMemo<ConnectionState>(
    () => ({ ...state, getConnection, reconnect }),
    [state, getConnection, reconnect]
  );

  React.useEffect(() => {
    const pending = pendingReconnectRef.current;
    pendingReconnectRef.current = null;
    if (pending?.key !== key) {
      ConnectionManager.retain(key, connectionBuilder);
    } else if (ConnectionManager.getConnection(key)) {
      // A connection survives from before (StrictMode remount, or a release
      // still pending): replace it.
      ConnectionManager.retain(key, connectionBuilder);
      ConnectionManager.rebuild(key, pending.builder);
    } else {
      // Nothing to replace, so connect with the pending builder directly.
      ConnectionManager.retain(key, pending.builder);
    }
    return () => {
      ConnectionManager.release(key);
    };
  }, [key, connectionBuilder]);

  return React.createElement(
    SpacetimeDBContext.Provider,
    { value: contextValue },
    children
  );
}
