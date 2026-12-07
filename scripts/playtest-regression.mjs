// Promote intent explicitly; never turn the observed buggy state into an expectation.
import { lstatSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import assert from 'node:assert/strict';
import {
  playtestScenario,
  playtestStateHash,
  validateRecording,
} from '../web/playtest-recorder.js';
const options = new Map();
for (let i = 2; i < process.argv.length; i += 2) {
  assert(process.argv[i]?.startsWith('--') && process.argv[i + 1], 'Expected --option value');
  options.set(process.argv[i].slice(2), process.argv[i + 1]);
}
for (const key of ['recording', 'path', 'assertions', 'output'])
  assert(options.has(key), `Missing --${key}`);
const output = options.get('output');
if (lstatSync(output, { throwIfNoEntry: false }))
  throw new Error(`EEXIST: Output already exists: ${output}`);
const assertionBytes = readFileSync(options.get('assertions'));
assert(assertionBytes.length <= 64 * 1024, 'Assertions exceed 64 KiB');
const assertions = JSON.parse(assertionBytes);
const raw = readFileSync(options.get('recording'));
assert(raw.length <= 8 * 1024 * 1024, 'Recording exceeds 8 MiB');
const bundle = JSON.parse(raw);
const start = options.get('start') || 'checkpoint';
// Validate the requested promotion before loading Wasm or replaying any inputs.
// This builds the candidate in memory; verification below still gates publication.
const request = playtestScenario(bundle, { path: options.get('path'), assertions, start });
const pkg = resolve(options.get('pkg') || 'web/pkg');
const module = await import(pathToFileURL(join(pkg, 'engine_web.js')));
module.initSync({ module: readFileSync(join(pkg, 'engine_web_bg.wasm')) });
// Establish provenance through the normal checkpoint/catalog/scene admission and
// every recorded hash. Caller must use the original compatible runtime here.
const source = JSON.stringify(bundle.scene);
const replay = module.WasmSimulation.from_checkpoint(source, JSON.stringify(bundle.checkpoint));
try {
  assert.deepEqual(
    JSON.parse(replay.state_json()),
    bundle.initial_snapshot,
    'Initial checkpoint mismatch',
  );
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
  assert.deepEqual(
    JSON.parse(replay.state_json()),
    bundle.final_snapshot,
    'Final snapshot mismatch',
  );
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
if (start === 'fresh') {
  const fresh = new module.WasmSimulation(source, bundle.checkpoint.seed);
  try {
    assert.deepEqual(
      JSON.parse(fresh.state_json()),
      bundle.initial_snapshot,
      'Fresh regression requires recording from unmodified startup. Record immediately after restart, before stepping.',
    );
  } finally {
    fresh.free();
  }
}
// Recheck at publication if another process created the path during replay.
writeFileSync(output, JSON.stringify(request) + '\n', { flag: 'wx' });
console.log(
  JSON.stringify({
    passed: true,
    output: resolve(options.get('output')),
    start,
    input_frames: request.ticks,
    note: 'Add this scenario to engine.toml to include it in engine verify. Run it before the fix to confirm the expected failure.',
  }),
);
