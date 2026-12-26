// An SDK may be read-only. Resolve pinned browser tooling from an explicitly
// selected package root without changing the application's dependency graph.
import { createRequire } from 'node:module';
import { resolve, join } from 'node:path';
import { readFileSync } from 'node:fs';

export const SHARED_BROWSER_WS_ENV = 'KILN_SHARED_BROWSER_WS';
export const SHARED_BROWSER_ARGS_ENV = 'KILN_SHARED_BROWSER_ARGS';
export const SHARED_BROWSER_HEADED_ENV = 'KILN_SHARED_BROWSER_HEADED';
export const SHARED_STATIC_URL_ENV = 'KILN_SHARED_STATIC_URL';

function parseSharedArgs(raw) {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.map(String) : null;
  } catch {
    return null;
  }
}

export function isSharedLaunchCompatible(launchOptions = {}, env = process.env) {
  const wsEndpoint = env[SHARED_BROWSER_WS_ENV]?.trim();
  if (!wsEndpoint) return false;
  const requestedHeaded = launchOptions?.headless === false;
  const sharedHeaded = env[SHARED_BROWSER_HEADED_ENV] === '1';
  if (requestedHeaded && !sharedHeaded) return false;
  const requestedArgs = Array.isArray(launchOptions?.args) ? launchOptions.args.map(String) : [];
  if (requestedArgs.length === 0) return true;
  const sharedArgs = parseSharedArgs(env[SHARED_BROWSER_ARGS_ENV]);
  if (!sharedArgs) return false;
  const sharedSet = new Set(sharedArgs);
  return requestedArgs.every((arg) => sharedSet.has(arg));
}

function isCdpEndpoint(wsEndpoint) {
  return (
    wsEndpoint.startsWith('http://') ||
    wsEndpoint.startsWith('https://') ||
    wsEndpoint.includes('/devtools/browser/')
  );
}

function wrapSharedBrowserClient(browser) {
  const ownedContexts = new Set();
  const trackContext = (context) => {
    ownedContexts.add(context);
    if (typeof context?.once === 'function') {
      context.once('close', () => ownedContexts.delete(context));
    }
    return context;
  };
  return new Proxy(browser, {
    get(target, prop) {
      if (prop === 'newContext') {
        return async (...args) => trackContext(await target.newContext(...args));
      }
      if (prop === 'newPage') {
        return async (...args) => {
          const page = await target.newPage(...args);
          if (typeof page?.context === 'function') trackContext(page.context());
          return page;
        };
      }
      if (prop === 'close') {
        return async (...args) => {
          const pending = [...ownedContexts];
          ownedContexts.clear();
          await Promise.allSettled(pending.map((context) => context.close()));
          return target.close(...args);
        };
      }
      const value = Reflect.get(target, prop, target);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
}

function wrapChromium(chromium) {
  return new Proxy(chromium, {
    get(target, prop) {
      if (prop === 'launch') {
        return async (launchOptions = {}, ...rest) => {
          const wsEndpoint = process.env[SHARED_BROWSER_WS_ENV]?.trim();
          if (wsEndpoint && isSharedLaunchCompatible(launchOptions, process.env)) {
            const browser = isCdpEndpoint(wsEndpoint)
              ? await target.connectOverCDP(wsEndpoint)
              : await target.connect(wsEndpoint);
            return wrapSharedBrowserClient(browser);
          }
          return target.launch(launchOptions, ...rest);
        };
      }
      const value = Reflect.get(target, prop, target);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
}

export function loadBrowserTools(root = process.env.ENGINE_BROWSER_TOOLS) {
  const require = createRequire(root ? join(resolve(root), 'package.json') : import.meta.url);
  const expected = JSON.parse(readFileSync(new URL('../../package.json', import.meta.url), 'utf8'))
    .devDependencies.playwright;
  try {
    const actual = require('playwright/package.json').version;
    if (actual !== expected) throw new Error(`Expected Playwright ${expected}; found ${actual}`);
    const playwright = require('playwright');
    let cachedChromium = null;
    return new Proxy(playwright, {
      get(target, prop) {
        if (prop === 'chromium') {
          if (!cachedChromium) cachedChromium = wrapChromium(target.chromium);
          return cachedChromium;
        }
        const value = Reflect.get(target, prop, target);
        return typeof value === 'function' ? value.bind(target) : value;
      },
    });
  } catch (error) {
    throw new Error(
      `Browser tools unavailable: ${error.message}. Run npm ci in the SDK, or install playwright@${expected} in a writable package and set ENGINE_BROWSER_TOOLS to that package directory.`,
      { cause: error },
    );
  }
}
