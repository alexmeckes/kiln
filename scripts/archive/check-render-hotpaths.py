#!/usr/bin/env python3
"""Alternate two prebuilt release render benchmarks under existing machine load."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--pairs', type=int, default=4, choices=range(2, 9))
    args = parser.parse_args()
    binaries = {name: getattr(args, name).resolve(strict=True) for name in ('baseline', 'candidate')}
    args.output.mkdir(parents=True, exist_ok=False)
    receipt = {'passed': False, 'runs': [], 'executables': {
        name: {'path': str(path), 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
        for name, path in binaries.items()
    }, 'limits': 'Existing external load is uncontrolled. Timings are diagnostic; no FPS claim. No builds, new project caches or window required.'}
    compare = [sys.executable, str(Path(__file__).with_name('compare-render-hotpaths.py'))]
    try:
        for pair in range(args.pairs):
            order = ('baseline', 'candidate') if pair % 2 == 0 else ('candidate', 'baseline')
            reports = {name: args.output / f'{pair}-{name}.json' for name in binaries}
            for name in order:
                run = {'pair': pair, 'side': name, 'load_before': os.getloadavg()}
                start = time.monotonic()
                with (args.output / f'{pair}-{name}.log').open('w') as log:
                    # subprocess.run kills and waits for its own child on timeout.
                    subprocess.run([str(binaries[name]), str(reports[name])], stdout=log,
                                   stderr=subprocess.STDOUT, check=True, timeout=180)
                run.update(elapsed_seconds=time.monotonic()-start, load_after=os.getloadavg())
                receipt['runs'].append(run)
            compare.extend(['--pair', str(reports['baseline']), str(reports['candidate'])])
        subprocess.run(compare + ['--output', str(args.output / 'comparison.json')], check=True)
        subprocess.run([sys.executable, str(Path(__file__).with_name('check-render-hotpaths-report.py')),
                        str(args.output / '0-baseline.json'), str(args.output / '0-candidate.json')], check=True)
        receipt['passed'] = True
    finally:
        (args.output / 'run.json').write_text(json.dumps(receipt, indent=2) + '\n')


if __name__ == '__main__':
    main()
