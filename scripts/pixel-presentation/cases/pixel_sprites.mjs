// Browser mirror of crates/engine_render/examples/pixel_presentation/cases/pixel_sprites.rs.
// Scenes and cameras come from fixture.json; the assertions are the native ones except
// those that read the internal image (native only): the composed surface stands in for
// it, one internal pixel being a 4×4 block, so every count scales by K × K and every
// extent by K. The atlas is the texture admitted as `sprites`.
import { assertion, blocksUniform, rgb } from '../helpers.mjs';

const K = 4;
const SWEEP = 11;
const MAGENTA = [255, 0, 255];
const OUTLINE = [255, 255, 0];
const TOLERANCE = 2;
const close = (a, b) => a.every((value, i) => Math.abs(value - b[i]) <= TOLERANCE);
const isClear = (colour) => colour[0] === 0 && colour[1] === 0 && colour[2] === 0;
const hexBytes = (hex) => Uint8Array.from(hex.match(/../g), (byte) => parseInt(byte, 16));
// Admit the atlas the native case recorded under `sprites`, as ctx.import_texture does there.
const withAtlas = (run) => (ctx) => {
  const { id, hex } = ctx.data['texture:sprites'];
  ctx.renderer.import_texture(id, hexBytes(hex));
  return run(ctx);
};
const draw = async (ctx, label = '') => {
  await ctx.prepareAndDraw();
  return ctx.capture(label);
};
const verdict = (name, failures, detail) =>
  assertion(
    name,
    failures.length === 0,
    failures.length === 0 ? detail : failures.slice(0, 4).join('; '),
  );

// Bounding box [x0, y0, x1, y1] and count of the composed pixels `wanted` accepts.
function find(image, wanted) {
  let bounds = null;
  let count = 0;
  for (let y = 0; y < image.height; y++)
    for (let x = 0; x < image.width; x++)
      if (wanted(rgb(image, x, y))) {
        count++;
        bounds = bounds
          ? [
              Math.min(bounds[0], x),
              Math.min(bounds[1], y),
              Math.max(bounds[2], x),
              Math.max(bounds[3], y),
            ]
          : [x, y, x, y];
      }
  return { bounds, count };
}

// The sprite covers exactly frame w × h internal pixels: w·K by h·K composed pixels.
function frameOk(image, [w, h]) {
  const { bounds, count } = find(image, (colour) => !isClear(colour));
  if (!bounds) return 'the sprite is not drawn';
  const width = bounds[2] - bounds[0] + 1;
  const height = bounds[3] - bounds[1] + 1;
  if (count !== w * h * K * K || width !== w * K || height !== h * K)
    return `${count} sprite pixels in a ${width}x${height} box, expected ${w * K}x${h * K}`;
  return null;
}

async function exact(ctx, size) {
  const failures = [];
  const blocks = [];
  for (let column = 0; column < SWEEP; column++)
    for (let row = 0; row < SWEEP; row++) {
      const label = `sweep${String(column).padStart(2, '0')}${String(row).padStart(2, '0')}`;
      ctx.setCamera(label);
      const image = await draw(ctx);
      const problem = frameOk(image, size);
      if (problem) failures.push(`(${column},${row}): ${problem}`);
      const uniform = blocksUniform(image, [0, 0], K);
      if (!uniform.ok) blocks.push(`(${column},${row}): ${uniform.detail}`);
    }
  ctx.setCamera('pivot-sweep');
  const pivots = [];
  for (let column = 0; column < SWEEP; column++)
    for (let row = 0; row < SWEEP; row++) {
      await ctx.setScene(`pivot${String(column).padStart(2, '0')}${String(row).padStart(2, '0')}`);
      const problem = frameOk(await draw(ctx), size);
      if (problem) pivots.push(`pivot (${column},${row}): ${problem}`);
    }
  const receipt = ctx.capabilities().pixel_sprites;
  return [
    verdict(
      'the frame covers exactly its internal pixels',
      failures,
      `${SWEEP * SWEEP} camera positions`,
    ),
    verdict('the composed image keeps whole k-pixel blocks', blocks, `${SWEEP * SWEEP} images`),
    verdict('the frame stays exact as the pivot sweeps a texel', pivots, `${SWEEP * SWEEP} pivots`),
    assertion(
      'the receipt counts one snapped camera-plane cutout pixel sprite',
      receipt.sprites === 1 &&
        receipt.camera_plane === 1 &&
        receipt.cutout === 1 &&
        receipt.pixel_scale === 'active' &&
        receipt.snapped === 1,
      JSON.stringify(receipt),
    ),
  ];
}

const magentaCount = async (ctx, label) => {
  await ctx.setScene(label);
  return find(await draw(ctx), (colour) => close(colour, MAGENTA)).count / (K * K);
};

