import type { AlgebraicType, Identity, Timestamp } from 'spacetimedb';
import { findAssets } from './files';
import { html, type Html } from './html';
import { rel, requestQuery } from './http';
import { pageResponse } from './layout';
import { ROUTES } from './routes';
import { catalog, siteHandler, type SiteHandlerCtx } from './schema';

const PAGE_ROWS = 50;
const CELL_CHARS_MAX = 200;

const SPECIAL_PRODUCTS = new Map([
  ['__identity__', 'Identity'],
  ['__connection_id__', 'ConnectionId'],
  ['__timestamp_micros_since_unix_epoch__', 'Timestamp'],
  ['__time_duration_micros__', 'TimeDuration'],
  ['__uuid__', 'Uuid'],
]);

type CellValue =
  | string
  | number
  | bigint
  | boolean
  | null
  | undefined
  | Uint8Array
  | Identity
  | Timestamp
  | CellValue[]
  | { [key: string]: CellValue };

// duck typed, importing the classes from 'spacetimedb' bundles a second copy and instanceof fails
const isIdentity = (value: object): value is Identity => 'toHexString' in value;
const isTimestamp = (value: object): value is Timestamp => 'toDate' in value;

// camelCase accessor to snake_case column
const columnName = (accessor: string) =>
  accessor.replace(/[A-Z]/g, letter => `_${letter.toLowerCase()}`);

const clip = (text: string) =>
  text.length > CELL_CHARS_MAX
    ? `${text.slice(0, CELL_CHARS_MAX)} (+${text.length - CELL_CHARS_MAX} more)`
    : text;

function typeName(type: AlgebraicType): string {
  switch (type.tag) {
    case 'Array':
      return type.value.tag === 'U8'
        ? 'Bytes'
        : `Array<${typeName(type.value)}>`;
    case 'Product':
      return (
        SPECIAL_PRODUCTS.get(type.value.elements[0]?.name ?? '') ?? 'Product'
      );
    case 'Sum': {
      const [first, second] = type.value.variants;

      return first?.name === 'some' && second?.name === 'none'
        ? `Option<${typeName(first.algebraicType)}>`
        : 'Sum';
    }
    default:
      return type.tag;
  }
}

function formatCell(value: CellValue) {
  if (value === null || value === undefined) {
    return '';
  }

  if (typeof value !== 'object') {
    return clip(String(value));
  }

  if (value instanceof Uint8Array) {
    return `${value.length} bytes`;
  }

  if (isIdentity(value)) {
    return value.toHexString();
  }

  if (isTimestamp(value)) {
    return value.toDate().toISOString();
  }

  return clip(
    JSON.stringify(value, (_key, inner) =>
      typeof inner === 'bigint' ? inner.toString() : inner
    )
  );
}

const describe = (entry: (typeof catalog)[number]) => ({
  accessor: entry.accessor,
  name: entry.options.name,
  isPublic: 'public' in entry.options && entry.options.public,
  columns: entry.table.rowSpacetimeType.elements.map(column => ({
    name: columnName(column.name ?? ''),
    type: typeName(column.algebraicType),
  })),
});

const tableUrl = (from: string, name: string, offset = 0) =>
  `${rel(from, ROUTES.dbTable)}?name=${encodeURIComponent(name)}${offset > 0 ? `&offset=${offset}` : ''}`;

function tableErrorPage(
  ctx: SiteHandlerCtx,
  title: string,
  body: Html,
  status: number
) {
  const assets = ctx.withTx(findAssets);

  return pageResponse({ route: ROUTES.dbTable, title, assets, body, status });
}

