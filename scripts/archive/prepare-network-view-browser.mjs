// Public SDK-only browser, private fixture only in the native executable.
// Shared SDK caches, no game project or copied Cargo target.
import { execFileSync } from 'node:child_process';
import { mkdirSync, copyFileSync, writeFileSync, readFileSync, cpSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
const output = resolve(process.argv[2]);
const world = process.argv[3] === '--world';
const fixture = world ? 'network-world' : 'network-view';
mkdirSync(output, { recursive: false });
const run = (cmd, args) => execFileSync(cmd, args, { stdio: 'inherit', timeout: 600000 });
run('python3', ['-c', 'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3']);
run('cargo', ['build', '-p', 'engine_cli', '--example', 'multiplayer_server', '--locked']);
run('./scripts/build-web.sh', []);
cpSync('web/pkg', resolve(output, 'pkg'), { recursive: true });
for (const name of [`${fixture}.html`, `${fixture}.mjs`])
  copyFileSync(`scripts/fixtures/${name}`, resolve(output, name));
copyFileSync('web/network-host.js', resolve(output, 'network-host.js'));
const digest = (path) => createHash('sha256').update(readFileSync(path)).digest('hex');
writeFileSync(
  resolve(output, 'build.json'),
  JSON.stringify(
    {
      wasm_sha256: digest('web/pkg/engine_web_bg.wasm'),
      server_sha256: digest('target/debug/examples/multiplayer_server'),
      host_sha256: digest('web/network-host.js'),
      fixture_sha256: digest(`scripts/fixtures/${fixture}.mjs`),
      scope: 'Prepared fixture only. Real browser execution and backend receipts are separate.',
    },
    null,
    2,
  ),
);
console.log(
  `Run target/debug/examples/multiplayer_server 4198 ${output} ${world ? 'world' : 'view'}, then /${fixture}.html?backend=webgpu and ?backend=webgl. Stop the owned server afterward.`,
);
