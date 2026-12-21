// Contract tests always run. --request adds real retained-build GPU/replay,
// cold/warm timing, parallel isolation, cancellation and failure-path evidence.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir, access } from 'node:fs/promises';
import { resolve, dirname, join } from 'node:path';
import { validateBatch, runCaptureBatch } from '../capture-batch.mjs';
import { argumentsMap, distribution } from '../browser/performance-browser.mjs';

const valid = () => ({
  format: 'engine-capture-batch',
  version: 1,
  bundle: 'initial.json',
  jobs: [{ id: 'replay', ticks: 3, capture_ticks: [0, 3] }],
});
assert.equal(validateBatch(valid()).workers, 1);
for (const mutate of [
  (r) => (r.workers = 5),
  (r) => (r.jobs[0].id = '../escape'),
  (r) => r.jobs.push(r.jobs[0]),
  (r) => (r.jobs[0].ticks = 10001),
  (r) => (r.jobs[0].capture_ticks = [3, 0]),
  (r) => (r.jobs[0].capture_ticks = [0, 0]),
  (r) => (r.jobs[0].capture_ticks = [4]),
  (r) => (r.jobs[0].actions = [{}, {}, {}, {}]),
  (r) => (r.jobs[0].actions = [null]),
  (r) => (r.jobs[0].actions = [{ text: 'x'.repeat(65536) }]),
  (r) => (r.max_output_bytes = 0),
  (r) => (r.timeout_ms = Infinity),
  (r) => (r.width = 4097),
  (r) => (r.version = 2),
  (r) => (r.backend = 'vulkan'),
  (r) =>
    (r.jobs = Array.from({ length: 11 }, (_, i) => ({
      id: `r${i}`,
      ticks: 10000,
      capture_ticks: [],
    }))),
  (r) =>
    (r.jobs = [{ id: 'r', ticks: 300, capture_ticks: Array.from({ length: 257 }, (_, i) => i) }]),
]) {
  const request = valid();
  mutate(request);
  assert.throws(() => validateBatch(request));
}
console.log('Capture batch admission checks passed.');

