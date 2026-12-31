import {
  HEX_MAX_X,
  HEX_MAX_Y,
  HEX_MIN_X,
  HEX_MIN_Y,
  HEX_SIZE,
  PAD,
  axialHexDistance,
  cellKey,
  cellsWithinHexDistance,
  hexCenter,
  hexCorners,
  isInHexShape,
  pixelToHex,
  samplePathPixels,
} from './hex-geometry.js';
import { unitImage, unitSvg } from './unit-art.js';

const $ = id => document.getElementById(id);
const MINE = '#02befa';
const ENEMY = '#ff6b5e';

let toastTimer = null;
function showError(err) {
  const el = $('toast');
  el.textContent = err.message ?? String(err);
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), 4000);
}

function escapeHtml(value) {
  return value
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

$('btn-logout').addEventListener('click', () => window.auth?.logout());

let state = null;
let selectedUnitId = null;
let reachableCache = null; // { entityId, cells: Set<"q,r"> } for Dijkstra reachability
let attackableCache = null; // Set<"q,r"> within the selected unit's attack range
// The unit is drawn along its path while its data already has the destination.
const animatingUnits = new Map();
const MS_PER_HEX = 110; // tune for snappiness
let rafScheduled = false;
function scheduleAnimFrame() {
  const hasWork = () =>
    animatingUnits.size > 0 ||
    attackFlashes.length > 0 ||
    visualHp.size > 0 ||
    ghostUnits.size > 0 ||
    damageNumbers.length > 0;
  if (rafScheduled || !hasWork()) return;
  rafScheduled = true;
  requestAnimationFrame(() => {
    rafScheduled = false;
    const now = performance.now();
    for (const [id, a] of animatingUnits) {
      if (now >= a.startMs + a.durationMs) animatingUnits.delete(id);
    }
    for (let i = attackFlashes.length - 1; i >= 0; i--) {
      if (now >= attackFlashes[i].startMs + attackFlashes[i].durationMs) {
        attackFlashes.splice(i, 1);
      }
    }
    for (let i = damageNumbers.length - 1; i >= 0; i--) {
      if (now >= damageNumbers[i].startMs + damageNumbers[i].durationMs) {
        damageNumbers.splice(i, 1);
      }
    }
    renderMatch();
    if (hasWork()) scheduleAnimFrame();
  });
}
function showAuth() {
  $('auth-shell').hidden = false;
  $('shell').hidden = true;
}
function showShell() {
  $('auth-shell').hidden = true;
  $('shell').hidden = false;
}
function showLobby() {
  $('lobby').hidden = false;
  $('match-view').hidden = true;
}
function showMatchView() {
  $('lobby').hidden = true;
  $('match-view').hidden = false;
}

window.addEventListener('grid:conn', e => {
  $('connection').hidden = e.detail.state !== 'error';
});

window.addEventListener('grid:auth', e => {
  const u = e.detail.user;
  if (u) {
    showShell();
    $('user-name').textContent = u.name || u.email;
  } else {
    showAuth();
  }
});

window.addEventListener('grid:state', e => {
  state = e.detail;
  renderAll();
});

// Hides new HP and deaths until the attack flash plays.
const visualHp = new Map(); // entityId → preferred HP (overrides data)
const ghostUnits = new Map(); // entityId → { x, y, ownerUserId, typeId, currentHp }; rendered during removal animations
const attackFlashes = []; // [{ from, to, startMs, durationMs }]
const damageNumbers = []; // [{ x, y, dmg, killed, startMs, durationMs }]
const FLASH_MS = 220;
const DAMAGE_FLOAT_MS = 950;

function spawnDamageNumber(px, py, dmg, killed, atMs) {
  damageNumbers.push({
    x: px,
    y: py - HEX_SIZE * 0.4,
    dmg,
    killed,
    startMs: atMs ?? performance.now(),
    durationMs: DAMAGE_FLOAT_MS,
  });
  scheduleAnimFrame();
}

function flashAttack(attackerId, target, dmg, killed) {
  visualHp.set(target.entityId, target.currentHp);
  ghostUnits.set(target.entityId, {
    entityId: target.entityId,
    x: target.x,
    y: target.y,
    ownerUserId: target.ownerUserId,
    typeId: target.typeId,
    currentHp: target.currentHp,
  });
  const startMs = performance.now();
  attackFlashes.push({
    attackerId,
    targetX: target.x,
    targetY: target.y,
    startMs,
    durationMs: FLASH_MS,
  });
  const { cx, cy } = hexCenter(target.x, target.y);
  spawnDamageNumber(cx, cy, dmg, killed, startMs + FLASH_MS / 2);
  scheduleAnimFrame();
  setTimeout(() => {
    visualHp.delete(target.entityId);
    ghostUnits.delete(target.entityId);
    renderMatch();
  }, FLASH_MS);
}

window.addEventListener('grid:ai-events', e => {
  const events = e.detail?.events ?? [];
  let cursorMs = performance.now();
  const PAUSE_MS = 80;

  for (const ev of events) {
    let moveEndMs = cursorMs;

    if (Array.isArray(ev.movePath) && ev.movePath.length >= 2) {
      const pathPx = ev.movePath.map(c => {
        const { cx, cy } = hexCenter(c.x, c.y);
        return { x: cx, y: cy };
      });
      const hops = pathPx.length - 1;
      const durationMs = Math.max(180, hops * MS_PER_HEX);
      animatingUnits.set(ev.entityId, {
        pathPx,
        startMs: cursorMs,
        durationMs,
      });
      moveEndMs = cursorMs + durationMs;
      cursorMs = moveEndMs + PAUSE_MS;
    }

    // A defeated target may already be gone from state, so draw it as a ghost.
    if (ev.attack) {
      const a = ev.attack;
      visualHp.set(a.targetId, a.targetPreHp);
      if (a.killed) {
        ghostUnits.set(a.targetId, {
          entityId: a.targetId,
          x: a.targetX,
          y: a.targetY,
          ownerUserId: a.targetOwner,
          typeId: a.targetTypeId,
          currentHp: a.targetPreHp,
        });
      }
      const attackStartMs = cursorMs;
      attackFlashes.push({
        attackerId: ev.entityId,
        targetX: a.targetX,
        targetY: a.targetY,
        startMs: attackStartMs,
        durationMs: FLASH_MS,
      });
      const { cx, cy } = hexCenter(a.targetX, a.targetY);
      spawnDamageNumber(
        cx,
        cy,
        a.damage,
        a.killed,
        attackStartMs + FLASH_MS / 2
      );
      setTimeout(
        () => {
          visualHp.delete(a.targetId);
          ghostUnits.delete(a.targetId);
          renderMatch();
        },
        attackStartMs - performance.now() + FLASH_MS
      );
      cursorMs += FLASH_MS + PAUSE_MS;
    }
  }

  if (
    animatingUnits.size > 0 ||
    attackFlashes.length > 0 ||
    ghostUnits.size > 0
  ) {
    renderMatch();
    scheduleAnimFrame();
  }
});

showAuth();

function renderAll() {
  if (!state) return;
  renderLobby();
  if (state.activeMatchId !== null && state.activeMatch) {
    showMatchView();
    renderMatch();
  } else {
    showLobby();
  }
}

function seatsForMatch(matchId) {
  const seats = {};
  for (const p of state.participants ?? []) {
    if (p.matchId === matchId) seats[p.seatIdx] = p.userId;
  }
  return seats;
}
function actorById(id) {
  return id ? (state.actors ?? []).find(a => a.actorId === id) : null;
}
function playerName(id) {
  return actorById(id)?.name || id?.slice(0, 8) || 'Player';
}

function openMatch(matchId) {
  clearSelection();
  window.grid.setActiveMatch(matchId);
}
function clearSelection() {
  selectedUnitId = null;
  reachableCache = null;
  attackableCache = null;
}

function matchRow(matchId, title, detail, action) {
  return `<div>
    <div><strong>${escapeHtml(title)}</strong><small>${detail}</small></div>
    <button class="btn" type="button" data-match="${matchId}">${action}</button>
  </div>`;
}

function renderLobby() {
  const mine = state.matches ?? [];
  const open = (state.openMatches ?? []).filter(
    o => !mine.some(m => m.matchId === o.matchId)
  );
  $('match-list').innerHTML =
    open
      .map(o =>
        matchRow(o.matchId, playerName(o.hostUserId), 'Hosting', 'Join')
      )
      .join('') +
    mine
      .map(m => {
        const seats = seatsForMatch(m.matchId);
        if (m.status.tag === 'Waiting')
          return matchRow(m.matchId, 'Your match', 'No opponent yet', 'Open');
        const rival = seats[0] === state.myUserId ? seats[1] : seats[0];
        const title = `vs ${playerName(rival)}`;
        if (m.status.tag === 'Ended')
          return matchRow(
            m.matchId,
            title,
            m.winnerUserId === state.myUserId ? 'Won' : 'Lost',
            'View'
          );
        const myTurn = seats[m.currentSeatIdx] === state.myUserId;
        return matchRow(
          m.matchId,
          title,
          `Turn ${m.turnNumber}${myTurn ? ', yours' : ''}`,
          'Resume'
        );
      })
      .join('');

  $('unit-types').innerHTML = (state.unitTypes ?? [])
    .map(
      type => `<article>
        ${unitSvg(type.typeId, MINE)}
        <h1>${type.name}</h1>
        <dl class="stats">${stat('HP', type.hp)}${unitStats(type)}</dl>
      </article>`
    )
    .join('');
}

$('match-list').addEventListener('click', async e => {
  const button = e.target.closest('[data-match]');
  if (!button) return;
  const matchId = BigInt(button.dataset.match);
  try {
    if (!state.matches.some(m => m.matchId === matchId))
      await window.grid.joinMatch(matchId);
    openMatch(matchId);
  } catch (err) {
    showError(err);
  }
});

function stat(label, value, used = false) {
  return `<div class="${used ? 'used' : ''}"><dt>${label}</dt><dd>${value}</dd></div>`;
}
function unitStats(type, unit) {
  return (
    stat('Move', type.movement, unit?.hasMoved) +
    stat('Damage', type.attackDmg, unit?.hasAttacked) +
    stat('Range', type.attackRange, unit?.hasAttacked)
  );
}

function unitRow(unit, color) {
  const type = state.unitTypes.find(t => t.typeId === unit.typeId);
  if (!type) return '';
  const spent = unit.hasMoved && unit.hasAttacked && color === MINE;
  return `<div class="${spent ? 'spent' : ''}">
    ${unitSvg(type.typeId, color)}
    <div>${type.name}<div class="hp"><i style="width:${(100 * unit.currentHp) / type.hp}%"></i></div></div>
    <small>${unit.currentHp}/${type.hp}</small>
  </div>`;
}

function renderMatch() {
  const m = state.activeMatch;
  const grid = state.activeGrid;
  if (!m || !grid) return;
  const my = state.myUserId;
  const seats = seatsForMatch(m.matchId);
  const playing = Object.values(seats).includes(my);
  const rival = playerName(seats[0] === my ? seats[1] : seats[0]);
  const active = m.status.tag === 'Active';
  const ended = m.status.tag === 'Ended';
  const myTurn = active && seats[m.currentSeatIdx] === my;
  const won = m.winnerUserId === my;

  $('turn').textContent = ended
    ? won
      ? 'Victory'
      : 'Defeat'
    : !active
      ? 'Waiting for an opponent'
      : myTurn
        ? 'Your turn'
        : `${rival}'s turn`;
  $('turn-number').textContent = active ? `Turn ${m.turnNumber}` : '';
  $('btn-end-turn').hidden = !active;
  $('btn-end-turn').disabled = !myTurn;
  $('btn-abandon-match').hidden = !playing || ended;
  $('btn-abandon-match').textContent = active ? 'Forfeit' : 'Cancel match';

  const mine = state.units.filter(u => u.ownerUserId === my);
  const enemies = state.units.filter(u => u.ownerUserId !== my);
  $('my-units').innerHTML = mine.map(u => unitRow(u, MINE)).join('');
  $('enemy-units').innerHTML = enemies.map(u => unitRow(u, ENEMY)).join('');
  $('enemy-name').textContent = enemies.length ? rival : '';

  const unit = mine.find(u => u.entityId === selectedUnitId);
  const type = unit && state.unitTypes.find(t => t.typeId === unit.typeId);
  $('selected-unit').innerHTML = type
    ? `<div class="unit-card">${unitSvg(type.typeId, MINE)}<dl class="stats">${unitStats(type, unit)}</dl></div>`
    : myTurn
      ? '<p>Select a unit on the map.</p>'
      : '';

  drawBoard(grid, state.entities, state.cells, state.units, my);

  const dialog = $('end-dialog');
  if (ended && !dialog.open) {
    $('end-title').textContent = won ? 'Victory' : 'Defeat';
    $('end-title').className = won ? 'win' : 'lose';
    dialog.showModal();
  } else if (!ended && dialog.open) dialog.close();
}

$('end-back-to-lobby').addEventListener('click', () => {
  $('end-dialog').close();
  openMatch(null);
});
$('btn-leave-match').addEventListener('click', () => openMatch(null));
for (const [id, vsAi] of [
  ['btn-create-match', false],
  ['btn-create-match-ai', true],
]) {
  $(id).addEventListener('click', async () => {
    try {
      const { matchId } = await window.grid.createMatch(vsAi);
      openMatch(matchId);
    } catch (err) {
      showError(err);
    }
  });
}
// Cancel deletes a Waiting match; forfeit ends an Active one.
$('btn-abandon-match').addEventListener('click', async () => {
  const m = state?.activeMatch;
  if (!m) return;
  const cancel = m.status.tag === 'Waiting';
  if (!cancel && !window.confirm('Forfeit this match?')) return;
  try {
    await window.grid.leaveMatch(m.matchId);
    if (cancel) openMatch(null);
  } catch (err) {
    showError(err);
  }
});
$('btn-end-turn').addEventListener('click', async () => {
  if (!state?.activeMatchId) return;
  try {
    clearSelection();
    await window.grid.endTurn(state.activeMatchId);
  } catch (err) {
    showError(err);
  }
});

const BOARD_W = HEX_MAX_X - HEX_MIN_X + 2 * PAD;
const BOARD_H = HEX_MAX_Y - HEX_MIN_Y + 2 * PAD;
const HEX_DEPTH = 7;
const ROCK_SHADES = ['#31434f', '#2d3e49', '#354854', '#2f414c'];

new ResizeObserver(() => {
  if (state?.activeMatch) renderMatch();
}).observe($('board-canvas').parentElement);

function drawBoard(grid, entities, cells, units, myUserId) {
  const canvas = $('board-canvas');
  const box = canvas.parentElement;
  const padding = 2 * parseFloat(getComputedStyle(box).paddingLeft);
  const scale = Math.min(
    (box.clientWidth - padding) / BOARD_W,
    (box.clientHeight - padding) / BOARD_H
  );
  if (scale <= 0) return;
  const pixels = scale * window.devicePixelRatio;
  canvas.style.width = `${BOARD_W * scale}px`;
  canvas.style.height = `${BOARD_H * scale}px`;
  canvas.width = Math.round(BOARD_W * pixels);
  canvas.height = Math.round(BOARD_H * pixels);
  const ctx = canvas.getContext('2d');
  ctx.scale(pixels, pixels);

  const hexPath = (cx, cy, size) => {
    ctx.beginPath();
    for (const [x, y] of hexCorners(cx, cy, size)) ctx.lineTo(x, y);
    ctx.closePath();
  };
  const eachHex = draw => {
    for (let y = 0; y < grid.height; y++) {
      for (let x = 0; x < grid.width; x++) {
        if (!isInHexShape(x, y)) continue;
        const { cx, cy } = hexCenter(x, y);
        draw(cx, cy, cellKey(x, y), ROCK_SHADES[(x * 7 + y * 13) % 4]);
      }
    }
  };
  const craters = new Set(
    cells.filter(c => c.terrain === 'crater').map(c => cellKey(c.x, c.y))
  );
  const enemyCells = new Set(
    units
      .filter(u => u.ownerUserId !== myUserId)
      .map(u => entities.find(e => e.id === u.entityId))
      .map(e => e && cellKey(e.x, e.y))
  );
  const selected = entities.find(e => e.id === selectedUnitId);
  const selectedKey = selected && cellKey(selected.x, selected.y);

  eachHex((cx, cy) => {
    hexPath(cx, cy + HEX_DEPTH, HEX_SIZE);
    ctx.fillStyle = '#17222a';
    ctx.fill();
  });
  eachHex((cx, cy, key, shade) => {
    hexPath(cx, cy, HEX_SIZE - 0.75);
    ctx.fillStyle = shade;
    ctx.fill();
    if (craters.has(key)) {
      ctx.fillStyle = '#46606f';
      ctx.beginPath();
      ctx.ellipse(cx, cy, HEX_SIZE * 0.74, HEX_SIZE * 0.6, 0, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#0d151a';
      ctx.beginPath();
      ctx.ellipse(
        cx,
        cy - 1,
        HEX_SIZE * 0.62,
        HEX_SIZE * 0.47,
        0,
        0,
        Math.PI * 2
      );
      ctx.fill();
    }
    const highlight =
      key === selectedKey
        ? '#fbdc8e'
        : attackableCache?.has(key) && enemyCells.has(key)
          ? ENEMY
          : reachableCache?.cells.has(key)
            ? MINE
            : null;
    if (!highlight) return;
    hexPath(cx, cy, HEX_SIZE - 2);
    ctx.fillStyle = `${highlight}40`;
    ctx.fill();
    ctx.strokeStyle = highlight;
    ctx.lineWidth = 1.5;
    ctx.stroke();
  });

  const drawUnit = (u, posX, posY, hp) => {
    const type = state.unitTypes.find(t => t.typeId === u.typeId);
    if (!type) return;
    const isMine = u.ownerUserId === myUserId;
    const color = isMine ? MINE : ENEMY;
    const size = HEX_SIZE * 1.4;
    ctx.globalAlpha = isMine && u.hasMoved && u.hasAttacked ? 0.5 : 1;
    ctx.fillStyle = '#0008';
    ctx.beginPath();
    ctx.ellipse(
      posX,
      posY + size * 0.42,
      size * 0.42,
      size * 0.14,
      0,
      0,
      Math.PI * 2
    );
    ctx.fill();
    const image = unitImage(type.typeId, color, renderMatch);
    if (image.complete)
      ctx.drawImage(image, posX - size / 2, posY - size * 0.56, size, size);
    ctx.globalAlpha = 1;
    const barW = HEX_SIZE;
    const barY = posY + HEX_SIZE * 0.68;
    ctx.fillStyle = '#060606';
    ctx.fillRect(posX - barW / 2 - 1, barY - 1, barW + 2, 5);
    ctx.fillStyle = color;
    ctx.fillRect(posX - barW / 2, barY, (barW * hp) / type.hp, 3);
  };

  for (const u of units) {
    // The ghost below draws this unit.
    if (ghostUnits.has(u.entityId)) continue;
    const ent = entities.find(e => e.id === u.entityId);
    if (!ent) continue;
    let cx, cy;
    const anim = animatingUnits.get(u.entityId);
    if (anim) {
      const t = Math.min(
        1,
        (performance.now() - anim.startMs) / anim.durationMs
      );
      const p = samplePathPixels(anim.pathPx, t);
      cx = p.x;
      cy = p.y;
    } else {
      const c = hexCenter(ent.x, ent.y);
      cx = c.cx;
      cy = c.cy;
    }
    const hp = visualHp.has(u.entityId)
      ? visualHp.get(u.entityId)
      : u.currentHp;
    drawUnit(u, cx, cy, hp);
  }

  for (const g of ghostUnits.values()) {
    const { cx, cy } = hexCenter(g.x, g.y);
    drawUnit(
      {
        entityId: g.entityId,
        ownerUserId: g.ownerUserId,
        typeId: g.typeId,
        hasMoved: true,
        hasAttacked: true,
      },
      cx,
      cy,
      visualHp.has(g.entityId) ? visualHp.get(g.entityId) : g.currentHp
    );
  }

  for (const f of attackFlashes) {
    const now = performance.now();
    const t = Math.min(1, Math.max(0, (now - f.startMs) / f.durationMs));
    if (t <= 0 || t >= 1) continue;
    let fx, fy;
    const aAnim = animatingUnits.get(f.attackerId);
    if (aAnim) {
      const at = Math.min(1, (now - aAnim.startMs) / aAnim.durationMs);
      const p = samplePathPixels(aAnim.pathPx, at);
      fx = p.x;
      fy = p.y;
    } else {
      const aEnt = entities.find(e => e.id === f.attackerId);
      if (!aEnt) continue;
      const p = hexCenter(aEnt.x, aEnt.y);
      fx = p.cx;
      fy = p.cy;
    }
    const tEnd = hexCenter(f.targetX, f.targetY);
    const alpha = 0.9 * (1 - t);
    ctx.strokeStyle = `rgba(255, 76, 76, ${alpha})`;
    ctx.lineWidth = 3;
    ctx.beginPath();
    ctx.moveTo(fx, fy);
    ctx.lineTo(tEnd.cx, tEnd.cy);
    ctx.stroke();
    ctx.strokeStyle = `rgba(255, 156, 61, ${alpha})`;
    ctx.lineWidth = 2;
    ctx.beginPath();
    ctx.arc(tEnd.cx, tEnd.cy, HEX_SIZE * (0.4 + t * 0.6), 0, Math.PI * 2);
    ctx.stroke();
  }

  const nowMs = performance.now();
  for (const d of damageNumbers) {
    const t = (nowMs - d.startMs) / d.durationMs;
    if (t < 0 || t > 1) continue;
    let alpha;
    if (t < 0.15) alpha = t / 0.15;
    else if (t > 0.7) alpha = (1 - t) / 0.3;
    else alpha = 1;
    alpha = Math.max(0, Math.min(1, alpha));
    const drift = HEX_SIZE * 1.1 * (1 - Math.pow(1 - t, 2));
    const px = d.x;
    const py = d.y - drift;
    const text = d.killed ? `−${d.dmg} KO` : `−${d.dmg}`;
    ctx.font = d.killed
      ? '800 18px Inter, sans-serif'
      : '800 15px Inter, sans-serif';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    // Dark stroke first so the number stays readable over any hex.
    ctx.strokeStyle = `rgba(0, 0, 0, ${alpha * 0.85})`;
    ctx.lineWidth = 3;
    ctx.strokeText(text, px, py);
    ctx.fillStyle = d.killed
      ? `rgba(255, 76, 76, ${alpha})`
      : `rgba(255, 156, 61, ${alpha})`;
    ctx.fillText(text, px, py);
  }
}

$('board-canvas').addEventListener('click', async e => {
  if (!state?.activeMatch || !state.activeGrid) return;
  const m = state.activeMatch;
  const grid = state.activeGrid;
  const seats = seatsForMatch(m.matchId);
  const myTurn =
    m.status.tag === 'Active' && seats[m.currentSeatIdx] === state.myUserId;
  if (!myTurn) return;

  const rect = e.target.getBoundingClientRect();
  const px = ((e.clientX - rect.left) * BOARD_W) / rect.width;
  const py = ((e.clientY - rect.top) * BOARD_H) / rect.height;
  const hex = pixelToHex(px, py, grid.width, grid.height);
  if (!hex) return;

  const entityAtHex = state.entities.find(
    e2 => e2.x === hex.x && e2.y === hex.y
  );
  const unitAtHex = entityAtHex
    ? state.units.find(u => u.entityId === entityAtHex.id)
    : null;

  if (unitAtHex && unitAtHex.ownerUserId === state.myUserId) {
    selectedUnitId = unitAtHex.entityId;
    const type = state.unitTypes.find(t => t.typeId === unitAtHex.typeId);
    let reachCells = [{ x: hex.x, y: hex.y, cost: 0 }];
    if (type && !unitAtHex.hasMoved) {
      try {
        const r = await window.grid.getCellsInRange(
          grid.id,
          hex.x,
          hex.y,
          type.movement
        );
        reachCells = r;
      } catch {
        reachCells = [{ x: hex.x, y: hex.y, cost: 0 }];
      }
    }
    reachableCache = {
      entityId: unitAtHex.entityId,
      cells: new Set(reachCells.map(c => cellKey(c.x, c.y))),
    };
    if (type && !unitAtHex.hasAttacked) {
      const influence = new Set();
      for (const r of reachCells) {
        const ring = cellsWithinHexDistance(
          grid.width,
          grid.height,
          r.x,
          r.y,
          type.attackRange
        );
        for (const k of ring) influence.add(k);
      }
      for (const k of reachableCache.cells) influence.delete(k);
      attackableCache = influence;
    } else {
      attackableCache = null;
    }
    renderMatch();
    return;
  }

  if (unitAtHex && selectedUnitId !== null) {
    const attacker = state.units.find(u => u.entityId === selectedUnitId);
    const attackerEnt = attacker
      ? state.entities.find(e => e.id === selectedUnitId)
      : null;
    const type = attacker
      ? state.unitTypes.find(t => t.typeId === attacker.typeId)
      : null;
    if (!attacker || !attackerEnt || !type) return;
    if (attacker.hasAttacked) {
      showError('This unit has already attacked.');
      return;
    }

    const targetId = unitAtHex.entityId;
    const attackerId = selectedUnitId;
    const targetX = hex.x,
      targetY = hex.y;

    const fromHere = axialHexDistance(
      attackerEnt.x,
      attackerEnt.y,
      targetX,
      targetY
    );
    if (fromHere <= type.attackRange) {
      clearSelection();
      const targetEnt = state.entities.find(en => en.id === targetId);
      if (targetEnt) {
        const dmg = type.attackDmg;
        const killed = unitAtHex.currentHp - dmg <= 0;
        flashAttack(
          attackerId,
          {
            entityId: targetId,
            x: targetEnt.x,
            y: targetEnt.y,
            ownerUserId: unitAtHex.ownerUserId,
            typeId: unitAtHex.typeId,
            currentHp: unitAtHex.currentHp,
          },
          dmg,
          killed
        );
      }
      renderMatch();
      try {
        await window.grid.attackUnit(attackerId, targetId);
      } catch (err) {
        showError(err);
      }
      return;
    }

    // Move to the cheapest cell within attack range first.
    if (
      attacker.hasMoved ||
      !reachableCache ||
      reachableCache.entityId !== attackerId
    ) {
      showError('That target is out of range.');
      return;
    }
    let bestStep = null;
    for (const k of reachableCache.cells) {
      const [sx, sy] = k.split(',').map(Number);
      if (axialHexDistance(sx, sy, targetX, targetY) <= type.attackRange) {
        if (
          bestStep === null ||
          axialHexDistance(attackerEnt.x, attackerEnt.y, sx, sy) <
            axialHexDistance(
              attackerEnt.x,
              attackerEnt.y,
              bestStep.x,
              bestStep.y
            )
        ) {
          bestStep = { x: sx, y: sy };
        }
      }
    }
    if (!bestStep) {
      showError('That target is out of range.');
      return;
    }

    clearSelection();
    renderMatch();
    try {
      const { path } = await window.grid.moveUnit(
        attackerId,
        bestStep.x,
        bestStep.y
      );
      const pathPx = path.map(c => {
        const { cx, cy } = hexCenter(c.x, c.y);
        return { x: cx, y: cy };
      });
      if (pathPx.length >= 2) {
        const hops = pathPx.length - 1;
        const durationMs = Math.max(180, hops * MS_PER_HEX);
        animatingUnits.set(attackerId, {
          pathPx,
          startMs: performance.now(),
          durationMs,
        });
        scheduleAnimFrame();
        // Wait for the move animation to finish.
        await new Promise(r => setTimeout(r, durationMs));
      }
      const targetEnt = state.entities.find(en => en.id === targetId);
      const targetUnit = state.units.find(u => u.entityId === targetId);
      if (targetEnt && targetUnit) {
        const dmg = type.attackDmg;
        const killed = targetUnit.currentHp - dmg <= 0;
        flashAttack(
          attackerId,
          {
            entityId: targetId,
            x: targetEnt.x,
            y: targetEnt.y,
            ownerUserId: targetUnit.ownerUserId,
            typeId: targetUnit.typeId,
            currentHp: targetUnit.currentHp,
          },
          dmg,
          killed
        );
      }
      await window.grid.attackUnit(attackerId, targetId);
    } catch (err) {
      showError(err);
    }
    return;
  }

  if (
    selectedUnitId !== null &&
    reachableCache?.entityId === selectedUnitId &&
    reachableCache.cells.has(cellKey(hex.x, hex.y))
  ) {
    const movingId = selectedUnitId;
    clearSelection();
    renderMatch();
    try {
      const { path } = await window.grid.moveUnit(movingId, hex.x, hex.y);
      const pathPx = path.map(c => {
        const { cx, cy } = hexCenter(c.x, c.y);
        return { x: cx, y: cy };
      });
      // The path includes the origin cell.
      if (pathPx.length >= 2) {
        const hops = pathPx.length - 1;
        animatingUnits.set(movingId, {
          pathPx,
          startMs: performance.now(),
          durationMs: Math.max(180, hops * MS_PER_HEX),
        });
        scheduleAnimFrame();
      }
    } catch (err) {
      showError(err);
    }
  }
});
