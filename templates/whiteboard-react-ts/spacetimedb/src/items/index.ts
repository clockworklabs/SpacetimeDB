import type { ItemKind, ItemKindTag } from '../schema';
import { note } from './note';
import { shape } from './shape';
import { stroke } from './stroke';
import type { ItemHandler } from './types';

export const ITEMS: { [K in ItemKindTag]: ItemHandler<K> } = {
  Note: note,
  Shape: shape,
  Stroke: stroke,
};

export const handlerOf = (kind: ItemKind) =>
  ITEMS[kind.tag] as ItemHandler<ItemKindTag>;
