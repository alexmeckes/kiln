// Exercise the shipped asynchronous admission helper. These are host-boundary
// tests; actual GPU completion and campaign gameplay require browser acceptance.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import {
  assessStreamFailures,
  markInjectedConsoleErrors,
} from '../browser/browser-stream-evidence.mjs';
import {
  RuntimeGeneration,
  admitPreparedScene,
  hydrateRigClips,
  recoverableTransition,
  sessionStatus,
  verifyWorldPayload,
  verifyWorldIdentity,
} from '../../web/player-runtime.js';
import { SaveSlots } from '../../web/game-host.js';

const bytes = new TextEncoder().encode('bounded candidate content');
const asset = createHash('sha256').update(bytes).digest('hex');
const previousFetch = globalThis.fetch;
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
function fixture() {
  const events = [];
  const candidate = {
    name: 'candidate',
    frees: 0,
    free() {
      this.frees++;
    },
  };
  const owner = {
    name: 'active',
    phase: 'prepared',
    epoch: 5,
    active: 'old',
    cancels: 0,
    session_status_json() {
      return JSON.stringify({ phase: this.phase, epoch: this.epoch });
    },
    take_prepared(epoch) {
      assert.equal(epoch, this.epoch);
      events.push('take');
      return candidate;
    },
    activate_prepared(value) {
      assert.equal(value, candidate);
      events.push('activate');
      this.active = 'new';
      this.phase = 'active';
      this.epoch++;
    },
    cancel_transition(epoch) {
      assert.equal(epoch, this.epoch, 'Cancellation must use the uncommitted ticket');
      events.push('cancel');
      this.cancels++;
      this.phase = 'active';
      this.epoch++;
    },
  };
  const renderer = {
    failDraw: false,
    failCleanup: false,
    imports: 0,
    retained: [],
    missing_assets: () => JSON.stringify([asset]),
    missing_textures: () => '[]',
    import_glb(id, actual) {
      assert.equal(id, asset);
      assert.deepEqual(actual, bytes);
      events.push('import');
      this.imports++;
      return '{}';
    },
    render_asset_ids(sim) {
      return JSON.stringify({
        meshes: [sim === candidate || owner.active === 'new' ? asset : '1'.repeat(64)],
        textures: [],
      });
    },
    retain_render_assets(json) {
      if (this.failCleanup && owner.active === 'new') throw new Error('cleanup failed');
      this.retained.push(JSON.parse(json));
    },
    set_grid() {},
    set_gizmos() {},
    select() {},
    frame_scene() {},
    draw(sim) {
      assert.equal(sim, candidate);
      events.push('draw');
      if (this.failDraw) throw new Error('draw rejected');
    },
  };
  const generation = new RuntimeGeneration();
  const token = generation.begin(owner);
  return { candidate, owner, renderer, generation, token, events };
}
const manifest = {
  entry_kind: 'world',
  entry_world: 'world.json',
  world_id: 'hub',
  world_revision: '3'.repeat(64),
  payloads: [{ path: 'world.json', sha256: asset, bytes: bytes.byteLength }],
};
await verifyWorldPayload(bytes, manifest);
await assert.rejects(verifyWorldPayload(new Uint8Array(bytes.byteLength), manifest), /SHA256/);
await assert.rejects(verifyWorldPayload(bytes, { ...manifest, payloads: [] }), /identity/);
const observed = {
  is_world: () => true,
  session_status_json: () => JSON.stringify({ world_id: 'hub', world_revision: '3'.repeat(64) }),
};
verifyWorldIdentity(observed, manifest);
assert.throws(
  () => verifyWorldIdentity(observed, { ...manifest, world_revision: '4'.repeat(64) }),
  /identity/,
);
const checks = [
  'World export verifies exact bytes and semantic runtime revision before asset admission',
];
try {
  globalThis.fetch = async () => new Response(bytes);
  {
    const f = fixture();
    const accepted = await admitPreparedScene({
      ...f,
      onActivated: () => f.events.push('host-reset'),
    });
    assert.equal(accepted, true);
    assert.deepEqual(f.events, ['take', 'import', 'draw', 'activate', 'host-reset']);
    assert.equal(f.owner.active, 'new');
    assert.equal(f.owner.cancels, 0);
    assert.equal(f.candidate.frees, 0, 'Wasm consumes the admitted candidate');
    assert.deepEqual(f.renderer.retained[0].meshes.sort(), ['1'.repeat(64), asset].sort());
    assert.deepEqual(f.renderer.retained.at(-1).meshes, [asset]);
    checks.push(
      'Verified assets and submitted draw precede activation; host reset precedes old cache release',
    );
  }
  {
    const f = fixture();
    f.renderer.failDraw = true;
    let recoveries = 0;
    const replacement = { ...f.renderer, failDraw: false };
    const accepted = await admitPreparedScene({
      ...f,
      recoverRenderer: async (failure, retained, token) => {
        assert.match(failure.message, /draw rejected/);
        assert.ok(retained.includes(f.owner) && retained.includes(f.candidate));
        assert.equal(token, f.token);
        assert.equal(f.candidate.frees, 0, 'prepared candidate retained during reconstruction');
        recoveries++;
        return replacement;
      },
    });
    assert.equal(accepted, true);
    assert.equal(recoveries, 1);
    assert.equal(f.events.filter((event) => event === 'take').length, 1);
    assert.equal(f.events.filter((event) => event === 'activate').length, 1);
    assert.equal(f.owner.cancels, 0);
    assert.equal(f.candidate.frees, 0);
    checks.push(
      'Loss during admission readmits the same prepared candidate once without rerunning startup',
    );
  }
  {
    const f = fixture();
    f.renderer.failDraw = true;
    const entered = deferred(),
      resumed = deferred();
    const admission = admitPreparedScene({
      ...f,
      recoverRenderer: async () => {
        entered.resolve();
        await resumed.promise;
        return { ...f.renderer, failDraw: false };
      },
    });
    await entered.promise;
    f.generation.invalidate();
    resumed.resolve();
    await assert.rejects(admission, /Superseded transition/);
    assert.equal(f.owner.active, 'old');
    assert.equal(f.events.filter((event) => event === 'take').length, 1);
    assert.equal(f.events.filter((event) => event === 'activate').length, 0);
    assert.equal(f.candidate.frees, 1);
    checks.push('A superseded generation cannot publish a recovered prepared candidate');
  }

  {
    const f = fixture();
    f.renderer.failDraw = true;
    await assert.rejects(admitPreparedScene(f), /draw rejected/);
    assert.equal(f.owner.active, 'old');
    assert.equal(f.owner.cancels, 1);
    assert.equal(f.candidate.frees, 1);
    assert.deepEqual(f.renderer.retained.at(-1).meshes, ['1'.repeat(64)]);
    checks.push('Rejected candidate draw retains the old world and frees candidate-only resources');
  }
  {
    const f = fixture();
    globalThis.fetch = async () => new Response(new Uint8Array([9]));
    await assert.rejects(admitPreparedScene(f), /SHA256/);
    assert.equal(f.renderer.imports, 0);
    assert.equal(f.owner.active, 'old');
    assert.equal(f.candidate.frees, 1);
    assert.equal(f.owner.cancels, 1);
    checks.push('Changed asset bytes are rejected before import or scene activation');
  }
  {
    const f = fixture(),
      pending = deferred();
    globalThis.fetch = () => pending.promise;
    const loading = admitPreparedScene(f);
    // A replacement/cancel invalidates both the browser token and Rust ticket.
    f.generation.invalidate();
    f.owner.cancel_transition(f.owner.epoch);
    pending.resolve(new Response(bytes));
    await assert.rejects(loading, { name: 'AbortError' });
    assert.equal(f.renderer.imports, 0);
    assert.equal(f.owner.cancels, 1);
    assert.equal(f.candidate.frees, 1);
    assert.equal(f.owner.active, 'old');
    checks.push(
      'Late completion after cancellation cannot import, activate or cancel the newer ticket',
    );
  }
  globalThis.fetch = async () => new Response(bytes);
  for (const stage of ['host', 'cleanup']) {
    const f = fixture();
    f.renderer.failCleanup = stage === 'cleanup';
    await assert.rejects(
      admitPreparedScene({
        ...f,
        onActivated: () => {
          if (stage === 'host') throw new Error('host failed');
        },
      }),
      (error) => error.transitionCommitted === true,
    );
    assert.equal(f.owner.active, 'new');
    assert.equal(f.owner.cancels, 0);
    assert.equal(f.candidate.frees, 0);
  }
  checks.push(
    'Post-activation device/cleanup failures are marked committed and never cancel the old ticket',
  );
  for (const code of ['session_step', 'session_context', 'world_mutated'])
    assert.equal(recoverableTransition({ phase: 'failed', failure: { code } }), false);
  assert.equal(
    recoverableTransition({ phase: 'failed', failure: { code: 'scene_startup' } }),
    true,
  );
  assert.equal(sessionStatus(null).phase, 'active');
  checks.push(
    'Runtime faults and immutable context violations cannot be disguised as recoverable transitions',
  );

  const storage = new Map();
  class Slots extends SaveSlots {
    async operation(_mode, operation) {
      return operation({ put: (item) => storage.set(item.id, item), get: (id) => storage.get(id) });
    }
  }
  const save = {
    format: 'engine-session-save',
    version: 1,
    world_id: 'hub',
    active_scene: 'mission-two',
    session_tick: 120,
    label: 'campaign',
    checkpoint: { tick: 14, catalog_hash: 'compiled-app' },
  };
  const a = new Slots('project', 'world:hub');
  const metadata = await a.write('quick', JSON.stringify(save));
  const b = new Slots('project', 'world:hub');
  assert.deepEqual(JSON.parse(await b.read('quick')), save);
  assert.equal(metadata.session_tick, 120);
  assert.equal(metadata.active_scene, 'mission-two');
  await assert.rejects(new Slots('project', 'other-scene').read('quick'), /No save/);
  checks.push(
    'Campaign slots retain world/active-scene/session-tick metadata under a stable world namespace',
  );
} finally {
  globalThis.fetch = previousFetch;
}

