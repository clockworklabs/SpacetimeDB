import {
  SCOPE_BUILD,
  SCOPE_PLANT,
  SCOPE_TERRAFORM,
  SCOPE_VIEW,
  hasScope,
  roleLabel,
} from '../spacetimedb/src/roles';

export {
  SCOPE_BUILD,
  SCOPE_PLANT,
  SCOPE_TERRAFORM,
  SCOPE_VIEW,
  hasScope,
  roleLabel,
};

type TimestampLike = { microsSinceUnixEpoch: bigint };
type EnumTag<T extends string = string> = { tag: T };

export type ServerConfig = {
  spacetimeUri: string;
  databaseName: string;
};

export type Grid = { id: bigint; width: number; height: number };
export type CellState = {
  id: bigint;
  gridId: bigint;
  x: number;
  y: number;
  cost: number;
  terrain?: string;
};
export type GridEntity = {
  id: bigint;
  gridId: bigint;
  ownerUserId: string;
  x: number;
  y: number;
  kind: string;
  label?: string;
};
export type WorldEvent = {
  eventId: bigint;
  ownerSubject: string;
  keyPrefix: string;
  action: string;
  allowed: boolean;
  reason: string;
  message: string;
  createdAt: TimestampLike;
};
export type PresenceEntry = {
  key: string;
  scope: string;
  subject: string;
  status: string;
  payloadJson?: string;
};
export type ApiKeySummary = {
  keyId: string;
  prefix: string;
  ownerSubject: string;
  name: string;
  scopes: string[];
  metadataJson?: string;
  status: EnumTag<'Active' | 'Revoked' | 'Expired'>;
  createdAt: TimestampLike;
  expiresAt?: TimestampLike;
  lastUsedAt?: TimestampLike;
  revokedAt?: TimestampLike;
};

export const WIDTH = 12;
export const HEIGHT = 8;
export const TOKEN_PREFIX = 'colony.stdb-token';
export const NAME_KEY = 'colony.name';
export const COLOR_KEY = 'colony.color';
export const TILE_SIZE = 78;
export const PAD = 26;
export const MIN_ZOOM = 0.3;
export const MAX_ZOOM = 2.6;
export const ZOOM_STEP = 1.18;
export const HEARTBEAT_MS = 80;
export const KEEPALIVE_MS = 9000;
export const PRESENCE_NAME_MAX = 64;
const PRESENCE_ROLE_MAX = 32;

export function safePresenceColor(value: unknown, fallback = ''): string {
  return typeof value === 'string' && /^#[0-9a-fA-F]{6}$/.test(value)
    ? value.toLowerCase()
    : fallback;
}

export function safePresenceText(
  value: unknown,
  fallback: string,
  maxLength: number
): string {
  if (typeof value !== 'string') return fallback;
  const text = value.trim();
  return text ? text.slice(0, maxLength) : fallback;
}

export function safePresenceCoordinate(
  value: unknown,
  min: number,
  max: number
): number {
  return typeof value === 'number' && Number.isFinite(value)
    ? Math.min(max, Math.max(min, value))
    : 0;
}

export type AccessMode = 'owner' | 'holder';

export function permissionsFor(mode: AccessMode, scopes: string[]) {
  const owner = mode === 'owner';
  return {
    terraform: owner || hasScope(scopes, SCOPE_TERRAFORM),
    build: owner || hasScope(scopes, SCOPE_BUILD),
    plant: owner || hasScope(scopes, SCOPE_PLANT),
  };
}

export const ROLES: Array<{
  id: string;
  name: string;
  scopes: string[];
  blurb: string;
}> = [
  {
    id: 'viewer',
    name: 'Viewer',
    scopes: [SCOPE_VIEW],
    blurb: 'Look around',
  },
  {
    id: 'terraformer',
    name: 'Terraformer',
    scopes: [SCOPE_VIEW, SCOPE_TERRAFORM],
    blurb: 'Change terrain',
  },
  {
    id: 'builder',
    name: 'Builder',
    scopes: [SCOPE_VIEW, SCOPE_BUILD],
    blurb: 'Place structures',
  },
  {
    id: 'planter',
    name: 'Planter',
    scopes: [SCOPE_VIEW, SCOPE_PLANT],
    blurb: 'Place trees and boulders',
  },
  {
    id: 'collaborator',
    name: 'Collaborator',
    scopes: [SCOPE_VIEW, SCOPE_TERRAFORM, SCOPE_BUILD, SCOPE_PLANT],
    blurb: 'All of these',
  },
];

export type ToolGroup = 'surface' | 'structure' | 'nature' | 'remove';
export type Tool = {
  id: string;
  group: ToolGroup;
  kind?: string;
  label: string;
};

export function toolAllowedFor(
  mode: AccessMode,
  scopes: string[],
  tool: Tool
): boolean {
  const permissions = permissionsFor(mode, scopes);
  if (tool.group === 'surface') return permissions.terraform;
  if (tool.group === 'structure') return permissions.build;
  if (tool.group === 'nature') return permissions.plant;
  return permissions.build || permissions.plant;
}

