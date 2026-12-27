// Real-browser acceptance of ship persistence on exported players. It serves ship exports of an
// application with a progress contract at one origin and path (so the builds share IndexedDB),
// plays them, reloads, corrupts stored records and swaps builds, in Chromium and WebKit.
//
//   node scripts/browser/check-ship-persistence.mjs --game-upgrade DIR --web WEB --output NEW_DIR
//        [--backend webgl|webgpu] [--browser chromium,webkit] [--cases a,b] [--timeout-ms N]
//   node scripts/browser/check-ship-persistence.mjs --export SHIP_EXPORT --output NEW_DIR
//        a single ship export (an iteration run: the build-swap case is skipped, and a game
//        without a progress contract exercises the exact slot only)
//
// DIR is the output of `python3 scripts/verify/check-progress-upgrade.py --game action-game`: its
// scratch project is exported with `--shell ship` as build N (the schema-1 progress
// contract) and build N+1 (the current schema-2 contract). Needs target/debug/engine, web/pkg,
// Playwright's browsers and the I-3/I-4 installs. The mocked behaviour is covered by
// check-ship-persistence-host.mjs.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, readFile, realpath, stat, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { extname, join, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadBrowserTools } from './browser-tools.mjs';
import { argumentsMap, boundedInteger, launchBrowser } from './performance-browser.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const VIEWPORT = { width: 390, height: 844, dpr: 2 };
const EXACT_INTERVAL_S = 10;
const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json',
  '.wasm': 'application/wasm',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.wav': 'audio/wav',
  '.glb': 'model/gltf-binary',
};

const options = argumentsMap();
if (!options.has('output') || !(options.has('game-upgrade') || options.has('export')))
  throw new Error(
    'Usage: node scripts/browser/check-ship-persistence.mjs (--game-upgrade DIR --web WEB | --export SHIP_EXPORT) --output NEW_DIR [--backend webgl|webgpu] [--browser chromium,webkit] [--cases a,b] [--timeout-ms N]',
  );
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const timeout = boundedInteger(options, 'timeout-ms', 120000, 1, 3600000);
const backend = String(options.get('backend') || 'webgl');
assert(['webgl', 'webgpu'].includes(backend), 'Backend must be webgl or webgpu');
const report = {
  passed: false,
  scope: 'ship persistence in real browsers',
  backend,
  cases: [],
  notes: {},
};

// ----------------------------------------------------------------------- static server

// One origin whose directory can be swapped: the same page path and IndexedDB serve build N,
// then build N+1, as a deployed update does.
async function switchableServer() {
  let root = null;
  const server = createServer(async (request, response) => {
    try {
      const pathname = decodeURIComponent(new URL(request.url, 'http://localhost').pathname);
      const file = await realpath(resolve(root, `.${pathname === '/' ? '/index.html' : pathname}`));
      if (!file.startsWith(root + sep)) throw new Error('outside the export');
      const metadata = await stat(file);
      if (!metadata.isFile()) throw new Error('not a file');
      const bytes = await readFile(file);
      response.writeHead(200, {
        'Content-Type': MIME[extname(file)] || 'application/octet-stream',
        'Content-Length': bytes.length,
        'Cache-Control': 'no-store',
      });
      response.end(request.method === 'HEAD' ? undefined : bytes);
    } catch {
      response.writeHead(404, { 'Content-Type': 'text/plain' });
      response.end('Not found');
    }
  });
  await new Promise((resolveListen, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolveListen);
  });
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    async serve(directory) {
      root = await realpath(directory);
    },
    close: () =>
      new Promise((done) => {
        server.close(done);
        server.closeAllConnections();
      }),
  };
}

// --------------------------------------------------------------------------- the exports

function run(command, args, { cwd = ROOT } = {}) {
  return new Promise((resolveRun, reject) => {
    const child = spawn(command, args, { cwd, stdio: ['ignore', 'pipe', 'pipe'] });
    let text = '';
    child.stdout.on('data', (chunk) => (text += chunk));
    child.stderr.on('data', (chunk) => (text += chunk));
    child.on('error', reject);
    child.on('close', (code) => {
      if (code === 0) resolveRun(text);
      else
        reject(
          new Error(
            `${command} ${args.slice(0, 3).join(' ')} exited ${code}\n${text.slice(-4000)}`,
          ),
        );
    });
  });
}

async function waitFor(predicate, label, milliseconds) {
  const deadline = Date.now() + milliseconds;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await new Promise((done) => setTimeout(done, 3000));
  }
  throw new Error(`Timed out waiting for ${label}`);
}

