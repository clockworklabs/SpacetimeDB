// The playground: a SpacetimeDB server running in the reader's browser, with
// an editor for a TypeScript module and two terminals, in a drawer that any
// docs page can open.
//
// - <PlaygroundDrawer> is mounted once for the whole site (src/theme/Root.tsx),
//   with a floating button that opens it.
// - <CodeBlockActions> wraps every docs code block and adds "Run in terminal"
//   or "Load into editor" to the ones that work in the playground.
// - <Run> and <EditorCode> add those actions explicitly, and <OpenPlayground>
//   opens the drawer when a page loads.

import React, { createContext, ReactNode, useContext, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import clsx from 'clsx';
import useBaseUrl from '@docusaurus/useBaseUrl';
import '@xterm/xterm/css/xterm.css';
import { GUEST_ENV, PROJECT_DIR } from './boot';
import { CodeAction, detectAction, textOf } from './detect';
import { DATABASE } from './starter';
import { playground, TerminalId } from './store';
import { terminalTheme } from './theme';
import styles from './styles.module.css';

// Wide enough for the drawer to sit beside the page instead of over it.
const SIDE_BY_SIDE = '(min-width: 997px)';

function usePlayground() {
  return useSyncExternalStore(playground.subscribe, playground.getState, playground.getState);
}

function useAssetsUrl() {
  return useBaseUrl('/playground/');
}

/** The drawer, mounted once for the whole site. */
export function PlaygroundDrawer() {
  const { open, width } = usePlayground();
  // Mount the panel the first time the drawer opens, then keep it, so the
  // terminals and editor survive closing it.
  const [mounted, setMounted] = useState(false);
  useEffect(() => {
    if (open) setMounted(true);
  }, [open]);

  // Beside the page, the drawer takes its width from the page. This uses a
  // data attribute, because Docusaurus rewrites <html>'s classes on every page.
  useEffect(() => {
    const html = document.documentElement;
    const media = window.matchMedia(SIDE_BY_SIDE);
    const apply = () => {
      if (open && media.matches) html.dataset.playground = 'open';
      else delete html.dataset.playground;
    };
    apply();
    media.addEventListener('change', apply);
    return () => {
      media.removeEventListener('change', apply);
      delete html.dataset.playground;
    };
  }, [open]);
  useEffect(() => {
    if (width) document.documentElement.style.setProperty('--playground-width', `${width}px`);
  }, [width]);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !(e.target as HTMLElement)?.closest?.(`.${styles.drawer}`)) playground.close();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open]);

  return (
    <>
      <PlaygroundButton />
      <aside className={clsx(styles.drawer, open && styles.drawerOpen)} aria-label="Playground" aria-hidden={!open}>
        <Resizer />
        {mounted && <Panel />}
      </aside>
    </>
  );
}

function Resizer() {
  const onPointerDown = (e: React.PointerEvent) => {
    e.preventDefault();
    const handle = e.currentTarget;
    handle.setPointerCapture(e.pointerId);
    document.documentElement.dataset.playgroundResizing = '';
    const move = (ev: PointerEvent) => playground.setWidth(window.innerWidth - ev.clientX);
    const up = () => {
      handle.removeEventListener('pointermove', move);
      handle.removeEventListener('pointerup', up);
      delete document.documentElement.dataset.playgroundResizing;
    };
    handle.addEventListener('pointermove', move);
    handle.addEventListener('pointerup', up);
  };
  return (
    <div
      className={styles.resizer}
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize the playground"
      tabIndex={0}
      onPointerDown={onPointerDown}
      onKeyDown={(e) => {
        const step = e.key === 'ArrowLeft' ? 40 : e.key === 'ArrowRight' ? -40 : 0;
        if (step) playground.setWidth(playground.getState().width + step);
      }}
    />
  );
}

function Panel() {
  const { status } = usePlayground();
  const ready = status === 'ready';
  return (
    <div className={styles.panel}>
      <div className={styles.header}>
        <span className={styles.fileName}>
          <span className={styles.dir}>src/</span>index.ts
        </span>
        <div className={styles.headerActions}>
          <button
            className={styles.publish}
            disabled={!ready}
            onClick={() => void playground.run(1, `spacetime publish ${DATABASE}`)}
          >
            Publish
          </button>
          <button className={styles.close} aria-label="Close the playground" onClick={() => playground.close()}>
            <svg viewBox="0 0 16 16" aria-hidden="true">
              <path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
            </svg>
          </button>
        </div>
      </div>
      <Editor />
      {ready ? (
        <>
          <TerminalPane id={1} />
          <TerminalPane id={2} />
        </>
      ) : (
        <StartScreen />
      )}
    </div>
  );
}

