// Durations are microseconds.
const MILLI = 1_000n;
const SECOND = 1_000n * MILLI;
const MINUTE = 60n * SECOND;
const DAY = 24n * 60n * MINUTE;

export const CODE_PATTERN = /^[2-9A-HJKMNP-Z]{8}$/;
export const NAME_LENGTH = 24;
export const TEXT_LENGTH = 2_000;
export const BUBBLE_LENGTH = 80;

export const ITEM_COLORS = 6;
export const PERSON_COLORS = 6;
export const THICKNESSES = [3, 8];
export const REACTIONS = 6;

export const COORD_LIMIT = 1_000_000;
export const MIN_SIZE = 8;
export const MAX_SIZE = 4_000;

export const PEOPLE_PER_BOARD = 50;
export const ITEMS_PER_BOARD = 5_000;
export const LINKS_PER_BOARD = 5_000;
export const POINTS_PER_BOARD = 500_000;
export const POINTS_PER_STROKE = 4_000;
export const INK_POINTS_PER_TAB = 4_000;
export const ITEMS_PER_CHANGE = 500;
export const POINTS_PER_PASTE = 50_000;

export const HISTORY_RECORDS = 100;
export const HISTORY_BYTES = 1_000_000;
export const MERGE_WINDOW = 1_500n * MILLI;

export const CHAT_INTERVAL = 200n * MILLI;
export const REACTION_INTERVAL = 150n * MILLI;

export const IDLE_TIME = 10n * MINUTE;
export const BOARD_IDLE_TIME = 30n * DAY;
export const ACTIVITY_RESOLUTION = 30n * SECOND;
export const SWEEP_INTERVAL = MINUTE;
export const BOARDS_PER_SWEEP = 20;
export const DUPLICATE_OFFSET = 24;
