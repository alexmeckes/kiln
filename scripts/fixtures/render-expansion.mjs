import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
const report = document.querySelector('#report');
const canvas = document.querySelector('canvas');
const check = (condition, message) => {
  if (!condition) throw new Error(message);
};
const uuid = (n) => `e8100000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const pose = (translation = [0, 0, 0], scale = [1, 1, 1], rotation = [0, 0, 0, 1]) => ({
  translation,
  scale,
  rotation,
});
const shape = (translation, scale, color, rotation = [0, 0, 0, 1], alpha = 1) => ({
  label: 'Diagnostic geometry',
  parent: null,
  components: {
    'engine.transform3d@1': pose(translation, scale, rotation),
    'engine.shape@1': { kind: 'box', color },
    'engine.material@1': {
      color,
      roughness: 0.65,
      metallic: 0,
      alpha_mode: alpha < 1 ? 'blend' : 'opaque',
      opacity: alpha,
      double_sided: true,
    },
  },
});
const source = (entities) =>
  JSON.stringify({ schema_version: 1, id: uuid(999), label: 'Engine renderer fixture', entities });
const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
await init();
initialize();
document.querySelector('#run').onclick = async () => {
  const records = [];
  let renderer;
  try {
    renderer = await ArenaRenderer.create(canvas, backend);
    renderer.resize(640, 480);
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    const camera = {
      projection: 'orthographic',
      target: [0, 0, 0],
      yaw: 0,
      pitch: 0,
      distance: 12,
      ortho_height: 6,
      fov_y: 0.8,
      near: 0.05,
      far: 100,
    };
    renderer.set_camera(JSON.stringify(camera));
    renderer.set_environment(
      JSON.stringify({
        light_direction: [0, 1, 1],
        light_color: [0, 0, 0],
        ambient: [0.2, 0.2, 0.2],
        fog_density: 0,
        shadows: true,
        exposure: 1,
      }),
    );
    const read = document.createElement('canvas');
    read.width = 640;
    read.height = 480;
    const ctx = read.getContext('2d', { willReadFrequently: true });
    const draw = async (name, entities, ticks = 0) => {
      const sim = ticks
        ? new WasmSimulation(source(entities), 17)
        : WasmSimulation.editor(source(entities), 17);
      try {
        if (ticks) sim.action_step(ticks, '{"actions":{}}');
        const before = sim.state_json(),
          checkpoint = sim.checkpoint_json();
        await renderer.prepare_scene_render_pipeline(sim);
        renderer.draw(sim);
        await new Promise(requestAnimationFrame);
        renderer.draw(sim);
        ctx.drawImage(canvas, 0, 0);
        const pixels = new Uint8Array(ctx.getImageData(0, 0, 640, 480).data);
        const capabilities = JSON.parse(renderer.capabilities_json());
        check(
          capabilities.backend.toLowerCase().includes(backend === 'webgl' ? 'gl' : 'gpu'),
          'Wrong backend',
        );
        check(
          before === sim.state_json() && checkpoint === sim.checkpoint_json(),
          'Renderer mutated authority',
        );
        records.push({
          name,
          capabilities,
          readonly: true,
          pick: renderer.pick(sim, 0.5, 0.5),
          sum: pixels.reduce((a, b) => a + b, 0),
        });
        return pixels;
      } finally {
        sim.free();
      }
    };
    const difference = (a, b) => {
      let sum = 0,
        max = 0,
        changed = 0;
      for (let i = 0; i < a.length; i += 4)
        for (let c = 0; c < 3; c++) {
          const d = Math.abs(a[i + c] - b[i + c]);
          sum += d;
          max = Math.max(max, d);
          if (d) changed++;
        }
      return { mean: sum / (640 * 480 * 3), max, changed };
    };
    const area = (width = 3, shadow = true, back = false) => ({
      [uuid(1)]: shape([0, 0, -1], [6, 4, 0.1], [0.65, 0.65, 0.65]),
      [uuid(2)]: shape([0, 0, 0], [0.65, 1.4, 0.3], [0.3, 0.3, 0.3]),
      [uuid(3)]: {
        label: 'Rectangle emitter',
        parent: null,
        components: {
          'engine.transform3d@1': pose([-1, 1, 3], [1, 1, 1], back ? [0, 1, 0, 0] : [0, 0, 0, 1]),
          'engine.light@1': {
            kind: 'rect',
            color: [1, 0.8, 0.5],
            intensity: 35,
            range: 12,
            area_size: [width, 2],
            cast_shadows: shadow,
          },
        },
      },
    });
    const unshadowed = await draw('area_unshadowed', area(3, false));
    const shadowed = await draw('area_shadowed', area());
    check(difference(unshadowed, shadowed).mean > 0.1, 'Rect shadows had no pixel effect');
    check(
      records.at(-1).capabilities.local_shadows.active_faces === 4,
      'Rectangle did not use four shadow views',
    );
    const narrow = await draw('area_narrow', area(0.1));
    check(difference(narrow, shadowed).mean > 0.1, 'Emitter width had no pixel effect');
    const back = await draw('area_backface', area(3, false, true));
    check(difference(back, unshadowed).mean > 1, 'Rectangle emission was not one-sided');
    const transparent = (mode, swap = false) => {
      const red = shape(
        [0, 0, 0],
        [3, 3, 0.08],
        [1, 0.03, 0.03],
        [0, Math.sin(0.4), 0, Math.cos(0.4)],
        0.5,
      );
      const blue = shape(
        [0, 0, 0],
        [3, 3, 0.08],
        [0.03, 0.1, 1],
        [0, -Math.sin(0.4), 0, Math.cos(0.4)],
        0.5,
      );
      return {
        [uuid(1)]: swap ? blue : red,
        [uuid(2)]: swap ? red : blue,
        [uuid(3)]: {
          label: 'Pipeline',
          parent: null,
          components: { 'engine.render_pipeline@1': { transparency: mode } },
        },
      };
    };
    const sortedA = await draw('sorted_order_a', transparent('sorted'));
    const sortedB = await draw('sorted_order_b', transparent('sorted', true));
    const weightedA = await draw('weighted_order_a', transparent('weighted'));
    const weightedB = await draw('weighted_order_b', transparent('weighted', true));
    const sortedDelta = difference(sortedA, sortedB),
      weightedDelta = difference(weightedA, weightedB);
    check(sortedDelta.mean > 0.1, 'Counterexample did not exercise order-sensitive alpha');
    check(
      weightedDelta.mean < 0.05 && weightedDelta.max <= 3,
      'Weighted transparency changed materially with draw order',
    );
    check(
      difference(weightedA, sortedA).mean > 0.1,
      'Weighted resolve did not affect overlapping geometry',
    );
    // Same OIT path with an authored fragment program, including material alpha.
    const programBytes = new TextEncoder().encode(
      JSON.stringify({
        format: 'engine-material-program',
        version: 1,
        label: 'OIT test',
        parameters: {},
        textures: {},
        source:
          'fn material_effect(input: MaterialInput) -> MaterialOutput { var value=material_default(input); value.emission=vec3<f32>(0.1,0.6,0.1); return value; }',
      }),
    );
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', programBytes));
    const programId = [...digest].map((v) => v.toString(16).padStart(2, '0')).join('');
    await renderer.import_material_program(programId, programBytes);
    const programmed = transparent('weighted');
    programmed[uuid(1)].components['engine.surface@1'] = { program: programId };
    check(
      difference(await draw('weighted_program', programmed), weightedA).mean > 0.1,
      'Authored OIT shader was not used',
    );
    const withParticles = transparent('weighted');
    withParticles[uuid(4)] = {
      label: 'Billboard effect',
      parent: null,
      components: {
        'engine.transform3d@1': pose([0, 0, 0.5]),
        'engine.particle_emitter@1': {
          autoplay: true,
          capacity: 8,
          burst: 1,
          lifetime_ticks: [120, 120],
          velocity_min: [0, 0, 0],
          velocity_max: [0, 0, 0],
          acceleration: [0, 0, 0],
          size: [
            { time: 0, value: 2 },
            { time: 1, value: 2 },
          ],
          color: [
            { time: 0, value: [0, 1, 0, 0.5] },
            { time: 1, value: [0, 1, 0, 0.5] },
          ],
        },
      },
    };
    check(
      difference(await draw('weighted_billboard', withParticles, 1), weightedA).mean > 0.1,
      'Billboard OIT path missing',
    );
    const multi = transparent('weighted');
    multi[uuid(3)].components['engine.render_pipeline@1'].views = [
      { id: 'detail', size: [160, 120], rect: [0.7, 0.05, 0.25, 0.25], camera },
    ];
    await draw('weighted_named_view', multi);
    await renderer.configure_render_pipeline(JSON.stringify({ transparency: 'weighted' }));
    const strip = (n, color) => ({
      emitter: uuid(n),
      strip_serial: 0,
      dimension: 'billboard',
      texture: null,
      blend: 'alpha',
      layer: 0,
      points: [
        { serial: 0, position: [-1.5, -1, 0], width: 1, color, u: 0 },
        { serial: 1, position: [1.5, 1, 0], width: 1, color, u: 1 },
      ],
    });
    const trailDraw = async (name, strips) => {
      renderer.draw_trails_preview_json(JSON.stringify(strips));
      await new Promise(requestAnimationFrame);
      renderer.draw_trails_preview_json(JSON.stringify(strips));
      ctx.drawImage(canvas, 0, 0);
      records.push({
        name,
        capabilities: JSON.parse(renderer.capabilities_json()),
        detached_readonly: true,
      });
      return new Uint8Array(ctx.getImageData(0, 0, 640, 480).data);
    };
    const trailA = await trailDraw('weighted_trails_a', [
      strip(1, [1, 0, 0, 0.5]),
      strip(2, [0, 0, 1, 0.5]),
    ]);
    const trailB = await trailDraw('weighted_trails_b', [
      strip(2, [1, 0, 0, 0.5]),
      strip(1, [0, 0, 1, 0.5]),
    ]);
    check(
      difference(trailA, trailB).mean < 0.05,
      'Weighted ribbons changed with submission identity',
    );
    check(
      records.at(-1).capabilities.trails.vertex_count > 0,
      'Trail fixture produced no geometry',
    );
    // Over-budget frames fail without replacing a valid render target selection.
    const oversized = transparent('weighted');
    for (let i = 10; i < 360; i++)
      oversized[uuid(i)] = shape([0, 0, 0], [1, 1, 1], [1, 1, 1], [0, 0, 0, 1], 0.5);
    let rejected = false;
    try {
      await draw('over_budget', oversized);
    } catch (e) {
      rejected = String(e).includes('4096');
    }
    check(rejected, 'OIT triangle budget was not enforced');
    await draw('final_weighted', transparent('weighted'));
    report.textContent = JSON.stringify(
      {
        passed: true,
        backend,
        sorted_delta: sortedDelta,
        weighted_delta: weightedDelta,
        budget_rejected: rejected,
        records,
      },
      null,
      2,
    );
  } catch (e) {
    report.textContent = JSON.stringify(
      { passed: false, backend, error: String(e.stack || e), records },
      null,
      2,
    );
  } finally {
    renderer?.free();
  }
};
