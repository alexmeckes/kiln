import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, readdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { firstDifference, requireExactCaptureState } from '../dev/compare-capture-state.mjs';

const output = await mkdtemp(join(tmpdir(), 'engine-capture-equality-'));
const checks = [];
try {
  await requireExactCaptureState(
    '{"a":[1,2,3],"b":null}',
    { b: null, a: [1, 2, 3] },
    { output, name: 'equal' },
  );
  assert.equal((await readdir(output)).length, 0);
  checks.push('Complete equality passes independent of object key order');

  const located = firstDifference({ 'a/b~c': [1, 2] }, { 'a/b~c': [1, 3] });
  assert.equal(located.path, '/a~1b~0c/1');
  assert.equal(located.actual.value, 2);
  assert.equal(located.expected.value, 3);
  checks.push('Bounded diagnostic identifies escaped JSON pointer and exact scalar values');

  await assert.rejects(
    requireExactCaptureState('{"zero":-0}', { zero: 0 }, { output, name: 'signed-zero' }),
    /complete native\/Wasm values differ/,
  );
  const zero = JSON.parse(await readFile(join(output, 'signed-zero.difference.json')));
  assert.equal(zero.first_difference.actual.binary64, '8000000000000000');
  assert.equal(zero.first_difference.expected.binary64, '0000000000000000');
  assert.equal(await readFile(join(output, 'signed-zero.actual.json'), 'utf8'), '{"zero":-0}');
  checks.push('Signed-zero mismatch remains strict and raw JSON/binary64 evidence is retained');

  const expected = Array.from({ length: 250_000 }, (_, index) => index);
  const actual = [...expected];
  actual[actual.length - 1] += 0.125;
  await assert.rejects(
    requireExactCaptureState(JSON.stringify(actual), expected, { output, name: 'large-array' }),
    (error) => {
      assert.ok(error.message.length < 4096);
      assert.match(error.message, /complete native\/Wasm values differ/);
      return true;
    },
  );
  const bytes = await readFile(join(output, 'large-array.difference.json'));
  const report = JSON.parse(bytes);
  assert.ok(bytes.length < 4096);
  assert.equal(report.passed, false);
  assert.equal(report.first_difference.complete, false);
  assert.equal(report.first_difference.reason, 'locator_node_limit');
  const retainedActual = JSON.parse(await readFile(join(output, 'large-array.actual.json')));
  const retainedExpected = JSON.parse(await readFile(join(output, 'large-array.expected.json')));
  assert.equal(retainedActual.at(-1), actual.at(-1));
  assert.equal(retainedExpected.at(-1), expected.at(-1));
  checks.push(
    'Large mismatch fails exact comparison without an assertion diff; complete states retained despite bounded locator',
  );
  console.log(JSON.stringify({ passed: true, checks }, null, 2));
} finally {
  await rm(output, { recursive: true, force: true });
}
