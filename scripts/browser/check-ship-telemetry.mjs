// Real-browser acceptance of the ship platform slice and its analytics upload (WEB-6).
// It exports the platform fixture game with `--shell ship`, serves the export and a local
// fixture endpoint on 127.0.0.1 and drives Chromium with Playwright.
//
//   node scripts/browser/check-ship-telemetry.mjs --project examples/platform-fixture --web WEB
//        --output NEW_DIR [--backend webgl|webgpu] [--cases a,b] [--timeout-ms N]
//        [--reuse-export DIR]
//
// Cases:
//   facts_replay               60 s of play with two hide/show cycles and an accepted sheet: the
//                              recorded input frames, platform messages included, replay in Wasm
//                              under node to the same state hash at every tick
//   queue_reload               events queued while the endpoint answers 503 survive a reload and
//                              arrive once when it answers 200
//   queue_offline              events queued while the context is offline arrive once when it
//                              comes back
//   clock_premise              the check that the fake clock is paused between advances passes
//                              on the paused clock and fails when the pause is left out
//   consent_off_sends_nothing  two minutes of play with the sheet declined, and with it never
//                              answered, while the game emits regardless: no request
//   two_day_tape               48 h of synthetic play in nine sessions with reloads and clock
//                              jumps on Playwright's clock: every event the simulation emitted
//                              reaches the endpoint exactly once
//
// The clock cases (consent_off_sends_nothing, two_day_tape) pause the fake clock as they install
// it, so only advance() and the jumps move time, and each records that a real-time sleep after
// the first load leaves performance.now() unchanged.
//
// The server reads the exported platform.json and routes its analytics endpoint to the local receiver.
// Writes the endpoint's received log, a report.json and failure screenshots to --output. Needs
// target/debug/engine, web/pkg, Playwright's Chromium and the I-3/I-4 installs. The fake
// clock, queue and consent logic are covered without a browser by check-ship-telemetry-host.mjs
// and `cargo test -p engine_web`.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, readFile, realpath, stat, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { extname, join, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { argumentsMap, boundedInteger, launchBrowser } from './performance-browser.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const VIEWPORT = { width: 390, height: 844, dpr: 2 };
const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json',
  '.wasm': 'application/wasm',
  '.png': 'image/png',
};
const SHEET_TEXT = 'The fixture counts anonymous sessions. Accept to help.';
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const options = argumentsMap();
if (!options.has('output') || !(options.has('project') || options.has('reuse-export')))
  throw new Error(
    'Usage: node scripts/browser/check-ship-telemetry.mjs --project PROJECT --web WEB --output NEW_DIR [--backend webgl|webgpu] [--cases a,b] [--timeout-ms N] [--reuse-export DIR]',
  );
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const timeout = boundedInteger(options, 'timeout-ms', 180000, 1, 3600000);
const backend = String(options.get('backend') || 'webgl');
assert(['webgl', 'webgpu'].includes(backend), 'Backend must be webgl or webgpu');
const report = {
  passed: false,
  scope: 'ship platform slice and analytics upload in Chromium',
  backend,
  cases: [],
  notes: {},
};

// ------------------------------------------------------------------------ servers

// The export, plus a /platform.json the test sets per case.
async function exportServer(root) {
  const packaged = JSON.parse(await readFile(join(root, 'platform.json'), 'utf8'));
  assert.equal(packaged.channel, 'store');
  assert.equal(packaged.profile, 'release');
  assert.equal(packaged.analytics.provider, 'first_party');
  assert.equal(packaged.consent.sheet_regime, 'gdpr');
  const state = { root: await realpath(root), packaged, platform: null };
  const server = createServer(async (request, response) => {
    try {
      const pathname = decodeURIComponent(new URL(request.url, 'http://localhost').pathname);
      if (pathname === '/platform.json' && state.platform) {
        const bytes = Buffer.from(JSON.stringify(state.platform));
        response.writeHead(200, {
          'Content-Type': 'application/json',
          'Cache-Control': 'no-store',
        });
        response.end(bytes);
        return;
      }
      const file = await realpath(
        resolve(state.root, `.${pathname === '/' ? '/index.html' : pathname}`),
      );
      if (!file.startsWith(state.root + sep)) throw new Error('outside the export');
      if (!(await stat(file)).isFile()) throw new Error('not a file');
      const bytes = await readFile(file);
      response.writeHead(200, {
        'Content-Type': MIME[extname(file)] || 'application/octet-stream',
        'Content-Length': bytes.length,
        'Cache-Control': 'no-store',
      });
      response.end(bytes);
    } catch {
      response.writeHead(404, { 'Content-Type': 'text/plain' });
      response.end('Not found');
    }
  });
  await listen(server);
  return {
    state,
    url: `http://127.0.0.1:${server.address().port}`,
    close: () => closeServer(server),
  };
}

