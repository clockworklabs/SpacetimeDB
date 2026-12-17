import type { Page } from 'playwright';
import { actionImplementation, ActionApplicationFailure } from './action-contract.js';
import { harnessBrowserFailure } from '../evidence/harness-errors.js';
import {
  actorFor,
  browserFor,
  fail,
  inconclusive,
} from './actor-action-runtime.js';
import type { Actor, ActorActionArguments, BrowserActorCapabilities, BrowserCapability, Locator } from './actor-action-runtime.js';
import { browserApplicationBoundary } from './browser-action-executors.js';
import { runApplicationNavigation } from './browser-navigation.js';
import { captureAuthSubmit, hasAuthWriteTarget, observeSigninRequests, stopAuthWriteInventory, withAuthRequestPatch, withAuthSubmitCapture,
  type AuthRequestPatch } from './auth-request-patch.js';
import { beginSpacetimeAuthObservation, confirmSpacetimeSignup } from '../stacks/backends/spacetime-browser-session.js';

interface AccountInput {
  readonly actor: string;
  // False leaves the final session assertion to the next observation.
  readonly awaitSignedIn?: boolean;
  readonly deferAuthFailureToExpect?: boolean;
  readonly exact?: boolean;
  readonly expectFailure?: boolean;
  readonly name: string;
  readonly password?: string;
  readonly settleMs?: number;
  readonly requestPatch?: AuthRequestPatch;
}

type AccountArguments = ActorActionArguments<AccountInput, BrowserActorCapabilities>;
const RESTART_RECONNECT_MS = 60_000;

// The account interface shows sign-in and sign-up on the page the application's address
// opens for a signed-out visitor. Other pages need not offer them, so open that page when
// the current one shows no entry.
async function reachAccountEntry(actor: Actor, browser: BrowserCapability, entry: Locator, signal: AbortSignal,
  reopen = false) {
  const visible = entry.filter({ visible: true }).first();
  if (!reopen) {
    try {
      await visible.waitFor({ state: 'visible', timeout: browser.defaultWithin });
      return;
    } catch (error) {
      if (!(error instanceof Error) || error.name !== 'TimeoutError' || !browser.applicationUrl || !actor.page.goto) throw error;
    }
  }
  await actor.prepareNavigation?.(browser.defaultWithin, signal);
  await runApplicationNavigation(() => actor.page.goto!(browser.applicationUrl!, { waitUntil: 'domcontentloaded', timeout: 20000 }), actor.page);
  await visible.waitFor({ state: 'visible', timeout: browser.defaultWithin });
}

async function finishRegistration(args: AccountArguments, beforeFallback?: () => void): Promise<void> {
  const actor = actorFor(args.capabilities, args.input.actor);
  const browser = browserFor(args.capabilities);
  try {
    // A visible sign-in form alone does not mean the signup request has finished.
    await actor.loc('current-user').or(actor.loc('auth-error')).filter({ visible: true }).first()
      .waitFor({ state: 'visible', timeout: browser.defaultWithin * 2 });
  } catch (error) {
    if (args.signal?.aborted || !(error instanceof Error) || error.name !== 'TimeoutError'
      || 'classification' in error || harnessBrowserFailure(error)) throw error;
    // Registration need not create a session. Use the same credentials once;
    // never retry registration or erase an explicit registration refusal.
    if (await actor.loc('auth-error').isVisible()) return;
    if (!(await actor.loc('signin-username').or(actor.loc('signin-toggle'))
      .filter({ visible: true }).first().isVisible())) return;
    beforeFallback?.();
    await signIn({ ...args, input: { ...args.input, requestPatch: undefined, awaitSignedIn: false } }, true);
  }
}

// A form may lowercase a name or refuse other characters, so only a plain name must survive.
function failChangedUsername(action: string, user: string): never {
  if (!/^[a-z0-9-]+$/.test(user)) {
    inconclusive('invalid-input', { detail: `${action} input changed the requested username; use a compatible scenario account name` });
  }
  fail('interface-invalid', { action, attribute: 'username',
    detail: `the ${action} form changed a username made of lowercase letters, digits, and hyphens` });
}

