import { ICONS } from '../chrome/Icon.tsx';
import { FRAME_SIZE } from '../config.ts';
import { dragBox } from './dragBox.ts';
import { FramePreview } from './FramePreview.tsx';
import type { Tool } from './types.ts';

export const frameTool: Tool = {
  label: 'Frame',
  key: 'F',
  icon: ICONS.frame,
  cursor: 'crosshair',
  down: (s, { at }) =>
    dragBox(s, at, FRAME_SIZE, box =>
      s.call('addFrame', {
        ...box,
        color: s.ui.get().color,
        title: '',
        column: s.ui.get().column,
      })
    ),
  Preview: FramePreview,
};
