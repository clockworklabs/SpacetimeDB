import '@spacetimedb/example-ui/styles.css';
import { DbConnection, tables, type ErrorContext } from './module_bindings';

import {
  TOKEN_KEY_PREFIX,
  MATCH_FALLBACK_MS,
  RATING_POOL,
  shipClasses,
  maneuverSlots,
  shipColors,
  maneuverSlotMeta,
  maneuverFx,
  selectActiveRoom,
  selectHighlightedManeuver,
  selectLatestDuel,
  selectLatestTicket,
  selectLobbyScreen,
  type ServerConfig,
  type TableEvents,
  type ShipClass,
  type ManeuverSlot,
  type Pilot,
  type LobbyTicket,
  type LobbyRoom,
  type LobbySeat,
  type Duel,
  type Combatant,
  type ShipCatalogRow,
  type ManeuverCatalogRow,
  type DuelManeuver,
  type RoundLog,
  type RatingRow,
} from './model';
import { shipSvg } from './ships';

let conn: DbConnection | null = null;
let me = '';
let selectedShip: ShipClass = 'Interceptor';
let screenOverride: 'setup' | null = null;
let fallback:
  | { ticketId: string; timer: ReturnType<typeof setTimeout> }
  | undefined;
let autoJoinedRoom: string | null = null;
let playedRoomId: string | null = null;
let arenaSignature = '';
let animatedRound = -1;
const prevVitals = new Map<string, { hull: number; shields: number }>();

function $(id: string): HTMLElement {
  const el = document.getElementById(id);
  if (!el) throw new Error(`missing #${id}`);
  return el;
}

function input(id: string): HTMLInputElement {
  return $(id) as HTMLInputElement;
}

function dialog(id: string): HTMLDialogElement {
  return $(id) as HTMLDialogElement;
}

function setText(id: string, value: string): void {
  $(id).textContent = value;
}

function defaultDisplayName(): string {
  return me ? `Pilot ${me.slice(0, 6).toUpperCase()}` : 'Pilot';
}

function syncAiFallback(ticket?: LobbyTicket): void {
  if (fallback?.ticketId === ticket?.ticketId) return;
  clearTimeout(fallback?.timer);
  fallback = undefined;
  if (!ticket) return;
  const createdAt = Number(ticket.createdAt.microsSinceUnixEpoch / 1000n);
  const elapsed = Math.max(0, Date.now() - createdAt);
  const delay = Math.max(0, MATCH_FALLBACK_MS - elapsed);
  const timer = setTimeout(async () => {
    try {
      await requireConn().reducers.fallbackToAi({});
    } catch (err) {
      showError(err instanceof Error ? err.message : String(err));
    }
  }, delay);
  fallback = { ticketId: ticket.ticketId, timer };
}

function setScreen(id: 'setupScreen' | 'waitingScreen' | 'duelScreen'): void {
  for (const screen of ['setupScreen', 'waitingScreen', 'duelScreen']) {
    $(screen).classList.toggle('active', screen === id);
  }
}

let toastTimer: ReturnType<typeof setTimeout> | undefined;
function showError(message: string, durationMs = 5000): void {
  const el = $('toast');
  el.textContent = message;
  el.classList.add('show');
  clearTimeout(toastTimer);
  if (Number.isFinite(durationMs))
    toastTimer = setTimeout(() => el.classList.remove('show'), durationMs);
}

function errorMessage(err: unknown): string {
  const message = err instanceof Error ? err.message : String(err);
  if (message.includes('duel.invalid_display_name'))
    return 'Enter a name to start.';
  if (message.includes('duel.invalid_ship_class')) return 'Choose a ship.';
  if (message.includes('duel.room_not_found'))
    return 'That duel is unavailable.';
  if (message.includes('duel.not_in_room'))
    return 'Join the duel before advancing.';
  if (message.includes('duel.not_active')) return 'This duel is not active.';
  return message;
}

// Leaving an ended duel or a closed room can fail.
function isBenignDuelError(err: unknown): boolean {
  const message = err instanceof Error ? err.message : String(err);
  return /room_closed|not_in_room|room_not_found|duel_not_ready|not_active/i.test(
    message
  );
}

