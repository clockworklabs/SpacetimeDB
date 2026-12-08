import { nextNote } from '../board/create.ts';
import { useSession } from '../board/session.ts';
import { ITEM_COLORS } from '../config.ts';
import { TextEditor } from './TextEditor.tsx';
import type { BodyProps } from './types.ts';

export const NoteBody = ({ item, editing }: BodyProps<'Note'>) => {
  const session = useSession();
  const { text } = item.kind.value;
  return (
    <div
      className="note"
      style={{ background: ITEM_COLORS[item.color]?.value }}
    >
      {editing ? (
        <TextEditor
          className="note-text"
          itemId={item.id}
          text={text}
          onTab={async below => {
            const row = session.data.get().items.get(item.id);
            if (row) await nextNote(session, row, below);
          }}
        />
      ) : (
        <p className="note-text">{text}</p>
      )}
    </div>
  );
};
