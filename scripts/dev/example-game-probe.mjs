// The audio and sprite checks exercise the same example scenes. Keep tape
// expansion, host comparison, failure evidence and the save reference shared.
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assertLoadedApplicationIdentity } from '../browser/browser-runtime-identity.mjs';
import {
  captureNativeInput,
  loadGamePublication,
  replayContinuation,
} from './game-conformance.mjs';
import { courierInput, courierReaders } from './lab-courier.mjs';
import { argumentsMap } from '../browser/performance-browser.mjs';
import { expandScenarioInputs, scenarioInputAt } from './scenario-inputs.mjs';
import { observationFrame, snapshotWriter } from './verification-snapshots.mjs';
import { hydrateRigClipsJson } from './rig-clips.mjs';

const examples = fileURLToPath(new URL('../../examples/', import.meta.url));
const projects = {
  lab: { directory: 'engine-lab', scene: 'scenes/sprites.scene.json' },
  signal: {
    directory: 'action-game',
    scene: 'scenes/main.scene.json',
    scenario: 'tests/mission.scenario.json',
  },
  tactics: {
    directory: 'tactics-game',
    scene: 'scenes/main.scene.json',
    scenario: 'tests/campaign.scenario.json',
  },
};

// A complete campaign can already fill the CLI's 128 assertion slots.
// The live tick is checked independently before comparing full snapshots.
export function captureAssertions(ticks, goals = []) {
  return goals.length >= 128 ? goals : [{ path: '/tick', op: 'eq', value: ticks }, ...goals];
}

export async function runExampleProbe({ games, animation = false }, exercise) {
  const options = argumentsMap();
  const snapshots = snapshotWriter(options);
  const game = String(options.get('game') || 'lab');
  assert.ok(
    options.has('output') && games.includes(game),
    'Use --game ' + games.join('|') + ' --output NEW_DIRECTORY [--gzip-snapshots]',
  );
  const output = resolve(String(options.get('output')));
  mkdirSync(dirname(output), { recursive: true });
  mkdirSync(output);
  const record = (name, value) =>
    writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n', { flag: 'wx' });
  const { directory, scene: path, scenario: scenarioPath } = projects[game];
  const project = resolve(examples, directory);
  const inputs = new Map();
  function read(relative) {
    const file = resolve(project, relative);
    const source = readFileSync(file, 'utf8');
    inputs.set(file, source);
    return source;
  }

  const seed = 17;
  const tape = [];
  const report = {
    ok: false,
    game,
    live_snapshot_reads: 0,
    snapshot_storage: snapshots.stats,
    captures: [],
  };
  let sim;
  try {
    const { build, WasmSimulation } = await loadGamePublication(project);
    report.build_id = build.build_id;
    report.profile = build.profile;
    const source = hydrateRigClipsJson(read(path), resolve(project, 'assets'));
    const scenario = scenarioPath && JSON.parse(read(scenarioPath));
    if (scenario) {
      assert.equal(scenario.path, path);
      assert.equal(scenario.seed, seed);
      assert.ok(
        Number.isSafeInteger(scenario.ticks) && scenario.ticks > 0 && scenario.ticks <= 100000,
        'Expected a bounded example scenario',
      );
      assert.ok(!scenario.playtest && !scenario.device_inputs, 'Expected a logical example tape');
    }
    const frames = scenario && expandScenarioInputs(scenario);
    sim = new WasmSimulation(source, seed);
    assertLoadedApplicationIdentity(JSON.parse(sim.catalog_json()).application_identity, build);
    const courier = game === 'lab' ? courierReaders(sim, { animation }) : undefined;
    if (courier)
      report.courier_observations = Object.fromEntries(
        Object.entries(courier).map(([name, reader]) => [name, reader.stats]),
      );
    function liveSnapshot() {
      report.live_snapshot_reads++;
      return JSON.parse(sim.state_json());
    }
    let current = observationFrame(liveSnapshot);
    function step(frame) {
      tape.push(frame);
      sim.action_step(1, JSON.stringify(frame));
      current = observationFrame(liveSnapshot);
    }
    function advance() {
      step(
        courier ? courierInput(courier, current.read) : scenarioInputAt(sim, frames, tape.length),
      );
      // Poll the course first. Older bindings can reuse its fallback snapshot
      // for component reads, any capture and the next input on this tick.
      return courier && current.read(courier.course).won;
    }
    function capture(label, ticks, goals) {
      const expected = current.snapshot();
      assert.equal(expected.tick, tape.length, label + ': unexpected live tick');
      if (courier) {
        for (const reader of Object.values(courier)) current.check(reader);
      }
      const request = {
        path,
        seed,
        ticks: tape.length,
        actions: tape,
        assertions: captureAssertions(tape.length, goals),
      };
      const native = captureNativeInput({
        build,
        project,
        output,
        snapshots,
        label,
        request,
        expected,
      });
      const { trace } = replayContinuation({
        WasmSimulation,
        simulation: sim,
        source,
        seed,
        tape,
        label: game + ': ' + label,
        before: expected,
        ticks,
        inputAt: (_, state) =>
          courier ? courierInput(courier, (reader) => reader.fromSnapshot(state)) : { actions: {} },
      });
      assert.equal(trace.length, ticks);
      const row = { label, native, tick: tape.length, state_hash: expected.state_hash };
      report.captures.push(row);
      return row;
    }

    const details = await exercise({
      game,
      sim,
      scenario,
      courier,
      advance,
      step,
      capture,
      read: (reader) => current.read(reader),
      check: (reader) => current.check(reader),
      snapshot: () => current.snapshot(),
      snapshotReads: () => report.live_snapshot_reads,
    });
    for (const [file, text] of inputs) {
      assert.ok(
        readFileSync(file, 'utf8') === text,
        'Authored input changed during acceptance: ' + file,
      );
    }
    Object.assign(report, details);
    report.ok = true;
  } catch (error) {
    report.error = String(error.stack || error).slice(0, 4096);
    if (error.diagnostic) report.diagnostic = error.diagnostic;
    process.exitCode = 1;
  } finally {
    sim?.free();
    report.ticks = tape.length;
    record('tape.json', { path, seed, ticks: tape.length, actions: tape });
    record('report.json', report);
    console.log(JSON.stringify(report, null, 2));
  }
}
