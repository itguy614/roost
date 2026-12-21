#!/usr/bin/env python3
"""Bounded, fail-closed orchestration for disposable SMAppService probes."""

from __future__ import annotations

import argparse
import errno
import json
import os
import re
import shlex
import signal
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal


class HarnessError(RuntimeError):
    pass


UNREAPED_PROCESS_GROUPS: set[int] = set()
TEST_LABEL = re.compile(
    r"^dev\.roost\.m6\.(?P<kind>compare|realdaemon)\."
    r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
)


def handle_termination(signum: int, _frame) -> None:
    """Route signals through the same bounded finally/cleanup path as failures."""
    raise KeyboardInterrupt(f"received signal {signum}")


def install_signal_handlers() -> None:
    signal.signal(signal.SIGINT, handle_termination)
    signal.signal(signal.SIGTERM, handle_termination)


@dataclass
class CommandResult:
    argv: list[str]
    returncode: int | None
    stdout: str
    stderr: str
    timed_out: bool = False


@dataclass(frozen=True)
class ProcessObservation:
    state: Literal["present", "absent", "unknown"]
    identity: str | None = None
    reason: str | None = None
    command: str | None = None


def _write_capture(directory: Path, stem: str, result: CommandResult) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"{stem}.stdout").write_text(result.stdout, encoding="utf-8")
    (directory / f"{stem}.stderr").write_text(result.stderr, encoding="utf-8")


def _kill_group(process: subprocess.Popen[bytes], term_grace: float,
                reap_grace: float) -> tuple[str, str, bool]:
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        out, err = process.communicate(timeout=max(0.001, term_grace))
    except subprocess.TimeoutExpired:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        try:
            out, err = process.communicate(timeout=max(0.001, reap_grace))
        except subprocess.TimeoutExpired as error:
            # Do not start a second registration/cleanup controller while this
            # process group may still be executing. Preserve its PID and fail
            # closed; callers retain the disposable app and state for review.
            UNREAPED_PROCESS_GROUPS.add(process.pid)
            out = error.output or b""
            err = error.stderr or b""
            return out.decode(errors="replace"), err.decode(errors="replace"), False
    return out.decode(errors="replace"), err.decode(errors="replace"), process.poll() is not None


