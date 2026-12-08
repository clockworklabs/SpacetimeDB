import { addNote } from '../board/create.ts';
import { boxAround, legalBox } from '../board/geometry.ts';
import { NOTE_SIZE } from '../config.ts';
import type { Tool } from './types.ts';

export const noteTool: Tool = {
  label: 'Note',
  key: 'N',
  icon: 'M4 4h16v11l-5 5H4zM15 20v-5h5',
  cursor: 'copy',
  down(s, { at }) {
    void addNote(s, legalBox(boxAround(at, NOTE_SIZE)), s.ui.get().color);
    return undefined;
  },
};
