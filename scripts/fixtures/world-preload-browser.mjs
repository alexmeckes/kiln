import init, {
  initialize,
  WasmSimulation,
  WasmResourceLedger,
  ArenaRenderer,
} from '/pkg/engine_web.js';
import {
  WorldAssetPreloader,
  RuntimeGeneration,
  admitPreparedScene,
  loadRenderAssets,
  configureGameCamera,
  sessionStatus,
  retainRenderAssets,
} from '/player-runtime.js';
const check = (condition, message) => {
  if (!condition) throw new Error(message);
};
window.ready = (async () => {
  await init();
  initialize();
  const source = await (await fetch('/world.json')).text();
  const simulation = new WasmSimulation(source, 17);
  const renderer = await ArenaRenderer.create(
    document.querySelector('canvas'),
    new URL(location.href).searchParams.get('backend'),
  );
  const staging = new URL(location.href).searchParams.get('stage') === '1';
  renderer.resize(384, 256);
  await loadRenderAssets(renderer, simulation);
  configureGameCamera(renderer, simulation);
  renderer.draw(simulation);
  const cache = new WorldAssetPreloader({
    createResourceLedger: (encoded, decoded, concurrent) =>
      new WasmResourceLedger(encoded, decoded, concurrent),
    programDependencies: (bytes) => JSON.parse(WasmSimulation.material_program_dependencies(bytes)),
    renderContext: staging ? () => ({ renderer }) : null,
  });
  const generation = new RuntimeGeneration();
  const initial = JSON.parse(simulation.state_json());
  const initialSave = simulation.save_game('prefetch');
  const plan = JSON.parse(simulation.world_preload_plan_json());
  const capabilities = () => JSON.parse(renderer.capabilities_json());
  const resident = () => {
    const r = capabilities();
    return { textures: r.texture_resident_bytes, meshes: r.mesh_resident_bytes };
  };
  const beforeGpu = resident();
  const loading = cache.refresh(simulation);
  check(simulation.save_game('prefetch') === initialSave, 'Prefetch changes save');
  window.fixture = {
    initial,
    plan,
    status: () => ({ cache: cache.status(), session: sessionStatus(simulation) }),
    stepDuringLoad() {
      simulation.action_step(12, '{"actions":{}}');
      renderer.draw(simulation);
      check(sessionStatus(simulation).session_tick === 12, 'Prefetch froze gameplay');
      check(cache.status().phase === 'loading', 'Expected delayed network');
      check(
        JSON.stringify(resident()) === JSON.stringify(beforeGpu),
        'Speculation admitted GPU resources',
      );
    },
    async finish() {
      await loading;
      check(cache.status().phase === 'ready', JSON.stringify(cache.status()));
      const frozen = simulation.state_json();
      let drawing = staging,
        activeDraws = 0;
      const drawActive = () => {
        if (!drawing) return;
        renderer.draw(simulation);
        activeDraws++;
        requestAnimationFrame(drawActive);
      };
      if (staging) requestAnimationFrame(drawActive);
      await cache.stager.task;
      drawing = false;
      check(simulation.state_json() === frozen, 'Render preparation changed simulation');
      if (staging) {
        check(activeDraws > 0, 'No active draws interleaved with preparation');
        check(cache.stager.status().phase === 'ready', JSON.stringify(cache.stager.status()));
        check(cache.stager.status().pipelines_ready === 1, 'No destination target was staged');
      }
      const afterPreload = cache.status();
      check(
        plan.assets.length === 3 && afterPreload.ready === 4,
        'Material texture dependency was not prefetched',
      );
      const memory = [];
      const transitions = [];
      for (const edge of [5, 6, 5, 6, 5, 6]) {
        let imported = 0;
        const begin = performance.now();
        simulation.prepare_transition(
          `be000000-0000-4000-8000-${String(edge).padStart(12, '0')}`,
          sessionStatus(simulation).epoch,
        );
        await admitPreparedScene({
          owner: simulation,
          renderer,
          token: generation.begin(simulation),
          preloader: cache,
          onImport: () => imported++,
        });
        transitions.push({ imported, admission_ms: performance.now() - begin });
        if (staging) check(imported === 0, 'Ready staged assets decoded again during activation');
        simulation.action_step(1, '{"actions":{}}');
        await cache.refresh(simulation);
        await cache.stager.task;
        renderer.draw(simulation);
        memory.push({
          scene: sessionStatus(simulation).active_scene,
          gpu: resident(),
          cache: cache.status(),
        });
      }
      const final_state = JSON.parse(simulation.state_json());
      const restored = simulation.saved_candidate(simulation.save_game('continuation'));
      try {
        await cache.refresh(restored);
        restored.action_step(3, '{"actions":{}}');
        simulation.action_step(3, '{"actions":{}}');
        check(
          restored.state_json() === simulation.state_json(),
          'Prefetch changed save continuation',
        );
      } finally {
        restored.free();
      }
      return {
        initial,
        plan,
        final_state,
        continued: JSON.parse(simulation.state_json()),
        afterPreload,
        activeDraws,
        transitions,
        memory,
        renderer: capabilities(),
      };
    },
    async rejectTransition() {
      cache.cancel({ clear: true });
      const before = simulation.state_json();
      simulation.prepare_transition(
        'be000000-0000-4000-8000-000000000005',
        sessionStatus(simulation).epoch,
      );
      let rejected = false;
      try {
        await admitPreparedScene({
          owner: simulation,
          renderer,
          token: generation.begin(simulation),
          preloader: cache,
        });
      } catch {
        rejected = true;
      }
      check(rejected, 'Broken download was admitted');
      check(simulation.state_json() === before, 'Failed admission changed active world');
      check(sessionStatus(simulation).phase === 'active', 'Failed admission did not cancel');
      renderer.draw(simulation);
      simulation.action_step(1, '{"actions":{}}');
      return { retained: true, session: sessionStatus(simulation) };
    },
    async invalidateStagedTargets() {
      await cache.stager.task;
      check(cache.stager.status().device_ready, 'Expected resident warm resources');
      const before = simulation.state_json();
      renderer.discard_render_pipeline_hints();
      check(!cache.stager.status().device_ready, 'Evicted target still reported ready');
      renderer.resize(400, 260);
      renderer.draw(simulation);
      await cache.refresh(simulation);
      await cache.stager.task;
      check(cache.stager.status().device_ready, 'Failed to prepare at the new viewport');
      check(before === simulation.state_json(), 'Device invalidation changed simulation');
      return cache.stager.status();
    },
    async cancelPrefetch() {
      cache.cancel({ clear: true });
      const before = simulation.state_json();
      const pending = cache.refresh(simulation);
      await new Promise((resolve) => setTimeout(resolve, 40));
      cache.cancel({ clear: true });
      await pending;
      check(before === simulation.state_json(), 'Cancellation changes state');
      check(
        cache.status().resident_bytes === 0 && cache.status().reserved_bytes === 0,
        'Cancelled buffers retained',
      );
      return cache.status();
    },
    async dispose() {
      generation.invalidate();
      cache.cancel({ clear: true });
      await cache.task;
      retainRenderAssets(renderer, []);
      simulation.free();
      renderer.free();
    },
  };
})();
