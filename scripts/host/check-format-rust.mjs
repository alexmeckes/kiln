import assert from 'node:assert/strict';
import { batchTargets } from '../format-rust.mjs';

const targets = Array.from({ length: 500 }, (_, index) => ({
  edition: index % 7 ? '2024' : '2021',
  path: `crates/example_${index}/src/lib.rs`,
}));
const batches = batchTargets(targets, 1_000);
assert.ok(batches.length > 2);
for (const { edition, files } of batches) {
  assert.ok(files.length > 0);
  assert.ok(files.map((file) => `"${file}"`).join(' ').length <= 1_000);
  for (const file of files) {
    assert.equal(targets.find(({ path }) => path === file).edition, edition);
  }
}
assert.deepEqual(
  batches.flatMap(({ files }) => files).sort(),
  targets.map(({ path }) => path).sort(),
);
assert.deepEqual(batchTargets([]), []);
console.log('Rust formatter batching: every target once, by edition, within the limit');