async function readBuilds(builds) {
  for (const name of ['previous', 'current']) {
    const manifest = JSON.parse(await readFile(join(builds[name], 'export-manifest.json'), 'utf8'));
    assert.equal(manifest.shell, 'ship', 'Exports must be written with --shell ship');
    report[`build_${name}`] = manifest.application_build?.build_id ?? null;
  }
  assert.notEqual(report.build_previous, report.build_current, 'The two builds must differ');
  return builds;
}

// Builds N and N+1 of the upgrade fixture, both as ship exports. The fixture project is left
// as it was found (the schema-2 contract). --reuse-exports DIR takes the export-n and
// export-n1 directories a previous run wrote there, for iteration.
async function exportUpgradeBuilds() {
  if (options.has('reuse-exports')) {
    const directory = resolve(String(options.get('reuse-exports')));
    return readBuilds({
      previous: join(directory, 'export-n'),
      current: join(directory, 'export-n1'),
    });
  }
  const upgrade = resolve(String(options.get('game-upgrade')));
  const web = resolve(String(options.get('web') || join(ROOT, 'web')));
  const engine = resolve(String(options.get('engine') || join(ROOT, 'target/debug/engine')));
  const waitMs = boundedInteger(options, 'wait-ms', 1800000, 1, 7200000);
  const finished = join(upgrade, 'report.json');
  await waitFor(() => existsSync(finished), 'the progress upgrade check to finish', waitMs);
  const upgraded = JSON.parse(await readFile(finished, 'utf8'));
  assert.equal(upgraded.passed, true, 'The progress upgrade check did not pass');
  await waitFor(
    () => existsSync(join(web, 'pkg/engine_web_bg.wasm')) && existsSync(engine),
    'target/debug/engine and web/pkg',
    waitMs,
  );
  await new Promise((done) => setTimeout(done, 3000));

  const project = join(upgrade, 'project');
  const source = join(project, 'game/src/progress.rs');
  const current = await readFile(source, 'utf8');
  const fixture = upgraded.game === 'tactics-game' ? 'tactics' : 'signal';
  const previous = await readFile(join(ROOT, `scripts/fixtures/progress/${fixture}-v1.rs`), 'utf8');
  const first = current.split('pub fn register(builder:')[0] + previous;
  const scenario = JSON.parse(
    await readFile(join(project, 'tests/campaign.scenario.json'), 'utf8'),
  );
  const exported = async (name) => {
    await run(engine, ['build', '--project', project, '--profile', 'dev']);
    const destination = join(output, name);
    const args = ['export', '--project', project, '--scene', scenario.path, '--web', web];
    await run(engine, [...args, '--target', 'web', '--shell', 'ship', '--output', destination]);
    return destination;
  };
  const builds = { current: await exported('export-n1') };
  try {
    await writeFile(source, first);
    builds.previous = await exported('export-n');
  } finally {
    await writeFile(source, current);
  }
  return readBuilds(builds);
}

// ------------------------------------------------------------------------ page helpers

function record(row, name, passed, detail = null) {
  row.checks.push({ name, passed: Boolean(passed), ...(detail === null ? {} : { detail }) });
}

async function openSession(browser, kind, initScripts = []) {
  const context = await browser.newContext({
    viewport: { width: VIEWPORT.width, height: VIEWPORT.height },
    deviceScaleFactor: VIEWPORT.dpr,
    isMobile: true,
    hasTouch: true,
    acceptDownloads: true,
  });
  for (const script of initScripts) await context.addInitScript(script);
  const session = { context, page: null, seen: { errors: [] }, kind };
  await attachPage(session, await context.newPage());
  return session;
}

async function attachPage(session, page) {
  page.setDefaultTimeout(timeout);
  page.on('pageerror', (error) => session.seen.errors.push(`pageerror: ${error.message}`));
  page.on('response', (response) => {
    const url = response.url();
    if (response.status() >= 400 && !url.endsWith('/favicon.ico'))
      session.seen.errors.push(`HTTP ${response.status()} ${url}`);
  });
  session.page = page;
  return page;
}

// Close the running page and open a bare one on the same origin. A page being closed saves
// best effort (pagehide); once it is gone the store can be read or edited without that save
// landing on top of the edit.
async function settleOnBarePage(session, server) {
  await session.page.close();
  await new Promise((done) => setTimeout(done, 1000));
  const page = await attachPage(session, await session.context.newPage());
  await page.goto(`${server.url}/export-manifest.json`, { waitUntil: 'domcontentloaded' });
  return page;
}

// Page code, serialized into the browser. -------------------------------------------

// Log every IndexedDB transaction with the durability the browser reports for it.
function logTransactions() {
  const original = IDBDatabase.prototype.transaction;
  window.__transactions = [];
  IDBDatabase.prototype.transaction = function (stores, mode, options) {
    const transaction = original.call(this, stores, mode, options);
    window.__transactions.push({
      mode: mode ?? 'readonly',
      requested: options?.durability ?? null,
      reported: transaction.durability ?? null,
    });
    return transaction;
  };
}

