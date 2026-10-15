import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { loadRenderAssets } from '/player-runtime.js';
const check = (value, message) => {
  if (!value) throw new Error(message);
};
const id = 'e7410000-0000-4000-8000-000000000001';
const transform = { translation: [0, 0, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] };
const report = document.querySelector('#report');
await init();
initialize();
document.querySelector('#run').onclick = async () => {
  const canvas = document.querySelector('canvas');
  const renderer = await ArenaRenderer.create(
    canvas,
    new URL(location.href).searchParams.get('backend') || 'webgpu',
  );
  const urls = [];
  const records = [];
  try {
    renderer.resize(640, 480);
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_environment(
      JSON.stringify({
        light_direction: [-0.4, 1, 0.3],
        light_color: [1, 1, 1],
        ambient: [0.5, 0.5, 0.5],
        fog_density: 0,
        shadows: true,
        exposure: 1,
        clear_color: [0, 0, 0],
      }),
    );
    const hash = async (bytes) =>
      [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
        .map((b) => b.toString(16).padStart(2, '0'))
        .join('');
    async function texture(colors) {
      const c = document.createElement('canvas');
      c.width = c.height = 8;
      const ctx = c.getContext('2d');
      for (let y = 0; y < 8; y++)
        for (let x = 0; x < 8; x++) {
          ctx.fillStyle = colors[(x + y) % 2];
          ctx.fillRect(x, y, 1, 1);
        }
      const bytes = new Uint8Array(await (await new Promise((r) => c.toBlob(r))).arrayBuffer());
      const asset = await hash(bytes);
      renderer.import_texture(asset, bytes);
      return asset;
    }
    const textureA = await texture(['#ff2000', '#208000']),
      textureB = await texture(['#0040ff', '#40ffff']);
    const layers = [
      {
        color: [1, 1, 1],
        roughness: 0.8,
        metallic: 0,
        texture: { asset: textureA, meters_per_repeat: 1, projection: 'xz' },
      },
      {
        color: [1, 1, 1],
        roughness: 0.8,
        metallic: 0,
        texture: { asset: textureB, meters_per_repeat: 0.7, projection: 'xz' },
      },
    ];
    const terrain = {
      samples: [17, 17],
      size: [8, 8],
      heights: Array.from(
        { length: 289 },
        (_, i) => 1.4 * Math.sin((i % 17) * 0.4) * Math.cos(Math.floor(i / 17) * 0.3),
      ),
      layers,
      weights: Array.from({ length: 289 }, (_, i) => [(i % 17) / 16, 1 - (i % 17) / 16, 0, 0]),
      lod_distances: [12, 25],
      lod_transition: 0.4,
    };
    const scene = (components) => ({
      schema_version: 1,
      id: 'e7410000-0000-4000-8000-000000000000',
      label: 'Terrain checks',
      entities: {
        [id]: {
          label: 'Terrain',
          parent: null,
          components: { 'engine.transform3d@1': transform, ...components },
        },
      },
    });
    const read = document.createElement('canvas');
    read.width = 640;
    read.height = 480;
    const ctx = read.getContext('2d', { willReadFrequently: true });
    function camera(distance = 10) {
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [0, 0, 0],
          yaw: 0.4,
          pitch: 0.9,
          distance,
          ortho_height: 11,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
    }
    async function draw(name, source, distance = 10) {
      const sim = WasmSimulation.editor(JSON.stringify(scene({ 'engine.terrain@1': source })), 7);
      try {
        const before = sim.state_json();
        camera(distance);
        await renderer.prepare_scene_render_pipeline(sim);
        renderer.draw(sim);
        await new Promise(requestAnimationFrame);
        renderer.draw(sim);
        ctx.drawImage(canvas, 0, 0);
        const pixels = ctx.getImageData(0, 0, 640, 480).data;
        let sum = 0;
        for (let i = 0; i < pixels.length; i += 4) sum += pixels[i] + pixels[i + 1] + pixels[i + 2];
        check(before === sim.state_json(), 'Rendering changed terrain authority');
        const receipt = JSON.parse(renderer.capabilities_json()).terrain.draws[0];
        records.push({ name, sum, ...receipt });
        return { sum, receipt, pick: renderer.pick(sim, 0.5, 0.5) };
      } finally {
        sim.free();
      }
    }
    const numeric = await draw('numeric', {
      ...terrain,
      layers: layers.map(({ texture, ...rest }) => rest),
    });
    const xz = await draw('texture_splats', terrain);
    check(Math.abs(xz.sum - numeric.sum) > 10000, 'Texture layers did not change pixels');
    const tri = await draw('triplanar', {
      ...terrain,
      layers: layers.map((l) => ({ ...l, texture: { ...l.texture, projection: 'triplanar' } })),
    });
    check(Math.abs(tri.sum - xz.sum) > 1000, 'Triplanar projection did not change pixels');
    const near = await draw('transition_start', terrain, 7.3);
    const mid = await draw('transition_mid', terrain, 9.6);
    const far = await draw('far', terrain, 30);
    check(
      near.receipt.tier === 0 &&
        mid.receipt.blend > 0 &&
        mid.receipt.blend < 1 &&
        far.receipt.tier === 2,
      'LOD selection/blend missing',
    );
    const flat = { ...terrain, heights: Array(289).fill(0) };
    const intact = await draw('intact', flat);
    const holes = Array(256).fill(false);
    for (let z = 5; z < 11; z++) for (let x = 5; x < 11; x++) holes[z * 16 + x] = true;
    const cut = await draw('cut', { ...flat, holes });
    check(intact.pick === id && cut.pick === '', 'Terrain holes and geometric picking disagree');
    check(cut.receipt.triangles < intact.receipt.triangles, 'Hole geometry not removed');
    // The production page loader creates a guarded candidate, then admits GPU data.
    const page = {
      format: 'engine-terrain-page',
      version: 1,
      samples: terrain.samples,
      heights: terrain.heights,
      weights: terrain.weights,
      holes: [],
    };
    const bytes = new TextEncoder().encode(JSON.stringify(page));
    const pageHash = await hash(bytes);
    const url = URL.createObjectURL(new Blob([bytes], { type: 'application/json' }));
    urls.push(url);
    const manifest = {
      samples: terrain.samples,
      size: terrain.size,
      layers: terrain.layers,
      lod_distances: terrain.lod_distances,
      lod_transition: terrain.lod_transition,
      pages: { '0,0': pageHash },
      origin: [0, 0, 0],
      focus: null,
      initial_center: [0, 0],
      load_radius: 0,
      keep_radius: 0,
      max_resident: 1,
      physics: true,
    };
    const sim = new WasmSimulation(
      JSON.stringify(scene({ 'engine.terrain_stream@1': manifest })),
      7,
    );
    try {
      check(sim.needs_chunk_pages(), 'Initial pages not requested');
      const before = sim.state_json();
      const plan = sim.chunk_page_plan_json();
      let rejected = false;
      try {
        sim.chunk_pages_candidate(plan, '{}');
      } catch {
        rejected = true;
      }
      check(rejected && before === sim.state_json(), 'Failed page delivery changed live authority');
      camera();
      await loadRenderAssets(renderer, sim, (asset) => {
        check(asset === pageHash, 'Unexpected page request');
        return url;
      });
      check(!sim.needs_chunk_pages(), 'Page admission incomplete');
      renderer.draw(sim);
      const saved = sim.saved_candidate(sim.save_game('paged terrain'));
      try {
        for (let i = 0; i < 3; i++) {
          sim.action_step(1, '{"actions":{}}');
          saved.action_step(1, '{"actions":{}}');
          check(sim.state_json() === saved.state_json(), 'Browser page continuation diverged');
        }
      } finally {
        saved.free();
      }
      renderer.draw(sim);
      records.push({
        name: 'paged_source',
        missing: false,
        saveContinuation: true,
        terrain: JSON.parse(renderer.capabilities_json()).terrain,
      });
    } finally {
      sim.free();
    }
    report.textContent = JSON.stringify(
      { passed: true, backend: JSON.parse(renderer.capabilities_json()).backend, records },
      null,
      2,
    );
  } catch (error) {
    report.textContent = JSON.stringify({ passed: false, error: String(error), records }, null, 2);
    throw error;
  } finally {
    urls.forEach((url) => URL.revokeObjectURL(url));
    renderer.free();
  }
};
