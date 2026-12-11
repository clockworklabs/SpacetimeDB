import type { Ctx, ItemKind, ItemKindTag, PointsData } from '../schema';

type KindValue<K extends ItemKindTag> = Extract<ItemKind, { tag: K }>['value'];

export type Box = { x: number; y: number; width: number; height: number };

export type ItemHandler<K extends ItemKindTag> = {
  erasable?: boolean;
  votable?: boolean;
  validate(
    value: KindValue<K>,
    points: PointsData | undefined,
    on: { ctx: Ctx; boardId: bigint }
  ): void;
  withText?(value: KindValue<K>, text: string): KindValue<K>;
};
