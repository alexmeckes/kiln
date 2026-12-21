// Exercise the retained-evidence reader with tiny fake bindings and no builds.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';

class WasmSimulation {
  tick = 0;
  score = 0;
  action_step(ticks, input) {
    this.tick += ticks;
    for (const message of JSON.parse(input).messages ?? []) this.score += message.amount;
  }
  state_json() {
    return JSON.stringify(this);
  }
  save_game() {
    return this.state_json();
  }
  saved_candidate(save) {
    return Object.assign(new WasmSimulation(), JSON.parse(save));
  }
  set_profiling() {
    // Profiling begins after both inputs have been read. Changing just gzip's
    // timestamp leaves the decoded JSON identical, but must break the guard.
    const file = process.env.TEST_MUTATE_GZIP;
    if (!file) return;
    delete process.env.TEST_MUTATE_GZIP;
    const bytes = readFileSync(file);
    bytes[4] ^= 1;
    writeFileSync(file, bytes);
  }
  runtime_profile_json() {
    return JSON.stringify({ faults: 0, invalid_clocks: 0, dropped_series: 0, series: {} });
  }
  free() {}
}

const script = fileURLToPath(new URL('../dev/compare-runtime-replay.mjs', import.meta.url));
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const root = mkdtempSync(join(tmpdir(), 'engine-compare-replay-'));
try {
  const args = [script, '--project', root, '--pairs', '1'];
  const packed = join(root, 'candidate/case-000-native.json.gz');
  function check(name, error, mutate = false) {
    const output = join(root, name);
    const child = spawnSync(process.execPath, [...args, '--output', output], {
      encoding: 'utf8',
      env: { ...process.env, TEST_MUTATE_GZIP: mutate ? packed : '' },
      timeout: 10000,
    });
    assert.ifError(child.error);
    assert.equal(child.status, error ? 1 : 0, name + ': ' + child.stderr);
    const report = JSON.parse(readFileSync(join(output, 'report.json')));
    assert.equal(report.passed, !error);
    if (error) return assert.match(report.error, error);
    assert.equal(report.runs.length, 2);
    const parseLines = (text) =>
      text
        .trim()
        .split('\n')
        .map((line) => JSON.parse(line));
    assert.deepEqual(
      parseLines(child.stdout),
      report.runs.map(({ pair, side, seconds }) => ({ pair, side, seconds })),
    );
    const events = parseLines(child.stderr);
    assert(events.every((event) => event.engine_progress && event.phase === 'runtime_replay'));
    for (const run of report.runs) {
      assert.equal(run.cases[0].passed, true);
      const steps = events.filter((event) => event.side === run.side);
      assert.deepEqual(
        steps.map((event) => event.stage),
        ['load', 'evidence', 'profile', 'replay'],
      );
      for (const event of steps.slice(1)) {
        assert.equal(event.path, row.path);
        assert.equal(event.index, 1);
        assert.equal(event.total, 1);
      }
      assert.equal(steps.at(-1).pair, run.pair);
      assert.equal(steps.at(-1).pairs, 1);
    }
  }

  // The native platform mock alone supplies the scoring message after the save.
  const authored = { path: 'scene.json', ticks: 2, platform: { policy: {} } };
  const request = { ...authored, checkpoint_at: 1, response: { mode: 'full' } };
  const resolved = {
    path: authored.path,
    ticks: 2,
    checkpoint_at: 1,
    actions: [{ actions: {} }, { actions: {}, messages: [{ amount: 1 }] }],
  };
  const snapshot = { tick: 2, score: 1 };
  const result = {
    passed: true,
    resolved_request: resolved,
    snapshot,
    continuation: {
      passed: true,
      checkpoint_at: 1,
      save: { tick: 1, score: 0 },
      restored_snapshot: snapshot,
    },
  };
  const reply = JSON.stringify({ ok: true, result });
  const row = { passed: true, path: 'case.json', request_sha256: sha(JSON.stringify(authored)) };
  function report(side, encoding, entry = row) {
    const data = {
      passed: true,
      build_id: side,
      native_sha256: sha(side),
      wasm_sha256: sha('wasm-' + side),
      case_count: 1,
      cases: [entry],
    };
    if (encoding) data.snapshot_storage = { encoding };
    writeFileSync(join(root, side, 'report.json'), JSON.stringify(data));
  }
  writeFileSync(join(root, row.path), JSON.stringify(authored));
  writeFileSync(join(root, authored.path), '{}');
  writeFileSync(join(root, 'package.json'), '{"type":"module"}');
  for (const side of ['baseline', 'candidate']) {
    const dir = join(root, side);
    const pkg = join(dir, 'web/pkg');
    mkdirSync(pkg, { recursive: true });
    writeFileSync(join(pkg, 'engine_web_bg.wasm'), 'wasm-' + side);
    writeFileSync(
      join(pkg, 'engine_web.js'),
      `import {readFileSync,writeFileSync} from 'node:fs';
       export function initSync() {}
       export ${WasmSimulation.toString()}`,
    );
    const build = {
      status: 'ready',
      profile: 'dev',
      build_id: side,
      native: join(dir, 'native'),
      web: join(dir, 'web'),
    };
    writeFileSync(build.native, side);
    writeFileSync(join(dir, 'build.json'), JSON.stringify({ result: build }));
    writeFileSync(join(dir, 'case-000-request.json'), JSON.stringify(request));
    writeFileSync(join(dir, 'case-000-resolved-request.json'), JSON.stringify(resolved));
    writeFileSync(join(dir, 'case-000-native.json'), reply);
    report(side);
    args.push('--' + side, join(dir, 'build.json'), '--' + side + '-evidence', dir);
  }

  check('legacy');
  report('candidate', 'identity');
  check('identity');
  const tape = join(root, 'candidate/case-000-resolved-request.json');
  writeFileSync(tape, JSON.stringify({ ...resolved, actions: [] }));
  check('altered-platform-tape', /resolved-request: exact snapshot mismatch at \/actions/);
  writeFileSync(tape, JSON.stringify(resolved));
  report('candidate', 'unknown');
  check('bad-encoding', /Unsupported simulation evidence encoding/);
  report('candidate', 'gzip');
  check('missing-gzip-despite-plain-file', /direct native evidence/);
  writeFileSync(packed, gzipSync(reply));
  check('mixed-encodings');
  report('candidate', 'gzip', { ...row, native_reused: true });
  check('reused-despite-local-file', /direct native evidence/);
  report('candidate', 'gzip');
  check('changed-gzip', /Changed input: .*case-000-native\.json\.gz/, true);
  writeFileSync(packed, gzipSync(reply).subarray(0, 16));
  check('truncated-gzip', /unexpected end of file/i);
  snapshot.score += Number.EPSILON;
  writeFileSync(packed, gzipSync(JSON.stringify({ ok: true, result })));
  check('strict-snapshot', /cross-build-complete-snapshot: exact snapshot mismatch at \/score/);
} finally {
  rmSync(root, { recursive: true, force: true });
}
console.log('Retained runtime replay storage, platform tape and exact comparison checks passed.');
