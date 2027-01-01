import {
  activeRoom,
  activeServer,
  amServerOwner,
  attachmentsByMessage,
  canDeleteMessage,
  canEditMessage,
  canModerateRoom,
  globalPresenceBySubject,
  latestMessageByRoom,
  messageAuthorName,
  messageById,
  messageSummary,
  myMemberships,
  myReadCursorByRoom,
  myServers,
  roomMembers,
  roomsInServer,
  statusOf,
  threadMessageById,
  threadMessagesForRoot,
  typingForRoom,
  userByUserId,
} from './chat-model.js';
import { applyChatData, chatState as state } from './chat-state.js';

const $ = id => document.getElementById(id);
const REACTIONS = [
  { id: '+1', label: '\u{1F44D}' },
  { id: 'heart', label: '\u2764\uFE0F' },
  { id: 'joy', label: '\u{1F602}' },
  { id: 'wow', label: '\u{1F62E}' },
  { id: 'sad', label: '\u{1F622}' },
  { id: 'fire', label: '\u{1F525}' },
];

const STATUS_LABELS = {
  online: 'Online',
  away: 'Away',
  dnd: 'Do not disturb',
  offline: 'Offline',
};

let typingTimer = null;
let typingRoomId = null;
let lastTypingUpdate = 0;
let pendingAtts = []; // { id, name, mimeType, bytes }
let pendingAttSeq = 0;
let replyTargetId = null;
let editTargetId = null;
let activeThreadRootMessageId = null;
let threadEditTargetId = null;
let composerRateLimitTimer = null;
let openedServerId = null;
const ATT_MAX_BYTES = 4_000_000;
const ATT_MAX_COUNT = 5;
const attachmentBlobUrls = new Map();

function fmtBytes(n) {
  if (!Number.isFinite(n)) return '?';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

async function attachmentBlobUrl(fileId) {
  let blobUrl = attachmentBlobUrls.get(fileId);
  if (blobUrl) return blobUrl;
  const file = await window.chat.getAttachmentFile(BigInt(fileId));
  blobUrl = URL.createObjectURL(
    new Blob([file.bytes], { type: file.mimeType })
  );
  attachmentBlobUrls.set(fileId, blobUrl);
  return blobUrl;
}

async function hydrateAttachmentImages(root = document) {
  const imgs = [...root.querySelectorAll('img[data-file-id]')];
  for (const img of imgs) {
    const fileId = img.dataset.fileId;
    if (!fileId || img.dataset.loaded === '1') continue;
    img.dataset.loaded = '1';
    try {
      const blobUrl = await attachmentBlobUrl(fileId);
      img.src = blobUrl;
      const preview = img.closest('[data-preview-file-id]');
      if (preview) preview.dataset.previewSrc = blobUrl;
    } catch (err) {
      img.dataset.loaded = '0';
      img.classList.add('broken');
      img.alt = `${img.alt || 'attachment'} (failed to load)`;
      console.warn('attachment image load failed', fileId, err);
    }
  }
}

function showImageLightbox(src, name) {
  $('imageLightboxImg').src = src;
  $('imageLightboxImg').alt = name;
  $('imageLightboxCaption').textContent = name;
  $('imageLightbox').showModal();
}

async function openAttachmentPreview(button) {
  const fileId = button.dataset.previewFileId;
  const name = button.dataset.previewName || 'attachment';
  if (!fileId) return;
  try {
    const src = button.dataset.previewSrc || (await attachmentBlobUrl(fileId));
    button.dataset.previewSrc = src;
    showImageLightbox(src, name);
  } catch (err) {
    console.warn('attachment preview failed', err);
    showError('Could not open the image.');
  }
}

document.addEventListener('click', e => {
  const button = e.target.closest('[data-preview-file-id]');
  if (!button) return;
  e.preventDefault();
  openAttachmentPreview(button);
});
$('imageLightboxClose').addEventListener('click', () =>
  $('imageLightbox').close()
);

let toastTimer = null;
function showError(text) {
  $('toast').textContent = text;
  $('toast').classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => $('toast').classList.remove('show'), 4000);
}
function reportAsync(label, promise) {
  Promise.resolve(promise).catch(err =>
    showError(`Could not ${label}: ${err.message ?? err}`)
  );
}
function resetAtMs(row) {
  return Number(row.resetAt.microsSinceUnixEpoch) / 1000;
}
function currentSendLimit() {
  if (!activeRoom()) return null;
  const row = (state.rateLimitStatus || []).find(
    r => r.scope === 'chat.send_message'
  );
  if (!row || row.remaining > 0) return null;
  const remainingSeconds = Math.ceil((resetAtMs(row) - Date.now()) / 1000);
  return remainingSeconds > 0 ? { ...row, remainingSeconds } : null;
}
function updateRateLimitTicker() {
  const limited = currentSendLimit();
  if (limited && !composerRateLimitTimer) {
    composerRateLimitTimer = setInterval(updateComposerState, 250);
  } else if (!limited && composerRateLimitTimer) {
    clearInterval(composerRateLimitTimer);
    composerRateLimitTimer = null;
  }
}
function renderUser() {
  const me = userByUserId().get(state.userId);
  const status = statusOf(state.userId, globalPresenceBySubject());
  $('userName').textContent = me?.displayName || state.userEmail;
  $('myStatus').className = `pip ${status}`;
  if (!$('userMenu').hidden) return;
  $('displayName').value = me?.displayName || '';
  $('status').value = status === 'offline' ? 'invisible' : status;
}