// While sessionStorage.__hold is set, requestAnimationFrame callbacks are queued, not run:
// the page boots, restores and installs, but no frame has drawn or ticked.
function holdFramesWhileMarked() {
  try {
    if (sessionStorage.getItem('__hold') !== '1') return;
  } catch {
    return;
  }
  window.__heldFrames = [];
  window.__nativeFrame = window.requestAnimationFrame.bind(window);
  window.requestAnimationFrame = (callback) => window.__heldFrames.push(callback);
}

// Frames run only when the test pumps them, and the page's clock is the pump's clock, so
// the player sees the same timestamps however long the browser takes in between.
function pumpFramesOnly() {
  window.__frames = [];
  window.__clock = 1000;
  window.requestAnimationFrame = (callback) => window.__frames.push(callback);
  performance.now = () => window.__clock;
}

// Storage that cannot open: persistence reports it and the game plays without saving.
// (Replacing the window property works in WebKit, where assigning to indexedDB.open does not stick.)
function breakIndexedDb() {
  const unavailable = {
    open() {
      const request = {};
      setTimeout(() => request.onerror?.({}), 0);
      return request;
    },
  };
  Object.defineProperty(window, 'indexedDB', { configurable: true, value: unavailable });
}

function reportHidden(hidden) {
  if (hidden) Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
  else delete document.hidden;
  document.dispatchEvent(new Event('visibilitychange'));
}

function readStore() {
  return new Promise((done, fail) => {
    const open = indexedDB.open('rust-engine-saves', 1);
    open.onerror = () => fail(open.error);
    open.onsuccess = () => {
      const database = open.result;
      const request = database.transaction('saves', 'readonly').objectStore('saves').getAll();
      request.onsuccess = () => {
        database.close();
        done(request.result);
      };
      request.onerror = () => fail(request.error);
    };
  });
}

function changeStore({ put = [], remove = [] }) {
  return new Promise((done, fail) => {
    const open = indexedDB.open('rust-engine-saves', 1);
    open.onerror = () => fail(open.error);
    open.onsuccess = () => {
      const database = open.result;
      const transaction = database.transaction('saves', 'readwrite');
      const store = transaction.objectStore('saves');
      for (const item of put) store.put(item);
      for (const id of remove) store.delete(id);
      transaction.oncomplete = () => {
        database.close();
        done();
      };
      transaction.onerror = () => fail(transaction.error);
    };
  });
}

function persistenceReady() {
  try {
    const state = window.enginePlayer.progress().persistence;
    return Boolean(state && (state.enabled || state.recovery || state.source));
  } catch {
    return false;
  }
}

// Node-side wrappers. ------------------------------------------------------------------

const store = {
  read: (page) => page.evaluate(readStore),
  change: (page, change) => page.evaluate(changeStore, change),
  async named(page) {
    const items = await store.read(page);
    const meta = items.find((item) => item.id.endsWith(':ship-meta'));
    const prefix = meta ? meta.id.slice(0, -'ship-meta'.length) : null;
    const byName = new Map();
    for (const item of items) {
      if (prefix && item.id.startsWith(prefix)) byName.set(item.id.slice(prefix.length), item);
    }
    return { items, prefix, byName };
  },
};

// Playwright polls with requestAnimationFrame by default, which several cases stop.
const until = (page, predicate, arg = null, wait = timeout) =>
  page.waitForFunction(predicate, arg, { polling: 100, timeout: wait });
const status = (page) => page.evaluate(() => window.enginePlayer.progress().persistence);
const tickOf = (page) => page.evaluate(() => window.enginePlayer.progress().tick);

async function boot(session, server) {
  const { page } = session;
  await page.goto(`${server.url}/?backend=${backend}&measure=1`, {
    waitUntil: 'domcontentloaded',
    timeout,
  });
  await until(page, () => Boolean(window.enginePlayer));
  await until(page, persistenceReady);
}

async function bootAndPlay(session, server, milliseconds = 1000) {
  await boot(session, server);
  await session.page.evaluate(() => window.enginePlayer.ready);
  await playFor(session.page, milliseconds);
}

// A few seconds of input: hold a movement key, tap a button.
async function playFor(page, milliseconds) {
  await page.keyboard.down('KeyD');
  await page.waitForTimeout(milliseconds / 2);
  await page.keyboard.up('KeyD');
  await page.keyboard.press('Space');
  await page.waitForTimeout(milliseconds / 2);
}

