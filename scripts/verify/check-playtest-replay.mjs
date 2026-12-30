// Exercise selection through the stock CLI. A built-in fallback can step the
// scene but cannot write the Sky Citadel resource or match the published factory.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { basename, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  assertNativeSnapshot,
  loadGamePublication,
  runProofCommand,
} from '../dev/game-conformance.mjs';
import { assertLoadedApplicationIdentity } from '../browser/browser-runtime-identity.mjs';
import { readReplay, replayTo } from '../../web/app/replay.js';

const root = fileURLToPath(new URL('../../', import.meta.url));
const project = resolve(process.argv[2] ?? join(root, 'examples/sky-citadel'));
const { build, WasmSimulation } = await loadGamePublication(project);
const cli = join(root, 'target/debug/kiln');
const run = (command, ...args) =>
  runProofCommand(cli, ['--compact-json', command, '--project', project, ...args], {
    label: command,
  }).result;
const scorePointer = '/resources/sky_citadel.state@1/tick';
const options = [
  '--policy',
  'noop',
  '--runs',
  '2',
  '--max-ticks',
  '60',
  '--seed',
  '22',
  '--score-pointer',
  scorePointer,
  '--replay',
  'highest-score',
];
const report = run('playtest', ...options);
assert.equal(report.passed, true);
assert.equal(report.source.build_id, build.build_id);
assert.equal(report.source.execution, 'project_build');
assert.equal(report.source.identities.simulation, build.identities.simulation);
assert.equal(report.outcomes.faults, 0);
assert.equal(report.replay.verified, true);
assert.equal(report.replay.score, 60);
assert.equal(report.replay.episode_index, 0);
assert.equal(report.replay.completed_inputs, 60);
assert.deepEqual(run('playtest', ...options, '--serial').replay, report.replay);

// A successful transport alone cannot detect a fallback to a different game.
// Exercise both public tool names in one stock CLI session against the same build.
const search = {
  scenario: {
    path: 'scenes/citadel.scene.json',
    ticks: 3,
    assertions: [{ path: '/fault', op: 'eq', value: null }],
    invariants: [{ name: 'telemetry', from: 1, check: { path: scorePointer, op: 'lt', value: 2 } }],
  },
  search: { kind: 'exhaustive', choices: [{ actions: {} }, { actions: { boost: 1 } }] },
};
const calls = [
  {
    id: 1,
    method: 'initialize',
    params: {
      protocolVersion: '2025-11-25',
      capabilities: {},
      clientInfo: { name: 'kiln-replay-test', version: '1' },
    },
  },
  { method: 'notifications/initialized' },
  ...['kiln_playtest', 'engine_playtest'].map((name, i) => ({
    id: i + 2,
    method: 'tools/call',
    params: {
      name,
      arguments: {
        policy: 'noop',
        runs: 2,
        max_ticks: 60,
        seed: 22,
        score_pointer: scorePointer,
        replay: 'highest_score',
      },
    },
  })),
  {
    id: 4,
    method: 'tools/call',
    params: { name: 'kiln_explore', arguments: { request: search } },
  },
  ...[5, 6].map((id) => ({
    id,
    method: 'tools/call',
    params: { name: 'kiln_test_changed', arguments: {} },
  })),
];
const replies = execFileSync(cli, ['mcp', '--project', project, '--web', join(root, 'web')], {
  input: calls.map((request) => JSON.stringify({ jsonrpc: '2.0', ...request }) + '\n').join(''),
  timeout: 180_000,
  encoding: 'utf8',
})
  .trim()
  .split('\n')
  .map((line) => JSON.parse(line));
