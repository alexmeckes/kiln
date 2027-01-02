// Shared loopback/static browser harness. It never exposes a project API.
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { readFile, realpath, stat } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { resolve, sep, extname } from 'node:path';
import { brotliCompressSync, constants } from 'node:zlib';
import { loadBrowserTools } from './browser-tools.mjs';

const types = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json',
  '.wasm': 'application/wasm',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.wav': 'audio/wav',
  '.glb': 'model/gltf-binary',
};
export async function staticServer(
  directory,
  {
    routes = new Map(),
    assets = null,
    compression = true,
    verifyAssetHashes = false,
    port = 0,
  } = {},
) {
  const root = await realpath(directory);
  const assetRoot = assets ? await realpath(assets) : null;
  const requests = [];
  const integrityErrors = [];
  const compressed = new Map();
  const server = createServer(async (request, response) => {
    try {
      if (!['GET', 'HEAD'].includes(request.method)) {
        response.writeHead(405);
        response.end();
        return;
      }
      const pathname = decodeURIComponent(new URL(request.url, 'http://localhost').pathname);
      let bytes, type;
      if (routes.has(pathname)) {
        const route = routes.get(pathname);
        bytes = Buffer.from(route.body);
        type = route.type;
      } else {
        const asset = pathname.match(/^\/assets\/([0-9a-f]{64})(?:\.(?:glb|png|jpg|wav))?$/);
        let file = resolve(root, `.${pathname === '/' ? '/index.html' : pathname}`);
        let containment = root;
        if (asset && assetRoot) {
          containment = assetRoot;
          const id = asset[1];
          const candidate = ['', '.glb', '.png', '.jpg', '.wav']
            .map((extension) => resolve(assetRoot, id + extension))
            .find(existsSync);
          if (!candidate) throw new Error('Asset unavailable');
          file = candidate;
        }
        file = await realpath(file);
        if (!file.startsWith(containment + sep))
          throw new Error('Path is outside the served directory');
        const metadata = await stat(file);
        if (!metadata.isFile() || metadata.size > 512 * 1024 * 1024)
          throw new Error('Unsupported static file');
        bytes = await readFile(file);
        if (verifyAssetHashes && asset) {
          const actual = createHash('sha256').update(bytes).digest('hex');
          if (actual !== asset[1]) {
            integrityErrors.push({ asset_id: asset[1], actual });
            throw new Error('Asset SHA256 integrity check failed');
          }
        }
        type = types[extname(file)] || 'application/octet-stream';
      }
      const uncompressedBytes = bytes.length;
      let encoding = null;
      if (
        compression &&
        /\bbr\b/.test(request.headers['accept-encoding'] || '') &&
        /javascript|json|html|css|wasm/.test(type)
      ) {
        const key = `${pathname}:${bytes.length}`;
        if (!compressed.has(key))
          compressed.set(
            key,
            brotliCompressSync(bytes, { params: { [constants.BROTLI_PARAM_QUALITY]: 5 } }),
          );
        bytes = compressed.get(key);
        encoding = 'br';
      }
      requests.push({
        path: pathname,
        method: request.method,
        status: 200,
        body_bytes: bytes.length,
        decoded_bytes: uncompressedBytes,
        encoding,
      });
      response.writeHead(200, {
        'Content-Type': type,
        'Content-Length': bytes.length,
        'Cache-Control': 'no-store',
        ...(encoding ? { 'Content-Encoding': encoding, Vary: 'Accept-Encoding' } : {}),
      });
      response.end(request.method === 'HEAD' ? undefined : bytes);
    } catch {
      requests.push({ path: request.url, status: 404 });
      response.writeHead(404, { 'Content-Type': 'text/plain' });
      response.end('Not found');
    }
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, '127.0.0.1', resolve);
  });
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    requests,
    integrityErrors,
    close: () =>
      new Promise((resolve) => {
        server.close(resolve);
        server.closeAllConnections();
      }),
  };
}

