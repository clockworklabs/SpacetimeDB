import js from '@eslint/js';
import globals from 'globals';
import tseslint from 'typescript-eslint';
import reactHooks from 'eslint-plugin-react-hooks';
import reactRefresh from 'eslint-plugin-react-refresh';
import { jsdoc } from 'eslint-plugin-jsdoc';

import { fileURLToPath } from 'node:url';
import { dirname } from 'node:path';
const __dirname = dirname(fileURLToPath(import.meta.url));

export default tseslint.config(
  jsdoc({
    rules: {
      'jsdoc/no-undefined-types': 'error',
    },
  }),
  {
    ignores: [
      '**/dist/**',
      '**/build/**',
      '**/coverage/**',
      '**/public/app.js',
      '**/src/module_bindings/**',
      '**/ts-codegen/**',
      '**/templates/angular-ts/.angular/**',
      '**/src/server/test-utils/portable-datastore-wasm/**',
    ],
  },
  {
    rules: {
      'no-restricted-properties': [
        'error',
        {
          object: 'Promise',
          property: 'withResolvers',
          message:
            'Use createDeferred() instead; Promise.withResolvers is ES2024 and not supported in all SDK runtimes.',
        },
      ],
    },
  },
  js.configs.recommended,
  {
    files: ['**/*.{js,cjs,mjs}'],
    languageOptions: {
      ecmaVersion: 'latest',
      sourceType: 'module',
      globals: globals.node,
      parserOptions: {
        project: false,
        tsconfigRootDir: __dirname,
      },
    },
  },
  ...tseslint.configs.recommended,
  {
    files: ['**/*.{ts,tsx}'],
    languageOptions: {
      parser: tseslint.parser,
      ecmaVersion: 'latest',
      sourceType: 'module',
      globals: { ...globals.browser, ...globals.node },
      parserOptions: {
        project: [
          './tsconfig.json',
          './crates/bindings-typescript/tsconfig.json',
          './crates/bindings-typescript/test-app/tsconfig.json',
          './modules/spacetime-example-ui-ts/tsconfig.json',
          './templates/react-ts/tsconfig.json',
          './templates/chat-react-ts/tsconfig.json',
          './templates/money-exchange-react-ts/tsconfig.json',
          './templates/hangman-react-ts/tsconfig.json',
          './templates/fleet-cards-react-ts/tsconfig.json',
          './templates/basic-ts/tsconfig.json',
          './templates/angular-ts/tsconfig.app.json',
          './docs/tsconfig.json',
        ],
        projectService: true,
        tsconfigRootDir: __dirname,
      },
    },
    linterOptions: {
      reportUnusedDisableDirectives: 'off',
    },
    plugins: {
      '@typescript-eslint': tseslint.plugin,
      'react-hooks': reactHooks,
      'react-refresh': reactRefresh,
    },
    rules: {
      '@typescript-eslint/no-explicit-any': 'off',
      '@typescript-eslint/no-namespace': 'error',
      '@typescript-eslint/no-unused-vars': [
        'error',
        {
          argsIgnorePattern: '^_',
          varsIgnorePattern: '^_',
          destructuredArrayIgnorePattern: '^_',
          caughtErrorsIgnorePattern: '^_',
        },
      ],
      'no-restricted-syntax': [
        'error',
        {
          selector: 'TSEnumDeclaration',
          message: 'Do not use enums; stick to JS-compatible types.',
        },
        {
          selector: 'TSEnumDeclaration[const=true]',
          message: 'Do not use const enum; use unions or objects.',
        },
        { selector: 'Decorator', message: 'Do not use decorators.' },
      ],
      ...reactHooks.configs.recommended.rules,
      'react-refresh/only-export-components': [
        'warn',
        { allowConstantExport: true },
      ],
      'eslint-comments/no-unused-disable': 'off',
      '@typescript-eslint/no-empty-object-type': [
        'error',
        { allowObjectTypes: 'always' },
      ],
    },
  },
  {
    files: ['modules/spacetime-*-ts/**/example/public/ui.js'],
    languageOptions: {
      sourceType: 'script',
      globals: globals.browser,
    },
  },
  {
    files: ['modules/spacetime-*-ts/**/*.{ts,tsx}'],
    rules: {
      '@typescript-eslint/no-explicit-any': 'error',
    },
  },
  {
    files: ['crates/bindings-typescript/src/**/*.{ts,tsx}'],
    rules: {
      'no-restricted-syntax': [
        'error',
        {
          selector: 'TSEnumDeclaration',
          message: 'Do not use enums; stick to JS-compatible types.',
        },
        {
          selector: 'TSEnumDeclaration[const=true]',
          message: 'Do not use const enum; use unions or objects.',
        },
        { selector: 'Decorator', message: 'Do not use decorators.' },
        {
          // tsc copies specifiers into the published .d.ts files verbatim, and
          // NodeNext consumers cannot resolve extensionless relative imports.
          selector:
            ':matches(ImportDeclaration, ExportAllDeclaration, ExportNamedDeclaration, ImportExpression)[source.value=/^\\.(?!.*\\.(ts|tsx|js)$)/]',
          message:
            "Relative imports need an explicit extension (e.g. './foo.ts') so the published types resolve under NodeNext.",
        },
      ],
    },
  },
  {
    files: ['templates/angular-ts/src/**/*.ts'],
    rules: {
      'no-restricted-syntax': [
        'error',
        {
          selector: 'TSEnumDeclaration',
          message: 'Do not use enums; stick to JS-compatible types.',
        },
        {
          selector: 'TSEnumDeclaration[const=true]',
          message: 'Do not use const enum; use unions or objects.',
        },
      ],
      'react-hooks/rules-of-hooks': 'off',
      'react-hooks/exhaustive-deps': 'off',
      'react-refresh/only-export-components': 'off',
    },
  }
);
