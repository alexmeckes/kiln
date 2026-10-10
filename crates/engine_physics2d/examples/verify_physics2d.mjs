// Dedicated Rapier2D native/Wasm proof. Complete parsed outputs, no tolerances.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const output = resolve(root, 'target/physics2d-conformance');
mkdirSync(output, { recursive: true });
function run(program, args, capture = false) {
  return execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 32 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}
const common = ['--locked', '-p', 'engine_physics2d', '--example', 'physics2d_demo', '--release'];
const nativeText = run('cargo', ['run', '--quiet', ...common], true);
writeFileSync(resolve(output, 'native.json'), nativeText);
const native = JSON.parse(nativeText);
assert.equal(native.ok, true, JSON.stringify(native));
run('cargo', ['build', ...common, '--target', 'wasm32-unknown-unknown']);
run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
  'target/wasm32-unknown-unknown/release/examples/physics2d_demo.wasm',
  '--target',
  'nodejs',
  '--out-dir',
  resolve(output, 'pkg'),
]);
const require = createRequire(import.meta.url);
const wasmText = require(resolve(output, 'pkg/physics2d_demo.js')).run_physics2d_demo();
writeFileSync(resolve(output, 'wasm.json'), wasmText);
const wasm = JSON.parse(wasmText);
assert.deepEqual(wasm, native, 'Complete native/Wasm2D state and backend bytes must agree');
const report = {
  passed: true,
  scope:
    'Complete catalog, snapshots, opaque solver checkpoints, events and restored continuation; release native vs actual Wasm',
  ticks: native.result.samples.map((sample) => sample.snapshot.tick),
  continuation_tick: native.result.continuation.tick,
  state_hash: native.result.continuation.state_hash,
  checkpoint_roundtrip: native.result.checkpoint_roundtrip,
  platforms: {
    assertions: native.result.platforms.assertions,
    drop_ticks: native.result.platforms.drop.samples.map((sample) => sample.snapshot.tick),
    drop_continuation_tick: native.result.platforms.drop.continuation.tick,
    drop_restored_ticks: native.result.platforms.drop.restored_ticks,
    carry_ticks: native.result.platforms.carry.samples.map((sample) => sample.snapshot.tick),
    carry_continuation_tick: native.result.platforms.carry.continuation.tick,
    carry_restored_ticks: native.result.platforms.carry.restored_ticks,
    blocked_carriers: native.result.platforms.blocked_carry.map((trial) => ({
      one_way: trial.one_way,
      speed: trial.speed,
      blocked_tick: trial.blocked_tick,
      continuation_tick: trial.continuation.tick,
      restored_ticks: trial.restored_ticks,
      checkpoint_roundtrip: trial.checkpoint_roundtrip,
    })),
    exact_complete_state: true,
  },
  mechanisms: {
    workloads: native.result.mechanisms.workloads.map((workload) => ({
      kind: workload.kind,
      ticks: workload.samples.map((sample) => sample.snapshot.tick),
      continuation_tick: workload.continuation.tick,
    })),
    checkpoint_roundtrip: native.result.mechanisms.checkpoint_roundtrip,
    exact_complete_state: true,
  },
  tile_surfaces: {
    assertions: native.result.tile_surfaces.assertions,
    ticks: native.result.tile_surfaces.samples.map((sample) => sample.snapshot.tick),
    restored_ticks: native.result.tile_surfaces.restored_ticks,
    checkpoint_roundtrip: native.result.tile_surfaces.checkpoint_roundtrip,
    exact_public_queries: true,
    exact_complete_state: true,
  },
  top_down: {
    assertions: native.result.top_down.assertions,
    one_shot_restored_ticks: native.result.top_down.one_shot.restored_ticks,
    trials: native.result.top_down.trials.map((trial) => ({
      kind: trial.kind,
      checkpoint_tick: trial.checkpoint.tick,
      continuation_tick: trial.final_checkpoint.tick,
      restored_ticks: trial.restored_ticks,
    })),
    exact_complete_state: true,
  },
  navigation2d: {
    assertions: native.result.navigation2d.assertions,
    trials: native.result.navigation2d.trials.map(({ kind, trial }) => ({
      kind,
      checkpoint_tick: trial.checkpoint.tick,
      restored_ticks: trial.restored_ticks,
      continuation_tick: trial.final_checkpoint.tick,
    })),
    exact_complete_state: true,
  },
  geometry_queries: {
    shape_casts: native.result.geometry_queries.casts.length,
    initial_overlap: native.result.geometry_queries.initial_overlap.started_overlapping,
    compound_gap_empty: native.result.geometry_queries.gap.total_matches === 0,
    midpoint_tick: native.result.geometry_queries.midpoint_checkpoint.tick,
    continuation_tick: native.result.geometry_queries.final_snapshot.tick,
    exact_query_witnesses: true,
    exact_complete_state: true,
  },
};
writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify(report, null, 2));
