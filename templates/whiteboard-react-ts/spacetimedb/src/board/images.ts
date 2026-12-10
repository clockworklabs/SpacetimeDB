import { SenderError } from 'spacetimedb/server';
import {
  IMAGE_BYTES,
  IMAGE_BYTES_PER_BOARD,
  IMAGE_TYPES,
  IMAGES_PER_BOARD,
} from '../limits';
import type { Ctx } from '../schema';

const fits = (usage: { images: number; imageBytes: number }, size: number) =>
  usage.images < IMAGES_PER_BOARD &&
  usage.imageBytes + size <= IMAGE_BYTES_PER_BOARD;

/** Stores a picture on the board, making room from pictures no item uses. */
export const storeImage = (
  ctx: Ctx,
  boardId: bigint,
  mime: string,
  bytes: Uint8Array
) => {
  if (!IMAGE_TYPES.includes(mime))
    throw new SenderError('Unsupported image type');
  if (!bytes.length) throw new SenderError('Image is empty');
  if (bytes.length > IMAGE_BYTES) throw new SenderError('Image is too large');
  let usage = ctx.db.boardUsage.boardId.find(boardId)!;
  if (!fits(usage, bytes.length)) {
    const used = new Set<bigint>();
    for (const item of ctx.db.item.boardId.filter(boardId))
      if (item.kind.tag === 'Image') used.add(item.kind.value.imageId);
    const unused: { id: bigint; size: number }[] = [];
    for (const row of ctx.db.image.boardId.filter(boardId))
      if (!used.has(row.id))
        unused.push({ id: row.id, size: row.bytes.length });
    let { images, imageBytes } = usage;
    for (const { id, size } of unused) {
      ctx.db.image.id.delete(id);
      images--;
      imageBytes -= size;
    }
    usage = { ...usage, images, imageBytes };
    if (!fits(usage, bytes.length))
      throw new SenderError('Board has too many images');
  }
  ctx.db.boardUsage.boardId.update({
    ...usage,
    images: usage.images + 1,
    imageBytes: usage.imageBytes + bytes.length,
  });
  return ctx.db.image.insert({ id: 0n, boardId, mime, bytes }).id;
};
