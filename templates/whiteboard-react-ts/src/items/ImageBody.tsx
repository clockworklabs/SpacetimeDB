import { useSession } from '../board/session.ts';
import { useStore } from '../util/store.ts';
import type { BodyProps } from './types.ts';

export const ImageBody = ({ item }: BodyProps<'Image'>) => {
  const s = useSession();
  const row = useStore(s.data, d => d.images.get(item.kind.value.imageId));
  return row ? (
    <img className="picture" src={s.imageUrl(row)} alt="" draggable={false} />
  ) : (
    <div className="picture loading" />
  );
};
