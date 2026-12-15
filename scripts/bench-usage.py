#!/usr/bin/env python3
"""Compare two local UMSP executables on one synthetic daily ledger."""

import argparse
import json
import subprocess
import tempfile
from datetime import datetime, timedelta
from pathlib import Path


CLIENTS = 32
START = datetime(2025, 1, 1)


def write_ledger(path, rows):
    with path.open("w", encoding="utf-8") as ledger:
        for i in range(rows):
            ts = START + timedelta(days=i / rows)
            model = i // (CLIENTS * 4) % 8
            record = {
                "ts": ts.isoformat(timespec="milliseconds") + "Z",
                "request_id": f"req-{i:022d}",
                "client": f"client-{i % CLIENTS:02d}",
                "client_ip": "127.0.0.1",
                "protocol": ("chat", "responses", "messages")[i % 3],
                "provider": f"provider-{i // CLIENTS % 4}",
                "requested_model": f"model-{model}",
                "upstream_model": f"backend-{model}",
                "stream": i % 3 == 0,
                "status": 503 if i % 101 == 0 else 200,
                "prompt_tokens": 256 + i % 1024,
                "completion_tokens": i % 128,
                "cached_tokens": i % 64,
                "duration_ms": 50 + i % 2000,
                "bytes_in": 2048,
                "bytes_out": 1024,
            }
            ledger.write(json.dumps(record, separators=(",", ":")) + "\n")


def measure(binary, command, root, rows):
    stats = root / "time.txt"
    run = subprocess.run(
        [
            "/usr/bin/time", "-f", "%e %M", "-o", stats,
            binary, "usage", command, "--since", START.isoformat() + "Z", "--json",
        ],
        env={
            "HOME": str(root),
            "UMSP_STATE_DIR": str(root),
            "UMSP_CONFIG": str(root / "config.toml"),
            "UMSP_ENV_FILE": str(root / "env"),
            "TZ": "UTC",
        },
        cwd=root,
        check=True,
        stdout=subprocess.PIPE,
    )
    elapsed, peak = stats.read_text().split()
    result = json.loads(run.stdout)
    del result["until"]
    if command == "summary":
        count = result["requests"]
        clients = len(result["by_client"])
    else:
        count = sum(row["requests"] for row in result["rows"])
        clients = len(result["rows"])
    if not result["ok"] or count != rows or clients != min(rows, CLIENTS):
        raise SystemExit(f"{binary} usage {command}: unexpected totals")
    print(f"{command} {binary}: {elapsed} s, peak RSS {peak} KiB", flush=True)
    return json.dumps(result, sort_keys=True), int(peak)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--rows", type=int, default=10_000)
    args = parser.parse_args()
    if args.rows <= 0:
        parser.error("--rows must be positive")

    with tempfile.TemporaryDirectory(prefix="umsp-usage-") as work:
        root = Path(work).resolve()
        path = root / "logs" / f"{START.date()}.jsonl"
        path.parent.mkdir()
        write_ledger(path, args.rows)
        print(f"{args.rows} rows, {min(args.rows, CLIENTS)} clients, {path.stat().st_size} bytes")
        for command in ("summary", "by-client"):
            before, old_peak = measure(args.baseline.resolve(), command, root, args.rows)
            after, new_peak = measure(args.candidate.resolve(), command, root, args.rows)
            if before != after:
                raise SystemExit(f"{command}: JSON differs after excluding until")
            reduction = 100 * (1 - new_peak / old_peak)
            print(f"{command}: JSON matches excluding until, peak RSS reduction {reduction:.1f}%")


if __name__ == "__main__":
    main()
