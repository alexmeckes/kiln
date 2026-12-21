import assert from 'node:assert/strict';
import {
  loadNetworkViewAssets,
  updateNetworkViewMeshStreaming,
  networkViewMeshStatus,
} from '../../web/network-view-runtime.js';
const id = 'a'.repeat(64);
function fixture() {
  const frame = { generation: 1, ownership_epoch: 1, world: { epoch: 1 } };
  const view = { network_authoritative_frame_json: () => JSON.stringify(frame) };
  const events = [];
  let release;
  const host = {
    loadViewAsset: async (asset) => {
      assert.equal(asset, id);
      events.push('authenticated-fetch');
      return new Promise((resolve) => {
        release = () => resolve({ bytes: new Uint8Array([1]) });
      });
    },
  };
  const renderer = {
    missing_network_view_assets: () => JSON.stringify([id]),
    missing_network_view_textures: () => '[]',
    missing_network_view_programs: () => '[]',
    streaming_network_view_meshes: () => JSON.stringify([id]),
    network_view_asset_ids: () => JSON.stringify({ meshes: [id], textures: [], programs: [] }),
    import_glb() {
      assert.equal(this, renderer);
      events.push('import');
    },
    retain_render_assets() {
      assert.equal(this, renderer);
      events.push('retain');
    },
    validate_network_view_meshes: (candidate) => {
      assert.equal(candidate, view);
      events.push('validate');
    },
    prepare_network_view: (candidate) => {
      assert.equal(candidate, view);
      events.push('prepare');
    },
  };
  return { frame, view, renderer, host, events, release: () => release() };
}
const settle = async (f) => {
  for (let i = 0; i < 50 && networkViewMeshStatus(f.renderer, f.view).phase === 'loading'; i++)
    await new Promise((r) => setTimeout(r, 2));
  assert.equal(networkViewMeshStatus(f.renderer, f.view).phase, 'idle');
};
const base = fixture();
const loading = loadNetworkViewAssets(base.renderer, base.view, base.host);
await new Promise((r) => setTimeout(r, 0));
base.release();
await loading;
assert.deepEqual(base.events, ['authenticated-fetch', 'import', 'prepare']);
const detail = fixture();
updateNetworkViewMeshStreaming(detail.renderer, detail.view, detail.host);
assert.equal(networkViewMeshStatus(detail.renderer, detail.view).phase, 'loading');
detail.release();
await settle(detail);
assert.deepEqual(detail.events, ['retain', 'authenticated-fetch', 'import', 'validate', 'retain']);
for (const invalidate of [
  (f) => f.frame.generation++,
  (f) => f.frame.ownership_epoch++,
  (f) => f.frame.world.epoch++,
]) {
  const stale = fixture();
  updateNetworkViewMeshStreaming(stale.renderer, stale.view, stale.host);
  invalidate(stale);
  stale.release();
  await settle(stale);
  assert.deepEqual(stale.events, ['retain', 'authenticated-fetch']);
}
console.log(
  'Network view assets: authenticated admission, bound renderer methods, nonblocking detail and stale generation/ownership/world rejection passed.',
);