// The page reports hidden: both saves must complete. Then it reports visible again.
async function hideAndFlush(page) {
  const before = await status(page);
  const contract = before.game_id !== null;
  await page.evaluate(reportHidden, true);
  await until(
    page,
    ({ exact, progress, contract }) => {
      const state = window.enginePlayer.progress().persistence;
      return state.exact.ok > exact && (!contract || state.progress.ok > progress);
    },
    { exact: before.exact.ok, progress: before.progress.ok, contract },
  );
  await page.evaluate(reportHidden, false);
  return contract;
}

const ringNames = (named) =>
  [...named.byName.keys()].filter((name) => name.startsWith('progress:'));
const inPrefix = (items, prefix) => items.filter((item) => item.id.startsWith(prefix));
const sortedById = (items) => [...items].sort((x, y) => x.id.localeCompare(y.id));
const sameRecords = (a, b) => JSON.stringify(sortedById(a)) === JSON.stringify(sortedById(b));

function expectNoErrors(row, session) {
  const errors = session.seen.errors;
  record(row, 'no page error or failed request', errors.length === 0, errors);
}

// ---------------------------------------------------------------------------- the cases

async function reloadExact(row, session, server) {
  const { page } = session;
  await bootAndPlay(session, server, 5000);
  await until(page, () => window.enginePlayer.progress().persistence.exact.ok >= 1);
  const first = JSON.parse((await store.named(page)).byName.get('resume').json);
  record(
    row,
    'the exact slot holds a save after play',
    first.checkpoint.tick > 0,
    first.checkpoint.tick,
  );

  // Reload with frames held: boot restores and installs but nothing ticks, so a new save of
  // the page is exactly the restored state. (The page being reloaded also saves, best effort;
  // the record read below is whatever the store holds when the new page starts.)
  await page.evaluate(() => sessionStorage.setItem('__hold', '1'));
  await page.reload({ waitUntil: 'domcontentloaded' });
  await until(page, () => Boolean(window.enginePlayer));
  await until(page, persistenceReady);
  const stored = JSON.parse((await store.named(page)).byName.get('resume').json);
  const restored = await status(page);
  record(row, 'boot restored the exact slot', restored.source === 'resume', restored.source);
  record(row, 'at the saved tick', restored.restored_tick === stored.checkpoint.tick, {
    saved: stored.checkpoint.tick,
    restored: restored.restored_tick,
  });
  await page.evaluate(reportHidden, true);
  await until(page, () => window.enginePlayer.progress().persistence.exact.ok >= 1);
  const again = JSON.parse((await store.named(page)).byName.get('resume').json);
  record(
    row,
    'the restored checkpoint hash equals the hash at the save tick',
    again.checkpoint.tick === stored.checkpoint.tick && again.checksum === stored.checksum,
    { saved: stored.checksum, restored: again.checksum, tick: again.checkpoint.tick },
  );

  // Release the frames: the restored game carries on from its tick.
  await page.evaluate(() => {
    sessionStorage.removeItem('__hold');
    window.requestAnimationFrame = window.__nativeFrame;
    for (const callback of window.__heldFrames.splice(0)) window.requestAnimationFrame(callback);
  });
  await page.evaluate(reportHidden, false);
  await until(page, (tick) => window.enginePlayer.progress().tick > tick, stored.checkpoint.tick);
  record(row, 'the game continues from the restored tick', true);
  expectNoErrors(row, session);
}

async function autosave10s(row, session, server) {
  const { page } = session;
  await boot(session, server);
  await page.evaluate(() => window.enginePlayer.ready);
  await page.keyboard.press('KeyD');
  const input = await tickOf(page);
  const started = Date.now();
  await until(page, () => window.enginePlayer.progress().persistence.exact.ok >= 1, null, 30000);
  const wall = Date.now() - started;
  const state = await status(page);
  const activeSeconds = (state.exact.last_tick - input) / 60;
  record(
    row,
    'a completed exact write follows the last input within 10 s of active time',
    activeSeconds <= EXACT_INTERVAL_S + 0.1 && wall < 30000,
    { active_seconds: activeSeconds, wall_ms: wall, write_ms: state.exact.last_ms },
  );
  record(row, 'no write is left in flight', state.pending === 0, state.pending);
  report.notes[`autosave_${session.kind}`] = {
    active_seconds: activeSeconds,
    wall_ms: wall,
    write_latency_ms: state.exact.last_ms,
  };
  expectNoErrors(row, session);
}

