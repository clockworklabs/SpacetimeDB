import { CardCode, DeckCode } from '../../spacetimedb/src/codes.ts';
import type { DeckFile } from '../../spacetimedb/src/staticData/decks.ts';

export default {
  id: DeckCode.Starter,
  cards: [
    { card: CardCode.ScrapDrone, copies: 2 },
    { card: CardCode.LaserScout, copies: 2 },
    { card: CardCode.ShotgunCorvette, copies: 2 },
    { card: CardCode.ShieldTender, copies: 2 },
    { card: CardCode.MissileFrigate, copies: 2 },
    { card: CardCode.Sniper, copies: 2 },
    { card: CardCode.ArmoredCruiser, copies: 2 },
    { card: CardCode.Bomber, copies: 2 },
    { card: CardCode.RepairDrones, copies: 2 },
    { card: CardCode.MissileStrike, copies: 2 },
    { card: CardCode.FlakBurst, copies: 2 },
  ],
} satisfies DeckFile;
