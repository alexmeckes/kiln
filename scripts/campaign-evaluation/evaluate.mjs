// Coordinator-only, fixture-driven campaign acceptance. Never builds or edits a game.
// Run through score.py: synchronous participant Wasm needs an outer watchdog.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  realpathSync,
  writeFileSync,
} from 'node:fs';
import { dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { pathToFileURL } from 'node:url';

const options = Object.fromEntries(
  process.argv.slice(2).reduce((pairs, value, index, values) => {
    if (index % 2 === 0) pairs.push([value.replace(/^--/, ''), values[index + 1]]);
    return pairs;
  }, []),
);
for (const key of ['fixture', 'project', 'export', 'output'])
  assert.ok(options[key], `Missing --${key}`);
const project = realpathSync(options.project),
  exported = realpathSync(options.export);
const output = resolve(options.output),
  fixturePath = realpathSync(options.fixture);
assert.ok(
  !output.startsWith(project + '/') && output !== project,
  'Evidence must be outside the submission',
);
mkdirSync(output, { recursive: false });
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const json = (path) => JSON.parse(readFileSync(path, 'utf8'));
const save = (name, value) =>
  writeFileSync(join(output, name), JSON.stringify(value, null, 2) + '\n');
const fixture = json(fixturePath);
const report = {
  format: 'agent-campaign-score-v1',
  fixture: fixturePath,
  fixture_sha256: sha(readFileSync(fixturePath)),
  project,
  export: exported,
  started_utc: new Date().toISOString(),
  checks: [],
  automated_passed: false,
  browser: 'not_run_by_this_headless_scorer',
  instruction_admission: 'requires_transcript_audit',
  guarded_authoring: 'requires_journal_and_transcript_audit',
  human_artistic_or_enjoyment_review: 'unverified',
  development_only: true,
  comparison_scope:
    'Every continuation steps every input; complete exact snapshots at frozen check/save cuts and final tick.',
};
const flush = () => save('report.json', report);
flush();
let commands = 0;
function invoke(native, args, name, cwd = project) {
  const prefix = `${String(commands++).padStart(2, '0')}-${name}`;
  const start = performance.now(),
    utc = new Date().toISOString();
  let stdout = Buffer.alloc(0),
    stderr = Buffer.alloc(0),
    failure;
  try {
    stdout = execFileSync(native, args, { cwd, maxBuffer: 128 * 1024 * 1024, timeout: 120_000 });
  } catch (error) {
    stdout = error.stdout ?? stdout;
    stderr = error.stderr ?? stderr;
    failure = { message: String(error), status: error.status, signal: error.signal };
  }
  writeFileSync(join(output, `${prefix}.stdout.json`), stdout);
  writeFileSync(join(output, `${prefix}.stderr.log`), stderr);
  save(`${prefix}.command.json`, {
    argv: [native, ...args],
    cwd,
    started_utc: utc,
    finished_utc: new Date().toISOString(),
    elapsed_monotonic_ms: performance.now() - start,
    failure: failure ?? null,
  });
  assert.ok(!failure, JSON.stringify(failure));
  const envelope = JSON.parse(stdout.toString('utf8'));
  assert.equal(envelope.ok, true, JSON.stringify(envelope));
  return envelope.result;
}
function check(name, run) {
  const start = performance.now();
  try {
    const evidence = run();
    report.checks.push({ name, passed: true, elapsed_ms: performance.now() - start, evidence });
    flush();
    return evidence;
  } catch (error) {
    report.checks.push({
      name,
      passed: false,
      elapsed_ms: performance.now() - start,
      error: String(error.stack ?? error),
    });
    flush();
    throw error;
  }
}
function child(root, name) {
  assert.ok(typeof name === 'string' && !isAbsolute(name));
  const path = resolve(root, name),
    rel = relative(root, path);
  assert.ok(rel && !rel.startsWith('..') && !isAbsolute(rel), `Escaped payload ${name}`);
  assert.equal(realpathSync(path), path, `Redirected payload ${name}`);
  assert.equal(lstatSync(path).isFile(), true);
  return path;
}
function pinned(pin) {
  const path = realpathSync(pin.path);
  assert.equal(sha(readFileSync(path)), pin.sha256, `Changed pin ${path}`);
  return path;
}
function resolveExpected(value, tokens) {
  if (typeof value === 'string' && Object.hasOwn(tokens, value)) return tokens[value];
  if (Array.isArray(value)) return value.map((item) => resolveExpected(item, tokens));
  if (value && typeof value === 'object')
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => [key, resolveExpected(item, tokens)]),
    );
  return value;
}
function step(simulation, frame) {
  simulation.action_step(1, JSON.stringify(frame));
  const status = JSON.parse(simulation.session_status_json());
  assert.notEqual(status.phase, 'failed', JSON.stringify(status));
  if (status.phase === 'prepared')
    simulation.activate_prepared(simulation.take_prepared(status.epoch));
}

