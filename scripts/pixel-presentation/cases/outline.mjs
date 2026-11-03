// Browser mirror of crates/engine_render/examples/pixel_presentation/cases/outline.rs.
// Scenes and the expectations the native example derived from its CPU reference of the
// edge tests (expected:* are target-sized RGB images, mask:* the crease masks, both as
// hex) come from fixture.json (ctx.data). The prepass is not readable in the browser, so
// each assertion compares the drawn frame with those recorded expectations; the native
// example asserts the same scenes against the reference itself.
import { assertion, blocksUniform, rgb } from '../helpers.mjs';

const K = 4;
// The internal image is 64×64 plus one overscan pixel on every edge; the 256×256 surface
// shows the visible 64×64 at k = 4 with the origin at (0, 0).
const TARGET = 66;
const OVERSCAN = 1;

const hexBytes = (hex) => Uint8Array.from(hex.match(/../g), (byte) => parseInt(byte, 16));
// The recorded target-sized RGB image at a surface pixel.
const expectedRgb = (expected, x, y) => {
  const at = ((Math.floor(y / K) + OVERSCAN) * TARGET + Math.floor(x / K) + OVERSCAN) * 3;
  return [expected[at], expected[at + 1], expected[at + 2]];
};
const maskAt = (mask, tx, ty) => mask[ty * TARGET + tx] === 1;
const sameRgb = (a, b) => a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
const sameBytes = (a, b) =>
  a.data.length === b.data.length && a.data.every((v, i) => v === b.data[i]);

async function draw(ctx, label) {
  await ctx.setScene(label);
  await ctx.prepareAndDraw();
  return ctx.capture(label);
}
// Every surface pixel whose colour is within `tolerance` codes of the recorded image.
function matches(image, expected, tolerance) {
  let worst = 0;
  let wrong = 0;
  let first = null;
  for (let y = 0; y < image.height; y++)
    for (let x = 0; x < image.width; x++) {
      const got = rgb(image, x, y);
      const want = expectedRgb(expected, x, y);
      const delta = Math.max(...got.map((value, i) => Math.abs(value - want[i])));
      worst = Math.max(worst, delta);
      if (delta > tolerance) {
        wrong++;
        first ??= `(${x}, ${y}) is [${got}], expected [${want}]`;
      }
    }
  return {
    ok: wrong === 0,
    worst,
    detail: wrong ? `${wrong} pixels differ, first ${first}` : `largest error ${worst} code(s)`,
  };
}
// Internal (target) pixels whose k×k surface block differs between two frames.
function changedPixels(a, b) {
  const changed = new Set();
  for (let ty = OVERSCAN; ty < TARGET - OVERSCAN; ty++)
    for (let tx = OVERSCAN; tx < TARGET - OVERSCAN; tx++) {
      const x = (tx - OVERSCAN) * K;
      const y = (ty - OVERSCAN) * K;
      if (!sameRgb(rgb(a, x, y), rgb(b, x, y))) changed.add(ty * TARGET + tx);
    }
  return changed;
}
function equalsMask(changed, mask) {
  let marked = 0;
  let wrong = 0;
  for (let ty = OVERSCAN; ty < TARGET - OVERSCAN; ty++)
    for (let tx = OVERSCAN; tx < TARGET - OVERSCAN; tx++) {
      const want = maskAt(mask, tx, ty);
      marked += want ? 1 : 0;
      if (changed.has(ty * TARGET + tx) !== want) wrong++;
    }
  return { ok: wrong === 0 && marked > 0, marked, wrong };
}
const receipt = (ctx) => ctx.capabilities().pixel.outlines;
// The receipt has exactly the expected fields and values, whatever their order.
const receiptIs = (got, want) =>
  Object.keys(got).length === Object.keys(want).length &&
  Object.entries(want).every(([name, value]) => got[name] === value);
const extraBytes = (ctx) => ctx.capabilities().outlines.extra_target_bytes_per_pixel;

async function silhouetteStrength(ctx) {
  const assertions = [];
  for (const mode of ['legacy', 'pixel']) {
    const flatOnly = await draw(ctx, `${mode}-flat-only`);
    const unit = await draw(ctx, `${mode}-unit`);
    const styled = await draw(ctx, `${mode}-styled`);
    const expected = hexBytes(ctx.data[`expected:${mode}`]);
    assertions.push(
      assertion(
        `${mode}: a strength of 1 draws no silhouette`,
        sameBytes(unit, flatOnly),
        'box styles with strength 1 render the same bytes as no style',
      ),
    );
    const result = matches(styled, expected, 1);
    assertions.push(
      assertion(
        `${mode}: every pixel matches dst x strength within one code`,
        result.ok,
        result.detail,
      ),
    );
    let black = 0;
    let notBlack = 0;
    for (let y = 0; y < styled.height; y++)
      for (let x = 0; x < styled.width; x++) {
        const want = expectedRgb(expected, x, y);
        if (want[0] + want[1] + want[2] !== 0) continue;
        if (sameRgb(rgb(styled, x, y), [0, 0, 0])) black++;
        else notBlack++;
      }
    assertions.push(
      assertion(
        `${mode}: strength 0 draws exact black`,
        black > 0 && notBlack === 0,
        `${black} exact, ${notBlack} not`,
      ),
      assertion(
        `${mode}: every k×k block is one colour`,
        blocksUniform(styled, [0, 0], K).ok,
        blocksUniform(styled, [0, 0], K).detail,
      ),
      assertion(
        `${mode}: the receipt reports the outline state`,
        receiptIs(receipt(ctx), {
          enabled: mode === 'pixel',
          prepass: 'mrt',
          kernel: 'cross',
          crease: false,
        }),
        JSON.stringify(receipt(ctx)),
      ),
    );
  }
  return assertions;
}

