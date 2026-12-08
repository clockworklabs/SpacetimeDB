import type { DbConnection } from '../module_bindings/index.ts';
import type { Pointer, PointerAction } from '../module_bindings/types.ts';
import type { Box, Point } from '../board/geometry.ts';
import { bounds, mapBox, moveBox } from '../board/geometry.ts';
import type { BoardData } from './boardData.ts';

const LASER_MS = 700;
const BURST_MS = 1600;
const STALE_MS = 3000;
const SEND_MS = 40;
/** A peer's trail never holds more, however fast it sends. */
const LASER_POINTS = 64;

/** What a peer is doing to the items it holds, captured when it started. */
type Gesture = {
  tag: 'Drag' | 'Resize';
  /** Item boxes and stamps when the gesture started. */
  start: Map<bigint, { box: Box; stamp: bigint }>;
  from: Box;
  to: Box;
};

export type Peer = {
  /** Shown position, eased toward `target`. */
  at: Point;
  target: Point;
  seen: number;
  view?: Box;
  gesture?: Gesture;
  laser: { x: number; y: number; t: number }[];
};

export type Burst = {
  reaction: number;
  presenceId: bigint;
  x: number;
  y: number;
  t: number;
};

/**
 * Pointer traffic is too frequent for React state, so it lives here and the
 * board's frame loop draws it.
 */
export const createLive = (data: () => BoardData) => {
  const peers = new Map<bigint, Peer>();
  const bursts: Burst[] = [];
  const myLaser: Peer['laser'] = [];
  const wakers = new Set<() => void>();
  const wake = () => wakers.forEach(w => w());

  const peerOf = (id: bigint, at: Point) => {
    let peer = peers.get(id);
    if (!peer) {
      peer = { at, target: at, seen: 0, laser: [] };
      peers.set(id, peer);
    }
    return peer;
  };

  const startGesture = (
    tag: Gesture['tag'],
    presenceId: bigint
  ): Gesture | undefined => {
    const { selection, items } = data();
    const start = new Map<bigint, { box: Box; stamp: bigint }>();
    for (const [itemId, s] of selection) {
      const item = items.get(itemId);
      if (s.presenceId === presenceId && item)
        start.set(itemId, { box: item, stamp: item.stamp });
    }
    const from = bounds([...start.values()].map(s => s.box));
    return from && { tag, start, from, to: from };
  };

  const receive = ({ presenceId, x, y, action }: Pointer) => {
    const now = performance.now();
    const at = { x, y };
    const peer = peerOf(presenceId, at);
    peer.seen = now;
    switch (action.tag) {
      case 'View':
        peer.view = {
          x: x - action.value.width / 2,
          y: y - action.value.height / 2,
          ...action.value,
        };
        break;
      case 'Drag':
      case 'Resize': {
        if (peer.gesture?.tag !== action.tag)
          peer.gesture = startGesture(action.tag, presenceId);
        const g = peer.gesture;
        if (g)
          g.to =
            action.tag === 'Drag'
              ? moveBox(g.from, action.value.dx, action.value.dy)
              : action.value;
        peer.target = at;
        break;
      }
      default:
        peer.gesture = undefined;
        peer.target = at;
        if (action.tag === 'Laser') {
          peer.laser.push({ x, y, t: now });
          if (peer.laser.length > LASER_POINTS) peer.laser.shift();
        }
        if (action.tag === 'React')
          bursts.push({ reaction: action.value, presenceId, x, y, t: now });
    }
    wake();
  };

  return {
    peers,
    bursts,
    myLaser,
    receive,
    onWake(waker: () => void) {
      wakers.add(waker);
      return () => wakers.delete(waker);
    },
    wake,
    forget(presenceId: bigint) {
      peers.delete(presenceId);
    },

    /** The box a peer is showing for an item mid-gesture, if any. */
    peerBox(itemId: bigint, stamp: bigint): Box | undefined {
      for (const peer of peers.values()) {
        const start = peer.gesture?.start.get(itemId);
        if (!start || start.stamp !== stamp) continue;
        return mapBox(start.box, peer.gesture!.from, peer.gesture!.to);
      }
      return undefined;
    },

    /** Eases cursors and drops expired effects. Returns whether anything is still moving. */
    tick(now: number) {
      let busy = false;
      for (const peer of peers.values()) {
        const dx = peer.target.x - peer.at.x;
        const dy = peer.target.y - peer.at.y;
        if (Math.abs(dx) + Math.abs(dy) > 0.5) {
          peer.at = { x: peer.at.x + dx * 0.35, y: peer.at.y + dy * 0.35 };
          busy = true;
        } else {
          peer.at = peer.target;
        }
        if (peer.gesture && now - peer.seen > STALE_MS)
          peer.gesture = undefined;
        if (peer.gesture) busy = true;
        trim(peer.laser, now - LASER_MS);
        if (peer.laser.length) busy = true;
      }
      trim(myLaser, now - LASER_MS);
      while (bursts.length && bursts[0].t < now - BURST_MS) bursts.shift();
      return busy || myLaser.length > 0 || bursts.length > 0;
    },
  };
};

const trim = (trail: { t: number }[], before: number) => {
  let n = 0;
  while (n < trail.length && trail[n].t < before) n++;
  if (n) trail.splice(0, n);
};

export type Live = ReturnType<typeof createLive>;
export const LASER_LIFETIME = LASER_MS;
export const BURST_LIFETIME = BURST_MS;

/** Receives pointers for one board. */
export const openPointers = (
  conn: DbConnection,
  boardId: bigint,
  me: () => bigint | undefined,
  live: Live
) => {
  const onInsert = (_: unknown, row: Pointer) => {
    if (row.boardId === boardId && row.presenceId !== me()) live.receive(row);
  };
  conn.db.pointer.onInsert(onInsert);
  const handle = conn
    .subscriptionBuilder()
    .subscribe(`SELECT * FROM pointer WHERE board_id = ${boardId}`);
  return () => {
    conn.db.pointer.removeOnInsert(onInsert);
    if (!handle.isEnded()) handle.unsubscribe();
  };
};

/**
 * Sends the pointer at most once per frame budget. Gestures that must arrive
 * (reactions) go out at once.
 */
export const createPointerSender = (
  send: (x: number, y: number, action: PointerAction) => void
) => {
  let last = 0;
  let queued: { x: number; y: number; action: PointerAction } | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const flush = () => {
    timer = undefined;
    if (!queued) return;
    last = performance.now();
    const { x, y, action } = queued;
    queued = undefined;
    send(x, y, action);
  };
  return {
    move(x: number, y: number, action: PointerAction) {
      queued = { x: Math.round(x), y: Math.round(y), action };
      const wait = SEND_MS - (performance.now() - last);
      if (wait <= 0) flush();
      else timer ??= setTimeout(flush, wait);
    },
    now(x: number, y: number, action: PointerAction) {
      clearTimeout(timer);
      timer = undefined;
      queued = undefined;
      last = performance.now();
      send(Math.round(x), Math.round(y), action);
    },
    dispose() {
      clearTimeout(timer);
    },
  };
};
