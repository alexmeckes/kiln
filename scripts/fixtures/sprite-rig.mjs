import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { loadRenderAssets } from '/player-runtime.js';
await init();
initialize();
const canvas = document.querySelector('canvas');
const check = (value, message) => {
  if (!value) throw new Error(message);
};
document.querySelector('#run').onclick = async () => {
  let simulation, renderer;
  try {
    const data = await (await fetch('/sprite-rig-data.json')).json();
    simulation = new WasmSimulation(JSON.stringify(data.scene), 51);
    simulation.set_render_interpolation(true);
    renderer = await ArenaRenderer.create(
      canvas,
      new URL(location.href).searchParams.get('backend'),
    );
    renderer.resize(640, 480);
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_camera(
      JSON.stringify({
        projection: 'orthographic',
        target: [0, 0, 0],
        yaw: 0,
        pitch: 0,
        distance: 12,
        ortho_height: 5,
        fov_y: 0.8,
        near: 0.05,
        far: 100,
      }),
    );
    await loadRenderAssets(renderer, simulation, () => '/sprite-rig-texture.png');
    const read = document.createElement('canvas');
    read.width = 640;
    read.height = 480;
    const ctx = read.getContext('2d', { willReadFrequently: true });
    const draw = async () => {
      const state = simulation.state_json(),
        save = simulation.checkpoint_json();
      renderer.draw_interpolated(simulation, 1);
      await new Promise(requestAnimationFrame);
      renderer.draw_interpolated(simulation, 1);
      ctx.drawImage(canvas, 0, 0);
      const pixels = ctx.getImageData(0, 0, 640, 480).data;
      const bounds = JSON.parse(renderer.entity_bounds_json(simulation, data.owner));
      check(
        state === simulation.state_json() && save === simulation.checkpoint_json(),
        'Drawing mutated state',
      );
      // Pixel samples over the entire image compare visible red triangles with geometric picking.
      let red = 0,
        matched = 0;
      for (let y = 8; y < 480; y += 8)
        for (let x = 8; x < 640; x += 8) {
          const i = (y * 640 + x) * 4;
          if (pixels[i] > pixels[i + 1] + 50 && pixels[i] > pixels[i + 2] + 50) {
            red++;
            if (renderer.pick(simulation, x / 640, y / 480) === data.owner) matched++;
          }
        }
      check(red > 15 && matched > red * 0.8, 'Generated mesh pixels/picking disagree');
      return { pixels: new Uint8Array(pixels), bounds, red, matched };
    };
    const before = await draw();
    simulation.action_step(30, '{"actions":{}}');
    const after = await draw();
    let changed = 0;
    for (let i = 0; i < before.pixels.length; i += 4)
      if (Math.abs(before.pixels[i] - after.pixels[i]) > 40) changed++;
    check(changed > 500, 'Generated rig did not deform visible pixels');
    check(
      JSON.stringify(before.bounds) !== JSON.stringify(after.bounds),
      'Deformation did not change bounds',
    );
    const saved = simulation.save_game('sprite-rig');
    const restored = simulation.saved_candidate(saved);
    try {
      for (let i = 0; i < 15; i++) {
        simulation.action_step(1, '{"actions":{}}');
        restored.action_step(1, '{"actions":{}}');
        check(simulation.state_json() === restored.state_json(), 'Browser continuation diverged');
      }
    } finally {
      restored.free();
    }
    const native = JSON.parse(data.native_json);
    const actual = JSON.parse(simulation.state_json());
    const canonical = (value) =>
      Array.isArray(value)
        ? value.map(canonical)
        : value && typeof value === 'object'
          ? Object.fromEntries(
              Object.keys(value)
                .sort()
                .map((key) => [key, canonical(value[key])]),
            )
          : value;
    const differences = [];
    const compare = (a, b, path = '') => {
      if (JSON.stringify(canonical(a)) === JSON.stringify(canonical(b))) return;
      if (a && b && typeof a === 'object' && typeof b === 'object')
        for (const key of new Set([...Object.keys(a), ...Object.keys(b)]))
          compare(a[key], b[key], `${path}/${key}`);
      else if (differences.length < 10) differences.push({ path, native: b, browser: a });
    };
    compare(actual, native);
    check(
      JSON.stringify(canonical(actual)) === JSON.stringify(canonical(native)),
      `Complete native/browser generated-rig snapshot mismatch: ${JSON.stringify(differences)}`,
    );
    await draw();
    window.spriteRigReport = {
      passed: true,
      backend: JSON.parse(renderer.capabilities_json()),
      changed_pixels: changed,
      rest: { bounds: before.bounds, red: before.red, picked: before.matched },
      bent: { bounds: after.bounds, red: after.red, picked: after.matched },
      save_continuation: true,
      read_only: true,
      native_tick: native.tick,
      exact_native_snapshot: true,
    };
    document.querySelector('#report').textContent = JSON.stringify(window.spriteRigReport, null, 2);
  } catch (error) {
    window.spriteRigReport = { passed: false, error: String(error.stack || error) };
    document.querySelector('#report').textContent = JSON.stringify(window.spriteRigReport, null, 2);
    throw error;
  } finally {
    simulation?.free();
    renderer?.free();
  }
};
