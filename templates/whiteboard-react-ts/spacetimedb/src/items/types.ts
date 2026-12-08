import type { ItemKind, ItemKindTag, PointsData } from '../schema';

export type KindValue<K extends ItemKindTag> = Extract<
  ItemKind,
  { tag: K }
>['value'];

export type Box = { x: number; y: number; width: number; height: number };

export type ItemHandler<K extends ItemKindTag> = {
  /** The eraser may delete it. */
  erasable: boolean;
  /** Throws a SenderError when the value or its points are invalid. */
  validate(value: KindValue<K>, points: PointsData | undefined): void;
  /** Absent when the kind has no text. */
  withText?(value: KindValue<K>, text: string): KindValue<K>;
};
