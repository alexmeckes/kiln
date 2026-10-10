// Public Wasm candidate admission, rendering and restoration. No project writes.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { resizeRenderer } from '/player-runtime.js';
const uuid = (n) => `92000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const [base, other, layer, meta, actor, floor, out, back] = Array.from({ length: 8 }, (_, i) =>
  uuid(i + 1),
);
const transform = (translation, scale) => ({ translation, rotation: [0, 0, 0, 1], scale });
const body = (kind) => ({
  kind,
  mass: 1,
  restitution: 0.2,
  friction: 0.6,
  velocity: [0, 0, 0],
  gravity_scale: 1,
});
const entity = (components) => ({ label: 'Contract entity', parent: null, components });
const scene = (id, entities) => ({ schema_version: 1, id, label: 'Composition', entities });
const source = JSON.stringify({
  format: 'engine-world',
  version: 1,
  root_scene: base,
  scenes: {
    [base]: scene(base, {
      [meta]: entity({
        'engine.world@1': {
          entry_scene: base,
          scenes: {
            [base]: { path: 'scenes/base.scene.json' },
            [other]: { path: 'scenes/other.scene.json' },
            [layer]: { path: 'scenes/layer.scene.json' },
          },
          transitions: {
            [out]: { label: 'Out', from: base, to: other },
            [back]: { label: 'Back', from: other, to: base },
          },
        },
        'engine.scene_layers@1': {
          layers: { [layer]: { active_in: [base, other], initially_loaded: false } },
        },
      }),
      [actor]: entity({
        'engine.transform3d@1': transform([0, 3, 0], [0.5, 0.5, 0.5]),
        'engine.rigid_body@1': body('dynamic'),
        'engine.collider@1': { shape: 'sphere', sensor: false },
        'engine.shape@1': { kind: 'sphere', color: [0.2, 0.8, 1] },
        'engine.persistent_entity@1': {},
      }),
    }),
    [other]: scene(other, {}),
    [layer]: scene(layer, {
      [floor]: entity({
        'engine.transform3d@1': transform([0, 0, 0], [8, 0.2, 8]),
        'engine.rigid_body@1': body('fixed'),
        'engine.collider@1': { shape: 'box', sensor: false },
        'engine.shape@1': { kind: 'box', color: [0.6, 0.6, 0.7] },
      }),
    }),
  },
});
const result = document.querySelector('#result');
const canvas = document.querySelector('#canvas');
const button = document.querySelector('#run');
try {
  await init();
  initialize();
  const renderer = await ArenaRenderer.create(
    canvas,
    new URL(location.href).searchParams.get('backend') || 'webgpu',
  );
  resizeRenderer(canvas, renderer, 1);
  renderer.set_camera(
    JSON.stringify({
      projection: 'orthographic',
      target: [0, 1, 0],
      yaw: 0.5,
      pitch: 0.4,
      distance: 12,
      ortho_height: 7,
      fov_y: 0.8,
      near: 0.05,
      far: 100,
    }),
  );
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  async function run() {
    button.disabled = true;
    const simulation = new WasmSimulation(source, 41);
    let restored;
    const stages = [];
    const status = () => JSON.parse(simulation.session_status_json());
    async function admit(prepare) {
      const before = simulation.state_json();
      const ticket = JSON.parse(prepare(status().epoch));
      if (simulation.state_json() !== before)
        throw new Error('Preparation changed authoritative source');
      const candidate = simulation.take_prepared(ticket.epoch);
      try {
        renderer.draw(candidate);
        await new Promise(requestAnimationFrame);
        renderer.draw(candidate);
      } catch (error) {
        candidate.free();
        throw error;
      }
      simulation.activate_prepared(candidate);
      renderer.draw(simulation);
      stages.push({
        kind: ticket.kind,
        active_scene: status().active_scene,
        loaded: status().loaded_layers,
        tick: simulation.current_tick(),
      });
    }
    try {
      await admit((epoch) =>
        simulation.prepare_layers(JSON.stringify({ load: [layer], unload: [] }), epoch),
      );
      simulation.action_step(75, JSON.stringify({ actions: {} }));
      const state = JSON.parse(simulation.state_json());
      const y =
        state.active.scene.entities[actor].components['engine.transform3d@1'].translation[1];
      if (y < 0.3 || y > 0.4) throw new Error(`Base body did not land on additive floor: ${y}`);
      const save = simulation.save_game('Composed browser proof');
      restored = WasmSimulation.from_session_save(source, save);
      if (restored.state_json() !== simulation.state_json())
        throw new Error('Full session save restore mismatch');
      await admit((epoch) =>
        simulation.prepare_layers(JSON.stringify({ load: [], unload: [layer] }), epoch),
      );
      for (const edge of [out, back])
        await admit((epoch) => simulation.prepare_transition(edge, epoch));
      if (simulation.current_tick() !== 75) throw new Error('Persistent clock reset');
      await admit((epoch) =>
        simulation.prepare_layers(JSON.stringify({ load: [layer], unload: [] }), epoch),
      );
      renderer.draw(simulation);
      result.textContent = JSON.stringify(
        {
          passed: true,
          backend: JSON.parse(renderer.capabilities_json()).backend,
          frozen_source: true,
          floor_contact_y: y,
          exact_save_restore: true,
          persistent_tick: simulation.current_tick(),
          stages,
        },
        null,
        2,
      );
    } finally {
      simulation.free();
      restored?.free();
      button.disabled = false;
    }
  }
  button.addEventListener('click', () =>
    run().catch((error) => {
      result.textContent = String(error);
    }),
  );
  await run();
} catch (error) {
  result.textContent = String(error);
  console.error(error);
}
