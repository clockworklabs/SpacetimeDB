import assert from 'node:assert/strict';
import test from 'node:test';
import { chromium } from 'playwright';

import { ACTION_REGISTRY } from '../src/actions/action-catalog.js';
import { executeAction } from '../src/actions/action-contract.js';

// A header toggle that only opens and closes the account panel closes it when a
// failed sign-up left it open on sign-up; reopening shows sign-in. A modal left on
// sign-up covers the toggle until its overlay-close dismisses it, and may drop the
// toggle's ID while it is open. A toggle that opens slowly from a closed panel must
// still be clicked only once.
test('sign-in reopens a toggle that closed a panel left on sign-up', async () => {
  const browser = await chromium.launch({ headless: true });
  try {
    for (const layout of ['left-on-signup', 'modal-on-signup', 'modal-drops-toggle', 'slow-open']) {
      const page = await browser.newPage();
      await page.setContent(`<header><button id="signin-toggle">Sign in</button></header><main></main><script>
        let open = ${layout !== 'slow-open'}, mode = 'signup', clicks = 0;
        const main = document.querySelector('main');
        const modal = ${layout.startsWith('modal')};
        const toggle = document.querySelector('#signin-toggle');
        const render = () => {
          if (${layout === 'modal-drops-toggle'}) toggle.id = open ? '' : 'signin-toggle';
          main.innerHTML = !open ? '' : mode === 'signup'
            ? (modal ? '<div style="position:fixed;inset:0;background:#0008"><button id="overlay-close">x</button>' : '')
              + '<form><input id="signup-username"><button type="button" class="switch">Sign in instead</button></form>'
              + (modal ? '</div>' : '')
            : '<form id="signin"><input id="signin-username"><input id="signin-password"><button id="signin-submit">Go</button></form>';
          const close = document.querySelector('#overlay-close');
          if (close) close.onclick = () => { open = false; render(); };
          const signin = document.querySelector('#signin');
          if (signin) signin.onsubmit = event => { event.preventDefault();
            main.innerHTML = '<strong id="current-user">' + document.querySelector('#signin-username').value + '</strong>'; };
        };
        toggle.onclick = () => {
          window.toggleClicks = ++clicks;
          if (open) { open = false; render(); return; }
          mode = 'signin';
          setTimeout(() => { open = true; render(); }, ${layout === 'slow-open' ? 1500 : 0});
        };
        render();
      </script>`);
      const actor = { page, loc: (id: string) => page.locator(`#${id}`) };
      const capabilities = { actors: { get: () => actor }, 'browser-interaction': {
        defaultWithin: 4000, scopedUser: (user: string) => user, testId: (id: string) => `#${id}`,
        sleep: (ms: number) => page.waitForTimeout(ms),
      } };
      const result = await executeAction(ACTION_REGISTRY, 'signIn',
        { do: 'signIn', actor: 'probe', name: 'customer', exact: true, password: 'secret' }, { capabilities });
      assert.equal(result.status, 'passed', `${layout}: ${JSON.stringify(result.summary)}`);
      assert.equal(await page.locator('#current-user').innerText(), 'customer');
      assert.equal(await page.evaluate(() => (window as unknown as { toggleClicks: number }).toggleClicks),
        layout === 'left-on-signup' ? 2 : 1, layout);
      if (layout.startsWith('modal')) assert.equal(await page.locator('#overlay-close').count(), 0);
      await page.close();
    }
  } finally { await browser.close(); }
});

// Sign-in belongs on the page the application's address opens while signed out; a
// signed-out page elsewhere in the app may offer none. Sign-in opens that page.
test('sign-in opens the application address when the current page has no sign-in', async () => {
  const { createServer } = await import('node:http');
  const server = createServer((_request, response) => {
    response.setHeader('content-type', 'text/html');
    response.end(`<main></main><script>
      const render = () => { document.querySelector('main').innerHTML = location.hash === '#/orders'
        ? '<p>Sign in to see your orders.</p>'
        : '<form id="signin"><input id="signin-username"><input id="signin-password"><button id="signin-submit">Go</button></form>';
        const form = document.querySelector('#signin');
        if (form) form.onsubmit = event => { event.preventDefault();
          document.querySelector('main').innerHTML = '<strong id="current-user">' + form.querySelector('#signin-username').value + '</strong>'; };
      };
      addEventListener('hashchange', render); render();
    </script>`);
  });
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const applicationUrl = `http://127.0.0.1:${(server.address() as { port: number }).port}/`;
  const browser = await chromium.launch({ headless: true });
  try {
    for (const withAddress of [true, false]) {
      const page = await browser.newPage();
      await page.goto(`${applicationUrl}#/orders`);
      const actor = { page, loc: (id: string) => page.locator(`#${id}`) };
      const capabilities = { actors: { get: () => actor }, 'browser-interaction': {
        defaultWithin: 2000, scopedUser: (user: string) => user, testId: (id: string) => `#${id}`,
        sleep: (ms: number) => page.waitForTimeout(ms), ...(withAddress ? { applicationUrl } : {}),
      } };
      const result = await executeAction(ACTION_REGISTRY, 'signIn',
        { do: 'signIn', actor: 'probe', name: 'customer', exact: true, password: 'secret' }, { capabilities });
      assert.equal(result.status, withAddress ? 'passed' : 'failed', JSON.stringify(result.summary));
      if (withAddress) assert.equal(await page.locator('#current-user').innerText(), 'customer');
      await page.close();
    }
  } finally {
    await browser.close();
    await new Promise(resolve => server.close(resolve));
  }
});

