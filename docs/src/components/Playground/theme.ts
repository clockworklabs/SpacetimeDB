// Colors for the editor and terminals. They follow the docs' code blocks:
// Dracula syntax colors on the site's code background.

export const colors = {
  background: '#0e161a', // --clockworklabs-color-shade6
  activeLine: '#121e24', // --clockworklabs-color-shade4
  selection: '#1f3a48',
  gutter: '#3d4a56',
  foreground: '#f8f8f2',
  comment: '#6272a4',
  cyan: '#8be9fd',
  green: '#50fa7b',
  orange: '#ffb86c',
  pink: '#ff79c6',
  purple: '#bd93f9',
  red: '#ff5555',
  yellow: '#f1fa8c',
  accent: '#4cf490', // --clockworklabs-color-green
};

export const terminalTheme = {
  background: colors.background,
  foreground: '#d6dbe4',
  cursor: colors.accent,
  cursorAccent: colors.background,
  selectionBackground: colors.selection,
  black: '#21222c',
  red: colors.red,
  green: colors.accent,
  yellow: colors.yellow,
  blue: colors.purple,
  magenta: colors.pink,
  cyan: colors.cyan,
  white: '#f8f8f2',
  brightBlack: '#6272a4',
  brightRed: '#ff6e6e',
  brightGreen: '#69ff94',
  brightYellow: '#ffffa5',
  brightBlue: '#d6acff',
  brightMagenta: '#ff92df',
  brightCyan: '#a4ffff',
  brightWhite: '#ffffff',
};

export async function editorExtensions(onChange: () => void) {
  const [view, commands, language, { javascript }, { tags }] = await Promise.all([
    import('@codemirror/view'),
    import('@codemirror/commands'),
    import('@codemirror/language'),
    import('@codemirror/lang-javascript'),
    import('@lezer/highlight'),
  ]);
  const { EditorView, keymap, lineNumbers, highlightActiveLine, highlightActiveLineGutter, drawSelection } = view;
  const { HighlightStyle, syntaxHighlighting, bracketMatching, indentOnInput } = language;

  const highlight = HighlightStyle.define([
    { tag: [tags.keyword, tags.operatorKeyword, tags.modifier, tags.controlKeyword], color: colors.pink },
    { tag: [tags.string, tags.special(tags.string)], color: colors.yellow },
    { tag: [tags.function(tags.variableName), tags.function(tags.propertyName)], color: colors.green },
    { tag: [tags.number, tags.bool, tags.null], color: colors.purple },
    { tag: [tags.typeName, tags.className], color: colors.cyan, fontStyle: 'italic' },
    { tag: [tags.comment], color: colors.comment, fontStyle: 'italic' },
    { tag: [tags.propertyName], color: colors.foreground },
    { tag: [tags.operator], color: colors.pink },
  ]);

  const theme = EditorView.theme(
    {
      '&': { height: '100%', color: colors.foreground, backgroundColor: colors.background, fontSize: '12.5px' },
      '.cm-scroller': { overflow: 'auto', fontFamily: 'var(--clockworklabs-font-source)', lineHeight: '1.6' },
      '.cm-content': { padding: '12px 0', caretColor: colors.accent },
      '.cm-gutters': { backgroundColor: colors.background, color: colors.gutter, border: 'none' },
      '.cm-lineNumbers .cm-gutterElement': { padding: '0 12px 0 16px' },
      '.cm-activeLine': { backgroundColor: colors.activeLine },
      '.cm-activeLineGutter': { backgroundColor: colors.activeLine, color: '#6f7987' },
      '&.cm-focused': { outline: 'none' },
      '&.cm-focused .cm-cursor': { borderLeftColor: colors.accent },
      '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection': {
        backgroundColor: colors.selection,
      },
      '.cm-matchingBracket': { backgroundColor: 'transparent', outline: `1px solid ${colors.gutter}` },
    },
    { dark: true }
  );

  return [
    lineNumbers(),
    highlightActiveLine(),
    highlightActiveLineGutter(),
    drawSelection(),
    commands.history(),
    indentOnInput(),
    bracketMatching(),
    keymap.of([...commands.defaultKeymap, ...commands.historyKeymap, commands.indentWithTab]),
    javascript({ typescript: true }),
    syntaxHighlighting(highlight),
    theme,
    EditorView.lineWrapping,
    EditorView.updateListener.of((update) => {
      if (update.docChanged) onChange();
    }),
  ];
}
