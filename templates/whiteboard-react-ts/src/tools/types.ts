import type { ComponentType } from 'react';
import type { Handle, Point } from '../board/geometry.ts';
import type { Session } from '../board/session.ts';

/** What the pointer went down on. */
export type Target =
  | { kind: 'item'; id: bigint }
  | { kind: 'handle'; handle: Handle }
  | { kind: 'link'; id: bigint }
  | { kind: 'empty' };

export type ToolEvent = {
  /** Board units. */
  at: Point;
  e: PointerEvent;
  target: Target;
  /** Board units for any client position, such as coalesced events. */
  toBoard(client: { clientX: number; clientY: number }): Point;
};

/** A press in progress. Each move or release gets the same event shape. */
export type Gesture = {
  move(ev: ToolEvent): void;
  up(ev: ToolEvent): void;
  cancel(): void;
};

export type Tool = {
  label: string;
  key: string;
  /** SVG path for the 24px icon. */
  icon: string;
  cursor: string;
  /** Starts a gesture, or returns undefined when the press is done at once. */
  down(s: Session, ev: ToolEvent): Gesture | undefined;
  /** Draws the press in progress from the draft, in board units. */
  Preview?: ComponentType;
};
