"""Parser/identity checks plus real /proc integration without a compositor."""

import json
from pathlib import Path
import runpy
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "contrib/sample-idle.py"
SAMPLER = runpy.run_path(str(SCRIPT))


class SampleIdleTest(unittest.TestCase):
    def test_stat_can_contain_spaces_and_closing_parens(self):
        data = (
            b"10 (tool ) name) R "
            + b" ".join(str(x).encode() for x in range(4, 23))
        )
        self.assertEqual(SAMPLER["parse_stat"](data), ("tool ) name", 22, 29, 33))

    def test_counters_and_process_identity(self):
        delta = SAMPLER["cpu_deltas"]
        initial = ("viwm", 10, 30, 40)
        self.assertEqual(delta(initial, ("viwm", 10, 40, 44)), (10, 4))
        with self.assertRaises(ValueError):
            delta(initial, ("viwm", 11, 40, 44))
        with self.assertRaises(ValueError):
            delta(initial, ("viwm", 10, 29, 44))

    def test_pss_breakdown_ignores_other_fields_and_keeps_missing_distinct_from_zero(self):
        parse = SAMPLER["parse_pss"]
        self.assertEqual(
            parse([
                "Pss:     35 kB",
                "Pss_Dirty: 35 kB",
                "Pss_Anon: 20 kB",
                "Pss_File: 15 kB",
                "Pss_Shmem: 0 kB",
            ]),
            dict(pss_kib=35, pss_anon_kib=20, pss_file_kib=15, pss_shmem_kib=0),
        )
        totals = SAMPLER["pss_totals"]([
            parse(["Pss: 20 kB", "Pss_Anon: 20 kB", "Pss_Shmem: 0 kB"]),
            parse(["Pss: 10 kB", "Pss_Anon: 4 kB", "Pss_File: 6 kB", "Pss_Shmem: 0 kB"]),
        ])
        self.assertEqual(
            totals,
            dict(total_pss_kib=30, total_pss_anon_kib=24,
                 total_pss_file_kib=None, total_pss_shmem_kib=0),
        )

    def test_pss_is_unavailable_when_process_identity_no_longer_matches(self):
        with TemporaryDirectory() as root:
            pid = Path(root) / "43"
            pid.mkdir()
            (pid / "stat").write_bytes(
                b"43 (test) R " + b" ".join(str(x).encode() for x in range(4, 23))
            )
            (pid / "smaps_rollup").write_text("Pss: 20 kB\nPss_Anon: 20 kB\n")
            self.assertEqual(SAMPLER["read_pss"](43, 22, Path(root))["pss_anon_kib"], 20)
            self.assertTrue(
                all(value is None for value in SAMPLER["read_pss"](43, 23, Path(root)).values())
            )

    def test_command_reads_live_proc_and_rejects_duplicate_pids(self):
        sleeper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(20)"])
        try:
            args = [sys.executable, str(SCRIPT), "--seconds", "1", "test", str(sleeper.pid)]
            report = json.loads(subprocess.check_output(args))
            self.assertGreaterEqual(report["elapsed_seconds"], 0.99)
            self.assertEqual(report["schema_version"], 1)
            self.assertEqual(report["processes"][0]["pid"], sleeper.pid)
            self.assertGreaterEqual(report["own_cpu_pct_one_core"], 0)
            self.assertGreater(report["ticks_per_second"], 0)
            for field in SAMPLER["PSS_FIELDS"].values():
                self.assertEqual(report["processes"][0][field], report[f"total_{field}"])
            duplicate = subprocess.run(args + [str(sleeper.pid)], capture_output=True, check=False)
            self.assertNotEqual(duplicate.returncode, 0)
            self.assertIn(b"distinct, positive PIDs", duplicate.stderr)
        finally:
            sleeper.terminate()
            sleeper.wait()


if __name__ == "__main__":
    unittest.main()
