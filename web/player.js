import { GameHost } from './game-host.js';
import {
  configureGameCamera,
  loadRenderAssets,
  readBounded,
  resizeRenderer,
} from './player-runtime.js';

const query = new URLSearchParams(location.search);
const measuring = query.get('measure') === '1';
const canvas = document.getElementById('canvas');
const loading = document.getElementById('loading');
const errorPanel = document.getElementById('error');
const pauseButton = document.getElementById('pause');
const restartButton = document.getElementById('restart');
const soundButton = document.getElementById('sound');
const host = new GameHost(canvas, document.getElementById('game-ui'), {
  onError: fail,
  pointerWorld: (x, y) => {
    if (!renderer || JSON.parse(renderer.camera_json()).projection !== '2d') return null;
    return JSON.parse(renderer.screen_to_world_2d(x, y, 0));
  },
});
host.audioEnabled = false;
let simulation, renderer, wasm, scene, manifest, WasmSimulation;
let faulted = false;
let running = true,
  loadingAssets = false,
  accumulator = 0,
  previous = 0,
  snapshot;
let tick = 0,
  frames = 0,
  droppedSeconds = 0;
const samples = [];
const marks = { navigation_start: 0, module_start: performance.now() };
let readyResolve, readyReject;
const ready = new Promise((resolve, reject) => {
  readyResolve = resolve;
  readyReject = reject;
});
// Avoid an unhandled rejection when no measurement client consumes readiness.
ready.catch(() => {});

function fail(error) {
  faulted = true;
  running = false;
  host.enabled = false;
  host.stopVoices();
  errorPanel.hidden = false;
  errorPanel.textContent = `The game stopped: ${error.message || error}`;
  pauseButton.disabled = true;
  loading.hidden = true;
  readyReject(error);
}

function updateHost() {
  snapshot = JSON.parse(simulation.host_state_json());
  tick = snapshot.tick;
  host.update(snapshot, { running, playing: true, camera: JSON.parse(renderer.camera_json()) });
}

async function restart() {
  restartButton.disabled = true;
  const candidate = new WasmSimulation(JSON.stringify(scene), 17);
  try {
    await loadRenderAssets(renderer, candidate);
  } catch (error) {
    candidate.free();
    throw error;
  }
  simulation?.free();
  simulation = candidate;
  host.configure(scene);
  running = true;
  faulted = false;
  loadingAssets = false;
  accumulator = 0;
  previous = performance.now();
  configureGameCamera(renderer, simulation);
  updateHost();
  pauseButton.textContent = 'Pause';
  pauseButton.disabled = false;
  restartButton.disabled = false;
  errorPanel.hidden = true;
}

function draw(now) {
  if (faulted) {
    requestAnimationFrame(draw);
    return;
  }
  const started = performance.now();
  const elapsed = previous ? Math.max(0, (now - previous) / 1000) : 0;
  previous = now;
  const frame = {
    frame: frames,
    tick,
    interval_ms: elapsed * 1000,
    simulation_ms: 0,
    host_query_ms: 0,
    host_update_ms: 0,
    render_submit_ms: 0,
  };
  try {
    if (running && !document.hidden && !loadingAssets) {
      droppedSeconds += Math.max(0, elapsed - 0.1);
      accumulator += Math.min(elapsed, 0.1);
      const before = performance.now();
      while (accumulator >= 1 / 60) {
        simulation.action_step(1, JSON.stringify(host.input(simulation)));
        accumulator -= 1 / 60;
      }
      frame.simulation_ms = performance.now() - before;
    } else accumulator = 0;
    const queryStart = performance.now();
    snapshot = JSON.parse(simulation.host_state_json());
    frame.host_query_ms = performance.now() - queryStart;
    tick = snapshot.tick;
    frame.tick = tick;
    renderer.set_scene_camera?.(simulation);
    const hostStart = performance.now();
    host.update(snapshot, {
      running: running && !loadingAssets,
      playing: true,
      camera: JSON.parse(renderer.camera_json()),
    });
    frame.host_update_ms = performance.now() - hostStart;
    const missing =
      JSON.parse(renderer.missing_assets(simulation)).length +
      JSON.parse(renderer.missing_textures(simulation)).length;
    if (missing && !loadingAssets) {
      loadingAssets = true;
      loadRenderAssets(renderer, simulation)
        .then(() => {
          loadingAssets = false;
          previous = performance.now();
        })
        .catch(fail);
    }
    if (!missing) {
      const renderStart = performance.now();
      renderer.draw(simulation);
      frame.render_submit_ms = performance.now() - renderStart;
      if (!marks.first_frame_submitted) {
        marks.first_frame_submitted = performance.now();
        loading.hidden = true;
        readyResolve({
          scene_id: scene.id,
          build_id: manifest.application_build?.build_id || null,
          backend: JSON.parse(renderer.capabilities_json()).backend,
        });
      }
    }
    frames++;
    frame.total_cpu_ms = performance.now() - started;
    if (measuring && samples.length < 7200) samples.push(frame);
  } catch (error) {
    fail(error);
  }
  requestAnimationFrame(draw);
}

