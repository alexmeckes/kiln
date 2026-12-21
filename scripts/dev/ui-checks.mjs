// Acceptance policy over Rust's layout observations; never a second layout solver.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

export function uiPolicy(value = {}) {
  assert(value && typeof value === 'object' && !Array.isArray(value), 'ui must be an object');
  assert(
    Object.keys(value).every((key) => ['viewports', 'devices', 'allow'].includes(key)),
    'Unknown UI policy field',
  );
  const viewports = value.viewports ?? [
    [1280, 720],
    [390, 844],
    [844, 390],
  ];
  assert(
    Array.isArray(viewports) && viewports.length >= 1 && viewports.length <= 16,
    'Use 1..16 UI viewports',
  );
  for (const viewport of viewports)
    assert(
      Array.isArray(viewport) &&
        viewport.length === 2 &&
        viewport.every((n) => Number.isInteger(n) && n >= 1 && n <= 32768),
      'Viewport dimensions must be integers in 1..32768',
    );
  const devices = value.devices;
  if (devices !== undefined) {
    assert(
      Array.isArray(devices) && devices.length === viewports.length,
      'devices must match viewports in order',
    );
    for (const device of devices) {
      assert(
        device &&
          Object.keys(device).every((key) =>
            ['surface', 'scale', 'pixel_k', 'align'].includes(key),
          ),
        'Unknown UI device fact',
      );
      assert(
        Array.isArray(device.surface) &&
          device.surface.length === 2 &&
          device.surface.every((n) => Number.isInteger(n) && n >= 1 && n <= 262144),
        'Invalid physical surface',
      );
      assert(
        Number.isFinite(device.scale) && device.scale >= 0.5 && device.scale <= 8,
        'Invalid device scale',
      );
      assert(
        Object.hasOwn(device, 'pixel_k') &&
          (device.pixel_k === null ||
            (Number.isInteger(device.pixel_k) && device.pixel_k >= 1 && device.pixel_k <= 262144)),
        'Declare pixel_k or null for a non-pixel renderer',
      );
      if (device.align !== undefined)
        assert(
          Array.isArray(device.align) &&
            device.align.length === 2 &&
            device.align.every((n) => Number.isInteger(n) && Math.abs(n) <= 262144),
          'Invalid UI alignment',
        );
    }
  }
  const allow = value.allow ?? [];
  assert(Array.isArray(allow) && allow.length <= 256, 'Use at most 256 explicit UI allowances');
  const codes = [
    'ui_overflow',
    'ui_clipped',
    'ui_small_hit_target',
    'ui_interactive_overlap',
    'ui_text_truncated',
    'ui_missing_glyphs',
  ];
  for (const item of allow) {
    assert(
      item && Object.keys(item).every((key) => ['entity', 'code', 'reason'].includes(key)),
      'Unknown UI allowance field',
    );
    assert(
      typeof item.entity === 'string' && /^[0-9a-f]{8}-[0-9a-f-]{27}$/i.test(item.entity),
      'UI allowance requires one entity UUID',
    );
    assert(codes.includes(item.code), 'Unknown or non-waivable UI diagnostic code');
    assert(
      typeof item.reason === 'string' && item.reason.trim().length > 0 && item.reason.length <= 512,
      'UI allowance requires a bounded explanation',
    );
  }
  return { viewports, ...(devices ? { devices } : {}), allow };
}

export function checkLayout(layout, policy) {
  assert(
    layout &&
      Array.isArray(layout.diagnostics) &&
      layout.elements &&
      typeof layout.elements === 'object',
    'Missing Rust UI layout report',
  );
  const diagnostics = [...layout.diagnostics];
  for (const [entity, element] of Object.entries(layout.elements)) {
    if (!element.visible || !element.text) continue;
    if (element.text.truncated)
      diagnostics.push({
        code: 'ui_text_truncated',
        entity,
        message: 'Measured text exceeds its configured line limit',
      });
    if (element.text.missing_glyphs > 0)
      diagnostics.push({
        code: 'ui_missing_glyphs',
        entity,
        message: `Measured text has ${element.text.missing_glyphs} unsupported glyphs`,
      });
  }
  const failures = [],
    allowed = [];
  for (const diagnostic of diagnostics) {
    const exemption = policy.allow.find(
      (item) => item.entity === diagnostic.entity && item.code === diagnostic.code,
    );
    if (exemption) allowed.push({ ...diagnostic, reason: exemption.reason });
    else failures.push(diagnostic);
  }
  return {
    passed: failures.length === 0,
    failures,
    allowed,
    element_count: Object.keys(layout.elements).length,
  };
}

// Preflight entrypoint: validate policy before invoking Cargo or exporting.
if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const config = JSON.parse(await readFile(process.argv[2], 'utf8'));
  console.log(JSON.stringify(uiPolicy(config)));
}
