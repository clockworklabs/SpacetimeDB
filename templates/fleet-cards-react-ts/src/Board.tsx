import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from 'react';
import type { Timestamp } from 'spacetimedb';
import { AimArrow } from './AimArrow';
import { DeckPile, DraggedCard, HandCard, ShipUnit, ShipWreck } from './Cards';
import { Mothership } from './Mothership';
import type * as Types from './module_bindings/types';
import { IMPACT_MS } from './motion/animate';
import { PlayedCard } from './motion/PlayedCard';
import { useBoardMotion } from './motion/useBoardMotion';
import { useMoves } from './motion/useMoves';
import { useSentCards } from './motion/useSentCards';
import {
  aimOf,
  ENEMY_MOTHERSHIP,
  ENEMY_ZONE,
  MY_MOTHERSHIP,
  MY_ZONE,
  shipTarget,
  slotTarget,
  targetAt,
  targetOf,
  targetShipId,
  targetSlot,
  type Source,
} from './targeting';
import { useDrag } from './useDrag';
import { useTimeLeft } from './useTimeLeft';
import type { View } from './view';
// After the components' own stylesheets, so the board's rules for aiming
// come after the rules they change.
import './Board.css';

// The turn clock: a line that drains, and the seconds left of a turn that
// is `length` seconds long.
function TurnTimer({
  deadline,
  length,
}: {
  deadline: Timestamp;
  length: number;
}) {
  const timeLeft = useTimeLeft(deadline);
  const seconds = Math.ceil(timeLeft / 1000);
  const fraction = Math.min(1, timeLeft / (length * 1000));
  return (
    <span className={seconds <= 10 ? 'timer urgent' : 'timer'}>
      <span className="timer-track">
        <span
          className="timer-fill"
          style={{ transform: `scaleX(${fraction})` }}
        />
      </span>
      <span className="timer-value">{seconds}</span>
    </span>
  );
}

// A lane has `slots` slots. A ship keeps its slot for as long as it lives,
// so nothing in a lane ever changes place: a slot holds its ship, or an
// empty ring drawn by `empty`.
function Lane({
  slots,
  ships,
  ship,
  empty,
}: {
  slots: number;
  ships: Types.Ship[];
  ship: (ship: Types.Ship) => ReactNode;
  empty: (slot: number) => ReactNode;
}) {
  return (
    <div className="lane">
      {Array.from({ length: slots }, (_, slot) => {
        const here = ships.find(row => row.slot === slot);
        return here ? ship(here) : empty(slot);
      })}
    </div>
  );
}

// An empty slot in your own lane. While you hold a ship card it is a
// target: drop the card on it, or click it, and the ship lands there.
function EmptySlot({
  slot,
  targetable,
  aimed,
  onClick,
}: {
  slot: number;
  targetable: boolean;
  // A drag is over this slot and may be dropped on it.
  aimed: boolean;
  onClick: () => void;
}) {
  const classes = ['slot', targetable && 'targetable', aimed && 'aimed']
    .filter(Boolean)
    .join(' ');
  return (
    <button
      // Only named, and only reachable, while it is a target.
      aria-hidden={!targetable}
      aria-label={`Empty slot ${slot + 1}`}
      className={classes}
      data-target={slotTarget(slot)}
      disabled={!targetable}
      onClick={onClick}
      type="button"
    />
  );
}

type BoardProps = {
  game: Types.Game;
  rules: Types.RuleSet;
  // The board as it really is.
  live: View;
  hand: Types.HandCard[];
  // These resolve to whether the server accepted the move.
  onPlayCard: (cardId: bigint, slot: number) => Promise<boolean>;
  onCastSpell: (cardId: bigint, targetShipId?: bigint) => Promise<boolean>;
  onAttack: (shipId: bigint, targetShipId?: bigint) => Promise<boolean>;
  onEndTurn: () => void;
  // The result screen, once the game is over.
  result: ReactNode;
};

