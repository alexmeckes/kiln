#!/usr/bin/env python3
"""Read-only inventory of SDK outputs older than their own declared Rust sources."""
import argparse
from collections import Counter
from functools import lru_cache
import json
import os
from pathlib import Path
import re
import stat

PROFILES = ('debug', 'release', 'wasm-release', 'wasm32-unknown-unknown/debug',
            'wasm32-unknown-unknown/release', 'wasm32-unknown-unknown/wasm-release')
LIBRARY = re.compile(r'lib((?:engine_\w+|game_arena)-[a-f0-9]{16})\.(?:rmeta|rlib)')
EXAMPLE = re.compile(r'[a-zA-Z0-9_]+(?:-[a-f0-9]{16})?(?:\.wasm|\.exe)?')
SOURCE = re.compile(r'crates/(?:engine_\w+|game_arena)/(?:src|examples|tests)/[\w/-]+\.rs')
HOST_TEST = re.compile(r'([a-zA-Z0-9_]+)-([a-f0-9]{16})(?:\.exe)?')
SDK_CRATE = re.compile(r'engine_[a-zA-Z0-9_]+|game_arena')


def available_directory(path):
    """Check ancestors first. Even a dangling .keep link is a pin."""
    try:
        return stat.S_ISDIR(path.lstat().st_mode) and not os.path.lexists(path / '.keep')
    except OSError:
        return False


def regular_file(path):
    try:
        info = path.lstat()
    except OSError:
        return None
    if stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and path.resolve() == path:
        return info
    return None


def newer_input(output, modified, dep_info, source_time, root, test_entry=None):
    """Use only the exact output rule, never unrelated paths in the same .d file."""
    if not regular_file(dep_info):
        return None
    prefix = str(output) + ': '
    # Cargo escapes spaces in prerequisites. Recognize only literal checkout
    # paths and crate-relative sources. Skip unsupported dep-info spellings.
    absolute = str(root).replace(' ', r'\ ') + '/'
    with dep_info.open(encoding='utf-8', errors='replace') as stream:
        rules = (line[len(prefix):].strip() for line in stream if line.startswith(prefix))
        rule = next(rules, None)
        if not rule or next(rules, None) is not None:
            return None
    inputs = [name.removeprefix(absolute) for name in re.split(r'(?<!\\)\s+', rule)]
    scope = ''
    if test_entry:
        if inputs[0] != test_entry or not source_time(test_entry):
            return None
        scope = test_entry.rsplit('/', 2)[0] + '/'
    return next((name for name in inputs if name.startswith(scope)
                 and SOURCE.fullmatch(name) and source_time(name) > modified), None)


def fingerprint_directories(directory):
    """Cargo hashes alone do not tell libraries, binaries and tests apart."""
    result = {}
    if available_directory(directory):
        for entry in directory.iterdir():
            suffix = entry.name.rsplit('-', 1)[-1]
            result[suffix] = entry if suffix not in result else None
    return result


def host_test_identity(match, fingerprints):
    stem, suffix = match.groups()
    directory = fingerprints.get(suffix)
    if stem == 'engine' or not directory or not available_directory(directory):
        return None
    crate = directory.name.rsplit('-', 1)[0]
    if not SDK_CRATE.fullmatch(crate):
        return None
    # Refuse competing targets or unfamiliar layouts, including bin-* markers.
    names = {entry.name for entry in directory.iterdir()}
    marker = 'test-integration-test-' + stem
    entry = f'crates/{crate}/tests/{stem}.rs'
    if stem == crate and 'test-lib-' + stem in names:
        marker = 'test-lib-' + stem
        entry = f'crates/{crate}/src/lib.rs'
    pair = {marker, marker + '.json'}
    if names - pair - {'dep-' + marker, 'output-' + marker, 'invoked.timestamp'}:
        return None
    for name in pair:
        info = regular_file(directory / name)
        if not info or not info.st_size:
            return None
    return entry, directory / marker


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
    def available(path):
        return (path == target or available(path.parent)) and available_directory(path)

    @lru_cache(maxsize=None)
    def source_time(name):
        # Source names have passed SOURCE or the exact test-entry check.
        if any((root / parent).is_symlink() for parent in reversed(Path(name).parents)):
            return 0
        info = regular_file(root / name)
        return info.st_mtime_ns if info else 0

    for profile in PROFILES:
        for kind in ('examples', 'deps'):
            directory = target / profile / kind
            if not available(directory):
                continue
            fingerprints = {}
            if kind == 'deps' and profile in ('debug', 'release'):
                fingerprints = fingerprint_directories(directory.parent / '.fingerprint')
            for path in sorted(directory.iterdir()):
                test = HOST_TEST.fullmatch(path.name) if fingerprints else None
                dep = path.with_suffix('.d') if test else dependency_rule(path)
                if not dep:
                    continue
                info = regular_file(path)
                if not info:
                    continue
                test_entry = None
                if test:
                    if not info.st_size or not info.st_mode & 0o111:
                        continue
                    identity = host_test_identity(test, fingerprints)
                    if not identity:
                        continue
                    test_entry, marker = identity
                source = newer_input(path, info.st_mtime_ns, dep, source_time, root, test_entry)
                if source:
                    row = {'path': str(path.relative_to(root)), 'bytes': info.st_size,
                           'newer_source': source, 'dep_info': str(dep.relative_to(root))}
                    if test:
                        row['fingerprint'] = str(marker.relative_to(root))
                    rows.append(row)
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
