// Browser mirror of crates/engine_render/examples/pixel_presentation/cases/toon.rs. Scenes,
// the ramp (recorded as `ramp`) and the asset bytes (hex PNG/GLB) come from fixture.json
// (ctx.data); the assertions here are the same ones the native example runs.
import { assertion, barsEqual, colourSet, fromResult, pack, rgb } from '../helpers.mjs';

const K = 4;
const TOP = 24; // first internal row of the 16-pixel-tall bars
const CLEAR = [255, 0, 255];
const THRESHOLDS = [0, 0.2, 0.4, 0.6];
// The 4×4 Bayer matrix, row by row.
const BAYER = [
  [0, 8, 2, 10],
  [12, 4, 14, 6],
  [3, 11, 1, 9],
  [15, 7, 13, 5],
];
// rowindex.png's red channel (a Latin square of 0..3).
const ROW_INDEX = [
  [0, 1, 2, 3],
  [3, 2, 1, 0],
  [1, 3, 0, 2],
  [2, 0, 3, 1],
];
const GLINT_SRGB = [255, 244, 192];

const hexBytes = (hex) => Uint8Array.from(hex.match(/../g), (byte) => parseInt(byte, 16));
function importTexture(ctx, label) {
  const { id, hex } = ctx.data[`texture:${label}`];
  ctx.renderer.import_texture(id, hexBytes(hex));
}
function importGlb(ctx, label) {
  const { id, hex } = ctx.data[`glb:${label}`];
  ctx.renderer.import_glb(id, hexBytes(hex));
}
async function draw(ctx, label, capture = label) {
  await ctx.setScene(label);
  await ctx.prepareAndDraw();
  return ctx.capture(capture);
}

const surfaceRect = (rect) => rect.map((value) => value * K);
const exact = (image, internal, colour) => barsEqual(image, surfaceRect(internal), colour);
// Every pixel is within one code of `colour` (linear light through the sRGB8 target).
function near(image, internal, colour) {
  const [x0, y0, width, height] = surfaceRect(internal);
  for (let y = y0; y < y0 + height; y++)
    for (let x = x0; x < x0 + width; x++) {
      const got = rgb(image, x, y);
      if (got.some((value, i) => Math.abs(value - colour[i]) > 1))
        return { ok: false, detail: `pixel (${x}, ${y}) is [${got}], expected [${colour}] +-1` };
    }
  return { ok: true, detail: 'glint' };
}
const all = (...results) => results.find((result) => !result.ok) ?? results.at(-1);
const clearMask = (image) => {
  const mask = [];
  for (let y = 0; y < image.height; y++)
    for (let x = 0; x < image.width; x++) {
      const [r, g, b] = rgb(image, x, y);
      mask.push(r === CLEAR[0] && g === CLEAR[1] && b === CLEAR[2]);
    }
  return mask;
};
const sameBytes = (a, b) => a.data.every((value, i) => value === b.data[i]);
function coloursAre(image, expected) {
  const want = new Set([...expected, CLEAR].map(pack));
  const got = colourSet(image);
  const ok = got.size === want.size && [...got].every((colour) => want.has(colour));
  return {
    ok,
    detail: ok ? `${got.size} colours` : `colour set ${[...got]}, expected ${[...want]}`,
  };
}
const receipt = (ctx, key) => ctx.capabilities().toon_shading[key];

