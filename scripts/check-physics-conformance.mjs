// Execute the actual Rapier plugin in native Rust and browser Wasm, including continuation.
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';

const root = fileURLToPath(new URL('../', import.meta.url));
initSync({ module: readFileSync(resolve(root, 'web/pkg/engine_web_bg.wasm')) });

const jointIds = {
  door: 'a8200000-0000-4000-8000-000000000011',
  hinge: 'a8200000-0000-4000-8000-000000000012',
  lift: 'a8200000-0000-4000-8000-000000000021',
  slider: 'a8200000-0000-4000-8000-000000000022',
  ball: 'a8200000-0000-4000-8000-000000000031',
  tether: 'a8200000-0000-4000-8000-000000000032',
  assemblyA: 'a8200000-0000-4000-8000-000000000040',
  assemblyB: 'a8200000-0000-4000-8000-000000000041',
  fixed: 'a8200000-0000-4000-8000-000000000042',
};

function jointBehavior(snapshot) {
  const entities = snapshot.scene.entities;
  const state = (name) => entities[jointIds[name]].components['engine.physics_joint_state@1'];
  const position = (name) =>
    entities[jointIds[name]].components['engine.transform3d@1'].translation;
  const distance = (a, b) => Math.hypot(...a.map((value, axis) => value - b[axis]));
  const between = (value, minimum, maximum, message) => {
    assert.ok(Number.isFinite(value), `${message}: nonfinite value`);
    assert.ok(value >= minimum && value <= maximum, `${message}: ${value}`);
  };

  for (const name of ['hinge', 'slider', 'tether', 'fixed']) {
    assert.equal(state(name).enabled, true, `${name} must remain enabled`);
  }
  // Slider error measures only the constrained transverse axes; the free-axis
  // separation is checked independently against the authored travel limits.
  for (const name of ['hinge', 'slider', 'tether', 'fixed']) {
    between(state(name).anchor_error, 0, 0.08, `${name} anchor error`);
  }
  between(state('hinge').position, -1.25, 1.25, 'Hinge stays inside its limited arc');
  between(state('slider').position, -0.08, 3.58, 'Slider stays inside its travel limits');
  between(distance(position('ball'), [-5, 5.4, 4]), 2.92, 3.08, 'Spherical tether length');
  // These bodies start with different linear velocities. Independent falling
  // bodies cannot satisfy this assembly constraint merely by sharing gravity.
  between(
    distance(position('assemblyA'), position('assemblyB')),
    1.92,
    2.08,
    'Fixed assembly spacing',
  );

  if (snapshot.tick === 60) {
    assert.ok(distance(position('ball'), [-5, 2.4, 4]) > 0.2, 'Tethered ball must swing');
  }
  if (snapshot.tick >= 180) {
    between(state('hinge').position, 0.9, 1.15, 'Door motor reaches its target angle');
    between(state('slider').position, 2.75, 3.1, 'Lift motor raises against gravity');
    between(position('lift')[1], 3.55, 3.9, 'Lift world height agrees with motor travel');
  }
  if (snapshot.tick === 600) {
    for (const name of ['assemblyA', 'assemblyB']) {
      between(position(name)[1], 0.4, 0.6, `${name} settles on the floor`);
    }
  }
  return {
    tick: snapshot.tick,
    hinge_angle: state('hinge').position,
    slider_position: state('slider').position,
    ball_position: position('ball'),
    fixed_spacing: distance(position('assemblyA'), position('assemblyB')),
    anchor_errors: Object.fromEntries(
      ['hinge', 'slider', 'tether', 'fixed'].map((name) => [name, state(name).anchor_error]),
    ),
  };
}

function angularLimitFixture() {
  const source = JSON.parse(
    readFileSync(resolve(root, 'examples/physics-joints.scene.json'), 'utf8'),
  );
  source.id = 'a8200000-0000-4000-8000-000000000900';
  source.label = 'Asymmetric angular limit determinism regression';
  const joint = source.entities[jointIds.hinge].components['engine.physics_joint@1'];
  joint.limits = [0, 2.27128];
  joint.motor = {
    target_position: 0,
    target_velocity: 2,
    stiffness: 0,
    damping: 24,
    max_force: 180,
  };
  // Begin outside the upper limit, with coincident anchors. The velocity motor
  // keeps pushing against that limit after the initial correction. Rapier's
  // angular-limit preparation evaluates sin/cos at 2.27128 / 4 = 0.56782.
  // At the pinned dependency's optimization level, platform cosine differs
  // from libm_force by one ULP; removing the patch changes checkpoint tick 1.
  const angle = Math.fround(2.27128) + 0.01;
  const door = source.entities[jointIds.door].components['engine.transform3d@1'];
  door.rotation = [0, Math.sin(angle / 2), 0, Math.cos(angle / 2)];
  door.translation = [-7 + 1.5 * Math.cos(angle), 1.8, -4 - 1.5 * Math.sin(angle)];
  const scratch = resolve(root, '.engine/scratch/physics-conformance');
  mkdirSync(scratch, { recursive: true });
  const filename = resolve(scratch, 'angular-limit.scene.json');
  writeFileSync(filename, JSON.stringify(source, null, 2) + '\n');
  return filename;
}

