import assert from 'node:assert/strict';
import { loadRenderAssets } from '../../web/player-runtime.js';
const id = 'a'.repeat(64);
function fixture() {
  const events = [];
  const simulation = {
    needs_chunk_pages: () => !simulation.loaded,
    chunk_page_plan_json: () => JSON.stringify({ owners: [{ assets: [id] }] }),
    chunk_pages_candidate() {
      events.push('prepare');
      return { needs_chunk_pages: () => false, free: () => events.push('free') };
    },
    activate_chunk_pages() {
      events.push('activate');
      simulation.loaded = true;
    },
  };
  const renderer = {
    draw: () => events.push('draw'),
    prepare_scene_render_pipeline: async () => events.push('gpu'),
  };
  return { events, simulation, renderer };
}
const oldFetch = globalThis.fetch;
try {
  globalThis.fetch = async () => new Response('{}');
  let f = fixture();
  await loadRenderAssets(f.renderer, f.simulation);
  assert.deepEqual(f.events.slice(0, 4), ['prepare', 'gpu', 'draw', 'activate']);
  f = fixture();
  f.renderer.draw = () => {
    throw new Error('device rejection');
  };
  await assert.rejects(loadRenderAssets(f.renderer, f.simulation), /device rejection/);
  assert(!f.simulation.loaded);
  assert(f.events.includes('free'));
  f = fixture();
  let current = true;
  globalThis.fetch = async () => {
    current = false;
    return new Response('{}');
  };
  await assert.rejects(
    loadRenderAssets(f.renderer, f.simulation, undefined, { isCurrent: () => current }),
    /superseded/i,
  );
  assert.deepEqual(f.events, []);
  f = fixture();
  globalThis.fetch = async () => new Response('x'.repeat(65537));
  await assert.rejects(loadRenderAssets(f.renderer, f.simulation), /byte limit/);
  assert.deepEqual(f.events, []);
  console.log(
    'Chunk page host: bounded fetching, stale cancellation, GPU-before-publication and failed-candidate cleanup passed.',
  );
} finally {
  globalThis.fetch = oldFetch;
}
// Terrain pages use the same admission barrier with their explicit larger bound.
try {
  const f = fixture();
  f.simulation.chunk_page_plan_json = () =>
    JSON.stringify({ owners: [], terrain: [{ assets: [id] }] });
  globalThis.fetch = async () => new Response('x'.repeat(65537));
  await loadRenderAssets(f.renderer, f.simulation);
  assert(f.simulation.loaded);
  const rejected = fixture();
  rejected.simulation.chunk_page_plan_json = f.simulation.chunk_page_plan_json;
  globalThis.fetch = async () => new Response('x'.repeat(2 * 1024 * 1024 + 1));
  await assert.rejects(loadRenderAssets(rejected.renderer, rejected.simulation), /byte limit/);
  assert.deepEqual(rejected.events, []);
} finally {
  globalThis.fetch = oldFetch;
}
