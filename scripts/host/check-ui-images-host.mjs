// Device admission failures must retain the previously admitted candidate.
import assert from 'node:assert/strict';
import { createHash, webcrypto } from 'node:crypto';
import { uiImageHeader, prepareUiImages, uiImageUrl } from '../../web/game-host-ui-images.js';
globalThis.crypto ??= webcrypto;
const png = new Uint8Array(33);
png.set([137, 80, 78, 71, 13, 10, 26, 10]);
const view = new DataView(png.buffer);
view.setUint32(8, 13);
view.setUint32(12, 0x49484452);
view.setUint32(16, 12);
view.setUint32(20, 12);
assert.deepEqual(uiImageHeader(png), { mime: 'image/png', size: [12, 12] });
assert.throws(() => uiImageHeader(png.subarray(0, 20)));
assert.throws(() => uiImageHeader(new Uint8Array([255, 216, 255, 192, 255, 255])));
const id = createHash('sha256').update(png).digest('hex');
let size = [12, 12],
  texture = id;
const sim = { ui_layout: () => JSON.stringify({ elements: { a: { image: { texture, size } } } }) };
globalThis.fetch = async () => new Response(png);
let decodes = 0;
globalThis.FileReader = class {
  readAsDataURL() {
    this.result = 'data:image/png;base64,fixture';
    this.onload();
  }
};
globalThis.Image = class {
  naturalWidth = 12;
  naturalHeight = 12;
  async decode() {
    decodes++;
  }
};
await prepareUiImages(sim, () => '/fixture');
assert.equal(decodes, 1);
const previous = uiImageUrl(sim, id);
size = [4096, 4096];
await assert.rejects(
  prepareUiImages(sim, () => '/fixture'),
  /budget/,
);
size = [13, 12];
await assert.rejects(
  prepareUiImages(sim, () => '/fixture'),
  /dimensions/,
);
assert.equal(uiImageUrl(sim, id), previous);
const fresh = { ui_layout: sim.ui_layout };
await assert.rejects(
  prepareUiImages(fresh, () => '/fixture'),
  /dimensions/,
);
assert.equal(decodes, 1, 'Mismatched dimensions must reject before decoding');
size = [12, 12];
texture = 'f'.repeat(64);
await assert.rejects(
  prepareUiImages(sim, () => '/fixture'),
  /hash/,
);
texture = id;
const abort = new AbortController();
abort.abort();
await assert.rejects(
  prepareUiImages(sim, () => '/fixture', { signal: abort.signal }),
  /superseded/,
);
assert.equal(uiImageUrl(sim, id), previous);
console.log('UI image admission bounds, hashes, cancellation and retention passed.');

// Offscreen collection images join the same candidate admission ledger.
let collectionSize = [12, 12];
const collectionSim = {
  ui_layout: () =>
    JSON.stringify({
      elements: { collection: { collection: { cells: [], images: { [id]: collectionSize } } } },
    }),
};
await prepareUiImages(collectionSim, () => '/fixture');
assert.equal(uiImageUrl(collectionSim, id), previous);
collectionSize = [13, 12];
await assert.rejects(
  prepareUiImages(collectionSim, () => '/fixture'),
  /dimensions/,
);
assert.equal(uiImageUrl(collectionSim, id), previous);

// A candidate must admit dormant theme rules and font entities, not only the
// currently resolved labels. Style/font switches after a tick perform no I/O.
let dormantSize = [12, 12],
  observations = 0;
const dormant = {
  ui_layout: () => JSON.stringify({ elements: {} }),
  state_json: () => {
    observations++;
    return JSON.stringify({
      scene: {
        entities: {
          theme: {
            components: {
              'engine.ui_theme@1': {
                styles: {
                  unused: { released: { face_image: { texture: id, size: dormantSize } } },
                },
              },
            },
          },
          font: { components: { 'engine.ui_bitmap_font@1': { texture: id, size: dormantSize } } },
          local: {
            components: {
              'engine.ui_style@1': {
                overrides: { attention: { face_image: { texture: id, size: dormantSize } } },
              },
            },
          },
        },
      },
    });
  },
};
await prepareUiImages(dormant, () => '/fixture');
assert.equal(observations, 1);
assert.equal(uiImageUrl(dormant, id), previous);
dormantSize = [13, 12];
await assert.rejects(
  prepareUiImages(dormant, () => '/fixture'),
  /dimensions/,
);
assert.equal(uiImageUrl(dormant, id), previous);
const manyDormant = {
  ui_layout: dormant.ui_layout,
  state_json: () =>
    JSON.stringify({
      active: {
        scene: {
          entities: Object.fromEntries(
            Array.from({ length: 129 }, (_, n) => [
              String(n),
              {
                components: {
                  'engine.ui_bitmap_font@1': {
                    texture: n.toString(16).padStart(64, '0'),
                    size: [1, 1],
                  },
                },
              },
            ]),
          ),
        },
      },
    }),
};
await assert.rejects(
  prepareUiImages(manyDormant, () => '/fixture'),
  /128 textures/,
);
console.log(
  'Dormant theme/local faces and unused bitmap atlases join candidate admission with shared bounds and rollback.',
);
