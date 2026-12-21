// Exercise scratch ownership with a stand-in generator. No compiler or game.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { loadNodeBindings, withNodeBindingsSync } from '../node-fixture-bindings.mjs';

const directories = new Set();
const binary = 'release/examples/fixture.wasm';
const tool = 'fixture-bindgen';
function generate(program, args) {
  assert.equal(program, tool);
  const directory = args.at(-1);
  assert.deepEqual(args, [binary, '--target', 'nodejs', '--out-dir', directory]);
  assert.ok(existsSync(directory));
  assert.ok(!directories.has(directory));
  directories.add(directory);
  writeFileSync(join(directory, 'fixture_bg.wasm'), 'loaded');
  writeFileSync(
    join(directory, 'fixture.js'),
    `const value = require('node:fs').readFileSync(__dirname + '/fixture_bg.wasm', 'utf8');
     module.exports = { read: () => value };`,
  );
}

function checkCleanup(runs) {
  assert.equal(directories.size, runs);
  for (const directory of directories) assert.ok(!existsSync(directory), directory);
}

const bindings = loadNodeBindings(generate, binary, tool);
checkCleanup(1);
assert.equal(bindings.read(), 'loaded');

function readInChild(entry) {
  const pkg = join(dirname(entry), 'package.json');
  assert.equal(JSON.parse(readFileSync(pkg, 'utf8')).type, 'commonjs');
  return execFileSync(
    process.execPath,
    ['--input-type=commonjs', '-e', 'process.stdout.write(require(process.argv[1]).read())', entry],
    { timeout: 10000, encoding: 'utf8' },
  );
}
assert.equal(withNodeBindingsSync(generate, binary, readInChild, tool), 'loaded');
checkCleanup(2);

function brokenGenerator(...args) {
  generate(...args);
  throw new Error('partial output');
}
assert.throws(() => loadNodeBindings(brokenGenerator, binary, tool), /partial output/);
checkCleanup(3);

const timeout = Object.assign(new Error('worker deadline'), { code: 'ETIMEDOUT' });
function timedOut() {
  throw timeout;
}
assert.throws(
  () => withNodeBindingsSync(generate, binary, timedOut, tool),
  (e) => e === timeout,
);
checkCleanup(4);
console.log('Temporary Wasm bindings cleaned after direct, child, generation and timeout paths.');
