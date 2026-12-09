import type { ItemKind, ItemKindTag } from '../schema';
import { frame } from './frame';
import { image } from './image';
import { note } from './note';
import { shape } from './shape';
import { sticker } from './sticker';
import { stroke } from './stroke';
import type { ItemHandler } from './types';

export const ITEMS: { [K in ItemKindTag]: ItemHandler<K> } = {
  Note: note,
  Shape: shape,
  Stroke: stroke,
  Frame: frame,
  Sticker: sticker,
  Image: image,
};

export const handlerOf = (kind: ItemKind) =>
  ITEMS[kind.tag] as ItemHandler<ItemKindTag>;
