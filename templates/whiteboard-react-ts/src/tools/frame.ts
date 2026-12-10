import { FRAME_SIZE } from '../config.ts';
import { dragBox } from './dragBox.ts';
import { FramePreview } from './FramePreview.tsx';
import type { Tool } from './types.ts';

export const frameTool: Tool = {
  label: 'Frame',
  key: 'F',
  icon: 'M7 3v18M17 3v18M3 7h18M3 17h18',
  cursor: 'crosshair',
  down: (s, { at }) =>
    dragBox(s, at, FRAME_SIZE, box =>
      s.call('addFrame', { ...box, color: s.ui.get().color, title: '' })
    ),
  Preview: FramePreview,
};
