import type { Item } from '../module_bindings/types.ts';
import { frame } from './frame.ts';
import { image } from './image.ts';
import { note } from './note.ts';
import { shape } from './shape.ts';
import { sticker } from './sticker.ts';
import { stroke } from './stroke.ts';
import type { ItemView, KindTag } from './types.ts';

/** One entry per item kind; a new kind adds a file and a line here. */
export const ITEM_VIEWS: { [K in KindTag]: ItemView<K> } = {
  Note: note,
  Shape: shape,
  Stroke: stroke,
  Frame: frame,
  Sticker: sticker,
  Image: image,
};

type AnyView = ItemView<KindTag>;

/** The view for a row. A row's kind always matches its view, which TypeScript can't see. */
export const viewOf = (item: Item): AnyView =>
  ITEM_VIEWS[item.kind.tag] as unknown as AnyView;

/** Back kinds first, then by `z`. */
export const drawOrder = (a: Item, b: Item) =>
  Number(!!viewOf(b).back) - Number(!!viewOf(a).back) || a.z - b.z;
