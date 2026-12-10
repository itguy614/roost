#!/usr/bin/env python3
"""Compare optimized macOS capture with the bounded live log journal."""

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
import subprocess
import tempfile
import time

SUBS = runpy.run_path(str(Path(__file__).with_name("benchmark-subscriptions.py")))
BENCH, FIXTURE, HELPERS = (SUBS[name] for name in ("BENCH", "FIXTURE", "HELPERS"))
ROOT = Path(__file__).resolve().parents[1]


def supervision(root, client, php):
    def project(name, count):
        app = root / name
        app.mkdir()
        (app / "artisan").write_text(f"log-{name}")
        (app / "scheduler-mode").write_text("log-quiet")
        project = FIXTURE["register"](client, app, [])
        for start in range(0, count, 16):
            client.request("worker.profile.create", {
                "project_id": project["id"], "name": str(start), "connection": "database",
                "options": {"instances": min(count - start, 16), "queues": ["critical", "default"],
                            "graceful_stop_seconds": 1},
            })
        client.request("project.start", {**project, "php": str(php)})
        return project

    noisy, quiet = project("noisy", 30), project("quiet", 1)
    client.request("scheduler.configure", {**quiet, "options": {"graceful_stop_seconds": 1}})
    client.request("scheduler.start", {**quiet, "php": str(php)})
    original = FIXTURE["ready"](lambda: identities(client, noisy, quiet))
    return noisy, quiet, original


def identities(client, noisy, quiet):
    workers = client.request("process.list", noisy) + client.request("process.list", quiet)
    scheduler = client.request("scheduler.status", quiet)["process"]
    if len(workers) != 31 or not scheduler:
        return None
    rows = [*workers, scheduler]
    if not all(row["state"] == "running" and row["identity"] for row in rows):
        return None
    return sorted((row["id"], row["identity"]["pid"], row["generation"], row["identity"])
                  for row in rows)


def journal_stats(log):
    lines = log.read_text().splitlines()
    summary = next((line for line in lines if "log journal stopped" in line), "")
    return {name: int(value) for name, value in re.findall(r"(\w+)=(\d+)", summary)}


def quiet_output(client, project, source):
    page = client.request("log.read", {
        "stream_version": 1, "scope": {"project_id": project["id"], "source": source},
        "position": {"kind": "recent"},
    })
    rows = [row for row in page["items"] if row["kind"] == "output"]
    assert any(row["text"] == "quiet fixture heartbeat" for row in rows), page
    return len(rows)