// Run the actual Studio scenario control with a world that requests a
// transition on its first tick. A single-scene projection or batched steps
// across a prepared candidate would fail these contracts.
const studioSaves = await readFile(
  new URL('../../web/app/export-and-saves.js', import.meta.url),
  'utf8',
);
const studioLoop = await readFile(new URL('../../web/app/loop.js', import.meta.url), 'utf8');
const scenarioStart = studioSaves.indexOf('async function runScenario(');
const scenarioEnd = studioSaves.indexOf("$('test-button').addEventListener", scenarioStart);
assert(scenarioStart >= 0 && scenarioEnd > scenarioStart);
function scenarioFixture({ world = true, revisionConflict = false } = {}) {
  const elements = new Map(),
    requests = [],
    runs = [];
  const element = (id) => {
    if (!elements.has(id)) elements.set(id, { value: id === 'test-ticks' ? '3' : '17' });
    return elements.get(id);
  };
  const scene = {
    id: 'hub',
    entities: world ? { graph: { components: { 'engine.world@1': {} } } } : {},
  };
  const bundle = { format: 'engine-world', root_scene: 'hub', scenes: { hub: scene } };
  class Simulation {
    constructor(json) {
      this.source = JSON.parse(json);
      this.ticks = 0;
      this.activations = 0;
      this.phase = 'active';
      this.freed = false;
      runs.push(this);
    }
    action_step(count) {
      assert.equal(
        this.phase,
        'active',
        'Prepared candidates must be admitted before the next tick',
      );
      if (world) assert.equal(count, 1);
      this.ticks += count;
      if (world && this.ticks === 1) this.phase = 'prepared';
    }
    session_status_json() {
      return JSON.stringify({
        phase: this.phase,
        epoch: 1,
        world_id: 'hub',
        world_revision: 'world-a',
      });
    }
    take_prepared(epoch) {
      assert.equal(epoch, 1);
      return { owner: this };
    }
    activate_prepared(candidate) {
      assert.equal(candidate.owner, this);
      this.activations++;
      this.phase = 'active';
    }
    state_json() {
      return JSON.stringify({ state_hash: this.ticks === 3 ? 'matching-hash' : 'wrong-ticks' });
    }
    free() {
      this.freed = true;
    }
  }
  const context = vm.createContext({
    $,
    structuredClone,
    WasmSimulation: Simulation,
    hydrateRigClips,
    runtimeAssetUrl: (id) => `/assets/${id}`,
    sessionStatus,
    state: { connected: true, path: 'scenes/hub.scene.json', revision: 'document-a', scene },
    pretty: JSON.stringify,
    record() {},
    async api(path, body) {
      requests.push({ path, body });
      if (path === '/api/world')
        return {
          bundle,
          world_id: 'hub',
          world_revision: 'world-a',
          document_revision: 'document-a',
        };
      return {
        passed: true,
        document_revision: 'document-a',
        world_id: 'hub',
        world_revision: revisionConflict ? 'world-b' : 'world-a',
        state_hash: 'matching-hash',
      };
    },
  });
  function $(id) {
    return element(id);
  }
  vm.runInContext(studioSaves.slice(scenarioStart, scenarioEnd), context);
  return {
    call: () => vm.runInContext('runScenario(true)', context),
    requests,
    runs,
    bundle,
    elements,
  };
}
{
  const f = scenarioFixture();
  await f.call();
  assert.equal(f.requests[1].body.mode, 'session');
  assert.deepEqual(
    Array.from(f.requests[1].body.assertions, (entry) => entry.path),
    ['/session_tick', '/active/fault'],
  );
  assert.deepEqual(f.runs[0].source, f.bundle);
  assert.equal(f.runs[0].activations, 1);
  assert.equal(f.runs[0].freed, true);
  assert.match(f.elements.get('test-summary').textContent, /PASSED/);
  checks.push(
    'Studio native/Wasm world comparison pins the whole bundle and admits transitions between ticks',
  );
}
{
  const f = scenarioFixture({ revisionConflict: true });
  await assert.rejects(f.call(), /world changed/);
  assert.equal(f.runs.length, 0);
  checks.push('A destination revision change prevents a misleading native/Wasm world comparison');
}
{
  const f = scenarioFixture({ world: false });
  await f.call();
  assert.equal(f.requests.length, 1);
  assert.equal(f.requests[0].body.mode, undefined);
  assert.deepEqual(
    Array.from(f.requests[0].body.assertions, (entry) => entry.path),
    ['/tick', '/fault'],
  );
  assert.equal(f.runs[0].activations, 0);
  assert.equal(f.runs[0].freed, true);
  checks.push(
    'Legacy single-scene scenario comparison retains its original assertions and stepping',
  );
}
for (const page of ['index.html', 'player.html']) {
  const html = await readFile(new URL(`../../web/${page}`, import.meta.url), 'utf8');
  const pattern = html.match(/pattern="([^"]+)"/)[1];
  const validation = new RegExp(`^(?:${pattern})$`, 'v');
  assert(validation.test('campaign-slot_1'));
  assert(!validation.test('../invalid'));
  assert.match(html, /rel="icon" href="data:,"/);
}
checks.push(
  'Both HTML save-slot patterns compile under the browser Unicode-sets flag and declare a favicon',
);
{
  const start = studioLoop.indexOf('    transition: async (edge, epoch) => {');
  const end = studioLoop.indexOf('    actionTape:', start);
  assert(start >= 0 && end > start);
  const generation = new RuntimeGeneration(),
    owner = {};
  const token = generation.begin(owner);
  const state = { playing: true, running: false, runtimeLoading: true, game: owner };
  const context = vm.createContext({ state, runtimeGeneration: generation, sessionStatus });
  vm.runInContext(`const controls = {${studioLoop.slice(start, end)}}`, context);
  await assert.rejects(
    vm.runInContext('controls.transition("edge", 1)', context),
    /control operation/,
  );
  assert.throws(() => vm.runInContext('controls.cancelTransition()', context), /control operation/);
  assert.equal(
    token.isCurrent(),
    true,
    'Rejected controls must not invalidate the in-flight start',
  );
  // This is the ownership condition used by startGame.finally to release its lock.
  if (token.isCurrent()) state.runtimeLoading = false;
  assert.equal(state.runtimeLoading, false);
  checks.push(
    'Bridge transition/cancel reject a pending runtime replacement without stranding its generation lock',
  );
}
{
  const origin = 'http://127.0.0.1:4000',
    url = `${origin}/assets/asset`;
  const evidence = {
    origin,
    expectedPaths: { '/assets/asset': { bytes: 12, sha256: 'pinned-hash' } },
    failures: [{ url, failure: { errorText: 'net::ERR_ABORTED' } }],
    events: [
      {
        event: 'request',
        id: 'document',
        loader: 'loader',
        type: 'Document',
        url: origin + '/',
        wall: 1,
      },
      {
        event: 'request',
        id: 'asset',
        loader: 'loader',
        type: 'Fetch',
        method: 'GET',
        url,
        wall: 1.1,
      },
      { event: 'response', id: 'asset', status: 200 },
      { event: 'failed', id: 'asset', error: 'net::ERR_ABORTED', cancelled: true },
    ],
    records: [
      {
        document_time_origin: 1000,
        document_url: origin + '/',
        url,
        started_ms: 1100,
        method: 'GET',
        status: 200,
        readers: 1,
        done: true,
        cancelled: false,
        overflow: false,
        bytes: 12,
        sha256: 'pinned-hash',
      },
    ],
  };
  const valid = assessStreamFailures(evidence);
  assert.equal(
    valid.transport_clean,
    false,
    'Verified delivery must never relabel the raw transport clean',
  );
  assert.equal(valid.explained.length, 1);
  assert.equal(valid.unexplained.length, 0);
  const mutations = [
    (value) => {
      value.records[0].done = false;
    },
    (value) => {
      value.records[0].bytes = 11;
    },
    (value) => {
      value.records[0].sha256 = 'changed';
    },
    (value) => {
      value.records[0].cancelled = true;
    },
    (value) => {
      value.records[0].error = 'reader failed';
    },
    (value) => {
      value.records[0].readers = 2;
    },
    (value) => {
      value.records[0].started_ms = 2000;
    },
    (value) => {
      value.records[0].document_time_origin = 5000;
    },
    (value) => {
      value.records.push({ ...value.records[0] });
    },
    (value) => {
      value.events[2].status = 503;
    },
    (value) => {
      value.events[3].cancelled = false;
    },
    (value) => {
      value.expectedPaths = {};
    },
    (value) => {
      value.events = value.events.filter((event) => event.event !== 'failed');
    },
    (value) => {
      value.failures = [];
    },
  ];
  for (const mutate of mutations) {
    const invalid = structuredClone(evidence);
    mutate(invalid);
    const result = assessStreamFailures(invalid);
    assert.equal(result.explained.length, 0);
    assert.equal(result.unexplained.length, 1);
  }
  // Identical fetches that start together are explained only when every one was delivered intact
  // or aborted by the page.
  const overlapping = structuredClone(evidence);
  const request = overlapping.events.find(
    (entry) => entry.event === 'request' && entry.type === 'Fetch',
  );
  overlapping.events.push({ ...request, id: 'overlapping' });
  overlapping.records.push({ ...overlapping.records[0], sequence: 99 });
  const together = assessStreamFailures(overlapping);
  assert.equal(together.explained.length, 1);
  assert.equal(together.explained[0].overlapping_fetches, 2);
  assert.equal(together.unexplained.length, 0);
  const abort = {
    done: false,
    status: undefined,
    readers: 0,
    bytes: 0,
    sha256: undefined,
    error: 'AbortError: signal is aborted without reason',
    app_aborted_ms: overlapping.records[1].started_ms + 2,
  };
  const replaced = structuredClone(overlapping);
  Object.assign(replaced.records[1], abort);
  assert.equal(assessStreamFailures(replaced).explained.length, 1);
  for (const change of [
    { done: false },
    { sha256: 'changed' },
    { error: 'reader failed' },
    // Failed without the page's own signal, or for another reason.
    { ...abort, app_aborted_ms: undefined },
    { ...abort, error: 'TypeError: network error' },
  ]) {
    const invalid = structuredClone(overlapping);
    Object.assign(invalid.records[1], change);
    const result = assessStreamFailures(invalid);
    assert.equal(result.explained.length, 0);
    assert.equal(result.unexplained.length, 1);
  }
  const aborted = structuredClone(evidence);
  Object.assign(aborted.records[0], {
    done: false,
    error: 'AbortError: signal is aborted without reason',
    app_aborted_ms: aborted.records[0].started_ms + 5,
  });
  const cancelled = assessStreamFailures(aborted);
  assert.equal(cancelled.cancelled.length, 1);
  assert.equal(cancelled.unexplained.length, 0);
  assert.equal(cancelled.transport_clean, false);
  for (const mutate of [
    // Aborted, but not by the page's own signal.
    (record) => delete record.app_aborted_ms,
    // The fetch had already failed for another reason.
    (record) => (record.error = 'TypeError: network error'),
    (record) => (record.started_ms = 2000),
  ]) {
    const invalid = structuredClone(aborted);
    mutate(invalid.records[0]);
    const result = assessStreamFailures(invalid);
    assert.equal(result.cancelled.length, 0);
    assert.equal(result.unexplained.length, 1);
  }
  checks.push(
    'Browser delivery evidence retains dirty transport and rejects 14 partial or mismatched observations and any unverified overlapping fetch',
  );
}
{
  const text = 'Failed to load resource: the server responded with a status of 503 ()';
  const excused = ({ errors, responses, injected }) => {
    const run = {
      console_errors: errors.map((at_ms) => ({ text, location: { url: '/a' }, at_ms })),
      responses: responses.map(([request_id, at_ms]) => ({
        request_id,
        url: '/a',
        status: 503,
        at_ms,
      })),
      controlled_requests: injected.map((request_id) => ({
        injection_id: `unavailable-${request_id}`,
        request_id,
        kind: 'unavailable',
      })),
    };
    markInjectedConsoleErrors(run);
    return run.console_errors.map((entry) => entry.injection_id);
  };
  const both = [
    [140, 9552],
    [142, 9996],
  ];
  // Times from a hosted run that failed: two injected 503s 444 ms apart.
  assert.deepEqual(excused({ errors: [9552, 9996], responses: both, injected: [140, 142] }), [
    'unavailable-140',
    'unavailable-142',
  ]);
  // A 503 the test did not inject could be the one reported.
  assert.deepEqual(excused({ errors: [9552, 9996], responses: both, injected: [140] }), [
    undefined,
    undefined,
  ]);
  // One injected response cannot excuse two errors, or a distant one.
  assert.deepEqual(excused({ errors: [9552, 9560], responses: [both[0]], injected: [140] }), [
    'unavailable-140',
    undefined,
  ]);
  assert.deepEqual(excused({ errors: [12000], responses: [both[0]], injected: [140] }), [
    undefined,
  ]);
}

console.log(
  JSON.stringify(
    {
      ok: true,
      checks,
      scope: 'Host lifecycle only; no GPU/browser or native/Wasm simulation claim',
    },
    null,
    2,
  ),
);
