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

class Handler(http.server.SimpleHTTPRequestHandler):
    def end_headers(self):
        # Acceptance must exercise rebuilt modules, never heuristically cached
        # fixture JavaScript or an earlier Wasm artifact from this local server.
        self.send_header('Cache-Control', 'no-store')
        super().end_headers()

    def translate_path(self, path):
        name = path.split('?', 1)[0]
        fixtures = {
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
        if name in fixtures:
            return str(fixtures[name])
        return super().translate_path(path)

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--port', type=int, required=True)
    parser.add_argument('--web', type=Path, default=ROOT / 'web')
    args = parser.parse_args()
    if args.port == 4180:
        parser.error('Port 4180 is reserved; choose a task-owned port')
    handler = functools.partial(Handler, directory=str(args.web.resolve()))
    with http.server.ThreadingHTTPServer(('127.0.0.1', args.port), handler) as server:
        print(f'http://127.0.0.1:{args.port}/render-capabilities.html?backend=webgpu', flush=True)
        server.serve_forever()