export const TOOLS: Tool[] = [
  { id: 'regolith', group: 'surface', kind: 'regolith', label: 'Bare' },
  { id: 'rock', group: 'surface', kind: 'rock', label: 'Rock' },
  { id: 'grass', group: 'surface', kind: 'grass', label: 'Grass' },
  { id: 'water', group: 'surface', kind: 'water', label: 'Water' },
  { id: 'soil', group: 'surface', kind: 'soil', label: 'Soil' },
  { id: 'dome', group: 'structure', kind: 'dome', label: 'Dome' },
  { id: 'pod', group: 'structure', kind: 'pod', label: 'Pod' },
  { id: 'solar', group: 'structure', kind: 'solar', label: 'Solar' },
  { id: 'road', group: 'structure', kind: 'road', label: 'Road' },
  { id: 'tree', group: 'nature', kind: 'tree', label: 'Tree' },
  { id: 'boulder', group: 'nature', kind: 'boulder', label: 'Boulder' },
  { id: 'remove', group: 'remove', label: 'Remove' },
];
export const REMOVE_GLYPH =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"><path d="M4 7h16M9 7V5h6v2M7 7l1 13h8l1-13"/></svg>';
export function isStructure(kind: string): boolean {
  return TOOLS.some(tool => tool.group === 'structure' && tool.kind === kind);
}

export function variantIndex(x: number, y: number, n: number): number {
  const h = ((x * 73856093) ^ (y * 19349663)) >>> 0;
  return h % n;
}

// Rounds only the outside corners, so equal neighbors join into one patch.
export function patchCorners(
  x: number,
  y: number,
  terrainAt: (x: number, y: number) => string
): string {
  const same = (dx: number, dy: number) =>
    terrainAt(x + dx, y + dy) === terrainAt(x, y);
  return [
    [-1, -1],
    [1, -1],
    [1, 1],
    [-1, 1],
  ]
    .map(([dx, dy]) => (same(dx, 0) || same(0, dy) ? '0' : '38%'))
    .join(' ');
}

const PRESENCE_PALETTE = [
  '#e0714a',
  '#59c6d6',
  '#74c56a',
  '#f0c05a',
  '#c58fe0',
  '#f07676',
  '#8fb7d6',
  '#e08fc0',
  '#7ad6b0',
  '#d6b84a',
  '#9b8cff',
  '#5ad1a0',
];

export function colorFor(subject: string): string {
  let hash = 0;
  for (let index = 0; index < subject.length; index++) {
    hash = (hash * 31 + subject.charCodeAt(index)) >>> 0;
  }
  return PRESENCE_PALETTE[hash % PRESENCE_PALETTE.length];
}

type PresencePayload = {
  name: string;
  role: string;
  color: string;
  cx: number;
  cy: number;
  onGrid: boolean;
};

export function parsePresencePayload(json?: string): PresencePayload {
  const fallback: PresencePayload = {
    name: 'Someone',
    role: '',
    color: '',
    cx: 0,
    cy: 0,
    onGrid: false,
  };
  if (!json) return fallback;
  try {
    const parsed: unknown = JSON.parse(json);
    if (typeof parsed !== 'object' || parsed === null) return fallback;
    const payload = parsed as Record<string, unknown>;
    return {
      name: safePresenceText(payload.name, 'Someone', PRESENCE_NAME_MAX),
      role: safePresenceText(payload.role, '', PRESENCE_ROLE_MAX),
      color: safePresenceColor(payload.color),
      cx: safePresenceCoordinate(payload.cx, -1, WIDTH + 1),
      cy: safePresenceCoordinate(payload.cy, -1, HEIGHT + 1),
      onGrid: payload.onGrid === true,
    };
  } catch {
    return fallback;
  }
}

export function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

export function worldPixelSize(width: number, height: number) {
  return {
    width: width * TILE_SIZE + 2 * PAD,
    height: height * TILE_SIZE + 2 * PAD,
  };
}

export function stepDirection(
  fromX: number,
  fromY: number,
  toX: number,
  toY: number
): string {
  if (toX === fromX && toY === fromY - 1) return 'n';
  if (toX === fromX + 1 && toY === fromY) return 'e';
  if (toX === fromX && toY === fromY + 1) return 's';
  if (toX === fromX - 1 && toY === fromY) return 'w';
  return '';
}

export function paintLinePoints(
  from: { x: number; y: number },
  to: { x: number; y: number }
): Array<{ x: number; y: number }> {
  const points: Array<{ x: number; y: number }> = [];
  let { x, y } = from;
  let guard = 0;
  while ((x !== to.x || y !== to.y) && guard++ < 256) {
    if (x !== to.x) x += Math.sign(to.x - x);
    else y += Math.sign(to.y - y);
    points.push({ x, y });
  }
  return points;
}
