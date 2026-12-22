"""Run fresh loopback servers. Validate the JSON sequence on every connection."""

import argparse
from contextlib import contextmanager, ExitStack
import csv
import os
from pathlib import Path
import random
import select
import socket
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
RIFT = HERE.parents[1] / "target/release/rift"


@contextmanager
def server(command):
    with subprocess.Popen([*command, "127.0.0.1:0", "json"], stdout=subprocess.PIPE,
                          text=True, env=dict(os.environ, GOMAXPROCS="8")) as child:
        try:
            if not select.select([child.stdout], [], [], 10)[0]:
                raise TimeoutError("No server address")
            address = child.stdout.readline().strip()
            if not address.startswith("127.0.0.1:"):
                raise ValueError(f"Unexpected server address {address!r}")
            yield child, address
            if child.poll() is not None:
                raise RuntimeError("Server stopped during the benchmark")
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(5)
                except subprocess.TimeoutExpired:
                    child.kill()


def idle(command):
    # A response on each socket proves the server accepted it. Keep all sockets open.
    with server(command) as (child, address), ExitStack() as stack:
        for _ in range(256):
            conn = stack.enter_context(socket.create_connection(("127.0.0.1", int(address.split(":")[1])), 5))
            conn.sendall(b"GET /json HTTP/1.1\r\nHost: localhost\r\n\r\n")
            stream = stack.enter_context(conn.makefile("rb"))
            if stream.readline() != b"HTTP/1.1 200 OK\r\n":
                raise ValueError("Bad status")
            while (line := stream.readline()) != b"\r\n":
                if not line:
                    raise ValueError("Incomplete response")
            body = b'{"id":1,"ok":true}'
            if stream.read(len(body)) != body:
                raise ValueError("Bad first response")
        time.sleep(1)
        return 1024 * int(subprocess.check_output(["ps", "-o", "rss=", "-p", str(child.pid)]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--seconds", type=int, default=5)
    args = parser.parse_args()
    if min(args.seconds, args.runs) < 1:
        parser.error("Use positive durations and round counts")
    rng = random.Random(153)
    with tempfile.TemporaryDirectory() as tmp, args.output.open("x", newline="") as file:
        for name in ("load", "server"):
            subprocess.run(["go", "build", "-o", Path(tmp) / name, "./" + name],
                           cwd=HERE / "go", check=True, timeout=120)
        subprocess.run(["rustc", "--edition=2024", "-O", HERE / "rust/server.rs", "-o", Path(tmp) / "rust"],
                       check=True, timeout=120)
        builds = {"source": [RIFT, "run", "--tasks", "8", HERE / "rift/server.rift", "--"],
                  "go": [Path(tmp) / "server"], "rust": [Path(tmp) / "rust"]}
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(("round", "build", "seconds", "requests", "rps", "p50_us", "p95_us",
                         "p99_us", "p999_us", "idle_256_bytes", "listen_ms", "executable_bytes"))
        for trial in range(1, args.runs + 1):
            for key in rng.sample(list(builds), len(builds)):
                start = time.monotonic_ns()
                with server(builds[key]) as (_, address):
                    listen_ms = (time.monotonic_ns() - start) / 1e6
                    stats = subprocess.check_output(
                        [Path(tmp) / "load", "run", address, "64", str(args.seconds), "/json", "json"],
                        text=True, timeout=args.seconds + 15).split()
                if stats[::2] != ["requests", "rps", "p50", "p95", "p99", "p99.9"]:
                    raise ValueError(stats)
                rss = idle(builds[key])
                writer.writerow([trial, key, args.seconds, *[s.removesuffix("us") for s in stats[1::2]],
                                 rss, f"{listen_ms:.6f}", builds[key][0].stat().st_size])
                file.flush()
                print(trial, key, *stats, "idle bytes", rss, flush=True)


if __name__ == "__main__":
    main()
