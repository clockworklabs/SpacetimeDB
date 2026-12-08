/** Item colors, indexed by `item.color`. */
export const ITEM_COLORS = [
  { name: 'Butter', value: '#fbdc8e' },
  { name: 'Mint', value: '#a6f3c6' },
  { name: 'Sky', value: '#9fe3fb' },
  { name: 'Peach', value: '#ffc2c2' },
  { name: 'Lilac', value: '#d3c4ff' },
  { name: 'Paper', value: '#e6e9f0' },
] as const;

/** Person colors, indexed by `presence.color`. Green is kept for "me". */
export const PERSON_COLORS = [
  '#02befa',
  '#00ccb4',
  '#a98bff',
  '#ff9e5e',
  '#ff7ad9',
  '#e8c547',
] as const;

export const ME_COLOR = '#4cf490';

/** Indexed by the `React` pointer action. */
export const REACTIONS = [
  { emoji: '👍', name: 'Thumbs up' },
  { emoji: '❤️', name: 'Heart' },
  { emoji: '🔥', name: 'Fire' },
  { emoji: '😂', name: 'Laugh' },
  { emoji: '👏', name: 'Clap' },
  { emoji: '❓', name: 'Question' },
] as const;

/** Pen widths in board units; `icon` is the stroke width of the button icon. */
export const THICKNESSES = [
  { value: 3, name: 'Thin line', icon: 1.5 },
  { value: 8, name: 'Thick line', icon: 3.5 },
] as const;

export const NOTE_SIZE = { width: 168, height: 140 };
export const SHAPE_SIZE = { width: 220, height: 130 };

/** How long a chat bubble shows. Its sender then clears it, so newcomers don't see it. */
export const BUBBLE_MS = 6000;