try {
  check('frozen acceptance specification', () => {
    assert.equal(fixture.format, 'agent-campaign-fixture-v1');
    assert.ok(['controls', 'frozen'].includes(fixture.status), 'Draft fixtures cannot be scored');
    assert.ok(['add_mission', 'repair_credit'].includes(fixture.kind));
    assert.ok(
      fixture.scenarios.length >= 2,
      'Require independent behavior and original-campaign scenarios',
    );
    assert.ok(
      fixture.read_set.length > 0 && Object.keys(fixture.pins).length >= 3,
      'Missing frozen read set/tool pins',
    );
    for (const pin of [...fixture.read_set, ...Object.values(fixture.pins)]) pinned(pin);
    return { kind: fixture.kind, status: fixture.status, pins: fixture.pins };
  });
  const saved = json(join(project, '.engine/build-status.json'));
  const native = child(project, relative(project, saved.native));
  const current = check('current coherent publication', () => {
    const status = invoke(native, ['build-status', '--project', project], 'build-status');
    assert.equal(status.profile, 'dev', 'Submission must leave development selected');
    assert.equal(status.status, 'ready');
    assert.equal(status.retained_profiles.dev.build_id, saved.build_id);
    assert.equal(status.stale, false);
    assert.equal(status.build_id, saved.build_id);
    assert.equal(status.source_hash, status.current_source_hash);
    const release = status.retained_profiles.release;
    assert.equal(release.status, 'ready', 'A supplied current release export is required');
    assert.equal(release.stale, false);
    return status;
  });
  const requestPath = join(output, 'world-request.json');
  save('world-request.json', { path: fixture.root_scene, op: 'bundle' });
  const graph = check('public world graph and intended exit', () => {
    const graph = invoke(
      native,
      ['world', '--project', project, '--request', requestPath],
      'world',
    );
    assert.equal(graph.valid, true);
    assert.deepEqual(
      graph.scenes.map((scene) => scene.path).sort(),
      [...fixture.scene_paths].sort(),
    );
    const hub = graph.bundle.scenes[graph.bundle.root_scene];
    const settings = Object.values(hub.entities)
      .map((entity) => entity.components['signal.campaign@1'])
      .filter(Boolean);
    assert.equal(settings.length, 1);
    const yard = settings[0].exits.find((exit) => exit.action === 'mission_yard');
    assert.ok(yard);
    assert.equal(
      graph.transitions[yard.transition].to,
      graph.scenes.find((scene) => scene.path === 'scenes/relay-yard.scene.json').scene_id,
    );
    return graph;
  });
  const exportManifest = check('supplied export payload integrity', () => {
    const manifest = json(child(exported, 'export-manifest.json'));
    assert.equal(manifest.entry_kind, 'world');
    assert.equal(manifest.entry_world, 'world.json');
    assert.equal(manifest.world_revision, graph.world_revision);
    assert.equal(manifest.application_build.build_id, current.retained_profiles.release.build_id);
    assert.equal(
      manifest.application_build.source_hash,
      current.retained_profiles.release.source_hash,
    );
    assert.equal(
      manifest.game_module_bindings.catalog.application_identity,
      manifest.application_build.identities?.simulation ?? manifest.application_build.source_hash,
    );
    assert.ok(Array.isArray(manifest.payloads) && manifest.payloads.length > 0);
    for (const item of manifest.payloads) {
      const bytes = readFileSync(child(exported, item.path));
      assert.equal(bytes.length, item.bytes);
      assert.equal(sha(bytes), item.sha256, `Corrupt payload ${item.path}`);
    }
    const release = current.retained_profiles.release;
    assert.equal(
      sha(readFileSync(child(exported, 'pkg/engine_web_bg.wasm'))),
      release.provenance.payloads.wasm,
      'Exported Wasm must be the current retained release payload, not merely self-consistent metadata',
    );
    for (const name of [
      'player.js',
      'player.css',
      'player-runtime.js',
      'desktop-storage.js',
      'progress-storage.js',
      'progress-panel.js',
      'progress-cloud.js',
      'progress-cloud-panel.js',
      'game-host.js',
      'game-host-audio.js',
      'audio-reverb.js',
      'audio-stretch.js',
      'game-host-ui.js',
      'game-host-ui-masks.js',
      'game-host-ui-images.js',
      'game-host-widgets.js',
      'package.json',
      'pkg/engine_web.js',
    ]) {
      const built = child(project, relative(project, join(release.web, name)));
      assert.equal(
        sha(readFileSync(child(exported, name))),
        sha(readFileSync(built)),
        `Changed published runtime ${name}`,
      );
    }
    assert.equal(
      sha(readFileSync(child(exported, 'index.html'))),
      sha(readFileSync(child(project, relative(project, join(release.web, 'player.html'))))),
      'Changed player HTML',
    );
    const references = new Set();
    for (const scene of Object.values(graph.bundle.scenes))
      for (const entity of Object.values(scene.entities)) {
        for (const [component, field] of [
          ['engine.mesh@1', 'asset'],
          ['engine.material@1', 'color_texture'],
          ['engine.sprite@1', 'texture'],
          ['engine.tilemap@1', 'texture'],
          ['engine.audio_source@1', 'asset'],
        ]) {
          const id = entity.components[component]?.[field];
          if (id != null) references.add(id);
        }
      }
    assert.deepEqual(
      [...manifest.assets].sort(),
      [...references].sort(),
      'Export must include the reachable asset union',
    );
    const assetIndex = json(child(exported, 'assets.index.json'));
    assert.deepEqual(assetIndex.map((item) => item.asset_id).sort(), [...references].sort());
    for (const item of assetIndex) {
      for (const path of [item.path, `assets/${item.asset_id}`]) {
        const bytes = readFileSync(child(exported, path));
        assert.equal(bytes.length, item.bytes);
        assert.equal(sha(bytes), item.asset_id, `Wrong exported asset ${path}`);
      }
    }
    assert.deepEqual(json(child(exported, 'world.json')), graph.bundle);
    return { sha256: sha(readFileSync(join(exported, 'export-manifest.json'))), manifest };
  });
  const wasmPath = child(project, relative(project, join(saved.web, 'pkg/engine_web_bg.wasm')));
  const modulePath = child(project, relative(project, join(saved.web, 'pkg/engine_web.js')));
  const { initSync, WasmSimulation } = await import(pathToFileURL(modulePath));
  initSync({ module: readFileSync(wasmPath) });
  const tokens = { $ROOT_SCENE: graph.bundle.root_scene };
  for (const observed of graph.scenes) tokens[`$SCENE:${observed.path}`] = observed.scene_id;
  for (const specification of fixture.scenarios) {
    check(`independent input tape: ${specification.id}`, () => {
      const request = resolveExpected(json(pinned(specification.request)), tokens);
      assert.equal(request.mode, 'session');
      assert.equal(request.path, fixture.root_scene);
      assert.ok(request.assertions.length > 0);
      assert.ok(specification.save_cuts.length > 0);
      const checks = resolveExpected(specification.check_cuts ?? [], tokens);
      const cuts = new Map(checks.map((cut) => [cut.tick, cut]));
      assert.equal(cuts.size, checks.length, 'Duplicate assertion cut');
      for (const cut of [...specification.save_cuts, ...cuts.keys()]) {
        assert.ok(Number.isSafeInteger(cut) && cut > 0 && cut <= request.ticks, 'Invalid cut');
      }
      const localRequest = join(output, `${specification.id}.request.json`);
      save(`${specification.id}.request.json`, request);
      const nativeResult = invoke(
        native,
        ['scenario', '--project', project, '--request', localRequest],
        specification.id,
      );
      assert.equal(nativeResult.passed, true, JSON.stringify(nativeResult.assertions));
      assert.equal(nativeResult.fault, null);
      const simulation = new WasmSimulation(JSON.stringify(graph.bundle), request.seed ?? 1);
      const continuations = [],
        saves = [];
      try {
        assert.equal(
          JSON.parse(simulation.catalog_json()).application_identity,
          current.identities?.simulation ?? current.source_hash,
        );
        for (let tick = 0; tick < request.ticks; tick++) {
          const frame = request.actions?.[tick] ?? { actions: {} };
          step(simulation, frame);
          // Every continuation consumes every input. Serialize complete states only
          // at the prespecified observation cuts and final tick, never a projection.
          for (const restored of continuations) step(restored, frame);
          const observe =
            specification.save_cuts.includes(tick + 1) ||
            cuts.has(tick + 1) ||
            tick + 1 === request.ticks;
          const actual = observe ? JSON.parse(simulation.state_json()) : null;
          if (observe) {
            for (const restored of continuations) {
              assert.deepEqual(
                JSON.parse(restored.state_json()),
                actual,
                `Continuation at ${tick + 1}`,
              );
            }
          }
          if (specification.save_cuts.includes(tick + 1) || cuts.has(tick + 1)) {
            const cut = cuts.get(tick + 1);
            const assertions = [
              ...(cut?.assertions ?? [{ path: '/session_tick', op: 'eq', value: tick + 1 }]),
            ];
            for (const path of cut?.zero_or_absent ?? []) {
              const value = path
                .split('/')
                .slice(1)
                .reduce(
                  (parent, key) => parent?.[key.replace(/~1/g, '/').replace(/~0/g, '~')],
                  actual,
                );
              assert(value === undefined || value === 0, `Expected uncredited counter at ${path}`);
              assertions.push(
                value === undefined
                  ? { path, op: 'exists', value: false }
                  : { path, op: 'eq', value: 0 },
              );
            }
            const cutRequest = {
              ...request,
              ticks: tick + 1,
              actions: request.actions.slice(0, tick + 1),
              assertions,
            };
            const cutFile = `${specification.id}-cut-${tick + 1}.request.json`;
            save(cutFile, cutRequest);
            const nativeCut = invoke(
              native,
              ['scenario', '--project', project, '--request', join(output, cutFile)],
              `${specification.id}-cut-${tick + 1}`,
            );
            assert.equal(nativeCut.passed, true);
            assert.deepEqual(actual, nativeCut.snapshot, `Complete native/Wasm cut ${tick + 1}`);
          }
          if (specification.save_cuts.includes(tick + 1)) {
            const restored = new WasmSimulation(JSON.stringify(graph.bundle), 99);
            continuations.push(restored);
            restored.load_game(
              JSON.stringify(JSON.parse(simulation.save_game(`Independent cut ${tick + 1}`))),
            );
            assert.deepEqual(JSON.parse(restored.state_json()), actual);
            saves.push({
              session_tick: tick + 1,
              transition_sequence: actual.transition_sequence,
              active_scene: actual.active_scene,
              state_hash: actual.state_hash,
            });
          }
        }
        const final = JSON.parse(simulation.state_json());
        assert.deepEqual(final, nativeResult.snapshot, 'Complete native/Wasm session snapshot');
        assert.equal(saves.length, specification.save_cuts.length);
        return {
          ticks: request.ticks,
          world_revision: graph.world_revision,
          state_hash: final.state_hash,
          saves,
        };
      } finally {
        simulation.free();
        for (const restored of continuations) restored.free();
      }
    });
  }
  {
    const release = current.retained_profiles.release;
    const releaseNative = child(project, relative(project, release.native));
    assert.equal(sha(readFileSync(releaseNative)), release.provenance.payloads.native);
    // Materialize only the already-verified exported world/assets in a fresh
    // coordinator artifact, without engine.toml. Project dispatch therefore
    // cannot select the participant's development runtime or build anything.
    const replayRoot = join(output, 'release-replay');
    mkdirSync(replayRoot);
    for (const observed of graph.scenes) {
      const destination = resolve(replayRoot, observed.path);
      assert(destination.startsWith(replayRoot + '/'));
      mkdirSync(dirname(destination), { recursive: true });
      writeFileSync(destination, JSON.stringify(graph.bundle.scenes[observed.scene_id]));
    }
    for (const asset of json(child(exported, 'assets.index.json'))) {
      const destination = resolve(replayRoot, asset.path);
      assert(destination.startsWith(replayRoot + '/'));
      mkdirSync(dirname(destination), { recursive: true });
      writeFileSync(destination, readFileSync(child(exported, asset.path)));
    }
    assert(!existsSync(join(replayRoot, 'engine.toml')));
    const releaseSchema = invoke(releaseNative, ['schema'], 'release-schema', replayRoot);
    const simulationIdentity = release.identities?.simulation ?? release.source_hash;
    assert.equal(releaseSchema.runtime_catalog.application_identity, simulationIdentity);
    const exportedBindings = await import(pathToFileURL(child(exported, 'pkg/engine_web.js')));
    exportedBindings.initSync({ module: readFileSync(child(exported, 'pkg/engine_web_bg.wasm')) });
    check('retained release native/exported-Wasm replay and save continuation', () => {
      const specification = fixture.scenarios.find((item) => item.id === fixture.release_scenario);
      assert.ok(specification, 'Missing explicitly selected release scenario');
      const request = resolveExpected(json(pinned(specification.request)), tokens);
      save('campaign-release.request.json', request);
      const result = invoke(
        releaseNative,
        [
          'scenario',
          '--project',
          replayRoot,
          '--request',
          join(output, 'campaign-release.request.json'),
        ],
        'campaign-release',
        replayRoot,
      );
      assert.equal(result.passed, true, JSON.stringify(result.assertions));
      assert.equal(result.fault, null);
      const simulation = new exportedBindings.WasmSimulation(
        JSON.stringify(graph.bundle),
        request.seed ?? 1,
      );
      const continuations = [];
      const saves = [];
      try {
        assert.equal(result.catalog.application_identity, simulationIdentity);
        assert.deepEqual(JSON.parse(simulation.catalog_json()), result.catalog);
        assert.equal(
          JSON.parse(simulation.catalog_json()).application_identity,
          simulationIdentity,
        );
        for (let tick = 0; tick < request.ticks; tick++) {
          const frame = request.actions?.[tick] ?? { actions: {} };
          step(simulation, frame);
          for (const restored of continuations) step(restored, frame);
          const observe =
            specification.save_cuts.includes(tick + 1) ||
            specification.check_cuts?.some((cut) => cut.tick === tick + 1) ||
            tick + 1 === request.ticks;
          const currentState = observe ? JSON.parse(simulation.state_json()) : null;
          if (observe) {
            for (const restored of continuations) {
              assert.deepEqual(
                JSON.parse(restored.state_json()),
                currentState,
                `Complete release save continuation at ${tick + 1}`,
              );
            }
          }
          if (specification.save_cuts.includes(tick + 1)) {
            const restored = new exportedBindings.WasmSimulation(JSON.stringify(graph.bundle), 99);
            continuations.push(restored);
            restored.load_game(
              JSON.stringify(JSON.parse(simulation.save_game(`Release cut ${tick + 1}`))),
            );
            assert.deepEqual(JSON.parse(restored.state_json()), currentState);
            saves.push({
              tick: tick + 1,
              active_scene: currentState.active_scene,
              state_hash: currentState.state_hash,
            });
          }
        }
        const snapshot = JSON.parse(simulation.state_json());
        assert.deepEqual(
          snapshot,
          result.snapshot,
          'Complete release native/exported-Wasm campaign snapshot',
        );
        return {
          ticks: request.ticks,
          state_hash: snapshot.state_hash,
          source_hash: release.source_hash,
          build_id: release.build_id,
          wasm_sha256: release.provenance.payloads.wasm,
          saves,
          dispatch:
            'retained immutable native executable; derived export-only project without engine.toml; exact catalog equality',
        };
      } finally {
        simulation.free();
        for (const restored of continuations) restored.free();
      }
    });
  }
  check('read-set and publication remained unchanged', () => {
    for (const pin of [...fixture.read_set, ...Object.values(fixture.pins)]) pinned(pin);
    const after = invoke(native, ['build-status', '--project', project], 'final-status');
    assert.deepEqual(after, current);
    assert.equal(sha(readFileSync(join(exported, 'export-manifest.json'))), exportManifest.sha256);
    return { build_id: current.build_id, source_hash: current.source_hash };
  });
  report.automated_passed = true;
} catch (error) {
  report.failure = String(error.stack ?? error);
  process.exitCode = 1;
} finally {
  report.finished_utc = new Date().toISOString();
  flush();
  console.log(
    JSON.stringify({
      automated_passed: report.automated_passed,
      report: join(output, 'report.json'),
    }),
  );
}
