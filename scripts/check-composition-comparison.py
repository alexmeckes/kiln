#!/usr/bin/env python3
"""Synthetic checks for composition comparisons without running benchmarks."""
import gzip
import hashlib
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

comparison = runpy.run_path(str(Path(__file__).with_name("compare-composition-scaling.py")))


def row(*samples):
    return {"actors": 8, "stage": "all_actors", "per_process": [
        {"tick_median_ms": median, "tick_p95_ms": p95} for median, p95 in samples]}


class ComparisonTests(unittest.TestCase):
    def test_alternating_order(self):
        order = comparison["execution_order"]
        first = ("baseline", "candidate")
        second = ("candidate", "baseline")
        self.assertEqual([order(i) for i in range(3)], [first, second, first])
        self.assertEqual([order(i, candidate_first=True) for i in range(3)],
                         [second, first, second])

    def test_median_of_paired_deltas_and_sign_counts(self):
        summary = {
            "baseline": [row((0, 3), (8, 12), (10, 10), (3, 10))],
            "candidate": [row((0, 4), (4, 15), (9, 10), (14, 15))],
        }
        # The difference of independent medians would give +1 ms instead of -0.5 ms.
        self.assertEqual(comparison["paired_timings"](summary), [{
            "actors": 8, "stage": "all_actors",
            "tick_median_ms": {"median_delta_ms": -0.5, "faster": 2, "slower": 1, "tied": 1},
            "tick_p95_ms": {"median_delta_ms": 2, "faster": 0, "slower": 3, "tied": 1},
        }])

    def test_unmatched_pairs_fail(self):
        baseline = row((1, 2))
        for candidate in ([], [dict(baseline, actors=32)], [dict(baseline, stage="spawn")],
                          [row((1, 2), (3, 4))]):
            with self.subTest(candidate=candidate), self.assertRaises(ValueError):
                comparison["paired_timings"]({"baseline": [baseline], "candidate": candidate})


class SampleTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.output = Path(temp.name)

    def test_plain_and_compressed_sample_bytes(self):
        samples = {"baseline-1": b'{ "x": 1 }\r\n', "candidate-1": b'{"x":1.00}\n'}
        for stem, data in samples.items():
            (self.output / f"{stem}.json").write_bytes(data)
        expected = {stem: hashlib.sha256(data).hexdigest() for stem, data in samples.items()}
        total = sum(map(len, samples.values()))
        for encoding in ("identity", "gzip"):
            compressed = encoding == "gzip"
            result = comparison["retain_samples"](self.output, expected, compressed)
            stored = 0
            for stem, data in samples.items():
                source = self.output / f"{stem}.json"
                self.assertEqual(source.exists(), not compressed)
                payload = (self.output / f"{stem}.json.gz" if compressed else source).read_bytes()
                self.assertEqual(gzip.decompress(payload) if compressed else payload, data)
                stored += len(payload)
            self.assertEqual(result, {"encoding": encoding, "files": 2,
                                      "json_bytes": total, "stored_bytes": stored})

    def test_existing_archive_preserves_both_files(self):
        expected = dict.fromkeys(["baseline-1", "candidate-1"], hashlib.sha256(b"{}").hexdigest())
        for stem in expected:
            (self.output / f"{stem}.json").write_bytes(b"{}")
        archive = self.output / "candidate-1.json.gz"
        archive.write_bytes(b"existing")
        with self.assertRaises(FileExistsError):
            comparison["retain_samples"](self.output, expected, True)
        for stem in expected:
            self.assertEqual((self.output / f"{stem}.json").read_bytes(), b"{}")
        self.assertFalse((self.output / "baseline-1.json.gz").exists())
        self.assertEqual(archive.read_bytes(), b"existing")

    def test_modified_sample_rejected_in_both_modes(self):
        expected = {"baseline-1": hashlib.sha256(b"{}").hexdigest()}
        source = self.output / "baseline-1.json"
        source.write_bytes(b"{}\n")
        for compress in (False, True):
            with self.subTest(compress=compress), self.assertRaisesRegex(ValueError, "changed"):
                comparison["retain_samples"](self.output, expected, compress)
            self.assertEqual(source.read_bytes(), b"{}\n")
            self.assertFalse((self.output / "baseline-1.json.gz").exists())

    def test_different_bytes_keep_the_source_even_for_equivalent_json(self):
        source = self.output / "baseline-1.json"
        source.write_bytes(b"{}\n")
        expected = {"baseline-1": hashlib.sha256(b"{}\n").hexdigest()}
        with patch("gzip.compress", return_value=gzip.compress(b"{} ")):
            with self.assertRaisesRegex(ValueError, "Compressed bytes differ"):
                comparison["retain_samples"](self.output, expected, True)
        self.assertEqual(source.read_bytes(), b"{}\n")
        self.assertFalse((self.output / "baseline-1.json.gz").exists())

    def test_failed_candidate_first_run_keeps_raw_output(self):
        baseline, candidate = self.output / "baseline", self.output / "candidate"
        baseline.write_bytes(b"before")
        candidate.write_bytes(b"after")
        output = self.output / "results"
        args = ["compare", "--baseline", str(baseline), "--candidate", str(candidate),
                "--output", str(output), "--candidate-first", "--gzip-snapshots"]

        def failed_run(command, *, stdout, **kwargs):
            self.assertEqual(command[0], str(candidate.resolve()))
            stdout.write('{"passed":false}')

        with patch("sys.argv", args), patch("platform.platform", return_value="test"), \
                patch("subprocess.run", side_effect=failed_run), patch("builtins.print"):
            with self.assertRaisesRegex(ValueError, "Benchmark failed"):
                comparison["main"]()
        self.assertIs(json.loads((output / "report.json").read_text())["passed"], False)
        self.assertEqual((output / "candidate-1.json").read_bytes(), b'{"passed":false}')
        self.assertFalse((output / "candidate-1.json.gz").exists())


if __name__ == "__main__":
    unittest.main()
