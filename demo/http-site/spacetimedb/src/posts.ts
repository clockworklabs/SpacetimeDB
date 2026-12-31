import { SenderError, t, type Request } from 'spacetimedb/server';
import {
  addComment,
  commentsOn,
  MESSAGE_MAX,
  NAME_MAX,
  readComment,
  type CommentForm,
} from './comments';
import { findAssets } from './files';
import { html } from './html';
import {
  formBody,
  jsonResponse,
  rel,
  requestQuery,
  seeOther,
  textResponse,
} from './http';
import { pageResponse } from './layout';
import { requireOwner } from './owner';
import { ROUTES } from './routes';
import spacetimedb, { siteHandler, type SiteHandlerCtx } from './schema';

const SLUG = /^[a-z0-9]+(-[a-z0-9]+)*$/;
const SLUG_MAX = 80;
const TITLE_MAX = 120;
const BODY_MAX = 20_000;
const FORM_BYTES_MAX = 8_000;
const FORM_CONTENT_TYPE = 'application/x-www-form-urlencoded';
const EMPTY_FORM: CommentForm = { name: '', message: '' };

export const putPost = spacetimedb.reducer(
  { slug: t.string(), title: t.string(), body: t.string() },
  (ctx, post) => {
    requireOwner(ctx);

    const { slug } = post;
    const title = post.title.trim();
    const body = post.body.replace(/\r\n?/g, '\n').trim();

    if (!SLUG.test(slug) || slug.length > SLUG_MAX) {
      throw new SenderError(`invalid slug: ${slug}`);
    }

    if (title === '' || title.length > TITLE_MAX) {
      throw new SenderError(
        `invalid title for ${slug}: 1 to ${TITLE_MAX} characters`
      );
    }

    if (body === '' || body.length > BODY_MAX) {
      throw new SenderError(
        `invalid body for ${slug}: 1 to ${BODY_MAX} characters`
      );
    }

    const existing = ctx.db.post.slug.find(slug);

    // a redeploy keeps the original date
    if (existing) {
      ctx.db.post.slug.update({ ...existing, title, body });
    } else {
      ctx.db.post.insert({ slug, title, body, publishedAt: ctx.timestamp });
    }
  }
);

export const prunePosts = spacetimedb.reducer(
  { keep: t.array(t.string()) },
  (ctx, { keep }) => {
    requireOwner(ctx);

    const kept = new Set(keep);
    const stale = Array.from(ctx.db.post.iter()).filter(
      post => !kept.has(post.slug)
    );

    stale.forEach(post => {
      ctx.db.comment.postSlug.delete(post.slug);
      ctx.db.post.slug.delete(post.slug);
    });
  }
);

// no route parameters yet, hence ?slug=
export const postUrl = (from: string, slug: string) =>
  `${rel(from, ROUTES.post)}?slug=${encodeURIComponent(slug)}`;

// a blank line ends a paragraph
export const paragraphs = (body: string) => body.split(/\n\s*\n/);

// keep in sync with client/src/main.ts
const displayTime = (iso: string) =>
  `${iso.slice(0, 16).replace('T', ' ')} UTC`;

const requestSlug = (req: Request) => requestQuery(req)?.get('slug') ?? '';

function postPage(
  ctx: SiteHandlerCtx,
  slug: string,
  form: CommentForm,
  status = 200
) {
  const { assets, post, comments } = ctx.withTx(tx => ({
    assets: findAssets(tx),
    post: tx.db.post.slug.find(slug),
    comments: commentsOn(tx, slug),
  }));

  if (!post) {
    const missing = html`<h1>No such post</h1>
<p><a href="${rel(ROUTES.post, ROUTES.home)}">All posts</a></p>`;

    return pageResponse({
      route: ROUTES.post,
      title: 'No such post',
      assets,
      body: missing,
      status: 404,
    });
  }

  const publishedAt = post.publishedAt.toDate().toISOString();

  const items = comments.map(
    comment => html`<li>
<p class="message">${comment.message}</p>
<p class="meta"><strong><bdi>${comment.name}</bdi></strong> <time datetime="${comment.createdAt}">${displayTime(comment.createdAt)}</time></p>
</li>`
  );

  const body = html`<article class="post">
<h1>${post.title}</h1>
<p class="meta"><time datetime="${publishedAt}">${publishedAt.slice(0, 10)}</time></p>
${paragraphs(post.body).map(paragraph => html`<p>${paragraph}</p>`)}
</article>
<h2 id="comments">Comments</h2>
<form class="commentForm" method="post" action="${postUrl(ROUTES.post, post.slug)}">
${form.error && html`<p class="formError" role="alert">${form.error}</p>`}
<label>Name <input name="name" required maxlength="${NAME_MAX}" value="${form.name}" autocomplete="name"${form.error && html` autofocus`}></label>
<label>Comment <textarea name="message" required maxlength="${MESSAGE_MAX}" rows="3">${form.message}</textarea></label>
<button type="submit">Post comment</button>
</form>
<p class="liveStatus" id="live-status" role="status" data-state="static" data-database="${ctx.identity.toHexString()}" data-post="${post.slug}">Server snapshot</p>
<ol class="comments" id="comment-list">${items}</ol>
${comments.length === 0 ? html`<p class="empty" id="comments-empty">No comments yet.</p>` : ''}`;

  return pageResponse({
    route: ROUTES.post,
    title: post.title,
    assets,
    body,
    script: true,
    status,
  });
}

export const postGet = siteHandler((ctx, req) =>
  postPage(ctx, requestSlug(req), EMPTY_FORM)
);

export const commentsJson = siteHandler((ctx, req) => {
  const slug = requestSlug(req);
  const comments = ctx.withTx(tx =>
    tx.db.post.slug.find(slug) ? commentsOn(tx, slug) : undefined
  );

  return comments
    ? jsonResponse({ comments })
    : jsonResponse({ error: 'no such post' }, 404);
});

export const postComment = siteHandler((ctx, req) => {
  const slug = requestSlug(req);
  const contentType = req.headers.get('content-type') ?? '';

  if (contentType.split(';')[0].trim().toLowerCase() !== FORM_CONTENT_TYPE) {
    return textResponse(415, `expected ${FORM_CONTENT_TYPE}`);
  }

  if (req.bytes().length > FORM_BYTES_MAX) {
    return textResponse(413, 'form too large');
  }

  const form = formBody(req);

  if (!form) {
    return textResponse(400, 'malformed form body');
  }

  const comment = readComment(form);

  if (comment.error) {
    return postPage(ctx, slug, comment, 422);
  }

  const stored = ctx.withTx(tx => {
    if (!tx.db.post.slug.find(slug)) {
      return false;
    }

    addComment(tx, slug, comment);

    return true;
  });

  // the post is gone, same 404 page as a visit
  return stored
    ? seeOther(`${postUrl(ROUTES.post, slug)}#comments`)
    : postPage(ctx, slug, EMPTY_FORM);
});
