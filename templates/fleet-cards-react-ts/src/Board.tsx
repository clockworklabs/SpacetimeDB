import { useEffect, useRef, useState, type ReactNode } from 'react';
import type { Timestamp } from 'spacetimedb';
import { AimArrow } from './AimArrow';
import './Board.css';
import { MothershipArt } from './art/Motherships';
import { DeckPile, DraggedCard, HandCard, ShipUnit, ShipWreck } from './Cards';
import { Mothership } from './Mothership';
import { useLater, type Box } from './motion';
import { PlayedCard } from './PlayedCard';
import type * as Types from './module_bindings/types';
import {
  aimOf,
  ENEMY_MOTHERSHIP,
  ENEMY_ZONE,
  MY_MOTHERSHIP,
  MY_ZONE,
  shipTarget,
  SLOTS,
  slotTarget,
  targetAt,
  targetShipId,
  targetSlot,
  type Source,
} from './targeting';
import { useBoardMotion } from './useBoardMotion';
import { useDrag } from './useDrag';
import { usePlays, type Showing } from './usePlays';
import { useTimeLeft } from './useTimeLeft';

// This matches the constant at the top of spacetimedb/src/index.ts.
const TURN_SECONDS = 45;
// How long one of your own cards is given to fly to its result and fade,
// counting a moment it may have to wait for an attack of yours to land.
const SEND_OFF_MS = 1000;