function listen(server) {
  return new Promise((done, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', done);
  });
}
function closeServer(server) {
  return new Promise((done) => {
    server.close(done);
    server.closeAllConnections();
  });
}

// The fixture endpoint: names every id it stores, counts how often it saw each one.
async function endpointServer() {
  const state = {
    mode: 'ok',
    requests: 0,
    failures: 0,
    batches: [],
    received: new Map(),
    sessions: new Set(),
    installs: new Set(),
  };
  const server = createServer(async (request, response) => {
    const cors = {
      'Access-Control-Allow-Origin': '*',
      'Access-Control-Allow-Headers': 'content-type',
      'Access-Control-Allow-Methods': 'POST, OPTIONS',
    };
    if (request.method === 'OPTIONS') {
      response.writeHead(204, cors);
      response.end();
      return;
    }
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    state.requests++;
    if (state.mode !== 'ok') {
      state.failures++;
      response.writeHead(503, cors);
      response.end('unavailable');
      return;
    }
    try {
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      assert.equal(body.v, 1);
      state.installs.add(body.install);
      state.batches.push(body.events.length);
      for (const event of body.events) {
        state.received.set(event.id, (state.received.get(event.id) ?? 0) + 1);
        state.sessions.add(event.session);
      }
      response.writeHead(200, { ...cors, 'Content-Type': 'application/json' });
      response.end(JSON.stringify({ accepted: body.events.map((event) => event.id) }));
    } catch (error) {
      response.writeHead(400, cors);
      response.end(String(error));
    }
  });
  await listen(server);
  return {
    state,
    url: `http://127.0.0.1:${server.address().port}/ingest`,
    reset() {
      Object.assign(state, {
        mode: 'ok',
        requests: 0,
        failures: 0,
        batches: [],
        received: new Map(),
        sessions: new Set(),
        installs: new Set(),
      });
    },
    log: () => ({
      requests: state.requests,
      failures: state.failures,
      batches: state.batches,
      received: Object.fromEntries(state.received),
    }),
    close: () => closeServer(server),
  };
}

// ----------------------------------------------------------------------- the export

function run(command, args) {
  return new Promise((resolveRun, reject) => {
    const child = spawn(command, args, { cwd: ROOT, stdio: ['ignore', 'pipe', 'pipe'] });
    let text = '';
    child.stdout.on('data', (chunk) => (text += chunk));
    child.stderr.on('data', (chunk) => (text += chunk));
    child.on('error', reject);
    child.on('close', (code) =>
      code === 0
        ? resolveRun(text)
        : reject(
            new Error(
              `${command} ${args.slice(0, 3).join(' ')} exited ${code}\n${text.slice(-4000)}`,
            ),
          ),
    );
  });
}

async function exportFixture() {
  if (options.has('reuse-export')) return resolve(String(options.get('reuse-export')));
  const project = resolve(ROOT, String(options.get('project')));
  const web = resolve(String(options.get('web') || join(ROOT, 'web')));
  const engine = resolve(String(options.get('engine') || join(ROOT, 'target/debug/engine')));
  assert(existsSync(engine), `Build the CLI first: ${engine}`);
  assert(existsSync(join(web, 'pkg/engine_web_bg.wasm')), 'Run scripts/build-web.sh first');
  const destination = join(output, 'export');
  await run(engine, ['build', '--project', project, '--profile', 'dev']);
  await run(engine, [
    'export',
    '--project',
    project,
    '--scene',
    'scenes/main.scene.json',
    '--web',
    web,
    '--target',
    'web',
    '--shell',
    'ship',
    '--output',
    destination,
  ]);
  return destination;
}

// -------------------------------------------------------------------- page helpers

function record(row, name, passed, detail = null) {
  row.checks.push({ name, passed: Boolean(passed), ...(detail === null ? {} : { detail }) });
}

