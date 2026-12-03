import { DeckCode } from '../src/codes.ts';
import type { RulesFile } from '../src/staticData/rules.ts';

export default {
  deck: DeckCode.Starter,
  mothership_hull: 20,
  max_energy: 8,
  starting_hand: 3,
  max_hand: 7,
  slots: 5,
  holo_one_in: 10,
  max_missed_turns: 2,
  turn_seconds: 45,
  cleanup_seconds: 60,
  bot_join_seconds: 5,
  bot_think_seconds: 1.2,
  bot_move_seconds: 1.6,
} satisfies RulesFile;