function StartScreen() {
  const assetsUrl = useAssetsUrl();
  const { status, progress, message, error } = usePlayground();
  const start = () => void playground.start(assetsUrl);
  return (
    <div className={styles.start}>
      {status === 'idle' && (
        <>
          <button className={styles.startButton} onClick={start}>
            Start SpacetimeDB
          </button>
          <p className={styles.hint}>Downloads about 100 MB</p>
        </>
      )}
      {status === 'loading' && (
        <div className={styles.loading}>
          <div className={styles.loadingText}>
            <span>{message}</span>
            <span className={styles.percent}>{Math.round(progress * 100)}%</span>
          </div>
          <div
            className={styles.progress}
            role="progressbar"
            aria-label={message}
            aria-valuenow={Math.round(progress * 100)}
            aria-valuemin={0}
            aria-valuemax={100}
          >
            <div className={styles.progressFill} style={{ transform: `scaleX(${progress})` }} />
          </div>
        </div>
      )}
      {status === 'unsupported' && (
        <p className={styles.hint}>
          This browser can't run SpacetimeDB. Use Chrome or Edge 137+, Firefox 153+, or Safari 27+.
        </p>
      )}
      {status === 'error' && (
        <>
          <p className={styles.hint}>SpacetimeDB didn't start.</p>
          <pre className={styles.error}>{error}</pre>
          <button className={styles.startButton} onClick={start}>
            Try again
          </button>
        </>
      )}
    </div>
  );
}

function Editor() {
  const ref = useRef<HTMLDivElement>(null);
  const assetsUrl = useAssetsUrl();
  useEffect(() => {
    let disposed = false;
    let cleanup = () => {};
    (async () => {
      const { createEditor } = await import('./editor');
      if (disposed || !ref.current) return;
      const editor = await createEditor(ref.current, {
        assetsUrl,
        value: playground.getEditorCode(),
        onChange: () => playground.scheduleSave(),
      });
      if (disposed) {
        editor.dispose();
        return;
      }
      const unregister = playground.registerEditor(editor);
      cleanup = () => {
        unregister();
        editor.dispose();
      };
    })();
    return () => {
      disposed = true;
      cleanup();
    };
  }, [assetsUrl]);
  return <div className={styles.editor} ref={ref} />;
}

/** True for a moment after the page sends a command to this terminal. */
function useFlash(id: TerminalId) {
  const { flash } = usePlayground();
  const [on, setOn] = useState(false);
  useEffect(() => {
    if (flash?.terminal !== id) return;
    setOn(true);
    const timer = setTimeout(() => setOn(false), 900);
    return () => clearTimeout(timer);
  }, [flash, id]);
  return on;
}

function TerminalPane({ id }: { id: TerminalId }) {
  const ref = useRef<HTMLDivElement>(null);
  const flashing = useFlash(id);
  useEffect(() => {
    const vm = playground.vm;
    if (!vm || !ref.current) return;
    let disposed = false;
    let cleanup = () => {};
    (async () => {
      const [{ Terminal }, { FitAddon }] = await Promise.all([import('@xterm/xterm'), import('@xterm/addon-fit')]);
      if (disposed || !ref.current) return;
      const element = ref.current;
      const term = new Terminal({
        cursorBlink: true,
        fontFamily: "'Source Code Pro Variable', monospace",
        fontSize: 12.5,
        lineHeight: 1.25,
        theme: terminalTheme,
      });
      const fit = new FitAddon();
      term.loadAddon(fit);
      term.open(element);
      // A closed drawer has no size to fit to.
      const fitIfVisible = () => {
        if (element.clientWidth > 0 && element.clientHeight > 0) fit.fit();
      };
      fitIfVisible();

      let pty: Awaited<ReturnType<typeof vm.spawn>> | undefined;
      const spawn = async () => {
        pty = await vm.spawn('bash', ['-i'], { cwd: PROJECT_DIR, env: GUEST_ENV, cols: term.cols, rows: term.rows });
        const current = pty;
        current.output.pipeTo(new WritableStream({ write: (bytes) => term.write(bytes) })).catch(() => {});
        current.ended
          .catch(() => {})
          .finally(() => {
            if (disposed || pty !== current) return;
            term.write('\r\n\x1b[2m[The shell exited. Starting a new one.]\x1b[0m\r\n');
            void spawn();
          });
      };
      await spawn();
      const input = term.onData((data) => void pty?.write(data));
      const observer = new ResizeObserver(() => {
        fitIfVisible();
        pty?.resize(term.cols, term.rows);
      });
      observer.observe(element);
      const unregister = playground.registerTerminal(id, {
        type: async (text) => {
          await pty?.write(text);
        },
        focus: () => term.focus(),
      });
      cleanup = () => {
        unregister();
        observer.disconnect();
        input.dispose();
        const last = pty;
        pty = undefined;
        void last?.close();
        term.dispose();
      };
    })();
    return () => {
      disposed = true;
      cleanup();
    };
  }, [id]);
  return (
    <div className={styles.terminalPane}>
      <div className={clsx(styles.terminalLabel, flashing && styles.flash)}>Terminal {id}</div>
      <div className={styles.terminal} ref={ref} />
    </div>
  );
}

