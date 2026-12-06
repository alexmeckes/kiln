// Negative controls for evidence reuse; the Workshop proof runs actual native/Wasm code.
import assert from 'node:assert/strict';
import {
  mkdtempSync,
  writeFileSync,
  readFileSync,
  rmSync,
  symlinkSync,
  chmodSync,
  mkdirSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import {
  loadNativeEvidence,
  loadNativeVerdicts,
  loadDeclaredTestEvidence,
  evidenceHash as hash,
  sourceInventory,
} from './native-verification-evidence.mjs';

const root = mkdtempSync(join(tmpdir(), 'native-evidence-'));
try {
  const evidenceRoot = join(root, '.engine');
  mkdirSync(evidenceRoot);
  const request = {
    path: 'scene.json',
    ticks: 4,
    checkpoint_at: 2,
    assertions: [],
    response: { mode: 'full' },
  };
  const native = {
    passed: true,
    snapshot: { tick: 4 },
    continuation: {
      passed: true,
      checkpoint_at: 2,
      save: { tick: 2 },
      restored_snapshot: { tick: 4 },
    },
  };
  writeFileSync(join(root, 'engine.toml'), 'manifest');
  writeFileSync(join(root, 'case.json'), JSON.stringify(request));
  const suite = {
    suite_id: 'suite',
    manifest_revision: hash('manifest'),
    case_count: 1,
    cases: [{ path: 'case.json', revision: hash(JSON.stringify(request)) }],
  };
  const mockBody = `const fs = require('node:fs');
fs.appendFileSync(${JSON.stringify(join(evidenceRoot, 'calls'))}, process.argv[2]+'\\n');
if (process.argv[2] === 'test' && !process.argv.includes('--rust-only')) process.exit(2);
if (process.env.ENGINE_CLI_COMPACT !== (process.argv[2] === 'scenario' ? '1' : '0')) process.exit(3);
const result = process.argv[2] === 'test' ? {scope:'rust_tests',scenario_tests:'not_run',passed:true,
rust_tests:'passed',build_id:'build',suite_id:'suite',test_timings_seconds:{rust:0}}
: ${JSON.stringify(native)};
console.log(JSON.stringify({ok:true,result}));
`;
  let executable = join(root, 'engine');
  let canExecMock = true;
  if (process.platform === 'win32') {
    const mockScript = join(evidenceRoot, 'mock-engine.cjs');
    const stubSource = join(evidenceRoot, 'mock-engine.rs');
    executable = join(root, 'engine.exe');
    writeFileSync(mockScript, mockBody);
    writeFileSync(
      stubSource,
      `fn main() {\n` +
        `    let s = std::process::Command::new(${JSON.stringify(process.execPath)})\n` +
        `        .arg(${JSON.stringify(mockScript)})\n` +
        `        .args(std::env::args_os().skip(1))\n` +
        `        .status()\n` +
        `        .expect("spawn node mock");\n` +
        `    std::process::exit(s.code().unwrap_or(1));\n` +
        `}\n`,
    );
    const compiled = spawnSync('rustc', [stubSource, '-o', executable], { encoding: 'utf8' });
    if (compiled.status !== 0) {
      canExecMock = false;
      writeFileSync(executable, mockBody);
    }
  } else {
    writeFileSync(executable, `#!${process.execPath}\n${mockBody}`);
    chmodSync(executable, 0o755);
  }
  const nativeSha256 = hash(readFileSync(executable));
  const build = {
    source_hash: 'source',
    native: executable,
    profile: 'dev',
    status: 'ready',
    stale: false,
    build_id: 'build',
  };
  const path = join(evidenceRoot, 'evidence.json');
  function publish(edit = () => {}) {
    const req = { cases: [{ id: '0', scenario: structuredClone(request) }] };
    const result = {
      ok: true,
      result: {
        passed: true,
        scope: 'native_feedback_batch',
        acceptance: false,
        case_count: 1,
        source_hash: 'source',
        native_sha256: nativeSha256,
        cases: [{ id: '0', outcome: 'passed', result: structuredClone(native) }],
      },
    };
    const index = {
      version: 1,
      sources: sourceInventory(root),
      source_hash: 'source',
      native_sha256: nativeSha256,
      suite_id: suite.suite_id,
      manifest_revision: suite.manifest_revision,
      cases: [{ id: '0', ...suite.cases[0] }],
    };
    edit(req, result, index);
    const requestBytes = JSON.stringify(req),
      resultBytes = JSON.stringify(result);
    writeFileSync(join(evidenceRoot, 'request.json'), requestBytes);
    writeFileSync(join(evidenceRoot, 'result.json'), resultBytes);
    index.batches ??= [
      {
        request: 'request.json',
        request_sha256: hash(requestBytes),
        result: 'result.json',
        result_sha256: hash(resultBytes),
      },
    ];
    writeFileSync(path, JSON.stringify(index));
    return hash(readFileSync(path));
  }
  function load(digest = publish(), extra = {}, reader = loadNativeEvidence) {
    return reader({
      path,
      digest,
      suite,
      build,
      nativeSha256,
      project: root,
      ...extra,
    });
  }
  function checkSymlinkRejected(target, link, check) {
    try {
      symlinkSync(target, link);
    } catch (err) {
      if (process.platform === 'win32' && err && err.code === 'EPERM') {
        console.log(
          `Skipping symlink negative control on Windows without symlink privilege (${link})`,
        );
        return;
      }
      throw err;
    }
    try {
      assert.throws(check, /ordinary bounded file/);
    } finally {
      rmSync(link, { force: true });
    }
  }

  const full = load().find(suite.cases[0], request);
  const verdict = load(publish(), {}, loadNativeVerdicts).find(suite.cases[0], request);
  assert(full.result.continuation.restored_snapshot);
  assert.deepEqual(verdict.result, { passed: true });
  assert.deepEqual(verdict.request, full.request);
  assert.deepEqual(verdict.evidence, full.evidence);
  const sourcePin = publish();
  writeFileSync(join(root, 'new.scene.json'), '{}');
  assert.throws(() => load(sourcePin), /authored sources changed/);
  rmSync(join(root, 'new.scene.json'));
  const python = process.platform === 'win32' ? 'python' : 'python3';
  const inventoryCheck = spawnSync(
    python,
    [
      '-c',
      'import json,sys;from pathlib import Path;from scripts.verification_sources import inventory;print(json.dumps(inventory(Path(sys.argv[1]))))',
      root,
    ],
    { encoding: 'utf8' },
  );
  assert.equal(inventoryCheck.status, 0, inventoryCheck.stderr);
  assert.deepEqual(JSON.parse(inventoryCheck.stdout), sourceInventory(root));

  assert.equal(load().find(suite.cases[0], { ...request, checkpoint_at: 1 }), null);
  assert.equal(load().find(suite.cases[0], { ...request, ticks: 5 }), null);
  assert.equal(load(publish(), { nativeSha256: 'changed' }).find(suite.cases[0], request), null);
  assert.equal(
    load(publish(), { build: { ...build, source_hash: 'changed' } }).find(suite.cases[0], request),
    null,
  );
  assert.equal(loadNativeEvidence({}).find(suite.cases[0], request), null);
  assert.throws(() => load('0'.repeat(64)), /digest changed/);
  let digest = publish();
  writeFileSync(join(evidenceRoot, 'result.json'), '{}');
  assert.throws(() => load(digest), /digest changed/);
  digest = publish();
  rmSync(join(evidenceRoot, 'result.json'));
  assert.throws(() => load(digest), /ENOENT/);
  checkSymlinkRejected(join(evidenceRoot, 'request.json'), join(evidenceRoot, 'result.json'), () =>
    load(digest),
  );
  for (const edit of [
    (_, result) => {
      result.result.cases[0].result.passed = false;
    },
    (_, result) => {
      delete result.result.cases[0].result.snapshot;
    },
    (_, result) => {
      result.result.cases[0].result.continuation.passed = false;
    },
    (_, result) => {
      result.result.cases[0].result.continuation.checkpoint_at = 1;
    },
    (_, result) => {
      result.result.cases = [];
    },
    (_, result) => {
      result.result.cases[0].id = 'other';
    },
    (_, __, index) => {
      index.suite_id = 'changed';
    },
    (_, __, index) => {
      index.cases[0].revision = 'changed';
    },
    (_, __, index) => {
      index.batches = [{ request: '../request.json' }];
    },
  ]) {
    const invalid = publish(edit);
    assert.throws(() => load(invalid));
    assert.throws(() => load(invalid, {}, loadNativeVerdicts));
    assert.throws(() => load(invalid, { nativeSha256: 'different' }));
  }

  writeFileSync(join(evidenceRoot, 'build.json'), JSON.stringify({ result: build }));
  writeFileSync(join(evidenceRoot, 'suite.json'), JSON.stringify({ result: suite }));
  let runId = 0;
  function verify(digest) {
    const output = join(evidenceRoot, 'run-' + runId++);
    const args = [
      resolve('scripts/verify-tests.mjs'),
      '--project',
      root,
      '--engine',
      executable,
      '--build',
      join(evidenceRoot, 'build.json'),
      '--suite',
      join(evidenceRoot, 'suite.json'),
      '--output',
      output,
    ];
    if (digest) args.push('--native-evidence', path, '--native-evidence-sha256', digest);
    const run = spawnSync(process.execPath, args, {
      encoding: 'utf8',
      env: { ...process.env, ENGINE_CLI_COMPACT: '0' },
    });
    return { run, output, report: JSON.parse(readFileSync(join(output, 'report.json'))) };
  }
  if (!canExecMock) {
    console.log(
      'Skipping verify-tests subprocess checks on Windows without rustc to compile mock engine shim',
    );
  } else {
    let checked = verify(publish());
    assert.equal(checked.run.status, 0, checked.run.stdout + checked.run.stderr);
    assert.equal(checked.report.native_reused, 1);
    assert.equal(checked.report.native_executed, 0);
    assert.equal(readFileSync(join(evidenceRoot, 'calls'), 'utf8'), 'test\n');
    checked = verify();
    assert.equal(checked.run.status, 0);
    assert.equal(JSON.parse(checked.run.stdout).executed_evidence_sha256, undefined);
    assert.equal(checked.report.native_executed, 1);
    assert.equal(readFileSync(join(evidenceRoot, 'calls'), 'utf8'), 'test\ntest\nscenario\n');
    checked = verify(
      publish((req, result) => {
        req.cases[0].scenario.checkpoint_at = 1;
        result.result.cases[0].result.continuation.checkpoint_at = 1;
      }),
    );
    assert.equal(checked.run.status, 0);
    assert.equal(checked.report.native_reused, 0);
    assert.equal(checked.report.native_executed, 1);
    const pin = JSON.parse(checked.run.stdout).executed_evidence_sha256;
    const testPath = join(checked.output, 'report.json');
    function declared(overrides = {}) {
      return loadDeclaredTestEvidence({
        project: root,
        path: testPath,
        digest: pin,
        build,
        nativeSha256,
        suite,
        ...overrides,
      });
    }
    const matched = declared().find(suite.cases[0], request);
    assert.deepEqual(matched.result, native);
    assert.equal(matched.evidence.stage, 'test');
    assert.equal(matched.evidence.file, 'case-0.json');
    assert.equal(declared().find(suite.cases[0], { ...request, checkpoint_at: 1 }), null);
    assert.equal(declared({ nativeSha256: 'other' }).find(suite.cases[0], request), null);
    assert.equal(
      declared({ build: { ...build, build_id: 'other' } }).find(suite.cases[0], request),
      null,
    );
    assert.equal(
      declared({ build: { ...build, source_hash: 'other' } }).find(suite.cases[0], request),
      null,
    );
    assert.throws(() => declared({ digest: '0'.repeat(64) }), /digest changed/);
    assert.throws(() => declared({ suite: { ...suite, manifest_revision: 'other' } }));
    assert.throws(() => declared({ suite: { ...suite, cases: [] } }));
    const loaded = declared();
    mkdirSync(join(root, 'test-results'));
    writeFileSync(join(root, 'test-results', 'run.log'), 'active verification output');
    loaded.verifySources();
    writeFileSync(join(root, 'new.scene.json'), '{}');
    assert.throws(() => loaded.verifySources(), /authored sources changed/);
    assert.throws(() => declared(), /authored sources changed/);
    rmSync(join(root, 'new.scene.json'));
    for (const name of ['case-0-request.json', 'case-0.json']) {
      const file = join(checked.output, name);
      const original = readFileSync(file);
      writeFileSync(file, '{}');
      assert.throws(() => declared().find(suite.cases[0], request), /digest changed/);
      rmSync(file);
      checkSymlinkRejected(testPath, file, () => declared().find(suite.cases[0], request));
      writeFileSync(file, original);
    }
    digest = publish();
    const before = readFileSync(join(evidenceRoot, 'calls'), 'utf8');
    writeFileSync(join(evidenceRoot, 'result.json'), '{}');
    checked = verify(digest);
    assert.notEqual(checked.run.status, 0);
    assert.match(checked.report.error, /digest changed/);
    assert.equal(
      readFileSync(join(evidenceRoot, 'calls'), 'utf8'),
      before,
      'Tampering must fail before running tests',
    );
  }
  console.log(
    'Native evidence identity, request, corruption, save and execution-fallback checks passed',
  );
} finally {
  rmSync(root, { recursive: true, force: true });
}