async function parts(ctx) {
  const ramp = ctx.data.ramp;
  importTexture(ctx, 'ramp');
  importGlb(ctx, 'kit');
  const body = [8, TOP, 16, 16];
  const trim = [40, TOP, 16, 16];
  const assertions = [];
  const mapped = await draw(ctx, 'mapped', '');
  assertions.push(
    fromResult('body takes its part row', exact(mapped, body, ramp[1][2])),
    fromResult('trim takes its part row', exact(mapped, trim, ramp[2][2])),
    fromResult('nothing else is drawn', coloursAre(mapped, [ramp[1][2], ramp[2][2]])),
  );
  const swapped = await draw(ctx, 'offset');
  assertions.push(
    fromResult(
      'row_offset moves both parts one row',
      all(exact(swapped, body, ramp[2][2]), exact(swapped, trim, ramp[3][2])),
    ),
    assertion(
      'a row swap changes colours only',
      clearMask(mapped).every((clear, i) => clear === clearMask(swapped)[i]) &&
        !sameBytes(mapped, swapped),
      'same silhouette, different colours',
    ),
  );
  const unmapped = await draw(ctx, 'unmapped');
  assertions.push(
    fromResult(
      'primitives without a part use row',
      all(exact(unmapped, body, ramp[0][2]), exact(unmapped, trim, ramp[0][2])),
    ),
  );
  const clamped = await draw(ctx, 'clamped');
  assertions.push(
    fromResult(
      'an overrunning row clamps to the last row',
      all(exact(clamped, body, ramp[3][2]), exact(clamped, trim, ramp[3][2])),
    ),
    assertion(
      'the receipt counts the clamped part',
      receipt(ctx, 'row_clamped') === 1,
      String(receipt(ctx, 'row_clamped')),
    ),
  );
  return assertions;
}

async function sphereRamp(ctx) {
  const ramp = ctx.data.ramp;
  importTexture(ctx, 'ramp');
  await ctx.prepareAndDraw();
  const image = await ctx.capture('');
  const mask = clearMask(image);
  const covered = mask.filter((clear) => !clear).length;
  return [
    fromResult(
      'the pixel set is the four ramp colours and the backdrop',
      coloursAre(image, ramp[0]),
    ),
    assertion(
      'the sphere covers a real area',
      covered > (40 * 40 * 3 * K * K) / 4,
      `${covered} surface pixels`,
    ),
  ];
}

async function rowIndex(ctx) {
  const ramp = ctx.data.ramp;
  importTexture(ctx, 'ramp');
  importTexture(ctx, 'rowindex');
  const blocks = (image, offset) => {
    for (let ty = 0; ty < 4; ty++)
      for (let tx = 0; tx < 4; tx++) {
        const value = ROW_INDEX[ty][tx];
        const result = exact(
          image,
          [24 + 4 * tx, TOP + 4 * ty, 4, 4],
          ramp[Math.min(value + offset, 3)][2],
        );
        if (!result.ok)
          return {
            ok: false,
            detail: `texel (${tx}, ${ty}) row ${value}+${offset}: ${result.detail}`,
          };
      }
    return { ok: true, detail: '16 texels' };
  };
  const plain = await draw(ctx, 'plain', '');
  const shifted = await draw(ctx, 'offset');
  return [
    fromResult('every texel shows the row its red byte names', blocks(plain, 0)),
    fromResult(
      "the colour set is the 16 texels' colours",
      coloursAre(
        plain,
        ROW_INDEX.flat().map((value) => ramp[value][2]),
      ),
    ),
    fromResult('row_offset adds to the texel row and clamps at the last row', blocks(shifted, 1)),
  ];
}

async function glint(ctx) {
  const ramp = ctx.data.ramp;
  importTexture(ctx, 'ramp');
  await ctx.prepareAndDraw();
  const image = await ctx.capture('');
  const rect = (n) => [4 + 20 * n, TOP, 16, 16];
  return [
    fromResult(
      'below the threshold the ramp colour stays (band 2)',
      exact(image, rect(0), ramp[0][2]),
    ),
    fromResult(
      'at or above the threshold the glint colour wins over band 3',
      near(image, rect(1), GLINT_SRGB),
    ),
    fromResult(
      'lowering the threshold below the term makes band 2 glint',
      near(image, rect(2), GLINT_SRGB),
    ),
  ];
}

