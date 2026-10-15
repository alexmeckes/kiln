#!/usr/bin/env python3
"""Check diagnostic input routing and failure cleanup without builds or browsers."""
import functools
import http.server
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import unittest
from urllib.error import HTTPError
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location('fixture_server', ROOT / 'scripts/serve-render-capabilities.py')
fixture_server = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture_server)


class FixtureWorkflows(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_explicit_data_static_fixtures_and_web_modules_are_distinct(self):
        web = self.root / 'web'
        web.mkdir()
        (web / 'module.js').write_text('export const current = true;')
        (web / 'mesh-lod-data.json').write_text('{"stale":true}')
        data = self.root / 'selected.json'
        data.write_text('{"selected":true}')
        handler = functools.partial(fixture_server.Handler, directory=str(web),
                                    fixture_paths={'/audio-complete-data.json': data})
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            origin = f'http://127.0.0.1:{server.server_port}'
            with urlopen(origin + '/audio-complete-data.json?cache=old', timeout=5) as response:
                self.assertEqual(json.load(response), {'selected': True})
                self.assertEqual(response.headers['Cache-Control'], 'no-store')
            with urlopen(origin + '/module.js', timeout=5) as response:
                self.assertIn(b'current', response.read())
            with urlopen(origin + '/audio-complete.html', timeout=5) as response:
                self.assertIn(b'Audio', response.read())
            for path in ['/mesh-lod-data.json', '/selected.json']:
                with self.assertRaises(HTTPError) as raised:
                    urlopen(origin + path, timeout=5)
                self.assertEqual(raised.exception.code, 404)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=5)

    def test_renderer_rejects_missing_input_before_starting(self):
        result = subprocess.run(['python3', str(ROOT / 'scripts/serve-render-capabilities.py'),
                                 '--port', '4197', '--audio-data', str(self.root / 'missing.json')],
                                capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 2)
        self.assertIn('Fixture input is not a file', result.stderr)

    def cloud(self, *args, env=None):
        return subprocess.run([shutil.which('node'), 'scripts/check-progress-cloud-browser.mjs', *map(str, args)],
                              cwd=ROOT, env=env, capture_output=True, text=True, timeout=15)

    def test_cloud_missing_or_invalid_input_creates_no_output(self):
        output = self.root / 'proof'
        self.assertNotEqual(self.cloud(output).returncode, 0)
        saves = self.root / 'saves.json'
        saves.write_text('{}')
        result = self.cloud(output, saves)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('at least four', result.stderr)
        self.assertFalse(output.exists())

    def test_tls_setup_failure_removes_private_material_and_records_failure(self):
        saves = self.root / 'saves.json'
        saves.write_text(json.dumps(['{}'] * 4))
        binary = self.root / 'bin'
        binary.mkdir()
        openssl = binary / 'openssl'
        openssl.write_text('#!/bin/sh\nexit 2\n')
        openssl.chmod(0o700)
        output = self.root / 'proof'
        result = self.cloud(output, saves, env={**os.environ, 'PATH': str(binary) + os.pathsep + os.environ['PATH']})
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((output / 'private').exists())
        report = json.loads((output / 'report.json').read_text())
        self.assertFalse(report['passed'])
        self.assertTrue(report['private_credentials_removed'])
        self.assertIn('openssl', report['error'])


if __name__ == '__main__':
    unittest.main()
