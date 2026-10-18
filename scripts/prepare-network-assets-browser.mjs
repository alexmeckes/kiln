// SDK-only integration fixture; never copy Cargo caches into evidence.
import { execFileSync } from 'node:child_process';
import { mkdirSync, copyFileSync, cpSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
if (!process.argv[2])
  throw new Error('Usage: node scripts/prepare-network-assets-browser.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const web = resolve(output, 'web');
mkdirSync(web);
const run = (command, args) => execFileSync(command, args, { stdio: 'inherit', timeout: 600000 });
run('python3', ['-c', 'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3']);
run('cargo', ['build', '-p', 'engine_cli', '--example', 'network_assets_server', '--locked']);
run('./scripts/build-web.sh', []);
cpSync('web/pkg', resolve(web, 'pkg'), { recursive: true });
for (const name of readdirSync('web').filter((name) => name.endsWith('.js')))
  copyFileSync(resolve('web', name), resolve(web, name));
for (const name of ['network-assets.html', 'network-assets.mjs'])
  copyFileSync(resolve('scripts/fixtures', name), resolve(web, name));
const digest = (path) => createHash('sha256').update(readFileSync(path)).digest('hex');
writeFileSync(
  resolve(output, 'build.json'),
  JSON.stringify(
    {
      wasm_sha256: digest('web/pkg/engine_web_bg.wasm'),
      server_sha256: digest('target/debug/examples/network_assets_server'),
      host_sha256: digest('web/network-host.js'),
      adapter_sha256: digest('web/network-view-runtime.js'),
      fixture_sha256: digest('scripts/fixtures/network-assets.mjs'),
      scope:
        'Preparation only; run both actual GPU backends and preserve their reports separately.',
    },
    null,
    2,
  ),
);
console.log(
  `Run target/debug/examples/network_assets_server 4198 "${web}" "${resolve(output, 'project')}". Open /network-assets.html?backend=webgpu and ?backend=webgl and press Run. Stop the owned server afterward; only diagnostic source assets, no game or project build cache, are created.`,
);
