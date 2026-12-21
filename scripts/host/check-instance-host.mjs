// Public instance-table browser admission/retention with mocked renderer, no GPU claim.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { loadRenderAssets, retainRenderAssets } from '../../web/player-runtime.js';
const bytes = new Uint8Array(await readFile('test-assets/instances/pile.instances'));
const id = createHash('sha256').update(bytes).digest('hex');
let admitted = false;
let prepared = false;
let retained;
const renderer = {
  missing_instance_tables: () => JSON.stringify(admitted ? [] : [id]),
  import_instance_table(actual, source) {
    assert.equal(actual, id);
    assert.deepEqual(source, bytes);
    admitted = true;
    return '{}';
  },
  prepare_scene_render_pipeline() {
    assert(admitted);
    prepared = true;
  },
  render_asset_ids: () =>
    JSON.stringify({ meshes: [], textures: [], programs: [], instance_tables: [id] }),
  retain_render_assets: (value) => (retained = JSON.parse(value)),
};
await loadRenderAssets(renderer, {}, undefined, {
  loadBytes: async (actual) => {
    assert.equal(actual, id);
    return bytes;
  },
});
assert(prepared);
retainRenderAssets(renderer, [{}]);
assert.deepEqual(retained.instance_tables, [id]);
console.log(
  'Instance-table host admission precedes drawing and retention preserves declared tables (mocked GPU).',
);