export const dbIndex = siteHandler(ctx => {
  const tables = catalog.map(describe);

  // private tables are not counted
  const { assets, counts } = ctx.withTx(tx => ({
    assets: findAssets(tx),
    counts: new Map(
      tables
        .filter(table => table.isPublic)
        .map(table => [table.name, tx.db[table.accessor].count()])
    ),
  }));

  const rows = tables.map(
    table => html`<tr>
<td>${table.isPublic ? html`<a href="${tableUrl(ROUTES.db, table.name)}"><code>${table.name}</code></a>` : html`<code>${table.name}</code>`}</td>
<td>${table.isPublic ? 'public' : 'private'}</td>
<td class="number">${counts.get(table.name) ?? html`<span class="muted">hidden</span>`}</td>
<td>${table.columns.map(column => html`<span class="column"><code>${column.name}</code> <span class="muted">${column.type}</span></span>`)}</td>
</tr>`
  );

  const body = html`<h1>Database</h1>
<p class="lead">These are the tables of the database serving this page. Public tables can be browsed. Private ones are listed with their columns only, because a handler cannot tell who is asking.</p>
<div class="tableScroll">
<table class="tableList">
<thead><tr><th scope="col">Table</th><th scope="col">Access</th><th scope="col" class="number">Rows</th><th scope="col">Columns</th></tr></thead>
<tbody>${rows}</tbody>
</table>
</div>`;

  return pageResponse({ route: ROUTES.db, title: 'Database', assets, body });
});

export const dbTable = siteHandler((ctx, req) => {
  const query = requestQuery(req);
  const name = query?.get('name') ?? '';
  const table = catalog
    .map(describe)
    .find(candidate => candidate.name === name);
  const back = html`<p><a href="${rel(ROUTES.dbTable, ROUTES.db)}">All tables</a></p>`;

  if (!table) {
    return tableErrorPage(
      ctx,
      'No such table',
      html`<h1>No such table</h1><p>There is no table named <code>${name}</code>.</p>${back}`,
      404
    );
  }

  if (!table.isPublic) {
    return tableErrorPage(
      ctx,
      table.name,
      html`<h1><code>${table.name}</code></h1><p>This table is private, so its rows are not shown here.</p>${back}`,
      403
    );
  }

  const offsetParam = query?.get('offset') ?? '';
  const offset = /^\d{1,9}$/.test(offsetParam) ? Number(offsetParam) : 0;

  const { assets, total, rows } = ctx.withTx(tx => {
    const view = tx.db[table.accessor];
    const rowCount = Number(view.count());
    const pageRows: string[][] = [];
    let index = 0;

    for (const row of offset < rowCount ? view.iter() : []) {
      if (index >= offset + PAGE_ROWS) {
        break;
      }

      if (index >= offset) {
        pageRows.push(Object.values(row).map(formatCell));
      }

      index++;
    }

    return { assets: findAssets(tx), total: rowCount, rows: pageRows };
  });

  const last = Math.min(offset + rows.length, total);
  const emptySummary =
    total === 0
      ? 'This table has no rows'
      : `No rows from row ${offset + 1} on, the table has ${total}`;
  const summary =
    rows.length === 0
      ? emptySummary
      : `Rows ${offset + 1} to ${last} of ${total}`;

  // from past the end, go back to the last page with rows
  const previousOffset = Math.max(
    Math.floor((Math.min(offset, total) - 1) / PAGE_ROWS) * PAGE_ROWS,
    0
  );
  const previous =
    offset > 0 &&
    html`<a href="${tableUrl(ROUTES.dbTable, table.name, previousOffset)}" rel="prev">Previous</a>`;
  const next =
    last < total &&
    html`<a href="${tableUrl(ROUTES.dbTable, table.name, offset + PAGE_ROWS)}" rel="next">Next</a>`;

  const body = html`<h1><code>${table.name}</code></h1>
${back}
<p class="muted">${summary}</p>
<div class="tableScroll">
<table>
<thead><tr>${table.columns.map(column => html`<th scope="col">${column.name} <span class="muted">${column.type}</span></th>`)}</tr></thead>
<tbody>${rows.map(row => html`<tr>${row.map(cell => html`<td>${cell}</td>`)}</tr>`)}</tbody>
</table>
</div>
${(previous || next) && html`<nav class="pager" aria-label="Pages">${previous}${next}</nav>`}`;

  return pageResponse({
    route: ROUTES.dbTable,
    title: table.name,
    assets,
    body,
  });
});
