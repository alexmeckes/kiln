// Test the shipped player functions, including recovery after a runtime fault.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import { readBounded, loadRenderAssets } from '../web/player-runtime.js';

const elements = new Map();
function element(id) {
  if (!elements.has(id))
    elements.set(id, {
      id,
      hidden: true,
      disabled: false,
      textContent: '',
      listeners: new Map(),
      addEventListener(type, callback) {
        this.listeners.set(type, callback);
      },
      setAttribute() {},
      focus() {},
    });
  return elements.get(id);
}
const callbacks = [];
const counts = { draws: 0, camera: 0, updates: 0, steps: 0, freed: 0 };
let hostOptions;
class FakeHost {
  constructor(_canvas, _layer, options) {
    hostOptions = options;
  }
  stopVoices() {}
  clearInput() {}
  configure() {}
  update() {
    counts.updates++;
  }
  input() {
    return { actions: {} };
  }
}
class FakeSimulation {
  action_step() {
    counts.steps++;
  }
  host_state_json() {
    return '{"tick":1}';
  }
  state_json() {
    return '{"tick":1,"state_hash":"proof"}';
  }
  free() {
    counts.freed++;
  }
}
let throwDraw = false;
const renderer = {
  camera_json: () => '{"projection":"2d"}',
  screen_to_world_2d: (x, y) => JSON.stringify([x * 10, y * 10, 0]),
  set_scene_camera: () => {
    counts.camera++;
  },
  missing_assets: () => '[]',
  missing_textures: () => '[]',
  draw: () => {
    if (throwDraw) throw Error('game fault');
    counts.draws++;
  },
  capabilities_json: () => '{"backend":"WebGl"}',
};
const context = vm.createContext({
  GameHost: FakeHost,
  URLSearchParams,
  location: { search: '?measure=1' },
  document: { getElementById: element, addEventListener() {}, hidden: false },
  performance: { now: () => 100, getEntriesByType: () => [] },
  window: {},
  requestAnimationFrame: (callback) => callbacks.push(callback),
  ResizeObserver: class {
    observe() {}
  },
  configureGameCamera() {},
  resizeRenderer() {},
  loadRenderAssets: async () => {},
  rendererFixture: renderer,
  SimulationFixture: FakeSimulation,
});
let source = await readFile(new URL('../web/player.js', import.meta.url), 'utf8');
source = source.replace(/^import[\s\S]*?from '[^']+';\s*/gm, '').replace('boot().catch(fail);', '');
vm.runInContext(source, context, { filename: 'web/player.js' });
vm.runInContext(
  "renderer=rendererFixture; WasmSimulation=SimulationFixture; scene={id:'test'}; manifest={};",
  context,
);
await vm.runInContext('restart()', context);
assert.deepEqual(JSON.parse(JSON.stringify(hostOptions.pointerWorld(0.2, 0.4))), [2, 4, 0]);
vm.runInContext('draw(120)', context);
assert.equal(counts.draws, 1);
assert.equal(counts.camera, 1, 'Authored camera should follow every presented frame');
throwDraw = true;
callbacks.shift()(140);
assert.equal(element('error').hidden, false);
assert.equal(callbacks.length, 1, 'Fault must leave exactly one scheduled recovery loop');
const updatesAtFault = counts.updates;
callbacks.shift()(160);
assert.equal(counts.updates, updatesAtFault, 'Faulted simulation must not be queried repeatedly');
assert.equal(callbacks.length, 1);
throwDraw = false;
await vm.runInContext('restart()', context);
callbacks.shift()(180);
assert.equal(element('error').hidden, true);
assert.equal(element('pause').disabled, false);
assert.equal(counts.draws, 2, 'Restart must resume presentation without a second RAF loop');
assert.equal(callbacks.length, 1);
assert.deepEqual(Object.keys(context.window.enginePlayer).sort(), [
  'progress',
  'ready',
  'report',
  'snapshot',
]);

const cancelled = [];
await assert.rejects(
  readBounded(
    new Response(
      new ReadableStream({
        start(controller) {
          controller.enqueue(new Uint8Array(5));
        },
        cancel() {
          cancelled.push(true);
        },
      }),
    ),
    4,
  ),
  /byte limit/,
);
assert.equal(cancelled.length, 1, 'Over-limit downloads must cancel the stream');
await assert.rejects(
  readBounded(new Response('abc', { headers: { 'content-length': '5' } }), 4),
  /byte limit/,
);
await assert.rejects(
  loadRenderAssets({ missing_assets: () => '["../../secret"]', missing_textures: () => '[]' }, {}),
  /content-addressed/,
);
const oldFetch = globalThis.fetch;
let imported = false;
try {
  globalThis.fetch = async () => new Response(new Uint8Array([1, 2, 3]));
  await assert.rejects(
    loadRenderAssets(
      {
        missing_assets: () => JSON.stringify(['0'.repeat(64)]),
        missing_textures: () => '[]',
        import_glb: () => {
          imported = true;
        },
      },
      {},
    ),
    /SHA256 integrity/,
  );
  assert.equal(imported, false, 'Mismatched content bytes must never reach the renderer');
} finally {
  globalThis.fetch = oldFetch;
}
console.log(
  JSON.stringify(
    {
      ok: true,
      checks: [
        '2D pointer projection and authored camera updates',
        'fault suspends state queries while preserving one RAF loop',
        'restart recovers a faulted runtime and re-enables play controls',
        'measurement API is read-only',
        'asset stream limits cancel downloads and reject malformed IDs',
        'SHA256 asset verification rejects changed bytes before GPU import',
      ],
    },
    null,
    2,
  ),
);