function updateComposerState() {
  const room = activeRoom();
  const limit = currentSendLimit();
  $('composerArea').hidden = !room;
  $('channelTools').hidden = !room;
  $('membersPanel').hidden = !room;
  for (const id of ['messageInput', 'sendBtn', 'attachBtn', 'threadInput'])
    $(id).disabled = Boolean(limit);
  if (room) {
    $('messageInput').placeholder = limit
      ? `Sending too fast. Try again in ${limit.remainingSeconds}s.`
      : `Message #${room.name}`;
    renderComposerReply();
  } else clearComposerTarget();
  updateRateLimitTicker();
}
function microsToDate(micros) {
  return new Date(Number(micros) / 1000);
}
function fmtTime(ts) {
  return microsToDate(ts.microsSinceUnixEpoch).toLocaleTimeString([], {
    hour: 'numeric',
    minute: '2-digit',
  });
}
function editIcon() {
  return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" width="16" height="16"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/></svg>';
}
function deleteIcon() {
  return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" width="16" height="16"><path d="M3 6h18"/><path d="M8 6V4h8v2"/><path d="M19 6l-1 14H6L5 6"/></svg>';
}
function renderReplyReference(message, users) {
  const parentId = message.replyToMessageId;
  if (parentId === undefined || parentId === null) return '';
  const parent = messageById(parentId);
  return `<button type="button" class="reply-reference" data-jump-message="${parentId.toString()}">
    <span class="reply-author">${escapeHtml(messageAuthorName(parent, users))}</span>
    <span class="reply-text">${escapeHtml(messageSummary(parent))}</span>
  </button>`;
}
function renderComposerReply() {
  const preview = $('replyPreview');
  if (editTargetId !== null) {
    const target = messageById(editTargetId);
    const valid = Boolean(
      target && activeRoom() && target.roomId === activeRoom().id
    );
    preview.hidden = !valid;
    if (valid) {
      $('replyPreviewLabel').textContent = 'Editing message';
      $('replyPreviewText').textContent = messageSummary(target);
    } else {
      editTargetId = null;
    }
    return;
  }
  const target = replyTargetId === null ? null : messageById(replyTargetId);
  const room = activeRoom();
  const valid = Boolean(target && room && target.roomId === room.id);
  preview.hidden = !valid;
  if (!valid) return;
  $('replyPreviewLabel').textContent =
    `Replying to ${messageAuthorName(target)}`;
  $('replyPreviewText').textContent = messageSummary(target);
}
function setReplyTarget(messageId) {
  const target = messageById(messageId);
  const room = activeRoom();
  if (!target || !room || target.roomId !== room.id) return;
  clearEditTarget();
  replyTargetId = messageId;
  renderComposerReply();
  $('messageInput').focus();
}
function clearReplyTarget() {
  replyTargetId = null;
  $('replyPreview').hidden = true;
}
function setEditTarget(messageId) {
  const target = messageById(messageId);
  const room = activeRoom();
  if (!target || !room || target.roomId !== room.id || !canEditMessage(target))
    return;
  clearReplyTarget();
  clearPendingAtts();
  editTargetId = messageId;
  $('messageInput').value = target.content || '';
  renderComposerReply();
  $('messageInput').focus();
}
function clearEditTarget() {
  editTargetId = null;
  $('replyPreview').hidden = true;
}
function clearComposerTarget() {
  clearReplyTarget();
  clearEditTarget();
}
function closeThreadPanel() {
  activeThreadRootMessageId = null;
  clearThreadEditTarget();
  $('threadPanel').hidden = true;
}
function openThread(rootMessageId) {
  const root = messageById(rootMessageId);
  const room = activeRoom();
  if (!root || !room || root.roomId !== room.id) return;
  activeThreadRootMessageId = rootMessageId;
  closePinnedPanel();
  closeSearchPanel();
  renderThreadPanel();
  $('threadPanel').hidden = false;
  $('threadInput').focus();
}
function messagePreview(message, users, attachments = '') {
  const name = messageAuthorName(message, users);
  return `${avatarSwatch(message.authorUserId, name)}
    <div class="msg-col">
      <div class="msg-head"><strong>${escapeHtml(name)}</strong><time>${fmtTime(message.createdAt)}</time></div>
      <div class="msg-body">${escapeHtml(message.content)}${message.editedAt ? '<small>(edited)</small>' : ''}</div>
      ${attachments}
    </div>`;
}
function renderThreadPanel() {
  const panel = $('threadPanel');
  if (activeThreadRootMessageId === null) {
    panel.hidden = true;
    return;
  }
  const root = messageById(activeThreadRootMessageId);
  const room = activeRoom();
  if (!root || !room || root.roomId !== room.id) {
    closeThreadPanel();
    return;
  }
  const users = userByUserId();
  const threadMessages = threadMessagesForRoot(root.id);
  if (threadEditTargetId !== null && !threadMessageById(threadEditTargetId))
    clearThreadEditTarget();
  $('threadRoot').innerHTML = messagePreview(root, users);
  $('threadList').innerHTML = threadMessages
    .map(
      m => `
      <li class="msg">
        ${messagePreview(m, users)}
        <div class="msg-toolbar">
          ${canEditMessage(m) ? `<button type="button" data-thread-edit="${m.id}" title="Edit" aria-label="Edit">${editIcon()}</button>` : ''}
          ${canDeleteMessage(m) ? `<button type="button" data-thread-delete="${m.id}" title="Delete" aria-label="Delete">${deleteIcon()}</button>` : ''}
        </div>
      </li>`
    )
    .join('');
  $('threadList')
    .querySelectorAll('[data-thread-edit]')
    .forEach(btn => {
      btn.addEventListener('click', () =>
        setThreadEditTarget(BigInt(btn.dataset.threadEdit))
      );
    });
  $('threadList')
    .querySelectorAll('[data-thread-delete]')
    .forEach(btn => {
      btn.addEventListener('click', async () => {
        if (!confirm('Delete this reply?')) return;
        try {
          await window.chat.deleteThreadMessage(
            BigInt(btn.dataset.threadDelete)
          );
        } catch (err) {
          showError(`Could not delete the reply: ${err.message ?? err}`);
        }
      });
    });
}
function setThreadEditTarget(messageId) {
  const target = threadMessageById(messageId);
  if (!target || !canEditMessage(target)) return;
  threadEditTargetId = messageId;
  $('threadInput').value = target.content || '';
  $('threadInput').placeholder = 'Edit reply';
  $('threadInput').focus();
}
function clearThreadEditTarget() {
  threadEditTargetId = null;
  const input = $('threadInput');
  if (input) {
    input.value = '';
    input.placeholder = 'Reply in thread';
  }
}
async function openRoom(roomId) {
  try {
    if (!myMemberships().includes(roomId)) await window.chat.joinRoom(roomId);
  } catch (err) {
    showError(`Could not open the channel: ${err.message ?? err}`);
    return;
  }
  leaveActiveRoom();
  window.chat.setActiveRoom(roomId);
  $('workspace').classList.remove('nav-open');
  window.chat
    .markRoomRead(roomId)
    .catch(err => console.warn('markRoomRead failed', err));
}
function leaveActiveRoom() {
  stopTypingNow();
  clearComposerTarget();
  closeThreadPanel();
  closePinnedPanel();
  closeSearchPanel();
}

