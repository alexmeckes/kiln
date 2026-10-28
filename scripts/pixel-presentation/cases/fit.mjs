// Browser mirror of crates/engine_render/examples/pixel_presentation/cases/fit.rs.
// Scenes, surfaces and expected receipts come from fixture.json (ctx.scene, ctx.data);
// the assertions here are the same ones the native example runs.
import {
  assertion,
  barsEqual,
  blocksUniform,
  colourSet,
  crop,
  fromResult,
  matches,
  pack,
  regionIs,
  sameBytes,
} from '../helpers.mjs';

const BACKDROP = [14, 11, 22]; // [0.055, 0.043, 0.086] as sRGB bytes
const MIB = 1024 * 1024;

const receiptMatches = (ctx, expect) => {
  const receipt = ctx.capabilities().pixel;
  const wrong = Object.entries(expect)
    .filter(([key, want]) => !matches(receipt[key], want))
    .map(
      ([key, want]) =>
        `${key}: expected ${JSON.stringify(want)}, receipt has ${JSON.stringify(receipt[key])}`,
    );
  return assertion(
    'receipt reports the fit',
    wrong.length === 0 && receipt.active === true,
    wrong.length ? wrong.join('; ') : JSON.stringify(receipt),
  );
};
// Pixel mode composes in the pass that writes the surface, plus one for pixel views and
// one for rect views when the configuration has them.
const compositionPasses = (ctx, expected) => {
  const passes = ctx.capabilities().render_pipeline.composition_pass_count;
  return assertion(
    'pixel mode composes straight to the surface',
    passes === expected,
    `${passes} composition passes, expected ${expected}`,
  );
};
const dimensions = (ctx, image) =>
  assertion(
    'capture is the surface',
    image.width === ctx.surface[0] && image.height === ctx.surface[1],
    `${image.width}x${image.height}`,
  );
const realPicture = (image) => {
  const colours = colourSet(image).size;
  return assertion('image shows the scene', colours >= 6, `${colours} colours`);
};
// Pixel mode allocates no full-surface composition target.
const budget = (ctx) => {
  const bytes = ctx.capabilities().pixel.target_bytes ?? Infinity;
  const composition = ctx.surface[0] * ctx.surface[1] * 4;
  return assertion(
    'no full-surface composition target',
    bytes < Math.max(composition, 8 * MIB) && bytes < 8 * MIB,
    `${bytes} bytes of targets, a ${composition}-byte composition target would exceed them`,
  );
};
const inside = (image, rect) => colourSet(crop(image, rect));
const hasBackdrop = (colours) => colours.has(pack(BACKDROP));

// Draw the case's own scene and run the checks every nearest ×k case shares.
async function standard(ctx, expect) {
  await ctx.prepareAndDraw();
  const image = await ctx.capture('');
  return [
    [
      dimensions(ctx, image),
      receiptMatches(ctx, expect),
      fromResult('every k×k block is uniform', blocksUniform(image, expect.origin, expect.k)),
      realPicture(image),
      budget(ctx),
    ],
    image,
  ];
}
const bars = (image, left, right) => [
  fromResult('left bar is exactly the backdrop', barsEqual(image, left, BACKDROP)),
  fromResult('right bar is exactly the backdrop', barsEqual(image, right, BACKDROP)),
];

// The mirror's red box (R well above B) and blue wall (B well above R).
const viewRed = (c) => c[0] > c[2] + 40;
const viewBlue = (c) => c[2] > c[0] + 100;

// Draw the same pipeline without the mirror view and require every pixel outside
// `rect` to match `image`: the view changes only its own cells.
async function outsideUntouched(ctx, image, rect) {
  await ctx.setScene('without_view');
  await ctx.prepareAndDraw();
  const bare = await ctx.capture('without_view');
  let differing = null;
  for (let y = 0; y < image.height && !differing; y++)
    for (let x = 0; x < image.width; x++) {
      const within = x >= rect[0] && x < rect[0] + rect[2] && y >= rect[1] && y < rect[1] + rect[3];
      if (within) continue;
      const at = (y * image.width + x) * 4;
      if ([0, 1, 2].some((c) => image.data[at + c] !== bare.data[at + c])) {
        differing = [x, y];
        break;
      }
    }
  return assertion(
    'pixels outside the view equal the render without it',
    differing === null,
    differing ? `pixel (${differing[0]}, ${differing[1]}) differs` : `outside [${rect}]`,
  );
}

