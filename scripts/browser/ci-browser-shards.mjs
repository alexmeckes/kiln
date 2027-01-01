import assert from 'node:assert/strict';
import { parseArgs } from 'node:util';

// One shard owns a complete fresh-context case on every requested backend.
// Validate the inventory before converting to a Map (which would hide duplicates).
export function browserSelection(inventory, options = {}, argv = process.argv.slice(2)) {
  assert.ok(inventory.length > 0, 'Empty browser inventory');
  for (const name of inventory) {
    assert.match(name, /^[a-z][a-z-]*$/, 'Invalid browser case');
  }
  assert.equal(new Set(inventory).size, inventory.length, 'Duplicate browser case');
  const { values: args } = parseArgs({
    args: argv,
    options: {
      project: { type: 'string' },
      output: { type: 'string' },
      backend: { type: 'string', default: 'all' },
      headed: { type: 'boolean', default: false },
      software: { type: 'boolean', default: false },
      ...options,
      shard: { type: 'string', multiple: true },
      'list-shards': { type: 'boolean', multiple: true },
    },
  });
  if (args['list-shards']) {
    assert.ok(!args.shard, 'Use --list-shards without --shard');
    assert.equal(args['list-shards'].length, 1, 'Specify --list-shards only once');
    console.log(JSON.stringify(inventory));
    process.exit(0);
  }
  assert.ok(!args.shard || args.shard.length === 1, 'Specify --shard only once');
  const shard = args.shard?.[0];
  assert.ok(shard === undefined || inventory.includes(shard), `Unknown --shard "${shard}"`);
  assert.ok(['all', 'webgpu', 'webgl'].includes(args.backend), 'Invalid --backend');
  const backends = args.backend === 'all' ? ['webgpu', 'webgl'] : [args.backend];
  const names = shard === undefined ? inventory : [shard];
  return { args, shard, names, backends, expectedRuns: names.length * backends.length };
}

export function assertBrowserRuns(runs, names, backends) {
  assert.deepEqual(
    runs.map((run) => [run.scene ?? run.surface, run.backend]),
    names.flatMap((name) => backends.map((backend) => [name, backend])),
    'Missing, duplicate or unexpected browser case',
  );
}
