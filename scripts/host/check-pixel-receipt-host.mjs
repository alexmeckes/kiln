// The browser player hands the renderer's pixel receipt to the UI grid as device facts.
import assert from 'node:assert/strict';
import { GameHostUi, dragFeedbackStyle } from '../../web/game-host-ui.js';
import { pixelDeviceFacts } from '../../web/player-runtime.js';

const receipt = (pixel) => ({
  capabilities_json: () => JSON.stringify({ backend: 'webgpu', pixel }),
});
const layer = {
  clientWidth: 1170,
  clientHeight: 2532,
  style: {},
  append() {},
  addEventListener() {},
};
globalThis.devicePixelRatio = 3;
const ui = new GameHostUi(layer, {
  pulse() {},
  unlock() {},
  onError: (error) => assert.fail(error),
});
const requests = [];
const simulation = {
  ui_layout(json) {
    requests.push(JSON.parse(json));
    return JSON.stringify({ viewport: [1, 1], elements: {}, focus_order: [], diagnostics: [] });
  },
};
const scene = {
  id: 'grid',
  entities: {
    ui: { components: { 'engine.ui@1': { kind: 'text', text: 'A', rect: [0, 0, 8, 8] } } },
    grid: { components: { 'engine.ui_grid@1': { unit: 'world' } } },
  },
};
const backing = { width: 3510, height: 7596 };
const device = (facts, canvas = backing) => {
  ui.deviceFacts = pixelDeviceFacts(receipt(facts), canvas);
  ui.render(scene, simulation);
  return requests.at(-1).device;
};

let sent = device({ active: true, k: 3, origin: [1, 2] });
assert.equal(sent.pixel_k, 3);
assert.deepEqual(sent.align, [1, 2]);
assert.deepEqual(sent.surface, [3510, 7596]);
assert.equal(sent.scale, 3);
// A backing store that is not the UI device surface (the dev shell's 2x cap at dpr 3, GPU
// recovery, a texture clamp) counts k in other pixels: the scale fallback, no alignment.
sent = device({ active: true, k: 2, origin: [1, 2] }, { width: 2340, height: 5064 });
assert.equal(sent.pixel_k, null);
assert.deepEqual(sent.align, [0, 0]);
assert.deepEqual(sent.surface, [3510, 7596]);
// Pixel mode off, or no receipt yet: the scale fallback and no alignment.
for (const none of [{ active: false, k: null, origin: null }, undefined]) {
  assert.equal(pixelDeviceFacts(receipt(none), backing), null);
  sent = device(none);
  assert.equal(sent.pixel_k, null);
  assert.deepEqual(sent.align, [0, 0]);
}
// Drag feedback follows the grid placement: (o + x·d) / dpr CSS pixels, d / dpr wide per UI pixel (d = 3, dpr = 2).
const grid = { divisor: 3, origin: [1, 2], points_per_unit: 1.5, viewport: [1, 1] };
assert.deepEqual(dragFeedbackStyle([10, 20, 30, 40], grid, 2), {
  left: '15.5px',
  top: '31px',
  width: '45px',
  height: '60px',
});
assert.deepEqual(dragFeedbackStyle([10, 20, 30, 40], null, 2), {
  left: '10px',
  top: '20px',
  width: '30px',
  height: '40px',
});
console.log('Pixel receipt host: the grid UI request carries the receipt k and origin, or none.');
