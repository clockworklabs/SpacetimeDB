import { actionImplementation } from './action-contract.js';
import { actorFor, browserFor, pad } from './actor-action-runtime.js';
import type { ActorActionArguments, BrowserActorCapabilities } from './actor-action-runtime.js';
import { browserApplicationBoundary } from './browser-action-executors.js';

type ChatArguments<Input extends { readonly actor: string }> =
  ActorActionArguments<Input, BrowserActorCapabilities>;

interface RoomInput {
  readonly actor: string;
  readonly private?: boolean;
  readonly room: string;
}

interface MessageInput {
  readonly actor: string;
  readonly text: string;
}

interface ManyMessagesInput {
  readonly actor: string;
  readonly count: number;
  readonly delayMs?: number;
  readonly prefix: string;
}

async function createRoom({ input, capabilities }: ChatArguments<RoomInput>) {
  const actor = actorFor(capabilities, input.actor);
  const browser = browserFor(capabilities);
  const room = browser.roomName(input.room);
  const nameInput = actor.page.locator(browser.testId('room-name-input')).first();
  if (!(await nameInput.isVisible())) {
    await actor.page.locator(browser.testId('room-create')).first().click();
  }
  await nameInput.fill(room);
  if (input.private) await actor.page.locator(browser.testId('room-private-toggle')).first().click();
  await actor.page.locator(browser.testId('room-name-submit')).first().click();
  await actor.page.locator(browser.testId('room-item'), { hasText: room }).first()
    .waitFor({ state: 'visible', timeout: browser.defaultWithin });
  return { room, private: input.private === true };
}

async function enterRoom({ input, capabilities, signal }: ChatArguments<RoomInput>) {
  const actor = actorFor(capabilities, input.actor);
  const browser = browserFor(capabilities);
  const room = browser.roomName(input.room);
  const item = actor.page.locator(browser.testId('room-item'), { hasText: room }).first();
  await item.waitFor({ state: 'visible', timeout: browser.defaultWithin });
  await item.click();
  const message = actor.loc('message-input');
  if (!(await message.isVisible())) {
    await browser.sleep(750, signal);
    if (!(await message.isVisible())) await item.click();
  }
  await message.waitFor({ state: 'visible', timeout: browser.defaultWithin });
  return { room, entered: true };
}

async function send({ input, capabilities }: ChatArguments<MessageInput>) {
  const message = actorFor(capabilities, input.actor).loc('message-input');
  await message.fill(input.text);
  await message.press('Enter');
  return { sent: input.text };
}

async function sendMany({ input, capabilities, signal }: ChatArguments<ManyMessagesInput>) {
  const actor = actorFor(capabilities, input.actor);
  const browser = browserFor(capabilities);
  const message = actor.loc('message-input');
  for (let index = 1; index <= input.count; index++) {
    await message.fill(`${input.prefix}-${pad(index, input.count)}`);
    await message.press('Enter');
    if (input.delayMs) await browser.sleep(input.delayMs, signal);
  }
  return { sent: input.count, prefix: input.prefix };
}

export const CHAT_ACTION_IMPLEMENTATIONS = Object.freeze({
  createRoom: actionImplementation(browserApplicationBoundary(createRoom)),
  enterRoom: actionImplementation(browserApplicationBoundary(enterRoom)),
  send: actionImplementation(browserApplicationBoundary(send)),
  sendMany: actionImplementation(browserApplicationBoundary(sendMany)),
});
