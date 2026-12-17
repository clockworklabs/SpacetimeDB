import type { CSSProperties } from 'react';
import { ITEM_COLORS } from '../config.ts';
import { TextEditor } from './TextEditor.tsx';
import type { BodyProps } from './types.ts';

export const FrameBody = ({ item, editing }: BodyProps<'Frame'>) => {
  const { title } = item.kind.value;
  return (
    <div
      className="frame"
      style={{ '--frame': ITEM_COLORS[item.color]?.value } as CSSProperties}
    >
      <div className="frame-title">
        {editing ? (
          <TextEditor
            className="frame-title-text"
            itemId={item.id}
            text={title}
            title
          />
        ) : (
          <p className="frame-title-text">{title}</p>
        )}
      </div>
    </div>
  );
};