async function signUp({ input, capabilities, signal }: AccountArguments): Promise<Record<string, unknown>> {
  const actor = actorFor(capabilities, input.actor);
  const browser = browserFor(capabilities);
  const user = input.exact ? input.name : browser.scopedUser(input.name);
  const password = input.password ?? `pw-${user}`;
  if (input.requestPatch) {
    if (!actor.page.route || !actor.page.unroute) throw new Error('Authentication request interception is unavailable');
    const targeted = hasAuthWriteTarget(actor.page);
    const complete = async (receipt: { success?: boolean; status?: number }) => {
      if (receipt.success !== false && (receipt.status ?? 200) < 400) {
        await finishRegistration({ input, capabilities, signal }, () => stopAuthWriteInventory(actor.page));
      }
      await actor.loc('current-user').or(actor.loc('auth-error')).filter({ visible: true }).first()
        .waitFor({ state: 'visible', timeout: browser.defaultWithin * 2 });
    };
    const run = () => signUp({ input: { ...input, requestPatch: undefined, expectFailure: true }, capabilities, signal });
    const patch = input.requestPatch;
    const capture = (submit: () => Promise<Record<string, unknown>>) => withAuthRequestPatch(
      actor.page as Required<Pick<typeof actor.page, 'route' | 'unroute'>>, user, password, patch, submit,
      browser.authRequestPatch, 'signup', undefined, targeted ? complete : undefined);
    if (targeted) return withAuthSubmitCapture(actor.page, run, capture);
    const result = await capture(run);
    await complete(result.requestPatch);
    return result;
  }
  const username = actor.page.locator(browser.testId('signup-username')).first();
  if (!(await username.isVisible())) {
    const toggle = actor.loc('signup-toggle');
    const signInToggle = actor.loc('signin-toggle');
    // A shared authentication dialog may expose signup only after it opens.
    await reachAccountEntry(actor, browser, username.or(toggle).or(signInToggle), signal);
    if (!(await username.isVisible()) && !(await toggle.isVisible())) {
      await signInToggle.click({ timeout: browser.defaultWithin });
      await username.or(toggle).filter({ visible: true }).first()
        .waitFor({ state: 'visible', timeout: browser.defaultWithin });
    }
    if (!(await username.isVisible())) {
      await toggle.click({ timeout: browser.defaultWithin });
      await username.waitFor({ state: 'visible', timeout: browser.defaultWithin });
    }
  }
  await username.fill(user);
  if (await username.inputValue() !== user) failChangedUsername('sign up', user);
  await actor.page.locator(browser.testId('signup-password')).first().fill(password);
  return captureAuthSubmit(actor.page, async () => {
    const observation = beginSpacetimeAuthObservation(actor.page, 'signup', user);
    try {
      await actor.page.locator(browser.testId('signup-submit')).first().click();
      if (input.expectFailure) {
        await browser.sleep(input.settleMs ?? 2000, signal);
        return { user, authenticationPath: 'local-form', expectedFailure: true };
      }
      let usedFallback = false;
      await finishRegistration({ input, capabilities, signal }, () => {
        usedFallback = true;
        observation?.stop();
        stopAuthWriteInventory(actor.page);
      });
      observation?.stop();
      if (input.awaitSignedIn === false) {
        return { user, authenticationPath: 'local-form', submitted: true };
      }
      try {
        await actor.page.locator(browser.testId('current-user')).first()
          .waitFor({ state: 'visible', timeout: browser.defaultWithin * 2 });
      } catch (error) {
        if (!input.deferAuthFailureToExpect || signal?.aborted || !(error instanceof Error) || error.name !== 'TimeoutError'
          || 'classification' in error || harnessBrowserFailure(error)) throw error;
        return { user, authenticationPath: 'local-form', submitted: true };
      }
      const correctUser = (await actor.loc('current-user').innerText()).includes(user);
      await observation?.finish(true, correctUser);
      if (correctUser && usedFallback) confirmSpacetimeSignup(actor.page, user);
      return input.deferAuthFailureToExpect
        ? { user, authenticationPath: 'local-form', submitted: true }
        : { user, authenticationPath: 'local-form', signedUp: true };
    } finally {
      observation?.discard();
    }
  });
}

