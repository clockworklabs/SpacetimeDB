// State shared by the playground and the lesson's buttons on the same page.
// One playground exists per page, so this is a module-level singleton.

import type { KernelInstance as Kernel } from 'unkernel';

export type Status = 'idle' | 'loading' | 'ready' | 'unsupported' | 'error';

export interface PlaygroundState {
  status: Status;
  /** 0 to 1, while loading. */
  progress: number;
  message: string;
  error?: string;
  /** The terminal that last received a command from the page, to highlight it briefly. */
  flash?: { terminal: TerminalId; at: number };
}

export type TerminalId = 1 | 2;

export interface TerminalHandle {
  /** Types text into the terminal's shell. */
  type(text: string): Promise<void>;
  focus(): void;
}

export interface EditorHandle {
  getText(): string;
  setText(text: string): void;
}

let state: PlaygroundState = { status: 'idle', progress: 0, message: '' };
const listeners = new Set<() => void>();
const terminals = new Map<TerminalId, TerminalHandle>();
let editor: EditorHandle | undefined;
let initialCode: string | undefined;
let vm: Kernel | undefined;
let saveTimer: ReturnType<typeof setTimeout> | undefined;

function setState(next: Partial<PlaygroundState>) {
  state = { ...state, ...next };
  listeners.forEach((l) => l());
}

export const playground = {
  getState: () => state,
  subscribe(listener: () => void) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  get vm() {
    return vm;
  },

  async start(assetsUrl: string) {
    if (state.status === 'loading' || state.status === 'ready') return;
    setState({ status: 'loading', progress: 0, message: 'Starting', error: undefined });
    try {
      const { boot, UnsupportedBrowserError } = await import('./boot');
      try {
        vm = await boot({
          assetsUrl,
          moduleSource: editor?.getText() ?? initialCode ?? '',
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
    return () => terminals.delete(id);
  },

  registerEditor(handle: EditorHandle) {
    editor = handle;
    if (initialCode !== undefined) handle.setText(initialCode);
    return () => {
      if (editor === handle) editor = undefined;
    };
  },

  /** The code block that the editor starts with. The first one registered wins. */
  setInitialCode(code: string) {
    if (initialCode !== undefined) return;
    initialCode = code;
    editor?.setText(code);
  },

  getInitialCode: () => initialCode,

  /** Replaces the editor's contents (the guest's copy follows). */
  loadCode(code: string) {
    editor?.setText(code);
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

  /** Types a command into a terminal and runs it. */
  async run(id: TerminalId, command: string, { interrupt = false } = {}) {
    const terminal = terminals.get(id);
    if (state.status !== 'ready' || !terminal) return false;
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
    return true;
  },
};
