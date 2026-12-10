import { SHAPE_SIZE } from '../config.ts';
import { dragBox } from './dragBox.ts';
import { ShapePreview } from './ShapePreview.tsx';
import type { Tool } from './types.ts';

export const shapeTool: Tool = {
  label: 'Shape',
  key: 'S',
  icon: 'M3 4h10v10H3zM12 16a4 4 0 1 0 8 0a4 4 0 1 0-8 0',
  cursor: 'crosshair',
  down: (s, { at }) =>
    dragBox(s, at, SHAPE_SIZE, box => {
      const { color, shape } = s.ui.get();
      return s.call('addShape', {
        ...box,
        color,
        shape: { tag: shape },
        text: '',
      });
    }),
  Preview: ShapePreview,
};