async function hiddenSaves(row, session, server) {
  const { page } = session;
  await bootAndPlay(session, server, 1500);
  const contract = await hideAndFlush(page);
  const named = await store.named(page);
  record(row, 'a hidden page completed an exact write', Boolean(named.byName.get('resume')));
  record(row, 'and a progress write', !contract || ringNames(named).length >= 1, ringNames(named));
  const meta = JSON.parse(named.byName.get('ship-meta').json);
  record(row, 'ship-meta records the save generation', meta.save_generation.resume >= 1, meta);

  // pagehide is best effort: the writes are issued, completion is not guaranteed.
  const before = await status(page);
  await page.evaluate(() => window.dispatchEvent(new Event('pagehide')));
  await page.waitForTimeout(1500);
  const after = await status(page);
  report.notes[`pagehide_${session.kind}`] = { exact_completed: after.exact.ok - before.exact.ok };
  expectNoErrors(row, session);
}

async function strictDurability(row, session, server) {
  const { page } = session;
  await bootAndPlay(session, server, 1000);
  await hideAndFlush(page);
  const log = await page.evaluate(() => window.__transactions);
  const writes = log.filter((entry) => entry.mode === 'readwrite');
  record(row, 'readwrite transactions were made', writes.length >= 3, writes.length);
  record(
    row,
    'every readwrite transaction requests durability strict',
    writes.every((entry) => entry.requested === 'strict'),
    writes.slice(0, 4),
  );
  const honoured = writes.every((entry) => entry.reported === 'strict');
  report.notes[`strict_durability_${session.kind}`] = {
    readwrite_transactions: writes.length,
    reported: [...new Set(writes.map((entry) => entry.reported))],
    honoured,
  };
  // Chromium implements the option; WebKit may ignore the hint. That is recorded, not failed.
  record(
    row,
    session.kind === 'chromium'
      ? 'Chromium reports durability strict'
      : 'the durability the browser reports is recorded',
    session.kind !== 'chromium' || honoured,
    { honoured },
  );
  expectNoErrors(row, session);
}

async function corruptQuarantined(row, session, server) {
  await bootAndPlay(session, server, 1500);
  const contract = await hideAndFlush(session.page);
  if (contract) {
    await playFor(session.page, 1500);
    await hideAndFlush(session.page);
  }
  const page = await settleOnBarePage(session, server);
  const named = await store.named(page);
  const bad = '{"corrupt": not json';
  let target = 'resume';
  if (contract) {
    const ring = ringNames(named).sort(
      (a, b) => named.byName.get(a).ship_generation - named.byName.get(b).ship_generation,
    );
    record(row, 'the ring holds two entries', ring.length >= 2, ring);
    target = ring.at(-1);
    // Only the ring is under test: without the exact slot, boot must walk it.
    await store.change(page, { remove: [named.byName.get('resume').id] });
  }
  await store.change(page, { put: [{ ...named.byName.get(target), json: bad }] });

  await boot(session, server);
  await session.page.evaluate(() => window.enginePlayer.ready);
  const restored = await status(session.page);
  record(
    row,
    contract ? 'the next ring entry restored' : 'a fresh game started',
    restored.source === (contract ? 'progress' : 'fresh') && restored.enabled,
    restored.source,
  );
  await playFor(session.page, 2500);
  const parked = (await store.named(session.page)).byName.get('quarantine:0');
  record(row, 'the bad bytes sit in quarantine:0 unchanged', parked?.json === bad, parked?.reason);
  record(
    row,
    'with their origin and a reason',
    parked?.from_slot === target && Boolean(parked?.reason),
    {
      from: parked?.from_slot,
      reason: parked?.reason,
    },
  );
  record(row, 'and their size', parked?.bytes === bad.length, parked?.bytes);
  expectNoErrors(row, session);
}

// Corrupt every stored game and fill both quarantine slots; boot must stop and ask.
async function enterRecovery(session, server) {
  await bootAndPlay(session, server, 1500);
  await hideAndFlush(session.page);
  const page = await settleOnBarePage(session, server);
  const named = await store.named(page);
  const puts = [];
  for (const [name, item] of named.byName) {
    if (name === 'resume' || name.startsWith('progress:')) {
      puts.push({ ...item, json: `{"corrupt record ${name}` });
    }
  }
  for (const index of [0, 1]) {
    puts.push({
      id: `${named.prefix}quarantine:${index}`,
      slot: `quarantine:${index}`,
      kind: 'quarantine',
      reason: 'earlier failure',
      json: `earlier-${index}`,
    });
  }
  await store.change(page, { put: puts });
  const before = inPrefix(await store.read(page), named.prefix);
  await boot(session, server);
  await session.page.locator('#recovery').waitFor({ state: 'visible' });
  return { prefix: named.prefix, before };
}

