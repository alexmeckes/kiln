#!/usr/bin/env python3
"""Inspect or clean generated artifacts in an offline engine project; dry-run by default."""
import argparse
import json
from pathlib import Path
import sys
import subprocess

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parent / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parent / 'dev'))
from build_storage import cleanup_project


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--apply', action='store_true', help='Delete the reported rebuildable artifacts')
    parser.add_argument('--keep-cache', action='store_true', help='Prune publications only')
    parser.add_argument('--keep-builds', type=int, default=2, help='Recent builds per profile, plus selected builds (default 2)')
    parser.add_argument('--legacy-desktop-fixture', action='store_true',
                        help='Explicit owned bundled-scene fixture; only its desktop shell cache may be removed')
    args = parser.parse_args()
    try:
        result = cleanup_project(args.project, apply=args.apply,
                                 clear_cache=not args.keep_cache, keep_builds=args.keep_builds,
                                 legacy_desktop_fixture=args.legacy_desktop_fixture)
        print(json.dumps(result, indent=2))
        return 0
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(json.dumps({'error': str(error), 'project': str(args.project)}))
        return 1


if __name__ == '__main__':
    sys.exit(main())
