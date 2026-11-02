#!/usr/bin/env python3
"""Serve isolated renderer diagnostics using the current compiled web package.

This serves source fixtures and generated Wasm read-only. It neither launches a
browser nor authors a project. Open the printed URL with the supported UI tool.
"""
import argparse
import functools
import http.server
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

FIXTURE_FILES = {
    "/runtime-rendering.html": ROOT / "scripts/fixtures/runtime-rendering.html",
    "/runtime-rendering.mjs": ROOT / "scripts/fixtures/runtime-rendering.mjs",
    "/audio-complete.html": ROOT / "scripts/fixtures/audio-complete.html",
    "/audio-complete.mjs": ROOT / "scripts/fixtures/audio-complete.mjs",
    "/tone.mp3": ROOT / "test-assets/audio-codecs/tone.mp3",
    "/tone.aac": ROOT / "test-assets/audio-codecs/tone.aac",
    "/tone.opus": ROOT / "test-assets/audio-codecs/tone.opus",
    "/sprite-rig.html": ROOT / "scripts/fixtures/sprite-rig.html",
    "/sprite-rig.mjs": ROOT / "scripts/fixtures/sprite-rig.mjs",
    "/render-expansion.html": ROOT / "scripts/fixtures/render-expansion.html",
    "/render-expansion.mjs": ROOT / "scripts/fixtures/render-expansion.mjs",
    "/mesh-lod.html": ROOT / "scripts/fixtures/mesh-lod.html",
    "/mesh-lod.mjs": ROOT / "scripts/fixtures/mesh-lod.mjs",
    "/terrain-expansion.html": ROOT / "scripts/fixtures/terrain-expansion.html",
    "/terrain-expansion.mjs": ROOT / "scripts/fixtures/terrain-expansion.mjs",
    "/effects-expansion.html": ROOT / "scripts/fixtures/effects-expansion.html",
    "/effects-expansion.mjs": ROOT / "scripts/fixtures/effects-expansion.mjs",
    "/environment-capabilities.html": ROOT / "scripts/fixtures/environment-capabilities.html",
    "/environment-capabilities.mjs": ROOT / "scripts/fixtures/environment-capabilities.mjs",
    "/terrain-capabilities.html": ROOT / "scripts/fixtures/terrain-capabilities.html",
    "/terrain-capabilities.mjs": ROOT / "scripts/fixtures/terrain-capabilities.mjs",
    "/ui-controls-capabilities.html": ROOT / "scripts/fixtures/ui-controls-capabilities.html",
    "/ui-controls-capabilities.mjs": ROOT / "scripts/fixtures/ui-controls-capabilities.mjs",
    "/ui-controls.scene.json": ROOT / "scripts/fixtures/ui-controls.scene.json",
    '/lighting2d-capabilities.html': ROOT / 'scripts/fixtures/lighting2d-capabilities.html',
    '/lighting2d-capabilities.mjs': ROOT / 'scripts/fixtures/lighting2d-capabilities.mjs',
    '/prefab-capabilities.html': ROOT / 'scripts/fixtures/prefab-capabilities.html',
    '/prefab-capabilities.mjs': ROOT / 'scripts/fixtures/prefab-capabilities.mjs',
    '/prefab-composition-native.json': ROOT / 'target/prefab-composition-native.json',
    '/sequence-capabilities.html': ROOT / 'scripts/fixtures/sequence-capabilities.html',
    '/sequence-capabilities.mjs': ROOT / 'scripts/fixtures/sequence-capabilities.mjs',
    '/render-extensibility.html': ROOT / 'scripts/fixtures/render-extensibility.html',
    '/render-extensibility.mjs': ROOT / 'scripts/fixtures/render-extensibility.mjs',
    '/render-capabilities.html': ROOT / 'scripts/fixtures/render-capabilities.html',
    '/render-capabilities.mjs': ROOT / 'scripts/fixtures/render-capabilities.mjs',
    '/ui-text-capabilities.html': ROOT / 'scripts/fixtures/ui-text-capabilities.html',
    '/ui-text-capabilities.mjs': ROOT / 'scripts/fixtures/ui-text-capabilities.mjs',
    '/world-layers.html': ROOT / 'scripts/fixtures/world-layers.html',
    '/world-layers.mjs': ROOT / 'scripts/fixtures/world-layers.mjs',
}

