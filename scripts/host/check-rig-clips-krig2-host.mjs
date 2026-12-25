// Pure-JS KRIG2 binary `.rig` v2 decoder parity & hydrateRigClips host checks.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  KRIG2_LIMITS,
  decodeKrig2RigClips,
  hydrateRigClips,
  isKrig2RigBytes,
} from '../../web/player-runtime.js';
import { hydrateRigClipsJson } from '../dev/rig-clips.mjs';

// Real Rust-generated `encode_rig_clips_v2` fixture (pinned in `crates/engine_web/src/lib.rs`).
// Exercises: two clips (`long_idle` with u32 ticks > 65535 + constant rotation; `walk` with
// u16 ticks, animated translation, animated rotation across all 4 dropped-component indices,
// constant scale, animated scale with a zero-extent axis, and markers).
const RUST_KRIG2_FIXTURE_HEX =
  '4b524947320200000200430000000900050061726d5f6c040062656c6c04006865616404006869707309006c6f6e675f69646c6505007370696e650600737465705f6c0600737465705f72040077616c6b0400701101000001000100a00901000200030000020300000000000000d001010070110100000000000000803f000040bf0000c03f000000000000403f00000000ffffffff0000000000000000ffff030001010100000000b581da3f6d08003c00000001020006000f0007002d000400030000000300000000001e003c00000000000000803f000000bf0000003f0000803e0000003f00000000ffffffffffff000000000000ffff05000100040000000000140028003c00fffffe7fff3f6448b149666b3124bf520517322433a4dc6102000201010000000000803f0000803f0000803f000002000200000000003c000000803f0000803f0000403f0000003f000000000000803e00000000ffffffff00000000';

// Exact JSON output of Rust `decode_rig_clips_v2` (via `engine_web::decode_rig_clips_v2_json`).
const RUST_DECODED_EXPECTED = JSON.parse(
  '{"format":"engine-rig-clips","version":2,"clips":{"long_idle":{"duration_ticks":70000,"looped":false,"markers":[{"name":"bell","tick":68000}],"tracks":[{"joint":"hips","keys":[{"tick":0,"value":[0.0,1.0,0.0]},{"tick":66000,"value":[1.5,1.0,-0.75]},{"tick":70000,"value":[0.0,1.0,0.0]}],"property":"translation"},{"joint":"hips","keys":[{"tick":0,"value":[0.49998238682746887,0.5000202655792236,0.5000202655792236,0.49997708201408386]}],"property":"rotation"}]},"walk":{"duration_ticks":60,"looped":true,"markers":[{"name":"step_l","tick":15},{"name":"step_r","tick":45}],"tracks":[{"joint":"hips","keys":[{"tick":0,"value":[0.0,1.0,0.0]},{"tick":30,"value":[0.5,1.25,-0.5]},{"tick":60,"value":[0.0,1.0,0.0]}],"property":"translation"},{"joint":"spine","keys":[{"tick":0,"value":[0.0,0.0,0.0,1.0]},{"tick":20,"value":[0.8000061511993408,0.2000081092119217,-0.30001214146614075,0.4795619249343872]},{"tick":40,"value":[0.10000405460596085,0.8500083684921265,-0.24998854100704193,-0.4527589678764343]},{"tick":60,"value":[0.10000405460596085,0.2000081092119217,0.8999989628791809,0.3741627633571625]}],"property":"rotation"},{"joint":"head","keys":[{"tick":0,"value":[1.0,1.0,1.0]}],"property":"scale"},{"joint":"arm_l","keys":[{"tick":0,"value":[1.0,1.0,1.0]},{"tick":60,"value":[1.5,1.0,0.75]}],"property":"scale"}]}}}',
);

