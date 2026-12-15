"""Check sample validation and the comparison rules without timing any programs."""

import csv
from pathlib import Path
import sys
import tempfile
import unittest

from compare import EXPECTED, FIELDS, measure, regression_percent
from scorecard import counts, read_samples, summary, update


class ScorecardTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "samples.csv"
        self.rows = [["fib", i, key, i, 2 * i, 1000, EXPECTED["fib"]]
                     for key in ("rift", "rust") for i in range(1, 6)]

    def read(self, rows):
        with self.path.open("w", newline="") as file:
            writer = csv.writer(file)
            writer.writerow(FIELDS)
            writer.writerows(rows)
        return read_samples(self.path, {"fib": ["rift", "rust"]})

    def test_reads_complete_rounds_in_any_order(self):
        runs, data = self.read(self.rows[::-1])
        self.assertEqual(runs, 5)
        self.assertEqual(data["fib"]["rift"]["wall_ms"], [4, 6, 8])

    def test_rejects_incomplete_rounds_and_duplicates(self):
        for rows in (self.rows[:-1], self.rows + self.rows[:1], self.rows[1:5] + self.rows[6:]):
            with self.assertRaises(ValueError):
                self.read(rows)

    def test_rejects_bad_measurements_and_output(self):
        for index, bad in ((2, "unexpected"), (3, "nan"), (4, "inf"), (5, 0), (6, "wrong")):
            rows = [r.copy() for r in self.rows]
            rows[0][index] = bad
            with self.assertRaises(ValueError):
                self.read(rows)

    def test_preselected_variant_and_overlap_at_endpoint(self):
        fast, mid, near, slow = ({"cpu_ms": [n, n + 1, n + 2]} for n in (1, 4, 6, 9))
        data = {
            "one": {"rift": mid, "rust": fast, "rustTuned": slow},
            "two": {"rift": mid, "rust": near},
            "three": {"rift": mid, "rust": fast},
        }
        self.assertEqual(counts(data, "rift", "rust", "cpu_ms", True), (1, 1, 1))
        self.assertEqual(counts(data, "rift", "rust", "cpu_ms", False), (0, 1, 2))

    def test_summary_keeps_compiled_and_source_results_separate(self):
        fast, mid, slow = ({"cpu_ms": [n, n + 1, n + 2]} for n in (1, 4, 7))
        data = {"one": {"rift": fast, "source": slow, "rust": mid, "go": mid, "goTuned": fast}}
        result = summary(data, "cpu_ms")
        self.assertIn("Rift AOT vs Rust (1 lower, 0 close, 0 higher) and Go (0 lower, 1 close, 0 higher)", result)
        self.assertIn("`rift run` vs Rust (0 lower, 0 close, 1 higher) and Go (0 lower, 0 close, 1 higher)", result)

    def test_source_and_aot_use_their_own_baselines(self):
        samples = {"rift": [10] * 5, "baseline": [12] * 5, "source": [15] * 5, "sourceBaseline": [10] * 5}
        self.assertEqual(regression_percent(samples), 0)
        self.assertEqual(regression_percent(samples, "source", "sourceBaseline"), 50)

    def test_regression_requires_separation(self):
        base = [7, 8, 10, 12, 14]
        self.assertEqual(regression_percent({"baseline": base, "rift": [12] * 5}), 0)
        self.assertEqual(regression_percent({"baseline": base, "rift": [13] * 5}), 30)
        self.assertEqual(regression_percent({"baseline": base, "rift": [4] * 5}), 0)

    def test_measure_reads_redirected_input_for_each_round(self):
        self.path.write_bytes(b"sample\n")
        with self.path.open("rb") as source:
            for _ in range(2):
                source.seek(0)
                output, _, _, _ = measure(["/bin/cat"], stdin=source)
                self.assertEqual(output, b"sample")

    @unittest.skipUnless(sys.platform == "linux", "Linux exec memory accounting")
    def test_linux_peak_excludes_python_parent(self):
        buffer = bytearray(b"x" * (16 * 1024 * 1024))
        output, _, _, peak = measure(["/bin/echo", "ok"])
        self.assertEqual(output, b"ok")
        self.assertGreater(peak, 0)
        self.assertLess(peak, len(buffer))

    def test_check_never_rewrites_stale_data(self):
        update(self.path, "old", False)
        with self.assertRaises(SystemExit):
            update(self.path, "new", True)
        self.assertEqual(self.path.read_text(), "old")


if __name__ == "__main__":
    unittest.main()