async function crease(ctx) {
  const assertions = [];
  const flat = await draw(ctx, 'flat');
  const bytesWithout = extraBytes(ctx);
  const creased = await draw(ctx, 'creased');
  const bytesWith = extraBytes(ctx);
  const mask = hexBytes(ctx.data['mask:creased']);
  const changed = changedPixels(flat, creased);
  const result = equalsMask(changed, mask);
  assertions.push(
    assertion(
      'crease pixels equal the CPU mask',
      result.ok,
      `${changed.size} pixels differ from the flat render, ${result.marked} in the mask, ${result.wrong} disagree`,
    ),
  );
  let white = true;
  for (let ty = OVERSCAN; ty < TARGET - OVERSCAN; ty++)
    for (let tx = OVERSCAN; tx < TARGET - OVERSCAN; tx++)
      if (maskAt(mask, tx, ty)) {
        const at = [(tx - OVERSCAN) * K, (ty - OVERSCAN) * K];
        if (!sameRgb(rgb(creased, ...at), [255, 255, 255])) white = false;
      }
  assertions.push(
    assertion(
      'crease pixels add the full linear level',
      white,
      'crease 1 saturates to (255, 255, 255)',
    ),
  );
  const strict = await draw(ctx, 'strict');
  const strictResult = equalsMask(changedPixels(flat, strict), hexBytes(ctx.data['mask:strict']));
  assertions.push(
    assertion(
      'normal_threshold feeds the pass',
      strictResult.ok,
      `${strictResult.marked} marked, ${strictResult.wrong} disagree`,
    ),
  );
  const squareFlat = await draw(ctx, 'square-flat');
  const square = await draw(ctx, 'square');
  const squareResult = equalsMask(
    changedPixels(squareFlat, square),
    hexBytes(ctx.data['mask:square']),
  );
  assertions.push(
    assertion(
      'the square kernel matches its CPU mask',
      squareResult.ok,
      `${squareResult.marked} marked, ${squareResult.wrong} disagree`,
    ),
    assertion(
      'the receipt reports crease state and the normal target',
      receiptIs(receipt(ctx), { enabled: true, prepass: 'mrt', kernel: 'square', crease: true }) &&
        bytesWithout === 4 &&
        bytesWith === 8,
      `${JSON.stringify(receipt(ctx))}; extra bytes per pixel ${bytesWithout} without, ${bytesWith} with crease`,
    ),
  );
  return assertions;
}

const hexBinary = (name, ctx) => {
  const { id, hex } = ctx.data[name];
  return [id, hexBytes(hex)];
};
async function instances(ctx) {
  ctx.renderer.import_glb(...hexBinary('glb:cube', ctx));
  ctx.renderer.import_instance_table(...hexBinary('table:pile', ctx));
  ctx.setCamera('tilt');
  const plain = await draw(ctx, 'plain');
  const perInstance = await draw(ctx, 'instance');
  const perEntity = await draw(ctx, 'entity');
  const assertions = [];
  for (const [name, image] of [
    ['instance', perInstance],
    ['entity', perEntity],
  ]) {
    const result = matches(image, hexBytes(ctx.data[`expected:${name}`]), 0);
    assertions.push(
      assertion(`${name}: outlines equal the CPU reference`, result.ok, result.detail),
    );
  }
  assertions.push(
    assertion(
      'outline_ids instance outlines individual coins where they overlap',
      !sameBytes(perInstance, perEntity) &&
        !sameBytes(perInstance, plain) &&
        !sameBytes(perEntity, plain),
      'instance and entity ids give different outlines, and both differ from no outline',
    ),
  );
  return assertions;
}

async function off(ctx) {
  const omitted = await draw(ctx, 'omitted');
  const omittedReceipt = receipt(ctx);
  const omittedBytes = extraBytes(ctx);
  const inert = await draw(ctx, 'disabled');
  const noCrease = await draw(ctx, 'no-crease');
  return [
    assertion(
      'disabled pixel.outlines parameters are inert',
      sameBytes(omitted, inert),
      'omitted and disabled render the same bytes',
    ),
    assertion(
      'a crease without pixel.outlines draws nothing',
      sameBytes(omitted, noCrease),
      'crease 1 renders the same bytes as crease 0',
    ),
    assertion(
      'no normal target is allocated',
      omittedBytes === 4 &&
        receiptIs(omittedReceipt, {
          enabled: false,
          prepass: 'mrt',
          kernel: 'cross',
          crease: false,
        }),
      `${JSON.stringify(omittedReceipt)}; extra bytes per pixel ${omittedBytes}`,
    ),
  ];
}

export const cases = {
  'outline/silhouette_strength': silhouetteStrength,
  'outline/crease': crease,
  'outline/instances': instances,
  'outline/off': off,
};
