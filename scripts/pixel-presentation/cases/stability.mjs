// Browser mirror of crates/engine_render/examples/pixel_presentation/cases/stability.rs.
// Scenes, cameras and expected shifts come from fixture.json (ctx.data); the assertions
// are the same ones the native example runs, except those that read the internal image
// (native only): here the composed surface stands in for it, one internal texel being a
// 4×4 block, and every expected shift scales by the fit's k.
import { assertion, rgb, sameBytes, shiftBetween } from '../helpers.mjs';

const K = 4;
const FRAMES = 26;
const TICKS = 40;
const unallocated = (receipt) =>
  receipt.directional_allocated === false &&
  receipt.local_atlas_allocated === false &&
  receipt.shadow_bytes === 0;
const draw = async (ctx, label = '') => {
  await ctx.prepareAndDraw();
  return ctx.capture(label);
};
const shiftOrNone = (a, b) => shiftBetween(a, b) ?? [1e9, 1e9];
const sameShifts = (a, b) =>
  a.length === b.length && a.every((s, i) => s[0] === b[i][0] && s[1] === b[i][1]);

// Left and top edge of the pixels of `colour`, sampled on the 4×4 blocks.
function bounds(image, colour) {
  let found = null;
  for (let y = 0; y < image.height; y += K)
    for (let x = 0; x < image.width; x += K) {
      const at = (y * image.width + x) * 4;
      if (
        image.data[at] === colour[0] &&
        image.data[at + 1] === colour[1] &&
        image.data[at + 2] === colour[2]
      )
        found = found ? [Math.min(found[0], x), Math.min(found[1], y)] : [x, y];
    }
  return found;
}

async function drive(ctx, snap) {
  const tag = snap ? 'snap' : 'plain';
  const shifts = [];
  const offsets = [];
  let missing = false;
  let previous = null;
  for (let tick = 0; tick <= TICKS; tick++) {
    await ctx.setScene(`cart:${tag}:${String(tick).padStart(2, '0')}`);
    const image = await draw(
      ctx,
      tick === 0 ? `${tag}-first` : tick === TICKS ? `${tag}-last` : '',
    );
    const [root, green, blue] = [
      [255, 0, 0],
      [0, 255, 0],
      [0, 0, 255],
    ].map((colour) => bounds(image, colour));
    if (root && green && blue)
      offsets.push([green[0] - root[0], green[1] - root[1], blue[0] - root[0], blue[1] - root[1]]);
    else missing = true;
    if (previous) shifts.push(shiftOrNone(previous, image));
    previous = image;
  }
  return { shifts, offsets, missing };
}

// Counts of red, blue and clear pixels in the 264×480 region, sampled at block centres.
function counts(image, region) {
  const result = [0, 0, 0];
  for (let y = 0; y < region[1]; y++)
    for (let x = 0; x < region[0]; x++) {
      const [r, , b] = rgb(image, x * K + 2, y * K + 2);
      result[r > 128 ? 0 : b > 128 ? 1 : 2]++;
    }
  return result;
}

async function sweep(ctx, authored) {
  const tag = authored ? 'authored' : 'refit';
  const composed = [];
  let previous = null;
  for (let frame = 0; frame < FRAMES; frame++) {
    await ctx.setScene(`shadow:${tag}:${String(frame).padStart(2, '0')}`);
    ctx.setCamera(`sweep${String(frame).padStart(2, '0')}`);
    const image = await draw(ctx, '');
    if (previous) composed.push(shiftOrNone(previous, image));
    previous = image;
  }
  return composed;
}

