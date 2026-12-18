// Tables store these numbers, so a code never changes once used. 0 is never a code.

export const CardCode = {
  ScrapDrone: 1,
  LaserScout: 2,
  ShotgunCorvette: 3,
  ShieldTender: 4,
  MissileFrigate: 5,
  Sniper: 6,
  ArmoredCruiser: 7,
  Bomber: 8,
  MissileStrike: 9,
  FlakBurst: 10,
  RepairDrones: 11,
} as const;
export type CardCode = (typeof CardCode)[keyof typeof CardCode];

export const DeckCode = {
  Starter: 1,
} as const;
export type DeckCode = (typeof DeckCode)[keyof typeof DeckCode];

export const TriggerCode = {
  Play: 1,
  Destroyed: 2,
  TurnStart: 3,
  TurnEnd: 4,
} as const;
export type TriggerCode = (typeof TriggerCode)[keyof typeof TriggerCode];

export const ActionCode = {
  Damage: 1,
  Repair: 2,
  Boost: 3,
  Draw: 4,
} as const;
export type ActionCode = (typeof ActionCode)[keyof typeof ActionCode];

export const TargetCode = {
  Chosen: 1,
  EnemyShips: 2,
  FriendlyShips: 3,
  RandomEnemy: 4,
  MyMothership: 5,
  Self: 6,
} as const;
export type TargetCode = (typeof TargetCode)[keyof typeof TargetCode];

export const nameOf = (codes: Record<string, number>, code: number) =>
  Object.keys(codes).find(name => codes[name] === code) ?? String(code);
