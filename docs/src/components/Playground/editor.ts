// The playground's code editor: Monaco, with the TypeScript language service
// set up for a SpacetimeDB module, so it completes the `spacetimedb` API and
// shows type errors. Monaco is served from the docs (static/playground/monaco)
// and only loaded when the drawer first opens.

import type * as Monaco from 'monaco-editor';
import { monacoTheme } from './theme';

export const MODULE_URI = 'file:///src/index.ts';

let monacoReady: Promise<typeof Monaco> | undefined;

function loadMonaco(assetsUrl: string): Promise<typeof Monaco> {
  monacoReady ??= (async () => {
    const { default: loader } = await import('@monaco-editor/loader');
    loader.config({ paths: { vs: `${assetsUrl}monaco/vs` } });
    const monaco = (await loader.init()) as typeof Monaco;
    monaco.editor.defineTheme('spacetimedb', monacoTheme);
    await configureTypeScript(monaco, assetsUrl);
    return monaco;
  })();
  return monacoReady;
}

async function configureTypeScript(monaco: typeof Monaco, assetsUrl: string) {
  // Monaco 0.58 moved the TypeScript API to a top-level namespace.
  const ts = (monaco as any).typescript ?? (monaco.languages as any).typescript;
  const defaults = ts.typescriptDefaults;
  // The same options as the project's tsconfig.json, with `paths` standing in
  // for the package.json exports that this TypeScript resolution ignores.
  defaults.setCompilerOptions({
    target: ts.ScriptTarget.ESNext,
    module: ts.ModuleKind.ESNext,
    moduleResolution: ts.ModuleResolutionKind.NodeJs,
    lib: ['es2021', 'dom'],
    strict: true,
    skipLibCheck: true,
    isolatedModules: true,
    noEmit: true,
    allowNonTsExtensions: true,
    baseUrl: 'file:///',
    paths: {
      'spacetimedb/server': ['node_modules/spacetimedb/dist/server/index'],
      spacetimedb: ['node_modules/spacetimedb/dist/index'],
    },
  });
  defaults.setEagerModelSync(true);
  const res = await fetch(`${assetsUrl}spacetimedb-types.json`);
  if (!res.ok) return; // The editor still works, without the API's types.
  const files: Record<string, string> = await res.json();
  for (const [path, content] of Object.entries(files)) {
    defaults.addExtraLib(content, `file:///node_modules/spacetimedb/${path}`);
  }
}

export interface CodeEditor {
  getText(): string;
  setText(text: string): void;
  dispose(): void;
}

export async function createEditor(
  element: HTMLElement,
  { assetsUrl, value, onChange }: { assetsUrl: string; value: string; onChange(): void }
): Promise<CodeEditor> {
  const monaco = await loadMonaco(assetsUrl);
  const uri = monaco.Uri.parse(MODULE_URI);
  const model = monaco.editor.getModel(uri) ?? monaco.editor.createModel(value, 'typescript', uri);
  if (model.getValue() !== value) model.setValue(value);
  const editor = monaco.editor.create(element, {
    model,
    theme: 'spacetimedb',
    automaticLayout: true,
    minimap: { enabled: false },
    fontFamily: "'Source Code Pro Variable', monospace",
    fontSize: 12.5,
    lineHeight: 20,
    padding: { top: 12, bottom: 12 },
    tabSize: 2,
    scrollBeyondLastLine: false,
    renderLineHighlight: 'all',
    overviewRulerLanes: 0,
    hideCursorInOverviewRuler: true,
    scrollbar: { verticalScrollbarSize: 8, horizontalScrollbarSize: 8, useShadows: false },
    // Suggestions and hovers can extend past the drawer's edges.
    fixedOverflowWidgets: true,
    wordWrap: 'on',
  });
  const changes = model.onDidChangeContent(() => onChange());
  return {
    getText: () => model.getValue(),
    setText: (text) => {
      // As one edit, so Ctrl-Z brings back what the reader had.
      editor.pushUndoStop();
      editor.executeEdits('playground', [{ range: model.getFullModelRange(), text }]);
      editor.pushUndoStop();
    },
    dispose: () => {
      changes.dispose();
      editor.dispose();
    },
  };
}
