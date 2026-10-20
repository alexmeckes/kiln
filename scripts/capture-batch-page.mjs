// Served only by capture-batch.mjs alongside a verified, frozen publication.
// Keep gameplay and input semantics in Wasm; this adapter supplies a fixed tape.
import { GameHost } from '/game-host.js';
import { verifyDebugFrame } from '/__capture-debug.js';
import { loadRenderAssets, resizeRenderer, configureGameCamera } from '/player-runtime.js';

const module = await import('/pkg/engine_web.js');
const wasm = await module.default();
module.initialize();
const bundle = await (await fetch('/__bundle.json')).json();
let simulation;
let renderer;
let host;
let currentTick = 0;
let replayMs = 0;
const canvas = document.querySelector('canvas');

function snapshot() {
  return JSON.parse(simulation.state_json());
}

async function admitTransition() {
  if (bundle.mode !== 'session') return;
  const status = JSON.parse(simulation.session_status_json());
  if (status.phase === 'failed') throw new Error(JSON.stringify(status));
  if (status.phase === 'prepared') {
    const candidate = simulation.take_prepared(status.epoch);
    // Simulation-only replay matches the native debugger, without device I/O.
    // Visual captures admit the complete active scene just before drawing.
    simulation.activate_prepared(candidate);
  } else if (status.phase !== 'active') {
    throw new Error(`Replay cannot advance session phase ${status.phase}`);
  }
}

window.batchCapture = {
  restore() {
    const started = performance.now();
    simulation?.free();
    simulation = null;
    const sourceJson = JSON.stringify(bundle.mode === 'session' ? bundle.world : bundle.scene);
    const saveJson = JSON.stringify(
      bundle.mode === 'session' ? bundle.session_save : bundle.checkpoint,
    );
    const serialized = performance.now();
    simulation =
      bundle.mode === 'session'
        ? module.WasmSimulation.from_session_save(sourceJson, saveJson)
        : module.WasmSimulation.from_checkpoint(sourceJson, saveJson);
    const restored = performance.now();
    const state = snapshot();
    const snapshotted = performance.now();
    verifyDebugFrame(state, bundle);
    const catalog = JSON.parse(simulation.catalog_json());
    if (
      bundle.identity.application_identity &&
      catalog.application_identity !== bundle.identity.application_identity
    )
      throw new Error('Application identity mismatch');
    currentTick = 0;
    replayMs = 0;
    return {
      input_serialization_ms: serialized - started,
      runtime_restore_ms: restored - serialized,
      snapshot_ms: snapshotted - restored,
      verification_and_catalog_ms: performance.now() - snapshotted,
      total_ms: performance.now() - started,
    };
  },

  async advance({ target, actions }) {
    const started = performance.now();
    for (; currentTick < target; currentTick++) {
      simulation.action_step(1, JSON.stringify(actions[currentTick] || { actions: {} }));
      await admitTransition();
    }
    replayMs += performance.now() - started;
  },

  async frame(backend) {
    const before = snapshot();
    if (!renderer) {
      renderer = await module.ArenaRenderer.create(canvas, backend);
      resizeRenderer(canvas, renderer, 1);
      host = new GameHost(canvas, document.querySelector('#ui'));
      host.audioEnabled = false;
    }
    await loadRenderAssets(renderer, simulation, (id) => '/assets/' + id);
    configureGameCamera(renderer, simulation);
    if (bundle.camera) renderer.set_camera(JSON.stringify(bundle.camera));
    host.configure(before.active?.scene || before.scene);
    host.update(JSON.parse(simulation.host_state_json()), {
      simulation,
      running: false,
      playing: true,
      camera: JSON.parse(renderer.camera_json()),
    });
    renderer.draw(simulation);
    // Screenshot readback synchronizes presentation; no real-time replay pacing.
    const after = snapshot();
    verifyDebugFrame(after, {
      mode: bundle.mode,
      snapshot: before,
      identity: {
        state_hash: before.state_hash,
        tick: before.session_tick ?? before.tick,
        world_id: before.world_id,
        world_revision: before.world_revision,
        active_scene: before.active_scene,
        local_tick: before.active?.tick,
        transition_sequence: before.transition_sequence,
      },
    });
    return {
      state_hash: after.state_hash,
      tick: after.session_tick ?? after.tick,
      active_scene: after.active_scene ?? after.scene.id,
      backend: JSON.parse(renderer.capabilities_json()),
      camera: JSON.parse(renderer.camera_json()),
    };
  },

  finish(expectedJson) {
    const started = performance.now();
    // Transport JSON as text: Playwright's recursive object encoding is much
    // slower for solver arrays. Parse original bytes, preserving numeric values
    // (including signed zero), and retain the complete exact comparison.
    const expected = expectedJson === null ? null : JSON.parse(expectedJson);
    const parsed = performance.now();
    const state = snapshot();
    const snapshotted = performance.now();
    if (expected) verifyDebugFrame(state, expected);
    const verified = performance.now();
    const checkpointJson = expected
      ? bundle.mode === 'session'
        ? simulation.save_game(expected.session_save.label)
        : simulation.checkpoint_json()
      : null;
    const exported = performance.now();
    return {
      state_hash: state.state_hash,
      tick: state.session_tick ?? state.tick,
      replay_ms: replayMs,
      wasm_memory_bytes: wasm.memory?.buffer.byteLength ?? null,
      // Full state stays inside the worker unless requested as an exact oracle.
      checkpoint_json: checkpointJson,
      finish_timings: {
        oracle_parse_ms: parsed - started,
        snapshot_ms: snapshotted - parsed,
        comparison_ms: verified - snapshotted,
        checkpoint_export_ms: exported - verified,
        total_ms: exported - started,
      },
    };
  },
};