GENERATED_INPUTS = {
    "/runtime-rendering-data.json": "--runtime-rendering-dir",
    "/runtime-rendering-program.json": "--runtime-rendering-dir",
    "/runtime-ui-layouts.json": "--runtime-rendering-dir",
    '/audio-complete-data.json': '--audio-data',
    '/mesh-lod-data.json': '--mesh-lod-data',
    '/sprite-rig-data.json': '--sprite-rig-dir',
    '/sprite-rig-texture.png': '--sprite-rig-dir',
}


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, fixture_paths=None, **kwargs):
        self.fixture_paths = fixture_paths or {}
        super().__init__(*args, **kwargs)

    def send_head(self):
        name = self.path.split('?', 1)[0]
        if name in GENERATED_INPUTS and name not in self.fixture_paths:
            # Never fall back to an unrelated stale file in the web directory.
            self.send_error(404, f'Fixture requires {GENERATED_INPUTS[name]}')
            return None
        return super().send_head()

    def end_headers(self):
        # Acceptance must exercise rebuilt modules, never heuristically cached
        # fixture JavaScript or an earlier Wasm artifact from this local server.
        self.send_header('Cache-Control', 'no-store')
        super().end_headers()

    def translate_path(self, path):
        name = path.split('?', 1)[0]
        fixture = self.fixture_paths.get(name, FIXTURE_FILES.get(name))
        if fixture is not None:
            return str(fixture)
        return super().translate_path(path)

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--port', type=int, required=True)
    parser.add_argument('--web', type=Path, default=ROOT / 'web')
    parser.add_argument('--audio-data', type=Path, help='audio_complete native.json from the current proof')
    parser.add_argument('--mesh-lod-data', type=Path, help='Mesh detail proof native.json')
    parser.add_argument('--sprite-rig-dir', type=Path, help='Generated rig fixture directory with fixture.json and texture.png')
    parser.add_argument("--runtime-rendering-dir", type=Path, help="Current runtime_rendering native fixture output directory")
    args = parser.parse_args()
    if args.port == 4180:
        parser.error('Port 4180 is reserved; choose a task-owned port')
    fixture_paths = {}
    if args.runtime_rendering_dir:
        fixture_paths["/runtime-rendering-data.json"] = args.runtime_rendering_dir / "fixture.json"
        fixture_paths["/runtime-rendering-program.json"] = args.runtime_rendering_dir / "program.json"
        fixture_paths["/runtime-ui-layouts.json"] = args.runtime_rendering_dir / "ui-layouts.json"
    for route, path in {
        '/audio-complete-data.json': args.audio_data,
        '/mesh-lod-data.json': args.mesh_lod_data,
        '/sprite-rig-data.json': args.sprite_rig_dir / 'fixture.json' if args.sprite_rig_dir else None,
        '/sprite-rig-texture.png': args.sprite_rig_dir / 'texture.png' if args.sprite_rig_dir else None,
    }.items():
        if path is not None:
            if not path.is_file():
                parser.error(f'Fixture input is not a file: {path}')
            fixture_paths[route] = path.resolve()
    handler = functools.partial(Handler, directory=str(args.web.resolve()), fixture_paths=fixture_paths)
    with http.server.ThreadingHTTPServer(('127.0.0.1', args.port), handler) as server:
        print(f'http://127.0.0.1:{args.port}/render-capabilities.html?backend=webgpu', flush=True)
        server.serve_forever()
