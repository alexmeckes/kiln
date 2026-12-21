// An SDK may be read-only. Resolve pinned browser tooling from an explicitly
// selected package root without changing the application's dependency graph.
import { createRequire } from 'node:module';
import { resolve, join } from 'node:path';
import { readFileSync } from 'node:fs';

export function loadBrowserTools(root = process.env.ENGINE_BROWSER_TOOLS) {
  const require = createRequire(root ? join(resolve(root), 'package.json') : import.meta.url);
  const expected = JSON.parse(readFileSync(new URL('../../package.json', import.meta.url), 'utf8'))
    .devDependencies.playwright;
  try {
    const actual = require('playwright/package.json').version;
    if (actual !== expected) throw new Error(`Expected Playwright ${expected}; found ${actual}`);
    return require('playwright');
  } catch (error) {
    throw new Error(
      `Browser tools unavailable: ${error.message}. Run npm ci in the SDK, or install playwright@${expected} in a writable package and set ENGINE_BROWSER_TOOLS to that package directory.`,
      { cause: error },
    );
  }
}
