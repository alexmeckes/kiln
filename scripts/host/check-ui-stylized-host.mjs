import assert from 'node:assert/strict';
import {
  pickUiPaint,
  outlineOffsets,
  textEffectCopies,
  uiFaceRect,
  resolveFaceImage,
} from '../../web/game-host-ui-stylized.js';
const paints = {
  normal: { name: 'normal' },
  hover: { name: 'hover' },
  focused: { name: 'focused' },
  released: { name: 'released' },
  pressed: { name: 'pressed' },
  disabled_paint: { name: 'disabled' },
};
for (const [state, expected] of [
  [{}, 'normal'],
  [{ hover: true }, 'hover'],
  [{ hover: true, focused: true }, 'focused'],
  [{ hover: true, focused: true, released: true }, 'released'],
  [{ hover: true, focused: true, released: true, pressed: true }, 'pressed'],
])
  assert.equal(pickUiPaint(paints, state).name, expected);
assert.equal(
  pickUiPaint({ ...paints, disabled: true }, { pressed: true, released: true }).name,
  'disabled',
);
assert.equal(outlineOffsets({ width: 1, shape: 'square' }).length, 8);
assert.equal(outlineOffsets({ width: 2, shape: 'square' }).length, 24);
assert.equal(outlineOffsets({ width: 2, shape: 'diamond' }).length, 12);
const effects = textEffectCopies({
  text_outline: { width: 1, shape: 'diamond', color: [0, 0, 0, 1] },
  text_shadow: { offset: [0, 1], color: [1, 1, 1, 1] },
});
assert.equal(effects.length, 9);
assert.deepEqual(effects[0].offset, [0, 1]);
assert.deepEqual(effects.at(-1).color, [0, 0, 0, 1]);
const rect = [10, 20, 30, 40],
  paint = { face_inset: [1, -1, 3, -1], face_offset: [0, 2] };
assert.deepEqual(uiFaceRect(rect, paint, [3, -2]), [12, 21, 32, 36]);
assert.deepEqual(rect, [10, 20, 30, 40]);
const image = {
  texture: 'a'.repeat(64),
  size: [32, 32],
  source: [0, 0, 32, 32],
  insets: [4, 4, 4, 4],
  tint: [1, 1, 1, 1],
};
const small = resolveFaceImage(image, [3, 2]);
assert.equal(small.quads.length, 4);
assert.deepEqual(small.quads[0].rect, [0, 0, 1.5, 1]);
console.log(
  'Stylized UI: exclusive device states, face insets/offsets, bounded text-copy order and nine-slice small faces passed.',
);
