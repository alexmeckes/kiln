// Verify the original browser capture before writing the supplied expectations.
import { closeSync, fstatSync, lstatSync, openSync, readSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { withPlaytestBindings, recordedScenePath } from './dev/playtest-bindings.mjs';
import assert from 'node:assert/strict';
import { same } from './dev/replay-diagnostics.mjs';
import { PLAYTEST_LIMITS, playtestScenario, playtestStateHash } from '../web/playtest-recorder.js';

function readJson(path, limit, { exactIntegers = false } = {}) {
  const file = openSync(path, 'r');
  try {
    const info = fstatSync(file);
    assert(
      info.isFile() && info.size <= limit,
      'Expected a regular file no larger than ' + limit + ' bytes.',
    );
    const buffer = Buffer.alloc(info.size + 1);
    let used = 0;
    while (used < buffer.length) {
      const count = readSync(file, buffer, used, buffer.length - used, null);
      if (!count) break;
      used += count;
    }
    assert.equal(used, info.size, 'Input changed while reading.');
    const text = new TextDecoder('utf-8', { fatal: true }).decode(buffer.subarray(0, used));
    return JSON.parse(text, (_, value) => {
      if (typeof value === 'number') {
        assert(Number.isFinite(value), 'Use finite numbers in JSON inputs.');
        if (exactIntegers && Number.isInteger(value))
          assert(Number.isSafeInteger(value), 'Use exact integers in assertions.');
      }
      return value;
    });
  } finally {
    closeSync(file);
  }
}

const options = new Map();
const allowed = new Set(['recording', 'path', 'assertions', 'output', 'project', 'pkg', 'start']);
for (let i = 2; i < process.argv.length; i += 2) {
  assert(process.argv[i]?.startsWith('--') && process.argv[i + 1], 'Expected --option value');
  const name = process.argv[i].slice(2);
  assert(allowed.has(name), `Unknown option --${name}`);
  assert(!options.has(name), `Duplicate option --${name}`);
  options.set(name, process.argv[i + 1]);
}
for (const key of ['recording', 'assertions', 'output'])
  assert(options.has(key), `Missing --${key}`);
assert(!(options.has('project') && options.has('pkg')), 'Choose --project or --pkg');
const output = options.get('output');
if (lstatSync(output, { throwIfNoEntry: false }))
  throw new Error(`EEXIST: Output already exists: ${output}`);
const assertions = readJson(options.get('assertions'), 64 * 1024, { exactIntegers: true });
const bundle = readJson(options.get('recording'), PLAYTEST_LIMITS.bytes);
const start = options.get('start') || 'checkpoint';
// Validate the requested promotion before loading Wasm or replaying any inputs.
// Keep the candidate in memory until the original has passed verification.
const path = recordedScenePath({ path: options.get('path') ?? bundle.metadata?.path });
const request = playtestScenario(bundle, { path, assertions, start });
assert(
  Number.isSafeInteger(request.seed) && request.seed >= 0,
  'The checkpoint seed must be an exact integer.',
);
if (start === 'fresh') assert(request.seed <= 0xffffffff, 'Wasm startup requires a 32-bit seed.');
const buildId = await withPlaytestBindings(
  { project: options.get('project'), pkg: options.get('pkg'), metadata: bundle.metadata },
  (module) => {
    // Establish provenance through the normal checkpoint/catalog/scene admission and
    // every recorded hash. Caller must use the original compatible runtime here.
    const source = JSON.stringify(bundle.scene);
    if (start === 'fresh') {
      const fresh = new module.WasmSimulation(source, bundle.checkpoint.seed);
      try {
        same(
          bundle.initial_snapshot,
          JSON.parse(fresh.state_json()),
          'Fresh regression requires recording from unmodified startup. Record immediately after restart, before stepping.',
        );
      } finally {
        fresh.free();
      }
    }
    const replay = module.WasmSimulation.from_checkpoint(source, JSON.stringify(bundle.checkpoint));
    try {
      same(bundle.initial_snapshot, JSON.parse(replay.state_json()), 'Initial checkpoint mismatch');
      for (let boundary = 0; boundary <= bundle.actions.length; boundary++) {
        for (const pause of bundle.pauses)
          if (pause.at === boundary) replay.set_player_paused(pause.paused);
        assert.equal(
          playtestStateHash(replay),
          bundle.hashes[boundary],
          `Replay divergence at boundary ${boundary}`,
        );
        if (boundary < bundle.actions.length)
          replay.action_step(1, JSON.stringify(bundle.actions[boundary]));
      }
      same(bundle.final_snapshot, JSON.parse(replay.state_json()), 'Final snapshot mismatch');
      // A failed step may partially mutate or quarantine the runtime. Confirm
      // the valid prefix first, then attempt the recorded input on this disposable replay.
      if (bundle.failure) {
        const { boundary, input, error: recordedError } = bundle.failure;
        assert.throws(
          () => replay.action_step(1, JSON.stringify(input)),
          (error) => {
            if (recordedError)
              assert.equal(
                String(error).slice(0, 300),
                recordedError,
                `Recorded failure differed at input boundary ${boundary}`,
              );
            return true;
          },
          `Recorded failed input succeeded at boundary ${boundary}`,
        );
      }
    } finally {
      replay.free();
    }
  },
);
// Recheck at publication if another process created the path during replay.
writeFileSync(output, JSON.stringify(request) + '\n', { flag: 'wx' });
console.log(
  JSON.stringify({
    passed: true,
    output: resolve(output),
    start,
    input_frames: request.ticks,
    ...(buildId ? { recorded_build_id: buildId } : {}),
    note: 'Add this scenario to engine.toml to include it in kiln verify. Run it before the fix to confirm the expected failure.',
  }),
);
