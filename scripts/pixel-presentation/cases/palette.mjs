// Browser mirror of crates/engine_render/examples/pixel_presentation/cases/palette.rs.
// Scenes, the palette, the graded colours and the LUT strips (as hex PNG bytes) come from
// fixture.json (ctx.data); the assertions here are the same ones the native example runs.
import {
  assertion,
  barsEqual,
  blocksUniform,
  colourSet,
  fromResult,
  pack,
  rgb,
  sameBytes,
} from '../helpers.mjs';

const K = 4;
const CELL = 24; // internal pixels per cell side
const COLUMNS = 8;
const ROWS = 6;
// The 4×4 Bayer matrix, row by row.
const BAYER = [
  [0, 8, 2, 10],
  [12, 4, 14, 6],
  [3, 11, 1, 9],
  [15, 7, 13, 5],
];

const hexBytes = (hex) => Uint8Array.from(hex.match(/../g), (byte) => parseInt(byte, 16));
// Admit a strip the native example recorded under `label`; returns its asset id.
function importTexture(ctx, label) {
  const { id, hex } = ctx.data[`texture:${label}`];
  ctx.renderer.import_texture(id, hexBytes(hex));
  return id;
}

const cellRect = (index, scale) => {
  const side = CELL * scale;
  return [(index % COLUMNS) * side, Math.floor(index / COLUMNS) * side, side, side];
};
// Every cell is exactly its palette colour.
function cellsExact(image, palette, scale) {
  for (let index = 0; index < palette.length; index++) {
    const result = barsEqual(image, cellRect(index, scale), palette[index]);
    if (!result.ok)
      return { ok: false, detail: `cell ${index} [${palette[index]}]: ${result.detail}` };
  }
  return { ok: true, detail: `${palette.length} cells` };
}
// Every colour in the image is one of `allowed` (a Set of packed colours).
function onlyColours(image, allowed) {
  const colours = colourSet(image);
  const strangers = [...colours].filter((colour) => !allowed.has(colour)).slice(0, 3);
  return strangers.length
    ? { ok: false, detail: `colours outside the palette, such as ${strangers}` }
    : { ok: true, detail: `${colours.size} colours` };
}
const dimensions = (ctx, image) =>
  assertion(
    'capture is the surface',
    image.width === ctx.surface[0] && image.height === ctx.surface[1],
    `${image.width}x${image.height}`,
  );
// Object equality with keys in any order.
const canonical = (value) =>
  value && typeof value === 'object' && !Array.isArray(value)
    ? `{${Object.keys(value)
        .sort()
        .map((key) => `${JSON.stringify(key)}:${canonical(value[key])}`)
        .join(',')}}`
    : JSON.stringify(value);
// The `tone` receipt equals `expect` on every key `expect` names.
function toneReceipt(ctx, name, expect) {
  const receipt = ctx.capabilities().tone;
  const wrong = Object.entries(expect)
    .filter(([key, want]) => canonical(receipt[key]) !== canonical(want))
    .map(
      ([key, want]) =>
        `${key}: expected ${JSON.stringify(want)}, receipt has ${JSON.stringify(receipt[key])}`,
    );
  return assertion(name, wrong.length === 0, wrong.length ? wrong.join('; ') : canonical(receipt));
}
const sameImage = (a, b) => ({
  ok: sameBytes(a, b),
  detail: sameBytes(a, b) ? `${a.width}x${a.height} identical` : 'the images differ',
});
async function draw(ctx, label) {
  await ctx.setScene(label);
  await ctx.prepareAndDraw();
  return ctx.capture(label);
}

async function unlit48(ctx) {
  const palette = ctx.data.palette;
  const allowed = new Set([...palette.map(pack), pack([0, 0, 0])]); // plus the default backdrop
  const assertions = [];
  for (const [label, hdr] of [
    ['', 'off'],
    ['hdr_auto', 'auto'],
  ]) {
    await ctx.setScene(label || 'unlit48');
    await ctx.prepareAndDraw();
    const image = await ctx.capture(label);
    const float = hdr === 'auto' && ctx.capabilities().render_pipeline.hdr_supported === true;
    const named = (text) => (label ? `${text} (${hdr})` : text);
    assertions.push(
      dimensions(ctx, image),
      fromResult(named('every 96×96 cell equals its palette byte'), cellsExact(image, palette, K)),
      fromResult(
        named('the colour set is the palette and the backdrop'),
        onlyColours(image, allowed),
      ),
      fromResult(named('every k×k block is uniform'), blocksUniform(image, [0, 0], K)),
      toneReceipt(ctx, named('the receipt reports palette_exact'), {
        tone_mapping: 'none',
        palette_exact: true,
        lut: null,
        accumulation: float ? 'rgba16float' : 'rgba8unorm_srgb',
      }),
    );
  }
  return assertions;
}

