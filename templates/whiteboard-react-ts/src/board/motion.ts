import type { Item } from '../module_bindings/types.ts';
import type { BoardData } from '../spacetime/boardData.ts';
import type { Live } from '../spacetime/live.ts';
import { createStore } from '../util/store.ts';
import { arrowPath, type Box } from './geometry.ts';

const sameBox = (a: Box, b: Box) =>
  a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;

const place = (el: HTMLElement, b: Box) => {
  el.style.left = `${b.x}px`;
  el.style.top = `${b.y}px`;
  el.style.width = `${b.width}px`;
  el.style.height = `${b.height}px`;
};

/**
 * Boxes that differ from the stored rows: this tab's gesture, boxes sent but
 * not yet confirmed, and peers' gestures. They are written straight to the
 * DOM each frame so a drag never re-renders the board.
 */
export const createMotion = (data: () => BoardData, live: Live) => {
  const local = new Map<bigint, Box>();
  const pending = new Map<bigint, { box: Box; stamp: bigint }>();
  const itemEls = new Map<bigint, HTMLElement>();
  const linkEls = new Map<bigint, SVGPathElement>();
  /** Bumps when this tab's boxes change, for the selection overlay. */
  const version = createStore(0);
  const bump = () => {
    version.set(v => v + 1);
    live.wake();
  };
  let shown = new Set<bigint>();

  /** Where an item is shown now, which may differ from its stored row. */
  const shownBox = (item: Item): Box => {
    const sent = pending.get(item.id);
    return (
      local.get(item.id) ??
      (sent?.stamp === item.stamp ? sent.box : undefined) ??
      live.peerBox(item.id, item.stamp) ??
      item
    );
  };
  const boxOf = (id: bigint): Box | undefined => {
    const item = data().items.get(id);
    return item && shownBox(item);
  };

  return {
    version,
    shownBox,
    boxOf,

    registerItem(id: bigint, el: HTMLElement | null) {
      if (el) itemEls.set(id, el);
      else itemEls.delete(id);
    },
    registerLink(id: bigint, el: SVGPathElement | null) {
      if (el) linkEls.set(id, el);
      else linkEls.delete(id);
    },

    /** Shows this tab's gesture. */
    preview(boxes: Map<bigint, Box>) {
      local.clear();
      boxes.forEach((box, id) => local.set(id, box));
      bump();
    },
    /** Ends the gesture; its boxes stay shown until the server confirms or refuses them. */
    drop() {
      const { items } = data();
      const sent = new Map(local);
      for (const [id, box] of local) {
        const item = items.get(id);
        if (item) pending.set(id, { box, stamp: item.stamp });
      }
      local.clear();
      bump();
      return sent;
    },
    cancel() {
      local.clear();
      bump();
    },
    refused(ids: Iterable<bigint>) {
      for (const id of ids) pending.delete(id);
      bump();
    },

    /** Writes moved boxes to the DOM. Returns whether anything is away from its row. */
    apply() {
      const { items, links } = data();
      for (const [id, sent] of pending) {
        if (items.get(id)?.stamp !== sent.stamp) pending.delete(id);
      }
      const candidates = new Set<bigint>([...local.keys(), ...pending.keys()]);
      for (const peer of live.peers.values()) {
        peer.gesture?.start.forEach((_, id) => candidates.add(id));
      }
      const moved = new Set<bigint>();
      for (const id of candidates) {
        const item = items.get(id);
        const box = boxOf(id);
        if (!item || !box || sameBox(box, item)) continue;
        moved.add(id);
        const el = itemEls.get(id);
        if (el) place(el, box);
      }
      for (const id of shown) {
        const item = items.get(id);
        const el = itemEls.get(id);
        if (!moved.has(id) && item && el) place(el, item);
      }
      if (moved.size || shown.size) {
        for (const link of links.values()) {
          if (
            !moved.has(link.fromItemId) &&
            !moved.has(link.toItemId) &&
            !shown.has(link.fromItemId) &&
            !shown.has(link.toItemId)
          )
            continue;
          const from = boxOf(link.fromItemId);
          const to = boxOf(link.toItemId);
          const el = linkEls.get(link.id);
          if (from && to && el) el.setAttribute('d', arrowPath(from, to));
        }
      }
      shown = moved;
      return moved.size > 0;
    },
  };
};
