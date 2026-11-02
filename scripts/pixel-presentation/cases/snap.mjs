// Browser mirror of crates/engine_render/examples/pixel_presentation/cases/snap.rs.
// Cameras, scenes and expected shifts come from fixture.json (ctx.data); the assertions
// are the same ones the native example runs, except those that read the internal image
// (native only). Picks go through the real Wasm renderer.
import { assertion, blocksUniform, fromResult, matches, rgb, shiftBetween } from '../helpers.mjs';

const K = 4;
const FRAMES = 26;
const RESIDUALS = [-0.4, 0, 0.4];
const same = (a, b) => a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
const unchanged = (ctx, before, what) =>
  assertion(
    'simulation state unchanged',
    ctx.simulation.checkpoint_json() === before,
    `${what}: ${before.length} bytes`,
  );
const draw = async (ctx, label = '') => {
  await ctx.prepareAndDraw();
  return ctx.capture(label);
};
const mapping = (ctx) => JSON.parse(ctx.renderer.viewport_mapping_json());
const receipt = (ctx) => ctx.capabilities().pixel;
const pickAt = (ctx, [x, y]) =>
  ctx.renderer.pick(ctx.simulation, (x + 0.5) / ctx.surface[0], (y + 0.5) / ctx.surface[1]);

// The sphere discs as displayed: colour at the projected centre.
function discs(ctx, image) {
  const { ids, centres, backdrop } = ctx.data.spheres;
  const projected = JSON.parse(ctx.renderer.project_world_points(JSON.stringify(centres)));
  const result = projected.map((point, index) => {
    if (!point) throw new Error(`sphere ${index} does not project`);
    const centre = [Math.floor(point[0] * ctx.surface[0]), Math.floor(point[1] * ctx.surface[1])];
    if (centre[0] < 0 || centre[1] < 0 || centre[0] >= image.width || centre[1] >= image.height)
      throw new Error(`sphere ${index} projects outside the surface: ${centre}`);
    return {
      id: ids[index],
      centre,
      projected: [point[0], point[1]],
      colour: rgb(image, centre[0], centre[1]),
    };
  });
  const distinct = new Set(result.map((disc) => disc.colour.join()));
  if (distinct.size !== result.length || distinct.has(backdrop.join()))
    throw new Error(`the sphere centres do not show three distinct colours`);
  return result;
}
const displayed = (image, list, [x, y]) => {
  if (x < 0 || y < 0 || x >= image.width || y >= image.height) return '(outside)';
  return list.find((disc) => same(disc.colour, rgb(image, x, y)))?.id ?? '';
};
// The last pixel of `colour` walking from `from` along `step`.
function edge(image, from, step, colour) {
  let at = from;
  for (;;) {
    const next = [at[0] + step[0], at[1] + step[1]];
    if (
      next[0] < 0 ||
      next[1] < 0 ||
      next[0] >= image.width ||
      next[1] >= image.height ||
      !same(rgb(image, next[0], next[1]), colour)
    )
      return at;
    at = next;
  }
}
// Inside the displayed edge picks the disc; just outside picks what is displayed there.
function probePicks(ctx, image, list, margin) {
  const failures = [];
  let count = 0;
  list.forEach((disc, index) => {
    for (const [name, step] of [
      ['left', [-1, 0]],
      ['right', [1, 0]],
      ['top', [0, -1]],
    ]) {
      const boundary = edge(image, disc.centre, step, disc.colour);
      const inside = [boundary[0] - step[0] * margin, boundary[1] - step[1] * margin];
      const outside = [
        boundary[0] + step[0] * margin + step[0],
        boundary[1] + step[1] * margin + step[1],
      ];
      const [hitIn, hitOut] = [pickAt(ctx, inside), pickAt(ctx, outside)];
      const wantOut = displayed(image, list, outside);
      count += 2;
      if (hitIn !== disc.id)
        failures.push(`disc ${index} ${name}: inside ${inside} picked '${hitIn}'`);
      if (wantOut !== '(outside)' && hitOut !== wantOut)
        failures.push(
          `disc ${index} ${name}: outside ${outside} picked '${hitOut}', displayed '${wantOut}'`,
        );
    }
  });
  return { failures, count };
}
const verdict = (name, failures, ok) =>
  assertion(name, failures.length === 0, failures.length ? failures.join('; ') : ok);

async function runSweep(ctx, compensate) {
  const expected = ctx.data[`sweep:${compensate ? 'compensated' : 'uncompensated'}`];
  const composed = [];
  const out = { snapped: true, blocks: { ok: true, detail: '' } };
  let previous = null;
  for (let frame = 0; frame < FRAMES; frame++) {
    ctx.setCamera(`sweep${String(frame).padStart(2, '0')}`);
    const image = await draw(ctx, [0, FRAMES / 2, FRAMES - 1].includes(frame) ? `f${frame}` : '');
    out.snapped &&= receipt(ctx).snap === 'snapped';
    if (!compensate && out.blocks.ok) out.blocks = blocksUniform(image, [0, 0], K);
    composed.push(previous ? (shiftBetween(previous, image) ?? [1e9, 1e9]) : [0, 0]);
    previous = image;
  }
  return { composed, expected: expected.expected_composed, ...out };
}

