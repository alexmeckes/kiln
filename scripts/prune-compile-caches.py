#!/usr/bin/env python3
"""Delete main's compile cache archives that a newer archive replaces.

Keeps the newest archive of every owner, so a job that failed to save today keeps
yesterday's. Other caches are never touched. `--dry-run` only lists.
"""
import argparse
import json
import re
import subprocess

PREFIX = "sccache-v2-"
REF = "refs/heads/main"
# setup-rust's key: owner, hash of the toolchain and lockfile, UTC day.
KEY = re.compile(r"(sccache-v2-.+)-[0-9a-f]{64}-(\d{8})")


def replaced(caches):
    """Return the archives on main that are not the newest of their owner."""
    owners = {}
    for cache in caches:
        match = KEY.fullmatch(cache["key"])
        if match and cache["ref"] == REF:
            owners.setdefault(match[1], []).append((match[2], cache["created_at"], cache["id"], cache))
    return [entry[-1] for entries in owners.values()
            for entry in sorted(entries, key=lambda e: e[:3])[:-1]]


def gh(*args):
    return subprocess.run(["gh", "api", *args], check=True, stdout=subprocess.PIPE,
                          text=True, timeout=60).stdout


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True, help="OWNER/NAME")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args(argv)
    endpoint = f"repos/{args.repo}/actions/caches"
    pages = json.loads(gh("--paginate", "--slurp", f"{endpoint}?per_page=100&key={PREFIX}&ref={REF}"))
    old = replaced([cache for page in pages for cache in page["actions_caches"]])
    failed = 0
    for cache in old:
        print(f"{'would delete' if args.dry_run else 'deleting'} {cache['key']} "
              f"({cache['size_in_bytes'] / 1e6:.0f} MB)", flush=True)
        if not args.dry_run:
            try:
                gh("--method", "DELETE", f"{endpoint}/{cache['id']}")
            except subprocess.CalledProcessError:
                failed += 1  # gh printed why; GitHub may have evicted it meanwhile
    print(f"{len(old)} replaced archive(s), {failed} not deleted")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
