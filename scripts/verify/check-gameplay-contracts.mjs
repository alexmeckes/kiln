// Build the native CLI and web/pkg together before running this proof.
// The Rust-only fixture uses the same pinned wasm-bindgen as build-web.sh.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { initSync, WasmSimulation } from '../../web/pkg/engine_web.js';
import { readReplay, replayTo } from '../../web/app/replay.js';
import { replayCase } from '../verify-simulation.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const target = resolve(root, process.env.CARGO_TARGET_DIR || 'target');
const suffix = process.platform === 'win32' ? '.exe' : '';
const kiln = process.env.KILN_BIN || join(target, 'debug', 'kiln' + suffix);
const bindgen = process.env.WASM_BINDGEN || join(root, '.tools', 'bin', 'wasm-bindgen' + suffix);
const privateDir = mkdtempSync(join(tmpdir(), 'kiln-contracts-'));
const project = join(privateDir, 'arcade');
const read = (file) => JSON.parse(readFileSync(join(project, file), 'utf8'));
const cli = (command, args, { input, pass = true } = {}) => {
  const out = spawnSync(kiln, [command, '--project', project, ...args], {
    cwd: root,
    input: input == null ? undefined : JSON.stringify(input),
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
    timeout: 120000,
  });
  if (out.error) throw out.error;
  const envelope = JSON.parse(out.stdout);
  assert.equal(envelope.ok, true, JSON.stringify(envelope.error));
  assert.equal(envelope.result.passed, pass, command + ' outcome');
  assert.equal(out.status, pass ? 0 : 1, command + ' status');
  return envelope.result;
};

// Damage a copy only. A discovered rule must find the edit, the original
// witness must replay in Studio, and the repaired game must match Wasm and
// the pristine native state through save and restore.
function verifyRepair(tape, originalHash) {
  const loop = (input, pass = true) => cli('loop', ['--request', '-'], { input, pass });
  const scene = read(tape.path);
  const hp = '/resources/engine.script_state@1/globals/hp';
  const { scenes } = loop({ operation: 'suggest', scene: tape.path });
  const rule = scenes[0].suggestions.find(
    ({ invariant: { check } }) => check.path === hp && check.op === 'lte' && check.value === 3,
  );
  assert(rule);
  const check = read('checks/opening.json');
  check.scenario.invariants.push(rule.invariant);
  const target = {
    entity: '60000000-0000-4000-8000-000000000010',
    component: 'engine.script@1',
    pointer: '/source',
  };
  const script = scene.entities[target.entity].components[target.component].source;
  const broken = script.replace('game_set("hp", 3)', 'game_set("hp", 4)');
  assert.notEqual(script, broken);
  const edited = JSON.parse(
    execFileSync(
      kiln,
      [
        'set',
        '--project',
        project,
        '--scene',
        tape.path,
        '--entity',
        target.entity,
        '--component',
        target.component,
        '--pointer',
        target.pointer,
        '--value',
        JSON.stringify(broken),
      ],
      { encoding: 'utf8' },
    ),
  );
  assert.equal(edited.result.after, broken);
  const report = loop(
    { operation: 'check', probes: 0, checks: [check], preview_repair: target },
    false,
  );
  const found = report.cases.find(({ id }) => id === 'check/1').result;
  assert.equal(found.counterexample.detail.name, rule.invariant.name);
  assert.equal(found.source.document_revision, edited.result.after_revision);
  const { scenario } = readReplay(found, {
    path: tape.path,
    revision: edited.result.after_revision,
  });
  const exact = cli('scenario', ['--request', '-'], { input: scenario });
  const damagedSource = readFileSync(join(project, tape.path), 'utf8');
  replayCase(WasmSimulation, damagedSource, scenario, exact, () => {});
  assert.equal(found.repair.status, 'review_required');
  assert.equal(found.repair.passed, false);
  const visual = found.repair.verification.visual;
  assert.equal(visual.passed, true);
  assert.equal(visual.original.evidence_id, found.counterexample.visual.evidence_id);
  assert.equal(visual.comparison.comparable, true);
  assert(visual.comparison.frames.some(({ diff }) => diff.changed_pixels > 0));
  assert.equal(visual.evidence_id, found.repair.visual_review.evidence_id);
  // The original starts at 4 HP and never triggers hp < 3 on this tape.
  // Compare the old image at the proposed event's exact input anyway.
  const paired = visual.cases[0].comparison;
  assert.equal(paired.basis, 'candidate_input_boundaries');
  assert.equal(paired.comparable, true);
  assert.deepEqual(
    paired.frames.map((frame) => frame.at),
    [0, 1, 2, 5, 6, 7],
  );
  assert(paired.frames.find((frame) => frame.at === 6).diff.changed_pixels > 0);
  const [opening, hit] = visual.cases[0].checkpoints;
  assert.equal(opening.at, 1);
  assert.equal(hit.at, 6);
  assert.match(opening.checks.find(({ rule }) => rule.kind === 'readable').text, /HP: 3/);
  assert.match(hit.checks.find(({ rule }) => rule.kind === 'readable').text, /HP: 2/);
  assert.equal(found.repair.published, false);
  assert.equal(found.repair.after, script);
  assert.equal(found.repair.verification.declared.length, 2);
  const apply = {
    operation: 'repair',
    target,
    check: found.check,
    publish: {
      preview_id: found.repair.preview_id,
      request_id: 'repair-health',
      // Synthetic approval exercises the protocol on the disposable fixture only.
      visual_review: {
        evidence_id: visual.evidence_id,
        reviewer: 'test fixture',
        notes: 'Simulated review of HP at opening and first hit.',
        approved: true,
      },
    },
  };
  const receipt = loop(apply);
  assert(receipt.published);
  assert.deepEqual(loop(apply).receipt, receipt.receipt);
  assert.deepEqual(read(tape.path), scene);
  const result = cli('scenario', ['--request', '-'], { input: tape });
  assert.equal(result.state_hash, originalHash);
  const proof = replayCase(
    WasmSimulation,
    readFileSync(join(project, tape.path), 'utf8'),
    tape,
    result,
    () => {},
  );
  assert(proof.native_save_loaded_in_wasm && proof.wasm_save_continuation);
  assert.equal(loop({ operation: 'check', checks: [check], probes: 0 }).status, 'passed');
  return {
    observed_boundaries: scenes[0].observed_boundaries,
    failing_boundary: found.counterexample.input_boundary,
    search: found.repair.verification.verdict,
    repaired_hash: result.state_hash,
  };
}