export const cases = {
  // 26 frames panning right and up 0.1 texel at a time, with and without compensation.
  'snap/pan_sweep': async (ctx) => {
    const assertions = [];
    for (const compensate of [true, false]) {
      if (!compensate) await ctx.setScene('nocomp');
      // The scene swap replaces the simulation, so each sweep is compared with its own scene.
      const before = ctx.simulation.checkpoint_json();
      const tag = compensate ? 'compensated' : 'uncompensated';
      const sweep = await runSweep(ctx, compensate);
      assertions.push(
        assertion(
          `${tag}: the composed image moves ${compensate ? 'round(k·δ) surface pixels' : 'whole internal pixels'}`,
          matches(sweep.composed, sweep.expected),
          JSON.stringify(sweep.composed),
        ),
        assertion(`${tag}: the receipt reports the snap`, sweep.snapped, ''),
      );
      if (!compensate)
        assertions.push(fromResult('uncompensated: every 4×4 block stays uniform', sweep.blocks));
      assertions.push(unchanged(ctx, before, `${tag}: ${FRAMES} draws`));
    }
    return assertions;
  },
  // Nine residuals, three discs.
  'snap/pick_residuals': async (ctx) => {
    const before = ctx.simulation.checkpoint_json();
    const failures = [];
    let probes = 0;
    for (const entry of ctx.data.pick_table) {
      ctx.setCamera(entry.label);
      const image = await draw(ctx, entry.label);
      const got = receipt(ctx);
      if (
        got.snap !== 'snapped' ||
        Math.abs(got.residual[0] - mapping(ctx).pixel.residual[0]) > 1e-12
      )
        failures.push(`residual ${entry.residual}: receipt ${JSON.stringify(got)}`);
      const list = discs(ctx, image);
      const result = probePicks(ctx, image, list, K);
      probes += result.count;
      failures.push(...result.failures.map((f) => `residual ${entry.residual} ${f}`));
      list.forEach((disc, index) => {
        const ray = JSON.parse(ctx.renderer.pointer_ray(disc.projected[0], disc.projected[1]));
        if (!ray) failures.push(`residual ${entry.residual} disc ${index}: no pointer ray`);
      });
    }
    return [
      verdict('picks hit what is displayed at nine residuals', failures, `${probes} probes`),
      unchanged(ctx, before, '9 draws and picks'),
    ];
  },
  // A tap in a letterbox bar addresses nothing.
  'snap/bars_pick': async (ctx) => {
    const before = ctx.simulation.checkpoint_json();
    ctx.setCamera('bars');
    const image = await draw(ctx);
    const map = mapping(ctx);
    const failures = [];
    let bars = 0;
    for (const x of [0, 100, 539, 1380, 1500, 1919])
      for (const y of [0, 300, 540, 1079]) {
        bars++;
        const [nx, ny] = [(x + 0.5) / 1920, (y + 0.5) / 1080];
        const picked = ctx.renderer.pick(ctx.simulation, nx, ny);
        const ray = JSON.parse(ctx.renderer.pointer_ray(nx, ny));
        const ground = ctx.renderer.ground_point(nx, ny, 0);
        if (!same(rgb(image, x, y), ctx.data.spheres.backdrop))
          failures.push(`(${x}, ${y}) is not a backdrop pixel`);
        if (picked !== '' || ray !== null || ground !== 'null')
          failures.push(
            `(${x}, ${y}): pick '${picked}', ray ${JSON.stringify(ray)}, ground ${ground}`,
          );
      }
    const list = discs(ctx, image);
    const result = probePicks(ctx, image, list, 2);
    failures.push(...result.failures);
    list.forEach((disc, index) => {
      const ray = JSON.parse(ctx.renderer.pointer_ray(disc.projected[0], disc.projected[1]));
      if (!ray || pickAt(ctx, disc.centre) !== disc.id)
        failures.push(`disc ${index}: no ray or no pick at its centre`);
    });
    const pixel = map.pixel;
    return [
      verdict('a tap in a bar hits nothing; the image still picks', failures, `${bars} bar taps`),
      assertion(
        'viewport mapping reports the clamped fit',
        matches(map.surface, [1920, 1080]) &&
          pixel.k === 2 &&
          matches(pixel.internal, [420, 540]) &&
          matches(pixel.origin, [540, 0]) &&
          pixel.fit === 'clamped' &&
          matches(map.viewport, [540, 0, 840, 1080]),
        JSON.stringify(map),
      ),
      unchanged(ctx, before, 'draw and picks'),
    ];
  },
  // A perspective camera is not snapped and picks what is displayed.
  'snap/perspective': async (ctx) => {
    const before = ctx.simulation.checkpoint_json();
    ctx.setCamera('perspective');
    const image = await draw(ctx);
    const got = receipt(ctx);
    const list = discs(ctx, image);
    const result = probePicks(ctx, image, list, K);
    return [
      assertion(
        'the receipt reports a perspective camera as unsnapped',
        got.snap === 'unsupported_perspective' && matches(got.residual, [0, 0]),
        JSON.stringify(got),
      ),
      fromResult('every 4×4 block is uniform', blocksUniform(image, [0, 0], K)),
      verdict('picks hit what is displayed', result.failures, `${result.count} edge probes`),
      unchanged(ctx, before, 'draw and picks'),
    ];
  },
  // Drawing, captures and queries leave the checkpoint alone.
  'snap/state_unchanged': async (ctx) => {
    const failures = [];
    for (let frame = 0; frame < 3; frame++) {
      ctx.setCamera(`state${frame}`);
      const before = ctx.simulation.checkpoint_json();
      await draw(ctx);
      for (const [x, y] of [
        [0.3, 0.3],
        [0.5, 0.5],
        [0.9, 0.1],
      ]) {
        ctx.renderer.pick(ctx.simulation, x, y);
        ctx.renderer.pointer_ray(x, y);
        ctx.renderer.ground_point(x, y, 0);
      }
      ctx.renderer.project_world_points('[[0,0,0]]');
      mapping(ctx);
      ctx.capabilities();
      if (ctx.simulation.checkpoint_json() !== before) failures.push(`frame ${frame}`);
    }
    return [
      verdict(
        'the checkpoint digest is identical around every draw, capture and pick',
        failures,
        '3 frames',
      ),
    ];
  },
};