function hexToBytes(hex) {
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function sha256Hex(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function mockFetch(table) {
  const previous = globalThis.fetch;
  globalThis.fetch = async (url) => {
    const bytes = table.get(url);
    if (!bytes) {
      return new Response(null, { status: 404 });
    }
    return new Response(bytes, { status: 200 });
  };
  return () => {
    globalThis.fetch = previous;
  };
}

test('decodeKrig2RigClips matches Rust decode_rig_clips_v2 byte-for-byte', () => {
  const bytes = hexToBytes(RUST_KRIG2_FIXTURE_HEX);
  assert.equal(isKrig2RigBytes(bytes), true);
  assert.equal(isKrig2RigBytes(new TextEncoder().encode('{"format":"engine-rig-clips"}')), false);

  const decoded = decodeKrig2RigClips(bytes);
  assert.deepEqual(decoded, RUST_DECODED_EXPECTED);
  assert.equal(JSON.stringify(decoded), JSON.stringify(RUST_DECODED_EXPECTED));
});

// Rust-generated fixture pinned by `krig2_preserves_names_that_are_special_in_javascript` in
// `crates/engine_animation/src/rig/tests.rs`; clips are listed in Rust `BTreeMap` order.
const SPECIAL_NAMES_HEX =
  '4b5249473202000005003a00000008000200313001003209005f5f70726f746f5f5f0400726f6f74040077616c6b0600efbbbf6869740700efbbbf726f6f740700efbbbf77616c6b00000a00000000010005000500010003000001010000000000003f0000803f000000c001000a00000000010005000500010003000001010000000000003f0000803f000000c002000a00000000010005000500010002000001010000000000003f0000803f000000c004000a00000000010005000500010003000001010000000000003f0000803f000000c007000a00000000010005000500010006000001010000000000003f0000803f000000c0';
const SPECIAL_NAMES_JSON =
  '{"format":"engine-rig-clips","version":2,"clips":{"10":{"duration_ticks":10,"looped":false,"markers":[{"name":"\\ufeffhit","tick":5}],"tracks":[{"joint":"root","keys":[{"tick":0,"value":[0.5,1.0,-2.0]}],"property":"translation"}]},"2":{"duration_ticks":10,"looped":false,"markers":[{"name":"\\ufeffhit","tick":5}],"tracks":[{"joint":"root","keys":[{"tick":0,"value":[0.5,1.0,-2.0]}],"property":"translation"}]},"__proto__":{"duration_ticks":10,"looped":false,"markers":[{"name":"\\ufeffhit","tick":5}],"tracks":[{"joint":"__proto__","keys":[{"tick":0,"value":[0.5,1.0,-2.0]}],"property":"translation"}]},"walk":{"duration_ticks":10,"looped":false,"markers":[{"name":"\\ufeffhit","tick":5}],"tracks":[{"joint":"root","keys":[{"tick":0,"value":[0.5,1.0,-2.0]}],"property":"translation"}]},"\\ufeffwalk":{"duration_ticks":10,"looped":false,"markers":[{"name":"\\ufeffhit","tick":5}],"tracks":[{"joint":"\\ufeffroot","keys":[{"tick":0,"value":[0.5,1.0,-2.0]}],"property":"translation"}]}}}';

test('decodeKrig2RigClips keeps BOM-prefixed and __proto__ names like Rust', () => {
  const decoded = decodeKrig2RigClips(hexToBytes(SPECIAL_NAMES_HEX));
  const expected = JSON.parse(SPECIAL_NAMES_JSON);
  assert.deepEqual(decoded, expected);
  assert.equal(JSON.stringify(decoded), JSON.stringify(expected));

  assert.ok(Object.hasOwn(decoded.clips, '__proto__'));
  assert.equal(Object.getPrototypeOf(decoded.clips), Object.prototype);
  assert.ok(Object.hasOwn(decoded.clips, 'walk'));
  assert.ok(Object.hasOwn(decoded.clips, '\ufeffwalk'));
  assert.equal(decoded.clips['\ufeffwalk'].tracks[0].joint, '\ufeffroot');
  assert.equal(decoded.clips.walk.markers[0].name, '\ufeffhit');

  // Integer-like names enumerate numerically in any JS object, including parsed Rust JSON
  // (Rust emits "10" before "2"), so key order is not significant to consumers.
  assert.deepEqual(Object.keys(decoded.clips).slice(0, 2), ['2', '10']);
});

test('hydrateRigClips decodes KRIG2 binary and legacy v1 JSON across scenes and worlds', async () => {
  const krig2Bytes = hexToBytes(RUST_KRIG2_FIXTURE_HEX);
  const krig2Id = sha256Hex(krig2Bytes);

  const v1Asset = {
    format: 'engine-rig-clips',
    version: 1,
    clips: {
      idle: {
        duration_ticks: 30,
        looped: true,
        markers: [],
        tracks: [
          {
            joint: 'root',
            property: 'translation',
            keys: [{ tick: 0, value: [0, 0, 0] }],
          },
        ],
      },
    },
  };
  const v1Bytes = new TextEncoder().encode(JSON.stringify(v1Asset));
  const v1Id = sha256Hex(v1Bytes);

  const restoreFetch = mockFetch(
    new Map([
      [`./assets/${krig2Id}`, krig2Bytes],
      [`./assets/${v1Id}`, v1Bytes],
    ]),
  );
  try {
    // 1. Single scene with both a KRIG2 binary rig and a legacy v1 JSON rig.
    const scene = {
      schema_version: 1,
      id: 'f1000000-0000-4000-8000-000000000000',
      label: 'Mixed rig hydration',
      entities: {
        'f1000000-0000-4000-8000-000000000001': {
          label: 'Krig2Rig',
          parent: null,
          components: {
            'engine.rig@1': { autoplay: 'walk', clips_asset: krig2Id },
          },
        },
        'f1000000-0000-4000-8000-000000000002': {
          label: 'LegacyRig',
          parent: null,
          components: {
            'engine.rig@1': { autoplay: 'idle', clips_asset: v1Id },
          },
        },
      },
    };
    const hydrated = await hydrateRigClips(scene, (id) => `./assets/${id}`);
    assert.deepEqual(
      hydrated.entities['f1000000-0000-4000-8000-000000000001'].components['engine.rig@1'].clips,
      RUST_DECODED_EXPECTED.clips,
    );
    assert.deepEqual(
      hydrated.entities['f1000000-0000-4000-8000-000000000002'].components['engine.rig@1'].clips,
      v1Asset.clips,
    );

    // 2. World bundle hydration with KRIG2 binary rig.
    const world = {
      format: 'engine-world',
      version: 1,
      root_scene: 's1',
      scenes: {
        s1: {
          entities: {
            'f1000000-0000-4000-8000-000000000003': {
              components: { 'engine.rig@1': { clips_asset: krig2Id } },
            },
          },
        },
      },
    };
    const hydratedWorld = await hydrateRigClips(world, (id) => `./assets/${id}`);
    assert.deepEqual(
      hydratedWorld.scenes.s1.entities['f1000000-0000-4000-8000-000000000003'].components[
        'engine.rig@1'
      ].clips,
      RUST_DECODED_EXPECTED.clips,
    );
  } finally {
    restoreFetch();
  }
});

test('decodeKrig2RigClips rejects truncated, trailing, bad header, and corrupt inputs', () => {
  const valid = hexToBytes(RUST_KRIG2_FIXTURE_HEX);

  // Truncated inputs across header and payload boundaries.
  for (const cut of [0, 4, 13, 14, 20, valid.length - 1]) {
    assert.throws(() => decodeKrig2RigClips(valid.subarray(0, cut)));
  }

  // Trailing byte rejected.
  const trailing = new Uint8Array(valid.length + 1);
  trailing.set(valid);
  assert.throws(() => decodeKrig2RigClips(trailing), /trailing/i);

  // Bad magic.
  const badMagic = valid.slice();
  badMagic[4] = 0x31; // KRIG1
  assert.throws(() => decodeKrig2RigClips(badMagic), /magic/i);

  // Bad version.
  const badVer = valid.slice();
  badVer[5] = 3;
  assert.throws(() => decodeKrig2RigClips(badVer), /version/i);

  // Non-zero header flags.
  const badFlags = valid.slice();
  badFlags[6] = 1;
  assert.throws(() => decodeKrig2RigClips(badFlags), /flags/i);

  // Zero clips.
  const badClips = valid.slice();
  badClips[8] = 0;
  badClips[9] = 0;
  assert.throws(() => decodeKrig2RigClips(badClips), /clips/i);
});

test('Node verification helper hydrates KRIG2 binary and legacy v1 JSON rig files', () => {
  const directory = mkdtempSync(join(tmpdir(), 'kiln-rig-clips-'));
  try {
    const krig2 = hexToBytes(RUST_KRIG2_FIXTURE_HEX);
    const v1 = Buffer.from(JSON.stringify({ ...RUST_DECODED_EXPECTED, version: 1 }));
    for (const bytes of [krig2, v1]) {
      const id = sha256Hex(bytes);
      writeFileSync(join(directory, `${id}.rig`), bytes);
      const scene = { entities: { a: { components: { 'engine.rig@1': { clips_asset: id } } } } };
      const hydrated = JSON.parse(hydrateRigClipsJson(JSON.stringify(scene), directory));
      assert.deepEqual(
        hydrated.entities.a.components['engine.rig@1'].clips,
        RUST_DECODED_EXPECTED.clips,
      );
    }
  } finally {
    rmSync(directory, { recursive: true });
  }
});

test('KRIG2 limits match the native decoder', () => {
  const source = ['rig.rs', 'rig/binary.rs']
    .map((name) =>
      readFileSync(new URL(`../../crates/engine_animation/src/${name}`, import.meta.url), 'utf8'),
    )
    .join('\n');
  const native = (name) => {
    const match = source.match(new RegExp(`const ${name}: \\w+ = ([\\d_ *]+);`));
    assert.ok(match, `Missing native limit ${name}`);
    return match[1]
      .replaceAll('_', '')
      .split('*')
      .reduce((product, factor) => product * Number(factor), 1);
  };
  assert.deepEqual(KRIG2_LIMITS, {
    bytes: native('MAX_RIG_CLIPS_ASSET_BYTES'),
    joints: native('MAX_JOINTS'),
    clips: native('MAX_RIG_CLIPS'),
    durationTicks: native('MAX_CLIP_DURATION_TICKS'),
    trackKeys: native('MAX_TRACK_KEYS'),
    clipMarkers: native('MAX_CLIP_MARKERS'),
    rigKeys: native('MAX_RIG_KEYS'),
  });
});