async function signIn({ input, capabilities, signal }: AccountArguments, acceptRestoredSession = false): Promise<Record<string, unknown>> {
  const actor = actorFor(capabilities, input.actor);
  const browser = browserFor(capabilities);
  const user = input.exact ? input.name : browser.scopedUser(input.name);
  const password = input.password ?? `pw-${user}`;
  const currentUser = actor.page.locator(browser.testId('current-user')).first();
  if (input.requestPatch) {
    if (!actor.page.route || !actor.page.unroute) throw new Error('Authentication request interception is unavailable');
    const result = await withAuthRequestPatch(actor.page as Required<Pick<typeof actor.page, 'route' | 'unroute'>>,
      user, password, input.requestPatch, () => signIn({ input: { ...input, requestPatch: undefined, expectFailure: true }, capabilities, signal }),
      browser.authRequestPatch, 'signin');
    await currentUser.or(actor.loc('auth-error')).filter({ visible: true }).first()
      .waitFor({ state: 'visible', timeout: browser.defaultWithin * 2 });
    return result;
  }
  const restoredSession = async () => {
    if (!acceptRestoredSession || !(await currentUser.isVisible())) return false;
    if (!(await currentUser.innerText()).includes(user)) {
      throw new ActionApplicationFailure(`${actor.name} is already signed in as a different account`);
    }
    return true;
  };
  if (await restoredSession()) return { user, signedIn: false };
  const username = actor.page.locator(browser.testId('signin-username')).first();
  const toggle = actor.loc('signin-toggle');
  const signupUsername = actor.page.locator(browser.testId('signup-username')).first();
  let observation: ReturnType<typeof beginSpacetimeAuthObservation> = null;
  let requests: ReturnType<typeof observeSigninRequests> = null;
  try {
    // An app may drop the toggle's ID while its dialog is open on sign-up.
    const entry = username.or(toggle).or(signupUsername);
    await reachAccountEntry(actor, browser, acceptRestoredSession ? entry.or(currentUser) : entry, signal);
    if (await restoredSession()) return { user, signedIn: false };
    if (!(await username.isVisible())) {
      let signupOpen = await signupUsername.isVisible();
      // A dialog left on sign-up can cover the toggle; its close control dismisses it.
      const overlayClose = actor.loc('overlay-close');
      if (signupOpen && await overlayClose.isVisible()) {
        await overlayClose.click({ timeout: browser.defaultWithin });
        await signupUsername.waitFor({ state: 'hidden', timeout: browser.defaultWithin }).catch(() => {});
        signupOpen = await signupUsername.isVisible();
      }
      try {
        await toggle.click({ timeout: signupOpen ? Math.min(browser.defaultWithin, 5000) : browser.defaultWithin });
      } catch (error) {
        // Nothing asks this dialog for a close control, so open the page again to clear it.
        if (!signupOpen || !(error instanceof Error) || error.name !== 'TimeoutError' || !browser.applicationUrl || !actor.page.goto) throw error;
        signupOpen = false;
        await reachAccountEntry(actor, browser, username.or(toggle), signal, true);
        if (!(await username.isVisible())) await toggle.click({ timeout: browser.defaultWithin });
      }
      // A toggle can close a panel left open on sign-up; opening it again reaches sign-in.
      if (signupOpen && !(await username.waitFor({ state: 'visible', timeout: 1000 }).then(() => true, () => false))
        && !(await signupUsername.isVisible()) && await toggle.isVisible()) {
        await toggle.click({ timeout: browser.defaultWithin });
      }
      await (acceptRestoredSession ? username.or(currentUser).filter({ visible: true }).first() : username)
        .waitFor({ state: 'visible', timeout: browser.defaultWithin });
      if (await restoredSession()) return { user, signedIn: false };
    }
    await username.fill(user);
    if (!input.expectFailure && await username.inputValue() !== user) failChangedUsername('sign in', user);
    await actor.page.locator(browser.testId('signin-password')).first().fill(password);
    observation = beginSpacetimeAuthObservation(actor.page, 'signin', user);
    requests = observeSigninRequests(actor.page as Page, user);
    await actor.page.locator(browser.testId('signin-submit')).first().click();
    if (input.expectFailure) {
      if (!observation) await browser.sleep(input.settleMs ?? 2000, signal);
      if (observation || requests) {
        try { await actor.loc('auth-error').waitFor({ state: 'visible', timeout: Math.min(browser.defaultWithin * 2, 6000) }); }
        catch (error) {
          if (!(error instanceof Error) || error.name !== 'TimeoutError') throw error;
        }
      }
      observation?.stop();
      if (observation || requests) {
        const refused = await actor.loc('auth-error').isVisible() && !(await currentUser.isVisible());
        if (refused) requests?.finish('refused');
        await observation?.finish(false, refused);
      }
      return { user, authenticationPath: 'local-form', expectedFailure: true };
    }
    if (input.awaitSignedIn === false) {
      observation?.discard();
      return { user, authenticationPath: 'local-form', submitted: true };
    }
    // A page opened right after a backend restart may still be connecting and ask the customer
    // to try again. Press once more; a store that still cannot sign in fails below.
    let deadline = Date.now() + browser.defaultWithin * 2;
    if (!input.deferAuthFailureToExpect && Date.now() - (browser.backendRestartedAt ?? 0) < RESTART_RECONNECT_MS) {
      const refusal = actor.loc('auth-error');
      await currentUser.or(refusal).filter({ visible: true }).first()
        .waitFor({ state: 'visible', timeout: browser.defaultWithin * 2 }).catch(() => {});
      if (await refusal.isVisible() && !(await currentUser.isVisible())) {
        await browser.sleep(3000, signal);
        if (await username.isVisible() && !(await currentUser.isVisible())) {
          await username.fill(user);
          await actor.page.locator(browser.testId('signin-password')).first().fill(password);
          await actor.page.locator(browser.testId('signin-submit')).first().click();
        }
        deadline = Date.now() + browser.defaultWithin * 2;
      }
    }
    try {
      await currentUser.waitFor({ state: 'visible', timeout: Math.max(1, deadline - Date.now()) });
    } catch (error) {
      if (!input.deferAuthFailureToExpect || signal?.aborted || !(error instanceof Error) || error.name !== 'TimeoutError'
        || 'classification' in error || harnessBrowserFailure(error)) throw error;
      observation?.discard();
      return { user, authenticationPath: 'local-form', submitted: true };
    }
    observation?.stop();
    const correctUser = (await currentUser.innerText()).includes(user);
    if (correctUser) requests?.finish('accepted');
    await observation?.finish(true, correctUser);
    if (correctUser) confirmSpacetimeSignup(actor.page, user);
    return input.deferAuthFailureToExpect
      ? { user, authenticationPath: 'local-form', submitted: true }
      : { user, authenticationPath: 'local-form', signedIn: true };
  } catch (error) {
    observation?.discard();
    // Restoration can remove the form between the readiness check and an interaction.
    if (!signal?.aborted && error instanceof Error && error.name === 'TimeoutError'
      && !('classification' in error) && !harnessBrowserFailure(error) && await restoredSession()) {
      return { user, signedIn: false };
    }
    throw error;
  } finally {
    requests?.stop();
  }
}

async function ensureSignedIn({ input, capabilities, signal }:
    ActorActionArguments<AccountInput & { readonly readyTestid: string }, BrowserActorCapabilities>) {
  const actor = actorFor(capabilities, input.actor);
  const browser = browserFor(capabilities);
  const result = await signIn({ input, capabilities, signal }, true);
  if (!result.signedIn) return { restored: false, user: result.user };
  await actor.page.locator(browser.testId(input.readyTestid)).first()
    .waitFor({ state: 'attached', timeout: browser.defaultWithin });
  await browser.sleep(input.settleMs ?? 1500, signal);
  return { restored: true, user: result.user };
}

export const ACCOUNT_ACTION_IMPLEMENTATIONS = Object.freeze({
  ensureSignedIn: actionImplementation(browserApplicationBoundary(ensureSignedIn)),
  signIn: actionImplementation(browserApplicationBoundary(signIn)),
  signUp: actionImplementation(browserApplicationBoundary(signUp)),
});