function escapeHtml(value: string): string {
  return value
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function pct(current: number, max: number): number {
  if (max <= 0) return 0;
  return Math.max(0, Math.min(100, Math.round((current / max) * 100)));
}

function requireConn(): DbConnection {
  if (!conn) throw new Error('stdb.disconnected');
  return conn;
}

function rows<T>(source: TableEvents<T>): T[] {
  return [...source.iter()];
}

function profileTable(): TableEvents<Pilot> {
  return requireConn().db.myProfile;
}
function playersTable(): TableEvents<Pilot> {
  return requireConn().db.players;
}

function displayNameFor(subject: string): string {
  const player = rows(playersTable()).find(row => row.subject === subject);
  return player?.displayName ?? `Pilot ${subject.slice(0, 6).toUpperCase()}`;
}
function ticketsTable(): TableEvents<LobbyTicket> {
  return requireConn().db.lobby.myLobbyTickets;
}
function roomsTable(): TableEvents<LobbyRoom> {
  return requireConn().db.lobby.myLobbyRooms;
}
function seatsTable(): TableEvents<LobbySeat> {
  return requireConn().db.lobby.myLobbyRoomSeats;
}
function ratingsTable(): TableEvents<RatingRow> {
  return requireConn().db.lobby.myLobbyRatings;
}
function leaderboardTable(): TableEvents<RatingRow> {
  return requireConn().db.lobby.lobbyRankedLeaderboard;
}
function shipCatalogTable(): TableEvents<ShipCatalogRow> {
  return requireConn().db.shipCatalog;
}
function maneuverCatalogTable(): TableEvents<ManeuverCatalogRow> {
  return requireConn().db.maneuverCatalog;
}
function duelsTable(): TableEvents<Duel> {
  return requireConn().db.myDuels;
}
function combatantsTable(): TableEvents<Combatant> {
  return requireConn().db.myDuelCombatants;
}
function logsTable(): TableEvents<RoundLog> {
  return requireConn().db.myDuelRoundLogs;
}
function maneuversTable(): TableEvents<DuelManeuver> {
  return requireConn().db.myDuelManeuvers;
}

function tokenKey(config: ServerConfig): string {
  return `${TOKEN_KEY_PREFIX}:${config.spacetimeUri}:${config.databaseName}`;
}

function loadStdbToken(config: ServerConfig): string | undefined {
  try {
    return sessionStorage.getItem(tokenKey(config)) ?? undefined;
  } catch {
    return undefined;
  }
}

function saveStdbToken(config: ServerConfig, token: string): void {
  try {
    sessionStorage.setItem(tokenKey(config), token);
  } catch {
    /* Storage can be unavailable. */
  }
}

function clearStdbToken(config: ServerConfig): void {
  try {
    sessionStorage.removeItem(tokenKey(config));
  } catch {
    /* Storage can be unavailable. */
  }
}

function isStaleTokenError(err: unknown): boolean {
  const message = err instanceof Error ? err.message : String(err);
  return (
    message.includes('Failed to verify token') ||
    message.includes('Unauthorized')
  );
}

async function loadServerConfig(): Promise<ServerConfig> {
  const r = await fetch('/api/config');
  if (!r.ok) throw new Error(`/api/config returned ${r.status}`);
  return (await r.json()) as ServerConfig;
}

function connectOnce(
  config: ServerConfig,
  token?: string
): Promise<DbConnection> {
  return new Promise((resolve, reject) => {
    let builder = DbConnection.builder()
      .withUri(config.spacetimeUri)
      .withDatabaseName(config.databaseName);
    if (token) builder = builder.withToken(token);
    builder
      .onConnect((connection, identity, token) => {
        conn = connection;
        me = identity.toHexString();
        if (token) saveStdbToken(config, token);
        resolve(connection);
      })
      .onDisconnect((_ctx, err) => {
        showError(err?.message ?? 'Disconnected. Reload the page.', Infinity);
      })
      .onConnectError((_ctx, err) => reject(err))
      .build();
  });
}

async function connect(config: ServerConfig): Promise<DbConnection> {
  const token = loadStdbToken(config);
  try {
    return await connectOnce(config, token);
  } catch (err) {
    if (!token || !isStaleTokenError(err)) throw err;
    clearStdbToken(config);
    showError('Session expired. Reconnecting.');
    return connectOnce(config);
  }
}

function currentProfile(): Pilot | undefined {
  return rows(profileTable())[0];
}

function latestTicket(): LobbyTicket | undefined {
  return selectLatestTicket(rows(ticketsTable()));
}

function latestDuel(): Duel | undefined {
  return selectLatestDuel(rows(duelsTable()), latestTicket());
}

function activeRoom(): LobbyRoom | undefined {
  return selectActiveRoom(rows(roomsTable()), latestDuel(), latestTicket());
}

function selectedShipCatalog(): ShipCatalogRow | undefined {
  return rows(shipCatalogTable()).find(
    row => row.shipClass.tag === selectedShip
  );
}

function statRows(ship: ShipCatalogRow): Array<[string, number, string]> {
  return [
    ['Hull', pct(ship.hull, 160), String(ship.hull)],
    ['Shields', pct(ship.shields, 80), String(ship.shields)],
    ['Attack', pct(ship.attack, 38), String(ship.attack)],
    ['Speed', pct(ship.speed, 8), String(ship.speed)],
    ['Crit', pct(ship.critBps, 1400), `${Math.round(ship.critBps / 100)}%`],
    ['Dodge', pct(ship.dodgeBps, 2200), `${Math.round(ship.dodgeBps / 100)}%`],
  ];
}

function maneuversFor(ship: ShipClass): ManeuverCatalogRow[] {
  return rows(maneuverCatalogTable())
    .filter(move => move.shipClass.tag === ship)
    .sort(
      (a, b) =>
        maneuverSlots.indexOf(a.slot.tag) - maneuverSlots.indexOf(b.slot.tag)
    );
}

function maneuverHtml(
  move: ManeuverCatalogRow,
  used = false,
  choose = false
): string {
  const { color, icon } = maneuverSlotMeta[move.slot.tag];
  const tag = choose ? 'button' : 'div';
  return `
    <${tag} class="move ${used ? 'used' : ''}" style="--slot: ${color}" title="${escapeHtml(move.description)}" ${choose ? `type="button" data-slot="${move.slot.tag}"` : ''}>
      ${icon}
      <span>${escapeHtml(move.name)}</span>
      <span class="fx">${maneuverFx(move)}</span>
    </${tag}>
  `;
}

function renderShip(): void {
  const details = selectedShipCatalog();
  $('setupScreen').style.setProperty('--ship', shipColors[selectedShip]);
  setText('selectedShipName', selectedShip);
  setText('selectedShipDescription', details?.description ?? '');
  $('selectedShip').innerHTML = shipSvg(selectedShip);
  $('shipRoster').innerHTML = shipClasses
    .map(
      cls => `
    <button type="button" role="tab" data-ship="${cls}" style="--ship: ${shipColors[cls]}" aria-selected="${cls === selectedShip}">
      ${shipSvg(cls)}
      ${cls}
    </button>
  `
    )
    .join('');
  $('selectedShipStats').innerHTML = details
    ? statRows(details)
        .map(
          ([label, pctValue, value]) => `
    <div class="stat">
      <span>${label}</span>
      <div class="bar"><i style="width:${pctValue}%"></i></div>
      <strong>${value}</strong>
    </div>
  `
        )
        .join('')
    : '';
  $('shipManeuvers').innerHTML = maneuversFor(selectedShip)
    .map(move => maneuverHtml(move))
    .join('');
}

async function chooseShip(ship: ShipClass): Promise<void> {
  selectedShip = ship;
  renderShip();
  await requireConn().reducers.selectShip({ shipClass: { tag: ship } });
}

function renderProfile(): void {
  const profile = currentProfile();
  selectedShip = profile?.shipClass.tag ?? selectedShip;
  const nameInput = input('displayName');
  const nextName = profile?.displayName ?? defaultDisplayName();
  if (document.activeElement !== nameInput || !nameInput.value.trim()) {
    nameInput.value = nextName;
  }
  renderShip();
}

function renderRanked(): void {
  const rating = rows(ratingsTable()).find(row => row.pool === RATING_POOL);
  setText('myRating', String(rating?.rating ?? 1000));
  setText(
    'myRecord',
    rating
      ? `${rating.wins}W ${rating.losses}L${rating.draws ? ` ${rating.draws}D` : ''}`
      : '0W 0L'
  );
  const leaderboard = rows(leaderboardTable())
    .filter(row => row.pool === RATING_POOL)
    .sort(
      (a, b) =>
        b.rating - a.rating ||
        b.wins - a.wins ||
        a.subject.localeCompare(b.subject)
    )
    .slice(0, 10);
  $('leaderboard').innerHTML =
    leaderboard.length === 0
      ? '<p>No ranked pilots yet.</p>'
      : leaderboard
          .map(
            (row, index) => `
      <div class="leaderboard-row ${row.subject === me ? 'me' : ''}">
        <span>${index + 1}</span>
        <strong>${escapeHtml(displayNameFor(row.subject))}</strong>
        ${row.rating}
      </div>
    `
          )
          .join('');
}

async function maybeAutoJoin(): Promise<void> {
  if (screenOverride === 'setup') return;
  const room = activeRoom();
  if (!room) return;
  const mySeat = rows(seatsTable()).find(
    seat => seat.roomId === room.roomId && seat.subject === me
  );
  if (!mySeat || mySeat.status.tag === 'Joined') return;
  const key = room.roomId.toString();
  if (autoJoinedRoom === key) return;
  autoJoinedRoom = key;
  try {
    await requireConn().reducers.joinDuelRoom({ roomId: room.roomId });
  } catch (err) {
    autoJoinedRoom = null;
    if (!isBenignDuelError(err)) showError(errorMessage(err));
  }
}

function renderLobby(): void {
  const room = activeRoom();
  $('forfeitDuel').toggleAttribute('disabled', !room);
  void maybeAutoJoin();
}

function closeForfeitDialog(): void {
  const modal = dialog('forfeitDialog');
  if (modal.open) modal.close();
}

async function forfeitActiveDuel(): Promise<void> {
  const room = activeRoom();
  autoJoinedRoom = null;
  screenOverride = 'setup';
  closeForfeitDialog();
  render();
  if (!room) return;
  try {
    await requireConn().reducers.leaveDuel({ roomId: room.roomId });
  } catch (err) {
    if (!isBenignDuelError(err)) showError(errorMessage(err));
  }
}

function desiredScreen(): 'setupScreen' | 'waitingScreen' | 'duelScreen' {
  const duel = latestDuel();
  const ticket = latestTicket();
  return selectLobbyScreen({
    screenOverride,
    ticket,
    duel,
    room: activeRoom(),
    playedRoomId,
  });
}

function combatantCardHtml(row: Combatant): string {
  const ship = row.shipClass.tag;
  const vital = (label: string, name: string) => `
    <div class="stat">
      <span>${label}</span>
      <div class="bar"><i class="${name}-fill"></i></div>
      <strong class="${name}-text"></strong>
    </div>
  `;
  return `
    <article class="combatant ${row.subject === me ? 'mine' : ''}" data-subject="${row.subject}" style="--ship: ${shipColors[ship]}">
      <header>
        <h2>${escapeHtml(row.displayName)}</h2>
        <span>${ship}</span>
      </header>
      <div class="stats">${vital('Hull', 'hull')}${vital('Shields', 'shield')}</div>
      <div class="ship-visual">${shipSvg(ship)}</div>
      <div class="moves"></div>
    </article>
  `;
}

function shakeCard(card: HTMLElement): void {
  card.classList.remove('shake');
  void card.offsetWidth;
  card.classList.add('shake');
}

function lungeCard(card: HTMLElement): void {
  card.classList.add('attacking');
  setTimeout(() => card.classList.remove('attacking'), 200);
}

function popNumber(card: HTMLElement, text: string, kind: string): void {
  const pop = document.createElement('div');
  pop.className = `pop ${kind}`;
  pop.textContent = text;
  card.querySelector('.ship-visual')!.append(pop);
  setTimeout(() => pop.remove(), 900);
}

function animateRound(
  host: HTMLElement,
  duel: Duel,
  combatants: Combatant[],
  round: number
): void {
  const cards = new Map<string, HTMLElement>();
  for (const el of host.querySelectorAll('.combatant')) {
    cards.set((el as HTMLElement).dataset.subject ?? '', el as HTMLElement);
  }
  const roundLogs = rows(logsTable()).filter(
    row => row.roomId === duel.roomId && row.round === round
  );
  const critRound = roundLogs.some(row => /critical/i.test(row.message));
  const hadEvade = roundLogs.some(row => /evade|miss/i.test(row.message));

  const damage = combatants.map(c => {
    const prev = prevVitals.get(c.subject);
    const prevHull = prev?.hull ?? c.hull;
    const prevShields = prev?.shields ?? c.shields;
    const dmg = Math.max(0, prevHull + prevShields - (c.hull + c.shields));
    const shieldOnly = prevHull === c.hull && prevShields > c.shields;
    return { subject: c.subject, dmg, shieldOnly };
  });
  const maxDmg = Math.max(0, ...damage.map(d => d.dmg));

  for (const d of damage) {
    const card = cards.get(d.subject);
    if (!card) continue;
    if (d.dmg > 0) {
      const isCrit = critRound && !d.shieldOnly && d.dmg === maxDmg;
      const kind = d.shieldOnly ? 'shield' : isCrit ? 'crit' : 'hit';
      popNumber(card, `-${d.dmg}`, kind);
      shakeCard(card);
      for (const other of cards) {
        if (other[0] !== d.subject) lungeCard(other[1]);
      }
    } else if (hadEvade) {
      popNumber(card, 'Evaded', 'evade');
    }
  }
}

function renderArena(): void {
  const duel = latestDuel();
  const combatants = rows(combatantsTable()).filter(
    row => !duel || row.roomId === duel.roomId
  );

  const host = $('combatants');
  if (combatants.length === 0) {
    host.innerHTML = '';
    arenaSignature = '';
    animatedRound = -1;
    prevVitals.clear();
    setText('duelStatus', '');
    setText('duelHint', '');
    $('forfeitDuel').hidden = false;
    $('newDuel').hidden = true;
    $('home').hidden = true;
    return;
  }

  // Keep the cards when the pilots are the same, so HP bars animate.
  const round = duel?.round ?? 0;
  const signature = `${duel?.roomId ?? ''}:${combatants.map(c => c.subject).join('|')}`;
  if (signature !== arenaSignature) {
    host.innerHTML = combatants.map(combatantCardHtml).join('');
    arenaSignature = signature;
    animatedRound = round;
    prevVitals.clear();
  }

  const cards = new Map<string, HTMLElement>();
  for (const el of host.querySelectorAll('.combatant')) {
    cards.set((el as HTMLElement).dataset.subject ?? '', el as HTMLElement);
  }
  const complete =
    !!duel &&
    (duel.status.tag === 'Complete' || duel.status.tag === 'Abandoned');

  const choices = rows(maneuversTable());
  const choosing =
    duel?.status.tag === 'Active' &&
    !choices.some(
      choice =>
        choice.roomId === duel.roomId &&
        choice.round === round + 1 &&
        choice.subject === me
    );

  // Animate before the new bar values apply.
  if (duel && round > animatedRound) {
    animateRound(host, duel, combatants, round);
    animatedRound = round;
  }

  for (const row of combatants) {
    const card = cards.get(row.subject);
    if (!card) continue;
    (card.querySelector('.hull-text') as HTMLElement).textContent =
      `${row.hull}/${row.maxHull}`;
    (card.querySelector('.shield-text') as HTMLElement).textContent =
      `${row.shields}/${row.maxShields}`;
    (card.querySelector('.hull-fill') as HTMLElement).style.width =
      `${pct(row.hull, row.maxHull)}%`;
    (card.querySelector('.shield-fill') as HTMLElement).style.width =
      `${pct(row.shields, row.maxShields)}%`;
    card.classList.toggle(
      'low',
      row.hull > 0 && pct(row.hull, row.maxHull) <= 30
    );
    card.classList.toggle('dead', row.hull <= 0);
    card.classList.toggle(
      'winner',
      complete && !!duel!.winnerSubject && row.subject === duel!.winnerSubject
    );
    card.classList.toggle(
      'loser',
      complete && !!duel!.winnerSubject && row.subject !== duel!.winnerSubject
    );
    const choose = choosing && row.subject === me;
    const used = choose
      ? undefined
      : selectHighlightedManeuver(duel, row, choices);
    card.querySelector('.moves')!.innerHTML = maneuversFor(row.shipClass.tag)
      .map(move =>
        maneuverHtml(move, used?.maneuverId === move.maneuverId, choose)
      )
      .join('');
  }

  prevVitals.clear();
  for (const c of combatants)
    prevVitals.set(c.subject, { hull: c.hull, shields: c.shields });

  const youWon = duel?.winnerSubject === me;
  const abandoned = duel?.status.tag === 'Abandoned';
  $('duelStatus').className =
    !complete || abandoned ? '' : youWon ? 'win' : 'lose';
  setText(
    'duelStatus',
    abandoned
      ? 'Duel abandoned'
      : complete
        ? youWon
          ? 'Victory'
          : 'Defeat'
        : `Round ${round + 1}`
  );
  setText(
    'duelHint',
    complete
      ? ''
      : choosing
        ? 'Choose a maneuver'
        : duel?.status.tag === 'Active'
          ? 'Waiting for your opponent'
          : 'Waiting for both pilots to join'
  );

  $('forfeitDuel').hidden = complete;
  $('newDuel').hidden = !complete;
  $('home').hidden = !complete;
}

function render(): void {
  if (!conn) return;
  renderProfile();
  renderRanked();
  renderLobby();
  renderArena();
  const ticket = latestTicket();
  const duel = latestDuel();
  if (
    duel &&
    (duel.status.tag === 'Active' || duel.status.tag === 'Configuring')
  ) {
    playedRoomId = duel.roomId.toString();
  }
  const screen = desiredScreen();
  syncAiFallback(
    screen === 'waitingScreen' && ticket?.pool === RATING_POOL
      ? ticket
      : undefined
  );
  setScreen(screen);
}

function registerRowCallbacks(): void {
  const rerender = () => render();
  const sources = [
    profileTable(),
    playersTable(),
    ticketsTable(),
    roomsTable(),
    seatsTable(),
    ratingsTable(),
    leaderboardTable(),
    shipCatalogTable(),
    maneuverCatalogTable(),
    duelsTable(),
    combatantsTable(),
    logsTable(),
    maneuversTable(),
  ];
  for (const source of sources) {
    source.onInsert(rerender);
    source.onUpdate(rerender);
    source.onDelete(rerender);
  }
}

function registerUiHandlers(): void {
  $('scanner').innerHTML = shipSvg('Interceptor');
  const moveShip = async (direction: -1 | 1) => {
    const index = shipClasses.indexOf(selectedShip);
    const next =
      shipClasses[
        (index + direction + shipClasses.length) % shipClasses.length
      ];
    try {
      await chooseShip(next);
    } catch (err) {
      showError(errorMessage(err));
    }
  };
  $('shipRoster').addEventListener('click', ev => {
    const btn =
      ev.target instanceof Element ? ev.target.closest('[data-ship]') : null;
    if (!(btn instanceof HTMLElement) || !btn.dataset.ship) return;
    const ship = btn.dataset.ship as ShipClass;
    if (ship !== selectedShip)
      void chooseShip(ship).catch(err => showError(errorMessage(err)));
  });
  document.addEventListener('keydown', ev => {
    if (!$('setupScreen').classList.contains('active')) return;
    if (document.activeElement instanceof HTMLInputElement) return;
    if (ev.key === 'ArrowLeft') void moveShip(-1);
    else if (ev.key === 'ArrowRight') void moveShip(1);
  });
  const saveDisplayName = async () => {
    const value = input('displayName').value.trim();
    if (!value || value === currentProfile()?.displayName) return;
    try {
      await requireConn().reducers.setDisplayName({ displayName: value });
    } catch (err) {
      showError(errorMessage(err));
    }
  };
  input('displayName').addEventListener('change', () => void saveDisplayName());
  input('displayName').addEventListener('keydown', ev => {
    if (ev.key === 'Enter') {
      ev.preventDefault();
      input('displayName').blur();
    }
  });
  $('findDuel').addEventListener('click', async () => {
    try {
      screenOverride = null;
      autoJoinedRoom = null;
      await requireConn().reducers.setDisplayName({
        displayName: input('displayName').value,
      });
      await requireConn().reducers.selectShip({
        shipClass: { tag: selectedShip },
      });
      await requireConn().reducers.findDuel({});
    } catch (err) {
      showError(errorMessage(err));
    }
  });
  $('combatants').addEventListener('click', async ev => {
    const btn =
      ev.target instanceof Element ? ev.target.closest('[data-slot]') : null;
    if (!(btn instanceof HTMLElement) || !btn.dataset.slot) return;
    const duel = latestDuel();
    if (!duel) return;
    try {
      await requireConn().reducers.chooseManeuver({
        roomId: duel.roomId,
        round: duel.round + 1,
        slot: { tag: btn.dataset.slot as ManeuverSlot },
      });
    } catch (err) {
      showError(errorMessage(err));
    }
  });
  $('forfeitDuel').addEventListener('click', () => {
    if (!activeRoom()) return;
    dialog('forfeitDialog').showModal();
  });
  $('cancelForfeit').addEventListener('click', closeForfeitDialog);
  $('confirmForfeit').addEventListener('click', () => void forfeitActiveDuel());
  dialog('forfeitDialog').addEventListener('click', ev => {
    if (ev.target === dialog('forfeitDialog')) closeForfeitDialog();
  });
  $('newDuel').addEventListener('click', async () => {
    try {
      screenOverride = null;
      autoJoinedRoom = null;
      await requireConn().reducers.findDuel({});
    } catch (err) {
      showError(errorMessage(err));
    }
  });
  $('home').addEventListener('click', () => {
    screenOverride = 'setup';
    render();
  });
  $('cancelSearch').addEventListener('click', async () => {
    screenOverride = 'setup';
    render();
    for (const ticket of rows(ticketsTable()).filter(
      t => t.status.tag === 'Queued'
    )) {
      try {
        await requireConn().reducers.lobby.cancelTicket({
          ticketId: ticket.ticketId,
        });
      } catch (err) {
        if (!isBenignDuelError(err)) showError(errorMessage(err));
      }
    }
  });
}

function subscribeToTables(connection: DbConnection): void {
  connection
    .subscriptionBuilder()
    .onApplied(() => render())
    .onError((ctx: ErrorContext) =>
      console.error('subscription error', ctx.event)
    )
    .subscribe([
      tables.myProfile,
      tables.players,
      tables.lobby.myLobbyTickets,
      tables.lobby.myLobbyRooms,
      tables.lobby.myLobbyRoomSeats,
      tables.lobby.myLobbyRatings,
      tables.lobby.lobbyRankedLeaderboard,
      tables.shipCatalog,
      tables.maneuverCatalog,
      tables.myDuels,
      tables.myDuelCombatants,
      tables.myDuelRoundLogs,
      tables.myDuelManeuvers,
    ]);
}

async function main(): Promise<void> {
  const config = await loadServerConfig();
  const connection = await connect(config);
  registerRowCallbacks();
  subscribeToTables(connection);
  registerUiHandlers();
  render();
}

main().catch(err => {
  showError(errorMessage(err));
});
