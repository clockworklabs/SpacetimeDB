// The interactive tutorial's playground: a SpacetimeDB server running in the
// reader's browser, with an editor for the module and two terminals.
//
// Use <PlaygroundLayout> around a page's content to show the playground next
// to it, <EditorCode> around a code block the reader can load into the
// editor, and <Run> around a command they can run in a terminal.

import React, { ReactNode, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import clsx from 'clsx';
import useBaseUrl from '@docusaurus/useBaseUrl';
import '@xterm/xterm/css/xterm.css';
import { GUEST_ENV, PROJECT_DIR } from './boot';
import { playground, TerminalId } from './store';
import { terminalTheme } from './theme';
import styles from './styles.module.css';

function usePlayground() {
  return useSyncExternalStore(playground.subscribe, playground.getState, playground.getState);
}

/** Lays out a page's content with the playground beside it. */
export function PlaygroundLayout({ children }: { children: ReactNode }) {
  return (
    <div className={styles.layout}>
      <div className={styles.lesson}>{children}</div>
      <aside className={styles.aside}>
        <Playground />
      </aside>
    </div>
  );
}

function Playground() {
  const { status } = usePlayground();
  const ready = status === 'ready';
  return (
    <div className={styles.panel}>
      <div className={styles.header}>
        <span className={styles.fileName}>
          <span className={styles.dir}>src/</span>index.ts
        </span>
        <button
          className={styles.publish}
          disabled={!ready}
          onClick={() => void playground.run(1, 'spacetime publish tutorial')}
        >
          Publish
        </button>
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
  const assetsUrl = useBaseUrl('/playground/');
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
  useEffect(() => {
    let disposed = false;
    let cleanup = () => {};
    (async () => {
      const [{ EditorView }, { editorExtensions }] = await Promise.all([
        import('@codemirror/view'),
        import('./theme'),
      ]);
      const extensions = await editorExtensions(() => playground.scheduleSave());
      if (disposed || !ref.current) return;
      const view = new EditorView({ doc: playground.getInitialCode() ?? '', parent: ref.current, extensions });
      const unregister = playground.registerEditor({
        getText: () => view.state.doc.toString(),
        setText: (text) => view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } }),
      });
      cleanup = () => {
        unregister();
        view.destroy();
      };
    })();
    return () => {
      disposed = true;
      cleanup();
    };
  }, []);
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
      const term = new Terminal({
        cursorBlink: true,
        fontFamily: getComputedStyle(ref.current).getPropertyValue('--clockworklabs-font-source') || 'monospace',
        fontSize: 12.5,
        lineHeight: 1.25,
        theme: terminalTheme,
      });
      const fit = new FitAddon();
      term.loadAddon(fit);
      term.open(ref.current);
      fit.fit();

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
        fit.fit();
        pty?.resize(term.cols, term.rows);
      });
      observer.observe(ref.current);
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

/**
 * Wraps a code block with a button that loads it into the playground's
 * editor. With `initial`, the editor also starts with it.
 */
export function EditorCode({ children, initial = false }: { children: ReactNode; initial?: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (initial) playground.setInitialCode(codeOf(ref.current));
  }, [initial]);
  return (
    <div className={styles.codeAction} ref={ref}>
      <button className={styles.tab} onClick={() => playground.loadCode(codeOf(ref.current))}>
        Load into editor
      </button>
      {children}
    </div>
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
  const { status } = usePlayground();
  const ready = status === 'ready';
  return (
    <div className={styles.codeAction} ref={ref}>
      <button
        className={styles.tab}
        disabled={!ready}
        title={ready ? undefined : 'Start SpacetimeDB first'}
        onClick={() => void playground.run(terminal, codeOf(ref.current).trim(), { interrupt })}
      >
        <PlayIcon />
        Run in terminal {terminal}
      </button>
      {children}
    </div>
  );
}
