// Shared Playwright Chromium browser server and optional static HTTP server
// so multiple browser checks reuse one Chromium instance with cheap isolated contexts.
import { existsSync } from 'node:fs';
import {
  loadBrowserTools,
  SHARED_BROWSER_WS_ENV,
  SHARED_BROWSER_ARGS_ENV,
  SHARED_BROWSER_HEADED_ENV,
  SHARED_STATIC_URL_ENV,
} from './browser-tools.mjs';
import { staticServer } from './performance-browser.mjs';

export {
  SHARED_BROWSER_WS_ENV,
  SHARED_BROWSER_ARGS_ENV,
  SHARED_BROWSER_HEADED_ENV,
  SHARED_STATIC_URL_ENV,
};

export function resolveChromiumExecutable(executable = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE) {
  if (executable) return executable;
  if (process.platform === 'darwin') {
    const chrome = '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
    if (existsSync(chrome)) return chrome;
  }
  return undefined;
}

export function buildChromiumArgs({ software = false, args = [] } = {}) {
  const combined = [
    ...(software ? ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] : []),
    ...args,
  ];
  return [...new Set(combined.map(String))];
}

export function buildSharedBrowserEnv({ wsEndpoint, args = [], headed = false, staticUrl = null }) {
  const env = {
    [SHARED_BROWSER_WS_ENV]: wsEndpoint,
    [SHARED_BROWSER_ARGS_ENV]: JSON.stringify(args),
    [SHARED_BROWSER_HEADED_ENV]: headed ? '1' : '0',
  };
  if (staticUrl) env[SHARED_STATIC_URL_ENV] = staticUrl;
  return env;
}

export async function startSharedBrowserServer({
  executable = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE,
  software = false,
  headed = false,
  args = [],
  handleSignals = false,
  browserToolsRoot = process.env.ENGINE_BROWSER_TOOLS,
} = {}) {
  const { chromium } = loadBrowserTools(browserToolsRoot);
  if (typeof chromium.launchServer !== 'function') {
    throw new Error('Playwright chromium.launchServer() is unavailable in this browser toolchain.');
  }
  const resolvedExecutable = resolveChromiumExecutable(executable);
  const launchArgs = buildChromiumArgs({ software, args });
  const server = await chromium.launchServer({
    executablePath: resolvedExecutable,
    headless: !headed,
    handleSIGINT: handleSignals,
    handleSIGTERM: handleSignals,
    handleSIGHUP: handleSignals,
    args: launchArgs,
  });
  const wsEndpoint = server.wsEndpoint();
  let closed = false;
  const close = async () => {
    if (closed) return;
    closed = true;
    await server.close();
  };
  return {
    server,
    wsEndpoint,
    executable: resolvedExecutable ?? null,
    software,
    headed,
    args: launchArgs,
    env: buildSharedBrowserEnv({ wsEndpoint, args: launchArgs, headed }),
    close,
  };
}

export async function startSharedStaticServer(directory, options = {}) {
  const server = await staticServer(directory, options);
  let closed = false;
  return {
    ...server,
    env: { [SHARED_STATIC_URL_ENV]: server.url },
    close: async () => {
      if (closed) return;
      closed = true;
      await server.close();
    },
  };
}

export async function withSharedBrowser(
  callback,
  {
    executable = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE,
    software = false,
    headed = false,
    args = [],
    handleSignals = true,
    browserToolsRoot = process.env.ENGINE_BROWSER_TOOLS,
  } = {},
) {
  const { chromium } = loadBrowserTools(browserToolsRoot);
  const resolvedExecutable = resolveChromiumExecutable(executable);
  const launchArgs = buildChromiumArgs({ software, args });
  const browser = await chromium.launch({
    executablePath: resolvedExecutable,
    headless: !headed,
    handleSIGINT: handleSignals,
    handleSIGTERM: handleSignals,
    handleSIGHUP: handleSignals,
    args: launchArgs,
  });

  async function runInContext(contextOptionsOrFn, maybeFn) {
    const hasOptions = typeof contextOptionsOrFn !== 'function';
    const contextOptions = hasOptions ? contextOptionsOrFn : {};
    const fn = hasOptions ? maybeFn : contextOptionsOrFn;
    if (typeof fn !== 'function') {
      throw new Error('runInContext requires a callback function');
    }
    const context = await browser.newContext(contextOptions);
    try {
      return await fn(context);
    } finally {
      await context.close();
    }
  }

  try {
    return await callback({
      browser,
      runInContext,
      wsEndpoint: process.env[SHARED_BROWSER_WS_ENV] || null,
    });
  } finally {
    await browser.close();
  }
}

export async function withSharedEnvironment(
  callback,
  { staticDir = null, staticOptions = {}, ...browserOptions } = {},
) {
  const browserServer = await startSharedBrowserServer(browserOptions);
  let sharedStatic = null;
  try {
    if (staticDir) {
      sharedStatic = await startSharedStaticServer(staticDir, staticOptions);
    }
    const env = buildSharedBrowserEnv({
      wsEndpoint: browserServer.wsEndpoint,
      args: browserServer.args,
      headed: browserServer.headed,
      staticUrl: sharedStatic ? sharedStatic.url : null,
    });
    return await callback({
      browserServer,
      staticServer: sharedStatic,
      wsEndpoint: browserServer.wsEndpoint,
      staticUrl: sharedStatic ? sharedStatic.url : null,
      env,
    });
  } finally {
    await Promise.allSettled([
      sharedStatic ? sharedStatic.close() : Promise.resolve(),
      browserServer.close(),
    ]);
  }
}
