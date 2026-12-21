// Device ownership and cancellation faults; real backends use the preload proof.
import assert from 'node:assert/strict';
import { WorldRenderStager, retainRenderAssets } from '../../web/player-runtime.js';
const id = (n) => n.toString(16).padStart(64, '0');
const active = id(1);
function fixture() {
  const cache = new Set([active]);
  const imports = [];
  const renderer = {
    has_render_asset: (_, id) => cache.has(id),
    render_asset_ids: () => JSON.stringify({ meshes: [], textures: [active], programs: [] }),
    retain_render_assets(json) {
      const references = Object.values(JSON.parse(json)).flat();
      for (const id of cache) if (!references.includes(id)) cache.delete(id);
    },
    import_texture(id) {
      imports.push(id);
      cache.add(id);
    },
    prepare_render_pipeline_hint() {
      renderer.pipeline = 'ready';
    },
    render_pipeline_hint_ready() {
      return renderer.pipeline === 'ready';
    },
    discard_render_pipeline_hints() {
      renderer.pipeline = null;
    },
  };
  const assets = [2, 3, 4].map((n) => ({ kind: 'texture', id: id(n) }));
  const preloader = {
    readyAssets: new Map(assets.map((asset) => [asset.id, asset])),
    cache: new Map(assets.map((asset) => [asset.id, new Uint8Array(8).buffer])),
    report: { deferred: 0 },
  };
  return { renderer, preloader, cache, imports };
}
const checks = [];
{
  const f = fixture();
  let yields = 0;
  const stager = new WorldRenderStager({
    yieldWork: async () => {
      yields++;
      assert(f.cache.has(active));
    },
    maxAssets: 2,
    maxSourceBytes: 16,
  });
  await stager.start({ render_pipelines: [{}] }, Promise.resolve(), f.preloader, f.renderer, [{}]);
  assert.equal(stager.status().phase, 'partial');
  assert.equal(stager.status().ready, 2);
  assert.equal(stager.status().source_bytes, 16);
  assert.equal(stager.status().pipelines_ready, 1);
  assert.equal(yields, 4);
  retainRenderAssets(f.renderer, [{}]);
  assert.deepEqual([...f.cache], [active, id(2), id(3)]);
  stager.cancel({ clear: true });
  assert.deepEqual([...f.cache], [active]);
  assert.equal(f.renderer.pipeline, null);
  checks.push(
    'Bounded source bytes and asset count, yielded operations, active + warm retention and explicit release',
  );
}
{
  const f = fixture();
  let release;
  const loading = new Promise((resolve) => {
    release = resolve;
  });
  const stager = new WorldRenderStager({ yieldWork: async () => {} });
  const task = stager.start({}, loading, f.preloader, f.renderer, [{}]);
  await stager.suspend();
  assert.equal(stager.status().phase, 'cancelled');
  release();
  await task;
  assert.deepEqual(f.imports, []);
  checks.push(
    'Foreground handoff does not wait for speculative network; late bytes cannot restart cancelled decoding',
  );
}
{
  const f = fixture();
  let release;
  f.renderer.import_texture = async (id) => {
    await new Promise((resolve) => {
      release = resolve;
    });
    f.cache.add(id);
  };
  const stager = new WorldRenderStager({ yieldWork: async () => {} });
  const task = stager.start({}, Promise.resolve(), f.preloader, f.renderer, [{}]);
  while (!release) await new Promise((resolve) => setTimeout(resolve, 0));
  let suspended = false;
  const pause = stager.suspend().then(() => {
    suspended = true;
  });
  await Promise.resolve();
  assert.equal(suspended, false);
  release();
  await Promise.all([pause, task]);
  retainRenderAssets(f.renderer, [{}]);
  assert.deepEqual([...f.cache], [active]);
  checks.push(
    'Handoff waits for the one active device operation; unclaimed late imports are pruned',
  );
}
{
  const f = fixture();
  f.renderer.import_texture = () => {
    throw new Error('Decoded budget exceeded');
  };
  const stager = new WorldRenderStager({ yieldWork: async () => {} });
  await stager.start({}, Promise.resolve(), f.preloader, f.renderer, [{}]);
  assert.equal(stager.status().phase, 'partial');
  assert.equal(stager.status().errors.length, 3);
  assert.deepEqual([...f.cache], [active]);
  checks.push('Speculative device failures are bounded diagnostics and retain the active world');
}

{
  const f = fixture();
  const stager = new WorldRenderStager({ yieldWork: async () => {} });
  await stager.start({ render_pipelines: [{}] }, Promise.resolve(), f.preloader, f.renderer, [{}]);
  assert.equal(stager.status().device_ready, true);
  f.renderer.pipeline = null;
  assert.equal(stager.status().device_ready, false, 'Resized/evicted pipeline advertised as ready');
  checks.push('Readiness queries current device residency rather than only a completed task');
}
{
  const f = fixture();
  const stager = new WorldRenderStager({ yieldWork: async () => {} });
  await stager.start({ render_pipelines: [{}] }, Promise.resolve(), f.preloader, f.renderer, [{}]);
  await stager.detach(f.renderer);
  for (const method of [
    'retain_render_assets',
    'has_render_asset',
    'discard_render_pipeline_hints',
    'render_pipeline_hint_ready',
  ]) {
    f.renderer[method] = () => assert.fail('freed renderer was accessed');
  }
  assert.equal(stager.status().device_ready, false);
  stager.cancel({ clear: true });
  const next = fixture();
  await stager.start({ render_pipelines: [{}] }, Promise.resolve(), next.preloader, next.renderer, [
    {},
  ]);
  assert.equal(stager.status().device_ready, true);
  checks.push(
    'Device replacement detaches the old renderer before later warm refresh, cancellation and status queries',
  );
}
console.log(JSON.stringify({ passed: true, checks }, null, 2));
