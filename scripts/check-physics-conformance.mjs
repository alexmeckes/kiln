// Execute the actual Rapier plugin in native Rust and browser Wasm, including continuation.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';

const root = fileURLToPath(new URL('../', import.meta.url));
initSync({ module: readFileSync(resolve(root, 'web/pkg/engine_web_bg.wasm')) });
function checkScene(filename) {
  const scene = resolve(root, filename);
  const source = readFileSync(scene, 'utf8');
  const runNative = (ticks) => {
    const envelope = JSON.parse(
      execFileSync(
        resolve(root, 'target/debug/engine'),
        ['simulate', scene, '--ticks', String(ticks), '--seed', '17'],
        { maxBuffer: 32 * 1024 * 1024 },
      ),
    );
    assert.equal(envelope.ok, true);
    return envelope.result;
  };
  // The editor parses authoring JSON into objects and serializes it for Wasm.
  // Cover this actual browser path, where 1.0 becomes 1 and signed zero becomes0.
  const browserSource = JSON.stringify(JSON.parse(source));
  const simulation = new WasmSimulation(source, 17),
    browserSimulation = new WasmSimulation(browserSource, 17),
    restored = new WasmSimulation(browserSource, 99),
    saved = new WasmSimulation(browserSource, 31);
  try {
    let previous = 0,
      checkpoint,
      save;
    let observedMeshContact = false;
    const hashes = [];
    for (const tick of [0, 1, 60, 180, 600]) {
      simulation.action_step(tick - previous, '{"actions":{}}');
      browserSimulation.action_step(tick - previous, '{"actions":{}}');
      const native = runNative(tick),
        actual = JSON.parse(simulation.snapshot_json());
      assert.deepEqual(actual, native.snapshot, `Physics native/Wasm mismatch at tick ${tick}`);
      assert.deepEqual(
        JSON.parse(browserSimulation.snapshot_json()),
        native.snapshot,
        `Browser-normalized source mismatch at tick ${tick}`,
      );
      assert.deepEqual(
        JSON.parse(browserSimulation.checkpoint_json()),
        native.checkpoint,
        `Browser-normalized source checkpoint mismatch at tick ${tick}`,
      );
      // Backend contact manifolds and solver data are included, not only visible poses.
      assert.deepEqual(
        JSON.parse(simulation.checkpoint_json()),
        native.checkpoint,
        `Physics checkpoint mismatch at tick ${tick}`,
      );
      if (tick === 180) {
        checkpoint = JSON.stringify(native.checkpoint);
        save = JSON.stringify(JSON.parse(simulation.save_game('Mesh contact regression')));
      }
      if (filename.includes('physics-mesh')) {
        const mesh = 'a8100000-0000-4000-8000-000000000002';
        const ball = 'a8100000-0000-4000-8000-000000000003';
        const contacts = JSON.parse(simulation.state_json()).resources['engine.physics.state@1']
          .contacts;
        observedMeshContact ||= contacts.some((pair) => pair.includes(mesh) && pair.includes(ball));
      }
      hashes.push({ tick, state_hash: actual.state_hash });
      previous = tick;
    }
    restored.restore_checkpoint(checkpoint);
    restored.action_step(600 - 180, '{"actions":{}}');
    assert.deepEqual(
      JSON.parse(restored.state_json()),
      JSON.parse(simulation.state_json()),
      'Native physics checkpoint continuation differs in Wasm',
    );
    saved.load_game(save);
    saved.action_step(600 - 180, '{"actions":{}}');
    assert.deepEqual(
      JSON.parse(saved.state_json()),
      JSON.parse(simulation.state_json()),
      'Saved physics state continuation differs',
    );
    if (filename.includes('physics-mesh'))
      assert.equal(observedMeshContact, true, 'Ball must contact the wedge');
    const original = JSON.parse(source);
    const body = Object.keys(original.entities).find(
      (id) => original.entities[id].components['engine.rigid_body@1']?.kind === 'dynamic',
    );
    const final = JSON.parse(simulation.state_json());
    assert.notDeepEqual(
      final.scene.entities[body].components['engine.transform3d@1'],
      original.entities[body].components['engine.transform3d@1'],
      'Physics body did not move',
    );
    return {
      ok: true,
      scene: JSON.parse(source).label,
      checks: [
        'browser-normalized source revisions and complete state',
        'native/Wasm complete snapshots',
        'Rapier backend checkpoints',
        'native checkpoint continued in Wasm',
        'dynamic body motion',
        ...(filename.includes('physics-mesh')
          ? ['mesh pseudo normals at startup and contact']
          : []),
        'saved state continuation',
      ],
      hashes,
    };
  } finally {
    simulation.free();
    browserSimulation.free();
    restored.free();
    saved.free();
  }
}
console.log(
  JSON.stringify(
    {
      ok: true,
      scenes: ['examples/physics.scene.json', 'examples/physics-mesh.scene.json'].map(checkScene),
    },
    null,
    2,
  ),
);
