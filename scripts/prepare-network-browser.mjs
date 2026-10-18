// SDK-only fixture preparation. No child server, game project or copied target.
import { execFileSync } from 'node:child_process';
import { mkdirSync, copyFileSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const run = (cmd, args) => execFileSync(cmd, args, { stdio: 'inherit', timeout: 600000 });
run('python3', ['-c', 'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3']);
run('cargo', ['build', '-p', 'engine_cli', '--example', 'multiplayer_server', '--locked']);
run('cargo', [
  'build',
  '-p',
  'engine_web',
  '--example',
  'multiplayer_browser',
  '--release',
  '--target',
  'wasm32-unknown-unknown',
  '--locked',
]);
run(process.env.WASM_BINDGEN || '.tools/bin/wasm-bindgen', [
  'target/wasm32-unknown-unknown/release/examples/multiplayer_browser.wasm',
  '--target',
  'web',
  '--out-dir',
  resolve(output, 'pkg'),
]);
for (const [source, dest] of [
  ['scripts/fixtures/network.html', 'network.html'],
  ['scripts/fixtures/network-fixture.mjs', 'network-fixture.mjs'],
  ['web/network-host.js', 'network-host.js'],
])
  copyFileSync(source, resolve(output, dest));
const digest = (path) => createHash('sha256').update(readFileSync(path)).digest('hex');
writeFileSync(
  resolve(output, 'build.json'),
  JSON.stringify(
    {
      wasm_sha256: digest(resolve(output, 'pkg/multiplayer_browser_bg.wasm')),
      server_sha256: digest('target/debug/examples/multiplayer_server'),
      host_sha256: digest('web/network-host.js'),
      scope: 'Prepared fixture only; real browser run is separate.',
    },
    null,
    2,
  ),
);
console.log(
  `Run target/debug/examples/multiplayer_server 4198 ${output}, then /network.html. Stop the task-owned server after verification.`,
);
