import assert from 'node:assert/strict';
import { webcrypto } from 'node:crypto';
import { updateMeshStreaming, meshStreamingStatus } from '../../web/player-runtime.js';
globalThis.crypto ||= webcrypto;
const bytes = new Uint8Array([1, 2, 3]);
const id = [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
  .map((b) => b.toString(16).padStart(2, '0'))
  .join('');
const original = globalThis.fetch;
function fixture() {
  let loaded = false;
  const events = [];
  return {
    events,
    renderer: {
      streaming_mesh_assets: () => JSON.stringify(loaded ? [] : [id]),
      import_glb: () => {
        loaded = true;
        events.push('import');
      },
      validate_streaming_meshes: () => events.push('validate'),
      render_asset_ids: () => JSON.stringify({ meshes: [id], textures: [], programs: [] }),
      retain_render_assets: () => events.push('retain'),
    },
  };
}
try {
  let release;
  globalThis.fetch = () =>
    new Promise((r) => {
      release = () => r(new Response(bytes));
    });
  const f = fixture(),
    simulation = {};
  updateMeshStreaming(f.renderer, simulation);
  assert.equal(meshStreamingStatus(f.renderer).phase, 'loading');
  // Caller remains synchronous; a second frame must not start a duplicate fetch.
  updateMeshStreaming(f.renderer, simulation);
  assert.deepEqual(f.events, ['retain']);
  release();
  for (let i = 0; i < 50 && meshStreamingStatus(f.renderer).phase === 'loading'; i++)
    await new Promise((r) => setTimeout(r, 2));
  assert.deepEqual(f.events, ['retain', 'import', 'validate', 'retain']);
  const stale = fixture();
  let current = true;
  updateMeshStreaming(stale.renderer, simulation, undefined, { isCurrent: () => current });
  current = false;
  release();
  for (let i = 0; i < 50 && meshStreamingStatus(stale.renderer).phase === 'loading'; i++)
    await new Promise((r) => setTimeout(r, 2));
  assert.deepEqual(stale.events, ['retain']);
  const failed = fixture();
  let calls = 0;
  globalThis.fetch = async () => {
    calls++;
    return new Response('wrong bytes');
  };
  updateMeshStreaming(failed.renderer, simulation, undefined, { onError: () => {} });
  for (let i = 0; i < 50 && meshStreamingStatus(failed.renderer).phase === 'loading'; i++)
    await new Promise((r) => setTimeout(r, 2));
  assert.equal(meshStreamingStatus(failed.renderer).phase, 'failed');
  updateMeshStreaming(failed.renderer, simulation);
  assert.equal(calls, 1);
  assert.deepEqual(failed.events, ['retain']);
  console.log(
    'Mesh streaming: nonblocking, deduplicated, stale-safe, hash checked and failed-request backoff passed.',
  );
} finally {
  globalThis.fetch = original;
}
