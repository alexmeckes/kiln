"""Offline checks for the compile cache cleanup."""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import re
import subprocess
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("prune", ROOT / "scripts/prune-compile-caches.py")
prune = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prune)


def cache(number, owner, day, lock="a", ref=prune.REF, key=None):
    return {"id": number, "ref": ref, "size_in_bytes": 1, "created_at": f"2027-01-01T00:00:{number:02}Z",
            "key": key or f"sccache-v2-{owner}-{lock * 64}-{day}"}


class PruneTests(unittest.TestCase):
    CACHES = [
        cache(1, "Linux-sdk-tests-cli", "20270101"),
        cache(2, "Linux-sdk-tests-cli", "20270102", lock="b"),
        # Nothing newer: another owner whose name starts the same, and another system.
        cache(3, "Linux-sdk-tests-cli-windows", "20270101"),
        cache(4, "macOS-native-package", "20270101"),
        # Listed newest first.
        cache(6, "Linux-games", "20270102"),
        cache(5, "Linux-games", "20261231"),
        # Never touched.
        cache(7, "Linux-games", "20261230", ref="refs/pull/1/merge"),
        cache(8, "", "", key="cargo-downloads-v4-Linux-" + "a" * 64),
        cache(9, "", "", key="sccache-v2-Linux-games-unexpected"),
    ]

    def test_keeps_the_newest_archive_of_every_owner(self):
        self.assertCountEqual([c["id"] for c in prune.replaced(self.CACHES)], [1, 5])
        self.assertEqual(prune.replaced([]), [])

    def run_main(self, *args, fail=()):
        deleted = []

        def gh(*call):
            if "DELETE" not in call:
                half = len(self.CACHES) // 2
                return json.dumps([{"actions_caches": self.CACHES[:half]},
                                   {"actions_caches": self.CACHES[half:]}])
            number = int(call[-1].rsplit("/", 1)[1])
            if number in fail:
                raise subprocess.CalledProcessError(1, "gh")
            deleted.append(number)

        with mock.patch.object(prune, "gh", gh), contextlib.redirect_stdout(io.StringIO()):
            return prune.main(["--repo", "o/r", *args]), deleted

    def test_deletes_across_pages_and_reports_failures(self):
        self.assertEqual(self.run_main(), (0, [1, 5]))
        self.assertEqual(self.run_main("--dry-run"), (0, []))
        self.assertEqual(self.run_main(fail=[1]), (1, [5]))

    def test_key_format_matches_setup_rust(self):
        setup = (ROOT / ".github/actions/setup-rust/action.yml").read_text(encoding="utf-8")
        self.assertIn("key: sccache-v2-${{ runner.os }}-${{ steps.compile-cache.outputs.group }}-"
                      "${{ hashFiles('rust-toolchain.toml', 'Cargo.lock') }}-"
                      "${{ steps.compile-cache.outputs.day }}\n", setup)
        self.assertIn("date -u +%Y%m%d", setup)

    def test_only_the_cleanup_after_main_runs_may_delete_caches(self):
        folder = ROOT / ".github/workflows"
        texts = {path.name: path.read_text(encoding="utf-8") for path in folder.glob("*.yml")}
        self.assertEqual([name for name, text in texts.items() if "actions: write" in text],
                         ["cache-cleanup.yml"])
        cleanup = texts["cache-cleanup.yml"]
        self.assertEqual(re.findall(r"(?m)^  (\w+):$", cleanup.split("\non:\n", 1)[1].split("\n\n", 1)[0]),
                         ["workflow_run"])
        self.assertIn("branches: [main]", cleanup)
        self.assertIn("if: github.event.workflow_run.event != 'pull_request'", cleanup)
        watched = re.search(r"workflows: \[([^\]]+)\]", cleanup).group(1).split(", ")
        saving = [re.search(r"(?m)^name: (.+)$", text).group(1) for text in texts.values()
                  if "actions/save-compile-cache" in text]
        self.assertLessEqual(set(saving), set(watched))


if __name__ == "__main__":
    unittest.main()
