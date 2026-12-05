import { DeckCode } from '../src/codes.ts';
import type { RulesFile } from '../src/staticData/rules.ts';

export default {
  deck: DeckCode.Starter,
  mothershipHull: 20,
  maxEnergy: 8,
  startingHand: 3,
  maxHand: 7,
  slots: 5,
  holoOneIn: 10,
  maxMissedTurns: 2,
  turnSeconds: 45,
  cleanupSeconds: 60,
  botJoinSeconds: 5,
  botThinkSeconds: 1.2,
  botMoveSeconds: 1.6,
} satisfies RulesFile;