// A context and its page. `clock` (an ISO time) puts the context on Playwright's fake clock.
// `install()` alone leaves that clock flowing in real time (Playwright 1.63 resumes it unless a
// pauseAt is logged), so a real-time sleep would fire frames and step the simulation. Pausing
// it before the page opens makes runFor and fastForward (advance() and the jumps) the only
// things that move time, on every load of the context. `pause: false` exists only for the
// clock_premise case, which shows the premise check catches an unpaused clock.
async function openSession(
  browser,
  server,
  { endpoint, regime, clock = null, record: tape = false, pause = true, sharedContext },
) {
  const context =
    sharedContext ??
    (await browser.newContext({
      viewport: { width: VIEWPORT.width, height: VIEWPORT.height },
      deviceScaleFactor: VIEWPORT.dpr,
      isMobile: true,
      hasTouch: true,
    }));
  if (clock) {
    await context.clock.install({ time: new Date(clock) });
    if (pause) await context.clock.pauseAt(new Date(Date.parse(clock) + 1000));
  }
  const packaged = server.state.packaged;
  server.state.platform = endpoint
    ? {
        ...packaged,
        profile: 'dev',
        channel: 'lab',
        analytics: { ...packaged.analytics, endpoint },
        consent: { ...packaged.consent, sheet_regime: regime ?? packaged.consent.sheet_regime },
      }
    : null;
  const page = await context.newPage();
  page.setDefaultTimeout(timeout);
  const session = { context, page, clock: Boolean(clock), errors: [], tape, server };
  page.on('pageerror', (error) => session.errors.push(`pageerror: ${error.message}`));
  page.on('console', (message) => {
    if (message.type() === 'error') session.errors.push(`console: ${message.text()}`);
  });
  page.on('response', (response) => {
    if (response.status() >= 400 && !response.url().endsWith('/favicon.ico'))
      session.errors.push(`HTTP ${response.status()} ${response.url()}`);
  });
  await load(session, true);
  if (clock) {
    // The premise every clock case rests on: with the page loaded, real time alone moves
    // nothing. A clock flowing in real time shows about 2000 ms here.
    const before = await session.page.evaluate(() => performance.now());
    await sleep(2000);
    const after = await session.page.evaluate(() => performance.now());
    session.premise = { before, after };
  }
  return session;
}

function recordClockPaused(row, session, prefix = '') {
  const { before, after } = session.premise;
  record(row, `${prefix}the fake clock is paused between advances`, after === before, {
    before,
    after,
  });
}

async function load(session, first = false) {
  const { page, server } = session;
  const query = `?backend=${backend}${session.tape ? '&record=1' : ''}`;
  if (first) await page.goto(`${server.url}/${query}`, { waitUntil: 'domcontentloaded' });
  else await page.reload({ waitUntil: 'domcontentloaded' });
  for (let turn = 0; turn < 600; turn++) {
    const ready = await page
      .evaluate(() => {
        // A promise cannot be polled; latch its settlement into a flag the next turn reads.
        if (!window.enginePlayer) return false;
        if (window.__telemetryReady === undefined) {
          window.__telemetryReady = false;
          window.enginePlayer.ready.then(() => {
            window.__telemetryReady = true;
          });
        }
        return window.__telemetryReady;
      })
      .catch(() => false);
    if (ready) return;
    await advance(session, 100);
  }
  throw new Error('The player never became ready');
}

// Real time, or the fake clock in slices with room for IndexedDB and fetch between them.
async function advance(session, milliseconds) {
  if (!session.clock) return sleep(milliseconds);
  for (let left = milliseconds; left > 0; left -= 250) {
    await session.context.clock.runFor(Math.min(250, left));
    await sleep(15);
  }
}

const hook = (session, name, ...args) =>
  session.page.evaluate(
    ([method, parameters]) => {
      const platform = window.enginePlayer.platform();
      return platform[method](...parameters);
    },
    [name, args],
  );
const status = (session) => hook(session, 'status');
const tickOf = (session) => session.page.evaluate(() => window.enginePlayer.progress().tick);

async function until(session, predicate, label, milliseconds = timeout) {
  const deadline = Date.now() + milliseconds;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await advance(session, 200);
  }
  throw new Error(`Timed out waiting for ${label}`);
}