// The counterfactual: without the pixel block at 192×144 and hdr off the 8-bit linear
// target merges adjacent dark codes.
async function linearTargetControl(ctx) {
  const palette = ctx.data.palette;
  ctx.setCamera('control');
  await ctx.setScene('control');
  await ctx.prepareAndDraw();
  const image = await ctx.capture('');
  let differing = 0;
  let dark = 0;
  let darkDiffering = 0;
  palette.forEach((colour, index) => {
    const [x0, y0, width, height] = cellRect(index, 1);
    let cell = 0;
    for (let y = y0; y < y0 + height; y++)
      for (let x = x0; x < x0 + width; x++) {
        const got = rgb(image, x, y);
        if (got[0] !== colour[0] || got[1] !== colour[1] || got[2] !== colour[2]) cell++;
      }
    differing += cell;
    if (colour.every((value) => value <= 0x30)) {
      dark++;
      if (cell > 0) darkDiffering++;
    }
  });
  const total = image.width * image.height;
  return [
    dimensions(ctx, image),
    assertion(
      'the 8-bit linear target is not exact for the dark colours (counterfactual)',
      differing > 0 && darkDiffering === dark,
      `${differing} of ${total} pixels differ from the palette; ${darkDiffering} of ${dark} dark cells differ`,
    ),
    toneReceipt(ctx, 'the receipt does not claim exactness', {
      tone_mapping: 'none',
      palette_exact: false,
      accumulation: 'rgba8unorm',
    }),
  ];
}

// An identity strip changes nothing, and neither does a snap strip on its own palette.
async function identityLut(ctx) {
  importTexture(ctx, 'snap16');
  importTexture(ctx, 'snap32');
  importTexture(ctx, 'identity32');
  importTexture(ctx, 'grade16');
  const assertions = [];
  const plain = await draw(ctx, 'plain');
  for (const label of ['identity32_linear', 'snap16_nearest', 'snap32_nearest']) {
    const graded = await draw(ctx, label);
    assertions.push(
      fromResult(`${label} is byte-identical to no LUT on unlit48`, sameImage(plain, graded)),
    );
    const linear = label.endsWith('linear');
    assertions.push(
      toneReceipt(ctx, `${label}: the receipt reports palette_exact ${!linear}`, {
        palette_exact: !linear,
        lut: {
          size: label.includes('32') ? 32 : 16,
          filter: linear ? 'linear' : 'nearest',
          blend_mode: 'dither',
          blend_q: 0,
        },
      }),
    );
  }
  await ctx.resize([1080, 1920]);
  const plainFit = await draw(ctx, 'fit');
  const gradedFit = await draw(ctx, 'fit_identity32_linear');
  assertions.push(
    fromResult(
      'identity32_linear is byte-identical to no LUT on the 1080×1920 fit scene',
      sameImage(plainFit, gradedFit),
    ),
  );
  await ctx.resize([CELL * COLUMNS, CELL * ROWS]);
  ctx.setCamera('control');
  for (const [suffix, name] of [
    ['', 'the non-pixel composition path'],
    ['_fxaa', 'FXAA'],
  ]) {
    const without = await draw(ctx, `control${suffix}`);
    const graded = await draw(ctx, `control${suffix}_lut`);
    assertions.push(
      fromResult(
        `identity32_linear is byte-identical to no LUT on ${name}`,
        sameImage(without, graded),
      ),
    );
  }
  return assertions;
}

// The expected colour of internal pixel (x, y): LUT B when the Bayer value is below
// `steps`, else LUT A.
const crossfadeColour = (palette, graded, steps, x, y) => {
  const index = Math.floor(y / CELL) * COLUMNS + Math.floor(x / CELL);
  return BAYER[y % 4][x % 4] < steps ? graded[index] : palette[index];
};
const sameColour = (a, b) => a[0] === b[0] && a[1] === b[1] && a[2] === b[2];