export const cases = {
  'fit/k4_1080x1920': async (ctx) => {
    const [assertions] = await standard(ctx, ctx.data.expect);
    assertions.push(compositionPasses(ctx, 1));
    return assertions;
  },
  'fit/k2_540x960': async (ctx) => (await standard(ctx, ctx.data.expect))[0],
  // 1000×1800: k = 3, 334×600; the ceil rounding crops one pixel on each side.
  'fit/crop_1000x1800': async (ctx) => {
    const [assertions, image] = await standard(ctx, ctx.data.expect);
    const edge = (x, y) =>
      pack([
        image.data[(y * image.width + x) * 4],
        image.data[(y * image.width + x) * 4 + 1],
        image.data[(y * image.width + x) * 4 + 2],
      ]);
    let cropped = true;
    for (let y = 0; y < image.height; y++)
      cropped &&=
        ((edge(0, y) === edge(1, y) && edge(2, y) !== edge(1, y)) || edge(2, y) === edge(1, y)) &&
        edge(998, y) === edge(999, y);
    assertions.push(
      assertion(
        'a cropped block shows two of its three pixels',
        cropped,
        'columns 0-1 and 998-999 are single texels',
      ),
    );
    return assertions;
  },
  'fit/clamped_1920x1080': async (ctx) => {
    const [assertions, image] = await standard(ctx, ctx.data.expect);
    assertions.push(...bars(image, [0, 0, 540, 1080], [1380, 0, 540, 1080]));
    const colours = inside(image, [540, 0, 840, 1080]);
    assertions.push(
      assertion(
        'the image inside the bars never uses the backdrop colour',
        !hasBackdrop(colours) && colours.size >= 6,
        `${colours.size} colours`,
      ),
    );
    return assertions;
  },
  'fit/below_minimum_200x300': async (ctx) => {
    await ctx.prepareAndDraw();
    const image = await ctx.capture('');
    const assertions = [dimensions(ctx, image), receiptMatches(ctx, ctx.data.expect), budget(ctx)];
    assertions.push(...bars(image, [0, 0, 25, 300], [175, 0, 25, 300]));
    const colours = inside(image, [25, 0, 150, 300]);
    assertions.push(
      assertion(
        'the scaled-down image fills the letterbox',
        !hasBackdrop(colours) && colours.size >= 6,
        `${colours.size} colours`,
      ),
    );
    return assertions;
  },
  // Scale 2 is the integer scale, where the filter must reproduce the nearest image.
  'fit/sharp_clamped_1920x1080': async (ctx) => {
    await ctx.prepareAndDraw();
    const sharp = await ctx.capture('');
    const assertions = [dimensions(ctx, sharp), receiptMatches(ctx, ctx.data.expect)];
    assertions.push(...bars(sharp, [0, 0, 540, 1080], [1380, 0, 540, 1080]));
    await ctx.setScene('letterbox');
    await ctx.prepareAndDraw();
    const nearest = await ctx.capture('letterbox');
    assertions.push(
      assertion(
        'at an integer scale the filter reproduces the nearest image byte for byte',
        sameBytes(sharp, nearest),
        'sharp-bilinear equals letterbox',
      ),
    );
    return assertions;
  },
  'fit/sharp_odd_1921x1081': async (ctx) => {
    await ctx.prepareAndDraw();
    const image = await ctx.capture('');
    const assertions = [dimensions(ctx, image), receiptMatches(ctx, ctx.data.expect), budget(ctx)];
    // The image spans x in [540.9, 1380.1): pixels 540 and 1380 centre outside it.
    assertions.push(...bars(image, [0, 0, 541, 1081], [1380, 0, 541, 1081]));
    const colours = inside(image, [542, 0, 838, 1081]);
    assertions.push(
      assertion(
        'the image fills the span between the bars',
        !hasBackdrop(colours) && colours.size >= 6,
        `${colours.size} colours`,
      ),
    );
    return assertions;
  },
  // The view covers surface pixels [32, 416) at k = 4 with the colour change at x = 224.
  'fit/pixel_view_1080x1920': async (ctx) => {
    const [assertions, image] = await standard(ctx, ctx.data.expect);
    assertions.push(
      fromResult('red half fills its exact cells', regionIs(image, [32, 32, 192, 384], viewRed)),
    );
    assertions.push(
      fromResult('blue half fills its exact cells', regionIs(image, [224, 32, 192, 384], viewBlue)),
    );
    assertions.push(compositionPasses(ctx, 2));
    assertions.push(await outsideUntouched(ctx, image, [32, 32, 384, 384]));
    return assertions;
  },
  // A rect view keeps today's behaviour in pixel mode: drawn over the composed surface.
  'fit/rect_view_540x960': async (ctx) => {
    await ctx.prepareAndDraw();
    const image = await ctx.capture('');
    return [
      dimensions(ctx, image),
      receiptMatches(ctx, ctx.data.expect),
      fromResult(
        "the view's red half fills the left of its rectangle",
        regionIs(image, [274, 4, 124, 232], viewRed),
      ),
      fromResult(
        "the view's blue half fills the right of its rectangle",
        regionIs(image, [412, 4, 124, 232], viewBlue),
      ),
      await outsideUntouched(ctx, image, [270, 0, 270, 240]),
    ];
  },
  // Overscan renders extra rows and columns and must not change what is visible.
  'fit/overscan_0_1_4': async (ctx) => {
    const assertions = [];
    const images = [];
    const bytes = [];
    for (const overscan of [0, 1, 4]) {
      const label = `overscan${overscan}`;
      await ctx.setScene(label);
      await ctx.prepareAndDraw();
      const image = await ctx.capture(label);
      const receipt = ctx.capabilities().pixel;
      assertions.push(
        assertion(
          `overscan ${overscan}: receipt`,
          receipt.overscan === overscan &&
            receipt.k === 4 &&
            matches(receipt.internal, [270, 480]) &&
            matches(receipt.origin, [0, 0]),
          JSON.stringify(receipt),
        ),
        fromResult(
          `overscan ${overscan}: every 4×4 block is uniform`,
          blocksUniform(image, [0, 0], 4),
        ),
      );
      bytes.push(receipt.target_bytes ?? 0);
      images.push(image);
    }
    assertions.push(
      assertion(
        'the visible image does not depend on the overscan',
        sameBytes(images[0], images[1]) && sameBytes(images[1], images[2]),
        'overscan 0, 1 and 4 are byte-identical',
      ),
      assertion(
        'targets grow with the overscan',
        bytes[0] < bytes[1] && bytes[1] < bytes[2],
        JSON.stringify(bytes),
      ),
    );
    return assertions;
  },
  // Resizing the surface refits the prepared internal image: k = 4 to k = 2.
  'fit/resize_k4_to_k2': async (ctx) => {
    const [assertions, before] = await standard(ctx, ctx.data.expect);
    const allocations = ctx.capabilities().render_targets.target_allocations;
    await ctx.resize([540, 960]);
    await ctx.prepareAndDraw();
    const after = await ctx.capture('resized');
    assertions.push(
      dimensions(ctx, after),
      receiptMatches(ctx, ctx.data.expect_resized),
      fromResult('resized: every 2×2 block is uniform', blocksUniform(after, [0, 0], 2)),
    );
    let samePicture = true;
    const at = (image, x, y) => (y * image.width + x) * 4;
    for (let y = 0; y < 480 && samePicture; y++)
      for (let x = 0; x < 270; x++) {
        const a = at(before, x * 4, y * 4);
        const b = at(after, x * 2, y * 2);
        if ([0, 1, 2].some((c) => before.data[a + c] !== after.data[b + c])) {
          samePicture = false;
          break;
        }
      }
    assertions.push(
      assertion(
        'the internal image is unchanged by the resize',
        samePicture,
        'texel colours match at both scales',
      ),
      assertion(
        'a resize reallocates the prepared targets',
        ctx.capabilities().render_targets.target_allocations > allocations,
        String(allocations),
      ),
    );
    return assertions;
  },
  // Default HDR selection with bloom on: compose is unchanged; bloom is active exactly
  // when HDR is.
  'fit/hdr_bloom_1080x1920': async (ctx) => {
    const [assertions] = await standard(ctx, ctx.data.expect);
    const pipeline = ctx.capabilities().render_pipeline;
    assertions.push(
      assertion(
        'bloom is active exactly when HDR is',
        pipeline.bloom_active === pipeline.hdr_active && pipeline.post.bloom.enabled === true,
        `hdr_active ${pipeline.hdr_active}, bloom_active ${pipeline.bloom_active}`,
      ),
    );
    return assertions;
  },
  // A perspective camera renders at the internal size with nearest compose.
  'fit/perspective_1080x1920': async (ctx) => {
    ctx.setCamera('perspective');
    return (await standard(ctx, ctx.data.expect))[0];
  },
};