function verifyScriptedSession() {
  const id = '80000000-0000-4000-8000-000000000001';
  const path = 'scenes/session.scene.json';
  const scene = {
    schema_version: 1,
    id,
    label: 'Input session',
    entities: {
      '80000000-0000-4000-8000-000000000002': {
        label: 'Controller',
        parent: null,
        components: {
          'engine.world@1': { entry_scene: id, scenes: { [id]: { path } }, transitions: {} },
          'engine.input_map@1': {
            bindings: [{ action: 'charge', kind: 'keyboard', code: 'KeyW', value: 1 }],
          },
          'engine.script@1': {
            enabled: true,
            params: {},
            fuel_limit: 2000,
            source: 'if input_down("charge") { game_set("charged", true); }',
          },
        },
      },
    },
  };
  writeFileSync(join(project, path), JSON.stringify(scene));
  const request = {
    mode: 'session',
    path,
    ticks: 4,
    checkpoint_at: 2,
    seed: 7,
    actions: [{ actions: { charge: 1 } }],
    assertions: [
      { path: '/active/resources/engine.script_state@1/globals/charged', op: 'eq', value: true },
    ],
    invariants: [
      {
        name: 'charged',
        from: 1,
        check: {
          path: '/active/resources/engine.script_state@1/globals/charged',
          op: 'eq',
          value: true,
        },
      },
    ],
  };
  const native = cli('scenario', ['--request', '-'], { input: request });
  const bundle = { format: 'engine-world', version: 1, root_scene: id, scenes: { [id]: scene } };
  const proof = replayCase(WasmSimulation, JSON.stringify(bundle), request, native, () => {});
  assert(proof.native_save_loaded_in_wasm && proof.wasm_save_continuation);
  return proof.invariant_boundaries;
}