async function sheetVisible(session) {
  return session.page.evaluate(() => {
    const sheet = document.getElementById('consent-sheet');
    return Boolean(sheet && !sheet.hidden);
  });
}

// The sheet, answered the way the player does it: a click. A fake-clock context answers
// through the hook because Playwright's actionability checks wait on animation frames.
async function answer(session, choice) {
  await until(session, () => sheetVisible(session), 'the consent sheet');
  if (session.clock) await hook(session, 'answerSheet', choice);
  else await session.page.click(`#consent-${choice}`);
  await until(session, async () => !(await sheetVisible(session)), 'the sheet to close');
}

// The game listens for keys on window. The consent sheet takes focus and stops keyboard events
// at its own root (a modal), so a Playwright key press while it is open, or just after it
// closed with focus still on its button, never reaches the game. Dispatching on window
// reaches the game in every sheet state, which is what the consent gate check needs.
function holdKey(session, code, down) {
  return session.page.evaluate(
    ([key, type]) => window.dispatchEvent(new KeyboardEvent(type, { code: key, bubbles: true })),
    [code, down ? 'keydown' : 'keyup'],
  );
}

async function setHidden(session, hidden) {
  await session.page.evaluate((value) => {
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => value });
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      get: () => (value ? 'hidden' : 'visible'),
    });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}

async function screenshotOnFailure(session, id) {
  await session?.page
    .screenshot({ path: resolve(output, `${id}-failure.png`), timeout: 5000 })
    .catch(() => {});
}

async function tidy(session) {
  if (!session) return;
  session.cost = await status(session)
    .then((s) => s.cost)
    .catch(() => null);
  await session.context.close().catch(() => {});
}

// ---------------------------------------------------------------- the replay in node

// Replay a ?record=1 tape on a fresh simulation of the export: the platform messages are in
// the frames, so there is no live provider, and every state hash must match.
async function replayTape(exportDirectory, tape) {
  const bindingsFile = join(exportDirectory, 'pkg/engine_web.js');
  const module = await import(pathToFileURL(bindingsFile).href);
  module.initSync({ module: await readFile(join(exportDirectory, 'pkg/engine_web_bg.wasm')) });
  const scene = await readFile(join(exportDirectory, 'scene.json'), 'utf8');
  const simulation = new module.WasmSimulation(scene, tape.checkpoint.seed);
  try {
    simulation.restore_checkpoint(JSON.stringify(tape.checkpoint));
    const hashOf = () => JSON.parse(simulation.state_json()).state_hash;
    const compared = [];
    let mismatch = null;
    if (hashOf() !== tape.hashes[0]) mismatch = { tick: 0 };
    for (let index = 0; index < tape.actions.length && !mismatch; index++) {
      simulation.action_step(1, JSON.stringify(tape.actions[index]));
      const actual = hashOf();
      if (index % 600 === 599) compared.push(index + 1);
      if (actual !== tape.hashes[index + 1]) mismatch = { tick: index + 1 };
    }
    return { frames: tape.actions.length, checkpoints: compared, mismatch };
  } finally {
    simulation.free();
  }
}

// ------------------------------------------------------------------------- the cases

