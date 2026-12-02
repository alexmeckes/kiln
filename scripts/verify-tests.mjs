// Compose independent Rust tests with exact native scenario evidence or execution.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync, mkdirSync, realpathSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { loadNativeEvidence, evidenceHash } from './native-verification-evidence.mjs';
import {
  verifySuiteSources,
  fullEvidenceRequest,
  confined,
  commandFailure,
  MAX_COMMAND_BYTES,
} from './verify-simulation.mjs';

async function main() {
  const options = new Map();
  for (let i = 2; i < process.argv.length; i += 2) {
    assert(process.argv[i].startsWith('--') && process.argv[i + 1], 'Expected --option value');
    options.set(process.argv[i].slice(2), process.argv[i + 1]);
  }
  for (const key of ['project', 'engine', 'build', 'suite', 'output'])
    assert(options.has(key), 'Missing --' + key);
  const project = realpathSync(options.get('project')),
    output = resolve(options.get('output'));
  mkdirSync(output);
  const report = { passed: false, tests: [], native_reused: 0, native_executed: 0 };
  try {
    const build = JSON.parse(readFileSync(options.get('build'))).result;
    const suite = JSON.parse(readFileSync(options.get('suite'))).result;
    assert(
      Array.isArray(suite.cases) &&
        suite.cases.length > 0 &&
        suite.cases.length <= 128 &&
        suite.cases.length === suite.case_count,
      'Expected the complete declared suite',
    );
    assert.equal(build.profile, 'dev');
    assert.equal(build.status, 'ready');
    assert.equal(build.stale, false);
    report.build_id = build.build_id;
    report.suite_id = suite.suite_id;
    verifySuiteSources(project, suite);
    const evidence = loadNativeEvidence({
      project,
      path: options.get('native-evidence'),
      digest: options.get('native-evidence-sha256'),
      build,
      suite,
      nativeSha256: evidenceHash(readFileSync(confined(project, build.native))),
    });
    const timeout = Number(options.get('timeout-ms') ?? 120000);
    assert(Number.isInteger(timeout) && timeout > 0 && timeout <= 3600000, 'Invalid timeout');
    function command(executable, args, name) {
      const result = spawnSync(executable, args, {
        cwd: project,
        encoding: 'utf8',
        stdio: ['ignore', 'pipe', 'inherit'],
        timeout,
        maxBuffer: MAX_COMMAND_BYTES,
      });
      writeFileSync(join(output, name + '.json'), result.stdout ?? '');
      const failure = commandFailure(result, {
        label: 'Test',
        name,
        timeout,
        maxBuffer: MAX_COMMAND_BYTES,
      });
      if (failure) throw new Error(failure.message);
      const value = JSON.parse(result.stdout);
      assert.equal(value.ok, true, JSON.stringify(value.error));
      return value.result;
    }
    const rust = command(
      options.get('engine'),
      ['test', '--rust-only', '--project', project],
      'rust',
    );
    assert.equal(rust.scope, 'rust_tests');
    assert.equal(rust.scenario_tests, 'not_run');
    assert.equal(rust.passed, true);
    assert.equal(rust.rust_tests, 'passed');
    assert.equal(rust.build_id, build.build_id);
    assert.equal(rust.suite_id, suite.suite_id);
    report.rust_tests = rust.rust_tests;
    report.rust_test_output = rust.rust_test_output;
    report.test_timings_seconds = { rust: rust.test_timings_seconds.rust, scenarios: 0 };
    verifySuiteSources(project, suite);
    evidence.verifySources();
    const start = performance.now();
    for (const [i, item] of suite.cases.entries()) {
      const bytes = readFileSync(confined(project, item.path));
      assert.equal(evidenceHash(bytes), item.revision, 'Scenario source changed');
      const request = fullEvidenceRequest(JSON.parse(bytes));
      const found = evidence.find(item, request);
      let result;
      const started = performance.now();
      if (found) {
        result = found.result;
        report.native_reused++;
      } else {
        const name = `case-${i}`,
          path = join(output, name + '-request.json');
        writeFileSync(path, JSON.stringify(request));
        result = command(build.native, ['scenario', '--project', project, '--request', path], name);
        report.native_executed++;
      }
      assert.equal(result.passed, true, `Scenario failed: ${item.path}`);
      report.tests.push({
        path: item.path,
        result: { passed: true },
        native_reused: !!found,
        evidence: found?.evidence,
        seconds: (performance.now() - started) / 1000,
      });
    }
    report.test_timings_seconds.scenarios = (performance.now() - start) / 1000;
    verifySuiteSources(project, suite);
    evidence.verifySources();
    report.passed = true;
  } catch (error) {
    report.error = String(error);
    process.exitCode = 1;
  } finally {
    writeFileSync(join(output, 'report.json'), JSON.stringify(report));
  }
  console.log(
    JSON.stringify({
      passed: report.passed,
      report: join(output, 'report.json'),
      error: report.error,
    }),
  );
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
