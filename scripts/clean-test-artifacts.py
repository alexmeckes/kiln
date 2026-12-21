#!/usr/bin/env python3
"""Inspect/retire old compiled test payloads; preserve reports, sources and saves."""
import argparse
import json
import subprocess
import sys

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parent / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parent / 'dev'))
import evidence_storage as storage


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--apply', action='store_true', help='Retire the recomputed idle old payloads')
    mode.add_argument('--check', action='store_true', help='Check the 8 GiB evidence budget without deletion')
    parser.add_argument('--minimum-age-days', type=float, default=storage.MINIMUM_AGE_DAYS)
    args = parser.parse_args()
    try:
        if args.check:
            result = storage.budget()
        else:
            result = storage.retire(apply=args.apply, minimum_age_days=args.minimum_age_days)
        print(json.dumps(result, indent=2))
        return int(not result['within_budget']) if args.check else 0
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(json.dumps({'error': str(error), 'note': 'Inspect per-run retirement receipts for any completed removals.'}))
        return 1


if __name__ == '__main__':
    sys.exit(main())
