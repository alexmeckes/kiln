// Offline acceptance of retained measurements. This never starts a browser,
// rebuilds an application, or changes the original report's verdicts.
import { readFile, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const MEMORY_LIMIT = 128 * 1024 * 1024;
const ACTIVE_GATES = [
  'p95',
  'active_stalls',
  'pacing',
  'discarded',
  'progress',
  'clock_matches_actual_steps',
  'clock_conservation',
  'independent_segments',
];

export function observedMemory(observation) {
  const samples = [
    ...(observation?.resources ?? []),
    ...(observation?.boundaries ?? []),
    ...(observation?.operations ?? []).flatMap((entry) => [entry.before, entry.after]),
  ].filter(Boolean);
  let wasmPeak = 0;
  let renderPeak = 0;
  let incomplete = 0;
  for (const sample of samples) {
    const wasm = sample.wasm_linear_memory_bytes;
    const allocations = ['mesh_resident_bytes', 'texture_resident_bytes', 'scene_color_bytes'].map(
      (key) => sample.renderer?.[key],
    );
    if (
      !Number.isFinite(wasm) ||
      wasm <= 0 ||
      allocations.some((value) => !Number.isFinite(value) || value < 0)
    ) {
      incomplete++;
      continue;
    }
    wasmPeak = Math.max(wasmPeak, wasm);
    renderPeak = Math.max(
      renderPeak,
      allocations.reduce((sum, value) => sum + value, 0),
    );
  }
  const complete = samples.length > 0 && incomplete === 0;
  return {
    samples: samples.length,
    incomplete_samples: incomplete,
    wasm_peak_bytes: complete ? wasmPeak : null,
    tracked_render_peak_bytes: complete ? renderPeak : null,
    limit_bytes: MEMORY_LIMIT,
    passed: complete && wasmPeak <= MEMORY_LIMIT && renderPeak <= MEMORY_LIMIT,
    scope:
      'Observed snapshots only, not between-sample peaks. Tracked render sum is mesh CPU/GPU residency + texture storage + scene color target; it excludes unreported GPU allocations and is not physical GPU residency.',
  };
}

export function assessRun(run) {
  const memory = observedMemory(run.observation);
  const active = Object.fromEntries(ACTIVE_GATES.map((key) => [key, run.budget?.[key] === true]));
  return {
    name: run.name,
    backend: run.backend,
    mode: run.mode,
    workload_valid: run.passed === true,
    active_checks: active,
    observed_memory: memory,
    inclusive_stalls_passed: run.budget?.inclusive_stalls === true,
    transport_events_clean: run.transport_events_clean ?? null,
    unexplained_delivery_failures: run.transport?.unexplained ?? [],
    overall_passed: run.passed === true && Object.values(active).every(Boolean) && memory.passed,
    error: run.error ?? null,
  };
}

export function assessReport(report) {
  const runs = (report.runs ?? []).map(assessRun);
  const configuration = report.configuration;
  const expected = [];
  if (
    configuration &&
    ['all', 'webgpu', 'webgl'].includes(configuration.backend) &&
    ['both', 'ordinary', 'instrumented'].includes(configuration.mode) &&
    [configuration.runs, configuration.instrumentedRuns].every(
      (count) => Number.isSafeInteger(count) && count > 0 && count <= 5,
    )
  ) {
    const backends =
      configuration.backend === 'all' ? ['webgpu', 'webgl'] : [configuration.backend];
    const modes =
      configuration.mode === 'both' ? ['ordinary', 'instrumented'] : [configuration.mode];
    for (const backend of backends) {
      for (const mode of modes) {
        const count = mode === 'ordinary' ? configuration.runs : configuration.instrumentedRuns;
        for (let index = 1; index <= count; index++)
          expected.push({ name: `${backend}-${mode}-${index}`, backend, mode });
      }
    }
  }
  const complete =
    expected.length > 0 &&
    runs.length === expected.length &&
    new Set(runs.map((run) => run.name)).size === runs.length &&
    expected.every((entry) =>
      runs.some(
        (run) =>
          run.name === entry.name && run.backend === entry.backend && run.mode === entry.mode,
      ),
    );
  return {
    format: 'engine-campaign-offline-acceptance-v1',
    scope:
      'Explicit workload + active pacing/clock + observed memory acceptance. Inclusive lifecycle stalls and transport events remain separate; no mobile, physical presentation or complete GPU memory claim.',
    raw_performance_gate_passed: report.performance_gate_passed ?? null,
    raw_field_scope:
      report.performance_gate_scope ??
      'The older frozen cohort harness field folds only active_budget_passed; it omits workload validity and memory and is not the overall acceptance result.',
    expected_runs: expected,
    cohort_complete: complete,
    overall_passed:
      report.passed === true &&
      complete &&
      configuration.negativeControl === 'none' &&
      runs.every((run) => run.overall_passed),
    runs,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { values } = parseArgs({
    options: { report: { type: 'string' }, output: { type: 'string' } },
  });
  if (!values.report || !values.output) throw new Error('Required --report and --output');
  const bytes = await readFile(values.report);
  const result = assessReport(JSON.parse(bytes));
  const hash = (input) => createHash('sha256').update(input).digest('hex');
  result.report_sha256 = hash(bytes);
  result.acceptance_script_sha256 = hash(await readFile(new URL(import.meta.url)));
  result.created_at = new Date().toISOString();
  await writeFile(values.output, JSON.stringify(result, null, 2) + '\n', { flag: 'wx' });
  console.log(JSON.stringify({ overall_passed: result.overall_passed, output: values.output }));
}
