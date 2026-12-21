// Minimal service fixture for real-browser boot checks. Uses the current bundled
// catalog and Wasm; it never edits a project or compiles a separate game.
import { execFileSync } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { staticServer } from '../browser/performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const scene = JSON.parse(await readFile(new URL('./repair-ui.scene.json', import.meta.url)));
const schema = JSON.parse(
  execFileSync(root + 'target/debug/engine', ['schema'], {
    encoding: 'utf8',
    maxBuffer: 8 * 1024 * 1024,
  }),
);
if (!schema.ok) throw new Error(JSON.stringify(schema));
const response = (result) => ({
  type: 'application/json',
  body: JSON.stringify({ ok: true, result }),
});
const server = await staticServer(root + 'web', {
  routes: new Map([
    [
      '/api/project',
      response({
        name: 'Repair boot fixture',
        project_id: 'repair-boot-fixture',
        entry_scene: 'scenes/entry.scene.json',
        scenes: [
          { path: 'scenes/first.scene.json', label: 'Not the entry' },
          { path: 'scenes/entry.scene.json', label: scene.label },
        ],
      }),
    ],
    ['/api/schema', response(schema.result)],
    ['/api/assets', response([])],
    ['/api/prefabs', response([])],
    [
      '/api/scene',
      response({ scene, document_revision: 'a'.repeat(64), validation_catalog: 'b'.repeat(64) }),
    ],
  ]),
});
console.log(JSON.stringify({ url: server.url + '/?play=1&backend=webgl' }));
for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, async () => {
    await server.close();
    process.exit(0);
  });
}
