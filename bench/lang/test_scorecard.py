"""Check sample validation and the comparison rules without timing any programs."""

import csv
from fnmatch import fnmatchcase
from pathlib import Path
import re
import sys
import tempfile
import unittest

from compare import EXPECTED, FIELDS, measure, regression_percent
from run_suite import BUILD_INPUTS
from scorecard import (
    BATCH_REQUESTS, ROOT, SCRIPT_ROUNDS, STARTUP, counts, paired_sections, paired_table,
    read_samples, script_report, summary, update,
)


class ScorecardTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "samples.csv"
        self.rows = [["fib", i, key, i, 2 * i, 1000, EXPECTED["fib"]]
                     for key in ("rift", "rust") for i in range(1, 6)]

    def write(self, rows):
        with self.path.open("w", newline="") as file:
            writer = csv.writer(file)
            writer.writerow(FIELDS)
            writer.writerows(rows)

    def read(self, rows):
        self.write(rows)
        return read_samples(self.path, {"fib": ["rift", "rust"]})

    def test_reads_complete_rounds_in_any_order(self):
        runs, data = self.read(self.rows[::-1])
        self.assertEqual(runs, 5)
        self.assertEqual(data["fib"]["rift"]["wall_ms"], [4, 6, 8])

    def test_build_revision_includes_embedded_files(self):
        library = (ROOT / "src/lib.rs").read_text()
        files = re.findall(r'include_str!\("\.\./([^"]+)"\)', library)
        self.assertIn("packages/rift-std/std_time.rift", files)
        for name in files:
            self.assertTrue(any(fnmatchcase(name, pattern) for pattern in BUILD_INPUTS), name)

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

    def test_paired_report_uses_the_recorded_programs_and_rounds(self):
        rows = [["read", i, key, i * scale, i * 4, 1_000_000 * i, "answer"]
                for key, scale in (("baseline", 2), ("rift", 1)) for i in range(1, 7)]
        self.write(rows[::-1])
        table = paired_table(self.path, 6, "read")
        self.assertIn("| read | 7.000 | 3.500 | −50.0% | 14.000 | 14.000 | 3.50 | 3.50 |", table)
        with self.assertRaises(ValueError):
            paired_table(self.path, 6, "read missing")
        self.write([row for row in rows if row[1] < 6])
        with self.assertRaises(ValueError):
            paired_table(self.path, 6, "read")
        for index in (0, -1):
            changed = [row.copy() for row in rows]
            changed[index][-1] = "different"
            self.write(changed)
            with self.assertRaises(ValueError):
                paired_table(self.path, 6, "read")

    def test_paired_report_requires_markers(self):
        with self.assertRaisesRegex(ValueError, "table markers"):
            paired_sections("")

    def test_rounding_to_zero_removes_the_sign(self):
        for measured in (99.99, 100, 100.01):
            self.write([["read", i, key, cpu, 105, 1_000_000, "answer"]
                        for key, cpu in (("baseline", 100), ("rift", measured)) for i in range(1, 6)])
            self.assertIn("| 0.0% |", paired_table(self.path, 5, "read"))

    def test_script_report_checks_outputs_counts_and_rounds(self):
        folder = self.path.parent
        self.path = folder / "startup.csv"
        self.rows = [["greet", i, build, 3, 4, 5_000_000, "Hello, Ada!"]
                     for i in range(1, SCRIPT_ROUNDS + 1) for build in STARTUP]
        self.write(self.rows)
        batches = [[i, src, mode, BATCH_REQUESTS, ms]
                   for i in range(1, SCRIPT_ROUNDS + 1) for src in ("inline", "file")
                   for mode, ms in (("separate", 90), ("batch", 5))]

        def save(rows):
            with (folder / "batch.csv").open("w", newline="") as f:
                writer = csv.writer(f)
                writer.writerow(("round", "source", "mode", "requests", "elapsed_ms"))
                writer.writerows(rows)

        save(batches)
        table, overview, calls = script_report(folder)
        self.assertIn("90.000 | 5.000 | 94.4%", table)
        self.assertEqual(len(overview.splitlines()), 2)
        self.assertTrue(overview.endswith("\n"))
        self.assertIn("5.00 ms in one batch", overview)
        self.assertEqual(calls, {"requests": BATCH_REQUESTS, "batchMs": "5.00", "separateMs": "90.00"})
        for rows in (batches[:-4], batches + batches[:1]):
            save(rows)
            with self.assertRaises(ValueError):
                script_report(folder)
        for index, bad in [(3, BATCH_REQUESTS - 1), (4, "nan")]:
            changed = [row.copy() for row in batches]
            changed[0][index] = bad
            save(changed)
            with self.assertRaises(ValueError):
                script_report(folder)
        save(batches)
        self.rows[0][-1] = "Hello, someone else!"
        self.write(self.rows)
        with self.assertRaises(ValueError):
            script_report(folder)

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
