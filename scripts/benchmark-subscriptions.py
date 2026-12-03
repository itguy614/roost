#!/usr/bin/env python3
"""Measure durable feeds on the optimized macOS daemon using the queue benchmark fixtures."""

import argparse
from collections import Counter
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import runpy
import select
import socket
import sqlite3
import subprocess
import tempfile
import time

BENCH = runpy.run_path(str(Path(__file__).with_name("benchmark-queue-metrics.py")))
FIXTURE = BENCH["FIXTURE"]
HELPERS = BENCH["HELPERS"]

EVENTS = ("event", {})
PROCESS = ("metrics", {"kind": "process", "resolution": "raw"})
ROLLUP = ("metrics", {"kind": "process", "resolution": "5m"})
QUEUE = ("metrics", {"kind": "queue", "resolution": "raw"})
PHASES = ("zero", "ordinary", "saturated", "blocked")


def subscribe(state, family, scope, latest=True):
    client = HELPERS["Client"](state)
    # Decode the ACK with a bounded, non-prefetching reader. Subsequent reads
    # use select plus an explicit bounded buffer rather than Python read-ahead.
    client.stream.close()
    client.stream = client.socket.makefile("rwb", buffering=0)
    try:
        client.request(f"{family}.subscribe", {
            "stream_version": 1, "scope": scope,
            "position": {"kind": "latest" if latest else "retained"},
        })
        return client
    except BaseException:
        client.close()
        raise


def identities(client, project):
    workers = client.request("process.list", project)
    scheduler = client.request("scheduler.status", project)["process"]
    assert len(workers) == 31
    assert all(row["state"] == "running" and row["identity"] for row in [*workers, scheduler])
    return [(row["identity"], row["generation"]) for row in [*workers, scheduler]]


def seed_replay(state):
    # Use existing series in an isolated test database so an unread peer can
    # immediately fill its kernel buffer, independent of the live sample rate.
    with sqlite3.connect(state / "roost.sqlite3", timeout=5) as db:
        at = db.execute("SELECT max(observed_at) FROM process_metric_raw").fetchone()[0]
        db.execute("""WITH RECURSIVE rows(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM rows WHERE n<600)
            INSERT INTO process_metric_raw(series_id,observed_at,cpu_percent,rss_bytes)
            SELECT (SELECT min(id) FROM process_metric_series),?,11,1024 FROM rows""", (at,))


def trace_stats(log, offset):
    with log.open() as file:
        file.seek(offset)
        lines = file.readlines()
    closed = [line for line in lines if "feed session closed" in line]
    result = {key: sum(int(re.search(rf"{key}=(\d+)", line)[1]) for line in closed)
              for key in ("frames", "queries", "sequence_positions_scanned")}
    result.update(sessions=len(closed), write_deadlines=sum("kind=TimedOut" in line for line in lines),
                  warnings=[line.rstrip() for line in lines if re.search(r"\b(WARN|ERROR)\b", line)])
    return result