$('roomList').addEventListener('click', async e => {
  const button = e.target.closest('button');
  if (!button) return;
  if (button.dataset.action === 'create') {
    openCreateRoomModal();
    return;
  }
  const roomId = BigInt(button.dataset.roomId);
  if (button.dataset.action === 'open') openRoom(roomId);
  else if (button.dataset.action === 'settings') openChannelSettings(roomId);
  else {
    try {
      await window.chat.leaveRoom(roomId);
      if (state.activeRoomId === roomId) window.chat.setActiveRoom(null);
    } catch (err) {
      showError(`Could not leave the channel: ${err.message ?? err}`);
    }
  }
});

function renderMessageAttachments(
  messageId,
  groupedAtts = attachmentsByMessage()
) {
  const list = groupedAtts.get(messageId);
  if (!list || list.length === 0) return '';
  return `<div class="msg-attachments">${list
    .map(a => {
      const isImg = a.mimeType.startsWith('image/');
      const url = `/files?id=${encodeURIComponent(a.fileId.toString())}`;
      const fname = a.filename || `attachment-${a.id.toString()}`;
      if (isImg) {
        return `<button type="button" class="msg-att-preview" data-preview-file-id="${a.fileId.toString()}" data-preview-name="${escapeHtml(fname)}" aria-label="Preview ${escapeHtml(fname)}"><img class="msg-att-img" data-file-id="${a.fileId.toString()}" alt="${escapeHtml(fname)}"></button>`;
      }
      return `<a class="msg-att-file" href="${url}" download="${escapeHtml(fname)}" target="_blank" rel="noopener">
      <span>${escapeHtml(fname)}</span>
      <span class="msg-att-size">${fmtBytes(Number(a.size))}</span>
    </a>`;
    })
    .join('')}</div>`;
}

function hueFromString(s) {
  let h = 0;
  for (let i = 0; i < s.length; i++) {
    h = (h * 31 + s.charCodeAt(i)) | 0;
  }
  return Math.abs(h) % 360;
}
function avatarSwatch(seed, label) {
  const text = (label || '?').trim().charAt(0).toUpperCase() || '?';
  return `<span class="avatar" style="background: hsl(${hueFromString(seed)} 45% 38%)">${escapeHtml(text)}</span>`;
}

function renderServerRail() {
  const rail = $('serverRail');
  if (!rail) return;
  const mine = myServers();
  rail.innerHTML = mine
    .map(s => {
      const initials = (s.name || '?').trim().slice(0, 2).toUpperCase() || '?';
      const isActive = state.activeServerId === s.id;
      return `<li><button class="server" type="button" aria-pressed="${isActive}" data-server-id="${s.id.toString()}" title="${escapeHtml(s.name)}">${escapeHtml(initials)}</button></li>`;
    })
    .join('');
  rail.querySelectorAll('[data-server-id]').forEach(btn => {
    btn.addEventListener('click', () => {
      const id = BigInt(btn.dataset.serverId);
      if (state.activeServerId === id) return;
      window.chat.setActiveServer(id);
    });
  });
}

function renderSidebarHead() {
  const srv = activeServer();
  $('workspace').classList.toggle('no-server', !srv);
  $('activeServerName').textContent = srv?.name ?? '';
  const owner = Boolean(srv) && amServerOwner(srv.id);
  for (const button of $('serverMenu').children)
    button.hidden = (button.dataset.srvAction === 'leave') === owner;
}

const LOCK_ICON =
  '<svg viewBox="0 0 24 24" class="icon" role="img" aria-label="Private"><title>Private</title><rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/></svg>';
const SETTINGS_ICON =
  '<svg viewBox="0 0 24 24" class="icon" aria-hidden="true"><path d="M4 7h10M18 7h2M4 17h2M10 17h10"/><circle cx="16" cy="7" r="2"/><circle cx="8" cy="17" r="2"/></svg>';

function renderRooms() {
  const latestByRoom = latestMessageByRoom();
  const myCursor = myReadCursorByRoom();
  const joined = new Set(myMemberships());
  const grouped = new Map();
  for (const room of roomsInServer(state.activeServerId)) {
    const category = room.category?.trim() || '';
    grouped.set(category, [...(grouped.get(category) ?? []), room]);
  }

  const renderRow = room => {
    const latest = latestByRoom.get(room.id);
    const unread =
      state.activeRoomId !== room.id &&
      Boolean(latest) &&
      latest.id > (myCursor.get(room.id) ?? 0n);
    const action = canModerateRoom(room)
      ? `<button class="icon-btn" type="button" data-action="settings" data-room-id="${room.id}" title="Channel settings" aria-label="Channel settings">${SETTINGS_ICON}</button>`
      : joined.has(room.id)
        ? `<button class="icon-btn" type="button" data-action="leave" data-room-id="${room.id}" title="Leave channel" aria-label="Leave channel">×</button>`
        : '';
    return `<li class="room${state.activeRoomId === room.id ? ' active' : ''}${unread ? ' unread' : ''}">
      <button class="room-open" type="button" data-action="open" data-room-id="${room.id}"><span>#</span>${escapeHtml(room.name)}${room.isPrivate ? LOCK_ICON : ''}</button>
      ${action}
    </li>`;
  };

  $('roomList').innerHTML = [...grouped]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(
      ([category, rooms], index) => `
      <h2>${escapeHtml(category || 'Channels')}${index === 0 ? '<button class="icon-btn" type="button" data-action="create" title="Create a channel" aria-label="Create a channel">+</button>' : ''}</h2>
      <ul>${rooms.map(renderRow).join('')}</ul>`
    )
    .join('');
}

