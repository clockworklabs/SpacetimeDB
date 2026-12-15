import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { SpacetimeDBProvider } from 'spacetimedb/react';
import { DbConnection } from './module_bindings';
import './index.css';
import './panels/panels.css';
import { App } from './App';

const host = import.meta.env.VITE_SPACETIMEDB_HOST ?? 'ws://localhost:3000';
const database =
  import.meta.env.VITE_SPACETIMEDB_DB_NAME ?? 'live-polls-react-ts';
const tokenKey = `${host}/${database}/auth_token`;

const connection = DbConnection.builder()
  .withUri(host)
  .withDatabaseName(database)
  .withToken(localStorage.getItem(tokenKey) ?? undefined)
  .onConnect((_, _identity, token) => localStorage.setItem(tokenKey, token));

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <SpacetimeDBProvider connectionBuilder={connection}>
      <App />
    </SpacetimeDBProvider>
  </StrictMode>
);
