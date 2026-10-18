// Prepare a device-only fixture from a completed check-audio-reverb native.json.
// No builds, server process or disposable project cache.
import { mkdirSync, copyFileSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
if (process.argv.length !== 4) throw new Error('Use NEW_OUTPUT native.json');
const output = resolve(process.argv[2]);
const fixture = resolve(process.argv[3]);
const value = JSON.parse(readFileSync(fixture, 'utf8'));
if (!value.frames?.wet?.voices?.[0]?.dsp?.reverb) throw new Error('Missing reverb intent fixture');
mkdirSync(output, { recursive: false });
for (const [source, target] of [
  ['scripts/fixtures/reverb.html', 'reverb.html'],
  ['scripts/fixtures/reverb-fixture.mjs', 'reverb-fixture.mjs'],
  ['web/game-host-audio.js', 'game-host-audio.js'],
  ['web/audio-reverb.js', 'audio-reverb.js'],
  ['web/audio-stretch.js', 'audio-stretch.js'],
  [fixture, 'native.json'],
])
  copyFileSync(source, resolve(output, target));
writeFileSync(
  resolve(output, 'build.json'),
  JSON.stringify(
    Object.fromEntries(
      [
        'game-host-audio.js',
        'audio-reverb.js',
        'audio-stretch.js',
        'native.json',
        'reverb-fixture.mjs',
      ].map((name) => [
        name,
        createHash('sha256')
          .update(readFileSync(resolve(output, name)))
          .digest('hex'),
      ]),
    ),
    null,
    2,
  ),
);
console.log(
  `Serve ${output} on loopback, open /reverb.html and press Run. Preparation is not browser acceptance; stop the task-owned server after verification.`,
);
