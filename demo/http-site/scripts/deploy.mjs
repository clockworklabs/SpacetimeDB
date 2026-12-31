// uploads site/, the bundled browser script and posts/, then removes what is no longer there
// usage: SPACETIMEDB_TOKEN=<owner token> pnpm run deploy <server url> <database>
import { readdir, readFile } from 'node:fs/promises';
import { basename, extname, join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';

const CONTENT_TYPES = {
  '.css': 'text/css; charset=utf-8',
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.json': 'application/json',
  '.txt': 'text/plain; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif',
  '.ico': 'image/x-icon',
  '.woff2': 'font/woff2',
};

// POST /call takes 2 MB of json and bytes go as hex
const FILE_BYTES_MAX = 1_000_000;

// same limits as put_post
const SLUG = /^[a-z0-9]+(-[a-z0-9]+)*$/;
const SLUG_MAX = 80;
const TITLE_MAX = 120;
const BODY_MAX = 20_000;

const [serverArg, database] = process.argv.slice(2);
const token = process.env.SPACETIMEDB_TOKEN;

if (!serverArg || !database || !token) {
  console.error(
    'usage: SPACETIMEDB_TOKEN=<owner token> pnpm run deploy <server url> <database>'
  );
  process.exit(2);
}

const server = serverArg.replace(/\/$/, '');
const root = fileURLToPath(new URL('..', import.meta.url));
const siteDir = join(root, 'site');
const postsDir = join(root, 'posts');

async function callReducer(name, args) {
  const response = await fetch(
    `${server}/v1/database/${database}/call/${name}`,
    {
      method: 'POST',
      headers: {
        authorization: `Bearer ${token}`,
        'content-type': 'application/json',
      },
      body: JSON.stringify(args),
    }
  );

  if (!response.ok) {
    throw new Error(
      `${name} failed with ${response.status}: ${await response.text()}`
    );
  }
}

const bundle = await build({
  entryPoints: [join(root, 'client/src/main.ts')],
  bundle: true,
  format: 'esm',
  target: 'es2022',
  minify: true,
  legalComments: 'none',
  write: false,
});

const sitePaths = (
  await readdir(siteDir, { recursive: true, withFileTypes: true })
)
  .filter(entry => entry.isFile())
  .map(
    entry =>
      `/${relative(siteDir, join(entry.parentPath, entry.name)).split(sep).join('/')}`
  )
  // skip dotfiles
  .filter(path => !path.includes('/.'))
  .sort();

const files = [
  ...(await Promise.all(
    sitePaths.map(async path => ({
      path,
      contentType:
        CONTENT_TYPES[extname(path).toLowerCase()] ??
        'application/octet-stream',
      // as bytes, so line endings are uploaded untouched
      bytes: await readFile(join(siteDir, path)),
    }))
  )),
  {
    path: '/js/app.js',
    contentType: CONTENT_TYPES['.js'],
    bytes: Buffer.from(bundle.outputFiles[0].contents),
  },
];

const postNames = (await readdir(postsDir, { withFileTypes: true }))
  .filter(entry => entry.isFile() && !entry.name.startsWith('.'))
  .map(entry => entry.name)
  .sort();

// a post saved as hello.md would be pruned with its comments
const strays = postNames.filter(name => extname(name) !== '.txt');

// <slug>.txt, title on the first line
const posts = await Promise.all(
  postNames
    .filter(name => !strays.includes(name))
    .map(async name => {
      const [title, ...body] = (
        await readFile(join(postsDir, name), 'utf8')
      ).split('\n');

      return {
        slug: basename(name, '.txt'),
        title: title.trim(),
        body: body.join('\n').replace(/\r\n?/g, '\n').trim(),
      };
    })
);

// check everything first, a failure half way leaves old and new mixed
const problems = [
  ...files.flatMap(file => [
    !/^[!-~]+$/.test(file.path) &&
      `${file.path}: a path is printable ascii without spaces`,
    file.bytes.length > FILE_BYTES_MAX &&
      `${file.path}: ${file.bytes.length} bytes, the limit is ${FILE_BYTES_MAX}`,
  ]),
  ...strays.map(name => `${name}: a post is a file named <slug>.txt`),
  ...posts.flatMap(post => [
    (!SLUG.test(post.slug) || post.slug.length > SLUG_MAX) &&
      `${post.slug}.txt: the name is at most ${SLUG_MAX} lowercase letters, digits and single dashes`,
    (post.title === '' || post.title.length > TITLE_MAX) &&
      `${post.slug}.txt: the first line is the title, 1 to ${TITLE_MAX} characters`,
    (post.body === '' || post.body.length > BODY_MAX) &&
      `${post.slug}.txt: the text after the title is 1 to ${BODY_MAX} characters`,
  ]),
  posts.length === 0 &&
    'posts/ is empty, deploying would remove every post and its comments',
].filter(Boolean);

if (problems.length > 0) {
  console.error(`nothing was deployed\n${problems.join('\n')}`);
  process.exit(1);
}

for (const { path, contentType, bytes } of files) {
  await callReducer('put_file', {
    path,
    contentType,
    bytes: bytes.toString('hex'),
  });

  console.log(`put ${path} (${bytes.length} bytes)`);
}

await callReducer('prune_files', { keep: files.map(file => file.path) });

for (const post of posts) {
  await callReducer('put_post', post);

  console.log(`put post ${post.slug}`);
}

await callReducer('prune_posts', { keep: posts.map(post => post.slug) });

console.log(
  `deployed ${files.length} files and ${posts.length} posts to ${database}`
);
