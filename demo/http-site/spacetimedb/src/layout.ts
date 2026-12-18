import { fileUrl, type SiteAssets } from './files';
import { html, type Html } from './html';
import { htmlResponse, rel } from './http';
import { ROUTES } from './routes';

const NAV = [
  { route: ROUTES.home, label: 'Posts' },
  { route: ROUTES.db, label: 'Database' },
];

interface PageOptions {
  route: string;
  title: string;
  assets: SiteAssets;
  body: Html;
  script?: boolean;
  status?: number;
}

export function pageResponse({
  route,
  title,
  assets,
  body,
  script: wantsScript = false,
  status = 200,
}: PageOptions) {
  const navLinks = NAV.map(
    item =>
      html`<a href="${rel(route, item.route)}"${item.route === route && html` aria-current="page"`}>${item.label}</a>`
  );

  // no script deployed, no script tag
  const script = wantsScript && assets.js;

  // stops the browser asking for /favicon.ico
  const icon = assets.logo ? fileUrl(route, assets.logo) : 'data:,';

  const markup = html`<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title} | SpacetimeDB pages</title>
<link rel="icon" href="${icon}">
${assets.css && html`<link rel="stylesheet" href="${fileUrl(route, assets.css)}">`}
</head>
<body>
<header class="siteHeader">
<a class="brand" href="${rel(route, ROUTES.home)}">
${assets.logo && html`<img src="${fileUrl(route, assets.logo)}" alt="" width="28" height="28">`}
<span>SpacetimeDB pages</span>
</a>
<nav aria-label="Main">${navLinks}</nav>
</header>
<main>
${body}
</main>
<footer class="siteFooter">Rendered by an HTTP handler inside the database, with no web server in front.</footer>
${script && html`<script type="module" src="${fileUrl(route, script)}"></script>`}
</body>
</html>`;

  return htmlResponse(markup, status, Boolean(script));
}