def run_bounded(argv: list[str], timeout: float, cwd: Path | None = None) -> CommandResult:
    """Run within a wall-clock budget that includes process-group teardown."""
    timeout = max(0.01, timeout)
    process = subprocess.Popen(
        argv,
        cwd=str(cwd) if cwd else None,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    # Reserve part of each command's budget for terminating and reaping it.
    # Thus a timed-out child cannot make the outer registration/cleanup budget
    # overrun by a second, hidden timeout interval.
    term_reserve = min(0.25, timeout * 0.15)
    reap_reserve = min(0.5, timeout * 0.25)
    command_budget = max(0.001, timeout - term_reserve - reap_reserve)
    try:
        out, err = process.communicate(timeout=command_budget)
        return CommandResult(argv, process.returncode, out.decode(errors="replace"), err.decode(errors="replace"))
    except subprocess.TimeoutExpired:
        out, err, _reaped = _kill_group(process, term_reserve, reap_reserve)
        return CommandResult(argv, process.returncode, out, err, timed_out=True)
    except BaseException:
        _kill_group(process, term_grace=0.2, reap_grace=0.5)
        raise


def controller_run(controller: Path, mode: str, plist_name: str, label: str, timeout: float,
                   artifacts: Path, stem: str) -> tuple[CommandResult, dict[str, Any] | None]:
    result = run_bounded([str(controller), mode, plist_name, label], timeout)
    _write_capture(artifacts, stem, result)
    if result.timed_out:
        raise HarnessError(f"controller {mode} exceeded {timeout:.1f}s; process group stopped")
    try:
        report = json.loads(result.stdout)
    except (json.JSONDecodeError, TypeError) as error:
        raise HarnessError(f"controller {mode} returned no valid JSON result (exit {result.returncode})") from error
    return result, report


def launchctl_state(label: str, timeout: float, artifacts: Path, stem: str) -> dict[str, Any]:
    domain = f"gui/{os.getuid()}/{label}"
    result = run_bounded(["/bin/launchctl", "print", domain], timeout)
    _write_capture(artifacts, stem, result)
    combined = result.stdout + result.stderr
    if result.timed_out:
        return {"state": "unknown", "reason": "launchctl-timeout", "output": combined}
    if result.returncode == 0:
        pid_match = re.search(r"^\s*pid\s*=\s*(\d+)\s*$", combined, re.MULTILINE)
        program_match = re.search(r"^\s*program identifier\s*=\s*(.*?)\s*\(mode:\s*\d+\)", combined, re.MULTILINE)
        if program_match is None:
            program_match = re.search(r"^\s*program\s*=\s*(.*?)\s*$", combined, re.MULTILINE)
        state_match = re.search(r"^\s*job state\s*=\s*(.*?)\s*$", combined, re.MULTILINE)
        if state_match is None:
            state_match = re.search(r"^\s*state\s*=\s*(running|not running)\s*$", combined, re.MULTILINE)
        return {
            "state": "present",
            "pid": int(pid_match.group(1)) if pid_match else None,
            "program": program_match.group(1).strip() if program_match else None,
            "jobState": state_match.group(1) if state_match else None,
            "output": combined,
        }
    absent = result.returncode == 113 and f'Could not find service "{label}"' in combined
    if absent:
        return {"state": "absent", "output": combined}
    return {"state": "unknown", "reason": f"launchctl-exit-{result.returncode}", "output": combined}


def process_exists_without_signaling(pid: int) -> bool | None:
    """Return True/False, or None when permission/error leaves existence unknown."""
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return None
    except OSError as error:
        if error.errno == errno.ESRCH:
            return False
        return None


def classify_process_probe(returncode: int | None, stdout: str, timed_out: bool,
                           exists: bool | None) -> ProcessObservation:
    if not timed_out and returncode == 0 and stdout.strip():
        fields = stdout.split(maxsplit=5)
        if len(fields) >= 5:
            return ProcessObservation("present", " ".join(fields[:5]), command=fields[5] if len(fields) > 5 else None)
        return ProcessObservation("unknown", reason="ps-returned-malformed-identity")
    if exists is False:
        return ProcessObservation("absent", reason="pid-does-not-exist")
    return ProcessObservation("unknown", reason="process-inspection-failed-or-inconclusive")


def process_identity(pid: int, timeout: float, artifacts: Path, stem: str) -> ProcessObservation:
    if pid <= 0:
        return ProcessObservation("unknown", reason="invalid-pid")
    result = run_bounded(["/bin/ps", "-p", str(pid), "-o", "lstart=", "-o", "command="], timeout)
    _write_capture(artifacts, stem, result)
    exists = process_exists_without_signaling(pid)
    return classify_process_probe(result.returncode, result.stdout, result.timed_out, exists)


def wait_for(predicate, timeout: float, interval: float = 0.1):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = predicate()
        if last:
            return last
        time.sleep(min(interval, max(0.0, deadline - time.monotonic())))
    return None


def assert_registration(report: dict[str, Any]) -> None:
    if report.get("operation") != "register" or report.get("registerReturned") is not True:
        raise HarnessError("registration did not return successfully")
    if report.get("status") != "enabled":
        raise HarnessError(f"registration status was {report.get('status')!r}, not enabled")


def assert_unregistration(report: dict[str, Any]) -> None:
    if report.get("operation") != "unregister" or report.get("unregisterReturned") is not True:
        raise HarnessError("unregister did not return successfully")
    if report.get("status") not in ("notRegistered", "notFound"):
        raise HarnessError(f"registration remains in status {report.get('status')!r}")


def assert_completed_unregistration(report: dict[str, Any]) -> None:
    assert_unregistration(report)
    if report.get("status") != "notRegistered":
        raise HarnessError(f"successful test registration did not finish notRegistered: {report}")


def assert_expected_job(job: dict[str, Any], expected_program: str) -> int:
    if job.get("state") != "present" or job.get("jobState") != "running":
        raise HarnessError(f"exact-label job is not observed running: {job}")
    if not isinstance(job.get("pid"), int) or job["pid"] <= 0:
        raise HarnessError("running exact-label job has no reported PID")
    program = job.get("program")
    if program != expected_program:
        raise HarnessError(f"launchd selected unexpected program {program!r}; expected {expected_program!r}")
    return job["pid"]


def require_job_absent(label: str, timeout: float, artifacts: Path, stem: str) -> None:
    deadline = time.monotonic() + timeout
    last: dict[str, Any] = {}
    while time.monotonic() < deadline:
        call_budget = min(1.0, max(0.001, deadline - time.monotonic()))
        last = launchctl_state(label, call_budget, artifacts, stem)
        if last.get("state") == "absent":
            return
        time.sleep(min(0.1, max(0.0, deadline - time.monotonic())))
    raise HarnessError(f"could not confirm exact-label job absence: {last}")


def unregister_exact_test_label(controller: Path, plist_name: str, label: str,
                                timeout: float, artifacts: Path, stem: str) -> bool:
    """Remove only this script's unique registration and report both states."""
    try:
        result, report = controller_run(controller, "unregister", plist_name, label,
                                        timeout, artifacts, f"{stem}-controller")
        if result.returncode != 0 or report is None:
            return False
        assert_unregistration(report)
        require_job_absent(label, timeout, artifacts, f"{stem}-launchctl")
        return True
    except (HarnessError, OSError):
        return False


def bootout_exact_test_label(label: str, timeout: float, artifacts: Path, stem: str) -> bool:
    state = launchctl_state(label, min(timeout, 1.0), artifacts, f"{stem}-before")
    if state.get("state") == "absent":
        return True
    if state.get("state") != "present":
        return False
    result = run_bounded(["/bin/launchctl", "bootout", f"gui/{os.getuid()}/{label}"], timeout)
    _write_capture(artifacts, f"{stem}-bootout", result)
    if result.timed_out:
        return False
    try:
        require_job_absent(label, timeout, artifacts, f"{stem}-after")
        return True
    except (HarnessError, OSError):
        return False


def process_is_stopped(before: ProcessObservation, current: ProcessObservation) -> bool:
    if current.state == "absent":
        return True
    if current.state == "unknown":
        return False
    if before.state == "present":
        # Command text is retained for diagnostics but can change after exec in
        # the same process. Start time is the process-instance identity; if it
        # is unchanged, we cannot claim that the original PID has exited.
        return current.identity != before.identity
    return False


def verify_pid_stopped(pid: int | None, before: ProcessObservation | None, timeout: float,
                       artifacts: Path, stem: str) -> bool:
    if pid is None or before is None:
        return True
    if before.state == "unknown":
        return False
    last = None

    def stopped():
        nonlocal last
        last = process_identity(pid, min(timeout, 1.0), artifacts, stem)
        # A different start-time/command identity proves PID reuse, not that the
        # original process is still alive. Unknown inspection never proves stop.
        return process_is_stopped(before, last)

    return bool(wait_for(stopped, timeout))


def parse_cli_status(cli: Path, state_dir: Path, timeout: float,
                     artifacts: Path, stem: str) -> dict[str, Any]:
    result = run_bounded([str(cli), "--state-dir", str(state_dir), "daemon", "status"], timeout)
    _write_capture(artifacts, stem, result)
    if result.timed_out:
        raise HarnessError("CLI status timed out")
    if result.returncode != 0:
        raise HarnessError(f"CLI status failed (exit {result.returncode}): {result.stderr.strip()}")
    try:
        value = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise HarnessError("CLI status did not return JSON") from error
    if not isinstance(value, dict) or value.get("protocol_version") != 1 or not isinstance(value.get("pid"), int):
        raise HarnessError(f"CLI status response had unexpected shape: {value}")
    return value


def assert_ipc_refused(cli: Path, state_dir: Path, timeout: float,
                       artifacts: Path, stem: str) -> None:
    result = run_bounded([str(cli), "--state-dir", str(state_dir), "daemon", "status"], timeout)
    _write_capture(artifacts, stem, result)
    if result.timed_out:
        raise HarnessError("post-unregister CLI status timed out; IPC teardown is uncertain")
    combined = result.stdout + result.stderr
    expected_error = "cannot reach the Roost daemon at" in combined and (
        "Connection refused" in combined or "No such file or directory" in combined
    )
    socket_absent = not (state_dir / "roost.sock").exists()
    if result.returncode == 0 or not expected_error or not socket_absent:
        raise HarnessError("post-unregister CLI failure was not a confirmed unavailable IPC endpoint")


def cleanup_failure(controller: Path, plist_name: str, label: str,
                    pids: dict[int, ProcessObservation], scratch: Path,
                    observation_uncertain: bool = False,
                    total_timeout: float = 14.0) -> bool:
    """Bounded best-effort cleanup; retain artifacts unless every check passes."""
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    if UNREAPED_PROCESS_GROUPS:
        # A prior controller may still be executing, so another Service
        # Management controller could race it. Retain state and instruct manual
        # inspection instead of issuing a competing operation.
        return False
    deadline = time.monotonic() + total_timeout

    # Capture an exact-label PID before unregister/bootout in case the failure
    # happened after register committed but before the test observed readiness.
    try:
        before = launchctl_state(label, min(1.0, max(0.01, deadline - time.monotonic())),
                                 scratch, "failure-cleanup-initial-job")
        if before.get("state") == "present":
            pid = before.get("pid")
            if isinstance(pid, int):
                observation = process_identity(pid, min(1.0, max(0.01, deadline - time.monotonic())),
                                               scratch, f"failure-cleanup-initial-pid-{pid}")
                pids.setdefault(pid, observation)
                if observation.state == "unknown":
                    observation_uncertain = True
            else:
                observation_uncertain = True
        elif before.get("state") == "unknown":
            observation_uncertain = True
    except (HarnessError, OSError):
        observation_uncertain = True

    def remaining() -> float:
        value = min(4.0, deadline - time.monotonic())
        if value <= 0:
            raise HarnessError("cleanup deadline expired")
        return value

    try:
        unregistered = unregister_exact_test_label(controller, plist_name, label,
                                                    remaining(), scratch, "failure-cleanup")
    except HarnessError:
        unregistered = False
    if UNREAPED_PROCESS_GROUPS:
        return False
    try:
        job_stopped = bootout_exact_test_label(label, remaining(), scratch, "failure-cleanup")
    except HarnessError:
        job_stopped = False
    if UNREAPED_PROCESS_GROUPS:
        return False
    pid_stopped = True
    for pid, identity in pids.items():
        try:
            pid_stopped = verify_pid_stopped(pid, identity, remaining(), scratch,
                                              f"failure-cleanup-pid-{pid}") and pid_stopped
        except HarnessError:
            pid_stopped = False
    status_clean = False
    if time.monotonic() < deadline:
        try:
            result, report = controller_run(controller, "status", plist_name, label,
                                            remaining(), scratch, "failure-cleanup-final-status")
            status_clean = result.returncode == 0 and report is not None and report.get("status") in (
                "notRegistered", "notFound"
            )
        except (HarnessError, OSError):
            status_clean = False
    return unregistered and job_stopped and pid_stopped and status_clean and not observation_uncertain


def print_manual_cleanup(app: Path, controller: Path, plist_name: str,
                         label: str, state_root: Path) -> None:
    print(f"MANUAL CLEANUP REQUIRED for test label {label}; artifacts and state retained at {app.parent} and {state_root}", file=sys.stderr)
    if UNREAPED_PROCESS_GROUPS:
        print(f"Wait for or terminate these unreaped harness process-group leaders before any Service Management cleanup: {sorted(UNREAPED_PROCESS_GROUPS)}", file=sys.stderr)
    print(f"If its status is enabled/requiresApproval, run {shlex.quote(str(controller))} unregister {shlex.quote(plist_name)} {shlex.quote(label)}.", file=sys.stderr)
    print(f"Then verify launchctl print gui/{os.getuid()}/{label} reports service absence and confirm the exact daemon PID is stopped before deleting state.", file=sys.stderr)


def write_summary(path: Path, data: dict[str, Any]) -> None:
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def validate_owned_temp_root(path: Path, prefix: str, label: str, parent: Path) -> Path:
    if path.is_symlink():
        raise HarnessError(f"refusing symlinked temporary root: {path}")
    resolved = path.resolve(strict=True)
    if not resolved.is_dir() or resolved.parent != parent.resolve(strict=True):
        raise HarnessError(f"temporary root is outside the expected parent: {path}")
    if re.fullmatch(re.escape(prefix) + r"[A-Za-z0-9]{6}", resolved.name) is None:
        raise HarnessError(f"temporary root does not have the wrapper-owned name: {resolved}")
    owner = resolved / ".m6-spike-owner"
    if owner.is_symlink() or not owner.is_file() or owner.read_text(encoding="utf-8") != label + "\n":
        raise HarnessError(f"temporary root lacks the exact wrapper ownership marker: {resolved}")
    return resolved


def validate_owned_child(root: Path, relative: str, supplied: Path,
                         must_exist: bool) -> Path:
    parts = Path(relative).parts
    candidate = root
    for part in parts:
        candidate = candidate / part
        if candidate.is_symlink():
            raise HarnessError(f"refusing symlink within disposable bundle: {candidate}")
    resolved = candidate.resolve(strict=must_exist)
    if supplied.is_symlink():
        raise HarnessError(f"refusing symlinked disposable path: {supplied}")
    actual = supplied.resolve(strict=must_exist)
    if actual != resolved:
        raise HarnessError(f"path is not the expected disposable child: {supplied}")
    return resolved


def validate_invocation(args: argparse.Namespace) -> None:
    """Reject caller-selected labels/paths before Service Management or deletion."""
    match = TEST_LABEL.fullmatch(args.label)
    if match is None or (args.command != "self-test" and args.plist_name != args.label + ".plist"):
        raise HarnessError("refusing non-test Service Management label or plist name")
    command = args.command
    kind = "compare" if command == "compare" else "realdaemon" if command == "actual" else match.group("kind")
    if match.group("kind") != kind:
        raise HarnessError("test label kind does not match the requested harness command")

    temp_parent = Path(tempfile.gettempdir()).resolve(strict=True)
    if command == "self-test":
        artifacts = Path(args.artifacts)
        scratch = artifacts.parent
        scratch_prefix = "roost m6 sm compare." if kind == "compare" else "roost m6 real daemon sm."
        scratch = validate_owned_temp_root(scratch, scratch_prefix, args.label, temp_parent)
        expected_artifacts = validate_owned_child(scratch, "harness-self-test", artifacts, False)
        args.artifacts = str(expected_artifacts)
        return

    scratch_prefix = "roost m6 sm compare." if command == "compare" else "roost m6 real daemon sm."
    scratch = validate_owned_temp_root(Path(args.artifacts), scratch_prefix, args.label, temp_parent)
    app_name = "SM Comparison Probe.app" if command == "compare" else "Roost Disposable Service Test.app"
    app = validate_owned_child(scratch, app_name, Path(args.app), True)
    controller_name = "Contents/MacOS/Controller" if command == "compare" else "Contents/MacOS/roost-desktop"
    controller = validate_owned_child(app, controller_name, Path(args.controller), True)
    state_prefix = "roostm6compare." if command == "compare" else "roostm6."
    state_root = validate_owned_temp_root(Path(args.state_root), state_prefix, args.label, Path("/tmp"))
    launch_agent_relative = f"Contents/Library/LaunchAgents/{args.plist_name}"
    plist_path = app / launch_agent_relative
    if command == "compare":
        validate_owned_child(app, launch_agent_relative, Path(args.plist_path), False)
        probe = validate_owned_child(app, "Contents/Helpers/m6-probe-agent", Path(args.probe_binary), True)
        marker = validate_owned_child(scratch, "probe marker.txt", Path(args.marker), False)
        if Path(args.absolute_program).is_symlink() or Path(args.absolute_program).resolve(strict=True) != probe:
            raise HarnessError("absolute Program must identify the owned probe executable")
        if args.bundle_program != "Contents/Helpers/m6-probe-agent":
            raise HarnessError("BundleProgram must identify the owned probe executable")
        args.probe_binary = str(probe)
        args.marker = str(marker)
        args.plist_path = str(plist_path)
        args.absolute_program = str(probe)
    else:
        cli = validate_owned_child(app, "Contents/Helpers/roost", Path(args.cli), True)
        validate_owned_child(app, launch_agent_relative, plist_path, True)
        validate_owned_child(app, "Contents/Helpers/roost-daemon",
                             app / "Contents/Helpers/roost-daemon", True)
        if args.expected_program != "Contents/Helpers/roost-daemon":
            raise HarnessError("expected daemon program must remain bundle-relative")
        args.cli = str(cli)
    args.artifacts = str(scratch)
    args.app = str(app)
    args.controller = str(controller)
    args.state_root = str(state_root)


def remove_owned_temp_root(path: Path, prefix: str, label: str, parent: Path) -> None:
    import shutil
    root = validate_owned_temp_root(path, prefix, label, parent)
    shutil.rmtree(root)


def remove_owned_app(scratch: Path, prefix: str, label: str, app_name: str) -> None:
    import shutil
    root = validate_owned_temp_root(scratch, prefix, label, Path(tempfile.gettempdir()))
    app = validate_owned_child(root, app_name, root / app_name, True)
    shutil.rmtree(app)


def prepare_compare_variant(args: argparse.Namespace, mode: str, timeout: float,
                            artifacts: Path) -> str:
    path = Path(args.plist_path)
    binary = Path(args.probe_binary)
    if mode not in ("Program", "BundleProgram") or not binary.is_file():
        raise HarnessError("invalid comparison mode or missing disposable probe binary")
    plist: dict[str, Any] = {
        "Label": args.label,
        "ProgramArguments": ["m6-probe-agent", str(Path(args.marker))],
        "RunAtLoad": True,
        "StandardOutPath": str(artifacts / "probe.stdout.log"),
        "StandardErrorPath": str(artifacts / "probe.stderr.log"),
    }
    if mode == "Program":
        plist["Program"] = str(binary)
    else:
        plist["BundleProgram"] = args.bundle_program
    path.parent.mkdir(parents=True, exist_ok=True)
    import plistlib
    with path.open("wb") as handle:
        plistlib.dump(plist, handle, fmt=plistlib.FMT_XML, sort_keys=True)
    sign = run_bounded(["/usr/bin/codesign", "--force", "--sign", "-", str(args.app)], timeout)
    _write_capture(artifacts, f"{mode.lower()}-codesign", sign)
    if sign.timed_out or sign.returncode != 0:
        raise HarnessError(f"could not ad-hoc reseal comparison app for {mode}")
    verify = run_bounded(["/usr/bin/codesign", "--verify", "--strict", "--deep", str(args.app)], timeout)
    _write_capture(artifacts, f"{mode.lower()}-codesign-verify", verify)
    if verify.timed_out or verify.returncode != 0:
        raise HarnessError(f"comparison app signature did not validate for {mode}")
    # launchctl reports Program as an absolute path, but BundleProgram as its
    # bundle-relative program identifier. Both still point to this binary.
    return str(binary) if mode == "Program" else args.bundle_program


def run_self_test(artifacts: Path, label: str) -> None:
    artifacts.mkdir(parents=True, exist_ok=True)
    stalled = run_bounded([sys.executable, "-c", "import time; time.sleep(60)"], 0.25)
    _write_capture(artifacts, "self-test-stall", stalled)
    if not stalled.timed_out or stalled.returncode == 0:
        raise HarnessError("stalled disposable controller fixture did not time out and fail")

    # This failed registration fixture is data only: no ServiceManagement
    # register call is made and no service is created.
    report = {"operation": "register", "registerReturned": False,
              "status": "requiresApproval", "errorType": "FixtureApprovalRequired"}
    write_summary(artifacts / "self-test-registration-failure.json", report)
    try:
        assert_registration(report)
    except HarnessError:
        pass
    else:
        raise HarnessError("requiresApproval fixture was incorrectly accepted as successful registration")

    summary = {
        "stalledController": "timed-out-and-process-group-reaped",
        "failedRegistrationFixture": "requiresApproval-rejected-without-ServiceManagement-register-call",
        "failedRegistrationCleanup": "not-applicable-no-registration-or-job-created",
        "realServiceCreated": False,
    }
    write_summary(artifacts / "self-test.json", summary)
    print(json.dumps(summary, sort_keys=True))


def exercise_registered_failure_cleanup(args: argparse.Namespace, scratch: Path,
                                        remain) -> dict[str, Any]:
    """Inject a post-launch test failure and prove exact disposable cleanup."""
    expected_program = prepare_compare_variant(args, "Program", remain(4.0), scratch)
    pids: dict[int, ProcessObservation] = {}
    uncertain = False
    failure: str | None = None
    register_report: dict[str, Any] | None = None
    marker_pid: int | None = None
    identity: str | None = None
    try:
        result, register_report = controller_run(Path(args.controller), "register", args.plist_name,
                                                 args.label, remain(args.controller_timeout), scratch,
                                                 "injected-failure-register")
        if result.returncode != 0 or register_report is None:
            raise HarnessError("injected failure cleanup trial could not register")
        assert_registration(register_report)
        start_deadline = time.monotonic() + remain(args.start_timeout)
        observed = False
        while time.monotonic() < start_deadline:
            job = launchctl_state(args.label, min(1.0, max(0.001, start_deadline-time.monotonic())),
                                  scratch, "injected-failure-launchctl-live")
            if job.get("state") == "present" and isinstance(job.get("pid"), int):
                pid = job["pid"]
                identity = process_identity(pid, 1.0, scratch, "injected-failure-pid-before")
                pids[pid] = identity
                if identity.state != "present":
                    uncertain = True
                if job.get("jobState") == "running" and job.get("program") == expected_program:
                    try:
                        marker_pid = int(Path(args.marker).read_text(encoding="utf-8").strip())
                    except (OSError, ValueError):
                        marker_pid = None
                    observed = marker_pid == pid and identity.state == "present"
                    if observed:
                        break
            elif job.get("state") == "unknown":
                raise HarnessError(f"injected failure cleanup saw uncertain launchd state: {job}")
            elif job.get("state") == "present":
                uncertain = True
            time.sleep(min(0.1, max(0.0, start_deadline-time.monotonic())))
        if not observed:
            raise HarnessError("injected failure cleanup did not observe the exact marker/process identity")
        # Exercise the actual SIGTERM handler with a live test-owned service.
        # It must enter the same cleanup path and must not start another
        # controller until this handler has returned.
        os.kill(os.getpid(), signal.SIGTERM)
    except KeyboardInterrupt as error:
        failure = str(error)
    except (HarnessError, OSError) as error:
        failure = str(error)

    clean = cleanup_failure(Path(args.controller), args.plist_name, args.label,
                            pids, scratch,
                            observation_uncertain=uncertain,
                            total_timeout=args.cleanup_timeout)
    if not clean:
        raise HarnessError(f"injected failure cleanup was not confirmed; original result: {failure}")
    if failure != f"received signal {signal.SIGTERM}":
        raise HarnessError(f"signal cleanup trial failed before SIGTERM injection: {failure}")
    install_signal_handlers()
    try:
        Path(args.marker).unlink(missing_ok=True)
    except OSError:
        pass
    return {
        "mode": "Program",
        "injectedFailure": "SIGTERM delivered after disposable process launch",
        "registrationStatus": register_report.get("status") if register_report else None,
        "pid": marker_pid,
        "markerPid": marker_pid,
        "unregistered": True,
        "jobAbsent": True,
        "processStopped": True,
        "failureCleanupVerified": True,
    }


def run_compare(args: argparse.Namespace) -> None:
    scratch = Path(args.artifacts)
    deadline = time.monotonic() + args.total_timeout
    work_deadline = deadline - args.cleanup_timeout
    pids: dict[int, ProcessObservation] = {}
    registered = False
    successful = False
    observation_uncertain = False
    cleanup_verified = False
    failures: list[str] = []
    history: list[dict[str, Any]] = []

    def remain(cap: float) -> float:
        value = min(cap, work_deadline - time.monotonic())
        if value <= 0:
            raise HarnessError("overall comparison deadline expired")
        return value

    try:
        selftest_dir = scratch / "harness-self-test"
        run_self_test(selftest_dir, args.label)
        history.append(exercise_registered_failure_cleanup(args, scratch, remain))
        for mode in ("Program", "BundleProgram"):
            stem = f"{mode.lower()}"
            expected_program = prepare_compare_variant(args, mode, remain(4.0), scratch)
            registered = True
            register_result, register_report = controller_run(
                Path(args.controller), "register", args.plist_name, args.label,
                remain(args.controller_timeout), scratch, f"{stem}-register"
            )
            if register_result.returncode != 0 or register_report is None:
                raise HarnessError(f"{mode}: registration controller failed with exit {register_result.returncode}")
            assert_registration(register_report)

            start_deadline = time.monotonic() + remain(args.start_timeout)
            observation = None
            while time.monotonic() < start_deadline:
                job = launchctl_state(args.label, min(1.0, max(0.001, start_deadline-time.monotonic())),
                                      scratch, f"{stem}-launchctl-live")
                if job.get("state") == "present" and isinstance(job.get("pid"), int):
                    pid = job["pid"]
                    identity = process_identity(pid, 1.0, scratch, f"{stem}-pid-before")
                    pids[pid] = identity
                    if identity.state != "present":
                        observation_uncertain = True
                    if job.get("jobState") == "running" and job.get("program") == expected_program:
                        try:
                            marker_pid = int(Path(args.marker).read_text(encoding="utf-8").strip())
                        except (OSError, ValueError):
                            marker_pid = None
                        if marker_pid == pid and identity.state == "present":
                            observation = (pid, identity, marker_pid, job)
                            break
                elif job.get("state") == "unknown":
                    raise HarnessError(f"{mode}: launchctl status is uncertain: {job}")
                elif job.get("state") == "present":
                    observation_uncertain = True
                time.sleep(min(0.1, max(0.0, start_deadline-time.monotonic())))
            if not observation:
                raise HarnessError(f"{mode}: expected label, program and PID marker were not observed")
            pid, identity, marker_pid, job = observation
            pids[pid] = identity
            if marker_pid != pid:
                raise HarnessError(f"{mode}: marker PID {marker_pid} did not match launchd PID {pid}")
            history.append({"mode": mode, "status": "enabled", "pid": pid,
                            "markerPid": marker_pid, "program": job["program"], "running": True})

            result, report = controller_run(Path(args.controller), "unregister", args.plist_name,
                                            args.label, remain(args.controller_timeout), scratch,
                                            f"{stem}-unregister")
            if result.returncode != 0 or report is None:
                raise HarnessError(f"{mode}: unregister controller failed with exit {result.returncode}")
            registered = False
            assert_completed_unregistration(report)
            require_job_absent(args.label, remain(args.verify_timeout), scratch, f"{stem}-job-absence")
            if not verify_pid_stopped(pid, identity, remain(args.verify_timeout), scratch,
                                      f"{stem}-pid-stop"):
                raise HarnessError(f"{mode}: exact marker/launchd process pid {pid} remains running")
            history[-1]["unregistered"] = True
            history[-1]["jobAbsent"] = True
            history[-1]["processStopped"] = True
            pids.pop(pid, None)
            cleanup_verified = True

        successful = True
    except (HarnessError, OSError, KeyboardInterrupt) as error:
        failures.append(str(error) or type(error).__name__)
    finally:
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        if registered or not successful:
            try:
                marker_pid = int(Path(args.marker).read_text(encoding="utf-8").strip())
                pids.setdefault(marker_pid, process_identity(marker_pid, 1.0, scratch,
                                                              f"failure-cleanup-marker-pid-{marker_pid}"))
            except (OSError, ValueError, HarnessError):
                pass
            clean = cleanup_failure(Path(args.controller), args.plist_name, args.label,
                                    pids, scratch,
                                    observation_uncertain=observation_uncertain,
                                    total_timeout=max(0.1, deadline - time.monotonic()))
            cleanup_verified = clean
            if not clean:
                failures.append("cleanup could not confirm registration, job and process absence")
                print_manual_cleanup(Path(args.app), Path(args.controller), args.plist_name,
                                     args.label, Path(args.state_root))
            else:
                # The state root is only deleted after registration/job/PID checks pass.
                remove_owned_temp_root(Path(args.state_root), "roostm6compare.", args.label, Path("/tmp"))
                remove_owned_app(scratch, "roost m6 sm compare.", args.label, "SM Comparison Probe.app")
        else:
            remove_owned_temp_root(Path(args.state_root), "roostm6compare.", args.label, Path("/tmp"))
        report = {"comparison": history, "success": successful and not failures,
                  "cleanupVerified": cleanup_verified,
                  "failures": failures, "label": args.label}
        write_summary(scratch / "comparison-result.json", report)
        print(json.dumps(report, indent=2, sort_keys=True))
        if successful and not failures:
            remove_owned_temp_root(scratch, "roost m6 sm compare.", args.label,
                                   Path(tempfile.gettempdir()))
        elif 'clean' in locals() and clean:
            remove_owned_app(scratch, "roost m6 sm compare.", args.label, "SM Comparison Probe.app")
    if not successful or failures:
        raise SystemExit(1)


def run_actual(args: argparse.Namespace) -> None:
    scratch = Path(args.artifacts)
    state_root = Path(args.state_root)
    state = state_root / "State With Spaces"
    deadline = time.monotonic() + args.total_timeout
    work_deadline = deadline - args.cleanup_timeout
    pids: dict[int, ProcessObservation] = {}
    registration_attempted = False
    success = False
    observation_uncertain = False
    cleanup_verified = False
    failures: list[str] = []
    observations: dict[str, Any] = {"label": args.label, "stateDirectory": str(state)}

    def remain(cap: float) -> float:
        value = min(cap, work_deadline - time.monotonic())
        if value <= 0:
            raise HarnessError("overall actual-daemon test deadline expired")
        return value

    try:
        run_self_test(scratch / "harness-self-test", args.label)
        registration_attempted = True
        result, report = controller_run(Path(args.controller), "register", args.plist_name,
                                        args.label, remain(args.controller_timeout), scratch,
                                        "actual-register")
        observations["registration"] = report
        if result.returncode != 0 or report is None:
            raise HarnessError(f"registration controller failed with exit {result.returncode}")
        assert_registration(report)

        deadline_for_start = remain(args.start_timeout)
        status = None
        job = None
        start_deadline = time.monotonic() + deadline_for_start
        while time.monotonic() < start_deadline:
            operation_budget = min(1.0, max(0.001, start_deadline-time.monotonic()))
            job = launchctl_state(args.label, operation_budget, scratch, "actual-launchctl-live")
            if job.get("state") == "present" and isinstance(job.get("pid"), int):
                observed_pid = job["pid"]
                pids[observed_pid] = process_identity(observed_pid, 1.0, scratch,
                                                      f"actual-pid-observed-{observed_pid}")
                if pids[observed_pid].state != "present":
                    observation_uncertain = True
            elif job.get("state") == "present":
                observation_uncertain = True
            if job.get("state") == "present" and job.get("jobState") == "running":
                if job.get("program") != args.expected_program:
                    raise HarnessError(f"launchd selected unexpected daemon program {job.get('program')!r}")
                cli_status = parse_cli_status(Path(args.cli), state,
                                              min(1.0, max(0.001, start_deadline-time.monotonic())),
                                              scratch, "actual-cli-live")
                if cli_status.get("pid") == job.get("pid"):
                    status = cli_status
                    break
            elif job.get("state") == "unknown":
                raise HarnessError(f"launchctl status is uncertain: {job}")
            time.sleep(min(0.1, max(0.0, start_deadline-time.monotonic())))
        if status is None or job is None:
            raise HarnessError("did not verify protocol-v1 CLI PID against the exact running launchd job")
        pid = job.get("pid")
        if not isinstance(pid, int):
            raise HarnessError("running launchd job did not report a PID")
        identity = process_identity(pid, 1.0, scratch, "actual-pid-before")
        if identity.state != "present":
            raise HarnessError("launchd reports a daemon PID but its process identity could not be captured")
        pids[pid] = identity
        observations["launchd"] = {"pid": pid, "program": job.get("program"), "jobState": job.get("jobState")}
        observations["cliStatus"] = status

        unregister_result, unregister_report = controller_run(
            Path(args.controller), "unregister", args.plist_name, args.label,
            remain(args.controller_timeout), scratch, "actual-unregister"
        )
        observations["unregistration"] = unregister_report
        if unregister_result.returncode != 0 or unregister_report is None:
            raise HarnessError(f"unregister controller failed with exit {unregister_result.returncode}")
        assert_completed_unregistration(unregister_report)
        registration_attempted = False
        require_job_absent(args.label, remain(args.verify_timeout), scratch, "actual-job-absence")
        if not verify_pid_stopped(pid, identity, remain(args.verify_timeout), scratch, "actual-pid-stop"):
            raise HarnessError(f"daemon PID {pid} remained alive after unregister")
        assert_ipc_refused(Path(args.cli), state, remain(args.verify_timeout), scratch, "actual-ipc-after-stop")
        observations["cleanupVerified"] = {"status": unregister_report.get("status"),
                                           "jobAbsent": True, "pidStopped": True,
                                           "ipcRefusedAtExpectedSocket": True}
        cleanup_verified = True
        success = True
    except (HarnessError, OSError, KeyboardInterrupt) as error:
        failures.append(str(error) or type(error).__name__)
    finally:
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        if registration_attempted or not success:
            clean = cleanup_failure(Path(args.controller), args.plist_name, args.label,
                                    pids, scratch,
                                    observation_uncertain=observation_uncertain,
                                    total_timeout=max(0.1, deadline - time.monotonic()))
            cleanup_verified = clean
            if not clean:
                failures.append("cleanup could not confirm registration, job and process absence")
                print_manual_cleanup(Path(args.app), Path(args.controller), args.plist_name,
                                     args.label, state_root)
            else:
                remove_owned_temp_root(state_root, "roostm6.", args.label, Path("/tmp"))
                if not success:
                    remove_owned_app(scratch, "roost m6 real daemon sm.", args.label,
                                     "Roost Disposable Service Test.app")
        else:
            remove_owned_temp_root(state_root, "roostm6.", args.label, Path("/tmp"))
        observations["success"] = success and not failures
        observations["cleanupConfirmed"] = cleanup_verified
        observations["failures"] = failures
        write_summary(scratch / "actual-result.json", observations)
        print(json.dumps(observations, indent=2, sort_keys=True))
        if success and not failures:
            remove_owned_app(scratch, "roost m6 real daemon sm.", args.label,
                             "Roost Disposable Service Test.app")
            remove_owned_temp_root(scratch, "roost m6 real daemon sm.", args.label,
                                   Path(tempfile.gettempdir()))
    if not success or failures:
        raise SystemExit(1)


def main() -> int:
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    selftest = commands.add_parser("self-test")
    selftest.add_argument("--artifacts", required=True)
    selftest.add_argument("--label", required=True)

    compare = commands.add_parser("compare")
    for name in ("controller", "app", "plist-name", "plist-path", "label", "marker",
                 "probe-binary", "absolute-program", "bundle-program", "artifacts", "state-root"):
        compare.add_argument(f"--{name}", required=True)
    compare.add_argument("--controller-timeout", type=float, default=6.0)
    compare.add_argument("--start-timeout", type=float, default=6.0)
    compare.add_argument("--verify-timeout", type=float, default=4.0)
    compare.add_argument("--cleanup-timeout", type=float, default=14.0)
    compare.add_argument("--total-timeout", type=float, default=60.0)

    actual = commands.add_parser("actual")
    for name in ("controller", "plist-name", "label", "cli", "state-root", "expected-program",
                 "artifacts", "app"):
        actual.add_argument(f"--{name}", required=True)
    actual.add_argument("--controller-timeout", type=float, default=6.0)
    actual.add_argument("--start-timeout", type=float, default=6.0)
    actual.add_argument("--verify-timeout", type=float, default=4.0)
    actual.add_argument("--cleanup-timeout", type=float, default=14.0)
    actual.add_argument("--total-timeout", type=float, default=36.0)

    args = parser.parse_args()
    install_signal_handlers()
    try:
        validate_invocation(args)
    except (HarnessError, OSError) as error:
        print(f"Refusing unsafe harness invocation: {error}", file=sys.stderr)
        return 2
    if args.command == "self-test":
        run_self_test(Path(args.artifacts), args.label)
    elif args.command == "compare":
        run_compare(args)
    else:
        run_actual(args)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except KeyboardInterrupt as error:
        print(str(error) or "interrupted", file=sys.stderr)
        raise SystemExit(130)
