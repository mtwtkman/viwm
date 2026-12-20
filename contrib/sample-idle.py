"""Sample selected Linux processes without a polling loop or root access."""

import argparse
import json
import os
from pathlib import Path
import time


def parse_stat(data):
    left, right = data.index(b"("), data.rindex(b")")
    fields = data[right + 1 :].split()  # starts at proc stat field 3 (state)
    return (
        os.fsdecode(data[left + 1 : right]),
        int(fields[19]),  # field 22: process start identity
        int(fields[11]) + int(fields[12]),  # fields 14-15: own CPU ticks
        int(fields[13]) + int(fields[14]),  # fields 16-17: reaped child ticks
    )


def snapshot(pids):
    start = time.monotonic_ns()
    stats = {pid: parse_stat((Path("/proc") / str(pid) / "stat").read_bytes()) for pid in pids}
    return (start + time.monotonic_ns()) // 2, stats


def read_pss(pid, identity):
    proc = Path("/proc") / str(pid)
    try:
        with (proc / "smaps_rollup").open() as file:
            pss = next((int(line.split()[1]) for line in file if line.startswith("Pss:")), None)
        if parse_stat((proc / "stat").read_bytes())[1] != identity:
            return None
        return pss
    except OSError:
        return None


def cpu_deltas(before, after):
    if before[:2] != after[:2] or after[2] < before[2] or after[3] < before[3]:
        raise ValueError("process identity changed or its counters went backwards")
    return after[2] - before[2], after[3] - before[3]


def measure(label, seconds, pids):
    hz = os.sysconf("SC_CLK_TCK")
    start, before = snapshot(pids)
    time.sleep(seconds)
    end, after = snapshot(pids)
    elapsed = (end - start) / 1e9

    def cpu_pct(ticks):
        return round(100 * ticks / hz / elapsed, 4)

    records = []
    for pid in pids:
        name, identity, _, _ = after[pid]
        try:
            own, reaped = cpu_deltas(before[pid], after[pid])
        except ValueError as error:
            raise ValueError(f"PID {pid}: {error}") from error
        records.append(
            dict(pid=pid, name=name, own_cpu_ticks=own, reaped_children_cpu_ticks=reaped,
                 pss_kib=read_pss(pid, identity))
        )

    total_own = sum(record["own_cpu_ticks"] for record in records)
    total_reaped = sum(record["reaped_children_cpu_ticks"] for record in records)
    pss = [record["pss_kib"] for record in records]
    return dict(
        schema_version=1,
        label=label,
        elapsed_seconds=round(elapsed, 6),
        ticks_per_second=hz,
        own_cpu_pct_one_core=cpu_pct(total_own),
        reaped_children_cpu_pct_one_core=cpu_pct(total_reaped),
        total_pss_kib=sum(pss) if None not in pss else None,
        processes=records,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=int, default=90, help="idle measurement window (default: 90)")
    parser.add_argument("label", help="session label for the JSON report")
    parser.add_argument("pids", metavar="PID", type=int, nargs="+")
    args = parser.parse_args()
    if not 1 <= args.seconds <= 1800:
        parser.error("--seconds must be between 1 and 1800")
    if min(args.pids) < 1 or len(set(args.pids)) != len(args.pids):
        parser.error("supply distinct, positive PIDs")
    try:
        report = measure(args.label, args.seconds, args.pids)
    except (OSError, ValueError) as error:
        parser.exit(1, f"Could not measure the session: {error}\n")
    print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main()
