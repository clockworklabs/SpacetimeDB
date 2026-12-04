// Colors for the editor and terminals. They follow the docs' code blocks:
// Dracula syntax colors on the site's code background.

export const colors = {
  background: '#0e161a', // --clockworklabs-color-shade6
  activeLine: '#121e24', // --clockworklabs-color-shade4
  widget: '#0f191f', // --clockworklabs-color-shade5
  border: '#162d38', // --clockworklabs-color-shade1
  selection: '#1f3a48',
  gutter: '#3d4a56',
  muted: '#6f7987', // --clockworklabs-color-n4
  foreground: '#f8f8f2',
  comment: '#6272a4',
  cyan: '#8be9fd',
  green: '#50fa7b',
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

const hex = (color: string) => color.slice(1);

export const monacoTheme = {
  base: 'vs-dark' as const,
  inherit: true,
  rules: [
    { token: '', foreground: hex(colors.foreground) },
    { token: 'keyword', foreground: hex(colors.pink) },
    { token: 'string', foreground: hex(colors.yellow) },
    { token: 'string.escape', foreground: hex(colors.pink) },
    { token: 'number', foreground: hex(colors.purple) },
    { token: 'comment', foreground: hex(colors.comment), fontStyle: 'italic' },
    { token: 'type', foreground: hex(colors.cyan), fontStyle: 'italic' },
    { token: 'type.identifier', foreground: hex(colors.cyan) },
    { token: 'identifier', foreground: hex(colors.foreground) },
    { token: 'delimiter', foreground: hex(colors.foreground) },
    { token: 'regexp', foreground: hex(colors.red) },
  ],
  colors: {
    'editor.background': colors.background,
    'editor.foreground': colors.foreground,
    'editor.lineHighlightBackground': colors.activeLine,
    'editor.lineHighlightBorder': colors.activeLine,
    'editor.selectionBackground': colors.selection,
    'editor.inactiveSelectionBackground': colors.activeLine,
    'editorCursor.foreground': colors.accent,
    'editorLineNumber.foreground': colors.gutter,
    'editorLineNumber.activeForeground': colors.muted,
    'editorGutter.background': colors.background,
    'editorIndentGuide.background1': colors.activeLine,
    'editorIndentGuide.activeBackground1': colors.border,
    'editorWidget.background': colors.widget,
    'editorWidget.border': colors.border,
    'editorSuggestWidget.background': colors.widget,
    'editorSuggestWidget.border': colors.border,
    'editorSuggestWidget.selectedBackground': colors.border,
    'editorSuggestWidget.highlightForeground': colors.accent,
    'editorHoverWidget.background': colors.widget,
    'editorHoverWidget.border': colors.border,
    'editorError.foreground': colors.red,
    'scrollbarSlider.background': '#162d3899',
    'scrollbarSlider.hoverBackground': '#1f3a48cc',
    'focusBorder': '#00000000',
  },
};