/** The floating button that opens the drawer, above Ask AI's in the bottom-right corner. */
function PlaygroundButton() {
  const { open } = usePlayground();
  return (
    <button
      type="button"
      className={clsx(styles.fab, open && styles.fabHidden)}
      aria-hidden={open}
      tabIndex={open ? -1 : 0}
      onClick={() => playground.open()}
    >
      Playground
      <svg className={styles.fabIcon} viewBox="0 0 16 16" aria-hidden="true">
        <path d="M3 4.5l3.5 3.5L3 11.5M8.5 12h4.5" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    </button>
  );
}

/** Opens the playground when the page loads, on screens wide enough to read beside it. */
export function OpenPlayground() {
  useEffect(() => {
    if (window.matchMedia(SIDE_BY_SIDE).matches) playground.open();
  }, []);
  return null;
}

// Set inside <Run> and <EditorCode>, so the automatic actions leave their code blocks alone.
const ExplicitAction = createContext(false);

function codeOf(container: HTMLElement | null): string {
  const code = container?.querySelector('pre code') ?? container?.querySelector('pre');
  return (code?.textContent ?? '').replace(/\n+$/, '') + '\n';
}

function PlayIcon() {
  return (
    <svg className={styles.icon} viewBox="0 0 10 10" aria-hidden="true">
      <path d="M2 1.2v7.6L8.6 5z" fill="currentColor" />
    </svg>
  );
}

function ActionTab({ action, getCode }: { action: CodeAction; getCode(): string }) {
  if (action.kind === 'load') {
    return (
      <button className={styles.tab} onClick={() => playground.loadCode(getCode())}>
        Load into editor
      </button>
    );
  }
  return (
    <button
      className={styles.tab}
      onClick={() => void playground.run(action.terminal, getCode().trim(), { interrupt: action.interrupt })}
    >
      <PlayIcon />
      Run in terminal {action.terminal}
    </button>
  );
}

/** Wraps a docs code block, adding a playground action when the block works in the playground. */
export function CodeBlockActions({ children, code }: { children: ReactNode; code: ReactNode }) {
  const explicit = useContext(ExplicitAction);
  const ref = useRef<HTMLDivElement>(null);
  const action = explicit ? null : detectAction(textOf(code));
  if (!action) return <>{children}</>;
  return (
    <div className={styles.codeAction} ref={ref}>
      <ActionTab action={action} getCode={() => codeOf(ref.current)} />
      {children}
    </div>
  );
}

/** Wraps a code block with a button that loads it into the playground's editor. */
export function EditorCode({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  return (
    <ExplicitAction.Provider value={true}>
      <div className={styles.codeAction} ref={ref}>
        <ActionTab action={{ kind: 'load' }} getCode={() => codeOf(ref.current)} />
        {children}
      </div>
    </ExplicitAction.Provider>
  );
}

/** Wraps a one-line command with a button that runs it in a playground terminal. */
export function Run({
  children,
  terminal = 1,
  interrupt = false,
}: {
  children: ReactNode;
  terminal?: TerminalId;
  /** Press Ctrl-C first, to stop what the terminal is running. */
  interrupt?: boolean;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const action = { kind: 'run' as const, terminal, command: '', interrupt };
  return (
    <ExplicitAction.Provider value={true}>
      <div className={styles.codeAction} ref={ref}>
        <ActionTab action={action} getCode={() => codeOf(ref.current)} />
        {children}
      </div>
    </ExplicitAction.Provider>
  );
}

