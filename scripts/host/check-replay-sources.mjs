// Exercise source isolation without a project build or native worker.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { sourceInventory } from '../dev/native-verification-evidence.mjs';
import { stageReplaySources } from '../dev/replay-sources.mjs';

const scratch = fs.realpathSync(fs.mkdtempSync(join(tmpdir(), 'check-replay-')));
const temporary = join(scratch, 'temporary');
const project = join(scratch, 'project');
const variable = process.platform === 'win32' ? 'TEMP' : 'TMPDIR';
const previous = process.env[variable];
const emptyTemporary = () => assert.deepEqual(fs.readdirSync(temporary), []);

try {
  fs.mkdirSync(temporary);
  process.env[variable] = temporary;
  const scenes = join(project, 'scenes');
  fs.mkdirSync(scenes, { recursive: true });
  const manifest = join(project, 'engine.toml');
  fs.writeFileSync(manifest, 'original');
  fs.writeFileSync(join(project, 'case.json'), '{}');
  const original = Buffer.from([0, 1, 2, 255]);
  const scene = join(scenes, 'scene.bin');
  fs.writeFileSync(scene, original);
  const ignored = [
    'target',
    'node_modules',
    'exports',
    'dist',
    'pkg',
    'test-results',
    '__pycache__',
  ];
  for (const name of [...ignored, '.git', '.engine']) {
    fs.mkdirSync(join(scenes, name));
    fs.writeFileSync(join(scenes, name, 'ignored'), 'generated');
  }
  fs.writeFileSync(join(project, '.hidden'), 'private');
  const expected = sourceInventory(project);
  delete expected['engine.toml'];
  const staged = stageReplaySources(project, { maxBytes: 6 });
  try {
    assert.equal(fs.realpathSync(staged.root), staged.root);
    assert.deepEqual(staged.stats, { files: 2, bytes: 6 });
    assert.deepEqual(sourceInventory(staged.root), expected);
    assert.deepEqual(fs.readdirSync(staged.root).sort(), ['case.json', 'scenes']);
    assert.deepEqual(fs.readdirSync(join(staged.root, 'scenes')), ['scene.bin']);
    const copy = join(staged.root, 'scenes', 'scene.bin');
    assert.deepEqual(fs.readFileSync(copy), original);
    fs.mkdirSync(join(staged.root, '.engine'));
    fs.writeFileSync(join(staged.root, '.engine', 'lock'), 'ignored');
    fs.writeFileSync(join(scenes, 'target', 'ignored'), 'updated');
    staged.verify();

    for (const root of [project, staged.root]) {
      const file = join(root, 'scenes', 'scene.bin');
      fs.writeFileSync(file, 'edit');
      assert.throws(staged.verify, /changed or removed: scenes[\\/]scene.bin/);
      assert.deepEqual(fs.readFileSync(root === project ? copy : scene), original);
      fs.unlinkSync(file);
      assert.throws(staged.verify, /changed or removed: scenes[\\/]scene.bin/);
      fs.writeFileSync(file, original);
      const added = join(root, 'added.txt');
      fs.writeFileSync(added, 'new');
      assert.throws(staged.verify, /added: added.txt/);
      fs.unlinkSync(added);
      staged.verify();
    }
    fs.writeFileSync(manifest, 'changed');
    assert.throws(staged.verify, /Project source changed or removed: engine.toml/);
    fs.writeFileSync(manifest, 'original');
    for (const folder of [staged.root, temporary]) {
      const introduced = join(folder, 'engine.toml');
      fs.writeFileSync(introduced, 'unexpected');
      assert.throws(staged.verify, /would discover .*engine.toml/);
      fs.unlinkSync(introduced);
    }
    staged.verify();
  } finally {
    staged.dispose();
    staged.dispose();
  }
  emptyTemporary();
  assert.throws(staged.verify, /already disposed/);

  // The second file would exceed the total, even though each fits separately.
  assert.throws(() => stageReplaySources(project, { maxBytes: 5 }), /byte limit exceeded/);
  assert.throws(() => stageReplaySources(project, { maxBytes: 512 * 1024 * 1024 + 1 }), /512 MiB/);
  assert.throws(() => stageReplaySources(temporary), /ordinary engine.toml/);
  emptyTemporary();
  process.env[variable] = scenes;
  const before = fs.readdirSync(scenes);
  assert.throws(() => stageReplaySources(project), /would discover .*engine.toml/);
  assert.deepEqual(fs.readdirSync(scenes), before);
  process.env[variable] = temporary;

  const external = join(scratch, 'external');
  fs.mkdirSync(external);
  fs.writeFileSync(join(external, 'scene.bin'), original);
  const link = join(project, 'link');
  fs.symlinkSync(external, link, 'junction');
  assert.throws(() => stageReplaySources(project), /Symlink/);
  fs.unlinkSync(link);
  const alias = join(scratch, 'alias');
  fs.symlinkSync(project, alias, 'junction');
  assert.throws(() => stageReplaySources(alias), /ordinary replay project/);
  fs.unlinkSync(alias);
  if (process.platform !== 'win32') {
    // This is a literal filename on POSIX but a traversal on Windows.
    const traversal = join(project, 'scene\\..\\outside.bin');
    fs.writeFileSync(traversal, original);
    assert.throws(() => stageReplaySources(project), /Unsafe replay path/);
    fs.unlinkSync(traversal);
  }
  emptyTemporary();

  // Exchange an ancestor immediately after the inventory read. Hashing the
  // second read alone would accept this link to identical, out-of-root bytes.
  const saved = join(scratch, 'saved');
  const read = fs.readFileSync;
  let exchanged = false;
  try {
    fs.readFileSync = (path, ...args) => {
      const bytes = read(path, ...args);
      if (!exchanged && path === scene) {
        fs.renameSync(scenes, saved);
        exchanged = true;
        fs.symlinkSync(external, scenes, 'junction');
      }
      return bytes;
    };
    syncBuiltinESMExports();
    assert.throws(() => stageReplaySources(project), /Unsafe replay source/);
    assert(exchanged);
  } finally {
    fs.readFileSync = read;
    syncBuiltinESMExports();
    if (exchanged) {
      fs.unlinkSync(scenes);
      fs.renameSync(saved, scenes);
    }
  }
  emptyTemporary();
  assert.deepEqual(fs.readFileSync(scene), original);
  assert.deepEqual(fs.readFileSync(join(external, 'scene.bin')), original);
  // Use a separate process so a broken default signal handler cannot kill the
  // test runner. The child must return through finally with no listeners left.
  if (process.platform !== 'win32') {
    const helper = new URL('../dev/replay-sources.mjs', import.meta.url).href;
    const child = `
      import { stageReplaySources, watchReplayInterrupts } from ${JSON.stringify(helper)};
      const [project, signal] = process.argv.slice(1);
      const count = process.listenerCount(signal);
      const interrupts = watchReplayInterrupts();
      const sources = stageReplaySources(project);
      try {
        process.kill(process.pid, signal);
        while (true) await interrupts.check();
      } catch (error) {
        if (interrupts.signal !== signal || !error.message.includes(signal)) throw error;
        process.exitCode = interrupts.exitCode;
      } finally {
        sources.dispose();
        interrupts.dispose();
        if (count !== process.listenerCount(signal)) throw new Error('Leaked signal handler');
        console.log('disposed');
      }
    `;
    for (const [signal, code] of [
      ['SIGINT', 130],
      ['SIGTERM', 143],
      ['SIGHUP', 129],
    ]) {
      const result = spawnSync(
        process.execPath,
        ['--input-type=module', '-e', child, project, signal],
        { timeout: 10000, encoding: 'utf8' },
      );
      assert.ifError(result.error);
      assert.equal(result.signal, null);
      assert.equal(result.status, code, result.stderr);
      assert.equal(result.stdout.trim(), 'disposed');
      emptyTemporary();
    }
  }
} finally {
  if (previous === undefined) delete process.env[variable];
  else process.env[variable] = previous;
  fs.rmSync(scratch, { recursive: true, force: true });
}
console.log('Replay source isolation, bounds, drift and cleanup passed.');
