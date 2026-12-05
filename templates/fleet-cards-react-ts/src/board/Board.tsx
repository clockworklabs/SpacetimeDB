import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from 'react';
import type { Timestamp } from 'spacetimedb';
import { AimArrow } from './AimArrow';
import { DeckPile, DraggedCard, HandCard, ShipUnit, ShipWreck } from './Cards';
import { Mothership } from './Mothership';
import type * as Types from '../module_bindings/types';
import {
  BIG_HIT,
  blast,
  calm,
  IMPACT_MS,
  slowMotion,
  zoomTo,
} from '../motion/animate';
import { PlayedCard } from '../motion/PlayedCard';
import { play } from '../motion/sound';
import { useBoardMotion } from '../motion/useBoardMotion';
import { useMoves } from '../motion/useMoves';
import { useSentCards } from '../motion/useSentCards';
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
import type { BoardState } from './boardState';
// Imported after the component stylesheets so the aiming rules win.
import './Board.css';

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

function EmptySlot({
  slot,
  targetable,
  aimed,
  onClick,
}: {
  slot: number;
  targetable: boolean;
  aimed: boolean;
  onClick: () => void;
}) {
  const classes = ['slot', targetable && 'targetable', aimed && 'aimed']
    .filter(Boolean)
    .join(' ');
  return (
    <button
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

// How long the killing blow plays in slow motion before the result.
const FINALE_MS = 1800;

// Spark angles, turned a different way for each number.
const SPARKS = [0, 75, 140, 215, 290];
const HEAVY_SPARKS = [0, 40, 95, 140, 190, 235, 280, 325];

type BoardProps = {
  game: Types.Game;
  rules: Types.Rules;
  live: BoardState;
  hand: Types.HandCard[];
  onPlayCard: (cardId: bigint, slot: number) => Promise<boolean>;
  onCastSpell: (cardId: bigint, targetShipId?: bigint) => Promise<boolean>;
  onAttack: (shipId: bigint, targetShipId?: bigint) => Promise<boolean>;
  onEndTurn: () => void;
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

  const { steps, current, pending, landed, drawnBoard } = useMoves(
    game.id,
    live
  );
  const { me, enemy, myShips, enemyShips } = drawnBoard;
  // Aim from the live board, because the drawn board can lag behind.
  const fleets = {
    myShips: live.myShips,
    enemyShips: live.enemyShips,
    hand,
    slots: rules.slots,
  };
  const board = useRef<HTMLElement>(null);
  const { wrecks, pops, locate } = useBoardMotion(
    board,
    drawnBoard,
    hand,
    steps,
    landed,
    pending
  );

  // The killing blow: the mothership explodes in slow motion and the page
  // zooms in on it before the result shows.
  const dead =
    me.hull <= 0
      ? MY_MOTHERSHIP
      : enemy.hull <= 0
        ? ENEMY_MOTHERSHIP
        : undefined;
  const [finaleDone, setFinaleDone] = useState(dead !== undefined);
  useLayoutEffect(() => {
    if (!dead || finaleDone) return;
    // A card's damage lands IMPACT_MS after the move.
    const wait = current?.move.kind.tag === 'Card' ? IMPACT_MS : 0;
    const boom = window.setTimeout(() => {
      const root = board.current;
      const box = locate(dead);
      play('boom', 3);
      if (!root || !box) return;
      const tone = dead === MY_MOTHERSHIP ? 'var(--green)' : 'var(--red)';
      blast(root, box, tone, FINALE_MS + 1000);
      slowMotion(root, FINALE_MS);
      zoomTo(box, FINALE_MS);
    }, wait);
    const done = window.setTimeout(
      () => setFinaleDone(true),
      calm() ? wait : wait + FINALE_MS
    );
    return () => {
      window.clearTimeout(boom);
      window.clearTimeout(done);
    };
    // Only the moment the mothership is destroyed matters.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dead]);

  const [armed, setArmed] = useState<Source>();
  const { sent, send, forget } = useSentCards(board);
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
    const slot = targetSlot(target);
    if (card.type.tag === 'Ship' && slot === undefined) return;
    if (slot !== undefined) placing.current = slot;
    send(
      card,
      slot !== undefined
        ? onPlayCard(card.id, slot)
        : onCastSpell(card.id, shipId)
    );
  };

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
  const dragging = drag && !drag.returning ? drag : undefined;
  const source = myTurn ? (dragging?.source ?? armed) : undefined;
  const aim = source && aimOf(source, fleets);
  const canTarget = (target: string) => Boolean(aim?.targets.has(target));
  const over =
    dragging && aim && targetUnder(dragging.over, dragging.x, aim.targets);
  const aimingWith = (kind: Source['kind'], id: bigint) =>
    source?.kind === kind && source.id === id;
  const toggle = (next: Source) =>
    setArmed(
      armed?.kind === next.kind && armed.id === next.id ? undefined : next
    );
  const carried =
    drag?.source.kind === 'card' && !aimOf(drag.source, fleets).arrow
      ? hand.find(card => card.id === drag.source.id)
      : undefined;

  useEffect(() => {
    if (myTurn) return;
    setArmed(undefined);
    cancel();
  }, [myTurn, cancel]);

  // The clicked slot disappears, so focus moves to the ship in its place.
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

  useEffect(() => {
    if (!armed) return;
    const disarm = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setArmed(undefined);
    };
    window.addEventListener('keydown', disarm);
    return () => window.removeEventListener('keydown', disarm);
  }, [armed]);

  const enemyCard =
    current && !current.mine && current.move.kind.tag === 'Card'
      ? { move: current.move, face: current.move.kind.value }
      : undefined;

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

  const landing = (ship: Types.Ship) =>
    steps.some(
      ({ move: { kind } }) =>
        kind.tag === 'Card' && kind.value.shipId === ship.id
    );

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

  const turnOwner =
    !playing && !current
      ? 'nobody'
      : game.activeSeat === me.seatIndex
        ? 'ally'
        : 'enemy';
  const turnText =
    turnOwner === 'nobody'
      ? 'Game over'
      : turnOwner === 'ally'
        ? 'Your turn'
        : `${enemy.name}'s turn`;

  // A new turn is called out once the moves before it have been shown.
  const [calledTurn, setCalledTurn] = useState<number>();
  useEffect(() => {
    if (current || calledTurn === game.turn) return;
    setCalledTurn(game.turn);
    if (turnOwner === 'ally') play('turn');
  }, [current, calledTurn, game.turn, turnOwner]);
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
      style={{ '--impact': `${IMPACT_MS}ms` } as CSSProperties}
    >
      <Mothership
        seat={enemy}
        rules={rules}
        enemy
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
        <span className="turn-label" key={game.turn}>
          {turnText}
        </span>
        {/* The label already says it to a screen reader. */}
        {playing && calledTurn !== undefined && (
          <span
            aria-hidden="true"
            className="turn-banner"
            key={`banner-${calledTurn}`}
          >
            {turnText}
          </span>
        )}
        {playing ? (
          <TurnTimer deadline={game.deadline} length={rules.turnSeconds} />
        ) : (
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
        <span className="bay" aria-hidden="true" />
        <div className="hand">
          {hand.map(card => {
            const isShip = card.type.tag === 'Ship';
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
                onClick={() => toggle(play)}
                // Disabled buttons still receive pointer events.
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
          className={`pop ${kind.toLowerCase()}${kind === 'Damage' && amount >= BIG_HIT ? ' big' : ''}`}
          key={key}
          style={
            {
              left: x,
              top: y,
              '--delay': `${delay}ms`,
              '--spin': `${(key * 67) % 360}deg`,
            } as CSSProperties
          }
        >
          <span className="pop-burst" />
          {kind === 'Damage' &&
            (amount >= BIG_HIT ? HEAVY_SPARKS : SPARKS).map(turn => (
              <span
                className="pop-spark"
                key={turn}
                style={
                  {
                    '--turn': `${turn + ((key * 47) % 360)}deg`,
                  } as CSSProperties
                }
              />
            ))}
          <span className="pop-number">
            {kind === 'Damage'
              ? `-${amount}`
              : kind === 'Boost'
                ? `+${amount}/+${amount}`
                : `+${amount}`}
          </span>
        </span>
      ))}
      {!current && (!dead || finaleDone) && result}
    </section>
  );
}