const CASES = [
  {
    id: 'packaged_two_tab_consent',
    async body(row, ctx) {
      // Omit overrides so both players boot from the actual release platform.json.
      const sender = (ctx.session = await openSession(ctx.browser, ctx.server, {}));
      await sender.context.route(ctx.server.state.packaged.analytics.endpoint, async (route) => {
        const response = await route.fetch({ url: ctx.endpoint.url });
        await route.fulfill({ response });
      });
      const other = await openSession(ctx.browser, ctx.server, { sharedContext: sender.context });
      await until(other, () => sheetVisible(other), 'the second launch sheet');
      await answer(sender, 'accept');
      await until(
        sender,
        async () => (await hook(sender, 'storedEventIds')).length > 0,
        'a persisted event',
      );
      await hook(sender, 'flush');
      assert(ctx.endpoint.state.received.size > 0, 'the packaged endpoint received a real effect');
      await until(
        sender,
        async () => (await hook(sender, 'storedEventIds')).length > 0,
        'another unsent event',
      );
      await answer(other, 'decline');
      await until(
        other,
        async () => (await hook(other, 'storedEventIds')).length === 0,
        'durable withdrawal',
      );
      const delivered = ctx.endpoint.state.requests;
      await hook(sender, 'flush');
      record(
        row,
        'the stale player cannot send after withdrawal',
        ctx.endpoint.state.requests === delivered,
      );
      record(
        row,
        'the peer observes the expired consent',
        !(await status(sender)).analytics_allowed,
      );
      await load(sender);
      record(
        row,
        'reload reads the denied answer',
        !(await status(sender)).analytics_allowed && !(await sheetVisible(sender)),
      );
    },
  },
  {
    id: 'facts_replay',
    async body(row, ctx) {
      const session = (ctx.session = await openSession(ctx.browser, ctx.server, {
        endpoint: ctx.endpoint.url,
        record: true,
      }));
      await until(session, () => sheetVisible(session), 'the launch sheet');
      const text = await session.page.textContent('#consent-text');
      record(row, 'the sheet shows consent.sheet_text', text === SHEET_TEXT, text);
      await answer(session, 'accept');
      record(row, 'accepting closes the sheet', !(await sheetVisible(session)));
      const hostMs = 1000;
      await sleep(15 * hostMs);
      for (let cycle = 0; cycle < 2; cycle++) {
        await setHidden(session, true);
        await sleep(1500);
        await setHidden(session, false);
        await sleep(cycle === 0 ? 15 * hostMs : 3 * hostMs);
      }
      await until(session, async () => (await tickOf(session)) >= 3300, 'tick 3300', 120000);
      const tape = await session.page.evaluate(() => window.enginePlayer.recording());
      assert(tape, 'the player did not record (?record=1)');
      const kinds = tape.actions.flatMap((frame) =>
        (frame.messages ?? [])
          .filter((message) => message.channel === 'engine.platform@1')
          .map((message) => message.payload.kind),
      );
      const count = (kind) => kinds.filter((value) => value === kind).length;
      record(
        row,
        'host.session was recorded once',
        count('host.session') === 1,
        count('host.session'),
      );
      record(row, 'host.ready was recorded', count('host.ready') === 1);
      // The driver reports consent.status once, when the launch gather resolves (the sheet
      // answer), and again only when the status changes: an unchanged one is not repeated.
      const statuses = tape.actions.flatMap((frame) =>
        (frame.messages ?? [])
          .filter(
            (message) =>
              message.channel === 'engine.platform@1' && message.payload.kind === 'consent.status',
          )
          .map((message) => message.payload.data),
      );
      record(
        row,
        'consent.status was recorded once, with analytics allowed',
        statuses.length === 1 && statuses[0].analytics === 'allowed',
        statuses,
      );
      record(
        row,
        'a clock sample at attach and one per resume',
        count('clock.sample') >= 3,
        count('clock.sample'),
      );
      record(
        row,
        'one lifecycle.resumed per return',
        count('lifecycle.resumed') === 2,
        count('lifecycle.resumed'),
      );
      const widest = Math.max(
        ...tape.actions.map(
          (frame) =>
            (frame.messages ?? []).filter((message) => message.channel === 'engine.platform@1')
              .length,
        ),
      );
      record(row, 'no frame carries more than 8 platform messages', widest <= 8, widest);
      const replay = await replayTape(ctx.exportDirectory, tape);
      record(row, 'the tape replays to identical state hashes', replay.mismatch === null, replay);
      record(
        row,
        'a checkpoint was compared at every 600th tick',
        replay.checkpoints.length >= 4,
        replay.checkpoints,
      );
      const state = await status(session);
      report.notes.per_step_ms = state.cost.steps
        ? (state.cost.before_ms + state.cost.after_ms) / state.cost.steps
        : null;
      report.notes.steps_measured = state.cost.steps;
      record(row, 'the slice stayed usable', state.usable && !state.fault, state.fault);
      record(row, 'no page errors', session.errors.length === 0, session.errors);
    },
  },
  {
    id: 'queue_reload',
    async body(row, ctx) {
      ctx.endpoint.state.mode = 'fail';
      const session = (ctx.session = await openSession(ctx.browser, ctx.server, {
        endpoint: ctx.endpoint.url,
      }));
      await answer(session, 'accept');
      await sleep(12000);
      await hook(session, 'flush');
      await sleep(500);
      const queued = await status(session);
      record(
        row,
        'the endpoint was tried and refused',
        ctx.endpoint.state.failures >= 1,
        ctx.endpoint.state.failures,
      );
      record(
        row,
        'nothing was lost to the failure',
        queued.uploader.queued >= 20,
        queued.uploader.queued,
      );
      const before = await hook(session, 'eventIds');
      await sleep(500);
      await load(session);
      const after = await status(session);
      record(row, 'a stored answer shows no sheet again', !(await sheetVisible(session)));
      record(row, 'the queue survived the reload', after.uploader.queued >= before.length, {
        before: before.length,
        after: after.uploader.queued,
      });
      record(row, 'the install id survived the reload', after.install_id === queued.install_id);
      record(row, 'a new boot per page load', after.boot !== queued.boot);
      ctx.endpoint.state.mode = 'ok';
      await until(
        session,
        async () => {
          await hook(session, 'flush');
          return before.every((id) => ctx.endpoint.state.received.has(id));
        },
        'every queued id at the endpoint',
        60000,
      );
      const counts = before.map((id) => ctx.endpoint.state.received.get(id));
      record(
        row,
        'every pre-reload id arrived exactly once',
        counts.every((n) => n === 1),
        counts.filter((n) => n !== 1),
      );
      record(
        row,
        'no page errors',
        session.errors.filter((e) => !e.includes('503')).length === 0,
        session.errors,
      );
    },
  },
  {
    id: 'queue_offline',
    async body(row, ctx) {
      const session = (ctx.session = await openSession(ctx.browser, ctx.server, {
        endpoint: ctx.endpoint.url,
      }));
      await answer(session, 'accept');
      await sleep(5000);
      const requestsBefore = ctx.endpoint.state.requests;
      await session.context.setOffline(true);
      await sleep(10000);
      await hook(session, 'flush');
      await sleep(500);
      const received = ctx.endpoint.state.received.size;
      const offline = await status(session);
      const waiting = await hook(session, 'eventIds');
      record(
        row,
        'events queue while offline',
        offline.uploader.queued >= 15,
        offline.uploader.queued,
      );
      record(
        row,
        'an offline page makes no request',
        ctx.endpoint.state.requests === requestsBefore,
        ctx.endpoint.state.requests,
      );
      await sleep(8000);
      record(row, 'no retry loop while offline', ctx.endpoint.state.received.size === received);
      await session.context.setOffline(false);
      await sleep(500);
      await until(
        session,
        async () => {
          await hook(session, 'flush');
          return waiting.every((id) => ctx.endpoint.state.received.has(id));
        },
        'the queue to drain after the context came back',
        60000,
      );
      const counts = waiting.map((id) => ctx.endpoint.state.received.get(id));
      record(
        row,
        'every id arrived exactly once',
        counts.every((n) => n === 1),
        counts.filter((n) => n !== 1),
      );
      record(
        row,
        'no page errors',
        session.errors.filter((e) => !/ERR_INTERNET_DISCONNECTED|Failed to fetch/.test(e))
          .length === 0,
        session.errors,
      );
    },
  },
  {
    // The premise check itself: it passes on the paused clock the clock cases use, and fails
    // when openSession skips the pause, so a clock that flows in real time cannot go unseen.
    id: 'clock_premise',
    async body(row, ctx) {
      for (const pause of [true, false]) {
        const session = (ctx.session = await openSession(ctx.browser, ctx.server, {
          endpoint: ctx.endpoint.url,
          clock: '2026-11-03T08:00:00Z',
          pause,
        }));
        const probe = { checks: [] };
        recordClockPaused(probe, session);
        const [premise] = probe.checks;
        record(
          row,
          pause
            ? 'with the pause, the premise check passes'
            : 'without the pause, the premise check fails',
          premise.passed === pause,
          premise.detail,
        );
        record(row, `pause ${pause}: no page errors`, session.errors.length === 0, session.errors);
        await tidy(session);
        ctx.session = null;
      }
    },
  },
  {
    id: 'consent_off_sends_nothing',
    async body(row, ctx) {
      for (const mode of ['declined', 'never_answered']) {
        ctx.endpoint.reset();
        const session = (ctx.session = await openSession(ctx.browser, ctx.server, {
          endpoint: ctx.endpoint.url,
          clock: '2026-11-03T08:00:00Z',
        }));
        recordClockPaused(row, session, `${mode}: `);
        await until(session, () => sheetVisible(session), 'the launch sheet');
        if (mode === 'declined') await answer(session, 'decline');
        // The game emits a heartbeat on every tick while KeyE is held, whatever the facet says.
        await holdKey(session, 'KeyE', true);
        await advance(session, 120000);
        await holdKey(session, 'KeyE', false);
        const state = await status(session);
        const log = await hook(session, 'effectLog');
        const emitted = log.filter((entry) => entry.effect.effect === 'analytics.event').length;
        record(row, `${mode}: the game emitted events`, emitted > 50, emitted);
        record(row, `${mode}: the host forwarded none`, state.effects === 0, state.effects);
        record(
          row,
          `${mode}: the queue is empty`,
          state.uploader.accepted === 0 && state.uploader.queued === 0,
        );
        record(
          row,
          `${mode}: the endpoint saw no request`,
          ctx.endpoint.state.requests === 0,
          ctx.endpoint.state.requests,
        );
        record(row, `${mode}: analytics stays denied`, state.analytics_allowed === false);
        record(
          row,
          `${mode}: sheet state`,
          (await sheetVisible(session)) === (mode === 'never_answered'),
        );
        record(row, `${mode}: no page errors`, session.errors.length === 0, session.errors);
        await tidy(session);
        ctx.session = null;
      }
    },
  },
  {
    id: 'two_day_tape',
    async body(row, ctx) {
      const hours = [0, 6, 12, 18, 24, 30, 36, 42, 48];
      // The reload at this hour runs its clock jump with KeyE held: the frame that jump fires
      // steps the simulation and emits before the page goes away, every run.
      const HELD_JUMP = 24;
      const expected = new Set();
      const forwarded = new Set();
      const rolledOver = [];
      let heldJumpEmitted = 0;
      const steppedAfterRead = [];
      const session = (ctx.session = await openSession(ctx.browser, ctx.server, {
        endpoint: ctx.endpoint.url,
        clock: '2026-11-03T08:00:00Z',
      }));
      recordClockPaused(row, session);
      // One page load's reads of the effect log. The world keeps 128 effects, and every clock
      // movement can step the simulation (a visible page steps in the frame a fastForward
      // fires), so a read follows each one, the last right before the reload.
      let page = null;
      const harvest = async () => {
        const state = await status(session);
        const suffix = state.attaches > 1 ? `.${state.attaches}` : '';
        const log = await hook(session, 'effectLog');
        if (log.length >= 128 && log[0].serial > page.seen + 1)
          rolledOver.push({ boot: state.boot, seen: page.seen, oldest: log[0].serial });
        let added = 0;
        for (const entry of log) {
          if (entry.serial <= page.seen) continue;
          page.seen = entry.serial;
          if (entry.effect.effect !== 'analytics.event') continue;
          const id = `${state.install_id}-${state.boot}${suffix}-${entry.serial}`;
          expected.add(id);
          page.ids.push(id);
          added++;
        }
        for (const id of await hook(session, 'eventIds')) forwarded.add(id);
        return added;
      };
      let previousHour = 0;
      const sessionsSeen = [];
      for (const hour of hours) {
        if (hour > 0) {
          if (hour === HELD_JUMP) await holdKey(session, 'KeyE', true);
          await session.context.clock.fastForward((hour - previousHour) * 3600 * 1000);
          previousHour = hour;
          const added = await harvest();
          if (hour === HELD_JUMP) {
            heldJumpEmitted = added;
            await holdKey(session, 'KeyE', false);
          }
          // Events the last frames emitted are in the stored queue (or already delivered)
          // before the reload, so the check does not race the IndexedDB write. The wait is in
          // real time, which the paused fake clock ignores: moving that clock would step the
          // simulation again after the read.
          const deadline = Date.now() + 30000;
          for (;;) {
            const stored = new Set(await hook(session, 'storedEventIds'));
            if (page.ids.every((id) => stored.has(id) || ctx.endpoint.state.received.has(id)))
              break;
            if (Date.now() > deadline)
              throw new Error('Timed out waiting for the queue to be stored before the reload');
            await sleep(50);
          }
          // Nothing stepped since the read: a second one finds no new entry.
          if ((await harvest()) > 0) steppedAfterRead.push(hour);
          await load(session);
        }
        if (hour === 0) await answer(session, 'accept');
        const first = await status(session);
        sessionsSeen.push(first.boot);
        // Entries the restored world held at attach belong to the previous page load. The
        // slice records that serial at attach: reading the log here would also skip events
        // emitted between the player becoming ready and this point.
        page = { seen: first.effect_baseline, ids: [] };
        for (let second = 0; second < 20; second++) {
          await advance(session, 1000);
          await harvest();
          if (second === 9) {
            // A clock jump inside the session: the host reports it, nothing else changes.
            await session.context.clock.fastForward(30 * 60 * 1000);
            await harvest();
          }
        }
        await setHidden(session, true);
        await until(
          session,
          async () => (await status(session)).uploader.queued === 0,
          'the queue to empty',
          90000,
        );
        await harvest();
        await setHidden(session, false);
      }
      const received = ctx.endpoint.state.received;
      const missing = [...expected].filter((id) => !received.has(id));
      const unexpected = [...received.keys()].filter((id) => !expected.has(id));
      const repeated = [...received.entries()].filter(([, count]) => count !== 1);
      record(
        row,
        'nine sessions, nine boots',
        new Set(sessionsSeen).size === hours.length,
        sessionsSeen.length,
      );
      record(
        row,
        'the simulation emitted a few hundred events',
        expected.size >= 300,
        expected.size,
      );
      record(
        row,
        'every emitted event reached the endpoint',
        missing.length === 0,
        missing.slice(0, 5),
      );
      record(
        row,
        'nothing arrived that was not emitted',
        unexpected.length === 0,
        unexpected.slice(0, 5),
      );
      record(row, 'each id arrived exactly once', repeated.length === 0, repeated.slice(0, 5));
      record(
        row,
        'the effect log never rolled past an unread entry',
        rolledOver.length === 0,
        rolledOver.slice(0, 5),
      );
      record(
        row,
        'nothing stepped between the last read and a reload',
        steppedAfterRead.length === 0,
        steppedAfterRead,
      );
      record(
        row,
        'the clock jump before a reload stepped and its events were counted',
        heldJumpEmitted > 0,
        heldJumpEmitted,
      );
      record(
        row,
        'the host forwarded exactly what the simulation emitted',
        forwarded.size === expected.size,
        {
          forwarded: forwarded.size,
          expected: expected.size,
        },
      );
      record(row, 'one install id throughout', ctx.endpoint.state.installs.size === 1, [
        ...ctx.endpoint.state.installs,
      ]);
      record(row, 'batches stay within 50 events', Math.max(...ctx.endpoint.state.batches) <= 50);
      record(row, 'no page errors', session.errors.length === 0, session.errors);
    },
  },
];

