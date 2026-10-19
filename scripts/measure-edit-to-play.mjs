// Measure an actual dev-watcher edit -> browser reload -> keyboard movement path.
// Run only on a disposable, already-built project in a coordinated quiet window.
import assert from 'node:assert/strict';
import { spawn, execFile } from 'node:child_process';
import { createWriteStream } from 'node:fs';
import { readFile, writeFile, realpath, mkdir, rename, stat } from 'node:fs/promises';
import { createServer } from 'node:net';
import { hostname, cpus, platform, release, totalmem } from 'node:os';
import { resolve, dirname, relative, isAbsolute, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash, randomUUID } from 'node:crypto';
import { promisify } from 'node:util';
import { performance } from 'node:perf_hooks';
import {
  argumentsMap,
  boundedInteger,
  distribution,
  launchBrowser,
} from './performance-browser.mjs';

const execute = promisify(execFile);
const options = argumentsMap();
const usage =
  'node scripts/measure-edit-to-play.mjs --project DISPOSABLE_PROJECT --file game/src/rules.rs --before "else { 5. }" --after "else { 5.01 }" --name WORKLOAD --output REPORT.json [--runs 20] [--backend webgl|webgpu|auto] [--headed] [--movement-vector 1,0,0]';
for (const name of ['project', 'file', 'before', 'after', 'name', 'output']) {
  if (typeof options.get(name) !== 'string') throw new Error(usage);
}
const sdk = fileURLToPath(new URL('../', import.meta.url));
const project = await realpath(resolve(options.get('project')));
assert.notEqual(
  project,
  await realpath(join(sdk, 'examples/action-game')),
  'Use a disposable project copy, never the checked-in game',
);
const file = await realpath(resolve(project, options.get('file')));
const sourceRelative = relative(project, file);
assert(
  !sourceRelative.startsWith('..') && !isAbsolute(sourceRelative) && file.endsWith('.rs'),
  'Edited file must be Rust source within the disposable project',
);
const before = options.get('before'),
  after = options.get('after');
assert(before && after && before !== after, 'Provide two different, nonempty source strings');
const original = await readFile(file, 'utf8');
assert.equal(original.split(before).length - 1, 1, '--before must occur exactly once');
assert(!original.includes(after), '--after must not already occur in the original source');
const originalMode = (await stat(file)).mode;
const output = resolve(options.get('output'));
const cli = await realpath(resolve(options.get('engine') || join(sdk, 'target/debug/engine')));
const runs = boundedInteger(options, 'runs', 20, 1, 100);
const timeout = boundedInteger(options, 'timeout-ms', 600000, 1000, 3600000);
const pollMs = boundedInteger(options, 'poll-ms', 100, 25, 5000);
const backend = String(options.get('backend') || 'webgl');
assert(['webgl', 'webgpu', 'auto'].includes(backend));
const entityId = String(options.get('entity') || '30000000-0000-4000-8000-000000000001');
const key = String(options.get('key') || 'KeyA');
// Fixtures without a capsule motor can still prove a trusted key caused motion
// in an explicitly expected world-space direction. Legacy motor proofs retain
// their stricter intent/displacement agreement when no vector is supplied.
const movementVector = options.has('movement-vector')
  ? String(options.get('movement-vector')).split(',').map(Number)
  : null;