def trial(label, seconds, state, log, daemon, redis, accounting, launch, projects, client):
    log_offset = log.stat().st_size
    queue = {"project_id": projects[0]["id"]}
    project = {"project_id": launch["id"]}
    slots = BENCH["guardian_pids"](daemon.pid)
    original = identities(client, launch)
    families = {"zero": [], "ordinary": [(EVENTS, {}), (PROCESS, project)],
                "saturated": [(EVENTS, {}), (PROCESS, project), (QUEUE, queue), (ROLLUP, project)],
                "blocked": [(EVENTS, {}), (PROCESS, project), (QUEUE, queue)]}
    latencies, frames = [], Counter()
    own_start, children_start, redis_start, guardian_start = BENCH["cpu_snapshot"](accounting, daemon.pid, redis.pid, slots)
    start = time.monotonic()
    deadline = start + seconds
    next_poll = start
    next_blocker = start
    rss = []
    rejected = 0
    blocker = None
    with ExitStack() as cleanup:
        readers = []
        for (family, scope), extra in families[label]:
            stream = subscribe(state, family, {**scope, **extra})
            cleanup.callback(stream.close)
            readers.append(stream)
        buffers = {reader.socket: b"" for reader in readers}
        try:
            while (now := time.monotonic()) < deadline:
                if now >= next_poll:
                    for method, params in [
                        ("daemon.status", {}), ("process.list", launch),
                        ("scheduler.status", launch), ("metrics.queue.current", projects[0]),
                    ]:
                        before = time.monotonic()
                        client.request(method, params)
                        latencies.append(1000 * (time.monotonic() - before))
                    rss.append(HELPERS["process_usage"](daemon.pid)[1])
                    next_poll += .4
                if label == "blocked" and now >= next_blocker and now + 5.4 < deadline:
                    if blocker:
                        blocker.close()
                    blocker = subscribe(state, PROCESS[0], {**PROCESS[1], **project}, latest=False)
                    blocker.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024)
                    next_blocker += 6
                if label in ("saturated", "blocked") and rejected == 0 and now - start > 1:
                    try:
                        unexpected = subscribe(state, EVENTS[0], {})
                    except RuntimeError as error:
                        assert "subscription_limit" in str(error), error
                        rejected += 1
                    else:
                        unexpected.close()
                        raise AssertionError("fifth subscriber admitted")
                readable, _, _ = select.select([reader.socket for reader in readers], [], [], .01)
                for sock in readable:
                    chunk = sock.recv(65537)
                    assert chunk, "subscribed socket closed unexpectedly"
                    buffered = buffers[sock] + chunk
                    *lines, buffers[sock] = buffered.split(b"\n")
                    assert len(buffers[sock]) <= 65536
                    for raw in lines:
                        assert len(raw) <= 65536
                        message = json.loads(raw)["params"]["message"]
                        assert message["kind"] != "terminal", message
                        frames[message["kind"]] += 1
        finally:
            if blocker:
                blocker.close()
    elapsed = time.monotonic() - start
    own, children, redis_cpu, guardians = BENCH["cpu_snapshot"](accounting, daemon.pid, redis.pid, slots)
    assert identities(client, launch) == original
    time.sleep(.25)
    cost = [100 * (a - b) / elapsed for a, b in zip(
        (own, children, redis_cpu, guardians), (own_start, children_start, redis_start, guardian_start))]
    result = dict(phase=label, seconds=round(elapsed, 2), daemon_cpu=cost[0],
                  reaped_child_cpu=cost[1], redis_cpu=cost[2], guardian_cpu=cost[3],
                  combined_backend_cpu=sum(cost), peak_daemon_rss_mib=max(rss) / 1024,
                  ipc_requests=len(latencies), ipc_ms=HELPERS["percentiles"](latencies),
                  workers_unchanged=True, read_frames=dict(frames), admission_rejections=rejected,
                  **trace_stats(log, log_offset))
    if label == "blocked":
        assert result["write_deadlines"] > 0, result
    if label == "zero":
        assert result["queries"] == 0, result
    print(json.dumps(result), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--daemon", type=Path, required=True)
    parser.add_argument("--laravel-vendor", type=Path, required=True)
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--reverse", action="store_true", help="reverse phase order on a fresh daemon")
    args = parser.parse_args()
    assert args.seconds >= 20
    assert (args.laravel_vendor / "autoload.php").is_file()
    with tempfile.TemporaryDirectory(prefix="r34-bench-", dir="/private/tmp") as path, ExitStack() as cleanup:
        root = Path(path)
        source, accounting = root / "account.c", root / "account"
        source.write_text(BENCH["ACCOUNTING"])
        subprocess.run(["cc", "-O2", source, "-o", accounting], check=True)
        BENCH["calibrate"](accounting)
        state, log, redis_socket = root / "state", root / "daemon.log", root / "redis.sock"
        redis = subprocess.Popen(["redis-server", "--port", "0", "--unixsocket", str(redis_socket),
                                  "--unixsocketperm", "700", "--save", "", "--appendonly", "no"],
                                 cwd=root, stdout=subprocess.DEVNULL)
        cleanup.callback(stop, redis)
        FIXTURE["ready"](redis_socket.exists)
        subprocess.run(["redis-cli", "-s", str(redis_socket), "acl", "setuser", "roost_probe",
                        "on", ">fixture-password", "~queues:*", "-@all", "+llen", "+select"],
                       check=True, stdout=subprocess.DEVNULL)
        with log.open("w") as output:
            daemon = subprocess.Popen([args.daemon.resolve(), "--state-dir", state], stderr=output,
                                      env={**os.environ, "ROOST_FEED_DIAGNOSTICS": "1"})
        cleanup.callback(stop, daemon)
        client = FIXTURE["ready"](lambda: FIXTURE["connect"](state))
        cleanup.callback(client.close)
        launch, _ = FIXTURE["start_supervision"](root, client, workers=31)
        supervised = {"id": launch["id"]}
        projects = []
        for index in range(8):
            app = root / f"queue-{index}"
            FIXTURE["app"](app, args.laravel_vendor.resolve(), redis_socket)
            names = ["primary", *[f"q-{i:02}" for i in range(15)]]
            project = FIXTURE["register"](client, app, [("db", "database", names), ("redis", "redis", names)])
            client.request("metrics.queue.configure", {**project, "enabled": True})
            projects.append(project)
        def ready():
            for project in projects:
                queues = client.request("metrics.queue.current", project)["queues"]
                if len(queues) < 32 or not all(row["pending"]["state"] == "fresh" for row in queues):
                    return False
            return True

        FIXTURE["ready"](ready, 45)
        seed_replay(state)
        for phase in (reversed(PHASES) if args.reverse else PHASES):
            trial(phase, args.seconds, state, log, daemon, redis, accounting, supervised, projects, client)


def stop(process):
    process.terminate()
    process.wait(timeout=15)


if __name__ == "__main__":
    main()
