import { commentCount } from './comments';
import { findAssets } from './files';
import { html } from './html';
import { requestTarget, seeOther } from './http';
import { pageResponse } from './layout';
import { paragraphs, postUrl } from './posts';
import { ROUTES } from './routes';
import { siteHandler } from './schema';

export const home = siteHandler(ctx => {
  const { assets, posts, files, fileBytes, lastDeploy } = ctx.withTx(tx => {
    const siteFiles = Array.from(tx.db.siteFile.iter());

    return {
      assets: findAssets(tx),
      posts: Array.from(tx.db.post.iter())
        .sort((a, b) =>
          a.publishedAt.microsSinceUnixEpoch <
          b.publishedAt.microsSinceUnixEpoch
            ? 1
            : -1
        )
        .map(post => ({
          slug: post.slug,
          title: post.title,
          summary: paragraphs(post.body)[0],
          publishedAt: post.publishedAt.toDate().toISOString(),
          comments: commentCount(tx, post.slug),
        })),
      files: siteFiles.length,
      fileBytes: siteFiles.reduce((total, file) => total + file.size, 0),
      // iso timestamps sort as text
      lastDeploy: siteFiles
        .map(file => file.updatedAt.toDate().toISOString())
        .sort()
        .pop(),
    };
  });

  const renderedAt = ctx.timestamp.toDate().toISOString();

  const items = posts.map(
    post => html`<li>
<h2><a href="${postUrl(ROUTES.home, post.slug)}">${post.title}</a></h2>
<p class="meta"><time datetime="${post.publishedAt}">${post.publishedAt.slice(0, 10)}</time>, ${post.comments} ${post.comments === 1 ? 'comment' : 'comments'}</p>
<p>${post.summary}</p>
</li>`
  );

  const body = html`<h1>A blog served by SpacetimeDB</h1>
<p class="lead">This whole site comes out of one database. The posts and comments are rows, HTTP handlers render the HTML, and the stylesheet and script are rows too.</p>
<ul class="posts">${items}</ul>
${posts.length === 0 ? html`<p class="empty">No posts yet.</p>` : ''}
<h2>About this site</h2>
<dl class="facts">
<dt>Posts</dt><dd>${posts.length}</dd>
<dt>Deployed files</dt><dd>${files} (${fileBytes} bytes)</dd>
<dt>Last deploy</dt><dd>${lastDeploy ? html`<time datetime="${lastDeploy}">${lastDeploy}</time>` : 'never'}</dd>
<dt>Database identity</dt><dd><code>${ctx.identity.toHexString()}</code></dd>
<dt>Rendered at</dt><dd><time datetime="${renderedAt}">${renderedAt}</time></dd>
</dl>`;

  return pageResponse({ route: ROUTES.home, title: 'Posts', assets, body });
});

// relative links need the trailing slash
export const homeRedirect = siteHandler((_ctx, req) => {
  const { pathname, search } = requestTarget(req);
  const lastSegment = pathname.split('/').pop() ?? '';

  return seeOther(`${lastSegment}/${search === '' ? '' : `?${search}`}`);
});