function emptyState(content) {
  return `<li class="empty-state">${content}</li>`;
}

function renderMessages() {
  const room = activeRoom();
  const ul = $('messageList');
  $('roomTitle').textContent = room ? `# ${room.name}` : '';
  if (!room) {
    if (!activeServer()) {
      ul.innerHTML = emptyState(
        '<button type="button" class="btn primary" data-empty="server">Add a server</button>'
      );
    } else if (roomsInServer(state.activeServerId).length === 0) {
      ul.innerHTML = emptyState(
        '<button type="button" class="btn primary" data-empty="room">Create a channel</button>'
      );
    } else ul.innerHTML = emptyState('Choose a channel.');
    return;
  }
  const users = userByUserId();
  const roomMessages = state.messages
    .filter(m => m.roomId === room.id)
    .slice(-300);
  if (roomMessages.length === 0) {
    ul.innerHTML = emptyState('No messages yet.');
    return;
  }

  const groupedReactions = new Map();
  for (const r of state.reactions) {
    let byEmoji = groupedReactions.get(r.messageId);
    if (!byEmoji) {
      byEmoji = new Map();
      groupedReactions.set(r.messageId, byEmoji);
    }
    let entry = byEmoji.get(r.emoji);
    if (!entry) {
      entry = { count: 0, mine: false };
      byEmoji.set(r.emoji, entry);
    }
    entry.count++;
    if (r.userId === state.userId) entry.mine = true;
  }

  const groupedAtts = attachmentsByMessage();
  const CHUNK_GAP_MICROS = 5n * 60n * 1_000_000n; // 5 minutes
  const chipMap = new Map(REACTIONS.map(x => [x.id, x.label]));

  let prev = null;
  const html = roomMessages
    .map(m => {
      const authorId = m.authorUserId;
      const name = messageAuthorName(m, users);

      const sameAuthor = prev && prev.authorUserId === authorId;
      const gap = prev
        ? m.createdAt.microsSinceUnixEpoch - prev.createdAt.microsSinceUnixEpoch
        : null;
      const chunkStart =
        !sameAuthor || (gap !== null && gap > CHUNK_GAP_MICROS);
      prev = m;

      const byEmoji = groupedReactions.get(m.id) || new Map();
      const chips = [...byEmoji.entries()]
        .map(
          ([emoji, meta]) =>
            `<button class="reaction" type="button" aria-pressed="${meta.mine}" data-react="${emoji}" data-mid="${m.id.toString()}">${chipMap.get(emoji) || emoji} <span>${meta.count}</span></button>`
        )
        .join('');
      const reactionRow = chips ? `<div class="react-row">${chips}</div>` : '';
      const mine = new Set(
        [...byEmoji.entries()]
          .filter(([, meta]) => meta.mine)
          .map(([emoji]) => emoji)
      );
      const quickReactions = REACTIONS.filter(r => !mine.has(r.id))
        .map(
          r =>
            `<button class="toolbar-react" data-react="${r.id}" data-mid="${m.id.toString()}" title="${r.id}" aria-label="React ${r.id}">${r.label}</button>`
        )
        .join('');
      const editedTag = m.editedAt
        ? ' <span class="edited-tag">(edited)</span>'
        : '';
      const replyRef = renderReplyReference(m, users);

      const isPinned = m.pinnedAt !== undefined && m.pinnedAt !== null;
      const pinIcon = isPinned ? 'active' : '';
      const pinTitle = isPinned ? 'Unpin' : 'Pin';
      const threadMessages = threadMessagesForRoot(m.id);
      const hasThread = threadMessages.length > 0;
      const threadPill = hasThread
        ? `<button type="button" class="thread-link" data-thread="${m.id.toString()}">${threadMessages.length} ${threadMessages.length === 1 ? 'reply' : 'replies'}</button>`
        : '';
      const replySvg =
        '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" width="16" height="16"><polyline points="9 17 4 12 9 7"/><path d="M20 18v-2a4 4 0 0 0-4-4H4"/></svg>';
      const threadSvg =
        '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" width="16" height="16"><path d="M21 15a4 4 0 0 1-4 4H8l-5 3V7a4 4 0 0 1 4-4h10a4 4 0 0 1 4 4z"/><path d="M8 9h8"/><path d="M8 13h5"/></svg>';
      const pinSvg =
        '<svg viewBox="0 0 24 24" fill="currentColor" width="16" height="16"><path d="M16 9V4h1a1 1 0 0 0 0-2H7a1 1 0 0 0 0 2h1v5l-3 3v2h6v6h2v-6h6v-2z"/></svg>';
      const toolbarSep = quickReactions
        ? '<span class="msg-toolbar-sep"></span>'
        : '';
      const toolbar = `<div class="msg-toolbar">
      ${quickReactions}
      ${toolbarSep}
      <button data-reply="${m.id.toString()}" title="Reply" aria-label="Reply">${replySvg}</button>
      <button data-thread="${m.id.toString()}" class="${hasThread ? 'has-thread' : ''}" title="Open thread" aria-label="Open thread">${threadSvg}</button>
      <button data-pin="${m.id.toString()}" class="${pinIcon}" title="${pinTitle}" aria-label="${pinTitle}">${pinSvg}</button>
      ${canEditMessage(m) ? `<button data-edit="${m.id.toString()}" title="Edit" aria-label="Edit">${editIcon()}</button>` : ''}
      ${canDeleteMessage(m) ? `<button data-delete="${m.id.toString()}" title="Delete" aria-label="Delete">${deleteIcon()}</button>` : ''}
    </div>`;
      const pinnedMarker = isPinned
        ? `<span class="pinned" title="Pinned">${pinSvg}</span>`
        : '';

      return `<li class="msg${chunkStart ? ' first' : ''}" data-message-id="${m.id}">
        ${chunkStart ? avatarSwatch(authorId, name) : `<time>${fmtTime(m.createdAt)}</time>`}
        <div class="msg-col">
          ${chunkStart ? `<div class="msg-head"><strong>${escapeHtml(name)}</strong><time>${fmtTime(m.createdAt)}</time></div>` : ''}
          ${replyRef}
          <div class="msg-body">${escapeHtml(m.content)}${editedTag}${pinnedMarker}</div>
          ${renderMessageAttachments(m.id, groupedAtts)}
          ${reactionRow}${threadPill}
        </div>
        ${toolbar}
      </li>`;
    })
    .join('');
  ul.innerHTML = html;
  hydrateAttachmentImages(ul);

  ul.querySelectorAll('[data-react]').forEach(btn => {
    btn.addEventListener('click', () => {
      const mid = BigInt(btn.dataset.mid);
      const emoji = btn.dataset.react;
      try {
        reportAsync('react', window.chat.toggleReaction(mid, emoji));
      } catch (err) {
        showError(`Could not react: ${err.message ?? err}`);
      }
    });
  });
  ul.querySelectorAll('[data-reply]').forEach(btn => {
    btn.addEventListener('click', () => {
      setReplyTarget(BigInt(btn.dataset.reply));
    });
  });
  ul.querySelectorAll('[data-thread]').forEach(btn => {
    btn.addEventListener('click', () => {
      openThread(BigInt(btn.dataset.thread));
    });
  });
  ul.querySelectorAll('[data-jump-message]').forEach(btn => {
    btn.addEventListener('click', () => {
      const target = ul.querySelector(
        `[data-message-id="${btn.dataset.jumpMessage}"]`
      );
      if (target)
        target.scrollIntoView({ block: 'center', behavior: 'smooth' });
    });
  });
  ul.querySelectorAll('[data-pin]').forEach(btn => {
    btn.addEventListener('click', () => {
      const mid = BigInt(btn.dataset.pin);
      const isPinned = btn.classList.contains('active');
      try {
        if (isPinned)
          reportAsync('unpin the message', window.chat.unpinMessage(mid));
        else reportAsync('pin the message', window.chat.pinMessage(mid));
      } catch (err) {
        showError(`Could not pin the message: ${err.message ?? err}`);
      }
    });
  });
  ul.querySelectorAll('[data-edit]').forEach(btn => {
    btn.addEventListener('click', () => {
      setEditTarget(BigInt(btn.dataset.edit));
    });
  });
  ul.querySelectorAll('[data-delete]').forEach(btn => {
    btn.addEventListener('click', async () => {
      if (!confirm('Delete this message?')) return;
      try {
        await window.chat.deleteMessage(BigInt(btn.dataset.delete));
      } catch (err) {
        showError(`Could not delete the message: ${err.message ?? err}`);
      }
    });
  });
}

