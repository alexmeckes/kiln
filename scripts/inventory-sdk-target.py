#!/usr/bin/env python3
"""Read-only inventory of SDK outputs with newer Rust sources and optional example twins."""
import argparse
from collections import Counter, defaultdict
from functools import lru_cache
import hashlib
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
EXAMPLE_ENTRY = re.compile(r'crates/[^/]+/examples/[^/]+\.rs')
MAX_TWIN_BYTES = 512 * 1024 ** 2


def available_directory(path):
    """Check ancestors first. Even a dangling .keep link is a pin."""
    try:
        return stat.S_ISDIR(path.lstat().st_mode) and not os.path.lexists(path / '.keep')
    except OSError:
        return False


def available_under(target, directory):
    if directory == target:
        return available_directory(target)
    return (target in directory.parents and available_under(target, directory.parent)
            and available_directory(directory))


def regular_file(path):
    try:
        info = path.lstat()
    except OSError:
        return None
    if stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and path.resolve() == path:
        return info
    return None


def dependency_inputs(output, dep_info, root):
    """Use only the exact output rule, never unrelated paths in the same .d file."""
    if not regular_file(dep_info):
        return []
    prefix = str(output) + ': '
    # Cargo escapes spaces in prerequisites. Recognize only literal checkout
    # paths and crate-relative sources. Skip unsupported dep-info spellings.
    absolute = str(root).replace(' ', r'\ ') + '/'
    with dep_info.open(encoding='utf-8', errors='replace') as stream:
        rules = (line[len(prefix):].strip() for line in stream if line.startswith(prefix))
        rule = next(rules, None)
        if not rule or next(rules, None) is not None:
            return []
    return [name.removeprefix(absolute) for name in re.split(r'(?<!\\)\s+', rule)]


def newer_input(inputs, modified, source_time, test_entry=None):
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


def sdk_fingerprint(suffix, fingerprints):
    directory = fingerprints.get(suffix)
    if not directory or not available_directory(directory):
        return None
    crate = directory.name.rsplit('-', 1)[0]
    if not SDK_CRATE.fullmatch(crate):
        return None
    return directory, crate, {entry.name for entry in directory.iterdir()}


def valid_marker(directory, names, marker):
    # Refuse competing targets or unfamiliar layouts, including bin-* markers.
    pair = {marker, marker + '.json'}
    if names - pair - {'dep-' + marker, 'output-' + marker, 'invoked.timestamp'}:
        return False
    for name in pair:
        info = regular_file(directory / name)
        if not info or not info.st_size:
            return False
    return True


def host_test_identity(match, fingerprints):
    stem, suffix = match.groups()
    if stem == 'engine':
        return None
    identity = sdk_fingerprint(suffix, fingerprints)
    if not identity:
        return None
    directory, crate, names = identity
    marker = 'test-integration-test-' + stem
    entry = f'crates/{crate}/tests/{stem}.rs'
    if stem == crate and 'test-lib-' + stem in names:
        marker = 'test-lib-' + stem
        entry = f'crates/{crate}/src/lib.rs'
    if not valid_marker(directory, names, marker):
        return None
    return entry, directory / marker


def unchanged(info, expected):
    return (info and os.path.samestat(info, expected) and info.st_nlink == 1
            and info.st_size == expected.st_size and info.st_mtime_ns == expected.st_mtime_ns
            and info.st_ctime_ns == expected.st_ctime_ns)


def file_digest(path, expected):
    digest = hashlib.sha256()
    remaining = expected.st_size
    with path.open('rb') as stream:
        if not unchanged(os.fstat(stream.fileno()), expected):
            return None
        while remaining:
            chunk = stream.read(min(1024 ** 2, remaining))
            if not chunk:
                return None
            digest.update(chunk)
            remaining -= len(chunk)
        if unchanged(os.fstat(stream.fileno()), expected):
            return digest.hexdigest()
    return None