// The turn clock: a line that drains, and the seconds left.
function TurnTimer({ deadline }: { deadline: Timestamp }) {
  const timeLeft = useTimeLeft(deadline);
  const seconds = Math.ceil(timeLeft / 1000);
  const fraction = Math.min(1, timeLeft / (TURN_SECONDS * 1000));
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

// A lane has five slots. A ship keeps its slot for as long as it lives, so
// nothing in a lane ever changes place: a slot holds its ship, or an empty
// ring drawn by `empty`.
function Lane({
  ships,
  ship,
  empty,
}: {
  ships: Types.Ship[];
  ship: (ship: Types.Ship) => ReactNode;
  empty: (slot: number) => ReactNode;
}) {
  return (
    <div className="lane">
      {Array.from({ length: SLOTS }, (_, slot) => {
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

type Point = { x: number; y: number };

// Where the aim arrow starts: under the card you aim with, or under the
// ring of the ship. It is measured on every frame, because a card
// you pick up rises out of the hand.
function aimStart(pressed: HTMLElement) {
  return (
    pressed.querySelector('.unit-ring') ?? pressed
  ).getBoundingClientRect();
}

// Where the aim arrow ends. Over a target framed by a square of brackets
// (a ship's drawing, or a mothership's core on a wide screen), the arrow
// snaps to the middle of that square, wherever on the target the pointer
// is, and stops at its edge. Otherwise it ends at the pointer.
function aimEnd(target: Element | null | undefined, pointer: Point) {
  const box = target
    ?.querySelector('.unit-art, .hull-core')
    ?.getBoundingClientRect();
  // A narrow screen hides your mothership's core, and stretches the
  // enemy's across its whole hull, so neither frames a square there.
  if (!box || box.width === 0 || box.width > box.height * 1.5) {
    return { to: pointer };
  }
  return {
    to: { x: box.left + box.width / 2, y: box.top + box.height / 2 },
    ringRadius: box.width / 2,
  };
}

type BoardProps = {
  game: Types.Game;
  me: Types.Seat;
  enemy: Types.Seat;
  myShips: Types.Ship[];
  enemyShips: Types.Ship[];
  hand: Types.HandCard[];
  // Every card played and every attack made in this game, or undefined
  // until they have loaded.
  plays: Types.Played[] | undefined;
  attacks: Types.Combat[] | undefined;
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
  hand,
  plays,
  attacks,
  onPlayCard,
  onCastSpell,
  onAttack,
  onEndTurn,
  result,
  ...live
}: BoardProps) {
  const playing = game.phase.tag === 'Playing';
  const myTurn = playing && game.activeSeat === live.me.seatIndex;
  const finished = game.phase.tag === 'Finished';

  // What the board draws. While an enemy card is being held up, or an
  // attacker is on its way, that is the board as it was before the move:
  // see usePlays.
  const { view, showing, strike, busy } = usePlays(
    plays,
    attacks,
    {
      me: live.me,
      enemy: live.enemy,
      myShips: live.myShips,
      enemyShips: live.enemyShips,
      activeSeat: game.activeSeat,
    },
    myTurn,
    finished
  );
  const { me, enemy, myShips, enemyShips } = view;
  // What you may aim at and what you may play are worked out from the real
  // board, not the one being drawn: a ship that your attack has already
  // destroyed is no longer a target, even before the blow is shown landing.
  const fleets = { myShips: live.myShips, enemyShips: live.enemyShips, hand };
  const board = useRef<HTMLElement>(null);
  const { wrecks, pops, locate } = useBoardMotion(board, view, hand, strike);

  // All the targeting state. You aim with the ship or spell card you armed
  // with a click, or with whatever you are dragging. Either way the move
  // ends in `act`: by a click on a target, or by a drop on one.
  const [armed, setArmed] = useState<Source>();
  // The cards you have played that are still to be seen off, and where on
  // the screen each was when you played it. A card stays out of the hand
  // from the moment you play it, and is drawn where it was instead.
  const [sent, setSent] = useState<
    { card: Types.HandCard; from: Box; accepted: boolean }[]
  >([]);
  const later = useLater();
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
    const answer =
      slot !== undefined
        ? onPlayCard(card.id, slot)
        : card.kind.tag === 'DamageAll'
          ? onCastSpell(card.id)
          : onCastSpell(card.id, shipId);
    // The card you were carrying, or else the card in your hand.
    const from = (
      board.current?.querySelector('.dragged-card') ??
      board.current?.querySelector(`[data-slide="card:${card.id}"] .hand-card`)
    )?.getBoundingClientRect();
    if (!from) return;
    setSent(all => [...all, { card, from, accepted: false }]);
    const forget = () =>
      setSent(all => all.filter(entry => entry.card.id !== card.id));
    void answer.then(ok => {
      // A card the server refused goes back into the hand.
      if (!ok) return forget();
      setSent(all =>
        all.map(entry =>
          entry.card.id === card.id ? { ...entry, accepted: true } : entry
        )
      );
      // The card needs a moment more to fly to its result.
      later(forget, SEND_OFF_MS);
    });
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

  // Where on the screen a played card lands: the ship it became, or
  // whatever a spell hit. A spell with no target ship hits a mothership,
  // and Flak hits every ship the other side had.
  const boxesHitBy = ({ play, mine, before }: Showing) => {
    const kind = play.kind.tag;
    const targets =
      kind === 'DamageAll'
        ? (mine ? before.enemyShips : before.myShips).map(ship =>
            shipTarget(ship.id)
          )
        : play.targetShipId !== undefined
          ? [shipTarget(play.targetShipId)]
          : [(kind === 'Repair') === mine ? MY_MOTHERSHIP : ENEMY_MOTHERSHIP];
    return targets.flatMap(target => locate(target) ?? []);
  };

  // The row in `played` for one of the cards you sent. A row does not say
  // which card in your hand it was, but the server answers in the order
  // the cards were sent. So the cards it has accepted and your rows being
  // shown are paired off from the newest back: the last with the last.
  // Nothing is counted, so a row from elsewhere, such as a second tab, can
  // put the pairing out for a moment but never for good.
  const playOf = (card: Types.HandCard) => {
    const mine = showing.filter(entry => entry.mine);
    const acceptedCards = sent.filter(entry => entry.accepted);
    const fromEnd =
      acceptedCards.length -
      acceptedCards.findIndex(entry => entry.card.id === card.id);
    return fromEnd > acceptedCards.length
      ? undefined
      : mine[mine.length - fromEnd];
  };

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

  // An attack has already arrived when its damage shows, so the flash of
  // its hit must not wait. The board is marked for as long as that flash
  // can last, which is a little longer than the attack is being shown.
  const [striking, setStriking] = useState(false);
  const attacking = strike !== undefined;
  useEffect(() => {
    if (attacking) return setStriking(true);
    const timer = window.setTimeout(() => setStriking(false), 700);
    return () => window.clearTimeout(timer);
  }, [attacking]);

  const turnOwner = !playing ? 'nobody' : myTurn ? 'ally' : 'enemy';
  const boardClasses = [
    'board',
    aim?.harm && 'harm',
    dragging && 'dragging',
    striking && 'striking',
  ]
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
    <section className={boardClasses} ref={board}>
      <Mothership
        seat={enemy}
        enemy
        // A card that is being shown has already left the hand.
        fan={
          enemy.handCount -
          showing.filter(entry => !entry.mine && !entry.resolved).length
        }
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
          {playing
            ? myTurn
              ? 'Your turn'
              : `${enemy.name}'s turn`
            : 'Game over'}
        </span>
        {playing ? (
          <TurnTimer deadline={game.deadline} />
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
          active={turnOwner === 'ally'}
          target={MY_MOTHERSHIP}
          targetable={canTarget(MY_MOTHERSHIP)}
          aimed={over === MY_MOTHERSHIP}
          onClick={() => source && act(source, MY_MOTHERSHIP)}
        />
        {/* The bays beside your hand: your mothership itself, and your deck
            face down. They are decoration, so nothing can be dropped on
            them. */}
        <span className="bay" aria-hidden="true">
          <MothershipArt />
        </span>
        <div className="hand">
          {hand.map(card => {
            const isShip = card.kind.tag === 'Ship';
            const play: Source = { kind: 'card', id: card.id };
            const aimingWithCard = aimingWith('card', card.id);
            const playable =
              myTurn &&
              card.cost <= live.me.energy &&
              (!isShip || live.myShips.length < SLOTS);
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
          from={aimStart(dragging.element)}
          round={dragging.source.kind === 'ship'}
          locked={over !== undefined}
          {...aimEnd(
            over
              ? dragging.over?.closest(`[data-target="${over}"]`)
              : undefined,
            { x: dragging.x, y: dragging.y }
          )}
        />
      )}
      {drag && carried && <DraggedCard card={carried} drag={drag} />}

      {/* Each card you played waits where you let go of it until the
          server has answered, then goes to its result. */}
      {sent.map(({ card, from }) => {
        const play = playOf(card);
        return (
          <PlayedCard
            aim={() => (play ? boxesHitBy(play) : [])}
            at={from}
            card={card}
            key={card.id.toString()}
            mine
            resolved={play?.resolved === true}
          />
        );
      })}
      {showing
        .filter(entry => !entry.mine)
        .map(entry => (
          <PlayedCard
            aim={() => boxesHitBy(entry)}
            card={entry.play}
            key={entry.play.id.toString()}
            mine={false}
            resolved={entry.resolved}
          />
        ))}
      {pops.map(({ key, x, y, amount, delay }) => (
        <span
          aria-hidden="true"
          className={amount < 0 ? 'pop harm' : 'pop'}
          key={key}
          style={{ left: x, top: y, animationDelay: `${delay}ms` }}
        >
          {amount > 0 ? `+${amount}` : amount}
        </span>
      ))}
      {!busy && result}
    </section>
  );
}
