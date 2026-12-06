// Promote intent explicitly; never turn the observed buggy state into an expectation.
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { withPlaytestBindings, recordedScenePath } from './playtest-bindings.mjs';
import assert from 'node:assert/strict';
import { playtestScenario, validateRecording } from '../web/playtest-recorder.js';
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
const raw = readFileSync(options.get('recording'));
assert(raw.length <= 8 * 1024 * 1024, 'Recording exceeds 8 MiB');
const bundle = JSON.parse(raw);
validateRecording(bundle);
const start = options.get('start') || 'checkpoint';
const path = options.get('path') ?? recordedScenePath(bundle.metadata);
const buildId = await withPlaytestBindings(
  { project: options.get('project'), pkg: options.get('pkg'), metadata: bundle.metadata },
  (module) => {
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
          JSON.parse(replay.state_json()).state_hash,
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
  },
);
const assertionBytes = readFileSync(options.get('assertions'));
assert(assertionBytes.length <= 64 * 1024, 'Assertions exceed 64 KiB');
const request = playtestScenario(bundle, {
  path,
  assertions: JSON.parse(assertionBytes),
  start,
});
writeFileSync(options.get('output'), JSON.stringify(request) + '\n', { flag: 'wx' });
console.log(
  JSON.stringify({
    passed: true,
    output: resolve(options.get('output')),
    start,
    input_frames: request.ticks,
    ...(buildId ? { recorded_build_id: buildId } : {}),
    note: 'Add this scenario to engine.toml to include it in engine verify. Run it before the fix to confirm the expected failure.',
  }),
);
