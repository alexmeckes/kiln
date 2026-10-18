import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { loadRenderAssets, configureGameCamera, retainRenderAssets } from '/player-runtime.js';
const check = (ok, message) => {
  if (!ok) throw new Error(message);
};
window.ready = (async () => {
  await init();
  initialize();
  const scene = await (await fetch('/scene.json')).text();
  const source = new WasmSimulation(scene, 1);
  const renderer = await ArenaRenderer.create(
    document.querySelector('canvas'),
    new URL(location.href).searchParams.get('backend'),
  );
  const readState = (simulation) => ({
    checkpoint: JSON.parse(simulation.checkpoint_json()),
    snapshot: JSON.parse(simulation.state_json()),
    session: null,
  });
  window.fixture = {
    async replay(records) {
      const results = [];
      const initial = source.state_json();
      let failed = false;
      try {
        await loadRenderAssets(renderer, source, (id) => `/missing/${id}`);
      } catch {
        failed = true;
      }
      check(failed && source.state_json() === initial, 'Failed initial pages changed authority');
      await loadRenderAssets(renderer, source, (id) => `/assets/${id}`);
      results.push({ label: 'admitted', state: readState(source) });
      for (const record of records) {
        const restored = source.saved_candidate(JSON.stringify(record.save));
        try {
          check(!restored.needs_chunk_pages(), 'Saved resident geometry requires fetching');
          const before = readState(restored);
          await loadRenderAssets(renderer, restored, (id) => `/assets/${id}`);
          configureGameCamera(renderer, restored);
          renderer.frame_scene(restored);
          renderer.draw(restored);
          check(
            JSON.stringify(before) === JSON.stringify(readState(restored)),
            'Rendering changed authoritative state',
          );
          for (let step = 0; step < record.steps; step++) restored.action_step(1, '{"actions":{}}');
          const after = readState(restored);
          retainRenderAssets(renderer, [restored]);
          results.push({ label: record.label, before, after });
          await new Promise(requestAnimationFrame);
        } finally {
          restored.free();
        }
      }
      return {
        results,
        renderer: JSON.parse(renderer.capabilities_json()),
        failed_fetch_preserved: true,
      };
    },
    dispose() {
      source.free();
      renderer.free();
    },
  };
})();
