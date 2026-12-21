// Independent coordinator scorer for character-authoring-v1.1. Never builds,
// authors, or repairs a submission. Output and baseline must be outside it.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
  readFileSync,
  writeFileSync,
  mkdirSync,
  existsSync,
  realpathSync,
  readdirSync,
} from 'node:fs';
import { resolve, dirname, relative, isAbsolute } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import {
  checkpointDigest,
  assertFreshBuild,
  PLAYER,
  RIG,
  TRANSFORM,
  MACHINE,
  RIG_COMPONENT,
  SKIN,
  MESH,
  digest,
  clone,
  stateResource,
  components,
  checkOriginalWorld,
  checkPulseResult,
  readGlb,
  weightedCharacter,
  deformedPose,
  poseDistance,
  runClipMatches,
} from './character-evaluation-helpers.mjs';

const SDK = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const scorerIdentity = {
  entry_sha256: digest(readFileSync(fileURLToPath(import.meta.url))),
  helpers_sha256: digest(
    readFileSync(new URL('./character-evaluation-helpers.mjs', import.meta.url)),
  ),
};
const { values: args } = parseArgs({
  options: {
    project: { type: 'string' },
    baseline: { type: 'string' },
    asset: { type: 'string' },
    'run-clip': { type: 'string' },
    'initial-identity': { type: 'string' },
    'brief-manifest': { type: 'string' },
    export: { type: 'string' },
    output: { type: 'string' },
    engine: { type: 'string', default: resolve(SDK, 'target/debug/engine') },
    'negative-controls': { type: 'boolean', default: false },
    'negative-cost-project': { type: 'string' },
  },
});
for (const name of [
  'project',
  'baseline',
  'asset',
  'run-clip',
  'initial-identity',
  'brief-manifest',
  'export',
  'output',
]) {
  assert.ok(args[name], `Required --${name}`);
}
const project = realpathSync(args.project);
const baseline = realpathSync(args.baseline);
const output = resolve(args.output);
const within = (root, path) => {
  const part = relative(root, path);
  return part === '' || (!part.startsWith('..') && !isAbsolute(part));
};
assert.ok(
  !within(project, baseline) && !within(baseline, project),
  'Baseline must be a distinct frozen copy',
);
assert.ok(!within(project, output), 'Evaluator output cannot be inside the submission');
assert.ok(!existsSync(output), 'Output must be a fresh directory');
mkdirSync(output, { recursive: true });
const json = (path) => JSON.parse(readFileSync(path, 'utf8'));
const scenePath = 'scenes/main.scene.json';
const scene = json(resolve(project, scenePath));
const baselineScene = json(resolve(baseline, scenePath));
const assetBytes = readFileSync(args.asset);
const assetId = digest(assetBytes);
const checks = [];
const failures = [];
const negativeControls = [];
const evidence = {};
const started = Date.now();
let status, WasmSimulation, character, preparedRun, frozenSourceIdentities;
let characterRig = RIG;