export function Board({
  game,
  rules,
  live,
  hand,
  onPlayCard,
  onCastSpell,
  onAttack,
  onEndTurn,
  result,
}: BoardProps) {
  const playing = game.phase.tag === 'Playing';
  const myTurn = playing && game.activeSeat === live.me.seatIndex;

  // What the board draws. While an enemy card is being held up, or an
  // attacker is on its way, that is the board as it was before the move:
  // see useMoves.
  const { steps, current, pending, landed, view } = useMoves(game.id, live);
  const { me, enemy, myShips, enemyShips } = view;
  // What you may aim at and what you may play are worked out from the real
  // board, not the one being drawn: a ship that your attack has already
  // destroyed is no longer a target, even before the blow is shown landing.
  const fleets = {
    myShips: live.myShips,
    enemyShips: live.enemyShips,
    hand,
    slots: rules.slots,
  };
  const board = useRef<HTMLElement>(null);
  const { wrecks, pops, locate } = useBoardMotion(
    board,
    view,
    hand,
    steps,
    landed,
    pending
  );

  // All the targeting state. You aim with the ship or spell card you armed
  // with a click, or with whatever you are dragging. Either way the move
  // ends in `act`: by a click on a target, or by a drop on one.
  const [armed, setArmed] = useState<Source>();
  const { sent, send, forget } = useSentCards(board);
  // The slot you last played a ship into, until the ship has arrived.
  const placing = useRef<number>();

  const act = (source: Source, target: string) => {
    setArmed(undefined);
    const shipId = targetShipId(target);
    if (source.kind === 'ship') {
      void onAttack(source.id, shipId);
      return;
    }
    const card = hand.find(row => row.id === source.id);
    if (!card) return;
    // A ship goes to the slot it was aimed at, and nowhere if it was not
    // aimed at a slot.
    const slot = targetSlot(target);
    if (card.kind.tag === 'Ship' && slot === undefined) return;
    if (slot !== undefined) placing.current = slot;
    // A spell that hits every enemy ship takes no target.
    send(
      card,
      slot !== undefined
        ? onPlayCard(card.id, slot)
        : card.aim.tag === 'None'
          ? onCastSpell(card.id)
          : onCastSpell(card.id, shipId)
    );
  };

  // The target at an element. A ship card anywhere over your lane, between
  // the rings or on one of your ships, is aimed at the empty slot nearest
  // to it: the one whose middle is closest to `x` across the window.
  const targetUnder = (
    element: Element | null,
    x: number,
    targets: Set<string>
  ) => {
    const direct = targetAt(element, targets);
    if (direct || !element?.closest('.zone.ally')) return direct;
    const middle = (ring: Element) => {
      const box = ring.getBoundingClientRect();
      return box.left + box.width / 2;
    };
    const rings = [
      ...(board.current?.querySelectorAll('.zone.ally .slot') ?? []),
    ].filter(ring => targets.has(ring.getAttribute('data-target')!));
    rings.sort((a, b) => Math.abs(middle(a) - x) - Math.abs(middle(b) - x));
    return rings[0]?.getAttribute('data-target') ?? undefined;
  };

  const { drag, press, cancel } = useDrag<Source>((source, element, x) => {
    if (!myTurn) return false;
    const target = targetUnder(element, x, aimOf(source, fleets).targets);
    if (target) act(source, target);
    return target !== undefined;
  });
  // A cancelled drag that is gliding home no longer aims at anything.
  const dragging = drag && !drag.returning ? drag : undefined;
  const source = myTurn ? (dragging?.source ?? armed) : undefined;
  const aim = source && aimOf(source, fleets);
  const canTarget = (target: string) => Boolean(aim?.targets.has(target));
  // The valid target the drag is over.
  const over =
    dragging && aim && targetUnder(dragging.over, dragging.x, aim.targets);
  const aimingWith = (kind: Source['kind'], id: bigint) =>
    source?.kind === kind && source.id === id;
  const toggle = (next: Source) =>
    setArmed(
      armed?.kind === next.kind && armed.id === next.id ? undefined : next
    );
  // A card with no single target is carried out of the hand, not aimed
  // with an arrow.
  const carried =
    drag?.source.kind === 'card' && !aimOf(drag.source, fleets).arrow
      ? hand.find(card => card.id === drag.source.id)
      : undefined;

  // The end of your turn drops whatever you were aiming.
  useEffect(() => {
    if (myTurn) return;
    setArmed(undefined);
    cancel();
  }, [myTurn, cancel]);

  // When your ship lands, the slot you clicked is gone: the ship has taken
  // its place. If the keyboard focus was on that slot it would fall back to
  // the page, so it is moved to the new ship. The ship cannot act yet, but
  // it stands where the focus was, and reading it says what landed.
  useEffect(() => {
    const ship = myShips.find(row => row.slot === placing.current);
    if (!ship) return;
    placing.current = undefined;
    if (document.activeElement && document.activeElement !== document.body) {
      return;
    }
    board.current
      ?.querySelector<HTMLElement>(`[data-target="${shipTarget(ship.id)}"]`)
      ?.focus();
  }, [myShips]);

  // Escape disarms. A drag listens for Escape itself.
  useEffect(() => {
    if (!armed) return;
    const disarm = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setArmed(undefined);
    };
    window.addEventListener('keydown', disarm);
    return () => window.removeEventListener('keydown', disarm);
  }, [armed]);

  // The card the enemy played, while it is being shown.
  const enemyCard =
    current && !current.mine && current.move.kind.tag === 'Card'
      ? { move: current.move, face: current.move.kind.value }
      : undefined;

  // Where on the screen a played card goes: the ship it became, or what it
  // acted on itself.
  const boxesHitBy = ({ kind, effects }: Types.Move) => {
    const targets =
      kind.tag === 'Card' && kind.value.shipId !== undefined
        ? [shipTarget(kind.value.shipId)]
        : effects
            .filter(effect => effect.sourceShipId === undefined)
            .map(effect =>
              targetOf(effect.shipId, effect.seatIndex === me.seatIndex)
            );
    return [...new Set(targets)].flatMap(target => locate(target) ?? []);
  };

  // A ship whose move you saw lands. One that was there when you opened the
  // page does not.
  const landing = (ship: Types.Ship) =>
    steps.some(
      ({ move: { kind } }) =>
        kind.tag === 'Card' && kind.value.shipId === ship.id
    );

  // A wreck is drawn inside its fleet's zone, so it takes the zone's colours.
  const wrecksOf = (enemySide: boolean) =>
    wrecks
      .filter(wreck => wreck.enemy === enemySide)
      .map(({ ship, box, delay }) => (
        <ShipWreck
          box={box}
          delay={delay}
          key={ship.id.toString()}
          ship={ship}
        />
      ));

  // The move that ends the game is shown before the game is over.
  const turnOwner =
    !playing && !current
      ? 'nobody'
      : game.activeSeat === me.seatIndex
        ? 'ally'
        : 'enemy';
  const boardClasses = ['board', aim?.harm && 'harm', dragging && 'dragging']
    .filter(Boolean)
    .join(' ');
  const zoneClasses = (side: 'ally' | 'enemy', target: string) =>
    [
      'zone',
      side,
      turnOwner === side && 'active',
      canTarget(target) && 'targetable',
      over === target && 'aimed',
    ]
      .filter(Boolean)
      .join(' ');

  return (
    <section
      className={boardClasses}
      ref={board}
      // A ship that is played lands when its card reaches its slot.
      style={{ '--impact': `${IMPACT_MS}ms` } as CSSProperties}
    >
      <Mothership
        seat={enemy}
        rules={rules}
        enemy
        // A card that is being shown has already left the hand.
        fan={enemy.handCount - (enemyCard && pending ? 1 : 0)}
        active={turnOwner === 'enemy'}
        target={ENEMY_MOTHERSHIP}
        targetable={canTarget(ENEMY_MOTHERSHIP)}
        aimed={over === ENEMY_MOTHERSHIP}
        onClick={() => source && act(source, ENEMY_MOTHERSHIP)}
      />
      <div
        className={zoneClasses('enemy', ENEMY_ZONE)}
        data-target={ENEMY_ZONE}
      >
        <Lane
          slots={rules.slots}
          ships={enemyShips}
          empty={slot => <span className="slot" key={`slot-${slot}`} />}
          ship={ship => {
            const target = shipTarget(ship.id);
            return (
              <ShipUnit
                key={ship.id.toString()}
                ship={ship}
                target={target}
                targetable={canTarget(target)}
                aimed={over === target}
                landing={landing(ship)}
                onClick={
                  source && canTarget(target)
                    ? () => act(source, target)
                    : undefined
                }
              />
            );
          }}
        />
        {wrecksOf(true)}
      </div>

      <div className={`turn-bar turn-${turnOwner}`}>
        {/* The key replays the turn-change animation on every new turn. */}
        <span className="turn-label" key={game.turn}>
          {turnOwner === 'nobody'
            ? 'Game over'
            : turnOwner === 'ally'
              ? 'Your turn'
              : `${enemy.name}'s turn`}
        </span>
        {playing ? (
          <TurnTimer deadline={game.deadline} length={rules.turnSeconds} />
        ) : (
          // The stopped clock keeps the clock's room, so nothing beside it
          // moves when the game ends.
          <span className="timer">
            <span className="timer-track" />
            <span className="timer-value">&nbsp;</span>
          </span>
        )}
        <button disabled={!myTurn} onClick={onEndTurn} type="button">
          End turn
        </button>
      </div>

      <div className={zoneClasses('ally', MY_ZONE)} data-target={MY_ZONE}>
        <Lane
          slots={rules.slots}
          ships={myShips}
          empty={slot => {
            const target = slotTarget(slot);
            return (
              <EmptySlot
                key={`slot-${slot}`}
                slot={slot}
                targetable={canTarget(target)}
                aimed={over === target}
                onClick={() => source && act(source, target)}
              />
            );
          }}
          ship={ship => {
            const target = shipTarget(ship.id);
            const attacker: Source = { kind: 'ship', id: ship.id };
            // By the real board: a ship whose attack is still being shown
            // has already made it. It is still drawn as ready until the
            // attack lands.
            const canAttack =
              myTurn &&
              live.myShips.some(row => row.id === ship.id && row.ready);
            return (
              <ShipUnit
                key={ship.id.toString()}
                ship={ship}
                target={target}
                ready={myTurn && ship.ready}
                selected={aimingWith('ship', ship.id)}
                targetable={canTarget(target)}
                aimed={over === target}
                landing={landing(ship)}
                // While you aim a repair, your ship is a target for it.
                // Otherwise a click arms the ship to attack.
                onClick={
                  source && canTarget(target)
                    ? () => act(source, target)
                    : canAttack
                      ? () => toggle(attacker)
                      : undefined
                }
                onPointerDown={canAttack ? press(attacker) : undefined}
              />
            );
          }}
        />
        {wrecksOf(false)}
      </div>

      <div className="deck">
        <Mothership
          seat={me}
          rules={rules}
          active={turnOwner === 'ally'}
          target={MY_MOTHERSHIP}
          targetable={canTarget(MY_MOTHERSHIP)}
          aimed={over === MY_MOTHERSHIP}
          onClick={() => source && act(source, MY_MOTHERSHIP)}
        />
        {/* The bays beside your hand: an empty one that keeps the hand
            centred, and your deck face down. Nothing can be dropped on
            them. */}
        <span className="bay" aria-hidden="true" />
        <div className="hand">
          {hand.map(card => {
            const isShip = card.kind.tag === 'Ship';
            const play: Source = { kind: 'card', id: card.id };
            const aimingWithCard = aimingWith('card', card.id);
            const playable =
              myTurn &&
              card.cost <= live.me.energy &&
              (!isShip || live.myShips.length < rules.slots);
            return (
              <HandCard
                key={card.id.toString()}
                card={card}
                playable={playable}
                armed={aimingWithCard}
                away={
                  sent.some(entry => entry.card.id === card.id) ||
                  card === carried
                }
                // A click picks the card up. A click on a target then plays
                // it: an empty slot for a ship, a ship or a mothership for
                // a spell. A spell with no target has the Cast button.
                onClick={() => toggle(play)}
                // A disabled button still gets pointer events, so a card
                // you cannot play must not start a drag.
                onPointerDown={playable ? press(play) : undefined}
                onCast={
                  aimingWithCard && !isShip && !dragging && aim && !aim.arrow
                    ? () => act(play, ENEMY_ZONE)
                    : undefined
                }
              />
            );
          })}
        </div>
        <span className="bay" aria-hidden="true">
          <DeckPile count={me.deckCount} />
        </span>
      </div>

      {dragging && aim?.arrow && (
        <AimArrow
          source={dragging.element}
          target={
            over ? dragging.over?.closest(`[data-target="${over}"]`) : undefined
          }
          pointer={{ x: dragging.x, y: dragging.y }}
        />
      )}
      {drag && carried && <DraggedCard card={carried} drag={drag} />}

      {/* Each card you played waits where you let go of it until the
          server has answered, then goes to its result. */}
      {sent.map(({ card, from }) => {
        const move = steps.find(
          ({ move: { kind } }) =>
            kind.tag === 'Card' && kind.value.cardId === card.id
        )?.move;
        return (
          <PlayedCard
            aim={() => (move ? boxesHitBy(move) : [])}
            at={from}
            card={card}
            key={card.id.toString()}
            mine
            onGone={() => forget(card.id)}
            resolved={Boolean(move)}
          />
        );
      })}
      {enemyCard && (
        <PlayedCard
          aim={() => boxesHitBy(enemyCard.move)}
          card={enemyCard.face}
          key={enemyCard.face.cardId.toString()}
          mine={false}
          resolved={!pending}
        />
      )}
      {pops.map(({ key, x, y, kind, amount, delay }) => (
        <span
          aria-hidden="true"
          className={`pop ${kind.toLowerCase()}`}
          key={key}
          style={{ left: x, top: y, animationDelay: `${delay}ms` }}
        >
          {kind === 'Damage'
            ? `-${amount}`
            : kind === 'Boost'
              ? `+${amount}/+${amount}`
              : `+${amount}`}
        </span>
      ))}
      {!current && result}
    </section>
  );
}
