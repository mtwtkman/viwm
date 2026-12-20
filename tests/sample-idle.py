"""Parser/identity checks plus real /proc integration without a compositor."""

import json
from pathlib import Path
import runpy
import subprocess
import sys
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
            duplicate = subprocess.run(args + [str(sleeper.pid)], capture_output=True, check=False)
            self.assertNotEqual(duplicate.returncode, 0)
            self.assertIn(b"distinct, positive PIDs", duplicate.stderr)
        finally:
            sleeper.terminate()
            sleeper.wait()


if __name__ == "__main__":
    unittest.main()
