// Reproduce one immutable change case in matching Wasm, then capture its exact
// final checkpoint in a real browser. Every output directory must be new.
import assert from 'node:assert/strict';
import { playtestStateHash } from '../../web/playtest-recorder.js';
import { expandScenarioInputs, scenarioInputAt } from '../dev/scenario-inputs.mjs';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { resolve, dirname, join, basename } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { argumentsMap } from './performance-browser.mjs';
import {
  requireExactCaptureState,
  verifyCaptureCheckpoint,
} from '../dev/compare-capture-state.mjs';
import {
  verifyBuildPublication,
  stageVerifiedWeb,
  publicationSummary,
} from '../verify/verify-build-publication.mjs';

const options = argumentsMap();
const started = performance.now();
function progress(phase, details = {}) {
  console.error(
    JSON.stringify({
      capture: 'change',
      phase,
      elapsed_ms: Math.round(performance.now() - started),
      memory_bytes: process.memoryUsage(),
      ...details,
    }),
  );
}
assert.ok(
  options.has('bundle') && options.has('output'),
  'Use --bundle FILE --output NEW_DIRECTORY [--case NAME] [--side baseline|candidate] [--backend auto|webgpu|webgl]',
);
const bundlePath = resolve(String(options.get('bundle')));
const bytes = await readFile(bundlePath);
progress('bundle_read', { bytes: bytes.length });
assert.ok(bytes.length <= 128 * 1024 * 1024, 'Change bundle exceeds128MiB');
const hash = (value) => createHash('sha256').update(value).digest('hex');
const bundleHash = hash(bytes);
assert.equal(basename(bundlePath), `${bundleHash}.json`, 'Content-addressed bundle was changed');
const bundle = JSON.parse(bytes);
progress('bundle_parsed');
assert.equal(bundle.format, 'engine-change-bundle');
assert.equal(bundle.version, 1);
assert.equal(bundle.evaluation.candidate_id, bundle.candidate_id);
const side = String(options.get('side') || 'candidate');
assert.ok(['baseline', 'candidate'].includes(side));
const cases = bundle.evaluation.evidence.cases;
const caseName = String(options.get('case') || cases[0].name);
const selected = cases.find((item) => item.name === caseName);
assert.ok(selected, `Unknown fixed case ${caseName}`);
const run = selected[side];
assert.ok(
  run.request && run.result && !run.result.failure,
  'Capture requires a completed native worker result without a runtime/invariant failure',
);
assert.equal(run.result.advanced, run.request.ticks, 'Native worker did not finish the fixed tape');
const { request, result } = run;
const tape = expandScenarioInputs(request, { worker: true });
const mappedActions = [];
const build = bundle.candidate.build;
assert.equal(
  typeof build.web_root,
  'string',
  'Capture requires an independent project with a retained matching browser build',
);
const publication = await verifyBuildPublication({
  webRoot: build.web_root,
  buildId: build.build_id,
  projectRoot: bundle.project_root,
  executableHash: build.executable_hash,
});
progress('publication_verified', { files: publication.files.size, bytes: publication.totalBytes });
const web = publication.webRoot;
const wasm = publication.files.get('pkg/engine_web_bg.wasm');
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output);

