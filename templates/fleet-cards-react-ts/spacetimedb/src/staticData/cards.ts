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
import type { Ability, CardTypeTag } from '../schema';
import { code, fail, list, oneOf, only, record, text, whole } from './parse';
import type { Kind } from './types';

const PASSIVES = ['Shield', 'Charge'] as const;
// The most letters that fit on the client's card.
const MAX_NAME_LENGTH = 30;
// A ship's text starts with its passives, as in "Shield. Turn start: ...".
const MAX_TEXT_LENGTH = 66;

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
  if (shipsOnly && target !== undefined && !TARGETS[target].shipsOnly) {
    fail(`${name}: ${actionName} needs a ship target`);
  }
  const targetSide = target === undefined ? undefined : TARGETS[target].side;
  if (targetSide !== undefined && targetSide !== side) {
    fail(`${name}: ${actionName} cannot target ${nameOf(TargetCode, target!)}`);
  }
  return {
    trigger,
    action,
    target,
    amount: whole(row.amount, `${name}.amount`, 1),
  };
}

function problemWith(type: CardTypeTag, abilities: Ability[]) {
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

function textOf(type: CardTypeTag, abilities: Ability[]) {
  return abilities
    .map(ability => {
      const words = actionOf(ability).text(
        ability.amount,
        targetOf(ability)?.text
      );
      return type === 'Spell'
        ? words[0]!.toUpperCase() + words.slice(1)
        : `${TRIGGER_TEXT[ability.trigger as TriggerCode]}: ${words}`;
    })
    .join('. ');
}

export const cards: Kind = {
  clear(ctx) {
    const staged = new Set(
      [...ctx.db.stagedData.kind.filter('cards')].map(file => {
        // load reports a bad file with its name.
        try {
          return JSON.parse(file.json)?.id;
        } catch {
          return undefined;
        }
      })
    );
    for (const { id } of ctx.db.cardDefinition.iter()) {
      if (staged.has(id)) continue;
      const inGame =
        !ctx.db.card.definitionId.filter(id).next().done ||
        !ctx.db.ship.definitionId.filter(id).next().done;
      if (inGame) fail(`card ${nameOf(CardCode, id)} is in a game`);
    }
    ctx.db.cardDefinition.clear();
  },
  load(ctx, value) {
    const file = record(value, 'card');
    const id = code(file.id, 'id', CardCode, 65535);
    const used = ctx.db.cardDefinition.id.find(id);
    if (used) fail(`id ${nameOf(CardCode, id)} is also used by ${used.name}`);
    const name = text(file.name, 'name');
    if (name.length > MAX_NAME_LENGTH) {
      fail(`the name is longer than the ${MAX_NAME_LENGTH} letters that fit`);
    }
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
    const written = [...passives, cardText].filter(Boolean).join('. ');
    if (written.length > MAX_TEXT_LENGTH) {
      fail(`the text is longer than the ${MAX_TEXT_LENGTH} letters that fit`);
    }
    const aimed = abilities.find(ability => targetOf(ability)?.chosen);
    ctx.db.cardDefinition.insert({
      id,
      name,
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
};
