#!/usr/bin/env python3
"""Static 16 KB page-size check of Android native libraries (MH-04b, release-pipeline "Android packaging").

    check-16kb.py --apk FILE | --aab FILE | --so FILE [--json]

Every ELF shared object must have every PT_LOAD segment aligned to at least 16,384 bytes
(`p_align`, read from the ELF64 program headers; no readelf needed). In an APK every `lib/*/*.so`
entry must also be stored (zip method 0) with its data starting at a multiple of 16,384 bytes,
so the system can map it in place. In an AAB the `base/lib/*/*.so` entries (and any other module's
`lib/`) pass the ELF rule only: bundletool aligns the APK entries at install time.

One line per library; exit 1 on any failure or when the archive holds no library. `--json` prints the
report `engine verify-package` attaches. Python 3.9 standard library only.
"""
import argparse
import json
import struct
import sys
import zipfile

PAGE = 0x4000
PT_LOAD = 1


def load_alignments(data):
    """`p_align` of every PT_LOAD segment of an ELF64 little-endian image; raises ValueError otherwise."""
    if data[:4] != b'\x7fELF' or len(data) < 0x40:
        raise ValueError('not an ELF file')
    if data[4] != 2 or data[5] != 1:
        raise ValueError('not a little-endian ELF64 file')
    phoff, = struct.unpack_from('<Q', data, 0x20)
    phentsize, phnum = struct.unpack_from('<HH', data, 0x36)
    if phentsize < 56 or phoff + phentsize * phnum > len(data):
        raise ValueError('program headers are outside the file')
    aligns = []
    for index in range(phnum):
        p_type, = struct.unpack_from('<I', data, phoff + index * phentsize)
        if p_type == PT_LOAD:
            aligns.append(struct.unpack_from('<Q', data, phoff + index * phentsize + 48)[0])
    return aligns


def elf_problem(data):
    """None when every LOAD segment is aligned to 16 KB, else why not."""
    try:
        aligns = load_alignments(data)
    except ValueError as error:
        return str(error)
    if not aligns:
        return 'no LOAD segments'
    bad = [a for a in aligns if a < PAGE]
    return f'LOAD segment aligned to {bad[0]:#x}, need {PAGE:#x}' if bad else None


def data_offset(archive, info):
    """Where the entry's data starts in the archive file: the local header is 30 bytes plus its own name and extra."""
    archive.fp.seek(info.header_offset)
    header = archive.fp.read(30)
    if len(header) < 30 or header[:4] != b'PK\x03\x04':
        raise ValueError('bad local header')
    name_length, extra_length = struct.unpack_from('<HH', header, 26)
    return info.header_offset + 30 + name_length + extra_length


def is_library(name):
    return name.endswith('.so') and 'lib' in name.split('/')[:-1]


def check_archive(path, kind):
    """One result per native library of an APK or AAB."""
    results = []
    with zipfile.ZipFile(path) as archive:
        for info in archive.infolist():
            if not is_library(info.filename):
                continue
            problems = []
            problem = elf_problem(archive.read(info))
            if problem:
                problems.append(problem)
            if kind == 'apk':
                if info.compress_type != zipfile.ZIP_STORED:
                    problems.append(f'entry is compressed (method {info.compress_type}), must be stored')
                else:
                    offset = data_offset(archive, info)
                    if offset % PAGE:
                        problems.append(f'entry data at offset {offset} is not a multiple of {PAGE}')
            results.append({'library': info.filename, 'passed': not problems, 'problems': problems})
    return results


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--apk')
    group.add_argument('--aab')
    group.add_argument('--so')
    parser.add_argument('--json', action='store_true', help='print the JSON report instead of one line per library')
    args = parser.parse_args(argv)
    try:
        if args.so:
            with open(args.so, 'rb') as file:
                problem = elf_problem(file.read())
            results = [{'library': args.so, 'passed': problem is None, 'problems': [problem] if problem else []}]
        else:
            results = check_archive(args.apk or args.aab, 'apk' if args.apk else 'aab')
            if not results:
                results = [{'library': '(none)', 'passed': False, 'problems': ['no native library in the archive']}]
    except (OSError, zipfile.BadZipFile, ValueError) as error:
        results = [{'library': '(unreadable)', 'passed': False, 'problems': [str(error)]}]
    passed = all(r['passed'] for r in results)
    if args.json:
        print(json.dumps({'passed': passed, 'page_size': PAGE, 'libraries': results}, indent=2))
    else:
        for r in results:
            print(f"{'ok  ' if r['passed'] else 'FAIL'} {r['library']}" + ('' if r['passed'] else ': ' + '; '.join(r['problems'])))
    return 0 if passed else 1


if __name__ == '__main__':
    sys.exit(main())