const options = argumentsMap();
if (options.has('request')) {
  assert.ok(options.has('output'), '--output NEW_DIRECTORY required');
  const source = resolve(String(options.get('request')));
  const output = resolve(String(options.get('output')));
  const request = JSON.parse(await readFile(source, 'utf8'));
  validateBatch(request);
  assert.ok(request.jobs.length >= 2 && request.jobs.length <= 8, 'Use 2..8 small fixture jobs');
  assert.ok(
    request.jobs.every((job) => job.expected_bundle),
    'Native endpoint oracles required',
  );
  request.bundle = resolve(dirname(source), request.bundle);
  for (const job of request.jobs)
    job.expected_bundle = resolve(dirname(source), job.expected_bundle);
  await mkdir(output);
  const run = async (name, value, signal) => {
    const requestPath = join(output, `${name}.request.json`);
    await writeFile(requestPath, JSON.stringify(value));
    return runCaptureBatch({
      requestPath,
      output: join(output, name),
      executable: options.get('executable'),
      software: options.has('software'),
      signal,
    });
  };
  const baseline = [];
  for (const [index, job] of request.jobs.entries()) {
    console.error(`Cold capture ${index + 1}/${request.jobs.length}`);
    baseline.push(await run(`cold-${index}`, { ...request, workers: 1, jobs: [job] }));
  }
  console.error('Warm serial capture');
  const warm = await run('warm', { ...request, workers: 1 });
  console.error('Parallel capture');
  const parallel = await run('parallel', { ...request, workers: 2 });
  for (const report of [warm, parallel]) {
    for (const [index, job] of report.jobs.entries()) {
      const cold = baseline[index].jobs[0];
      assert.equal(job.verification, 'exact_snapshot_and_checkpoint');
      assert.equal(job.state_hash, cold.state_hash);
      assert.deepEqual(
        job.frames.map((frame) => [frame.relative_tick, frame.state_hash, frame.image.sha256]),
        cold.frames.map((frame) => [frame.relative_tick, frame.state_hash, frame.image.sha256]),
        'State and PNG content must match across isolated and warm workers in this fixture',
      );
    }
  }
  const one = { ...request, workers: 1, jobs: [request.jobs[0]] };
  assert.ok(one.jobs[0].capture_ticks.length, 'Failure checks need at least one capture');
  const simulationJob = { ...one.jobs[0], capture_ticks: [] };
  delete simulationJob.expected_bundle;
  const simulationOnly = await run('simulation-only', { ...one, jobs: [simulationJob] });
  assert.equal(simulationOnly.jobs[0].state_hash, baseline[0].jobs[0].state_hash);
  assert.equal(simulationOnly.jobs[0].verification, 'restored_checkpoint_only');
  assert.equal(simulationOnly.jobs[0].transport_bytes.oracle_json, 0);
  assert.equal(simulationOnly.jobs[0].transport_bytes.checkpoint_json, 0);
  assert.deepEqual(simulationOnly.jobs[0].frames, []);
  console.error('Output budget, deadline, cancellation and mismatch controls');
  await assert.rejects(run('budget', { ...one, max_output_bytes: 1 }), /output budget/);
  await assert.rejects(run('deadline', { ...one, timeout_ms: 100 }), /deadline/);
  const controller = new AbortController();
  const cancelled = run('cancelled', one, controller.signal);
  const cancelTimer = setTimeout(() => controller.abort(new Error('Test cancellation')), 250);
  try {
    await assert.rejects(cancelled, /Test cancellation/);
  } finally {
    clearTimeout(cancelTimer);
  }
  const badBundle = JSON.parse(await readFile(request.bundle, 'utf8'));
  badBundle.identity.state_hash = '0'.repeat(64);
  const badPath = join(output, 'mismatched-bundle.json');
  await writeFile(badPath, JSON.stringify(badBundle));
  await assert.rejects(run('mismatch', { ...one, bundle: badPath }), /does not match/);
  const badEndpoint = JSON.parse(await readFile(one.jobs[0].expected_bundle, 'utf8'));
  // Leave the correct identity/hash intact: comparison must inspect all state.
  badEndpoint.snapshot.__mismatch = true;
  const endpointPath = join(output, 'mismatched-endpoint.json');
  await writeFile(endpointPath, JSON.stringify(badEndpoint));
  const mismatched = {
    ...one,
    jobs: [{ ...one.jobs[0], expected_bundle: endpointPath }],
  };
  await assert.rejects(run('snapshot-mismatch', mismatched), /does not match/);
  delete badEndpoint.snapshot.__mismatch;
  (badEndpoint.mode === 'session' ? badEndpoint.session_save : badEndpoint.checkpoint).__mismatch =
    true;
  await writeFile(endpointPath, JSON.stringify(badEndpoint));
  await assert.rejects(
    run('checkpoint-mismatch', mismatched),
    /complete native\/Wasm values differ/,
  );
  // Alter only the sign of an existing checkpoint zero. A JSON stringify round
  // trip or a lossy comparison could silently turn this corruption back into 0.
  const numericEndpoint = JSON.parse(await readFile(one.jobs[0].expected_bundle, 'utf8'));
  function markPositiveZero(value) {
    if (!value || typeof value !== 'object') return false;
    for (const key of Object.keys(value)) {
      if (Object.is(value[key], 0)) {
        value[key] = '__capture_negative_zero__';
        return true;
      }
      if (markPositiveZero(value[key])) return true;
    }
    return false;
  }
  assert.ok(
    markPositiveZero(
      numericEndpoint.mode === 'session'
        ? numericEndpoint.session_save
        : numericEndpoint.checkpoint,
    ),
    'Numeric transport check needs a checkpoint with a positive zero',
  );
  await writeFile(
    endpointPath,
    JSON.stringify(numericEndpoint).replace('"__capture_negative_zero__"', '-0'),
  );
  await assert.rejects(run('signed-zero', mismatched), /complete native\/Wasm values differ/);
  const difference = JSON.parse(
    await readFile(
      join(output, 'signed-zero', `${one.jobs[0].id}-checkpoint.difference.json`),
      'utf8',
    ),
  ).first_difference;
  assert.equal(difference.actual.binary64, '0000000000000000');
  assert.equal(difference.expected.binary64, '8000000000000000');
  for (const name of [
    'budget',
    'deadline',
    'cancelled',
    'mismatch',
    'snapshot-mismatch',
    'checkpoint-mismatch',
    'signed-zero',
  ])
    await assert.rejects(access(join(output, name, 'batch.json')));
  const coldMs = baseline.reduce((sum, report) => sum + report.wall_ms, 0);
  const replayTicks = warm.limits.ticks;
  const replayMs = warm.jobs.reduce((sum, job) => sum + job.replay_ms, 0);
  const report = {
    format: 'engine-capture-batch-acceptance',
    version: 1,
    passed: true,
    publication: warm.publication,
    browser: warm.browser,
    software_forced: warm.software_forced,
    jobs: warm.jobs.length,
    captures: warm.limits.captures,
    cold_total_ms: coldMs,
    warm_total_ms: warm.wall_ms,
    parallel_total_ms: parallel.wall_ms,
    cold_over_warm: coldMs / warm.wall_ms,
    replay_ticks: replayTicks,
    replay_ms: replayMs,
    replay_ticks_per_second: (replayTicks * 1000) / replayMs,
    capture_ms: distribution(warm.jobs.flatMap((job) => job.frames.map((f) => f.capture_ms))),
    phase_ms: Object.fromEntries(
      [
        'restore_roundtrip_ms',
        'oracle_read_ms',
        'advance_roundtrip_ms',
        'finish_roundtrip_ms',
        'finish_boundary_overhead_ms',
        'checkpoint_compare_ms',
      ].map((phase) => [phase, distribution(warm.jobs.map((job) => job.timings[phase]))]),
    ),
    wasm_memory_bytes: warm.jobs.map((job) => job.wasm_memory_bytes),
    exact_snapshot_checkpoint_and_png_match: true,
    simulation_only_without_oracle_matched: true,
    negative_controls: [
      'output_budget',
      'deadline',
      'cancellation',
      'wrong_initial_state',
      'full_snapshot_mismatch_with_correct_hash',
      'checkpoint_mismatch',
      'checkpoint_signed_zero_mismatch',
    ],
    scope:
      'Local fixture measurement; cold/warm include publication verification, browser and Wasm setup. Replay timing excludes capture. No general game-speed or cross-device pixel guarantee.',
  };
  if (options.has('max-finish-boundary-ms')) {
    const budget = Number(options.get('max-finish-boundary-ms'));
    assert.ok(Number.isFinite(budget) && budget > 0, 'Invalid finish-boundary budget');
    assert.ok(
      report.phase_ms.finish_boundary_overhead_ms.p95 <= budget,
      'Warm endpoint browser-boundary p95 exceeds the requested budget',
    );
    report.finish_boundary_budget_ms = budget;
  }
  await writeFile(join(output, 'acceptance.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(JSON.stringify(report, null, 2));
}
