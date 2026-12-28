#!/usr/bin/env python3
"""Reject absolute home directory paths (macOS, Linux and Windows forms) in tracked files.

A path under one developer's home directory works on no other machine and publishes their
user name. Use a path relative to the repository, an environment variable or `$HOME`.
The report gives the file, line and form only, never the matched name.
"""
import argparse
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

FORMS = (
    ("Windows", re.compile(r"(?<![\w.-])[A-Za-z]:[\\/]+(?i:users)[\\/]+(\w[\w.-]*)")),
    ("macOS", re.compile(r"(?<![\w.-])(?<!\b[A-Za-z]:)/Users/(\w[\w.-]*)")),
    ("Linux", re.compile(r"(?<![\w.-])(?<!\b[A-Za-z]:)/home/(\w[\w.-]*)")),
)

# Test fixtures only: file -> the made-up user names it may use. Any other name there still fails.
ALLOWED = {
    "crates/engine_cli/src/toolchain/scaffold_tests.rs": {"dev"},
    "crates/engine_cli_inspect/src/doctor/mobile/tests.rs": {"dev"},
    "crates/engine_desktop/src/native/mod.rs": {"player"},
    "crates/engine_desktop/src/native/pipeline_cache_disk.rs": {"a"},
    "scripts/campaign-evaluation/fixture-results.json": {"dev"},
}


def tracked_files(root):
    listing = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True)
    return [os.fsdecode(name) for name in listing.stdout.split(b"\0") if name]


def violations(root):
    """`path:line: form` for every home path that is not an allowed fixture name."""
    found = []
    for name in tracked_files(root):
        path = Path(root) / name
        if path.is_symlink():
            data = os.fsencode(os.readlink(path))
        elif path.is_file():
            data = path.read_bytes()
        else:
            continue  # deleted in the working tree, or a submodule
        if b"\0" in data:
            continue  # binary
        allowed = ALLOWED.get(name, set())
        for number, line in enumerate(data.decode("utf-8", "replace").split("\n"), 1):
            for form, pattern in FORMS:
                if any(match.group(1).rstrip(".") not in allowed for match in pattern.finditer(line)):
                    found.append(f"{name}:{number}: absolute {form} home path")
    return found


def self_test():
    # Assembled at run time so that this file holds no home path of its own.
    mac, linux = "/" + "Users/", "/" + "home/"
    windows = "C:" + "\\Users\\"
    bad = {
        "macOS": [f"ROOT={mac}someone/kiln", f"file://{mac}someone/a.mjs:1"],
        "Linux": [f"'{linux}someone/.cache'", f"PATH=/bin:{linux}someone/bin"],
        "Windows": [f"{windows}someone\\kiln", "C:" + "\\\\Users\\\\someone", "d:" + "/users/someone"],
    }
    good = [f"cargo_config{linux}config.toml", f"{mac}...", f"{linux}<user>/x", "$HOME/kiln", f"https://example.com{mac}docs"]
    fixture = "crates/engine_desktop/src/native/mod.rs"
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        subprocess.run(["git", "init", "-q"], cwd=root, check=True)
        cases = [(form, text) for form, texts in bad.items() for text in texts]
        for index, (_, text) in enumerate(cases):
            (root / f"bad{index}.txt").write_text(text + "\n")
        (root / "good.txt").write_text("\n".join(good) + "\n")
        (root / fixture).parent.mkdir(parents=True)
        (root / fixture).write_text(f"{linux}player/.local\n{linux}someone\n")
        subprocess.run(["git", "add", "-A"], cwd=root, check=True)
        (root / "untracked.txt").write_text(f"{mac}someone\n")
        found = violations(root)
    expected = [f"bad{index}.txt:1: absolute {form} home path" for index, (form, _) in enumerate(cases)]
    expected.append(f"{fixture}:2: absolute Linux home path")
    assert sorted(found) == sorted(expected), found
    assert not any("someone" in entry for entry in found), found
    print("Home path policy self-test passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--self-test", action="store_true", help="check the rules on temporary files")
    if parser.parse_args().self_test:
        self_test()
        return 0
    found = violations(ROOT)
    if found:
        print("\n".join(found), file=sys.stderr)
        print(f"Home path policy failed: {len(found)} absolute home path(s) in tracked files. Use a repository-relative "
              "path, an environment variable or $HOME. A test fixture with a made-up user name can be listed in "
              "ALLOWED in scripts/check-home-paths.py.", file=sys.stderr)
        return 1
    print("Home path policy passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