async function thirdFailureRecovery(row, session, server) {
  const { prefix, before } = await enterRecovery(session, server);
  const { page } = session;
  const state = await status(page);
  record(row, 'boot reports recovery', Boolean(state.recovery), state.recovery);
  record(row, 'and autosave is off', !state.enabled);
  const buttons = await page.evaluate(() =>
    ['recovery-retry', 'recovery-export', 'recovery-new'].map(
      (id) => document.getElementById(id)?.textContent,
    ),
  );
  record(
    row,
    'the screen offers Retry, Export and Start new',
    buttons.join('|') === 'Retry|Export|Start new',
    buttons,
  );
  await page.screenshot({ path: resolve(output, `recovery-${session.kind}.png`) });

  // Long enough for autosave to have run if it were on.
  await page.waitForTimeout(3000);
  const after = inPrefix(await store.read(page), prefix);
  record(row, 'no slot changed', sameRecords(before, after), {
    before: before.length,
    after: after.length,
  });

  await page.locator('#recovery-retry').click();
  await until(page, () =>
    /still cannot be restored/.test(document.getElementById('recovery-status').textContent),
  );
  record(
    row,
    'Retry reruns the restore and stays on the recovery screen',
    await page.locator('#recovery').isVisible(),
  );

  const [download] = await Promise.all([
    page.waitForEvent('download'),
    page.locator('#recovery-export').click(),
  ]);
  const exportPath = resolve(output, `recovery-${session.kind}.json`);
  await download.saveAs(exportPath);
  const exported = JSON.parse(await readFile(exportPath, 'utf8'));
  const stored = inPrefix(await store.read(page), prefix);
  record(
    row,
    'Export downloads every slot and quarantine record as one file',
    exported.format === 'engine-ship-export' && exported.records.length === stored.length,
    { records: exported.records.length, stored: stored.length, file: download.suggestedFilename() },
  );
  record(
    row,
    'the export holds the corrupt bytes',
    JSON.stringify(exported).includes('corrupt record'),
  );
  expectNoErrors(row, session);
}

async function startNewKeepsData(row, session, server) {
  const { before } = await enterRecovery(session, server);
  const { page } = session;
  const originals = before
    .filter((item) => !item.id.endsWith(':ship-meta'))
    .map((item) => item.json);
  await page.locator('#recovery-new').click();
  await page.locator('#recovery').waitFor({ state: 'hidden' });
  await until(page, () => window.enginePlayer.progress().persistence.enabled);
  const began = await tickOf(page);
  await until(page, (tick) => window.enginePlayer.progress().tick > tick + 30, began);
  record(row, 'a fresh game runs after Start new', true);

  const after = await store.named(page);
  const everything = after.items.map((item) => item.json);
  const kept = originals.filter((json) => everything.includes(json));
  record(row, 'every original record is still stored', kept.length === originals.length, {
    kept: kept.length,
    originals: originals.length,
  });
  const meta = JSON.parse(after.byName.get('ship-meta').json);
  record(
    row,
    'ship-meta marks recovery_resolved',
    Boolean(meta.recovery_resolved?.at),
    meta.recovery_resolved,
  );
  record(
    row,
    'the earlier quarantine records are untouched',
    after.byName.get('quarantine:0')?.json === 'earlier-0' &&
      after.byName.get('quarantine:1')?.json === 'earlier-1',
  );
  // Autosave runs again: the live slot is rewritten, the archive is not.
  await until(page, () => window.enginePlayer.progress().persistence.exact.ok >= 1, null, 30000);
  const later = await store.named(page);
  record(
    row,
    'autosave writes a valid save again',
    JSON.parse(later.byName.get('resume').json).format?.startsWith('engine-'),
  );
  const archived = [...later.byName.keys()].filter((name) => name.startsWith('archive:'));
  record(row, 'the archive copies remain', archived.length >= 1, archived);
  expectNoErrors(row, session);
}

const WITHHELD = /\/(scene|world)\.json$/;
const withhold = (route) =>
  route.fulfill({ status: 404, contentType: 'text/plain', body: 'withheld' });

async function fatalRestartRestores(row, session, server) {
  await bootAndPlay(session, server, 1500);
  await hideAndFlush(session.page);
  await session.page.close();
  await new Promise((done) => setTimeout(done, 1000));
  const page = await attachPage(session, await session.context.newPage());

  // A fault on boot: the scene is withheld.
  await page.route(WITHHELD, withhold);
  await page.goto(`${server.url}/?backend=${backend}&measure=1`, { waitUntil: 'domcontentloaded' });
  await page.locator('#fatal').waitFor({ state: 'visible' });
  await page.screenshot({ path: resolve(output, `fatal-${session.kind}.png`) });
  record(row, 'a fault shows the fatal screen', true);
  const saved = (await store.named(page)).byName.get('resume');
  await page.waitForTimeout(1500);
  const intact = (await store.named(page)).byName.get('resume');
  record(row, 'the fault left the saved game alone', intact?.json === saved?.json);

  await page.unroute(WITHHELD, withhold);
  await page.locator('#fatal-restart').click();
  await until(page, persistenceReady);
  await page.evaluate(() => window.enginePlayer.ready);
  const restored = await status(page);
  record(
    row,
    'Restart reloads into restore',
    ['resume', 'progress'].includes(restored.source),
    restored.source,
  );
  record(row, 'the fatal screen is gone', !(await page.locator('#fatal').isVisible()));
}

