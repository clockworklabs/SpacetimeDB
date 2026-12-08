import { ITEM_COLORS } from '../config.ts';
import { TextEditor } from './TextEditor.tsx';
import type { BodyProps } from './types.ts';

export const ShapeBody = ({ item, editing }: BodyProps<'Shape'>) => {
  const { shape, text } = item.kind.value;
  const color = ITEM_COLORS[item.color]?.value;
  return (
    <div
      className={`shape shape-${shape.tag.toLowerCase()}`}
      style={{
        borderColor: color,
        background: `color-mix(in srgb, ${color} 10%, transparent)`,
      }}
    >
      {editing ? (
        <TextEditor className="shape-text" itemId={item.id} text={text} />
      ) : (
        <p className="shape-text">{text}</p>
      )}
    </div>
  );
};