// An uneven ramp: the 0.4 boundary has a 0.3-wide band below and a 0.1-wide band above.
const UNEVEN = [0, 0.1, 0.4, 0.5];
const UNEVEN_INTENSITY = 0.51875;
// An f64 reference for the band at an internal pixel. A boundary slides down by the band
// below's width and up by the band above's (the top boundary uses the band below).
function referenceBand(thresholds, intensity, dither, x, y) {
  const bayer = (BAYER[y % 4][x % 4] + 0.5) / 16;
  const slide = (bayer - 0.5) * dither;
  let band = 0;
  for (let j = 1; j < thresholds.length; j++) {
    let threshold = thresholds[j];
    if (dither > 0) {
      const width =
        slide > 0 && j + 1 < thresholds.length
          ? thresholds[j + 1] - thresholds[j]
          : thresholds[j] - thresholds[j - 1];
      threshold += slide * width;
    }
    if (intensity >= threshold) band = j;
  }
  return band;
}
// Compare the 12×16 box at internal column x0 with the reference: pixels per band, or
// the first wrong pixel.
function ditheredBox(image, ramp, overscan, x0, bandAt) {
  const counts = [0, 0, 0, 0];
  for (let y = TOP; y < TOP + 16; y++)
    for (let x = x0; x < x0 + 12; x++) {
      const band = bandAt(x + overscan, y + overscan);
      counts[band] += 1;
      const want = ramp[0][band];
      for (let sy = 0; sy < K; sy++)
        for (let sx = 0; sx < K; sx++) {
          const got = rgb(image, x * K + sx, y * K + sy);
          if (got.some((value, i) => value !== want[i]))
            return { ok: false, detail: `pixel (${x}, ${y}) is [${got}], expected [${want}]` };
        }
    }
  return { ok: true, counts };
}
async function dither(ctx) {
  const ramp = ctx.data.ramp;
  importTexture(ctx, 'ramp');
  await ctx.prepareAndDraw();
  const image = await ctx.capture('');
  // The pattern is anchored to the padded render target: visible (x, y) is target (x + o, y + o).
  const overscan = ctx.capabilities().pixel.overscan;
  const boxes = [
    [0, 0.425],
    [1, 0.425],
    [1, 0.375],
    [0.5, 0.425],
  ];
  const assertions = [];
  boxes.forEach(([d, intensity], n) => {
    const result = ditheredBox(image, ramp, overscan, 2 + 16 * n, (x, y) =>
      referenceBand(THRESHOLDS, intensity, d, x, y),
    );
    assertions.push(
      assertion(
        `dither ${d} at intensity ${intensity} matches the Bayer reference`,
        result.ok,
        result.ok ? `${result.counts[2]} of 192 pixels in band 2` : result.detail,
      ),
    );
  });
  const upperCells = (intensity, d) => {
    let count = 0;
    for (let c = 0; c < 16; c++)
      count += referenceBand(THRESHOLDS, intensity, d, c % 4, Math.floor(c / 4)) === 2;
    return count;
  };
  const cells = [
    upperCells(0.425, 0),
    upperCells(0.425, 1),
    upperCells(0.375, 1),
    upperCells(0.425, 0.5),
  ];
  assertions.push(
    assertion(
      "the pattern's coverage follows the distance to the boundary",
      cells.join() === '16,10,6,12',
      `${cells.join(' ')} cells`,
    ),
  );
  // On the uneven ramp a fully lit surface (band 3) dithers only into band 2.
  const uneven = await draw(ctx, 'uneven');
  const result = ditheredBox(uneven, ramp, overscan, 2, (x, y) =>
    referenceBand(UNEVEN, UNEVEN_INTENSITY, 1, x, y),
  );
  const ok = result.ok && result.counts.join() === '0,0,60,132';
  assertions.push(
    assertion(
      'an uneven ramp dithers a lit surface one band at most',
      ok,
      result.ok
        ? `[${result.counts.join(', ')}] pixels per band${ok ? '' : ', expected [0, 0, 60, 132]'}`
        : result.detail,
    ),
  );
  return assertions;
}

export const cases = {
  'toon/parts': parts,
  'toon/sphere_ramp': sphereRamp,
  'toon/row_index': rowIndex,
  'toon/glint': glint,
  'toon/dither': dither,
};