export const cases = {
  'pixel_sprites/exact_16x24': withAtlas((ctx) => exact(ctx, [16, 24])),
  'pixel_sprites/exact_15x23': withAtlas((ctx) => exact(ctx, [15, 23])),

  // A camera-plane sprite has one depth; a tilted one spans both sides of the wall's face.
  'pixel_sprites/occlusion_pivot': withAtlas(async (ctx) => {
    ctx.setCamera('face_on');
    const alone = await magentaCount(ctx, 'plane:alone');
    const behind = await magentaCount(ctx, 'plane:behind');
    const front = await magentaCount(ctx, 'plane:front');
    const failures = [];
    for (const side of ['front', 'behind']) {
      const control = await magentaCount(ctx, `tilt:${side}:alone`);
      const quad = await magentaCount(ctx, `tilt:${side}:quad`);
      const pivot = await magentaCount(ctx, `tilt:${side}:pivot`);
      const expected = ctx.data.tilt_counts[side];
      if (control !== expected.control || quad !== expected.quad || pivot !== expected.pivot)
        failures.push(`${side}: ${control}/${quad}/${pivot}, native ${JSON.stringify(expected)}`);
    }
    return [
      assertion(
        'a camera-plane sprite is wholly visible before a wall behind it and hidden by one in front',
        alone === 384 && behind === 384 && front === 0,
        `alone ${alone}, wall behind ${behind}, wall in front ${front}`,
      ),
      verdict(
        'a tilted sprite follows quad and pivot depth as native does',
        failures,
        JSON.stringify(ctx.data.tilt_counts),
      ),
    ];
  }),

  // The outline is the one-pixel square-kernel ring around the 14 × 22 opaque texels.
  'pixel_sprites/cutout_outline': withAtlas(async (ctx) => {
    ctx.setCamera('outline');
    await ctx.setScene('on');
    const on = await draw(ctx);
    await ctx.setScene('off');
    const off = await draw(ctx);
    const ring = find(on, (colour) => close(colour, OUTLINE)).count / (K * K);
    const leaked = find(off, (colour) => close(colour, OUTLINE)).count;
    let differing = 0;
    for (let y = 0; y < on.height; y++)
      for (let x = 0; x < on.width; x++) {
        const a = rgb(on, x, y);
        const b = rgb(off, x, y);
        if (!(a[0] === b[0] && a[1] === b[1] && a[2] === b[2]) && !close(a, OUTLINE)) differing++;
      }
    return [
      assertion(
        "a cutout sprite's outline is the 76-pixel ring of its alpha",
        ring === 76,
        `${ring} outline pixels`,
      ),
      assertion(
        'outline_ids false draws no outline and changes nothing else',
        leaked === 0 && differing === 0,
        `${leaked} outline pixels, ${differing} pixels differ`,
      ),
    ];
  }),

  'pixel_sprites/pick_rect': withAtlas(async (ctx) => {
    const target = 'e9100000-0000-4000-8000-000000000001';
    const failures = [];
    let probes = 0;
    for (const rx of [-0.4, 0, 0.4])
      for (const ry of [-0.4, 0, 0.4]) {
        ctx.setCamera(`pick${rx}_${ry}`);
        const image = await draw(ctx);
        const { bounds } = find(image, (colour) => close(colour, MAGENTA));
        if (!bounds) {
          failures.push(`(${rx},${ry}): the sprite is not displayed`);
          continue;
        }
        const [x0, y0, x1, y1] = bounds;
        const half = K / 2;
        const cx = Math.floor((x0 + x1) / 2);
        const cy = Math.floor((y0 + y1) / 2);
        const inside = [
          [cx, cy],
          [x0 + half, y0 + half],
          [x1 - half, y0 + half],
          [x0 + half, y1 - half],
          [x1 - half, y1 - half],
        ];
        const outside = [
          [x0 - half - 1, cy],
          [x1 + half + 1, cy],
          [cx, y0 - half - 1],
          [cx, y1 + half + 1],
        ];
        for (const [points, hit] of [
          [inside, true],
          [outside, false],
        ])
          for (const [x, y] of points) {
            probes++;
            const picked = ctx.renderer.pick(
              ctx.simulation,
              (x + 0.5) / ctx.surface[0],
              (y + 0.5) / ctx.surface[1],
            );
            if ((picked === target) !== hit)
              failures.push(
                `residual (${rx},${ry}) pixel (${x},${y}): picked '${picked}', hit expected ${hit}`,
              );
          }
      }
    return [
      verdict(
        'the drawn rectangle picks inside and not just outside',
        failures,
        `9 residuals, ${probes} picks`,
      ),
    ];
  }),

  'pixel_sprites/default_unchanged': withAtlas(async (ctx) => {
    ctx.setCamera('default');
    const plain = await draw(ctx);
    const receipt = ctx.capabilities().pixel_sprites;
    await ctx.setScene('explicit');
    const explicit = await draw(ctx);
    let same = plain.width === explicit.width && plain.height === explicit.height;
    for (let i = 0; same && i < plain.data.length; i++) same = plain.data[i] === explicit.data[i];
    return [
      assertion(
        'a sprite with every default spelled out draws the same pixels',
        same,
        'default and explicit-default',
      ),
      assertion(
        'default sprites are not pixel sprites',
        receipt.sprites === 0 && receipt.snapped === 0 && receipt.pixel_scale === 'inactive',
        JSON.stringify(receipt),
      ),
    ];
  }),
};