assert(
  movementVector === null ||
    (movementVector.length === 3 &&
      movementVector.every(Number.isFinite) &&
      Math.hypot(...movementVector) > 0),
  '--movement-vector must contain three finite numbers with nonzero length',
);
const runId = randomUUID();
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const started = performance.now();
const observed = () => ({ elapsed_ms: performance.now() - started, at: new Date().toISOString() });
const report = {
  format: 'engine-edit-to-play-benchmark',
  version: 1,
  run_id: runId,
  started_at: new Date().toISOString(),
  workload: options.get('name'),
  project,
  machine: {
    name: options.get('machine') || hostname(),
    hostname: hostname(),
    platform: platform(),
    release: release(),
    cpu_model: cpus()[0]?.model,
    logical_cpus: cpus().length,
    physical_memory_bytes: totalmem(),
  },
  method: {
    requested_samples: runs,
    source_file: sourceRelative,
    movement: { entity: entityId, key, expected_direction: movementVector },
    source_replacement: { before, after },
    workload:
      'Alternating the specified real Rust expression, plus a unique comment per sample to require distinct source fingerprints; no simulation code is duplicated in JavaScript.',
    pipeline:
      'engine dev watcher; actual native and Wasm compilation/publication; Studio automatic navigation; submitted draw; Play button; physical keyboard event through the browser input map; moved entity; subsequent submitted draw',
    caches:
      'Warm project-private incremental Cargo and OS caches. A single browser process/context persists across automatic page navigations. Initial startup and source restoration are excluded from sample distributions.',
    concurrency:
      'Operator must reserve a quiet window; this script does not establish exclusive machine access or evict OS/compiler caches.',
    viewport: { width: 1280, height: 800, device_scale_factor: 1 },
    poll_ms: pollMs,
    requested_backend: backend,
    software_forced: options.has('software'),
    browser_mode: options.has('headed') ? 'headed' : 'headless',
    timing:
      'Node monotonic timestamps mark observed phase completion. Poll intervals and browser automation latency are included; browser performance timestamps are retained separately and clocks are not subtracted across processes.',
    display_limit:
      'A successful draw call records CPU submission only. GPU completion, compositor presentation, physical scanout and input-to-photon latency are not measured.',
    unmeasured: [
      'compiler internal phase times',
      'exact filesystem publication instant between polls',
      'physical display presentation',
    ],
    percentile:
      'Nearest rank over successful complete endpoints; failures remain in samples and are never converted into successful latencies.',
  },
  source_original_sha256: hash(original),
  engine_cli_sha256: hash(await readFile(cli)),
  samples: [],
  navigations: [],
  browser_errors: [],
  startup: {},
  restoration: {},
};
await mkdir(dirname(output), { recursive: true });
const logPath = output.replace(/\.json$/, '') + '.dev.log';
report.dev_log = logPath;
const log = createWriteStream(logPath);
let watcher,
  browser,
  page,
  expectedSource = original,
  currentSample = null,
  interrupted = false;
