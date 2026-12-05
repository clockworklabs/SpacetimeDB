// State shared by the playground drawer and the code blocks that send it
// commands or code. The drawer is mounted once for the whole site, so this
// is a module-level singleton, and it survives navigation between pages.

import type { KernelInstance as Kernel } from 'unkernel';
import { STARTER_MODULE } from './starter';

export type Status = 'idle' | 'loading' | 'ready' | 'unsupported' | 'error';
export type TerminalId = 1 | 2;

export interface PlaygroundState {
  status: Status;
  /** 0 to 1, while loading. */
  progress: number;
  message: string;
  error?: string;
  /** Whether the drawer is showing. */
  open: boolean;
  /** The drawer's width in pixels, on wide screens. */
  width: number;
  /** The terminal that last received a command from the page, to highlight it briefly. */
  flash?: { terminal: TerminalId; at: number };
}

export interface TerminalHandle {
  /** Types text into the terminal's shell. */
  type(text: string): Promise<void>;
  focus(): void;
}

export interface EditorHandle {
  getText(): string;
  setText(text: string): void;
}

interface PendingRun {
  terminal: TerminalId;
  command: string;
  interrupt: boolean;
}

const WIDTH_KEY = 'spacetimedb-playground-width';
export const MIN_WIDTH = 380;

let state: PlaygroundState = { status: 'idle', progress: 0, message: '', open: false, width: 0 };
const listeners = new Set<() => void>();
const terminals = new Map<TerminalId, TerminalHandle>();
let editor: EditorHandle | undefined;
// What the editor shows when it first mounts: the starter module, or code a
// page sent before the drawer was ever opened.
let editorCode = STARTER_MODULE;
let vm: Kernel | undefined;
let saveTimer: ReturnType<typeof setTimeout> | undefined;
// A command clicked before SpacetimeDB was ready; it runs once its terminal opens.
let pending: PendingRun | undefined;

function setState(next: Partial<PlaygroundState>) {
  state = { ...state, ...next };
  listeners.forEach((l) => l());
}

function defaultWidth() {
  const saved = Number(globalThis.localStorage?.getItem(WIDTH_KEY));
  if (saved >= MIN_WIDTH) return saved;
  return Math.round(Math.min(680, Math.max(MIN_WIDTH, window.innerWidth * 0.42)));
}

export const playground = {
  getState: () => state,
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  },
  get vm() {
    return vm;
  },

  open() {
    if (!state.open) setState({ open: true, width: state.width || defaultWidth() });
  },
  close() {
    setState({ open: false });
  },
  toggle() {
    if (state.open) playground.close();
    else playground.open();
  },
  setWidth(width: number) {
    const max = Math.max(MIN_WIDTH, window.innerWidth - 480);
    const clamped = Math.round(Math.min(max, Math.max(MIN_WIDTH, width)));
    setState({ width: clamped });
    globalThis.localStorage?.setItem(WIDTH_KEY, String(clamped));
  },

  async start(assetsUrl: string) {
    if (state.status === 'loading' || state.status === 'ready') return;
    setState({ status: 'loading', progress: 0, message: 'Starting', error: undefined });
    try {
      const { boot, UnsupportedBrowserError } = await import('./boot');
      try {
        vm = await boot({
          assetsUrl,
          moduleSource: editor?.getText() ?? editorCode,
          onProgress: ({ fraction, message }) => setState({ progress: fraction, message }),
        });
      } catch (e) {
        if (e instanceof UnsupportedBrowserError) {
          setState({ status: 'unsupported', error: e.message });
          return;
        }
        throw e;
      }
      setState({ status: 'ready', progress: 1, message: '' });
    } catch (e) {
      console.error(e);
      setState({ status: 'error', error: e instanceof Error ? e.message : String(e) });
    }
  },

  registerTerminal(id: TerminalId, handle: TerminalHandle) {
    terminals.set(id, handle);
    if (pending?.terminal === id) {
      const { command, interrupt } = pending;
      pending = undefined;
      void playground.run(id, command, { interrupt });
    }
    return () => {
      terminals.delete(id);
    };
  },

  registerEditor(handle: EditorHandle) {
    editor = handle;
    return () => {
      if (editor === handle) {
        editorCode = handle.getText();
        editor = undefined;
      }
    };
  },

  /** The code the editor starts with when it mounts. */
  getEditorCode: () => editor?.getText() ?? editorCode,

  /** Replaces the editor's contents (the guest's copy follows) and shows the drawer. */
  loadCode(code: string) {
    editorCode = code;
    editor?.setText(code);
    playground.open();
  },

  /** Called on every edit: saves the module to the guest shortly after typing stops. */
  scheduleSave() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => void playground.save(), 300);
  },

  async save() {
    clearTimeout(saveTimer);
    if (!vm || !editor) return;
    const { writeModule } = await import('./boot');
    await writeModule(vm, editor.getText());
  },

  /**
   * Types a command into a terminal and runs it, opening the drawer. Before
   * SpacetimeDB is ready, the command waits and runs once it is.
   */
  async run(id: TerminalId, command: string, { interrupt = false } = {}) {
    playground.open();
    const terminal = terminals.get(id);
    if (state.status !== 'ready' || !terminal) {
      pending = { terminal: id, command, interrupt };
      return;
    }
    // Pending edits must reach the guest before a command like `spacetime publish` reads them.
    await playground.save();
    if (interrupt) {
      // Ctrl-C stops whatever the terminal is running, such as `spacetime subscribe`.
      await terminal.type('\x03');
      await new Promise((r) => setTimeout(r, 300));
    }
    await terminal.type(command + '\r');
    setState({ flash: { terminal: id, at: Date.now() } });
    terminal.focus();
  },
};
