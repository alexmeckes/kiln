#!/usr/bin/env python3
"""Transparent trial CLI recorder: --engine BIN --logs DIR -- engine arguments.

Records engine calls only, not arbitrary participant shell/tool activity. Does not
change command output, flags, exit status, working directory or engine behavior.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time
import threading
import sys
import uuid


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--engine', required=True, type=Path)
    parser.add_argument('--logs', required=True, type=Path)
    args, command = parser.parse_known_args()
    if command and command[0] == '--':
        command.pop(0)
    args.logs.mkdir(parents=True, exist_ok=True)
    stem = args.logs / (str(time.time_ns()) + '-' + uuid.uuid4().hex[:8])
    started = time.monotonic()
    record = {'arguments': command, 'cwd': os.getcwd(), 'started_unix': time.time(),
              'stdout': str(stem.with_suffix('.stdout.json')), 'stderr': str(stem.with_suffix('.stderr.log'))}
    # Tee bytes as they arrive so the recorder preserves live build heartbeats.
    # os.read returns available bytes rather than waiting for a full buffer.
    def copy(source, retained, visible):
        while block := os.read(source.fileno(), 65536):
            retained.write(block)
            retained.flush()
            visible.write(block)
            visible.flush()

    with stem.with_suffix('.stdout.json').open('wb') as out, stem.with_suffix('.stderr.log').open('wb') as err:
        child = subprocess.Popen([str(args.engine), *command], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        readers = [threading.Thread(target=copy, args=streams) for streams in
                   [(child.stdout, out, sys.stdout.buffer), (child.stderr, err, sys.stderr.buffer)]]
        for reader in readers:
            reader.start()
        try:
            record['exit_code'] = child.wait()
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
            for reader in readers:
                reader.join()
            record['seconds'] = round(time.monotonic() - started, 3)
            stem.with_suffix('.call.json').write_text(json.dumps(record, indent=2) + '\n')
    return record['exit_code']


if __name__ == '__main__':
    raise SystemExit(main())