const executionWeb = await stageVerifiedWeb(publication);
let checkpointVerification;
try {
  progress('wasm_initialization');
  const module = await import(pathToFileURL(join(executionWeb.root, 'pkg/engine_web.js')));
  module.initSync({ module: wasm });
  const simulation = new module.WasmSimulation(
    JSON.stringify(request.world || request.scene),
    request.seed,
  );
  progress('replay_started', { case: caseName, side, total_ticks: request.ticks });
  try {
    assert.equal(
      result.hashes.length,
      request.ticks,
      'Native evidence must retain every committed tick hash',
    );
    for (let tick = 0; tick < request.ticks; tick++) {
      const input = scenarioInputAt(simulation, tape, tick);
      mappedActions.push(input);
      simulation.action_step(1, JSON.stringify(input));
      if (request.mode === 'session') {
        const status = JSON.parse(simulation.session_status_json());
        assert.notEqual(status.phase, 'failed', JSON.stringify(status));
        if (status.phase === 'prepared') {
          simulation.activate_prepared(simulation.take_prepared(status.epoch));
        }
      }
      // The committed tick trace only needs the authoritative digest. Keep
      // the full snapshot and checkpoint comparisons at the endpoint below.
      assert.equal(
        playtestStateHash(simulation),
        result.hashes[tick],
        `Native/Wasm state diverged at tick ${tick + 1}`,
      );
      if ((tick + 1) % 100 === 0 || tick + 1 === request.ticks) {
        progress('replay_progress', { completed_ticks: tick + 1, total_ticks: request.ticks });
      }
    }
    progress('final_snapshot_export');
    const snapshotText = simulation.state_json();
    progress('final_snapshot_comparison', { json_bytes: Buffer.byteLength(snapshotText) });
    await requireExactCaptureState(snapshotText, result.snapshot, {
      output,
      name: 'final-snapshot',
    });
    progress('final_snapshot_matched');
    checkpointVerification = await verifyCaptureCheckpoint(
      simulation,
      { mode: request.mode, checkpoint: result.checkpoint, session_save: result.session_save },
      { output, onPhase: progress },
    );
  } finally {
    simulation.free();
  }
} finally {
  await executionWeb.dispose();
}

const active = result.snapshot.active || result.snapshot;
const debugBundle = {
  format: 'engine-debug-bundle',
  version: request.mode === 'session' ? 2 : 1,
  mode: request.mode,
  world: request.world,
  session_save: result.session_save,
  snapshot: result.snapshot,
  scene: request.scene,
  checkpoint: result.checkpoint,
  seed: request.seed,
  actions: mappedActions,
  tick_hashes: result.hashes,
  trace: result.trace,
  trace_dropped: result.advanced - result.trace.length,
  project_root: bundle.project_root,
  web_root: web,
  identity: {
    candidate_id: bundle.candidate_id,
    evaluation_id: bundle.evaluation_id,
    case: caseName,
    side,
    mode: request.mode,
    build_id: build.build_id,
    application_identity: result.application_identity,
    state_hash: result.snapshot.state_hash,
    tick: result.snapshot.session_tick ?? result.snapshot.tick,
    local_tick: result.checkpoint.tick,
    active_scene: active.scene.id,
    world_id: result.snapshot.world_id ?? null,
    transition_sequence: result.session_save?.transition_sequence ?? null,
    world_revision: result.session_save?.world_revision ?? null,
    scene_revision: result.checkpoint.scene_revision,
  },
  failure: run.failure,
  capture_status: 'not_captured',
  reproduction: { executable: build.executable, sha256: build.executable_hash },
};
const checkpointPath = join(output, 'checkpoint.json');
await writeFile(checkpointPath, JSON.stringify(debugBundle));
progress('browser_capture_started');
const args = [
  fileURLToPath(new URL('../capture-debug-session.mjs', import.meta.url)),
  '--bundle',
  checkpointPath,
  '--output',
  join(output, 'browser'),
];
for (const name of ['backend', 'executable', 'width', 'height']) {
  if (options.has(name)) args.push(`--${name}`, String(options.get(name)));
}
if (options.has('software')) args.push('--software');
const capture = JSON.parse(
  execFileSync(process.execPath, args, {
    encoding: 'utf8',
    maxBuffer: 8 * 1024 * 1024,
    timeout: 180000,
  }),
);
assert.equal(capture.ok, true);
const report = {
  format: 'engine-change-capture',
  version: 1,
  passed: true,
  candidate_id: bundle.candidate_id,
  evaluation_id: bundle.evaluation_id,
  case: caseName,
  side,
  bundle_sha256: bundleHash,
  fixed_case_passed: run.passed,
  matching_tick_hashes: request.ticks,
  exact_final_snapshot: true,
  ...checkpointVerification,
  publication: publicationSummary(publication),
  capture: capture.capture,
  scope:
    'Selected fixed case replayed in matching Wasm; every native tick hash and complete final snapshot/checkpoint matched. Real browser restored and rendered that checkpoint with audio disabled. Other cases and visual quality are not inferred.',
};
await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(
  JSON.stringify({
    passed: true,
    output,
    case: caseName,
    side,
    matching_tick_hashes: request.ticks,
    backend: report.capture.backend.backend,
    state_hash: result.snapshot.state_hash,
  }),
);
