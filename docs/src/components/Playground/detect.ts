// Decides which docs code blocks get a "Load into editor" action, from their
// text: whole TypeScript modules that publish in the playground as written.

import { isValidElement, type ReactNode } from 'react';
import type { TerminalId } from './store';

export type CodeAction =
  | { kind: 'run'; terminal: TerminalId; command: string; interrupt?: boolean }
  | { kind: 'load' };

/** The text of a code block, from the React elements MDX renders it as. */
export function textOf(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (isValidElement<{ children?: ReactNode }>(node)) return textOf(node.props.children);
  return '';
}

export function detectAction(text: string): CodeAction | null {
  const code = text.trim();
  // A whole module: it imports the server API and exports its schema.
  if (!/from\s+['"]spacetimedb\/server['"]/.test(code) || !/export\s+default\s/.test(code)) return null;
  const entries = schemaEntries(code);
  if (!entries) return null;
  // The playground's project only has the `spacetimedb` package.
  const imports = [...code.matchAll(/(?:from|import)\s+['"]([^'"]+)['"]/g)].map((m) => m[1]);
  if (imports.some((name) => name !== 'spacetimedb' && !name.startsWith('spacetimedb/'))) return null;
  // Environment variables would need values the playground doesn't set.
  if (/\benv\s*:\s*\{/.test(code)) return null;
  // Every table the schema names must be defined here, not in another code block.
  for (const entry of entries) {
    const value = entry.includes(':') ? entry.slice(entry.indexOf(':') + 1).trim() : entry;
    if (!/^[A-Za-z_$][\w$]*$/.test(value)) continue; // Defined inline, such as `person: table(...)`.
    if (!new RegExp(`^(?:export\\s+)?const\\s+${value}\\s*=\\s*table\\s*\\(`, 'm').test(code)) return null;
  }
  return { kind: 'load' };
}

/** The top-level entries of the object passed to `schema(...)`, or null if there's no such call. */
function schemaEntries(code: string): string[] | null {
  const start = /\bschema\(\s*\{/.exec(code);
  if (!start) return null;
  const entries: string[] = [];
  let depth = 0;
  let current = '';
  for (const char of code.slice(start.index + start[0].length).replace(/\/\*[\s\S]*?\*\/|\/\/.*$/gm, '')) {
    if ('([{'.includes(char)) depth++;
    if (')]}'.includes(char)) {
      if (depth === 0) break; // The end of the schema object.
      depth--;
    }
    if (char === ',' && depth === 0) {
      entries.push(current.trim());
      current = '';
    } else {
      current += char;
    }
  }
  entries.push(current.trim());
  return entries.filter(Boolean);
}