def example_twins(root, examples, fingerprints, source_time):
    """The named rule has transitive inputs that rustc's hashed rule can omit."""
    matches = defaultdict(list)
    for path, (info, inputs, source) in examples.items():
        stem, _, suffix = path.stem.partition('-')
        sibling = path.with_name(stem + path.suffix)
        if source or not suffix or sibling not in examples or not 0 < info.st_size <= MAX_TWIN_BYTES:
            continue
        named_info, named_inputs, newer = examples[sibling]
        if (not newer or '/tests/' in newer or source_time(newer) <= info.st_mtime_ns
                or named_info.st_size != info.st_size):
            continue
        identity = sdk_fingerprint(suffix, fingerprints)
        if not identity:
            continue
        directory, crate, names = identity
        marker = 'example-' + stem
        entry = f'crates/{crate}/examples/{stem}.rs'
        if not valid_marker(directory, names, marker) or inputs[0] != entry or not source_time(entry):
            continue
        if any(list(filter(EXAMPLE_ENTRY.fullmatch, rule)) != [entry]
               for rule in (inputs, named_inputs)):
            continue
        matches[sibling].append((path, directory / marker))

    for sibling, candidates in matches.items():
        if len(candidates) != 1:
            continue
        path, marker = candidates[0]
        info, _, _ = examples[path]
        named_info, _, newer = examples[sibling]
        try:
            digest = file_digest(path, info)
            if not digest or digest != file_digest(sibling, named_info):
                continue
            # A long read can overlap a replacement of the other file or a new pin.
            if not (available_under(root / 'target', path.parent)
                    and available_under(root / 'target', marker.parent)
                    and unchanged(regular_file(path), info)
                    and unchanged(regular_file(sibling), named_info)):
                continue
        except OSError:
            continue
        yield {'path': str(path.relative_to(root)), 'bytes': info.st_size,
               'dep_info': str(path.with_suffix('.d').relative_to(root)),
               'fingerprint': str(marker.relative_to(root)), 'sha256': digest,
               'sibling': str(sibling.relative_to(root)),
               'sibling_dep_info': str(sibling.with_suffix('.d').relative_to(root)),
               'sibling_newer_source': newer}


def dependency_rule(path):
    if path.parent.name == 'deps':
        match = LIBRARY.fullmatch(path.name)
        if match:
            return path.with_name(match[1] + '.d')
    elif EXAMPLE.fullmatch(path.name):
        return path.with_suffix('.d')
    return None


def inventory(root, *, include_example_twins=False):
    root = root.resolve()
    target = root / 'target'
    rows = []

    @lru_cache(maxsize=None)
    def source_time(name):
        # Source names have passed SOURCE or the exact test-entry check.
        if any((root / parent).is_symlink() for parent in reversed(Path(name).parents)):
            return 0
        info = regular_file(root / name)
        return info.st_mtime_ns if info else 0

    for profile in PROFILES:
        fingerprints = None
        for kind in ('examples', 'deps'):
            directory = target / profile / kind
            if not available_under(target, directory):
                continue
            inspect_tests = kind == 'deps' and profile in ('debug', 'release')
            inspect_twins = kind == 'examples' and include_example_twins
            if fingerprints is None and (inspect_tests or inspect_twins):
                fingerprints = fingerprint_directories(directory.parent / '.fingerprint')
            examples = {}
            for path in sorted(directory.iterdir()):
                test = HOST_TEST.fullmatch(path.name) if inspect_tests and fingerprints else None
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
                inputs = dependency_inputs(path, dep, root)
                if not inputs:
                    continue
                source = newer_input(inputs, info.st_mtime_ns, source_time, test_entry)
                if inspect_twins:
                    examples[path] = info, inputs, source
                if source:
                    row = {'path': str(path.relative_to(root)), 'bytes': info.st_size,
                           'newer_source': source, 'dep_info': str(dep.relative_to(root))}
                    if test:
                        row['fingerprint'] = str(marker.relative_to(root))
                    rows.append(row)
            if examples:
                rows.extend(example_twins(root, examples, fingerprints, source_time))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--details', action='store_true', help='Include paths and supporting dep-info')
    parser.add_argument('--include-example-twins', action='store_true',
                        help='Hash and include matching Cargo example siblings up to 512 MiB each')
    options = parser.parse_args()
    rows = inventory(Path(__file__).resolve().parents[1],
                     include_example_twins=options.include_example_twins)
    sizes = Counter()
    for row in rows:
        sizes[str(Path(row['path']).parent)] += row['bytes']
    report = {'scope': 'Read-only candidates for review. Logical file sizes may share disk blocks.',
              'files': len(rows), 'bytes': sum(sizes.values()), 'by_directory': sizes}
    if options.include_example_twins:
        twins = [row for row in rows if 'sibling' in row]
        report['example_twins'] = {'files': len(twins), 'bytes': sum(row['bytes'] for row in twins)}
    if options.details:
        report['candidates'] = rows
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