function closePinnedPanel() {
  $('pinnedPanel').hidden = true;
}
function closeSearchPanel() {
  $('searchPanel').hidden = true;
  $('searchList').innerHTML = '';
}
function renderPinnedPanel() {
  const users = userByUserId();
  const attachments = attachmentsByMessage();
  $('pinnedList').innerHTML =
    state.messages
      .filter(m => m.roomId === state.activeRoomId && m.pinnedAt)
      .sort((a, b) =>
        a.pinnedAt.microsSinceUnixEpoch < b.pinnedAt.microsSinceUnixEpoch
          ? 1
          : -1
      )
      .map(
        m =>
          `<li class="msg">${messagePreview(m, users, renderMessageAttachments(m.id, attachments))}</li>`
      )
      .join('') || emptyState('No pinned messages.');
  hydrateAttachmentImages($('pinnedList'));
}
$('togglePinnedBtn').addEventListener('click', () => {
  if ($('pinnedPanel').hidden) {
    closeSearchPanel();
    renderPinnedPanel();
    $('pinnedPanel').hidden = false;
  } else {
    closePinnedPanel();
  }
});
$('closePinnedBtn').addEventListener('click', closePinnedPanel);

$('searchForm').addEventListener('submit', async e => {
  e.preventDefault();
  const room = activeRoom();
  if (!room) return;
  const q = $('searchInput').value.trim();
  if (!q) {
    closeSearchPanel();
    return;
  }
  closePinnedPanel();
  $('searchHead').textContent = `Search: ${q}`;
  $('searchList').innerHTML = '';
  $('searchPanel').hidden = false;
  try {
    const results = await window.chat.searchMessages(room.id, q);
    const users = userByUserId();
    $('searchList').innerHTML =
      results
        .map(m => `<li class="msg">${messagePreview(m, users)}</li>`)
        .join('') || emptyState('No matches.');
  } catch (err) {
    closeSearchPanel();
    showError(`Could not search: ${err.message ?? err}`);
  }
});
$('closeSearchBtn').addEventListener('click', closeSearchPanel);

function renderTyping() {
  const room = activeRoom();
  if (!room) {
    $('typingLine').textContent = '';
    return;
  }
  const users = userByUserId();
  const typing = typingForRoom(room.id)
    .filter(id => id !== state.userId)
    .map(id => users.get(id)?.displayName || id.slice(-6));
  if (typing.length === 0) $('typingLine').textContent = '';
  else if (typing.length === 1)
    $('typingLine').textContent = `${typing[0]} is typing...`;
  else $('typingLine').textContent = `${typing.length} people are typing...`;
}

