#!/usr/bin/env python3
"""Serve only the static workbench, bound to loopback by default."""
import argparse
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--port", type=int, default=4173)
parser.add_argument("--directory", type=Path, default=Path(__file__).resolve().parent.parent / "web")
args = parser.parse_args()
directory = args.directory.resolve()
if not (directory / "pkg/engine_web_bg.wasm").is_file():
    parser.error("Wasm build missing; run scripts/build-web.sh first")

class Handler(SimpleHTTPRequestHandler):
    extensions_map = {**SimpleHTTPRequestHandler.extensions_map, ".wasm": "application/wasm", ".js": "text/javascript"}

    def end_headers(self):
        self.send_header("Cache-Control", "no-store")
        super().end_headers()

server = ThreadingHTTPServer(("127.0.0.1", args.port), partial(Handler, directory=str(directory)))
print(f"Engine lab: http://127.0.0.1:{args.port} (Ctrl-C to stop)", flush=True)
try:
    server.serve_forever()
except KeyboardInterrupt:
    pass
finally:
    server.server_close()
