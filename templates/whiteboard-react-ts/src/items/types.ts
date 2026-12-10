import type { ComponentType } from 'react';
import type { Point } from '../board/geometry.ts';
import type {
  Image,
  Item,
  ItemKind,
  StrokePoints,
} from '../module_bindings/types.ts';

export type KindTag = ItemKind['tag'];
export type ItemOf<K extends KindTag> = Omit<Item, 'kind'> & {
  kind: Extract<ItemKind, { tag: K }>;
};

export type BodyProps<K extends KindTag> = {
  item: ItemOf<K>;
  points: StrokePoints | undefined;
  editing: boolean;
};

/** Everything the client knows about one kind of item. */
export type ItemView<K extends KindTag> = {
  Body: ComponentType<BodyProps<K>>;
  /** Screen reader name. */
  label(item: ItemOf<K>): string;
  /** SVG markup in board units, for export. */
  svg(
    item: ItemOf<K>,
    points: StrokePoints | undefined,
    measure: Measure,
    images: ReadonlyMap<bigint, Image>
  ): string;
  /** Text people can type into, if the kind has any. */
  text?: (item: ItemOf<K>) => string;
  /** Whether the eraser touches it. Kinds the server never erases leave it out. */
  erases?: (
    item: ItemOf<K>,
    points: StrokePoints | undefined,
    at: Point,
    radius: number
  ) => boolean;
  /** Corner handles keep the shape. */
  keepRatio: boolean;
  /** Drawn behind other kinds, and grabbed only by its title. */
  back?: boolean;
  /** People can vote on it. Matches the server's handler. */
  votable?: boolean;
};

/** Width of `text` at `size` px in the board font. */
export type Measure = (text: string, size: number) => number;