function renderMembers() {
  const presenceMap = globalPresenceBySubject();
  const users = userByUserId();
  const rows = roomMembers(state.activeRoomId)
    .map(m => ({
      userId: m.userId,
      name: users.get(m.userId)?.displayName || m.userId.slice(-6),
      status: statusOf(m.userId, presenceMap),
    }))
    .sort((a, b) => a.name.localeCompare(b.name));
  const section = (label, members) =>
    members.length
      ? `<li><h2>${label} (${members.length})</h2></li>${members
          .map(
            m => `<li class="member ${m.status}">
              <span class="member-avatar">${avatarSwatch(m.userId, m.name)}<span class="pip ${m.status}" title="${STATUS_LABELS[m.status]}"></span></span>
              ${escapeHtml(m.name)}
            </li>`
          )
          .join('')}`
      : '';
  $('memberList').innerHTML =
    section(
      'Online',
      rows.filter(m => m.status !== 'offline')
    ) +
    section(
      'Offline',
      rows.filter(m => m.status === 'offline')
    );
}

function scrollMessagesToBottom() {
  const node = $('messageScroll');
  node.scrollTop = node.scrollHeight;
}
function renderServerDirectory() {
  $('serverDirectoryList').innerHTML = state.directory
    .map(
      s =>
        `<li><span>${escapeHtml(s.name)}</span><button type="button" class="btn" data-join-server="${s.id}">Join</button></li>`
    )
    .join('');
}
function renderAll() {
  renderServerRail();
  renderServerDirectory();
  renderSidebarHead();
  renderRooms();
  renderMessages();
  renderTyping();
  renderMembers();
  renderUser();
  updateComposerState();
  renderThreadPanel();
  if (!$('pinnedPanel').hidden) renderPinnedPanel();
}
function escapeHtml(s) {
  return String(s ?? '').replace(
    /[&<>"']/g,
    c =>
      ({
        '&': '&amp;',
        '<': '&lt;',
        '>': '&gt;',
        '"': '&quot;',
        "'": '&#39;',
      })[c]
  );
}

async function scheduleTyping() {
  const room = activeRoom();
  if (!room) return;
  if (typingRoomId !== room.id) stopTypingNow();
  clearTimeout(typingTimer);
  typingTimer = setTimeout(stopTypingNow, 1800);
  const now = performance.now();
  if (typingRoomId === room.id && now - lastTypingUpdate < 1500) return;
  typingRoomId = room.id;
  lastTypingUpdate = now;
  try {
    await window.chat.startTyping(room.id);
  } catch {
    // The connection can close while the typing update is queued.
  }
}

async function stopTypingNow() {
  if (typingRoomId === null) return;
  clearTimeout(typingTimer);
  const roomId = typingRoomId;
  typingRoomId = null;
  try {
    await window.chat.stopTyping(roomId);
  } catch {
    // The connection can close while the typing state is cleared.
  }
}

// Hidden until the session is known, so a signed-in user never sees the sign-in card.
let sessionKnown = false;
function showView() {
  if (!sessionKnown) return;
  $('authView').hidden = state.authenticated;
  $('chatView').hidden = !state.authenticated;
}
window.addEventListener('chat:ready', () => {
  sessionKnown = true;
  showView();
});

window.addEventListener('chat:conn', e => {
  const failed = e.detail.state === 'error';
  $('connection').hidden = !failed;
  if (failed) {
    sessionKnown = true;
    showView();
  }
});

window.addEventListener('chat:data', e => {
  const next = e.detail;
  const roomChanged = state.activeRoomId !== next.activeRoomId;
  applyChatData(next);
  if (roomChanged) {
    clearComposerTarget();
    closeThreadPanel();
  }
  if (state.authenticated && state.activeServerId === null) {
    const mine = myServers();
    if (mine.length > 0) {
      window.chat.setActiveServer(mine[0].id);
      return; // setActiveServer emits another chat:data event.
    }
  }
  if (state.activeServerId !== openedServerId) {
    const [first] = roomsInServer(state.activeServerId);
    if (first || state.activeServerId === null)
      openedServerId = state.activeServerId;
    if (first && state.activeRoomId === null) openRoom(first.id);
  }
  const scroller = $('messageScroll');
  const atBottom =
    scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
  renderAll();
  if (roomChanged || atBottom) scrollMessagesToBottom();
});

window.addEventListener('chat:auth', e => {
  const { user } = e.detail;
  state.authenticated = Boolean(user);
  state.userId = user?.userId || null;
  state.userEmail = user?.email || '';
  if (!user) window.chat?.setActiveRoom(null);
  showView();
  renderAll();
});

$('authLogoutBtn').addEventListener('click', () =>
  reportAsync('sign out', window.chat.logout())
);

$('userMenu').addEventListener('submit', async e => {
  e.preventDefault();
  try {
    await window.chat.setDisplayName($('displayName').value.trim());
    await window.chat.setStatus($('status').value);
    await window.chat.heartbeat();
    $('userMenu').hidden = true;
  } catch (err) {
    showError(`Could not save your profile: ${err.message ?? err}`);
  }
});

for (const [button, modal] of [
  ['closeCreateServerBtn', 'createServerModal'],
  ['closeRenameServerBtn', 'renameServerModal'],
  ['closeCreateRoomBtn', 'createRoomModal'],
  ['closeChannelSettingsBtn', 'channelSettingsModal'],
])
  $(button).addEventListener('click', () => $(modal).close());

function openCreateRoomModal() {
  $('createRoomForm').reset();
  $('createRoomModal').showModal();
}

$('createRoomForm').addEventListener('submit', async e => {
  e.preventDefault();
  const serverId = state.activeServerId;
  const name = $('roomName').value.trim();
  if (!name) return;
  const isPrivate = $('roomPrivate').checked;
  const category = $('roomCategory').value.trim() || undefined;
  const beforeIds = new Set(state.rooms.map(r => r.id.toString()));
  const waitForRoom = e => {
    const match = e.detail.rooms.find(
      r =>
        !beforeIds.has(r.id.toString()) &&
        r.name === name &&
        r.serverId === serverId &&
        r.createdByUserId === state.userId
    );
    if (!match) return;
    window.removeEventListener('chat:data', waitForRoom);
    openRoom(match.id);
  };
  window.addEventListener('chat:data', waitForRoom);
  try {
    await window.chat.createRoom(serverId, name, isPrivate, category);
    $('createRoomModal').close();
  } catch (err) {
    window.removeEventListener('chat:data', waitForRoom);
    showError(`Could not create the channel: ${err.message ?? err}`);
  }
});

function openCreateServerModal() {
  $('createServerForm').reset();
  $('createServerModal').showModal();
}
$('createServerBtn').addEventListener('click', openCreateServerModal);
$('messageList').addEventListener('click', e => {
  const target = e.target.closest('[data-empty]')?.dataset.empty;
  if (target === 'server') openCreateServerModal();
  else if (target === 'room') openCreateRoomModal();
});
$('serverDirectoryList').addEventListener('click', async e => {
  const btn = e.target.closest('[data-join-server]');
  if (!btn) return;
  const serverId = BigInt(btn.dataset.joinServer);
  try {
    await window.chat.joinServer(serverId);
    $('createServerModal').close();
    window.chat.setActiveServer(serverId);
  } catch (err) {
    showError(`Could not join the server: ${err.message ?? err}`);
  }
});
$('createServerForm').addEventListener('submit', async e => {
  e.preventDefault();
  const name = $('serverNameInput').value.trim();
  if (!name) return;
  const waitForServer = e => {
    const match = e.detail.servers.find(
      s => s.name === name && s.createdByUserId === state.userId
    );
    if (!match) return;
    window.removeEventListener('chat:data', waitForServer);
    window.chat.setActiveServer(match.id);
  };
  window.addEventListener('chat:data', waitForServer);
  try {
    await window.chat.createServer(name);
    $('createServerModal').close();
  } catch (err) {
    window.removeEventListener('chat:data', waitForServer);
    showError(`Could not create the server: ${err.message ?? err}`);
  }
});

$('renameServerForm').addEventListener('submit', async e => {
  e.preventDefault();
  const srv = activeServer();
  const name = $('renameServerInput').value.trim();
  try {
    if (srv && name && name !== srv.name)
      await window.chat.renameServer(srv.id, name);
    $('renameServerModal').close();
  } catch (err) {
    showError(`Could not rename the server: ${err.message ?? err}`);
  }
});

for (const [button, menu] of [
  ['serverHeadBtn', 'serverMenu'],
  ['openUserMenuBtn', 'userMenu'],
]) {
  $(button).addEventListener('click', () => {
    $(menu).hidden = !$(menu).hidden;
  });
  document.addEventListener('click', e => {
    if (!e.target.closest(`#${menu}, #${button}`)) $(menu).hidden = true;
  });
  document.addEventListener('keydown', e => {
    if (e.key === 'Escape') $(menu).hidden = true;
  });
}
$('serverMenu').addEventListener('click', async e => {
  const action = e.target.closest('[data-srv-action]')?.dataset.srvAction;
  if (!action) return;
  $('serverMenu').hidden = true;
  const srv = activeServer();
  if (!srv) return;
  if (action === 'rename') {
    $('renameServerInput').value = srv.name;
    $('renameServerModal').showModal();
  } else if (action === 'delete') {
    if (
      !confirm(
        `Delete server "${srv.name}"? This deletes its channels and messages.`
      )
    )
      return;
    try {
      await window.chat.deleteServer(srv.id);
      window.chat.setActiveServer(null);
    } catch (err) {
      showError(`Could not delete the server: ${err.message ?? err}`);
    }
  } else if (action === 'leave') {
    if (!confirm(`Leave "${srv.name}"?`)) return;
    try {
      await window.chat.leaveServer(srv.id);
      window.chat.setActiveServer(null);
    } catch (err) {
      showError(`Could not leave the server: ${err.message ?? err}`);
    }
  }
});

let csRoomId = null;
function openChannelSettings(roomId) {
  const room = state.rooms.find(r => r.id === roomId);
  if (!room) return;
  csRoomId = roomId;
  $('csName').value = room.name;
  $('csCategory').value = room.category || '';
  $('csPrivate').checked = room.isPrivate;
  // Private rooms gain members only through this list.
  const inRoom = new Set(roomMembers(roomId).map(m => m.userId));
  const users = userByUserId();
  const candidates = state.serverMembers.filter(
    m => m.serverId === room.serverId && !inRoom.has(m.userId)
  );
  $('csAddMemberRow').hidden = !room.isPrivate || candidates.length === 0;
  $('csAddMember').innerHTML = candidates
    .map(
      m =>
        `<option value="${escapeHtml(m.userId)}">${escapeHtml(users.get(m.userId)?.displayName || m.userId.slice(-6))}</option>`
    )
    .join('');
  $('channelSettingsModal').showModal();
}
function closeChannelSettings() {
  $('channelSettingsModal').close();
}
$('channelSettingsForm').addEventListener('submit', async e => {
  e.preventDefault();
  if (csRoomId === null) return;
  const room = state.rooms.find(r => r.id === csRoomId);
  if (!room) {
    closeChannelSettings();
    return;
  }
  const newName = $('csName').value.trim();
  const newCategory = $('csCategory').value.trim() || undefined;
  const newPrivate = $('csPrivate').checked;
  try {
    if (newName && newName !== room.name)
      await window.chat.renameRoom(csRoomId, newName);
    if ((room.category || '') !== (newCategory || ''))
      await window.chat.setRoomCategory(csRoomId, newCategory);
    if (newPrivate !== room.isPrivate)
      await window.chat.setRoomPrivacy(csRoomId, newPrivate);
    closeChannelSettings();
  } catch (err) {
    showError(`Could not save the channel: ${err.message ?? err}`);
  }
});
$('csAddMemberBtn').addEventListener('click', async () => {
  const userId = $('csAddMember').value;
  if (csRoomId === null || !userId) return;
  try {
    await window.chat.addRoomMember(csRoomId, userId);
    closeChannelSettings();
  } catch (err) {
    showError(`Could not add this person: ${err.message ?? err}`);
  }
});
$('csDeleteBtn').addEventListener('click', async () => {
  if (csRoomId === null) return;
  const room = state.rooms.find(r => r.id === csRoomId);
  if (!room) return;
  if (!confirm(`Delete #${room.name}? This deletes its messages.`)) return;
  try {
    const deletedId = csRoomId;
    await window.chat.deleteRoom(deletedId);
    closeChannelSettings();
    if (state.activeRoomId === deletedId) window.chat.setActiveRoom(null);
  } catch (err) {
    showError(`Could not delete the channel: ${err.message ?? err}`);
  }
});

$('toggleMembersBtn').addEventListener('click', () => {
  $('workspace').classList.toggle('members-toggled');
});
$('toggleNavBtn').addEventListener('click', () => {
  $('workspace').classList.toggle('nav-open');
});

function renderPendingAtts() {
  const root = $('pendingAttachments');
  if (pendingAtts.length === 0) {
    root.hidden = true;
    root.innerHTML = '';
    return;
  }
  root.hidden = false;
  root.innerHTML = pendingAtts
    .map(
      a =>
        `<span>${escapeHtml(a.name)} <small>${fmtBytes(a.bytes.length)}</small><button class="icon-btn" type="button" data-remove="${a.id}" title="Remove" aria-label="Remove ${escapeHtml(a.name)}">×</button></span>`
    )
    .join('');
  root.querySelectorAll('[data-remove]').forEach(btn => {
    btn.addEventListener('click', () => {
      const id = Number(btn.dataset.remove);
      const idx = pendingAtts.findIndex(p => p.id === id);
      if (idx < 0) return;
      pendingAtts.splice(idx, 1);
      renderPendingAtts();
    });
  });
}

async function readFileAsBytes(file) {
  const buf = await file.arrayBuffer();
  return new Uint8Array(buf);
}

$('attachBtn').addEventListener('click', () => {
  $('attachInput').click();
});
$('attachInput').addEventListener('change', async e => {
  const files = [...(e.target.files || [])];
  e.target.value = '';
  for (const f of files) {
    if (pendingAtts.length >= ATT_MAX_COUNT) {
      showError(`Attach up to ${ATT_MAX_COUNT} files.`);
      break;
    }
    if (f.size > ATT_MAX_BYTES) {
      showError(
        `${f.name} is ${fmtBytes(f.size)}. The limit is ${fmtBytes(ATT_MAX_BYTES)}.`
      );
      continue;
    }
    try {
      const bytes = await readFileAsBytes(f);
      const mimeType = f.type || 'application/octet-stream';
      pendingAtts.push({
        id: ++pendingAttSeq,
        name: f.name,
        mimeType,
        bytes,
      });
    } catch (err) {
      showError(`Could not read ${f.name}: ${err.message ?? err}`);
    }
  }
  renderPendingAtts();
});

function clearPendingAtts() {
  pendingAtts = [];
  renderPendingAtts();
}

async function sendCurrentMessage() {
  const room = activeRoom();
  if (!room) return;
  if (currentSendLimit()) {
    updateComposerState();
    return;
  }
  const content = $('messageInput').value.trim();
  if (editTargetId !== null) {
    if (!content) return;
    try {
      await window.chat.editMessage(editTargetId, content);
      $('messageInput').value = '';
      clearComposerTarget();
      clearPendingAtts();
    } catch (err) {
      console.error('editMessage failed', err);
      showError(`Could not edit the message: ${err.message ?? err}`);
    }
    return;
  }
  const atts = pendingAtts.map(p => ({
    mimeType: p.mimeType,
    filename: p.name,
    bytes: p.bytes,
  }));
  if (!content && atts.length === 0) return;
  const replyTo = replyTargetId === null ? undefined : replyTargetId;
  try {
    await window.chat.sendMessage(room.id, content, replyTo, atts);
    $('messageInput').value = '';
    clearComposerTarget();
    clearPendingAtts();
    stopTypingNow();
    try {
      await window.chat.markRoomRead(room.id);
    } catch (e) {
      console.warn('markRoomRead after send failed', e);
    }
    scrollMessagesToBottom();
  } catch (err) {
    console.error('sendMessage failed', err);
    showError(`Could not send the message: ${err.message ?? err}`);
  }
}

$('composerRow').addEventListener('submit', e => {
  e.preventDefault();
  sendCurrentMessage();
});
$('cancelReplyBtn').addEventListener('click', () => {
  clearComposerTarget();
  $('messageInput').value = '';
});
$('closeThreadBtn').addEventListener('click', closeThreadPanel);
$('threadComposer').addEventListener('submit', async e => {
  e.preventDefault();
  if (activeThreadRootMessageId === null) return;
  if (currentSendLimit()) {
    updateComposerState();
    return;
  }
  const content = $('threadInput').value.trim();
  if (!content) return;
  try {
    if (threadEditTargetId !== null) {
      await window.chat.editThreadMessage(threadEditTargetId, content);
      clearThreadEditTarget();
      return;
    }
    await window.chat.sendThreadMessage(activeThreadRootMessageId, content);
    $('threadInput').value = '';
  } catch (err) {
    console.error('sendThreadMessage failed', err);
    showError(`Could not send the reply: ${err.message ?? err}`);
  }
});
$('messageInput').addEventListener('input', scheduleTyping);
$('messageInput').addEventListener('blur', stopTypingNow);