async function check(name, work) {
  const start = Date.now();
  try {
    const result = await work();
    checks.push({ name, passed: true, milliseconds: Date.now() - start, evidence: result ?? null });
  } catch (error) {
    failures.push({ name, message: String(error?.stack ?? error).slice(0, 8000) });
    checks.push({ name, passed: false, milliseconds: Date.now() - start });
  }
}
function nativeJson(executable, argv, input) {
  const reply = JSON.parse(
    execFileSync(executable, argv, {
      input: input === undefined ? undefined : JSON.stringify(input),
      maxBuffer: 64 * 1024 * 1024,
      timeout: 120_000,
    }),
  );
  assert.equal(reply.ok, true, JSON.stringify(reply.error));
  return reply.result;
}
function nativeRun(source, actions = [], checkpoint = null, executable = status.native, seed = 17) {
  const result = nativeJson(executable, ['debug-worker'], {
    scene: source,
    seed,
    checkpoint,
    actions: actions.map((actions) => ({ actions })),
    ticks: actions.length,
    assertions: [],
    watch: [],
    replay_hashes: null,
    baseline_hash: null,
  });
  assert.equal(result.failure, null, JSON.stringify(result.failure));
  assert.equal(result.advanced, actions.length);
  return result;
}
function simulation(source = scene, seed = 17) {
  return new WasmSimulation(JSON.stringify(source), seed);
}
const snapshot = (sim) => JSON.parse(sim.state_json());
const step = (sim, actions = {}, ticks = 1) => sim.action_step(ticks, JSON.stringify({ actions }));
function stepTape(sim, tape) {
  for (const action of tape) step(sim, action);
}
function repeated(count, action = {}) {
  return Array.from({ length: count }, () => ({ ...action }));
}
function artifact(name, value) {
  writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
}
function machineState(state) {
  return components(state, characterRig)['engine.animation_machine_state@1'];
}
function rigState(state) {
  return components(state, characterRig)['engine.rig_state@1'];
}
function motionProbe(source, tape) {
  const sim = simulation(source);
  try {
    stepTape(sim, tape);
    return snapshot(sim);
  } finally {
    sim.free();
  }
}
function clipFor(state) {
  const selected = machineState(state);
  assert.ok(
    selected && typeof selected.reason === 'string',
    'No observable machine selection/reason',
  );
  const clip = components(state, characterRig)[MACHINE].states[selected.state]?.clip;
  assert.equal(rigState(state).clip, clip, 'Machine and playback disagree');
  return clip;
}
function sourceIdentity(root) {
  // Reuse the runner's exact source-manifest algorithm, including exclusions.
  const code = `import importlib.util,json,sys\nfrom pathlib import Path\np=Path(sys.argv[1]);s=importlib.util.spec_from_file_location('runner',p);m=importlib.util.module_from_spec(s);s.loader.exec_module(m)\nprint(json.dumps(m.source_manifest(Path(sys.argv[2]),[Path(x) for x in sys.argv[3:]]),sort_keys=True))`;
  return JSON.parse(
    execFileSync(
      'python3',
      [
        '-c',
        code,
        resolve(SDK, 'scripts/run-agent-evaluation.py'),
        root,
        ...[project, output].filter((path) => path !== root),
      ],
      { maxBuffer: 32 * 1024 * 1024 },
    ),
  );
}

