// Exercise the shipped asynchronous admission helper. These are host-boundary
// tests; actual GPU completion and campaign gameplay require browser acceptance.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import {
  RuntimeGeneration,
  admitPreparedScene,
  recoverableTransition,
  sessionStatus,
  verifyWorldPayload,
  verifyWorldIdentity,
} from '../web/player-runtime.js';
import { SaveSlots } from '../web/game-host.js';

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
