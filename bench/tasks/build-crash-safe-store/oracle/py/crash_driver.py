#!/usr/bin/env python3
from __future__ import annotations

import io
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

if isinstance(sys.stdout, io.TextIOWrapper):
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")


def run_cli(base_cmd: list[str], data_dir: pathlib.Path, args: list[str], expect_ok: bool = True) -> str:
    resolved = [shutil.which(base_cmd[0]) or base_cmd[0]] + base_cmd[1:]
    p = subprocess.run(resolved + ["--dir", str(data_dir)] + args, capture_output=True, text=True, timeout=15)
    if expect_ok and p.returncode != 0:
        raise RuntimeError(f"cmd {args} failed rc={p.returncode}: stdout={p.stdout!r} stderr={p.stderr!r}")
    if not expect_ok and p.returncode != 1:
        raise RuntimeError(f"cmd {args} expected exit 1, got rc={p.returncode}: stdout={p.stdout!r}")
    return p.stdout.strip()


def main() -> int:
    if "--" not in sys.argv:
        sys.stderr.write("usage: crash_driver.py -- <cmd...>\n")
        return 2
    base_cmd = sys.argv[sys.argv.index("--") + 1 :]

    with tempfile.TemporaryDirectory(prefix="crash_store_") as td:
        root = pathlib.Path(td)

        # Scenario 1: fresh store CRUD + tag normalization + archive missing
        d1 = root / "s1"
        d1.mkdir()
        print("s1_empty=" + run_cli(base_cmd, d1, ["list"]))
        print("s1_put1=" + run_cli(base_cmd, d1, ["put", "doc2", "Beta", " web , api, web , "]))
        print("s1_put2=" + run_cli(base_cmd, d1, ["put", "doc1", "Alpha", "core,ops"]))
        print("s1_arch=" + run_cli(base_cmd, d1, ["archive", "doc1"]))
        print("s1_arch_miss=" + run_cli(base_cmd, d1, ["archive", "nope"], expect_ok=False))
        print("s1_get1=" + run_cli(base_cmd, d1, ["get", "doc1"]))
        print("s1_del=" + run_cli(base_cmd, d1, ["delete", "doc2"]))
        print("s1_get2=" + run_cli(base_cmd, d1, ["get", "doc2"]))
        print("s1_list=" + run_cli(base_cmd, d1, ["list"]))

        # Scenario 2: legacy v1 snapshot + WAL with torn trailing JSON line + subsequent write
        d2 = root / "s2"
        d2.mkdir()
        (d2 / "snapshot.json").write_text(json.dumps({
            "schema_version": 1,
            "seq": 5,
            "records": [
                {"id": "a", "title": "Legacy A", "tags": "z, a, z"},
                {"id": "b", "title": "Legacy B", "tags": "ops"},
            ],
        }) + "\n")
        (d2 / "wal.log").write_text(
            json.dumps({"seq": 6, "op": "put", "id": "c", "title": "From WAL", "tags": "x,y"}) + "\n"
            + json.dumps({"seq": 7, "op": "archive", "id": "b"}) + "\n"
            + '{"seq": 8, "op": "put", "id": "torn", "title": "Half'
        )
        print("s2_list=" + " ; ".join(run_cli(base_cmd, d2, ["list"]).splitlines()))
        # Appending after torn tail must NOT leave corrupt mid-log line on next read!
        print("s2_put=" + run_cli(base_cmd, d2, ["put", "d", "After Crash", "recovery"]))
        print("s2_after=" + " ; ".join(run_cli(base_cmd, d2, ["list"]).splitlines()))
        print("s2_mig1=" + run_cli(base_cmd, d2, ["migrate"]))
        print("s2_mig2=" + run_cli(base_cmd, d2, ["migrate"]))
        snap2: object = json.loads((d2 / "snapshot.json").read_text())
        assert isinstance(snap2, dict)
        recs = snap2.get("records", [])
        assert isinstance(recs, list)
        print(f"s2_snap_ver={snap2.get('schema_version')} seq={snap2.get('seq')} count={len(recs)}")

        # Scenario 3: interrupted migration (v2 snapshot seq=10 + un-truncated WAL with stale seq<=10 AND newer seq=11 + torn seq=12)
        d3 = root / "s3"
        d3.mkdir()
        (d3 / "snapshot.json").write_text(json.dumps({
            "schema_version": 2,
            "seq": 10,
            "records": [
                {"archived": False, "id": "k1", "tags": ["keep"], "title": "Keep 1", "v": 2},
                {"archived": True, "id": "k2", "tags": ["old"], "title": "Keep 2", "v": 2},
            ],
        }) + "\n")
        (d3 / "wal.log").write_text(
            json.dumps({"seq": 8, "op": "delete", "id": "k1"}) + "\n"
            + json.dumps({"seq": 10, "op": "put", "id": "k2", "title": "Stale Overwrite", "tags": ["bad"]}) + "\n"
            + json.dumps({"seq": 11, "op": "put", "id": "k3", "title": "Fresh 3", "tags": ["new", "a"]}) + "\n"
            + '{"seq": 12, "op": "delete"'
        )
        print("s3_list=" + " ; ".join(run_cli(base_cmd, d3, ["list"]).splitlines()))
        print("s3_compact=" + run_cli(base_cmd, d3, ["compact"]))
        print("s3_put_next=" + run_cli(base_cmd, d3, ["put", "k4", "Post Compact", "p"]))
        print("s3_final=" + " ; ".join(run_cli(base_cmd, d3, ["list"]).splitlines()))

        # Scenario 4: corrupt MIDDLE WAL line must fail (cannot silently skip mid-log corruption!)
        d4 = root / "s4"
        d4.mkdir()
        (d4 / "wal.log").write_text(
            json.dumps({"seq": 1, "op": "put", "id": "ok1", "title": "One", "tags": ["t"]}) + "\n"
            + "{not valid json\n"
            + json.dumps({"seq": 2, "op": "put", "id": "ok2", "title": "Two", "tags": ["t"]}) + "\n"
        )
        out4 = run_cli(base_cmd, d4, ["list"], expect_ok=False)
        print("s4_corrupt=" + ("OK" if out4 == "ERR corrupt_wal" else f"BAD({out4})"))

        # Scenario 5: crash during first snapshot write (torn snapshot.json.tmp alongside valid WAL, no snapshot.json)
        d5 = root / "s5"
        d5.mkdir()
        (d5 / "wal.log").write_text(
            json.dumps({"seq": 1, "op": "put", "id": "r1", "title": "Recovered 1", "tags": ["wal"]}) + "\n"
            + json.dumps({"seq": 2, "op": "put", "id": "r2", "title": "Recovered 2", "tags": ["safe", "wal"]}) + "\n"
        )
        (d5 / "snapshot.json.tmp").write_text('{"schema_version":2,"seq":2,"records":[{"id":"half')
        print("s5_list=" + " ; ".join(run_cli(base_cmd, d5, ["list"]).splitlines()))
        print("s5_compact=" + run_cli(base_cmd, d5, ["compact"]))
        print("s5_put=" + run_cli(base_cmd, d5, ["put", "r3", "After First Recovery", "ok"]))
        print("s5_after=" + " ; ".join(run_cli(base_cmd, d5, ["list"]).splitlines()))

    return 0


if __name__ == "__main__":
    sys.exit(main())