for (const id of [2, 3]) {
  const reply = replies.find((r) => r.id === id)?.result?.structuredContent;
  assert.equal(reply?.ok, true, JSON.stringify(reply?.error));
  assert.equal(reply.result.passed, true);
  assert.deepEqual(reply.result.source, report.source);
  assert.deepEqual(reply.result.replay, report.replay);
}
const exploration = replies.find((r) => r.id === 4)?.result?.structuredContent?.result;
assert.equal(
  exploration?.verdict,
  'counterexample',
  JSON.stringify(replies.find((r) => r.id === 4)?.error),
);
assert.equal(exploration.source.build_id, build.build_id);
assert.equal(exploration.source.execution, 'project_build');
assert.equal(exploration.counterexample.detail.input_boundary, 2);
assert.equal(exploration.counterexample.why.writer.system, 'sky_citadel.telemetry');
for (const id of [5, 6]) {
  const changed = replies.find((r) => r.id === id)?.result?.structuredContent?.result;
  assert.equal(changed?.passed, true);
  assert.equal(changed.full_acceptance, false);
  assert.equal(changed.case_count, 2);
  if (id === 6) assert.equal(changed.skipped, changed.case_count);
}
const { scenario } = readReplay(report, {
  path: 'scenes/citadel.scene.json',
  buildId: build.build_id,
});
const scene = JSON.parse(await readFile(join(project, scenario.path), 'utf8'));
const witness = readReplay(exploration, { path: scenario.path, buildId: build.build_id });
assert.equal(witness.watch, scorePointer);
const reduced = await replayTo(WasmSimulation, scene, witness.scenario, witness.scenario.ticks);
assert(reduced.frame, 'Wasm counterexample differed at input ' + reduced.at);
assert.equal(
  reduced.frame.snapshot.state_hash,
  exploration.counterexample.verified.final_state_hash,
);
const full = await replayTo(WasmSimulation, scene, scenario, scenario.ticks);
assert(full.frame, 'Wasm first differed at input ' + full.at);
assert.equal(full.frame.snapshot.state_hash, report.replay.final_state_hash);

// why accepts only project-relative paths. Use a private temporary directory
// outside the declared suite and remove it on both success and failure.
const tmp = await mkdtemp(join(project, 'kiln-replay-'));
try {
  const request = join(tmp, 'replay.scenario.json');
  await writeFile(request, JSON.stringify(scenario));
  const result = run('scenario', '--request', request);
  assertNativeSnapshot(build, result, full.frame.snapshot, 'playtest replay');
  assert.equal(result.continuation.passed, true);
  const trace = run(
    'why',
    '--scenario',
    `${basename(tmp)}/replay.scenario.json`,
    '--pointer',
    scorePointer,
    '--timeout-ms',
    '30000',
  );
  assert.equal(trace.source.build_id, build.build_id);
  assert.equal(trace.requested_boundary, 60);
  assert.equal(trace.changed_at_tick, 60);
  assert.equal(trace.before, 59);
  assert.equal(trace.after, 60);
  assert.equal(trace.writer.system, 'sky_citadel.telemetry');
  const start = new WasmSimulation(JSON.stringify(scene), scenario.seed);
  try {
    assertLoadedApplicationIdentity(JSON.parse(start.catalog_json()).application_identity, build);
    const resumed = start.saved_candidate(JSON.stringify(result.continuation.save));
    try {
      const { hashes } = scenario.playtest;
      for (let at = scenario.checkpoint_at; at <= scenario.ticks; at++) {
        assert.equal(
          resumed.state_hash(),
          hashes[at],
          'Native save differs in Wasm at input ' + at,
        );
        if (at < scenario.ticks) resumed.action_step(1, JSON.stringify(scenario.actions[at]));
      }
      assertNativeSnapshot(build, result, JSON.parse(resumed.state_json()), 'native save in Wasm');
    } finally {
      resumed.free();
    }
  } finally {
    start.free();
  }
} finally {
  await rm(tmp, { recursive: true, force: true });
}
console.log(
  JSON.stringify({
    passed: true,
    build_id: build.build_id,
    score: report.replay.score,
    input_digest: report.replay.input_digest,
    verified_boundaries: scenario.ticks + 1,
    counterexample_boundaries: witness.scenario.ticks + 1,
    resumed_at: scenario.checkpoint_at,
  }),
);