// A forced click presses a position, not an element. When a sticky header covers the
// control there, the simultaneous clicks must still reach the control itself.
test('simultaneous clicks reach a control that a sticky header covers', async () => {
  const browser = await chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
    await page.setContent(`<header style="position:sticky;top:0;height:120px;background:#eee">Store</header>
      <div style="height:900px"></div><button id="add">Add</button><div style="height:1500px"></div>
      <script>window.adds = 0; document.querySelector('#add').onclick = () => window.adds++;</script>`);
    await page.evaluate(() => scrollTo(0, (document.querySelector('#add') as HTMLElement).offsetTop - 40));
    const actor = { page, loc: (id: string) => page.locator(`#${id}`) };
    const capabilities = { actors: { get: () => actor }, concurrency: {
      defaultWithin: 4000, dispatch: async () => null, expand: (value: string | undefined) => value,
      sleep: (ms: number) => page.waitForTimeout(ms), testId: (id: string) => `#${id}`,
      hostPressure: () => null,
    } };
    const result = await executeAction(ACTION_REGISTRY, 'clickConcurrently',
      { do: 'clickConcurrently', actors: ['a', 'b'], testid: 'add', settleMs: 0 }, { capabilities });
    assert.equal(result.status, 'passed', JSON.stringify(result.summary));
    assert.equal(await page.evaluate(() => (window as unknown as { adds: number }).adds), 2);
    // A cover that stays would take the press, so the second buyer would never have clicked.
    const pages = [page, await browser.newPage()];
    for (const each of pages) await each.setContent(`<button id="add">Add</button>
      <div id="cover" style="position:fixed;inset:0"><button id="overlay-close">Close</button></div>
      <script>window.adds = 0; document.querySelector('#add').onclick = () => window.adds++;</script>`);
    const shoppers = { ...capabilities, actors: { get: (name: string) => {
      const each = pages[name === 'a' ? 0 : 1]!;
      return { page: each, loc: (id: string) => each.locator(`#${id}`) };
    } } };
    const input = { do: 'clickConcurrently', actors: ['a', 'b'], testid: 'add', settleMs: 0, within: 500 };
    const blocked = await executeAction(ACTION_REGISTRY, 'clickConcurrently', input, { capabilities: shoppers });
    assert.equal(blocked.status, 'failed');
    assert.equal(blocked.finding?.kind, 'control-not-ready');
    for (const each of pages) await each.evaluate(() => { document.querySelector<HTMLElement>('#overlay-close')!.onclick = () => document.querySelector('#cover')!.remove(); });
    assert.equal((await executeAction(ACTION_REGISTRY, 'clickConcurrently', input, { capabilities: shoppers })).status, 'passed');
    for (const each of pages) assert.equal(await each.evaluate(() => (window as unknown as { adds: number }).adds), 1);
  } finally { await browser.close(); }
});

