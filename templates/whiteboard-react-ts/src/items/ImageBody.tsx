import { useSession } from '../board/session.ts';
import type { Image } from '../module_bindings/types.ts';
import { useStore } from '../util/store.ts';
import type { BodyProps } from './types.ts';

// Image rows never change, so each id gets one object URL.
// shortcut: never revoked; the page keeps every picture it has shown.
const urls = new Map<bigint, string>();
const urlOf = (row: Image) => {
  let url = urls.get(row.id);
  if (!url) {
    url = URL.createObjectURL(new Blob([row.bytes], { type: row.mime }));
    urls.set(row.id, url);
  }
  return url;
};

export const ImageBody = ({ item }: BodyProps<'Image'>) => {
  const s = useSession();
  const row = useStore(s.data, d => d.images.get(item.kind.value.imageId));
  return row ? (
    <img className="picture" src={urlOf(row)} alt="" draggable={false} />
  ) : (
    <div className="picture loading" />
  );
};