function angularLimitBehavior(snapshot) {
  const state = snapshot.scene.entities[jointIds.hinge].components['engine.physics_joint_state@1'];
  assert.equal(state.enabled, true);
  assert.ok(state.anchor_error <= 0.08, `Angular limit anchor error: ${state.anchor_error}`);
  if (snapshot.tick === 0) {
    assert.ok(state.position > 2.28, 'Regression must begin outside the upper angular limit');
  }
  if (snapshot.tick >= 60) {
    assert.ok(
      state.position >= 2.24 && state.position <= 2.3,
      `Velocity motor must press against the 2.27128 rad limit: ${state.position}`,
    );
  }
  return { tick: snapshot.tick, ...state };
}

const coinIds = [2, 3, 4, 5, 6, 7].map((n) => `a8200000-0000-4000-8000-00000000000${n}`);

function coinBehavior(snapshot) {
  const heights = coinIds.map(
    (id) => snapshot.scene.entities[id].components['engine.transform3d@1'].translation[1],
  );
  const minY = Math.min(...heights);
  // The floor is at y = -0.03 and a resting coin's centre is 0.02 above it.
  assert.ok(minY > -0.1, `A coin fell through the two-sided mesh: ${heights}`);
  if (snapshot.tick === 600) {
    for (const y of heights) {
      assert.ok(
        Math.abs(y + 0.01) <= 0.003,
        `Coin must rest on the mesh at y = -0.01: ${heights}`,
      );
    }
  }
  return { tick: snapshot.tick, min_y: minY };
}

function checkScene(filename, observeBehavior = null) {
  const scene = resolve(root, filename);
  const source = readFileSync(scene, 'utf8');
  const runNative = (ticks) => {
    const envelope = JSON.parse(
      execFileSync(
        resolve(root, 'target/debug/engine'),
        ['simulate', scene, '--ticks', String(ticks), '--seed', '17'],
        { maxBuffer: 32 * 1024 * 1024, timeout: 120000 },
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
    const behavior = [];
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
      const completeState = JSON.parse(simulation.state_json());
      assert.deepEqual(
        JSON.parse(browserSimulation.state_json()),
        completeState,
        `Complete browser-normalized physics state differs at tick ${tick}`,
      );
      if (observeBehavior) behavior.push(observeBehavior(completeState));
      if (tick === 180) {
        checkpoint = JSON.stringify(native.checkpoint);
        save = JSON.stringify(JSON.parse(simulation.save_game('Physics continuation regression')));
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
        'native/Wasm compatibility snapshots and complete checkpoints',
        'Rapier backend checkpoints',
        'native checkpoint continued in Wasm',
        'dynamic body motion',
        ...(filename.includes('physics-mesh')
          ? ['mesh pseudo normals at startup and contact']
          : []),
        ...(observeBehavior === jointBehavior
          ? ['limited hinge and lift motors', 'spherical tether swing', 'fixed assembly constraint']
          : []),
        ...(observeBehavior === angularLimitBehavior
          ? ['asymmetric angular limit with sustained velocity motor and initial violation']
          : []),
        ...(observeBehavior === coinBehavior ? ['thin hulls rest on a two-sided mesh'] : []),
        'saved state continuation',
      ],
      hashes,
      ...(behavior.length ? { behavior } : {}),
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
      scenes: [
        checkScene('examples/physics.scene.json'),
        checkScene('examples/physics-mesh.scene.json'),
        checkScene('examples/physics-coins.scene.json', coinBehavior),
        checkScene('examples/physics-joints.scene.json', jointBehavior),
        checkScene(angularLimitFixture(), angularLimitBehavior),
      ],
    },
    null,
    2,
  ),
);