// No instruction asks a sign-up dialog for a close control. One that a refused sign-up
// leaves over the page must not stop the next sign-in.
test('sign-in clears a sign-up dialog that covers the page and cannot be closed', async () => {
  const { createServer } = await import('node:http');
  let stuck = false;
  const server = createServer((_request, response) => {
    response.setHeader('content-type', 'text/html');
    response.end(`<button id="signin-toggle">Sign in</button><button id="signup-toggle">Sign up</button><main></main><script>
      const main = document.querySelector('main');
      const signup = () => { main.innerHTML = '<div style="position:fixed;inset:0;background:#0008"><input id="signup-username"></div>'; };
      document.querySelector('#signup-toggle').onclick = signup;
      document.querySelector('#signin-toggle').onclick = () => {
        main.innerHTML = '<form><input id="signin-username"><input id="signin-password"><button id="signin-submit">Go</button></form>';
        main.querySelector('form').onsubmit = event => { event.preventDefault();
          main.innerHTML = '<strong id="current-user">' + document.querySelector('#signin-username').value + '</strong>'; };
      };
      if (${stuck}) signup();
    </script>`);
  });
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const applicationUrl = `http://127.0.0.1:${(server.address() as { port: number }).port}/`;
  const browser = await chromium.launch({ headless: true });
  try {
    for (stuck of [false, true]) {
      const page = await browser.newPage();
      await page.goto(applicationUrl);
      if (!stuck) await page.click('#signup-toggle');
      const actor = { page, loc: (id: string) => page.locator(`#${id}`) };
      const capabilities = { actors: { get: () => actor }, 'browser-interaction': {
        defaultWithin: 1000, scopedUser: (user: string) => user, testId: (id: string) => `#${id}`,
        sleep: (ms: number) => page.waitForTimeout(ms), applicationUrl,
      } };
      const result = await executeAction(ACTION_REGISTRY, 'signIn',
        { do: 'signIn', actor: 'probe', name: 'customer', exact: true, password: 'secret' }, { capabilities });
      assert.equal(result.status, stuck ? 'failed' : 'passed', JSON.stringify(result.summary));
      if (!stuck) assert.equal(await page.locator('#current-user').innerText(), 'customer');
      await page.close();
    }
  } finally {
    await browser.close();
    await new Promise(resolve => server.close(resolve));
  }
});

test('an error line kept on the page while empty is not an error', async () => {
  const { Actor } = await import('../grader/grade.js');
  const browser = await chromium.launch({ headless: true });
  try {
    const context = await browser.newContext(), page = await context.newPage(), actor = new Actor('a', page, context);
    await actor.ready;
    await page.setContent('<p id="auth-error" style="min-height:1em"></p>');
    assert.equal(await page.locator('#auth-error').isVisible(), true);
    assert.equal(await actor.loc('auth-error').isVisible(), false);
    await page.locator('#auth-error').evaluate(element => { element.textContent = 'Wrong password'; });
    assert.equal(await actor.loc('auth-error').isVisible(), true);
  } finally { await browser.close(); }
});

// A page opened right after a backend restart may still be connecting and ask for another try.
test('sign-in is pressed once more only when the store asks after a backend restart', async () => {
  const browser = await chromium.launch({ headless: true });
  try {
    for (const { restarted, failures, status, presses, slowMs = 0 } of [
      { restarted: true, failures: 0, status: 'failed', presses: 1, slowMs: 3000 },
      { restarted: true, failures: 1, status: 'passed', presses: 2 },
      { restarted: true, failures: 9, status: 'failed', presses: 2 },
      { restarted: false, failures: 1, status: 'failed', presses: 1 },
    ]) {
      const page = await browser.newPage();
      await page.setContent(`<main><form><input id="signin-username"><input id="signin-password">
        <p id="auth-error"></p><button id="signin-submit">Go</button></form></main><script>
        window.presses = 0;
        document.querySelector('form').onsubmit = event => { event.preventDefault();
          if (++window.presses <= ${failures}) document.querySelector('#auth-error').textContent = 'Unable to connect. Please try again.';
          else setTimeout(() => { document.querySelector('main').innerHTML = '<strong id="current-user">' + document.querySelector('#signin-username').value + '</strong>'; }, ${slowMs}); };
      </script>`);
      const actor = { page, loc: (id: string) => page.locator(`#${id}`).filter(id === 'auth-error' ? { hasText: /\S/ } : {}) };
      const capabilities = { actors: { get: () => actor }, 'browser-interaction': {
        defaultWithin: 1000, scopedUser: (user: string) => user, testId: (id: string) => `#${id}`,
        sleep: (ms: number) => page.waitForTimeout(ms), ...(restarted ? { backendRestartedAt: Date.now() } : {}),
      } };
      const result = await executeAction(ACTION_REGISTRY, 'signIn',
        { do: 'signIn', actor: 'probe', name: 'customer', exact: true, password: 'secret' }, { capabilities });
      assert.equal(result.status, status, JSON.stringify(result.summary));
      assert.equal(await page.evaluate(() => (window as unknown as { presses: number }).presses), presses);
      await page.close();
    }
  } finally { await browser.close(); }
});