let signalCount = 0;
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP'])
  process.on(signal, () => {
    interrupted = true;
    report.interruption = { signal, ...observed() };
    if (++signalCount > 1)
      console.error(
        'Restoring the source and recording the final build state; do not force-stop unless necessary.',
      );
  });
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
async function saveReport() {
  await writeFile(output, JSON.stringify(report, null, 2) + '\n');
}
async function readStatus() {
  return JSON.parse(await readFile(join(project, '.engine/build-status.json'), 'utf8'));
}
async function command(...args) {
  const { stdout } = await execute(cli, args, {
    cwd: project,
    timeout,
    maxBuffer: 16 * 1024 * 1024,
  });
  const envelope = JSON.parse(stdout);
  assert.equal(envelope.ok, true, JSON.stringify(envelope));
  return envelope.result;
}
async function poll(label, read, predicate, target, allowInterrupted = false) {
  const end = performance.now() + timeout;
  let previousObservation = observed(),
    failures = 0,
    lastError = null;
  while (performance.now() < end) {
    if (interrupted && !allowInterrupted) throw new Error('Benchmark interrupted');
    if (report.watcher_error)
      throw new Error(`Dev watcher could not start: ${report.watcher_error}`);
    if (watcher && (watcher.exitCode !== null || watcher.signalCode !== null))
      throw new Error(`Dev watcher exited with ${watcher.exitCode ?? watcher.signalCode}`);
    const attempt = observed();
    try {
      const value = await read();
      if (predicate(value)) {
        const event = {
          ...observed(),
          previous_poll_at: previousObservation,
          poll_started_at: attempt,
          transient_failures: failures,
          last_transient_error: lastError,
          value,
        };
        if (target) target[label] = event;
        return event;
      }
    } catch (error) {
      failures++;
      lastError = error.message;
      if (target) {
        target.transient_errors ||= [];
        if (target.transient_errors.length < 100)
          target.transient_errors.push({ stage: label, ...observed(), message: error.message });
      }
    }
    previousObservation = attempt;
    await sleep(pollMs);
  }
  throw new Error(
    `${label} timed out after ${timeout}ms; last transport error: ${lastError || 'none'}`,
  );
}
async function progress() {
  return page.evaluate(() => window.engineStudio?.progress());
}
async function movement() {
  return page.evaluate((id) => {
    const progress = window.engineStudio?.progress();
    if (!progress?.ready) return null;
    const snapshot = window.engineStudio.state();
    const components = snapshot.scene.entities[id]?.components;
    return {
      progress,
      tick: snapshot.tick,
      state_hash: snapshot.state_hash,
      scene_revision: snapshot.scene_revision,
      position: components?.['engine.transform3d@1']?.translation ?? null,
      desired_velocity: components?.['engine.character_motor@1']?.desired_velocity ?? null,
      physical_key_events: window.__editToPlayKeys || [],
    };
  }, entityId);
}
async function writeSource(text) {
  assert.equal(
    await readFile(file, 'utf8'),
    expectedSource,
    'External source edit detected; refusing to overwrite it',
  );
  const temporary = file + `.edit-to-play-${runId}.tmp`;
  await writeFile(temporary, text, { mode: originalMode });
  await rename(temporary, file);
  expectedSource = text;
}
async function reservePort() {
  if (options.has('port')) return boundedInteger(options, 'port', 0, 1024, 65535);
  const server = createServer();
  await new Promise((done, fail) => {
    server.once('error', fail);
    server.listen(0, '127.0.0.1', done);
  });
  const port = server.address().port;
  await new Promise((done) => server.close(done));
  return port;
}
function completeSummary() {
  const completed = report.samples.filter((sample) => sample.ok);
  const names = [
    'published_build',
    'browser_reloaded',
    'first_submitted_frame',
    'keyboard_sent',
    'movement_observed',
    'subsequent_submitted_frame',
  ];
  return {
    requested: runs,
    attempted: report.samples.length,
    completed: completed.length,
    failed: report.samples.filter((sample) => !sample.ok).length,
    endpoint_ms: Object.fromEntries(
      names.map((name) => {
        const values = completed.map(
          (sample) => sample[name].elapsed_ms - sample.source_write_started.elapsed_ms,
        );
        const stats = distribution(values);
        return [name, { ...stats, p50: stats.median }];
      }),
    ),
  };
}
try {
  const initial = await command('build-status', '--project', project);
  const initialSimulationIdentity = initial.identities?.simulation ?? initial.source_hash;
  assert.equal(initial.status, 'ready', 'Supply an already-built, coherent disposable project');
  assert.equal(initial.profile, 'dev', 'Warm a dev build before measuring');
  assert.equal(initial.stale, false, 'Warm a matching source/SDK build before measuring');
  report.initial_build = initial;
  const port = await reservePort();
  const url = `http://127.0.0.1:${port}`;
  report.url = url;
  watcher = spawn(cli, ['dev', '--project', project, '--port', String(port)], {
    cwd: project,
    detached: process.platform !== 'win32',
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  watcher.stdout.pipe(log, { end: false });
  watcher.stderr.pipe(log, { end: false });
  watcher.on('error', (error) => {
    report.watcher_error = error.message;
  });
  const fetchStatus = async () => {
    const response = await fetch(url + '/api/reload', { signal: AbortSignal.timeout(10000) });
    const envelope = await response.json();
    assert(response.ok && envelope.ok, JSON.stringify(envelope));
    return envelope.result;
  };
  await poll(
    'service_ready',
    fetchStatus,
    (value) =>
      value.status === 'ready' && !value.stale && value.source_hash === initial.source_hash,
    report.startup,
  );
  browser = await launchBrowser({
    executable: options.get('executable'),
    software: options.has('software'),
    headed: options.has('headed'),
    // This script must finish source/build restoration before closing the
    // browser; Playwright's default signal handlers can exit the process early.
    handleSignals: false,
  });
  report.browser_version = browser.version();
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
  });
  page = await context.newPage();
  await page.addInitScript(() => {
    window.__editToPlayKeys = [];
    for (const type of ['keydown', 'keyup'])
      window.addEventListener(type, (event) => {
        window.__editToPlayKeys.push({
          type,
          code: event.code,
          key: event.key,
          trusted: event.isTrusted,
          at_ms: performance.now(),
        });
        window.__editToPlayKeys = window.__editToPlayKeys.slice(-16);
      });
  });
  page.on('pageerror', (error) =>
    report.browser_errors.push({
      sample: currentSample?.sample ?? null,
      ...observed(),
      message: error.message,
    }),
  );
  page.on('framenavigated', (frame) => {
    if (frame === page.mainFrame())
      report.navigations.push({
        sample: currentSample?.sample ?? null,
        ...observed(),
        url: frame.url(),
      });
  });
  await page.goto(`${url}/?backend=${backend}`, { waitUntil: 'domcontentloaded', timeout });
  await poll(
    'browser_ready',
    progress,
    (value) =>
      value?.ready &&
      value.application_identity === initialSimulationIdentity &&
      value.loaded_build_id === initial.build_id &&
      value.submitted_frames > 0,
    report.startup,
  );
  report.renderer = await page.evaluate(() => window.engineStudio.capabilities().renderer);
  if (backend === 'webgl') assert.equal(report.renderer.backend, 'Gl');
  if (backend === 'webgpu') assert.equal(report.renderer.backend, 'BrowserWebGpu');
  const session = await browser.newBrowserCDPSession();
  report.gpu = await session
    .send('SystemInfo.getInfo')
    .then((value) => value.gpu)
    .catch(() => null);
  let previousBuild = initial;
  for (let index = 0; index < runs; index++) {
    currentSample = {
      sample: index + 1,
      ok: false,
      source_diff: {
        file: sourceRelative,
        before: index % 2 === 0 ? before : after,
        after: index % 2 === 0 ? after : before,
        previous_unique_comment: index ? `// edit-to-play ${runId} sample ${index}` : null,
        unique_comment: `// edit-to-play ${runId} sample ${index + 1}`,
      },
    };
    report.samples.push(currentSample);
    try {
      await page.keyboard.up(key);
      await page.locator('#canvas').focus();
      const prior = await progress();
      currentSample.previous_build = {
        build_id: previousBuild.build_id,
        source_hash: previousBuild.source_hash,
        simulation_identity: previousBuild.identities?.simulation ?? previousBuild.source_hash,
        loaded_build_id: prior.loaded_build_id,
        browser_time_origin_ms: prior.browser_time_origin_ms,
      };
      const variant =
        (index % 2 === 0 ? original.replace(before, after) : original) +
        `\n${currentSample.source_diff.unique_comment}\n`;
      currentSample.source_sha256 = hash(variant);
      currentSample.source_write_started = observed();
      await writeSource(variant);
      currentSample.source_write_finished = observed();
      const published = await poll(
        'published_build',
        readStatus,
        (value) =>
          value.status === 'ready' &&
          value.profile === 'dev' &&
          value.source_hash !== previousBuild.source_hash &&
          value.build_id !== previousBuild.build_id,
        currentSample,
      );
      const nextBuild = published.value;
      const simulationIdentity = nextBuild.identities?.simulation ?? nextBuild.source_hash;
      await poll(
        'matching_service',
        fetchStatus,
        (value) =>
          value.status === 'ready' &&
          !value.stale &&
          value.source_hash === nextBuild.source_hash &&
          value.current_source_hash === nextBuild.source_hash,
        currentSample,
      );
      await poll(
        'browser_reloaded',
        progress,
        (value) =>
          value?.ready &&
          value.application_identity === simulationIdentity &&
          value.loaded_build_id === nextBuild.build_id &&
          value.browser_time_origin_ms !== prior.browser_time_origin_ms,
        currentSample,
      );
      await poll(
        'first_submitted_frame',
        progress,
        (value) =>
          value?.ready &&
          value.application_identity === simulationIdentity &&
          value.loaded_build_id === nextBuild.build_id &&
          value.submitted_frames > 0,
        currentSample,
      );
      assert.equal(
        new URL(page.url()).searchParams.get('build'),
        nextBuild.build_id,
        'Studio must reload itself to the newly published build',
      );
      await page.locator('#play-button').click();
      const baseline = (
        await poll(
          'playing',
          movement,
          (value) =>
            value?.progress.playing && value.progress.running && Array.isArray(value.position),
          currentSample,
        )
      ).value;
      await page.locator('#canvas').focus();
      await page.evaluate(() => {
        window.__editToPlayKeys = [];
      });
      currentSample.keyboard_started = observed();
      await page.keyboard.down(key);
      currentSample.keyboard_sent = { ...observed(), key, baseline };
      const moved = await poll(
        'movement_observed',
        movement,
        (value) =>
          value?.progress.application_identity === simulationIdentity &&
          value.progress.loaded_build_id === nextBuild.build_id &&
          value.tick > baseline.tick &&
          Array.isArray(value.position) &&
          (movementVector !== null || Array.isArray(value.desired_velocity)) &&
          value.physical_key_events.some(
            (event) => event.type === 'keydown' && event.code === key && event.trusted,
          ) &&
          value.position.reduce(
            (dot, coordinate, axis) =>
              dot +
              (coordinate - baseline.position[axis]) *
                (movementVector || [value.desired_velocity[0], 0, value.desired_velocity[1]])[axis],
            0,
          ) > 0 &&
          Math.hypot(
            value.position[0] - baseline.position[0],
            value.position[1] - baseline.position[1],
            value.position[2] - baseline.position[2],
          ) >= 0.025,
        currentSample,
      );
      await page.keyboard.up(key);
      await poll(
        'subsequent_submitted_frame',
        progress,
        (value) =>
          value?.application_identity === simulationIdentity &&
          value.loaded_build_id === nextBuild.build_id &&
          value.submitted_frames > moved.value.progress.submitted_frames &&
          value.last_submitted_at_ms > moved.value.progress.last_submitted_at_ms,
        currentSample,
      );
      // Verification is deliberately after the timed endpoint; it cannot inflate the reported input path.
      const { stdout } = await execute(
        nextBuild.native,
        ['inspect', join(project, moved.value.progress.scene_path)],
        {
          cwd: project,
          timeout: 30000,
          maxBuffer: 16 * 1024 * 1024,
        },
      );
      const native = JSON.parse(stdout);
      assert.equal(native.ok, true);
      assert.equal(native.result.runtime_catalog.application_identity, simulationIdentity);
      const browserCatalog = await page.evaluate(() => window.engineStudio.catalog());
      assert.deepEqual(
        browserCatalog,
        native.result.runtime_catalog,
        'Published native and browser runtime catalogs differ',
      );
      currentSample.native_wasm_identity_verified = {
        ...observed(),
        application_identity: simulationIdentity,
        loaded_build_id: moved.value.progress.loaded_build_id,
        catalog_sha256: hash(JSON.stringify(browserCatalog)),
      };
      assert.equal(
        report.browser_errors.filter((error) => error.sample === index + 1).length,
        0,
        'Browser exception during measured sample',
      );
      currentSample.ok = true;
      previousBuild = nextBuild;
      await page.evaluate(() => window.engineStudio.pause());
      console.error(
        `Edit-to-play ${index + 1}/${runs}: ${(currentSample.subsequent_submitted_frame.elapsed_ms - currentSample.source_write_started.elapsed_ms).toFixed(1)}ms, build ${nextBuild.build_id.slice(0, 12)}`,
      );
    } catch (error) {
      currentSample.error = { ...observed(), message: error.message, stack: error.stack };
      currentSample.last_build = await readStatus().catch(() => null);
      currentSample.last_browser = await progress().catch(() => null);
      currentSample.screenshot = output.replace(/\.json$/, '') + `-failure-${index + 1}.png`;
      await page?.screenshot({ path: currentSample.screenshot }).catch(() => {});
      await page?.keyboard.up(key).catch(() => {});
      throw error;
    } finally {
      report.summary = completeSummary();
      await saveReport();
    }
  }
} catch (error) {
  report.error = { ...observed(), message: error.message, stack: error.stack };
} finally {
  currentSample = null;
  try {
    if (expectedSource !== original) {
      report.restoration.started = observed();
      await writeSource(original);
      report.restoration.source_restored = { ...observed(), sha256: hash(await readFile(file)) };
      // The original source may reuse its immutable cached build; it must still be selected coherently.
      await poll(
        'matching_build',
        () => command('build-status', '--project', project),
        (value) =>
          value.status === 'ready' &&
          !value.stale &&
          value.source_hash === report.initial_build.source_hash,
        report.restoration,
        true,
      );
      report.restoration.coherent = true;
    } else {
      report.restoration = { source_unchanged: true, coherent: !report.error, ...observed() };
    }
  } catch (error) {
    report.restoration.coherent = false;
    report.restoration.error = error.message;
    report.restoration.last_build = await readStatus().catch(() => null);
  }
  await browser?.close().catch(() => {});
  if (watcher && watcher.exitCode === null && watcher.signalCode === null) {
    try {
      process.platform === 'win32'
        ? watcher.kill('SIGTERM')
        : process.kill(-watcher.pid, 'SIGTERM');
    } catch {}
    await Promise.race([new Promise((done) => watcher.once('exit', done)), sleep(3000)]);
    if (watcher.exitCode === null && watcher.signalCode === null) {
      try {
        process.platform === 'win32'
          ? watcher.kill('SIGKILL')
          : process.kill(-watcher.pid, 'SIGKILL');
      } catch {}
    }
  }
  log.end();
  report.finished_at = new Date().toISOString();
  report.summary = completeSummary();
  report.ok = report.summary.completed === runs && report.restoration.coherent;
  await saveReport();
}
console.log(
  JSON.stringify(
    { ok: report.ok, output, summary: report.summary, restoration: report.restoration },
    null,
    2,
  ),
);
if (!report.ok) process.exitCode = 1;