// ------------------------------------------------------------------------- the run

const servers = [];
let browser = null;
try {
  const exportDirectory = await exportFixture();
  const manifest = JSON.parse(
    await readFile(join(exportDirectory, 'export-manifest.json'), 'utf8'),
  );
  assert.equal(manifest.shell, 'ship', 'The fixture must be exported with --shell ship');
  report.build_id = manifest.application_build?.build_id ?? null;
  const server = await exportServer(exportDirectory);
  const endpoint = await endpointServer();
  servers.push(server, endpoint);
  browser = await launchBrowser();
  report.chromium_version = browser.version();
  const only = options.get('cases') ? String(options.get('cases')).split(',') : null;
  for (const entry of CASES) {
    if (only && !only.includes(entry.id)) continue;
    const row = { id: entry.id, passed: false, checks: [] };
    report.cases.push(row);
    endpoint.reset();
    const ctx = { browser, server, endpoint, exportDirectory, session: null };
    const started = Date.now();
    try {
      await entry.body(row, ctx);
      row.passed = row.checks.length > 0 && row.checks.every((check) => check.passed);
    } catch (error) {
      row.error = String(error?.stack || error);
      await screenshotOnFailure(ctx.session, entry.id);
    } finally {
      row.seconds = Math.round((Date.now() - started) / 1000);
      await tidy(ctx.session);
      await writeFile(
        resolve(output, `endpoint-${entry.id}.json`),
        JSON.stringify(endpoint.log(), null, 2) + '\n',
      );
    }
  }
  report.passed = report.cases.length > 0 && report.cases.every((row) => row.passed);
} catch (error) {
  report.error = String(error?.stack || error);
} finally {
  await browser?.close();
  for (const server of servers) await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