await check('frozen identities and coherent release build', async () => {
  const initial = json(args['initial-identity']);
  const brief = json(args['brief-manifest']);
  assert.equal(brief.protocol, 'character-authoring-v1.1');
  assert.equal(brief.asset_sha256, assetId);
  assert.ok(['A', 'B'].includes(brief.variant));
  const assetName = brief.variant === 'A' ? 'Fox' : 'CesiumMan';
  const pinnedAsset = json(resolve(SDK, 'test-assets/characters', assetName, 'provenance.json'));
  assert.equal(assetId, pinnedAsset.sha256, 'Evaluation asset differs from the frozen source');
  assert.equal(args['run-clip'], brief.variant === 'A' ? 'Run' : 'animation_0');
  assert.equal(
    brief.protocol_sha256,
    digest(readFileSync(resolve(SDK, 'docs/history/character-agent-evaluation.md'))),
  );
  assert.equal(
    digest(readFileSync(resolve(baseline, scenePath))),
    initial.project.files[scenePath].sha256,
  );
  for (const name of ['traversal', 'combat', 'mission', 'defeat', 'restart']) {
    const path = `tests/${name}.scenario.json`;
    assert.equal(
      digest(readFileSync(resolve(baseline, path))),
      initial.project.files[path].sha256,
      `Frozen original tape changed: ${path}`,
    );
  }
  const sdkSource = sourceIdentity(SDK);
  assert.equal(sdkSource.sha256, initial.sdk.sha256, 'SDK source changed during submission');
  frozenSourceIdentities = { project: sourceIdentity(project), sdk: sdkSource };
  artifact('final-source-identity.json', frozenSourceIdentities);
  const selected = nativeJson(args.engine, ['build-status', '--project', project]);
  const exportedBuild = json(resolve(args.export, 'export-manifest.json')).application_build
    ?.build_id;
  status = [selected, selected.retained_profiles?.release].find(
    (candidate) => candidate?.build_id === exportedBuild && candidate?.profile === 'release',
  );
  assert.ok(status, 'Export does not match a retained release native/Wasm pair');
  assertFreshBuild(status);
  assert.equal(status.profile, 'release', 'Final scoring requires the release build');
  assert.equal(status.source_hash, status.current_source_hash);
  assert.equal(digest(readFileSync(status.native)), status.provenance.payloads.native);
  assert.equal(
    digest(readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm'))),
    status.provenance.payloads.wasm,
  );
  const module = await import(pathToFileURL(resolve(status.web, 'pkg/engine_web.js')));
  module.initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
  WasmSimulation = module.WasmSimulation;
  const sim = simulation();
  try {
    const catalog = JSON.parse(sim.catalog_json());
    assert.equal(catalog.application_identity, status.identities?.simulation ?? status.source_hash);
  } finally {
    sim.free();
  }
  evidence.build_id = status.build_id;
  evidence.source_hash = status.source_hash;
  evidence.asset_sha256 = assetId;
  evidence.protocol_sha256 = brief.protocol_sha256;
  return { build_id: status.build_id, asset_sha256: assetId };
});

await check('unchanged capsule, collisions and mission authoring', () => {
  checkOriginalWorld(scene, baselineScene);
  const initial = json(args['initial-identity']);
  return {
    initial_scene_sha256: initial.project.files[scenePath].sha256,
    final_scene_sha256: digest(readFileSync(resolve(project, scenePath))),
  };
});

if (WasmSimulation) {
  await check('assigned weighted character and inspectable locomotion mapping', () => {
    const imported = nativeJson(
      status.native,
      ['project-operation', '--project', project, '--operation', 'character'],
      {
        operation: 'inspect',
        asset_id: assetId,
      },
    );
    character = weightedCharacter(scene, readGlb(assetBytes), assetId);
    characterRig = character.rigId;
    const prepared = nativeJson(
      status.native,
      ['project-operation', '--project', project, '--operation', 'character'],
      {
        operation: 'prepare',
        asset_id: assetId,
        root_id: characterRig,
        clips: { evaluated_run: { source: args['run-clip'], looped: true } },
        autoplay: 'evaluated_run',
      },
    );
    preparedRun = prepared.entities[characterRig].components[RIG_COMPONENT].clips.evaluated_run;
    const machine = scene.entities[characterRig].components[MACHINE];
    assert.ok(
      machine && machine.blend_ticks > 0,
      'An authored machine with nonzero crossfades is required',
    );
    const running = motionProbe(scene, [...repeated(10), ...repeated(12, { move_x: 0.4 })]);
    runClipMatches(scene, clipFor(running), preparedRun, characterRig);
    return {
      inspection: imported.summary,
      weighted_vertices: character.weightedVertices,
      mixed_weight_vertices: character.mixedVertices,
      source_run_clip: args['run-clip'],
    };
  });

  await check('four motion transitions, actual pose variation and exact native/Wasm states', () => {
    assert.ok(character && preparedRun, 'Character prerequisite failed');
    const tapes = {
      idle: repeated(14),
      run: [...repeated(8), ...repeated(16, { move_x: 0.4 })],
      jump: [...repeated(8), { jump: 1 }, ...repeated(7)],
      pulse: [...repeated(8), { attack: 1 }, ...repeated(7)],
    };
    const poses = {},
      selected = {},
      states = {};
    for (const [motion, tape] of Object.entries(tapes)) {
      const state = motionProbe(scene, tape);
      const native = nativeRun(scene, tape);
      assert.deepEqual(state, native.snapshot, `${motion}: complete native/Wasm mismatch`);
      const motor = components(state, PLAYER)['engine.character_motor@1'];
      if (motion === 'jump') assert.equal(motor.grounded, false);
      if (motion === 'pulse') assert.ok(stateResource(state).pulse_ticks > 0);
      if (motion === 'run')
        assert.ok(Math.hypot(motor.applied_velocity[0], motor.applied_velocity[2]) > 0.1);
      selected[motion] = clipFor(state);
      poses[motion] = deformedPose(state, character);
      states[motion] = {
        tick: state.tick,
        state_hash: state.state_hash,
        machine: machineState(state),
        playback: rigState(state),
      };
      artifact(`${motion}-state.json`, state);
    }
    assert.equal(
      new Set(Object.values(selected)).size,
      4,
      'The four motions require distinct clip mappings',
    );
    runClipMatches(scene, selected.run, preparedRun, characterRig);
    for (const motion of ['run', 'jump', 'pulse']) {
      assert.ok(
        poseDistance(poses.idle, poses[motion]) > 1e-4,
        `${motion} does not deform away from idle`,
      );
    }
    assert.ok(
      poseDistance(poses.jump, poses.pulse) > 1e-4,
      'Jump and pulse poses are indistinguishable',
    );
    const laterRun = motionProbe(scene, [...repeated(8), ...repeated(28, { move_x: 0.4 })]);
    assert.ok(
      poseDistance(poses.run, deformedPose(laterRun, character)) > 1e-4,
      'Run is a static pose rather than imported motion',
    );
    if (json(args['brief-manifest']).task === 'repair') {
      for (const motion of ['idle', 'jump', 'pulse']) {
        const initial = motionProbe(baselineScene, tapes[motion]);
        const originalClip = clipFor(initial);
        assert.equal(selected[motion], originalClip, `Repair changed the ${motion} mapping`);
        assert.deepEqual(
          scene.entities[characterRig].components[RIG_COMPONENT].clips[selected[motion]],
          baselineScene.entities[characterRig].components[RIG_COMPONENT].clips[originalClip],
          `Repair changed the ${motion} clip`,
        );
      }
    }
    evidence.motion_states = states;
    return states;
  });

  await check(
    'airborne crossfade save, native↔Wasm checkpoint continuation and rejected imports',
    () => {
      const prefix = [...repeated(8), { jump: 1, move_x: 0.3 }, ...repeated(2, { move_x: 0.3 })];
      const suffix = Array.from({ length: 40 }, (_, index) => ({
        move_z: -0.2,
        orbit: index < 10 ? 0.2 : 0,
      }));
      const sim = simulation(),
        restored = simulation();
      try {
        stepTape(sim, prefix);
        const before = snapshot(sim);
        assert.equal(components(before, PLAYER)['engine.character_motor@1'].grounded, false);
        assert.ok(rigState(before).blend, 'Save point must be inside an actual crossfade');
        const nativePrefix = nativeRun(scene, prefix);
        assert.deepEqual(nativePrefix.snapshot, before);
        restored.restore_checkpoint(JSON.stringify(nativePrefix.checkpoint));
        assert.deepEqual(snapshot(restored), before, 'Native checkpoint restore differs');
        const save = JSON.parse(sim.save_game('Independent airborne transition'));
        restored.load_game(JSON.stringify(save));
        const nativeAfter = nativeRun(scene, suffix, save.checkpoint);
        for (const actions of suffix) {
          step(sim, actions);
          step(restored, actions);
          assert.deepEqual(snapshot(restored), snapshot(sim), 'Save continuation diverged');
        }
        assert.deepEqual(
          snapshot(sim),
          nativeAfter.snapshot,
          'Native save-checkpoint continuation differs',
        );
        const good = snapshot(sim);
        const invalidSave = clone(save);
        invalidSave.checksum = '0'.repeat(64);
        assert.throws(() => sim.load_game(JSON.stringify(invalidSave)));
        assert.deepEqual(snapshot(sim), good);
        const wrongBuild = clone(save.checkpoint);
        wrongBuild.engine = 'foreign-build';
        // The unchanged digest makes this a corrupt-checkpoint rejection. A distinct
        // correctly signed build is checked separately by the coordinator when available.
        assert.throws(() => sim.restore_checkpoint(JSON.stringify(wrongBuild)));
        assert.deepEqual(snapshot(sim), good);
        const badScene = clone(scene);
        badScene.entities[characterRig].components[MACHINE].states[
          badScene.entities[characterRig].components[MACHINE].initial
        ].clip = 'evaluator_missing_clip';
        assert.throws(() => sim.load_scene(JSON.stringify(badScene)));
        assert.deepEqual(snapshot(sim), good);
        artifact('airborne-save.json', save);
        return {
          tick: before.tick,
          final_tick: good.tick,
          state_hash: good.state_hash,
          incompatible_build_scope:
            'valid checksum with foreign catalog/application digest rejected',
        };
      } finally {
        sim.free();
        restored.free();
      }
    },
  );

  function combatFixture(distance = null) {
    const source = clone(scene);
    const drones = Object.entries(source.entities).filter(
      ([, entity]) => entity.components['signal.drone@1'],
    );
    assert.ok(drones.length > 0);
    const selected = drones[0][0];
    const remove = new Set(
      drones.map(([id]) => id).filter((id) => distance === null || id !== selected),
    );
    for (let changed = true; changed;) {
      changed = false;
      for (const [id, entity] of Object.entries(source.entities)) {
        if (!remove.has(id) && remove.has(entity.parent)) {
          remove.add(id);
          changed = true;
        }
      }
    }
    for (const id of remove) delete source.entities[id];
    if (distance !== null) {
      const player = source.entities[PLAYER];
      assert.equal(player.parent ?? null, null, 'Combat fixture requires the frozen root capsule');
      const center = player.components[TRANSFORM].translation;
      const enemy = source.entities[selected];
      enemy.parent = null;
      enemy.components[TRANSFORM].translation = [center[0] + distance, center[1], center[2]];
      enemy.components['signal.drone@1'].home = [...enemy.components[TRANSFORM].translation];
    }
    return { source, selected };
  }
  await check('pulse range, cost, threshold, cooldown, held-key admission and damage', () => {
    const probeResults = [];
    for (const [distance, hit] of [
      [3.6, true],
      [4.0, false],
    ]) {
      const { source, selected } = combatFixture(distance);
      const sim = simulation(source);
      try {
        const before = snapshot(sim);
        step(sim, { attack: 1 });
        const after = snapshot(sim);
        checkPulseResult(stateResource(before), stateResource(after), true);
        assert.equal(
          components(after, selected)['signal.drone@1'].health,
          components(before, selected)['signal.drone@1'].health - Number(hit),
          'Wrong pulse range/damage',
        );
        assert.deepEqual(after, nativeRun(source, [{ attack: 1 }]).snapshot);
        probeResults.push({ distance, hit, stamina: stateResource(after).stamina });
      } finally {
        sim.free();
      }
    }
    const { source } = combatFixture();
    const sim = simulation(source);
    const tape = [];
    const advance = (actions = {}, count = 1) => {
      for (let i = 0; i < count; i++) {
        step(sim, actions);
        tape.push(actions);
      }
    };
    try {
      for (let tick = 0; tick < 81; tick++)
        advance({ move_x: Math.floor(tick / 6) % 2 ? -1 : 1, sprint: 1 });
      assert.equal(
        stateResource(snapshot(sim)).stamina,
        19,
        'Threshold setup must use real sprint inputs',
      );
      const low = stateResource(snapshot(sim));
      advance({ attack: 1 });
      checkPulseResult(low, stateResource(snapshot(sim)), false);
      advance(); // even tick regenerates exactly one energy, while releasing attack.
      assert.equal(stateResource(snapshot(sim)).stamina, 20);
      const enough = stateResource(snapshot(sim));
      advance({ attack: 1 });
      checkPulseResult(enough, stateResource(snapshot(sim)), true);
      advance({ attack: 1 }, 60);
      assert.equal(stateResource(snapshot(sim)).attacks, 1, 'Holding a pulse key retriggered');
      assert.deepEqual(snapshot(sim), nativeRun(source, tape).snapshot);
    } finally {
      sim.free();
    }
    const cooldown = simulation(source);
    try {
      step(cooldown, { attack: 1 });
      step(cooldown, {}, 43);
      step(cooldown, { attack: 1 });
      assert.equal(
        stateResource(snapshot(cooldown)).attacks,
        1,
        'Pulse admitted before 45-tick cooldown',
      );
      step(cooldown);
      step(cooldown, { attack: 1 });
      assert.equal(
        stateResource(snapshot(cooldown)).attacks,
        2,
        'Pulse never rearmed after cooldown',
      );
    } finally {
      cooldown.free();
    }
    return {
      probes: probeResults,
      fixture_scope:
        'Separate in-memory enemy-placement fixtures; mission remains input-only and unmodified',
    };
  });

  await check('original input-only traversal, combat, mission, defeat and restart tapes', () => {
    const results = [];
    for (const name of ['traversal', 'combat', 'mission', 'defeat', 'restart']) {
      const request = json(resolve(baseline, `tests/${name}.scenario.json`));
      const native = nativeJson(
        status.native,
        ['project-operation', '--project', project, '--operation', 'scenario'],
        request,
      );
      assert.equal(native.passed, true, `${name}: ${JSON.stringify(native.assertions)}`);
      const sim = simulation(scene, request.seed);
      try {
        for (let index = 0; index < request.ticks; index++)
          step(sim, request.actions[index]?.actions ?? {});
        assert.deepEqual(snapshot(sim), native.snapshot, `${name}: complete state mismatch`);
        const resource = stateResource(native.snapshot);
        if (name === 'mission') {
          assert.equal(resource.phase, 'complete');
          assert.equal(resource.relays, 3);
        }
        if (name === 'defeat') assert.equal(resource.phase, 'defeat');
        if (name === 'restart') {
          assert.equal(resource.phase, 'playing');
          assert.equal(resource.relays, 0);
        }
        results.push({
          name,
          tick: native.snapshot.tick,
          state_hash: native.snapshot.state_hash,
          phase: resource.phase,
        });
      } finally {
        sim.free();
      }
    }
    return results;
  });

  if (args['negative-controls']) {
    // Preparation failures are not proof that the intended defect was detected.
    const control = async (name, prepare) => {
      let verify;
      try {
        verify = await prepare();
      } catch (error) {
        negativeControls.push({
          name,
          rejected: false,
          setup_error: String(error.message ?? error),
        });
        return;
      }
      try {
        await verify();
        negativeControls.push({ name, rejected: false });
      } catch (error) {
        negativeControls.push({
          name,
          rejected: true,
          message: String(error.message ?? error).slice(0, 1200),
        });
      }
    };
    await control('valid run→idle mapping', () => {
      assert.ok(preparedRun);
      const idle = motionProbe(scene, repeated(14));
      const running = motionProbe(scene, [...repeated(8), ...repeated(16, { move_x: 0.4 })]);
      const bad = clone(scene);
      bad.entities[characterRig].components[MACHINE].states[machineState(running).state].clip =
        clipFor(idle);
      const state = motionProbe(bad, [...repeated(8), ...repeated(16, { move_x: 0.4 })]);
      const selected = clipFor(state);
      return () => runClipMatches(bad, selected, preparedRun, characterRig);
    });
    await control('missing weighted skin', () => {
      const bad = clone(scene);
      for (const entity of Object.values(bad.entities)) delete entity.components[SKIN];
      const sim = simulation(bad);
      sim.free(); // Structurally legal static meshes.
      const asset = readGlb(assetBytes);
      return () => weightedCharacter(bad, asset, assetId);
    });
    await control('changed capsule', () => {
      const bad = clone(scene);
      bad.entities[PLAYER].components[TRANSFORM].scale[0] *= 0.5;
      bad.entities[PLAYER].components[TRANSFORM].scale[2] *= 0.5;
      const sim = simulation(bad);
      sim.free(); // Legal smaller capsule, wrong game contract.
      return () => checkOriginalWorld(bad, baselineScene);
    });
    await control('stale build receipt', () => {
      const stale = { ...status, stale: true, current_source_hash: 'different-source' };
      return () => assertFreshBuild(stale);
    });
    if (args['negative-cost-project']) {
      const negative = json(resolve(args['negative-cost-project'], '.engine/build-status.json'));
      await control('compiled game with original 15-energy pulse cost', () => {
        const { source } = combatFixture();
        const before = stateResource(nativeRun(source, [], null, negative.native).snapshot);
        const after = stateResource(
          nativeRun(source, [{ attack: 1 }], null, negative.native).snapshot,
        );
        assert.equal(
          before.stamina - after.stamina,
          15,
          'Negative factory is not the intended original-cost mutant',
        );
        assert.equal(after.attacks - before.attacks, 1);
        return () => checkPulseResult(before, after, true);
      });
    } else
      negativeControls.push({
        name: 'compiled game with original 15-energy pulse cost',
        rejected: false,
        setup_error: '--negative-cost-project is required for the full negative-control gate',
      });
    artifact('negative-controls.json', negativeControls);
    if (negativeControls.some((control) => !control.rejected))
      failures.push({
        name: 'negative controls',
        message: 'A deliberate defect passed its independent gate',
      });
  }
}

await check('standalone release payload identity, assets and attribution', () => {
  assert.ok(status, 'Build prerequisite failed');
  const root = realpathSync(args.export);
  const manifest = json(resolve(root, 'export-manifest.json'));
  assert.equal(manifest.package_kind, 'standalone_player');
  assert.equal(manifest.studio_included, false);
  assert.equal(manifest.development_service_required, false);
  assert.deepEqual(manifest.service_routes, []);
  assert.equal(manifest.application_build.build_id, status.build_id);
  assert.equal(manifest.application_build.provenance.profile, 'release');
  assert.deepEqual(json(resolve(root, 'scene.json')), scene);
  assert.ok(manifest.assets.includes(assetId));
  assert.equal(digest(readFileSync(resolve(root, `assets/${assetId}.glb`))), assetId);
  for (const payload of manifest.payloads) {
    const path = resolve(root, payload.path);
    assert.ok(within(root, path) && within(root, realpathSync(path)), 'Payload escapes export');
    const bytes = readFileSync(path);
    assert.equal(digest(bytes), payload.sha256, `Export payload changed: ${payload.path}`);
    assert.equal(bytes.length, payload.bytes);
  }
  assert.equal(
    digest(readFileSync(resolve(root, 'pkg/engine_web_bg.wasm'))),
    status.provenance.payloads.wasm,
  );
  const credits = readFileSync(resolve(root, 'CREDITS.md'), 'utf8');
  assert.equal(credits, readFileSync(resolve(project, 'CREDITS.md'), 'utf8'));
  assert.ok(
    credits.length > 80 && /license|cc.by|public.domain/i.test(credits),
    'Attribution is absent/incomplete',
  );
  assert.ok(manifest.payloads.some((payload) => payload.path === 'CREDITS.md'));
  for (const file of readdirSync(root))
    assert.ok(!['app.js', 'debugger.js', 'game', 'engine.toml'].includes(file));
  return {
    manifest_sha256: digest(readFileSync(resolve(root, 'export-manifest.json'))),
    payload_count: manifest.payloads.length,
  };
});

await check('submission and SDK stayed frozen throughout scoring', () => {
  assert.ok(frozenSourceIdentities, 'Initial identity prerequisite did not pass');
  assert.equal(
    sourceIdentity(project).sha256,
    frozenSourceIdentities.project.sha256,
    'Submission source changed while scorer ran',
  );
  assert.equal(
    sourceIdentity(SDK).sha256,
    frozenSourceIdentities.sdk.sha256,
    'SDK source changed while scorer ran',
  );
});

const report = {
  protocol: 'character-authoring-v1.1',
  scorer: scorerIdentity,
  project,
  baseline,
  elapsed_seconds: (Date.now() - started) / 1000,
  automated_passed: failures.length === 0,
  full_protocol_passed: false,
  checks,
  failures,
  negative_controls: negativeControls,
  evidence,
  required_external_evidence: [
    'Real WebGPU and forced WebGL2 deformation, transitions, scale and feet alignment',
    'Standalone browser gameplay and save/reload, backend identity and console errors',
    'Guarded-operation and no-SDK/generated-write transcript audit; all attempts/timings retained',
    'Source-write to first interactive frame timestamps; no inference from build receipts',
  ],
  scope:
    'Read-only submission scoring. Controlled combat fixtures modify only in-memory initial scenes; original mission tapes never teleport or mutate progress. CPU skin math is diagnostic, not proof of actual GPU output. No rounded/dropped native/Wasm fields.',
};
artifact('report.json', report);
console.log(JSON.stringify(report, null, 2));
process.exitCode = report.automated_passed ? 0 : 1;
