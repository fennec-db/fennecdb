import js from '@eslint/js';
import ts from 'typescript-eslint';

// public/*.js run in the browser as they are written, with no build step.
const browser = Object.fromEntries(
  [
    'document', 'window', 'location', 'history', 'navigator', 'localStorage', 'sessionStorage', 'fetch', 'setTimeout', 'clearTimeout',
    'setInterval', 'clearInterval', 'requestAnimationFrame', 'cancelAnimationFrame', 'crypto', 'URL', 'URLSearchParams', 'Blob',
    'console', 'AbortController', 'AbortSignal', 'Headers', 'Response', 'Request', 'caches', 'self', 'addEventListener',
    'BroadcastChannel', 'matchMedia', 'performance', 'getComputedStyle', 'DOMParser', 'XMLSerializer', 'structuredClone',
    'CSS', 'Node', 'FormData', 'prompt', 'confirm',
  ].map((g) => [g, 'readonly']),
);

export default ts.config(
  { ignores: ['node_modules/**', 'data/**'] },
  js.configs.recommended,
  ...ts.configs.recommended,
  {
    rules: {
      '@typescript-eslint/no-unused-vars': ['error', { argsIgnorePattern: '^_', varsIgnorePattern: '^_' }],
      '@typescript-eslint/no-explicit-any': 'off',
    },
  },
  { files: ['public/**/*.js'], languageOptions: { globals: browser } },
);
