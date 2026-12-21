#!/usr/bin/env python3
"""POSIX RUSTC_WRAPPER for the Workshop cold-build comparison."""
import json
import os
import resource
import subprocess
import sys
import time


def main():
    compiler, *args = sys.argv[1:]
    if '--crate-name' not in args or 'WORKSHOP_COMPILER_LOG' not in os.environ:
        os.execvp(compiler, [compiler, *args])

    # Older macOS Python versions give monotonic() a per-process origin. POSIX
    # CLOCK_MONOTONIC lets the report align separate rustc processes.
    start = time.clock_gettime(time.CLOCK_MONOTONIC)
    # Cargo passes inheritable jobserver descriptors to rustc. A timing wrapper
    # must preserve them just as the direct exec path above does.
    status = subprocess.call([compiler, *args], close_fds=False)
    end = time.clock_gettime(time.CLOCK_MONOTONIC)
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    crate = args[args.index('--crate-name') + 1]
    # Cargo runs multiple rustc children at once. Emit each small record in one
    # O_APPEND write so independently finishing compilers keep distinct rows.
    row = {
        'crate': crate,
        'package': os.environ.get('CARGO_PKG_NAME', crate),
        'target': args[args.index('--target') + 1] if '--target' in args else 'host',
        'compiler_start': start,
        'wall_seconds': end - start,
        'cpu_seconds': usage.ru_utime + usage.ru_stime,
        'optimization': [a for a in args if a.startswith('opt-level=')] or ['rustc default (0)'],
        'codegen_units': [a for a in args if a.startswith('codegen-units=')],
        'status': status,
    }
    with open(os.environ['WORKSHOP_COMPILER_LOG'], 'ab', buffering=0) as log:
        log.write((json.dumps(row) + '\n').encode())
    return status if status >= 0 else 128 - status


if __name__ == '__main__':
    sys.exit(main())
