import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import {
  loadRenderAssets,
  updateMeshStreaming,
  meshStreamingStatus,
  retainRenderAssets,
} from '/player-runtime.js';
await init();
initialize();
const check = (v, message) => {
  if (!v) throw new Error(message);
};
const report = document.querySelector('#report');
document.querySelector('#run').onclick = async () => {
  const records = [],
    urls = [];
  let renderer, sim;
  const originalFetch = window.fetch;
  try {
    const source = await (await fetch('/mesh-lod-data.json')).json();
    const decode = (text) => new Uint8Array(text.match(/../g).map((v) => parseInt(v, 16)));
    const hash = async (bytes) =>
      [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
        .map((b) => b.toString(16).padStart(2, '0'))
        .join('');
    const fine = decode(source.source_hex),
      coarse = decode(source.simplified_hex);
    const high = await hash(fine),
      low = await hash(coarse);
    const lowUrl = URL.createObjectURL(new Blob([coarse])),
      highUrl = URL.createObjectURL(new Blob([fine]));
    urls.push(lowUrl, highUrl);
    const assetUrl = (id) => {
      check(id === high || id === low, 'Unexpected dependency');
      return id === high ? highUrl : lowUrl;
    };
    const id = 'e7430000-0000-4000-8000-000000000001';
    const scene = {
      schema_version: 1,
      id: 'e7430000-0000-4000-8000-000000000000',
      label: 'Mesh detail fixture',
      entities: {
        [id]: {
          label: 'Static detail',
          parent: null,
          components: {
            'engine.transform3d@1': {
              translation: [-4, 0, -4],
              rotation: [0, 0, 0, 1],
              scale: [1, 1, 1],
            },
            'engine.mesh@1': { asset: low, node_index: 0 },
            'engine.mesh_lod@1': {
              levels: [
                { asset: high, node_index: 0, min_distance: 0 },
                { asset: low, node_index: 0, min_distance: 20 },
              ],
              transition: 0.25,
            },
          },
        },
      },
    };
    sim = WasmSimulation.editor(JSON.stringify(scene), 7);
    renderer = await ArenaRenderer.create(
      document.querySelector('canvas'),
      new URL(location.href).searchParams.get('backend') || 'webgpu',
    );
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
    const read = document.createElement('canvas');
    read.width = 640;
    read.height = 480;
    const ctx = read.getContext('2d', { willReadFrequently: true });
    const before = sim.state_json();
    // Distance is measured from the entity origin, so aim at that same authored origin.
    const camera = (distance) =>
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [-4, 0, -4],
          yaw: 0.4,
          pitch: 1.1,
          distance,
          ortho_height: 20,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
    camera(10);
    await loadRenderAssets(renderer, sim, assetUrl);
    const draw = async (name) => {
      renderer.draw(sim);
      await new Promise(requestAnimationFrame);
      renderer.draw(sim);
      ctx.drawImage(document.querySelector('canvas'), 0, 0);
      const pixels = ctx.getImageData(0, 0, 640, 480).data;
      let covered = 0;
      for (let i = 0; i < pixels.length; i += 4)
        if (pixels[i] + pixels[i + 1] + pixels[i + 2] > 15) covered++;
      check(covered > 1000, 'Mesh did not render visible pixels');
      const cap = JSON.parse(renderer.capabilities_json());
      records.push({ name, covered, draws: cap.mesh_lod.draws });
      return cap.mesh_lod.draws;
    };
    check((await draw('resident_fallback'))[0].asset === low, 'Fallback missing before fine data');
    let release;
    const gate = new Promise((resolve) => {
      release = resolve;
    });
    window.fetch = async (...args) => {
      if (args[0] === highUrl) await gate;
      return originalFetch(...args);
    };
    updateMeshStreaming(renderer, sim, assetUrl);
    check(meshStreamingStatus(renderer).phase === 'loading', 'No background detail request');
    check((await draw('while_loading'))[0].asset === low, 'Pending load displaced resident mesh');
    release();
    for (let i = 0; i < 120 && meshStreamingStatus(renderer).phase === 'loading'; i++)
      await new Promise(requestAnimationFrame);
    check(
      meshStreamingStatus(renderer).phase === 'idle',
      JSON.stringify(meshStreamingStatus(renderer)),
    );
    check((await draw('near'))[0].asset === high, 'Fine detail not selected after admission');
    camera(17.5);
    const mid = await draw('transition');
    check(
      mid.length === 2 && Math.abs(mid[0].fade - 0.5) < 0.0001 && mid[1].fade === -mid[0].fade,
      'Missing complementary transition',
    );
    const nearPixels = records.find((r) => r.name === 'near').covered;
    const midPixels = records.find((r) => r.name === 'transition').covered;
    check(
      Math.abs(midPixels - nearPixels) < nearPixels * 0.02,
      'Complementary dithering left coverage holes',
    );
    // Picking at an interior point must resolve the original stable entity, even during dithering.
    const picks = [];
    for (const x of [0.3, 0.4, 0.5, 0.6, 0.7])
      for (const y of [0.3, 0.4, 0.5, 0.6, 0.7]) picks.push(renderer.pick(sim, x, y));
    check(picks.includes(id), 'LOD geometric picking missing');
    camera(30);
    check((await draw('far'))[0].asset === low, 'Far detail selection failed');
    retainRenderAssets(renderer, [sim]);
    camera(10);
    check(
      JSON.parse(renderer.streaming_mesh_assets(sim)).includes(high),
      'Fine mesh was not evicted',
    );
    check((await draw('evicted_fallback'))[0].asset === low, 'Eviction lost fallback');
    check(before === sim.state_json(), 'Presentation changed simulation');
    report.textContent = JSON.stringify(
      {
        passed: true,
        backend: JSON.parse(renderer.capabilities_json()).backend,
        simplification: source.report,
        stateUnchanged: true,
        records,
      },
      null,
      2,
    );
  } catch (error) {
    report.textContent = JSON.stringify({ passed: false, error: String(error), records }, null, 2);
    throw error;
  } finally {
    window.fetch = originalFetch;
    urls.forEach((url) => URL.revokeObjectURL(url));
    sim?.free();
    renderer?.free();
  }
};
