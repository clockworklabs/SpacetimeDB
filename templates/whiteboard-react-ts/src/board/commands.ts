import { REACTIONS, THICKNESSES } from '../config.ts';
import { viewOf } from '../items/index.ts';
import { showing, visibleBox, zoomAt } from './camera.ts';
import { copyText, keepOnly, pasteFrom } from './clipboard.ts';
import { addImageFiles } from './images.ts';
import { boardSvg, canvasMeasure, downloadPng } from './export.ts';
import { bounds, center, type Point } from './geometry.ts';
import { select, selectAll, selectionOf } from './selection.ts';
import type { Session } from './session.ts';

const ZOOM_STEP = 1.25;

export const commands = (s: Session) => {
  const zoomTo = (zoom: number) => {
    const { width, height } = s.screen.get();
    s.stopFollowing();
    s.camera.animate(
      zoomAt(s.camera.get(), { x: width / 2, y: height / 2 }, zoom)
    );
  };

  const withSelection = (act: (itemIds: bigint[]) => unknown) => {
    const itemIds = selectionOf(s);
    if (itemIds.length) void act(itemIds);
  };

  const selectedRows = () => {
    const items = s.data.get().items;
    return selectionOf(s).flatMap(id => items.get(id) ?? []);
  };

  const viewCenter = () => center(visibleBox(s.camera.get(), s.screen.get()));
  const here = () =>
    s.cursor.known ? { x: s.cursor.x, y: s.cursor.y } : viewCenter();

  return {
    zoomIn: () => zoomTo(s.camera.get().zoom * ZOOM_STEP),
    zoomOut: () => zoomTo(s.camera.get().zoom / ZOOM_STEP),
    resetZoom: () => zoomTo(1),
    fit() {
      const box = bounds(s.data.get().items.values());
      s.stopFollowing();
      if (box) s.camera.animate(showing(box, s.screen.get()));
    },

    undo: () => void s.call('undo', {}),
    redo: () => void s.call('redo', {}),

    remove() {
      const { link } = s.ui.get();
      if (link !== undefined) {
        s.ui.patch({ link: undefined });
        void s.call('deleteLink', { linkId: link });
        return;
      }
      withSelection(itemIds => s.call('deleteItems', { itemIds }));
    },
    duplicate: () =>
      withSelection(itemIds => s.call('duplicateItems', { itemIds })),
    bringToFront: () =>
      withSelection(itemIds => s.call('bringToFront', { itemIds })),
    nudge: (dx: number, dy: number) =>
      withSelection(itemIds => s.call('nudgeItems', { itemIds, dx, dy })),
    recolor(color: number) {
      s.ui.patch({ color });
      withSelection(itemIds => s.call('recolorItems', { itemIds, color }));
    },
    setThickness(thickness: number) {
      s.ui.patch({ thickness });
      withSelection(itemIds =>
        s.call('setLineWidth', {
          itemIds,
          thickness: THICKNESSES[thickness].value,
        })
      );
    },
    selectAll: () => void selectAll(s),
    clearSelection: () => void select(s, []),
    editSelected() {
      const [row, ...rest] = selectedRows();
      if (row && !rest.length && viewOf(row).text)
        s.ui.patch({ editing: row.id });
    },

    copy() {
      const rows = selectedRows();
      if (!rows.length) return undefined;
      const { points, links } = s.data.get();
      return copyText(rows, points, links.values());
    },
    paste(text: string) {
      const { images } = s.data.get();
      const { items, links, dropped } = keepOnly(
        pasteFrom(text, here(), s.ui.get().color),
        ({ kind }) => kind.tag !== 'Image' || images.has(kind.value.imageId)
      );
      if (dropped) s.ui.notify('Images paste only on the board they came from');
      if (items.length) void s.call('pasteItems', { items, links });
    },
    addImages(files: File[], at?: Point) {
      void addImageFiles(s, files, at ?? viewCenter());
    },
    pickImages() {
      const input = document.createElement('input');
      input.type = 'file';
      input.accept = 'image/*';
      input.multiple = true;
      input.onchange = () => this.addImages([...(input.files ?? [])]);
      input.click();
    },

    react(reaction: number) {
      if (reaction >= REACTIONS.length) return;
      const at = here();
      s.pointer.now(at.x, at.y, { tag: 'React', value: reaction });
      s.live.bursts.push({ reaction, ...at, t: performance.now() });
      s.live.wake();
    },

    toggleFollow(presenceId: bigint) {
      const { following } = s.ui.get();
      s.ui.patch({
        following: following === presenceId ? undefined : presenceId,
      });
    },

    setSpotlight: (on: boolean) => void s.call('setSpotlight', { on }),

    async exportPng() {
      const { items, points, links, images } = s.data.get();
      const doc = boardSvg(
        items.values(),
        points,
        links.values(),
        canvasMeasure(),
        images
      );
      if (!doc) return s.ui.notify('The board is empty');
      try {
        await downloadPng(doc, `board-${s.code}`);
      } catch (error) {
        s.ui.notify(error instanceof Error ? error.message : 'Export failed');
      }
    },
  };
};

export type Commands = ReturnType<typeof commands>;
