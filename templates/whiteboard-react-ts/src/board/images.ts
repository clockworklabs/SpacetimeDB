import { IMAGE_BYTES } from '../../spacetimedb/src/limits.ts';
import { IMAGE_SIZE } from '../config.ts';
import { legalBox, type Point } from './geometry.ts';
import type { Session } from './session.ts';

/** Longest side, in pixels, a stored image keeps. */
const MAX_PIXELS = 1600;
const QUALITIES = [0.85, 0.7, 0.5];
/** Images added at once beyond this are skipped. */
const AT_ONCE = 10;
const GAP = 24;

const encode = (canvas: HTMLCanvasElement, type: string, quality: number) =>
  new Promise<Blob | null>(resolve => canvas.toBlob(resolve, type, quality));

/** Re-encodes an image small enough to store, dropping its metadata. */
const shrink = async (file: Blob) => {
  const bitmap = await createImageBitmap(file);
  const { width, height } = bitmap;
  try {
    let type = 'image/webp';
    let scale = Math.min(1, MAX_PIXELS / Math.max(width, height));
    do {
      const canvas = document.createElement('canvas');
      canvas.width = Math.max(1, Math.round(width * scale));
      canvas.height = Math.max(1, Math.round(height * scale));
      canvas
        .getContext('2d')!
        .drawImage(bitmap, 0, 0, canvas.width, canvas.height);
      for (const quality of QUALITIES) {
        let blob = await encode(canvas, type, quality);
        // Browsers that can't write WebP give PNG, which ignores quality.
        if (blob && blob.type !== type) {
          type = 'image/jpeg';
          blob = await encode(canvas, type, quality);
        }
        if (blob && blob.size <= IMAGE_BYTES) return { blob, width, height };
      }
      scale /= 2;
    } while (Math.max(width, height) * scale >= 64);
  } finally {
    bitmap.close();
  }
  throw new Error('Image is too large');
};

/** Adds image files side by side, the first centered on `at`. */
export const addImageFiles = async (s: Session, files: File[], at: Point) => {
  let left: number | undefined;
  const images = files.filter(f => f.type.startsWith('image/'));
  for (const file of images.slice(0, AT_ONCE)) {
    try {
      const { blob, width, height } = await shrink(file);
      const fit = Math.min(1, IMAGE_SIZE / Math.max(width, height));
      const w = width * fit;
      const h = height * fit;
      left ??= at.x - w / 2;
      const box = legalBox({ x: left, y: at.y - h / 2, width: w, height: h });
      const bytes = new Uint8Array(await blob.arrayBuffer());
      if (!(await s.call('addImage', { ...box, mime: blob.type, bytes })))
        return;
      left = box.x + box.width + GAP;
    } catch (error) {
      s.ui.notify(
        error instanceof Error ? error.message : 'Could not read that image'
      );
      return;
    }
  }
};