async function twoBuildMigration(row, session, server, builds) {
  await server.serve(builds.previous);
  await bootAndPlay(session, server, 2000);
  const first = await status(session.page);
  record(row, 'build N runs with a progress contract', first.game_id !== null, first.game_id);
  await hideAndFlush(session.page);
  const page = await settleOnBarePage(session, server);
  const written = await store.named(page);
  const ringItem = written.byName.get(ringNames(written)[0]);
  const exactBytes = written.byName.get('resume').json;
  record(
    row,
    'build N saved schema-1 progress',
    ringItem?.schema_version === 1,
    ringItem?.schema_version,
  );

  // The update is deployed at the same origin and path.
  await server.serve(builds.current);
  await boot(session, server);
  await session.page.evaluate(() => window.enginePlayer.ready);
  const restored = await status(session.page);
  record(
    row,
    'build N+1 restored from progress, not the old exact slot',
    restored.source === 'progress',
    restored.source,
  );
  const running = await session.page.evaluate(
    () => window.enginePlayer.profile().identity.build_id,
  );
  record(row, 'and it is build N+1', running === report.build_current, running);
  const after = await store.named(session.page);
  const parked = [...after.byName.keys()].filter((name) => name.startsWith('superseded:'));
  record(
    row,
    'the old exact save was superseded and kept',
    parked.length === 1 && after.byName.get(parked[0]).json === exactBytes,
    parked,
  );
  record(row, 'nothing was quarantined', !after.byName.has('quarantine:0'));

  // The game continues, and its next progress save is the new schema.
  await playFor(session.page, 1500);
  await hideAndFlush(session.page);
  const saved = await store.named(session.page);
  const schemas = ringNames(saved).map((name) => saved.byName.get(name).schema_version);
  record(row, 'the migrated game saves schema-2 progress', schemas.includes(2), schemas);
  const tick = await tickOf(session.page);
  await session.page.waitForTimeout(500);
  record(row, 'and keeps ticking', (await tickOf(session.page)) > tick);
  expectNoErrors(row, session);
}

// The same recorded inputs on the same synthetic clock, once with autosave working and once
// with storage broken (autosave off), must reach the same state hashes. Each frame advances
// a hair over 1/60 s, so every frame runs exactly one tick whatever the browser's speed, and
// each input changes at a tick, not at a frame.
const RECORDED_INPUT = [
  [20, 'down', 'KeyD'],
  [140, 'up', 'KeyD'],
  [150, 'down', 'Space'],
  [158, 'up', 'Space'],
  [200, 'down', 'KeyW'],
  [290, 'up', 'KeyW'],
  [330, 'down', 'KeyA'],
  [420, 'up', 'KeyA'],
  [450, 'down', 'KeyE'],
  [460, 'up', 'KeyE'],
  [520, 'down', 'KeyS'],
  [610, 'up', 'KeyS'],
];
const START_TICK = 120;
// After the first exact autosave (about tick 600) and after the first progress save (3600).
const SAMPLE_TICKS = [320, 620, 1320, 3720];

function replayRecordedInput({ input, start, samples }) {
  const step = 1000 / 60 + 1e-6;
  const fired = new Set();
  const trace = [];
  const advance = () => {
    window.__clock += step;
    window.__frames.shift()(window.__clock);
  };
  const tick = () => window.enginePlayer.progress().tick;
  const yieldToBrowser = () => new Promise((done) => setTimeout(done, 0));
  return (async () => {
    // Frames until the first one is submitted: assets uploaded, nothing left to wait for.
    let ready = false;
    window.enginePlayer.ready.then(() => (ready = true));
    for (let frame = 0; !ready; frame++) {
      if (frame > 20000) throw new Error('The first frame was never submitted');
      advance();
      await yieldToBrowser();
    }
    for (let frame = 0; tick() < start; frame++) {
      if (frame > 20000) throw new Error('The game never reached the start tick');
      advance();
      await yieldToBrowser();
    }
    const last = samples.at(-1);
    while (tick() < last) {
      const now = tick();
      input.forEach(([at, direction, code], index) => {
        if (start + at !== now || fired.has(index)) return;
        fired.add(index);
        const type = direction === 'down' ? 'keydown' : 'keyup';
        window.dispatchEvent(new KeyboardEvent(type, { code, key: code, bubbles: true }));
      });
      advance();
      const after = tick();
      if (samples.includes(after) && !trace.some(([seen]) => seen === after)) {
        trace.push([after, window.enginePlayer.snapshot().state_hash]);
      }
      await yieldToBrowser();
    }
    return trace;
  })();
}