async function ditherCrossfade(ctx) {
  importTexture(ctx, 'snap16');
  importTexture(ctx, 'grade16');
  const { palette, graded } = ctx.data;
  const allowed = new Set(palette.map(pack));
  const assertions = [
    assertion(
      'snap16 keeps the palette and grade16 maps each colour to another',
      graded.every((colour, index) => !sameColour(colour, palette[index])),
      'the fixture strips behave as generated',
    ),
  ];
  const counters = () => {
    const targets = ctx.capabilities().render_targets;
    return [targets.target_allocations, targets.pipeline_prepares];
  };
  let first = null;
  for (const [label, blend, mode] of [
    ['blend_0', 0, 'dither'],
    ['blend_half', 0.5, 'dither'],
    ['blend_1', 1, 'dither'],
    ['mix_half', 0.5, 'mix'],
  ]) {
    const image = await draw(ctx, label);
    const steps = Math.round(blend * 16);
    const internal = (x, y) => rgb(image, x * K, y * K);
    if (mode === 'dither') {
      let wrong = null;
      const second = new Array(palette.length).fill(0);
      for (let y = 0; y < CELL * ROWS; y++)
        for (let x = 0; x < CELL * COLUMNS; x++) {
          const index = Math.floor(y / CELL) * COLUMNS + Math.floor(x / CELL);
          const got = internal(x, y);
          if (sameColour(got, graded[index])) second[index]++;
          if (!wrong && !sameColour(got, crossfadeColour(palette, graded, steps, x, y)))
            wrong = `internal pixel (${x}, ${y}) is [${got}]`;
        }
      const share = (CELL * CELL * steps) / 16;
      assertions.push(
        assertion(
          `${label}: every pixel is the colour the Bayer pattern predicts`,
          wrong === null,
          wrong ?? `blend ${blend}, ${steps}/16`,
        ),
        fromResult(`${label}: every pixel is a palette colour`, onlyColours(image, allowed)),
        assertion(
          `${label}: B covers exactly ${steps}/16 of every cell`,
          second.every((count) => count === share),
          `${share} of ${CELL * CELL} internal pixels per cell`,
        ),
        fromResult(`${label}: every k×k block is uniform`, blocksUniform(image, [0, 0], K)),
        toneReceipt(ctx, `${label}: the receipt stays palette_exact`, {
          palette_exact: true,
          tone_mapping: 'none',
          lut: { size: 16, filter: 'nearest', blend_mode: 'dither', blend_q: steps / 16 },
        }),
      );
    } else {
      // Mixing encoded values: each cell is the mean of its two colours.
      let off = 0;
      palette.forEach((colour, index) => {
        const [x, y] = cellRect(index, K);
        const got = rgb(image, x + 1, y + 1);
        for (let channel = 0; channel < 3; channel++) {
          const mean = (colour[channel] + graded[index][channel]) / 2;
          off = Math.max(off, Math.ceil(Math.abs(got[channel] - mean)));
        }
      });
      const strangers = [...colourSet(image)].filter((colour) => !allowed.has(colour)).length;
      assertions.push(
        assertion(
          'mix_half: each cell is the mean of A and B within a byte',
          off <= 1,
          `largest deviation ${off}`,
        ),
        assertion(
          'mix_half: mixing leaves the palette',
          strangers > 0,
          `${strangers} colours outside the palette`,
        ),
        toneReceipt(ctx, 'mix_half: the receipt reports palette_exact false', {
          palette_exact: false,
          lut: { size: 16, filter: 'nearest', blend_mode: 'mix', blend_q: 0.5 },
        }),
      );
    }
    const now = counters();
    first ??= now;
    assertions.push(
      assertion(
        `${label}: editing the blend allocates no targets and compiles no pipeline`,
        now[0] === first[0] && now[1] === first[1] && first[1] > 0,
        `target_allocations ${now[0]} pipeline_prepares ${now[1]}`,
      ),
    );
  }
  return assertions;
}

export const cases = {
  'palette/unlit48': unlit48,
  'palette/unlit48_linear_target_control': linearTargetControl,
  'palette/identity_lut': identityLut,
  'palette/dither_crossfade': ditherCrossfade,
};