pauseButton.addEventListener('click', () => {
  running = !running;
  host.clearInput();
  host.stopVoices();
  pauseButton.textContent = running ? 'Pause' : 'Resume';
  canvas.focus();
});
restartButton.addEventListener('click', () => {
  restart().catch((error) => {
    restartButton.disabled = false;
    fail(error);
  });
});
soundButton.addEventListener('click', async () => {
  try {
    host.audioEnabled = !host.audioEnabled || !host.audioStarted;
    if (host.audioEnabled) await host.unlockAudio();
    else host.stopVoices();
    soundButton.setAttribute('aria-pressed', String(host.audioEnabled));
    soundButton.textContent = host.audioEnabled ? 'Mute sound' : 'Enable sound';
  } catch (error) {
    fail(error);
  }
});
document
  .getElementById('fullscreen')
  .addEventListener('click', () =>
    document.getElementById('game').requestFullscreen?.().catch(fail),
  );
document.addEventListener('visibilitychange', () => {
  accumulator = 0;
  previous = performance.now();
});
new ResizeObserver(() => {
  if (renderer) {
    resizeRenderer(canvas, renderer);
    if (simulation) renderer.set_scene_camera?.(simulation);
  }
}).observe(canvas);

if (measuring) {
  // Read-only evidence. No source editor, service routes, arbitrary eval, or live state mutation.
  window.enginePlayer = Object.freeze({
    ready,
    progress: () => ({ frames, tick }),
    snapshot: () => JSON.parse(simulation.state_json()),
    report: () => ({
      marks: { ...marks },
      frames,
      tick,
      dropped_seconds: droppedSeconds,
      samples: samples.map((sample) => ({ ...sample })),
      backend: renderer ? JSON.parse(renderer.capabilities_json()) : null,
      wasm_linear_memory_bytes: wasm?.memory?.buffer?.byteLength ?? null,
      scene_revision: manifest?.scene_revision,
      build_id: manifest?.application_build?.build_id || null,
      resources: performance.getEntriesByType('resource').map((entry) => entry.toJSON()),
    }),
  });
}

async function boot() {
  const imported = await import('./pkg/engine_web.js');
  WasmSimulation = imported.WasmSimulation;
  marks.glue_ready = performance.now();
  const scenePromise = fetch('./scene.json').then(async (response) => {
    if (!response.ok) throw new Error('Exported scene.json is missing');
    return JSON.parse(new TextDecoder().decode(await readBounded(response, 16 * 1024 * 1024)));
  });
  const manifestPromise = fetch('./export-manifest.json').then((response) => {
    if (!response.ok) throw new Error('Exported manifest is missing');
    return response.json();
  });
  wasm = await imported.default();
  imported.initialize();
  marks.wasm_ready = performance.now();
  [scene, manifest] = await Promise.all([scenePromise, manifestPromise]);
  document.title = scene.label || 'Game';
  document.getElementById('game-title').textContent = scene.label || 'Game';
  renderer = await imported.ArenaRenderer.create(canvas, query.get('backend') || 'auto');
  marks.renderer_ready = performance.now();
  resizeRenderer(canvas, renderer);
  await restart();
  marks.assets_ready = performance.now();
  pauseButton.disabled = false;
  restartButton.disabled = false;
  canvas.focus();
  requestAnimationFrame(draw);
}
boot().catch(fail);
