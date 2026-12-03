import {
  ACTIONS,
  TARGETS,
  TRIGGERS,
  targetOf,
  type Trigger,
} from '../abilities';
import type { Ability } from '../schema';
import { fail, list, oneOf, only, record, text, whole } from './parse';
import type { Kind } from './types';

type CardKind = 'Ship' | 'Spell';

const KEYWORDS = ['Shield', 'Charge'] as const;
const ROOM: Record<CardKind, number> = { Ship: 66, Spell: 50 };

function parseAbility(value: unknown, i: number): Ability {
  const name = `abilities[${i}]`;
  const row = only(record(value, name), name, [
    'trigger',
    'action',
    'target',
    'amount',
  ]);
  const trigger = oneOf(row.trigger, `${name}.trigger`, Object.keys(TRIGGERS));
  const action = oneOf(row.action, `${name}.action`, Object.keys(ACTIONS));
  const target =
    row.target === undefined
      ? undefined
      : oneOf(row.target, `${name}.target`, Object.keys(TARGETS));
  if (ACTIONS[action]!.side === undefined && target !== undefined) {
    fail(`${name}: ${action} takes no target`);
  }
  if (ACTIONS[action]!.side !== undefined && target === undefined) {
    fail(`${name}: ${action} needs a target`);
  }
  if (ACTIONS[action]!.shipsOnly && target && !TARGETS[target]!.ships) {
    fail(`${name}: ${action} needs a ship target`);
  }
  return {
    trigger,
    action,
    target,
    amount: whole(row.amount, `${name}.amount`, 1),
  };
}

function problemWith(kind: CardKind, abilities: Ability[]) {
  const aimed = abilities.filter(ability => targetOf(ability)?.chosen);
  const onSelf = abilities.filter(ability => targetOf(ability)?.self);
  if (kind === 'Ship' && aimed.length > 0) {
    return 'only a spell can have a Chosen target';
  }
  if (aimed.length > 1) return 'a spell can have one Chosen target at most';
  if (kind === 'Spell' && abilities.some(a => a.trigger !== 'Play')) {
    return 'a spell only acts when it is played';
  }
  if (kind === 'Spell' && onSelf.length > 0) {
    return 'a spell cannot act on Self';
  }
  if (onSelf.some(ability => ability.trigger === 'Destroyed')) {
    return 'a destroyed ship cannot act on Self';
  }
  return undefined;
}

function textOf(kind: CardKind, abilities: Ability[]) {
  return abilities
    .map(ability => {
      const words = ACTIONS[ability.action]!.sentence(
        ability.amount,
        targetOf(ability)?.whom
      );
      return kind === 'Spell'
        ? words[0]!.toUpperCase() + words.slice(1)
        : `${TRIGGERS[ability.trigger as Trigger]}: ${words}`;
    })
    .join('. ');
}

export const cards: Kind = {
  clear: ctx => ctx.db.cardDefinition.clear(),
  load(ctx, id, value) {
    const file = only(record(value, 'card'), 'card', [
      'name',
      'kind',
      'cost',
      'attack',
      'hull',
      'keywords',
      'abilities',
    ]);
    const kind = oneOf(file.kind, 'kind', ['Ship', 'Spell'] as const);
    const ship = kind === 'Ship';
    const keywords = list(file.keywords ?? [], 'keywords').map(keyword =>
      oneOf(keyword, 'keywords', KEYWORDS)
    );
    const abilities = list(file.abilities ?? [], 'abilities').map(parseAbility);
    const problem = problemWith(kind, abilities);
    if (problem) fail(problem);
    const cardText = textOf(kind, abilities);
    if (cardText.length > ROOM[kind]) {
      fail(`the text is longer than the ${ROOM[kind]} letters that fit`);
    }
    const aimed = abilities.find(ability => targetOf(ability)?.chosen);
    ctx.db.cardDefinition.insert({
      id,
      name: text(file.name, 'name'),
      kind: { tag: kind },
      cost: whole(file.cost, 'cost'),
      attack: ship ? whole(file.attack, 'attack') : 0,
      hull: ship ? whole(file.hull, 'hull', 1) : 0,
      shield: keywords.includes('Shield'),
      charge: keywords.includes('Charge'),
      abilities,
      text: cardText,
      harm: abilities.some(a => ACTIONS[a.action]!.side === 'Enemy'),
      aim: { tag: aimed ? ACTIONS[aimed.action]!.side! : 'None' },
    });
  },
  check(ctx) {
    for (const table of [ctx.db.card, ctx.db.ship]) {
      for (const { definition_id } of table.iter()) {
        if (!ctx.db.cardDefinition.id.find(definition_id)) {
          fail(`cards/${definition_id} is in a game`);
        }
      }
    }
  },
};