export async function launchBrowser({
  executable = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE,
  software = false,
  headed = false,
  handleSignals = true,
  args = [],
} = {}) {
  // Node-only comparisons also import the statistics helpers in this module.
  const { chromium } = loadBrowserTools();
  if (!executable && process.platform === 'darwin') {
    const chrome = '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
    if (existsSync(chrome)) executable = chrome;
  }
  return chromium.launch({
    executablePath: executable,
    headless: !headed,
    handleSIGINT: handleSignals,
    handleSIGTERM: handleSignals,
    handleSIGHUP: handleSignals,
    args: [
      ...(software ? ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] : []),
      ...args,
    ],
  });
}

export function argumentsMap(argv = process.argv.slice(2)) {
  const options = new Map();
  for (let index = 0; index < argv.length; index++) {
    const key = argv[index];
    if (!key.startsWith('--')) throw new Error(`Expected an option, received ${key}`);
    const next = argv[index + 1];
    options.set(key.slice(2), next && !next.startsWith('--') ? argv[++index] : true);
  }
  return options;
}
export function boundedInteger(options, name, fallback, minimum, maximum) {
  const value = Number(options.get(name) ?? fallback);
  if (!Number.isSafeInteger(value) || value < minimum || value > maximum)
    throw new Error(`--${name} must be ${minimum}..${maximum}`);
  return value;
}
export function distribution(values) {
  const sorted = values.filter(Number.isFinite).sort((a, b) => a - b);
  const quantile = (fraction) =>
    sorted.length
      ? sorted[Math.min(sorted.length - 1, Math.ceil(fraction * sorted.length) - 1)]
      : null;
  return {
    count: sorted.length,
    min: sorted[0] ?? null,
    median: quantile(0.5),
    p95: quantile(0.95),
    p99: quantile(0.99),
    max: sorted.at(-1) ?? null,
  };
}

// These fixtures publish an explicit boot promise. Network idleness says
// nothing about Wasm startup, and the next software-rendered frame (including
// a screenshot) can take longer than Playwright's default action timeout.
export async function openPreview(
  page,
  url,
  { studio = false, navigationTimeout = 120_000, actionTimeout = 120_000 } = {},
) {
  page.setDefaultTimeout(actionTimeout);
  return withPageStartup(
    page,
    async () => {
      const response = await page.goto(url, {
        waitUntil: 'domcontentloaded',
        timeout: navigationTimeout,
      });
      if (!response?.ok()) throw new Error(`Loading ${url} failed (${response?.status()})`);
      if (studio) {
        await page.waitForFunction(() => Boolean(window.engineStudio), null, { polling: 50 });
      }
      return page.evaluate((studio) => {
        const ready = studio ? window.engineStudio.ready : window.ready;
        if (typeof ready?.then !== 'function') throw new Error('Missing preview startup promise');
        return ready;
      }, studio);
    },
    120_000,
    `Preview startup for ${url}`,
  );
}

// A Wasm trap can leave the page's ready promise pending forever. Listen before
// navigation so an early exception reports the original error and stack.
export async function withPageStartup(page, load, milliseconds, label) {
  let onError;
  const fault = new Promise((_, reject) => {
    onError = reject;
  });
  page.on('pageerror', onError);
  try {
    return await withTimeout(
      Promise.race([fault, Promise.resolve().then(load)]),
      milliseconds,
      label,
    );
  } finally {
    page.off('pageerror', onError);
  }
}

// A freshly started Chromium sometimes has no picture to return and answers with
// this exact error. It says nothing about the page, so ask again. Every other
// failure is reported at once. Returns the number of retries for the caller's report.
export async function captureScreenshot(page, options, { retries = 2, delay = 1000 } = {}) {
  for (let attempt = 0; ; attempt++) {
    try {
      await page.screenshot(options);
      return attempt;
    } catch (error) {
      if (attempt >= retries || !String(error).includes('Unable to capture screenshot'))
        throw error;
      await new Promise((resolve) => setTimeout(resolve, delay));
    }
  }
}

export async function withTimeout(promise, milliseconds, label) {
  let timer;
  try {
    return await Promise.race([
      promise,
      new Promise((_, reject) => {
        timer = setTimeout(
          () => reject(new Error(`${label} exceeded ${milliseconds}ms`)),
          milliseconds,
        );
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}
