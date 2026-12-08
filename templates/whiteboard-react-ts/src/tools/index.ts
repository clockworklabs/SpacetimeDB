import { arrowTool } from './arrow.ts';
import { eraserTool } from './eraser.ts';
import { laserTool } from './laser.ts';
import { noteTool } from './note.ts';
import { penTool } from './pen.ts';
import { selectTool } from './select.ts';
import { shapeTool } from './shape.ts';
import type { Tool } from './types.ts';

/** In toolbar order. */
export const TOOLS = {
  select: selectTool,
  note: noteTool,
  shape: shapeTool,
  pen: penTool,
  eraser: eraserTool,
  arrow: arrowTool,
  laser: laserTool,
} satisfies Record<string, Tool>;

export type ToolId = keyof typeof TOOLS;