function typedFixture() {
  const args = ['--locked', '-p', 'engine_core', '--example', 'gameplay_contracts'];
  const options = { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] };
  const native = JSON.parse(execFileSync('cargo', ['run', ...args], options));
  assert(native.ok, native.error);
  execFileSync('cargo', ['build', ...args, '--target', 'wasm32-unknown-unknown'], options);
  const wasm = join(
    target,
    'wasm32-unknown-unknown',
    'debug',
    'examples',
    'gameplay_contracts.wasm',
  );
  const bindings = join(privateDir, 'bindings');
  execFileSync(bindgen, [wasm, '--target', 'nodejs', '--out-dir', bindings], options);
  const module = createRequire(import.meta.url)(join(bindings, 'gameplay_contracts.js'));
  assert.deepEqual(JSON.parse(module.run_gameplay_contracts()), native);
  assert.equal(native.result.hashes.length, 17);
  assert.equal(native.result.saves.length, 2);
  return native.result.hashes.length;
}

try {
  const typed = typedFixture();
  initSync({ module: readFileSync(join(root, 'web/pkg/engine_web_bg.wasm')) });
  const sourceProject = join(root, 'examples/scripted-arcade');
  mkdirSync(project);
  for (const file of ['engine.toml', 'scenes', 'tests', 'checks'])
    cpSync(join(sourceProject, file), join(project, file), { recursive: true });
  const source = readFileSync(join(project, 'scenes/main.scene.json'), 'utf8');
  const policy = '// @kiln-effects {"writes":["globals"]}\ngame_set("hp",3);';
  const valid = cli('script-check', ['--source', policy]);
  assert.deepEqual(valid.report.effects.writes, ['globals']);
  const denied = cli('script-check', ['--source', policy + ' if false { set_pos(0,0,0); }'], {
    pass: false,
  });
  assert.match(denied.report.diagnostics[0], /self\.transform/);
  const tape = read('tests/playthrough.scenario.json');
  const result = cli('scenario', ['--request', '-'], { input: tape });
  const parity = replayCase(WasmSimulation, source, tape, result, () => {});
  assert.equal(parity.invariant_boundaries, tape.ticks + 1);
  const safe = cli('explore', ['--request', 'checks/opening.json']);
  assert.equal(safe.verdict, 'bounded_safe');
  assert.equal(safe.stats.deepest_boundary, 3);
  const failed = cli('explore', ['--request', 'checks/first-hit.json'], { pass: false });
  assert.equal(failed.verdict, 'counterexample');
  const { regression, detail, why } = failed.counterexample;
  assert.equal(failed.reduction.first_failure_frames, 14);
  assert.equal(failed.reduction.reduced_frames, 6);
  const { scenario, watch } = readReplay(failed, {
    path: tape.path,
    revision: failed.source.document_revision,
  });
  const exact = cli('scenario', ['--request', '-'], { input: scenario });
  const proof = replayCase(WasmSimulation, source, scenario, exact, () => {});
  assert(proof.native_save_loaded_in_wasm && proof.wasm_save_continuation);
  const frame = await replayTo(WasmSimulation, JSON.parse(source), scenario, scenario.ticks);
  assert.deepEqual(frame.frame.snapshot, exact.snapshot);
  const checked = cli('scenario', ['--request', '-'], { input: regression, pass: false });
  assert.deepEqual(checked.invariants.first_failure, detail);
  assert.equal(why.writer.system, 'features.script_vm');
  assert.equal(why.changed_at_tick, 6);
  assert.equal(watch, detail.assertion.path);
  const first = cli('test', ['--changed', '--compact']);
  assert.equal(first.executed, 2);
  assert.equal(cli('test', ['--changed', '--compact']).skipped, 2);
  writeFileSync(join(project, 'tests/playthrough.scenario.json'), JSON.stringify(tape) + '\n');
  const changed = cli('test', ['--changed', '--compact']);
  assert.equal(changed.executed, 1);
  assert.equal(changed.cases[0].status, 'executed');
  assert.equal(changed.cases[1].status, 'unchanged');
  console.log(
    JSON.stringify({
      passed: true,
      typed_boundaries: typed,
      playthrough_boundaries: parity.invariant_boundaries,
      invariant_checks: result.invariants.checks,
      opening: safe.stats,
      reduction: failed.reduction,
      writer: why.writer.system,
      replay_hash: exact.state_hash,
      incremental_runs: [first.executed, 0, changed.executed],
      repair: verifyRepair(tape, result.state_hash),
      scripted_session_boundaries: verifyScriptedSession(),
    }),
  );
} finally {
  rmSync(privateDir, { recursive: true, force: true });
}
