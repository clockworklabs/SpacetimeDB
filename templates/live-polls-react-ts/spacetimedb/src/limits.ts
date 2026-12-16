export const CODE_PATTERN = /^[A-HJ-NP-Z2-9]{6}$/;
export const TITLE_LIMIT = 64;
export const PROMPT_LIMIT = 140;
export const OPTION_LIMIT = 60;
export const MAX_OPTIONS = 6;
export const MAX_DRAFTS = 20;
export const POLL_DURATIONS = [0, 10, 15, 30, 60, 90, 120];
export const QUESTION_LIMIT = 240;
export const MAX_QUESTIONS = 200;
export const ROOM_RETENTION_DAYS = 30;
export const ROOM_RETENTION_MICROS =
  BigInt(ROOM_RETENTION_DAYS) * 24n * 60n * 60n * 1_000_000n;
