import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
window.ready = (async () => {
  await init();
  initialize();
  const renderer = await ArenaRenderer.create(
    document.querySelector('canvas'),
    new URL(location.href).searchParams.get('backend'),
  );
  renderer.resize(512, 512);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  const image = document.createElement('canvas');
  image.width = 16;
  image.height = 16;
  const context = image.getContext('2d');
  for (const [color, x, y] of [
    ['#a32c59', 0, 0],
    ['#32679a', 8, 0],
    ['#68872c', 0, 8],
    ['#ad8945', 8, 8],
  ]) {
    context.fillStyle = color;
    context.fillRect(x, y, 8, 8);
  }
  const bytes = new Uint8Array(
    await (await new Promise((done) => image.toBlob(done, 'image/png'))).arrayBuffer(),
  );
  const digest = async (bytes) =>
    Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), (x) =>
      x.toString(16).padStart(2, '0'),
    ).join('');
  const texture = await digest(bytes);
  renderer.import_texture(texture, bytes);
  const id = (n) => 'b8300000-0000-4000-8000-' + n.toString().padStart(12, '0');
  const transform = (x, y, z = 0) => ({
    translation: [x, y, z],
    rotation: [0, 0, 0, 1],
    scale: [1, 1, 1],
  });
  const entities = {};
  for (let m = 0; m < 3; m++)
    entities[id(m + 1)] = {
      label: 'Map ' + m,
      parent: null,
      components: {
        'engine.transform3d@1': transform(-64 + m * 256, 64),
        'engine.tilemap@1': {
          texture,
          columns: 128,
          atlas_columns: 2,
          atlas_rows: 2,
          tile_size: [1, 1],
          tiles: Array.from({ length: 16384 }, (_, i) => i % 4),
          layer: 0,
        },
      },
    };
  for (let n = 0; n < 1000; n++)
    entities[id(n + 10)] = {
      label: 'Offscreen sprite',
      parent: null,
      components: {
        'engine.transform3d@1': transform(100 + n * 2, 0),
        'engine.sprite@1': { texture, size: [1, 1], layer: 1 },
      },
    };
  for (let n = 0; n < 5; n++)
    entities[id(n + 1100)] = {
      label: 'Overlapping edge sprite',
      parent: null,
      components: {
        'engine.transform3d@1': transform(-6 + n * 3, 0, n * 0.02),
        'engine.sprite@1': {
          texture,
          size: [4, 4],
          anchor: [0.5, 0.5],
          layer: 2,
          tint: [1, 1, 1, 0.45],
          flip_x: n % 2 === 1,
        },
      },
    };
  const scene = { schema_version: 1, id: id(0), label: 'Sprite visibility scalability', entities };
  const sim = new WasmSimulation(JSON.stringify(scene), 17);
  const state = sim.state_json(),
    checkpoint = sim.checkpoint_json();
  const environment = {
    light_direction: [0, 0, 1],
    light_color: [1, 1, 1],
    ambient: [0.05, 0.05, 0.05],
    fog_density: 0,
    shadows: false,
    exposure: 1,
  };
  renderer.set_environment(JSON.stringify(environment));
  window.probe = async (name) => {
    const settings = {
      center: { target: [0, 0, 0], yaw: 0, pitch: 0 },
      pan: { target: [256, 0, 0], yaw: 0, pitch: 0 },
      perspective: { target: [0, 0, 0], yaw: 0.3, pitch: 0.2 },
      empty: { target: [-1000, 0, 0], yaw: 0, pitch: 0 },
      overview: { target: [1024, 0, 0], yaw: 0, pitch: 0, ortho_height: 2300 },
    }[name];
    renderer.set_camera(
      JSON.stringify({
        projection: name === 'perspective' ? 'perspective' : 'orthographic',
        distance: 12,
        ortho_height: 12,
        fov_y: 0.8,
        near: 0.05,
        far: 100,
        ...settings,
      }),
    );
    for (let i = 0; i < 15; i++) {
      renderer.draw(sim);
      await new Promise(requestAnimationFrame);
    }
    const times = [];
    for (let i = 0; i < 50; i++) {
      const start = performance.now();
      renderer.draw(sim);
      times.push(performance.now() - start);
      await new Promise(requestAnimationFrame);
    }
    renderer.draw_interpolated(sim, 0.37);
    renderer.draw(sim);
    if (sim.state_json() !== state || sim.checkpoint_json() !== checkpoint)
      throw new Error('Rendering mutated simulation');
    return {
      name,
      times,
      renderer: JSON.parse(renderer.capabilities_json()),
      state_sha256: await digest(new TextEncoder().encode(state)),
      checkpoint_sha256: await digest(new TextEncoder().encode(checkpoint)),
      unchanged: true,
    };
  };
  window.checkContracts = async () => {
    renderer.set_camera(
      JSON.stringify({
        projection: 'orthographic',
        target: [-1000, 0, 0],
        yaw: 0,
        pitch: 0,
        distance: 12,
        ortho_height: 12,
        fov_y: 0.8,
        near: 0.05,
        far: 100,
      }),
    );
    const failures = {};
    for (const kind of ['texture', 'surface']) {
      const candidate = structuredClone(scene);
      candidate.entities = { [id(10)]: structuredClone(entities[id(10)]) };
      const components = candidate.entities[id(10)].components;
      if (kind === 'texture') components['engine.sprite@1'].texture = 'b'.repeat(64);
      else components['engine.surface@1'] = { program: 'b'.repeat(64) };
      const isolated = new WasmSimulation(JSON.stringify(candidate), 17);
      try {
        renderer.draw(isolated);
      } catch (error) {
        failures[kind] = String(error);
      } finally {
        isolated.free();
      }
    }
    await renderer.configure_render_pipeline(
      JSON.stringify({
        views: [
          {
            id: 'wide',
            size: [256, 128],
            rect: [0, 0, 1, 0.5],
            camera: {
              projection: 'orthographic',
              target: [0, 0, 0],
              yaw: 0,
              pitch: 0,
              distance: 12,
              ortho_height: 12,
              fov_y: 0.8,
              near: 0.05,
              far: 100,
            },
          },
        ],
      }),
    );
    // The primary camera remains empty; the secondary uses its own 2:1 aspect.
    renderer.draw(sim);
    const capabilities = JSON.parse(renderer.capabilities_json());
    if (sim.state_json() !== state || sim.checkpoint_json() !== checkpoint)
      throw new Error('Multiple views mutated simulation');
    return { failures, primary: capabilities.sprites, views: capabilities.render_pipeline.views };
  };
  return true;
})();
