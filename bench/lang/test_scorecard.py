"""Check sample validation and the comparison rules without timing any programs."""

import csv
from contextlib import redirect_stdout
from fnmatch import fnmatchcase
import io
from pathlib import Path
import re
import sys
import tempfile
import unittest
from unittest.mock import patch

from compare import EXPECTED, FIELDS, measure, regression_percent
from contention import channel_rechecks, independent_channels, shared_buffered, sustained_channels
from logs import TOOLS, expected, megabyte
from run_suite import BUILD_INPUTS
from runtime_controls import programs as runtime_controls
import worker_scaling as scaling
from metal import measure as metal
from scorecard import (
    BATCH_REQUESTS, ROOT, SCRIPT_ROUNDS, STARTUP, application_section, http_section, channel_latency, counts, paired_sections, paired_table,
    log_report, paired_samples, read_samples, script_report, scaling_report, summary, update,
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

    def test_metal_comparison_checks_results_order_and_pair_counts(self):
        with (ROOT / "bench/lang/metal/default.csv").open() as f:
            header, *rows = csv.reader(f)

        def save(data):
            with self.path.open("w", newline="") as f:
                csv.writer(f).writerows([header, *data])

        save(rows[::-1])
        self.assertEqual(len(metal.samples(self.path)), len(metal.SIZES) * len(metal.PROGRAMS))
        save(rows[:-1])
        with self.assertRaises(ValueError):
            metal.samples(self.path)
        for field, value in [("round", "1"), ("answer", "-1"), ("rift_ns", "0"),
                             ("metal_ns", "-1"), ("first", "unknown")]:
            with self.subTest(field=field):
                bad = rows[0].copy()
                bad[header.index(field)] = value
                save([bad, *rows[1:]])
                with self.assertRaises(ValueError):
                    metal.samples(self.path)

    def test_linking_comparison_has_its_own_builds_and_short_inputs(self):
        path = ROOT / "bench/lang/metal/linking.csv"
        rows = metal.samples(path, metal.LINKING, metal.SHORT_SIZES)
        self.assertEqual(len(rows), len(metal.PROGRAMS) * 2)
        self.assertEqual({n for _, n, *_ in rows}, {0, 1280})
        with self.assertRaises(ValueError):
            metal.samples(path)
        table = metal.linking_table([("test", 0, 0.2, 0.15, 0)])
        self.assertIn("25.0%", table)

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
        table = paired_table(paired_samples(self.path, 6, "read"))
        self.assertIn("| read | 7.000 | 3.500 | −50.0% | 14.000 | 14.000 | 3.50 | 3.50 |", table)
        # Two builds can agree on the same wrong answer.
        with self.assertRaisesRegex(ValueError, "Bad output"):
            paired_samples(self.path, 6, "read", {"read": "correct"})
        with self.assertRaises(ValueError):
            paired_samples(self.path, 6, "read missing")
        self.write([row for row in rows if row[1] < 6])
        with self.assertRaises(ValueError):
            paired_samples(self.path, 6, "read")
        for index in (0, -1):
            changed = [row.copy() for row in rows]
            changed[index][-1] = "different"
            self.write(changed)
            with self.assertRaises(ValueError):
                paired_samples(self.path, 6, "read")

    def test_elapsed_change_uses_wall_time_and_marks_overlapping_quartiles(self):
        rows = [["read", i, key, 2, i + offset, 1000, "answer"]
                for key, offset in (("baseline", 0), ("rift", 1)) for i in range(1, 6)]
        self.write(rows)
        data = paired_samples(self.path, 5, "read")
        table = paired_table(data, show_elapsed_change=True)
        self.assertIn("| Elapsed change |", table)
        self.assertIn("| 3.000 | 4.000 | +33.3% (close) |", table)
        data["read"]["rift"]["wall_ms"] = (1, 1.5, 1.75)
        self.assertIn("| -50.0% |", paired_table(data, show_elapsed_change=True))

    def test_latency_checks_every_sample_and_converts_to_microseconds(self):
        rows = [[i, k, 40000, i*100, 2000, 5000, 6000] for i in range(1,10) for k in [0,64]]

        def report(samples):
            with self.path.open("w", newline="") as file:
                writer = csv.writer(file)
                writer.writerow("round slots messages p50_ns p95_ns p99_ns p999_ns".split())
                writer.writerows(samples)
            return channel_latency(self.path)

        self.assertIn("| 64 | 0.500 | 2.000 | 5.000 | 6.000 |", report(rows))
        for bad in [rows[:-1], rows[:-2], rows + [rows[0]]]:
            with self.assertRaises(ValueError):
                report(bad)
        for index, value in [(2, 39999), (3, 2001), (5, "NaN")]:
            bad = [row.copy() for row in rows]
            bad[0][index] = value
            with self.assertRaises(ValueError):
                report(bad)

    def test_worker_limits_use_elapsed_time_and_only_measured_rust_threads(self):
        rows = [[f"{case}-{workers}", i, build, 100, i * workers, 1000, answer]
                for case, workers, answer in scaling.cases()
                for build in scaling.builds(case, workers) for i in range(1, 10)]
        self.write(rows[::-1])
        table, times = scaling_report(self.path)
        self.assertEqual(len(rows), 900)
        self.assertEqual(times["compute"][0]["rust"], "5.00")
        self.assertEqual(times["shared-unbuffered"][1]["rift"], "10.00")
        self.assertIsNone(times["shared-unbuffered"][1]["rust"])
        self.assertEqual(times["shared-unbuffered"][3]["rust"], "40.00")
        self.assertIn("| 2 | 10.00 | 10.00 | 0.0% (close) | 10.00 | — |", table)
        for row in rows:
            if row[0] == "shared-buffered-2" and row[2] == "rift":
                row[4] *= 3
        self.write(rows)
        table, _ = scaling_report(self.path)
        self.assertIn("| 2 | 10.00 | 30.00 | +200.0% | 10.00 | — |", table)
        for invalid in (rows[:-1], [r for r in rows if r[1] < 9],
                        rows + [["shared-unbuffered-2", 1, "rust", 1, 1, 1, "1"]]):
            self.write(invalid)
            with self.assertRaises(ValueError):
                scaling_report(self.path)
        rows[0][-1] = "0"
        self.write(rows)
        with self.assertRaisesRegex(ValueError, "Bad output"):
            scaling_report(self.path)

    def test_channel_rechecks_use_the_same_work_as_the_scaling_run(self):
        from argparse import Namespace
        args = Namespace(baseline="old", rift="new")
        cases = list(shared_buffered())
        self.assertEqual([name for name, _, _ in cases], ["shared-buffered-2", "shared-buffered-4"])
        independent = list(channel_rechecks())
        self.assertEqual([name for name, _, _ in independent],
                         ["independent-unbuffered-16", "independent-buffered-1", "independent-buffered-28"])
        limits = list(independent_channels())
        self.assertEqual({name for name, _, _ in limits},
                         {f"{case}-{n}" for case, n, _ in scaling.cases() if case.startswith("independent-")})
        for name, inputs, answer in cases + independent + limits:
            case, limit = name.rsplit("-", 1)
            command = scaling.commands(case, int(limit), args, self.path.parent)["rift"]
            self.assertEqual(command, ["new", "run", "--native", "typed", *inputs])
            self.assertIn((case, int(limit), answer), scaling.cases())

    def test_runtime_controls_check_signed_arithmetic_and_queue_contents(self):
        cases = {name: expected for name, _, expected in runtime_controls()}
        self.assertEqual(int(cases["signed_division"]), 3260)
        self.assertEqual(int(cases["mailboxes"]), sum(range(50_000)))
        self.assertEqual(int(cases["queued"]), sum(range(1_048_576)))
        self.assertEqual(int(cases["float_queue"]), 1_048_576)
        self.assertEqual(int(cases["flags_queue"]), len(range(0, 1_048_576, 3)))

    def test_sustained_channels_scale_message_counts_and_keep_worker_limits(self):
        cases = list(sustained_channels())
        self.assertEqual(len(cases), 12)
        self.assertEqual({case for case, _, _ in cases},
                         {f"{group}-{mode}-{limit}" for group in ("shared", "independent")
                          for mode in ("buffered", "unbuffered") for limit in (4, 8, 28)})
        for name, inputs, answer in cases:
            case, workers = name.rsplit("-", 1)
            self.assertEqual(inputs[:2], ["--tasks", workers])
            self.assertEqual(inputs[3:], ["--", *case.split("-"), "sustained"])
            self.assertEqual(answer, "79999800000" if "unbuffered" in case else "7999998000000")

    def test_worker_regressions_check_elapsed_time_and_finish_all_cases(self):
        from argparse import Namespace
        args = Namespace(baseline="old", rift="new", runs=5, fail_regression=10)

        def measured(command, timeout):
            # CPU time goes down while elapsed time increases.
            cpu, wall = (5, 13) if command[0] == "new" else (10, 10)
            return b"answer", cpu, wall, 1000

        cases = [("shared-unbuffered", 2, "answer"), ("compute", 8, "answer")]
        output = io.StringIO()
        with patch.object(scaling, "cases", return_value=cases), patch("compare.measure", measured), \
                redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(SystemExit, "shared-unbuffered-2 .*compute-8"):
                scaling.run_cases(args, self.path.parent, csv.writer(output))
        rows = list(csv.reader(io.StringIO(output.getvalue())))
        self.assertEqual(len(rows), 5 * (3 + 4))
        self.assertTrue(all(row[3:5] == ["5.000000", "13.000000"] for row in rows if row[2] == "rift"))

    def test_log_input_and_report(self):
        from collections import Counter
        import json
        block = megabyte()
        self.assertEqual(len(block), 1024 * 1024)
        rows = [json.loads(line) for line in block.splitlines()]
        self.assertEqual(len(rows), 2048)
        counts = Counter(r["http"]["code"] for r in rows if r["level"] == "error")
        self.assertEqual([json.loads(line) for line in expected(1).splitlines()],
                         [dict(key=k, count=v) for k, v in counts.most_common()])
        samples = [["logs1024", i, tool, 500, 2000, 3_000_000, expected(1024)]
                   for i in range(1, 6) for tool in TOOLS]
        self.write(samples)
        table, times = log_report(self.path)
        self.assertIn("| jq | 0.500 | 2.000 | 512.0 | 3.00 |", table)
        self.assertEqual(times, dict.fromkeys(TOOLS, "2.00"))
        self.write(samples[:-1])
        with self.assertRaises(ValueError):
            log_report(self.path)
        samples[-1][-1] = expected(1)
        self.write(samples)
        with self.assertRaises(ValueError):
            log_report(self.path)

    def test_paired_report_requires_markers(self):
        with self.assertRaisesRegex(ValueError, "table markers"):
            paired_sections("")

    def test_rounding_to_zero_removes_the_sign(self):
        for measured in (99.99, 100, 100.01):
            self.write([["read", i, key, cpu, 105, 1_000_000, "answer"]
                        for key, cpu in (("baseline", 100), ("rift", measured)) for i in range(1, 6)])
            self.assertIn("| 0.0% |", paired_table(paired_samples(self.path, 5, "read")))

    def test_applications_reject_wrong_answers_and_missing_cache_data(self):
        source = ROOT / "bench/lang/applications.csv"
        with source.open(newline="") as file:
            rows = list(csv.DictReader(file))
        cached = next(r for r in rows if r["build"] == "cached" and r["round"] == "1")
        for key, value in [("answer_sha256", "0" * 64), ("first_ms", ""), ("cache_bytes", "0")]:
            with self.subTest(key=key), patch.dict(cached, {key: value}):
                with self.path.open("w", newline="") as file:
                    writer = csv.DictWriter(file, fieldnames=rows[0])
                    writer.writeheader()
                    writer.writerows(rows)
                with self.assertRaises(ValueError):
                    application_section(self.path)

    def test_http_needs_three_servers_and_valid_listen_times(self):
        source = (ROOT / "bench/net/results.csv").read_text().splitlines()
        self.path.write_text("\n".join(row for row in source if ",rust," not in row))
        with self.assertRaises(ValueError):
            http_section(self.path)
        cells = source[1].split(",")
        cells[source[0].split(",").index("listen_ms")] = "nan"
        source[1] = ",".join(cells)
        self.path.write_text("\n".join(source))
        with self.assertRaises(ValueError):
            http_section(self.path)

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
