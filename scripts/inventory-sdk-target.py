#!/usr/bin/env python3
"""Read-only inventory of SDK outputs older than their own declared Rust sources."""
import argparse
from collections import Counter
from functools import lru_cache
import json
from pathlib import Path
import re
import stat

PROFILES = ('debug', 'release', 'wasm-release', 'wasm32-unknown-unknown/debug',
            'wasm32-unknown-unknown/release', 'wasm32-unknown-unknown/wasm-release')
LIBRARY = re.compile(r'lib((?:engine_\w+|game_arena)-[a-f0-9]{16})\.(?:rmeta|rlib)')
EXAMPLE = re.compile(r'[a-zA-Z0-9_]+(?:-[a-f0-9]{16})?(?:\.wasm|\.exe)?')
SOURCE = re.compile(r'crates/(?:engine_\w+|game_arena)/(?:src|examples|tests)/[\w/-]+\.rs')


def regular_file(path):
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    if stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and path.resolve() == path:
        return info
    return None


def newer_input(output, modified, dep_info, source_time, root):
    """Use only the exact output rule, never unrelated paths in the same .d file."""
    if not regular_file(dep_info):
        return None
    prefix = str(output) + ': '
    # Cargo escapes spaces in prerequisites. Recognize only literal checkout
    # paths and crate-relative sources. Skip unsupported dep-info spellings.
    absolute = str(root).replace(' ', r'\ ') + '/'
    with dep_info.open(encoding='utf-8', errors='replace') as stream:
        for line in stream:
            if line.startswith(prefix):
                inputs = (name.removeprefix(absolute)
                          for name in re.split(r'(?<!\\)\s+', line[len(prefix):].strip()))
                for name in inputs:
                    if SOURCE.fullmatch(name) and source_time(name) > modified:
                        return name
    return None


def dependency_rule(path):
    if path.parent.name == 'deps':
        match = LIBRARY.fullmatch(path.name)
        if match:
            return path.with_name(match[1] + '.d')
    elif EXAMPLE.fullmatch(path.name):
        return path.with_suffix('.d')
    return None


def inventory(root):
    root = root.resolve()
    target = root / 'target'
    rows = []

    @lru_cache(maxsize=None)
    def source_time(name):
        info = regular_file(root / name)
        return info.st_mtime_ns if info else 0

    for profile in PROFILES:
        for kind in ('examples', 'deps'):
            directory = target / profile / kind
            if not directory.is_dir() or directory.resolve() != directory:
                continue
            ancestors = (target / p for p in directory.relative_to(target).parents)
            if (directory / '.keep').exists() or any((p / '.keep').exists() for p in ancestors):
                continue
            for path in sorted(directory.iterdir()):
                dep = dependency_rule(path)
                if not dep:
                    continue
                info = regular_file(path)
                if not info:
                    continue
                source = newer_input(path, info.st_mtime_ns, dep, source_time, root)
                if source:
                    rows.append({'path': str(path.relative_to(root)), 'bytes': info.st_size,
                                 'newer_source': source, 'dep_info': str(dep.relative_to(root))})
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--details', action='store_true', help='Include paths and supporting dep-info')
    options = parser.parse_args()
    rows = inventory(Path(__file__).resolve().parents[1])
    sizes = Counter()
    for row in rows:
        sizes[str(Path(row['path']).parent)] += row['bytes']
    report = {'scope': 'Read-only candidates for review. Logical file sizes may share disk blocks.',
              'files': len(rows), 'bytes': sum(sizes.values()), 'by_directory': sizes}
    if options.details:
        report['candidates'] = rows
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
