from __future__ import annotations

import contextlib
import importlib.util
import io
import os
import sys
import tempfile
import unittest
import uuid
from argparse import Namespace
from pathlib import Path
from unittest import mock


MODULE_PATH = Path(__file__).with_name("m6-smappservice-harness.py")
SPEC = importlib.util.spec_from_file_location("m6_smappservice_harness", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
HARNESS = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = HARNESS
SPEC.loader.exec_module(HARNESS)


def owned_root(parent: Path, prefix: str, label: str) -> Path:
    path = parent / f"{prefix}{uuid.uuid4().hex[:6]}"
    path.mkdir(mode=0o700)
    (path / ".m6-spike-owner").write_text(label + "\n", encoding="utf-8")
    return path


def wrapper_scratch(prefix: str, label: str) -> Path:
    return owned_root(Path(tempfile.gettempdir()).resolve(), prefix, label)


class ProcessObservationTests(unittest.TestCase):
    def test_ps_failure_is_absent_only_after_esrch_probe(self):
        observation = HARNESS.classify_process_probe(1, "", False, False)
        self.assertEqual(observation.state, "absent")

    def test_ps_failure_with_existing_or_uninspectable_pid_is_unknown(self):
        self.assertEqual(HARNESS.classify_process_probe(1, "", False, True).state, "unknown")
        self.assertEqual(HARNESS.classify_process_probe(1, "", False, None).state, "unknown")
        self.assertEqual(HARNESS.classify_process_probe(None, "", True, True).state, "unknown")

    def test_successful_ps_captures_identity(self):
        observation = HARNESS.classify_process_probe(0, "Fri Dec 19 14:43:38 2026\n", False, True)
        self.assertEqual(observation.state, "present")
        self.assertEqual(observation.identity, "Fri Dec 19 14:43:38 2026")

    def test_non_signaling_pid_probe_distinguishes_live_and_absent(self):
        with tempfile.TemporaryDirectory() as temp:
            artifacts = Path(temp)
            live = HARNESS.process_identity(os.getpid(), 2.0, artifacts, "live-pid")
            absent = HARNESS.process_identity(2**30, 2.0, artifacts, "absent-pid")
        self.assertEqual(live.state, "present")
        self.assertTrue(live.identity)
        self.assertEqual(absent.state, "absent")

    def test_only_confirmed_absence_or_changed_identity_proves_stop(self):
        before = HARNESS.ProcessObservation("present", "old identity")
        self.assertTrue(HARNESS.process_is_stopped(before, HARNESS.ProcessObservation("absent")))
        self.assertTrue(HARNESS.process_is_stopped(before, HARNESS.ProcessObservation("present", "new identity")))
        self.assertFalse(HARNESS.process_is_stopped(before, HARNESS.ProcessObservation("unknown")))
        self.assertFalse(HARNESS.process_is_stopped(before, before))
        same_start_different_command = HARNESS.ProcessObservation("present", "old identity", command="after exec")
        self.assertFalse(HARNESS.process_is_stopped(before, same_start_different_command))


class InvocationOwnershipTests(unittest.TestCase):
    def make_actual_args(self, scratch: Path, state_root: Path, label: str) -> Namespace:
        app = scratch / "Roost Disposable Service Test.app"
        controller = app / "Contents/MacOS/roost-desktop"
        cli = app / "Contents/Helpers/roost"
        daemon = app / "Contents/Helpers/roost-daemon"
        controller.parent.mkdir(parents=True)
        cli.parent.mkdir(parents=True)
        daemon.parent.mkdir(parents=True, exist_ok=True)
        controller.write_text("test controller placeholder", encoding="utf-8")
        cli.write_text("test cli placeholder", encoding="utf-8")
        daemon.write_text("test daemon placeholder", encoding="utf-8")
        plist = app / "Contents/Library/LaunchAgents" / f"{label}.plist"
        plist.parent.mkdir(parents=True)
        plist.write_text("test plist placeholder", encoding="utf-8")
        return Namespace(command="actual", label=label, plist_name=f"{label}.plist",
                         artifacts=str(scratch), app=str(app), controller=str(controller),
                         cli=str(cli), state_root=str(state_root),
                         expected_program="Contents/Helpers/roost-daemon")

    def test_valid_wrapper_owned_roots_and_exact_layout_are_accepted(self):
        label = f"dev.roost.m6.realdaemon.{uuid.uuid4()}"
        scratch = wrapper_scratch("roost m6 real daemon sm.", label)
        state = owned_root(Path("/tmp").resolve(), "roostm6.", label)
        args = self.make_actual_args(scratch, state, label)
        HARNESS.validate_invocation(args)
        self.assertEqual(Path(args.state_root), state.resolve())
        HARNESS.remove_owned_temp_root(state, "roostm6.", label, Path("/tmp"))
        HARNESS.remove_owned_temp_root(scratch, "roost m6 real daemon sm.", label,
                                       Path(tempfile.gettempdir()))

    def test_direct_entrypoint_rejects_production_label_before_running_controller(self):
        sentinel = Path(tempfile.gettempdir()) / f"m6-harness-should-not-run-{uuid.uuid4()}"
        fake_controller = Path(tempfile.gettempdir()) / f"m6-harness-controller-{uuid.uuid4()}"
        fake_controller.write_text(f"#!/bin/sh\ntouch {sentinel}\n", encoding="utf-8")
        fake_controller.chmod(0o700)
        argv = ["harness", "actual", "--controller", str(fake_controller),
                "--plist-name", "com.example.roost.plist", "--label", "com.example.roost",
                "--cli", "/Applications/Roost.app/Contents/Helpers/roost",
                "--state-root", "/Users/example/Library/Application Support/Roost",
                "--expected-program", "Contents/Helpers/roost-daemon",
                "--artifacts", "/tmp/roost m6 real daemon sm.ABC123",
                "--app", "/Applications/Roost.app"]
        with mock.patch.object(sys, "argv", argv), mock.patch.object(HARNESS, "run_actual") as run:
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(HARNESS.main(), 2)
            run.assert_not_called()
        self.assertFalse(sentinel.exists())
        fake_controller.unlink()

    def test_direct_entrypoint_rejects_unowned_roots_before_controller(self):
        label = f"dev.roost.m6.realdaemon.{uuid.uuid4()}"
        sentinel = Path(tempfile.gettempdir()) / f"m6-harness-should-not-run-{uuid.uuid4()}"
        fake_controller = Path(tempfile.gettempdir()) / f"m6-harness-controller-{uuid.uuid4()}"
        fake_controller.write_text(f"#!/bin/sh\ntouch {sentinel}\n", encoding="utf-8")
        fake_controller.chmod(0o700)
        unowned = Path(tempfile.gettempdir()) / f"roost m6 real daemon sm.{uuid.uuid4().hex[:6]}"
        unowned.mkdir()
        argv = ["harness", "actual", "--controller", str(fake_controller),
                "--plist-name", f"{label}.plist", "--label", label,
                "--cli", "/tmp/unowned/roost", "--state-root", "/Users/example/Roost State",
                "--expected-program", "Contents/Helpers/roost-daemon",
                "--artifacts", str(unowned), "--app", "/Applications/Roost.app"]
        with mock.patch.object(sys, "argv", argv), mock.patch.object(HARNESS, "run_actual") as run:
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(HARNESS.main(), 2)
            run.assert_not_called()
        self.assertFalse(sentinel.exists())
        fake_controller.unlink()
        unowned.rmdir()

    def test_unreaped_group_prevents_another_cleanup_controller(self):
        with tempfile.TemporaryDirectory() as temp, \
             mock.patch.object(HARNESS.signal, "signal"), \
             mock.patch.object(HARNESS, "controller_run") as controller:
            HARNESS.UNREAPED_PROCESS_GROUPS.add(123456789)
            try:
                clean = HARNESS.cleanup_failure(Path(temp) / "Controller", "test.plist",
                                                "dev.roost.m6.compare.00000000-0000-0000-0000-000000000000",
                                                {}, Path(temp))
            finally:
                HARNESS.UNREAPED_PROCESS_GROUPS.clear()
            self.assertFalse(clean)
            controller.assert_not_called()

    def test_symlink_escape_and_unowned_recursive_delete_are_rejected(self):
        label = f"dev.roost.m6.realdaemon.{uuid.uuid4()}"
        scratch = wrapper_scratch("roost m6 real daemon sm.", label)
        parent = scratch.parent
        state = owned_root(Path("/tmp").resolve(), "roostm6.", label)
        args = self.make_actual_args(scratch, state, label)
        cli = Path(args.cli)
        outside = parent / f"outside-cli-{uuid.uuid4()}"
        outside.write_text("not an executable", encoding="utf-8")
        cli.unlink()
        cli.symlink_to(outside)
        with self.assertRaises(HARNESS.HarnessError):
            HARNESS.validate_invocation(args)

        unrelated = parent / f"arbitrary-caller-directory-{uuid.uuid4()}"
        unrelated.mkdir()
        sentinel = unrelated / "keep-me"
        sentinel.write_text("preserve", encoding="utf-8")
        with self.assertRaises(HARNESS.HarnessError):
            HARNESS.remove_owned_temp_root(unrelated, "roostm6.", label, Path("/tmp"))
        self.assertTrue(sentinel.exists())
        HARNESS.remove_owned_temp_root(state, "roostm6.", label, Path("/tmp"))
        HARNESS.remove_owned_temp_root(scratch, "roost m6 real daemon sm.", label,
                                       Path(tempfile.gettempdir()))
        outside.unlink()
        sentinel.unlink()
        unrelated.rmdir()


if __name__ == "__main__":
    unittest.main()
