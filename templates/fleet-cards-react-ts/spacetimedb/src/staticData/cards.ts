import {
  ACTIONS,
  TARGETS,
  TRIGGER_TEXT,
  actionOf,
  targetOf,
} from '../abilities';
import {
  ActionCode,
  CardCode,
  TargetCode,
  TriggerCode,
  nameOf,
} from '../codes';
import type { Ability } from '../schema';
import { code, fail, list, oneOf, only, record, text, whole } from './parse';
import type { Kind } from './types';

type CardType = 'Ship' | 'Spell';

const PASSIVES = ['Shield', 'Charge'] as const;
const ROOM: Record<CardType, number> = { Ship: 66, Spell: 50 };

const SHIP_FIELDS = ['attack', 'hull', 'passives'];

export type CardFile = {
  id: CardCode;
  name: string;
  cost: number;
  abilities?: {
    trigger: TriggerCode;
    action: ActionCode;
    target?: TargetCode;
    amount: number;
  }[];
} & (
  | {
      type: 'Ship';
      attack: number;
      hull: number;
      passives?: (typeof PASSIVES)[number][];
    }
  | { type: 'Spell' }
);

function parseAbility(value: unknown, i: number): Ability {
  const name = `abilities[${i}]`;
  const row = only(record(value, name), name, [
    'trigger',
    'action',
    'target',
    'amount',
  ]);
  const trigger = code(row.trigger, `${name}.trigger`, TriggerCode);
  const action = code(row.action, `${name}.action`, ActionCode);
  const target =
    row.target === undefined
      ? undefined
      : code(row.target, `${name}.target`, TargetCode);
  const { side, shipsOnly } = ACTIONS[action];
  const actionName = nameOf(ActionCode, action);
  if (side === undefined && target !== undefined) {
    fail(`${name}: ${actionName} takes no target`);
  }
  if (side !== undefined && target === undefined) {
    fail(`${name}: ${actionName} needs a target`);
  }
  if (shipsOnly && target !== undefined && !TARGETS[target].ships) {
    fail(`${name}: ${actionName} needs a ship target`);
  }
  return {
    trigger,
    action,
    target,
    amount: whole(row.amount, `${name}.amount`, 1),
  };
}

function problemWith(type: CardType, abilities: Ability[]) {
  const aimed = abilities.filter(ability => targetOf(ability)?.chosen);
  const onSelf = abilities.filter(ability => targetOf(ability)?.self);
  if (type === 'Ship' && aimed.length > 0) {
    return 'only a spell can have a Chosen target';
  }
  if (aimed.length > 1) return 'a spell can have one Chosen target at most';
  if (type === 'Spell' && abilities.some(a => a.trigger !== TriggerCode.Play)) {
    return 'a spell only acts when it is played';
  }
  if (type === 'Spell' && onSelf.length > 0) {
    return 'a spell cannot act on Self';
  }
  if (onSelf.some(ability => ability.trigger === TriggerCode.Destroyed)) {
    return 'a destroyed ship cannot act on Self';
  }
  return undefined;
}

function textOf(type: CardType, abilities: Ability[]) {
  return abilities
    .map(ability => {
      const words = actionOf(ability).sentence(
        ability.amount,
        targetOf(ability)?.whom
      );
      return type === 'Spell'
        ? words[0]!.toUpperCase() + words.slice(1)
        : `${TRIGGER_TEXT[ability.trigger as TriggerCode]}: ${words}`;
    })
    .join('. ');
}

export const cards: Kind = {
  clear: ctx => ctx.db.cardDefinition.clear(),
  load(ctx, value) {
    const file = record(value, 'card');
    const id = code(file.id, 'id', CardCode, 65535);
    const used = ctx.db.cardDefinition.id.find(id);
    if (used) fail(`id ${nameOf(CardCode, id)} is also used by ${used.name}`);
    const type = oneOf(file.type, 'type', ['Ship', 'Spell'] as const);
    const ship = type === 'Ship';
    only(file, 'card', [
      'id',
      'name',
      'type',
      'cost',
      'abilities',
      ...(ship ? SHIP_FIELDS : []),
    ]);
    const passives = list(file.passives ?? [], 'passives').map(passive =>
      oneOf(passive, 'passives', PASSIVES)
    );
    const abilities = list(file.abilities ?? [], 'abilities').map(parseAbility);
    const problem = problemWith(type, abilities);
    if (problem) fail(problem);
    const cardText = textOf(type, abilities);
    if (cardText.length > ROOM[type]) {
      fail(`the text is longer than the ${ROOM[type]} letters that fit`);
    }
    const aimed = abilities.find(ability => targetOf(ability)?.chosen);
    ctx.db.cardDefinition.insert({
      id,
      name: text(file.name, 'name'),
      type: { tag: type },
      cost: whole(file.cost, 'cost'),
      attack: ship ? whole(file.attack, 'attack') : 0,
      hull: ship ? whole(file.hull, 'hull', 1) : 0,
      shield: passives.includes('Shield'),
      charge: passives.includes('Charge'),
      abilities,
      text: cardText,
      harm: abilities.some(a => actionOf(a).side === 'Enemy'),
      aim: { tag: aimed ? actionOf(aimed).side! : 'None' },
    });
  },
  check(ctx) {
    for (const table of [ctx.db.card, ctx.db.ship]) {
      for (const { definition_id } of table.iter()) {
        if (!ctx.db.cardDefinition.id.find(definition_id)) {
          fail(`card ${nameOf(CardCode, definition_id)} is in a game`);
        }
      }
    }
  },
};
