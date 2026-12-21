import assert from 'node:assert/strict';
import { uiPolicy, checkLayout } from '../dev/ui-checks.mjs';
const entity = '84000000-0000-4000-8000-000000000001';
const policy = uiPolicy();
assert.equal(policy.viewports.length, 3);
const clipped = {
  diagnostics: [{ entity, code: 'ui_clipped', message: 'Offscreen' }],
  elements: { [entity]: { visible: false } },
};
assert.equal(checkLayout(clipped, policy).passed, false, 'Fully offscreen UI must fail');
const acknowledged = uiPolicy({
  allow: [{ entity, code: 'ui_clipped', reason: 'Intentional scroll child' }],
});
assert.equal(checkLayout(clipped, acknowledged).passed, true);
assert.equal(checkLayout(clipped, acknowledged).allowed[0].reason, 'Intentional scroll child');
assert.equal(
  checkLayout({ ...clipped, diagnostics: [{ entity, code: 'ui_overflow' }] }, acknowledged).passed,
  false,
  'One allowance must not suppress other diagnostics',
);
assert.equal(
  checkLayout(
    {
      diagnostics: [],
      elements: { [entity]: { visible: true, text: { truncated: true, missing_glyphs: 1 } } },
    },
    policy,
  ).failures.length,
  2,
);
assert.equal(checkLayout({ diagnostics: [], elements: {} }, policy).passed, true);
for (const invalid of [
  { viewports: [] },
  { viewports: [[0, 720]] },
  { viewports: [[390.1, 720]] },
  { typo: true },
  { allow: [{ entity, code: 'ui_clipped' }] },
  { allow: [{ entity, code: 'ui_diagnostics_truncated', reason: 'Hide warnings' }] },
])
  assert.throws(() => uiPolicy(invalid));
assert.throws(() => checkLayout({}, policy));
console.log('UI policy negative controls passed');

assert.throws(() => uiPolicy({ devices: [] }));
assert.throws(() =>
  uiPolicy({ viewports: [[100, 100]], devices: [{ surface: [100, 100], scale: 1 }] }),
);
assert.equal(
  uiPolicy({ viewports: [[100, 100]], devices: [{ surface: [200, 200], scale: 2, pixel_k: null }] })
    .devices[0].scale,
  2,
);
