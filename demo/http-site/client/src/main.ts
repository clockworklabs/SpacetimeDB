import { DbConnection, tables } from './module_bindings';

const status = document.getElementById('live-status');
const list = document.getElementById('comment-list');

type LiveState = 'live' | 'error';

function setStatus(state: LiveState) {
  if (!status) {
    return;
  }

  status.dataset.state = state;
  status.textContent =
    state === 'live'
      ? 'Live, this list updates as people comment'
      : 'Live updates are unavailable, showing the server snapshot';
}

// keep in sync with spacetimedb/src/posts.ts
const displayTime = (iso: string) =>
  `${iso.slice(0, 16).replace('T', ' ')} UTC`;

function commentElement(name: string, message: string, createdAt: Date) {
  const item = document.createElement('li');
  const messageLine = document.createElement('p');
  const metaLine = document.createElement('p');
  const author = document.createElement('strong');
  const authorName = document.createElement('bdi');
  const time = document.createElement('time');

  messageLine.className = 'message';
  messageLine.textContent = message;
  metaLine.className = 'meta';
  authorName.textContent = name;
  author.append(authorName);
  time.dateTime = createdAt.toISOString();
  time.textContent = displayTime(createdAt.toISOString());

  metaLine.append(author, ' ', time);
  item.append(messageLine, metaLine);

  return item;
}

// the cache only holds this post's comments
function render(conn: DbConnection) {
  if (!list) {
    return;
  }

  const comments = Array.from(conn.db.comment.iter()).sort((a, b) =>
    a.id < b.id ? 1 : -1
  );

  list.replaceChildren(
    ...comments.map(comment =>
      commentElement(comment.name, comment.message, comment.createdAt.toDate())
    )
  );

  if (comments.length > 0) {
    document.getElementById('comments-empty')?.remove();
  }
}

const { database, post } = status?.dataset ?? {};

if (database && post) {
  // no token in localStorage, every database on the host shares it
  DbConnection.builder()
    .withUri(location.origin)
    .withDatabaseName(database)
    .onConnect(conn => {
      conn
        .subscriptionBuilder()
        .onApplied(() => {
          render(conn);
          setStatus('live');

          // after the snapshot, or every initial row would render again
          conn.db.comment.onInsert(() => render(conn));
          conn.db.comment.onDelete(() => render(conn));
        })
        .onError(() => setStatus('error'))
        .subscribe(tables.comment.where(row => row.postSlug.eq(post)));
    })
    .onConnectError(() => setStatus('error'))
    .onDisconnect(() => setStatus('error'))
    .build();
}