export const cases = {
  // A cart moves 0.1 texel per tick: whole texels only, and the wheels never separate.
  'stability/cart_whole_texels': async (ctx) => {
    const { expected } = ctx.data.cart;
    const snapped = await drive(ctx, true);
    const plain = await drive(ctx, false);
    const scaled = expected.map(([x, y]) => [x * K, y * K]);
    const whole = (shifts) => shifts.every((s) => s[1] === 0 && s[0] >= 0 && s[0] <= K);
    const constant = (offsets) =>
      offsets.every((o) => o.every((value, i) => value === offsets[0][i]));
    await ctx.setScene('orphan');
    const orphan = await draw(ctx, '');
    const receipt = ctx.capabilities().stability;
    await ctx.setScene('orphan-plain');
    const plainOrphan = await draw(ctx, '');
    return [
      assertion(
        'each composed frame repeats or moves exactly one texel (k pixels)',
        sameShifts(snapped.shifts, scaled) && whole(snapped.shifts),
        JSON.stringify(snapped.shifts),
      ),
      assertion(
        'the cart and its wheels never separate',
        !snapped.missing && constant(snapped.offsets),
        JSON.stringify(snapped.offsets[0]),
      ),
      assertion(
        'counterfactual: without pixel_snap the motion is not a whole shift',
        plain.missing || !whole(plain.shifts) || !constant(plain.offsets),
        JSON.stringify(plain.shifts.slice(0, 8)),
      ),
      assertion(
        'a member whose group root is missing draws unsnapped and is counted once',
        receipt.snap_groups_missing === 1 &&
          receipt.snap_entities === 0 &&
          receipt.pixel_snap === 'active' &&
          sameBytes(orphan, plainOrphan),
        JSON.stringify(receipt),
      ),
    ];
  },
  // The pan sweep under authored shadows moves whole texels; without the block, a moving
  // box off screen re-fits the light box and breaks the pattern.
  'stability/shadows_follow_image': async (ctx) => {
    const expected = ctx.data.sweep.expected_composed;
    const authored = await sweep(ctx, true);
    const receipt = ctx.capabilities().shadows;
    const refit = await sweep(ctx, false);
    const refitExact = sameShifts(refit, expected);
    return [
      assertion(
        'authored shadows: the composed image moves round(k·δ) surface pixels',
        sameShifts(authored, expected),
        JSON.stringify(authored),
      ),
      assertion(
        'authored shadows: the receipt reports the box and a 1024 map',
        receipt.mode === 'authored' &&
          receipt.map_size === 1024 &&
          receipt.shadow_bytes === 1024 * 1024 * 4,
        JSON.stringify(receipt),
      ),
      assertion(
        'refit receipt reports the refit',
        ctx.capabilities().shadows.mode === 'refit',
        JSON.stringify(ctx.capabilities().shadows),
      ),
      assertion(
        refitExact
          ? 'counterfactual skipped: the refit sweep also shifts exactly'
          : 'counterfactual: without the block the refit sweep is not a whole shift',
        true,
        refitExact
          ? JSON.stringify(refit)
          : `${refit.filter((s, i) => !sameShifts([s], [expected[i]])).length} frames break the pattern`,
      ),
    ];
  },
  // Coverage 100/50/0%, fade -1 draws nothing, the A/B pair covers once, the pair's shadow
  // equals an opaque quad's.
  'stability/dither_coverage': async (ctx) => {
    const { region, singles, pair } = ctx.data.coverage;
    const total = region[0] * region[1];
    const assertions = [];
    for (const [fade, expected] of singles) {
      await ctx.setScene(`fade${fade}`);
      const image = await draw(ctx, fade === -1 ? 'fade-minus-one' : '');
      const [red] = counts(image, region);
      assertions.push(
        assertion(
          `fade ${fade} covers ${(expected * 100) / total}% of the quad`,
          red === expected,
          `${red} of ${total}`,
        ),
      );
    }
    await ctx.setScene('pair');
    const image = await draw(ctx, 'pair');
    const measured = counts(image, region);
    assertions.push(
      assertion(
        'A at 0.25 and B at -0.75 cover every overlap pixel exactly once',
        sameShifts([measured], [pair]) && measured[2] === 0,
        `${measured} of ${total}`,
      ),
    );
    const shadows = [];
    await ctx.setCamera('shadow-pair');
    for (const label of ['opaque', 'halves', 'half-only']) {
      await ctx.setScene(`shadow-${label}`);
      shadows.push(await draw(ctx, ''));
    }
    assertions.push(
      assertion(
        "the shadow cast by the A/B pair equals the opaque quad's, and A alone differs",
        sameBytes(shadows[0], shadows[1]) && !sameBytes(shadows[0], shadows[2]),
        '',
      ),
    );
    return assertions;
  },
  // No shadow map exists until a frame needs one.
  'stability/lazy_shadows': async (ctx) => {
    const assertions = [
      assertion(
        'the renderer before any draw allocates no shadow map',
        unallocated(ctx.capabilities().shadows),
        JSON.stringify(ctx.capabilities().shadows),
      ),
    ];
    ctx.setCamera('lazy');
    await ctx.setScene('shadows-off');
    await ctx.prepareAndDraw();
    assertions.push(
      assertion(
        'a scene with shadows: false reports both maps unallocated and zero bytes',
        unallocated(ctx.capabilities().shadows),
        JSON.stringify(ctx.capabilities().shadows),
      ),
    );
    await ctx.setScene('refit');
    await ctx.prepareAndDraw();
    const refit = ctx.capabilities().shadows;
    const size = refit.map_size;
    assertions.push(
      assertion(
        'the first frame with a caster allocates the directional map only',
        refit.directional_allocated === true &&
          refit.local_atlas_allocated === false &&
          refit.shadow_bytes === size * size * 4 &&
          refit.mode === 'refit',
        JSON.stringify(refit),
      ),
    );
    await ctx.setScene('authored');
    await ctx.prepareAndDraw();
    const authored = ctx.capabilities().shadows;
    assertions.push(
      assertion(
        'an authored map_size 1024 allocates a 4 MiB directional map',
        authored.mode === 'authored' &&
          authored.map_size === 1024 &&
          authored.shadow_bytes === 1024 * 1024 * 4,
        JSON.stringify(authored),
      ),
    );
    await ctx.setScene('local');
    await ctx.prepareAndDraw();
    const capabilities = ctx.capabilities();
    const atlas = capabilities.shadows.local_atlas_size;
    assertions.push(
      assertion(
        'a local-light plan with faces allocates the atlas, and allocation_bytes includes the maps',
        capabilities.shadows.local_atlas_allocated === true &&
          capabilities.shadows.shadow_bytes === 1024 * 1024 * 4 + atlas * atlas * 4 &&
          capabilities.render_targets.allocation_bytes >= capabilities.shadows.shadow_bytes,
        JSON.stringify(capabilities.shadows),
      ),
    );
    return assertions;
  },
};