def trial(label, binary, seconds, root, php, accounting, vendor):
    root.mkdir()
    state, log, redis_socket = root / "state", root / "daemon.log", root / "redis.sock"
    with ExitStack() as cleanup:
        redis = subprocess.Popen(["redis-server", "--port", "0", "--unixsocket", str(redis_socket),
                                  "--unixsocketperm", "700", "--save", "", "--appendonly", "no"],
                                 cwd=root, stdout=subprocess.DEVNULL)
        cleanup.callback(SUBS["stop"], redis)
        FIXTURE["ready"](redis_socket.exists)
        subprocess.run(["redis-cli", "-s", str(redis_socket), "acl", "setuser", "roost_probe",
                        "on", ">fixture-password", "~queues:*", "-@all", "+llen", "+select"],
                       check=True, stdout=subprocess.DEVNULL)
        with log.open("w") as output:
            daemon = subprocess.Popen([binary, "--state-dir", state], stderr=output,
                                      env={**os.environ, "ROOST_FEED_DIAGNOSTICS": "1"})
        cleanup.callback(SUBS["stop"], daemon)
        client = FIXTURE["ready"](lambda: FIXTURE["connect"](state))
        cleanup.callback(client.close)
        assert ("log.subscribe" in client.capabilities) == (label != "baseline")
        noisy, quiet, original = supervision(root, client, php)
        projects = []
        if vendor:
            for index in range(8):
                app = root / f"probe-{index}"
                FIXTURE["app"](app, vendor, redis_socket)
                names = ["primary", *[f"q-{i:02}" for i in range(15)]]
                project = FIXTURE["register"](client, app, [
                    ("db", "database", names), ("redis", "redis", names),
                ])
                client.request("metrics.queue.configure", {**project, "enabled": True})
                projects.append(project)

            def ready():
                for project in projects:
                    queues = client.request("metrics.queue.current", project)["queues"]
                    if len(queues) != 32 or any(row["pending"]["state"] != "fresh" for row in queues):
                        return False
                return True

            try:
                FIXTURE["ready"](ready, 45)
            except AssertionError as error:
                states = Counter((row["pending"]["state"], row["pending"].get("reason"))
                                 for project in projects
                                 for row in client.request("metrics.queue.current", project)["queues"])
                raise AssertionError(f"queue fixture did not become fresh: {states}") from error
        # Warm the log journal to FIFO steady state before measuring each phase.
        time.sleep(4)
        offset = log.stat().st_size
        guardians = BENCH["guardian_pids"](daemon.pid)
        assert len(guardians) == 32
        children = [identity[1] for identity in original]

        def cpu():
            daemon_own, reaped, redis_own, guardian_own = BENCH["cpu_snapshot"](
                accounting, daemon.pid, redis.pid, guardians)
            worker_own = sum(own for own, _ in BENCH["cpu_tree"](accounting, children))
            return daemon_own, reaped, redis_own, guardian_own, worker_own

        frames, delivered, latencies, samples = Counter(), Counter(), [], []
        scope = {"project_id": noisy["id"], "source": "workers"}
        first = cpu()
        start = next_poll = next_blocker = time.monotonic()
        end = start + seconds
        stream = blocker = None
        buffered = b""
        try:
            if label == "active":
                stream = SUBS["subscribe"](state, "log", scope)
            while (now := time.monotonic()) < end:
                if now >= next_poll:
                    before = time.monotonic()
                    client.request("daemon.status")
                    latencies.append(1000 * (time.monotonic() - before))
                    before = time.monotonic()
                    assert identities(client, noisy, quiet) == original
                    latencies.append(1000 * (time.monotonic() - before))
                    samples.append(HELPERS["process_usage"](daemon.pid)[1])
                    next_poll += .4
                if label == "blocked" and now >= next_blocker and now + 5.5 < end:
                    if blocker:
                        blocker.close()
                    blocker = SUBS["subscribe"](state, "log", scope, latest=False)
                    blocker.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024)
                    next_blocker += 6.5
                readable, _, _ = select.select([stream.socket] if stream else [], [], [], .01)
                for sock in readable:
                    chunk = sock.recv(32768)
                    assert chunk
                    *lines, buffered = (buffered + chunk).split(b"\n")
                    assert len(buffered) <= 32768
                    for raw in lines:
                        assert len(raw) <= 32768
                        message = json.loads(raw)["params"]["message"]
                        assert message["kind"] != "terminal", message
                        frames[message["kind"]] += 1
                        delivered.update(row["kind"] for row in message.get("items", []))
        finally:
            for connection in (stream, blocker):
                if connection:
                    connection.close()
        elapsed = time.monotonic() - start
        cost = [100 * (after - before) / elapsed for before, after in zip(first, cpu())]
        assert identities(client, noisy, quiet) == original
        trace = SUBS["trace_stats"](log, offset)
        if label in ("baseline", "zero"):
            assert trace["queries"] == 0, trace
        if label == "blocked":
            assert trace["write_deadlines"] > 0, trace
        quiet_rows = {source: quiet_output(client, quiet, source) for source in ("workers", "scheduler")} if label != "baseline" else {}
        peak = max(samples) / 1024
    print(json.dumps(dict(
        phase=label, seconds=round(elapsed, 2), daemon_cpu=cost[0], probe_and_reaped_cpu=cost[1],
        redis_cpu=cost[2], guardian_cpu=cost[3], supervised_children_cpu=cost[4],
        combined_backend_cpu=sum(cost[:4]), peak_daemon_rss_mib=peak,
        ipc_ms=HELPERS["percentiles"](latencies), ipc_measurements=len(latencies),
        worker_and_scheduler_identities_unchanged=True, queue_probe_projects=len(projects),
        reader_frames=frames, delivered=delivered, quiet_output=quiet_rows,
        journal=journal_stats(log), **trace,
    )), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--laravel-vendor", type=Path)
    parser.add_argument("--seconds", type=int, default=30)
    parser.add_argument("--phase", action="append", choices=("baseline", "zero", "active", "blocked"),
                        help="measure selected phases in the supplied order")
    args = parser.parse_args()
    assert args.seconds >= 20
    with tempfile.TemporaryDirectory(prefix="r36-", dir="/private/tmp") as path:
        root = Path(path)
        source, accounting, php = root / "account.c", root / "account", root / "fixture-php"
        source.write_text(BENCH["ACCOUNTING"])
        subprocess.run(["cc", "-O2", source, "-o", accounting], check=True)
        BENCH["calibrate"](accounting)
        subprocess.run(["rustc", "--edition=2024", "-O",
                        ROOT / "crates/roost-daemon/tests/fixtures/queue_worker.rs", "-o", php], check=True)
        for phase in args.phase or ("baseline", "zero", "active", "blocked"):
            binary = args.baseline if phase == "baseline" else args.candidate
            trial(phase, binary.resolve(), args.seconds, root / phase, php, accounting,
                  args.laravel_vendor.resolve() if args.laravel_vendor else None)


if __name__ == "__main__":
    main()
