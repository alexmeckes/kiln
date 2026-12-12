// Retaining smaller observations must preserve the exact JSON, including Unicode.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, statSync, truncateSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';
import { verifyContinuation } from './game-conformance.mjs';
import { componentReader, readSnapshot, snapshotWriter } from './verification-snapshots.mjs';

const state = { scene: { entities: { actor: { components: { motion: { x: 7 } } } } } };
const legacy = componentReader({ state_json: () => JSON.stringify(state) }, 'actor', 'motion');
assert.deepEqual(legacy.read(), { x: 7 });
assert.deepEqual(legacy.check(state), { x: 7 });
assert.equal(legacy.stats.fallback_snapshots, 1);
assert.equal(legacy.stats.comparisons, 0);

let encoded = '{"x":7}';
const reader = componentReader(
  {
    component_json(id, name) {
      assert.equal(id, 'actor');
      assert.equal(name, 'motion');
      return encoded;
    },
    state_json: () => assert.fail('A failed component read must never trigger a full snapshot'),
  },
  'actor',
  'motion',
);
assert.deepEqual(reader.check(state), { x: 7 });
assert.equal(reader.stats.component_reads, 1);
assert.equal(reader.stats.comparisons, 1);
encoded = 'null';
assert.equal(reader.read(), null);
assert.throws(() => reader.check(state), /differs from full snapshot/);
encoded = undefined;
assert.throws(() => reader.read(), /Missing component actor\/motion/);
encoded = 'invalid';
assert.throws(() => reader.read(), SyntaxError);

// A correct final hash alone must not conceal a bad intermediate state or
// changed checkpoint bytes. Check disposal on the failed paths as well.
function continuationFixture(failure) {
  let released = 0;
  let reads = 0;
  function create(restored = false) {
    let tick = 4;
    return {
      save_game: () => tick,
      saved_candidate: () => create(true),
      action_step(count, input) {
        assert.equal(count, 1);
        assert.deepEqual(JSON.parse(input), { actions: { move: tick - 4 } });
        tick++;
      },
      state_json() {
        if (!restored) reads++;
        const changed = restored && tick === 6 && failure === 'snapshot';
        return JSON.stringify({ tick, state_hash: String(tick), changed });
      },
      checkpoint_json() {
        return restored && tick === 6 && failure === 'checkpoint' ? 'wrong' : String(tick);
      },
      load_game(saved) {
        tick = failure === 'reload' ? 0 : saved;
      },
      free() {
        released++;
      },
    };
  }
  const simulate = () => verifyContinuation(create(), 'probe', 3, (move) => ({ move }));
  if (failure) {
    assert.throws(simulate, failure === 'reload' ? assert.AssertionError : /probe: .* at 1/);
  } else {
    const result = simulate();
    assert.equal(result.saved_state.tick, 4);
    assert.equal(result.continued_state.tick, 7);
    assert.deepEqual(
      result.trace.map((step) => step.tick),
      [5, 6, 7],
    );
    assert.equal(reads, 5, 'One full original read per tick plus save and reload');
  }
  assert.equal(released, 1);
}
for (const failure of [null, 'snapshot', 'checkpoint', 'reload']) continuationFixture(failure);

const dir = mkdtempSync(join(tmpdir(), 'engine-snapshot-check-'));
try {
  const path = join(dir, 'evidence.json');
  const value = { label: 'Clock ⏱', state: Array(128).fill({ tick: 42, phase: 'running' }) };
  const plain = snapshotWriter(new Map());
  const packed = snapshotWriter(new Map([['gzip-snapshots', true]]));
  assert.equal(plain.write(path, value), path);
  const gz = packed.write(path, value);
  assert.equal(gz, path + '.gz');
  const original = readFileSync(path);
  assert.equal(original.toString(), JSON.stringify(value, null, 2) + '\n');
  assert.deepEqual(gunzipSync(readFileSync(gz)), original);
  assert.deepEqual(readSnapshot(path), value);
  assert.deepEqual(readSnapshot(gz), value);
  assert.ok(packed.stats.stored_bytes < original.length);
  assert.equal(plain.stats.stored_bytes, original.length);
  assert.throws(() => packed.write(path, {}), { code: 'EEXIST' });
  assert.deepEqual(packed.stats, {
    encoding: 'gzip',
    files: 1,
    json_bytes: original.length,
    stored_bytes: statSync(gz).size,
  });
  assert.throws(() => snapshotWriter(new Map([['gzip-snapshots', 'false']])), /takes no value/);
  truncateSync(gz, 12);
  assert.throws(() => readSnapshot(gz));
} finally {
  rmSync(dir, { recursive: true, force: true });
}
console.log('Component, continuation and snapshot storage checks passed.');
