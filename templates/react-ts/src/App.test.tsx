import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import App from './App';

// App reads everything through the SpacetimeDB React hooks. Replacing them
// lets these tests render it with any connection state and table contents,
// without a running server.
const db = vi.hoisted(() => ({
  connected: true,
  people: [] as { name: string }[],
}));

vi.mock('spacetimedb/react', () => ({
  useSpacetimeDB: () => ({ isActive: db.connected }),
  useTable: () => [db.people, true],
  useReducer: () => () => {},
}));

const render = () => renderToStaticMarkup(<App />);

beforeEach(() => {
  db.connected = true;
  db.people = [];
});

describe('App', () => {
  it('lists everyone in the person table', () => {
    db.people = [{ name: 'Alice' }, { name: 'Bob' }];

    const html = render();

    expect(html).toContain('People (2)');
    expect(html).toContain('<li>Alice</li>');
    expect(html).toContain('<li>Bob</li>');
  });

  it('asks for a first person while the table is empty', () => {
    expect(render()).toContain('No people yet');
  });

  it('disables the form until it is connected', () => {
    db.connected = false;

    const html = render();

    expect(html).toContain('Disconnected');
    expect(html).toMatch(/<button[^>]*disabled/);
  });
});
