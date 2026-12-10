// Durations are microseconds.
const MILLI = 1_000n;
const SECOND = 1_000n * MILLI;
const MINUTE = 60n * SECOND;
const DAY = 24n * 60n * MINUTE;

export const CODE_PATTERN = /^[2-9A-HJKMNP-Z]{8}$/;
export const NAME_LENGTH = 24;
export const TEXT_LENGTH = 2_000;
export const TITLE_LENGTH = 80;
export const BUBBLE_LENGTH = 80;

export const ITEM_COLORS = 6;
export const PERSON_COLORS = 6;
export const THICKNESSES = [3, 8];
export const REACTIONS = 6;
export const STICKERS = 8;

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
export const IMAGE_BYTES = 1_000_000;
export const IMAGE_BYTES_PER_BOARD = 10_000_000;
export const IMAGES_PER_BOARD = 200;
export const IMAGE_TYPES = [
  'image/png',
  'image/jpeg',
  'image/webp',
  'image/gif',
];

export const HISTORY_RECORDS = 100;
export const HISTORY_BYTES = 1_000_000;
export const MERGE_WINDOW = 1_500n * MILLI;

export const CHAT_INTERVAL = 200n * MILLI;
export const REACTION_INTERVAL = 150n * MILLI;

export const IDLE_TIME = 10n * MINUTE;
export const BOARD_IDLE_TIME = 30n * DAY;
export const EMPTY_BOARD_TIME = 7n * DAY;
export const PLAYER_IDLE_TIME = 30n * DAY;
export const BOARD_CREATE_INTERVAL = 10n * SECOND;
export const ACTIVITY_RESOLUTION = 30n * SECOND;
export const SWEEP_INTERVAL = MINUTE;
export const TABS_PER_SWEEP = 50;
export const PLAYERS_PER_SWEEP = 100;
// Row budget per sweep: one per expired board, plus the items, arrows and
// images of each it deletes. The last board may overshoot it.
export const BOARD_ROWS_PER_SWEEP = 20_000;
export const IMAGE_BYTES_PER_SWEEP = 50_000_000;
export const DUPLICATE_OFFSET = 24;
export const TIMER_LONGEST = 60n * MINUTE;
export const TIMER_STEP = MINUTE;
export const VOTES_EACH = 10;
