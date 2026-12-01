import { useEffect, useRef, useState } from 'react';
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
  targetAt,
  targetShipId,
  type Source,
} from './targeting';
import { useBoardMotion } from './useBoardMotion';
import { useDrag } from './useDrag';
import { usePlays, type Showing } from './usePlays';
import { useTimeLeft } from './useTimeLeft';

// These match the constants at the top of spacetimedb/src/index.ts.
const TURN_SECONDS = 45;
const MAX_SHIPS_IN_PLAY = 5;
// How long one of your own cards takes to fly to its result and fade.
const SEND_OFF_MS = 500;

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

// Empty rings for the ships a fleet still has room for.
function EmptySlots({ used }: { used: number }) {
  const free = Math.max(0, MAX_SHIPS_IN_PLAY - used);
  return Array.from({ length: free }, (_, index) => (
    <span className="slot" key={`slot-${index}`} />
  ));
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
  // Every card played in this game, or undefined until they have loaded.
  plays: Types.Played[] | undefined;
  onPlayCard: (cardId: bigint) => Promise<void>;
  onCastSpell: (cardId: bigint, targetShipId?: bigint) => Promise<void>;
  onAttack: (shipId: bigint, targetShipId?: bigint) => Promise<void>;
  onEndTurn: () => void;
};

export function Board({
  game,
  hand,
  plays,
  onPlayCard,
  onCastSpell,
  onAttack,
  onEndTurn,
  ...live
}: BoardProps) {
  const playing = game.phase.tag === 'Playing';
  const myTurn = playing && game.activeSeat === live.me.seatIndex;

  // What the board draws. While one of the enemy's cards is being shown,
  // that is the board as it was before the card: see usePlays. It is never
  // held back on your own turn.
  const { view, showing } = usePlays(
    plays,
    {
      me: live.me,
      enemy: live.enemy,
      myShips: live.myShips,
      enemyShips: live.enemyShips,
      activeSeat: game.activeSeat,
    },
    playing && !myTurn
  );
  const { me, enemy, myShips, enemyShips } = view;
  const fleets = { myShips, enemyShips, hand };
  const board = useRef<HTMLElement>(null);
  const { wrecks, pops, locate } = useBoardMotion(board, view, hand);

  // All the targeting state. You aim with the ship or spell card you armed
  // with a click, or with whatever you are dragging. Either way the move
  // ends in `act`: by a click on a target, or by a drop on one.
  const [armed, setArmed] = useState<Source>();
  // The cards you have played that are still to be seen off, and where on
  // the screen each was when you played it. A card stays out of the hand
  // from the moment you play it, and is drawn where it was instead.
  const [sent, setSent] = useState<{ card: Types.HandCard; from: Box }[]>([]);
  const later = useLater();

  const act = (source: Source, target: string) => {
    setArmed(undefined);
    const shipId = targetShipId(target);
    if (source.kind === 'ship') {
      void onAttack(source.id, shipId);
      return;
    }
    const card = hand.find(row => row.id === source.id);
    if (!card) return;
    // A spell that hits every enemy ship takes no target.
    const answer =
      card.kind.tag === 'Ship'
        ? onPlayCard(card.id)
        : card.kind.tag === 'DamageAll'
          ? onCastSpell(card.id)
          : onCastSpell(card.id, shipId);
    // The card you were carrying, or else the card in your hand.
    const from = (
      board.current?.querySelector('.dragged-card') ??
      board.current?.querySelector(`[data-slide="card:${card.id}"] .hand-card`)
    )?.getBoundingClientRect();
    if (!from) return;
    setSent(all => [...all, { card, from }]);
    // Once the server has answered, the card needs a moment more to fly to
    // its result. If the server refused, it goes back into the hand.
    const forget = () =>
      setSent(all => all.filter(entry => entry.card.id !== card.id));
    void answer.then(() => later(forget, SEND_OFF_MS), forget);
  };

  const { drag, press, cancel } = useDrag<Source>((source, element) => {
    if (!myTurn) return false;
    const target = targetAt(element, aimOf(source, fleets).targets);
    if (target) act(source, target);
    return target !== undefined;
  });
  // A cancelled drag that is gliding home no longer aims at anything.
  const dragging = drag && !drag.returning ? drag : undefined;
  const source = myTurn ? (dragging?.source ?? armed) : undefined;
  const aim = source && aimOf(source, fleets);
  const canTarget = (target: string) => Boolean(aim?.targets.has(target));
  // The valid target the drag is over.
  const over = dragging && aim && targetAt(dragging.over, aim.targets);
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
  // which card in your hand it was, so they are matched up by name: the
  // first card of that name you sent goes with the first row of that name.
  const playOf = (card: Types.HandCard) => {
    const ofName = <Entry,>(all: Entry[], nameOf: (entry: Entry) => string) =>
      all.filter(entry => nameOf(entry) === card.name);
    const nth = ofName(sent, entry => entry.card.name).findIndex(
      entry => entry.card.id === card.id
    );
    return ofName(
      showing.filter(entry => entry.mine),
      entry => entry.play.name
    )[nth];
  };

  // A wreck is drawn inside its fleet's zone, so it takes the zone's colours.
  const wrecksOf = (enemySide: boolean) =>
    wrecks
      .filter(wreck => wreck.enemy === enemySide)
      .map(({ ship, box }) => (
        <ShipWreck box={box} key={ship.id.toString()} ship={ship} />
      ));

  const turnOwner = !playing ? 'nobody' : myTurn ? 'ally' : 'enemy';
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
        <div className="lane">
          {enemyShips.map(ship => {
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
          })}
          <EmptySlots used={enemyShips.length} />
        </div>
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
        {playing ? <TurnTimer deadline={game.deadline} /> : <span />}
        <button disabled={!myTurn} onClick={onEndTurn} type="button">
          End turn
        </button>
      </div>

      <div className={zoneClasses('ally', MY_ZONE)} data-target={MY_ZONE}>
        <div className="lane">
          {myShips.map(ship => {
            const target = shipTarget(ship.id);
            const attacker: Source = { kind: 'ship', id: ship.id };
            const canAttack = myTurn && ship.ready;
            return (
              <ShipUnit
                key={ship.id.toString()}
                ship={ship}
                target={target}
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
          })}
          <EmptySlots used={myShips.length} />
        </div>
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
              card.cost <= me.energy &&
              (!isShip || myShips.length < MAX_SHIPS_IN_PLAY);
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
                // A click plays a ship at once. It only arms a spell: a
                // click on a target then casts it, or the Cast button does
                // when the spell takes no target.
                onClick={() => (isShip ? act(play, MY_ZONE) : toggle(play))}
                // A disabled button still gets pointer events, so a card
                // you cannot play must not start a drag.
                onPointerDown={playable ? press(play) : undefined}
                onCast={
                  aimingWithCard && !dragging && aim && !aim.arrow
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
            resolved={play !== undefined}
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
      {pops.map(({ key, x, y, amount }) => (
        <span
          aria-hidden="true"
          className={amount < 0 ? 'pop harm' : 'pop'}
          key={key}
          style={{ left: x, top: y }}
        >
          {amount > 0 ? `+${amount}` : amount}
        </span>
      ))}
    </section>
  );
}