async function autosaveDeterminism(row, kind, browser, server) {
  const play = async (broken) => {
    const session = await openSession(browser, kind, [
      pumpFramesOnly,
      ...(broken ? [breakIndexedDb] : []),
    ]);
    try {
      const { page } = session;
      await page.goto(`${server.url}/?backend=${backend}&measure=1`, {
        waitUntil: 'domcontentloaded',
        timeout,
      });
      await until(page, () => window.__frames?.length > 0);
      await until(page, persistenceReady);
      const args = { input: RECORDED_INPUT, start: START_TICK, samples: SAMPLE_TICKS };
      const trace = await page.evaluate(replayRecordedInput, args);
      return { trace, final: await status(page), errors: session.seen.errors };
    } finally {
      await session.context.close();
    }
  };
  const on = await play(false);
  const off = await play(true);
  record(row, 'autosave ran in the first replay', on.final.exact.ok >= 5, on.final.exact);
  record(
    row,
    'and wrote progress',
    on.final.progress.ok >= 1 || on.final.game_id === null,
    on.final.progress,
  );
  record(
    row,
    'autosave was off in the second',
    !off.final.enabled && off.final.exact.ok === 0,
    off.final,
  );
  record(
    row,
    'the same inputs reach the same state hashes with autosave on and off',
    JSON.stringify(on.trace) === JSON.stringify(off.trace) &&
      on.trace.length === SAMPLE_TICKS.length,
    { on: on.trace, off: off.trace },
  );
  record(row, 'no page error or failed request', on.errors.length + off.errors.length === 0, [
    ...on.errors,
    ...off.errors,
  ]);
}

// ---------------------------------------------------------------------------- the driver

const CASES = [
  ['reload_exact', reloadExact, [holdFramesWhileMarked]],
  ['autosave_10s', autosave10s, []],
  ['hidden_saves', hiddenSaves, []],
  ['strict_durability', strictDurability, [logTransactions]],
  ['corrupt_quarantined', corruptQuarantined, []],
  ['third_failure_recovery', thirdFailureRecovery, []],
  ['start_new_keeps_data', startNewKeepsData, []],
  ['fatal_restart_restores', fatalRestartRestores, []],
  ['two_build_migration', twoBuildMigration, [], 'upgrade'],
  ['autosave_determinism', autosaveDeterminism, null],
];

async function runCase(entry, kind, browser, server, builds) {
  const [id, body, scripts, needs] = entry;
  const only = options.get('cases');
  if (only && !String(only).split(',').includes(id)) return;
  const row = { id, browser: kind, passed: false, checks: [] };
  report.cases.push(row);
  if (needs === 'upgrade' && !builds.previous) {
    row.skipped = 'needs --game-upgrade (two builds with a progress migration)';
    row.passed = true;
    return;
  }
  if (id !== 'two_build_migration') await server.serve(builds.current);
  let session = null;
  try {
    if (scripts === null) {
      await body(row, kind, browser, server);
    } else {
      session = await openSession(browser, kind, scripts);
      await body(row, session, server, builds);
    }
    row.passed = row.checks.length > 0 && row.checks.every((check) => check.passed);
  } catch (error) {
    row.error = String(error?.stack || error);
    await session?.page
      .screenshot({ path: resolve(output, `${id}-${kind}-failure.png`), timeout: 5000 })
      .catch(() => {});
  } finally {
    await session?.context.close().catch(() => {});
  }
}

const servers = [];
const browsers = [];
try {
  const kinds = String(options.get('browser') || 'chromium')
    .split(',')
    .map((kind) => kind.trim());
  assert(
    kinds.every((kind) => ['chromium', 'webkit'].includes(kind)),
    'Browser must be chromium, webkit or both',
  );
  const builds = options.has('game-upgrade')
    ? await exportUpgradeBuilds()
    : { current: resolve(String(options.get('export'))) };
  const server = await switchableServer();
  servers.push(server);
  for (const kind of kinds) {
    const browser =
      kind === 'webkit' ? await loadBrowserTools().webkit.launch() : await launchBrowser();
    browsers.push(browser);
    report[`${kind}_version`] = browser.version();
    for (const entry of CASES) await runCase(entry, kind, browser, server, builds);
    browsers.pop();
    await browser.close();
  }
  report.passed = report.cases.length > 0 && report.cases.every((row) => row.passed);
} catch (error) {
  report.error = String(error?.stack || error);
} finally {
  for (const browser of browsers) await browser.close();
  for (const server of servers) await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
