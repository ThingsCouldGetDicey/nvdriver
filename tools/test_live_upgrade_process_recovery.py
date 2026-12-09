"""Process-death integration tests; requires two explicitly built fixture workers."""
import argparse
import os
from pathlib import Path
import signal
import tempfile
import time
import unittest

import test_live_upgrade_process_model as model
from live_upgrade_process_recovery import SwitchJournal, observe

STORAGE = None


class RecoveryTests(unittest.TestCase):
    def fixture(self):
        c = model.Connection()
        self.addCleanup(c.close)
        temp = tempfile.TemporaryDirectory(dir=STORAGE)
        self.addCleanup(temp.cleanup)
        journal = SwitchJournal(temp.name)
        self.assertEqual(c.call(2, value=987)[3:], (987, 1))
        return c, journal

    def interrupted(self, c, journal, boundary, fault=0):
        # Single-threaded supervisor owns the original pipes. The temporary
        # coordinator inherits them; the supervisor does not touch them until
        # waitpid confirms its death. No arbitrary mid-frame recovery claimed.
        pid = os.fork()
        if pid == 0:
            try:
                journal.begin(c, model.WORKERS[1])
                if boundary != "intent":
                    journal.dispatch(c, fault, stop_after_send=boundary == "inflight")
                if boundary == "terminal":
                    journal.reconcile(c)
                os._exit(73)
            except BaseException:
                os._exit(74)
        deadline = time.monotonic() + 15
        while True:
            reaped, status = os.waitpid(pid, os.WNOHANG)
            if reaped:
                self.assertEqual(os.waitstatus_to_exitcode(status), 73)
                return
            if time.monotonic() >= deadline:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
                self.fail("coordinator did not terminate")
            time.sleep(0.01)

    def reopen(self, journal):
        return SwitchJournal(journal.directory)

    def test_death_after_intent_preserves_original(self):
        c, journal = self.fixture()
        before = observe(c)
        self.interrupted(c, journal, "intent")
        j = self.reopen(journal)
        self.assertEqual(tuple(j.load()[0]), ("intent",))
        result = j.reconcile(c)
        self.assertEqual(result["status"], "ORIGINAL_VERIFIED")
        self.assertEqual(result["observation"], before)
        self.assertEqual(c.call(2, value=11)[3:], (11, 2))

    def test_death_after_candidate_commit_and_drained_reply(self):
        c, journal = self.fixture()
        before = observe(c)
        self.interrupted(c, journal, "drained")
        j = self.reopen(journal)
        self.assertEqual(tuple(j.load()[0]), ("intent", "dispatch", "drained"))
        result = j.reconcile(c)
        self.assertEqual(result["status"], "CANDIDATE_VERIFIED")
        after = result["observation"]
        self.assertEqual(after["frontend"], before["frontend"])
        self.assertEqual(after["transport"], before["transport"])
        self.assertNotEqual(after["backend"], before["backend"])
        self.assertEqual(after["reply"][3:], before["reply"][3:])
        self.assertEqual(c.call(2, value=11)[3:], (11, 2))
        # Reopening a terminal record reports historical evidence, not a new
        # read or a new switch. A mutation after recovery does not rewrite it.
        self.assertEqual(j.reconcile(c), result)
        print("durable recovery: same frontend and pipes, candidate verified by fresh readback")

    def test_death_after_failed_candidate_and_drained_reply(self):
        c, journal = self.fixture()
        before = observe(c)
        self.interrupted(c, journal, "drained", fault=2)
        result = self.reopen(journal).reconcile(c)
        self.assertEqual(result["status"], "ORIGINAL_VERIFIED")
        self.assertEqual(result["observation"], before)

    def test_inflight_death_never_reads_or_replays(self):
        from unittest.mock import patch
        c, journal = self.fixture()
        self.interrupted(c, journal, "inflight")
        with patch.object(c, "call", side_effect=AssertionError("must not use ambiguous pipe")):
            result = self.reopen(journal).reconcile(c)
        self.assertEqual(result["status"], "RECOVERY_REQUIRED")
        self.assertEqual(result["reason"], "unresolved_in_flight_request")
        self.assertTrue(c.quarantined)
        with self.assertRaisesRegex(RuntimeError, "quarantined"):
            c.call(2,value=17)
        print("unread reply: recovery required, no second request")

    def test_frontend_death_is_not_success(self):
        c, journal = self.fixture()
        self.interrupted(c, journal, "drained")
        c.child.kill()
        c.child.wait(timeout=5)
        c.expected_failure = True
        result = self.reopen(journal).reconcile(c)
        self.assertEqual(result["status"], "RECOVERY_REQUIRED")
        self.assertEqual(result["reason"], "frontend_or_backend_unavailable")

    def test_stale_state_and_partial_journal_fail_closed(self):
        c, journal = self.fixture()
        self.interrupted(c, journal, "intent")
        c.call(2, value=12)
        result = self.reopen(journal).reconcile(c)
        self.assertEqual(result["status"], "RECOVERY_REQUIRED")
        with tempfile.TemporaryDirectory(dir=STORAGE) as directory:
            j = SwitchJournal(directory)
            j.path("intent").write_bytes(b'{"phase":')
            j.path("intent").chmod(0o600)
            with self.assertRaises(ValueError):
                j.reconcile(c)
            self.assertTrue(c.quarantined)

    def test_different_frontend_cannot_close_original_intent(self):
        c, journal = self.fixture()
        self.interrupted(c, journal, "intent")
        other = model.Connection()
        self.addCleanup(other.close)
        self.assertEqual(other.call(2,value=987)[3:], (987,1))
        result=self.reopen(journal).reconcile(other)
        self.assertEqual(result["status"],"RECOVERY_REQUIRED")
        self.assertTrue(other.quarantined)

    def test_old_worker_loss_during_staging_requires_recovery(self):
        c, journal = self.fixture()
        self.interrupted(c, journal, "drained",fault=5)
        result=self.reopen(journal).reconcile(c)
        self.assertEqual(result["status"],"RECOVERY_REQUIRED")
        self.assertTrue(c.quarantined)

    def test_inconsistent_terminal_record_cannot_certify_recovery(self):
        import json
        from live_upgrade_process_recovery import encode
        c, journal = self.fixture()
        self.interrupted(c, journal, "terminal")
        path = journal.path("resolution")
        record = json.loads(path.read_bytes())
        record["payload"]["observation"]["reply"][3] = 1234
        path.write_bytes(encode(record))
        with self.assertRaisesRegex(ValueError,"inconsistent verified resolution"):
            self.reopen(journal).reconcile(c)
        self.assertTrue(c.quarantined)

    def test_death_after_terminal_does_not_replay(self):
        from unittest.mock import patch
        c, journal = self.fixture()
        self.interrupted(c, journal, "terminal")
        with patch.object(c, "call", side_effect=AssertionError("terminal must not query")):
            result = self.reopen(journal).reconcile(c)
        self.assertEqual(result["status"], "CANDIDATE_VERIFIED")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("storage", type=Path)
    args = parser.parse_args()
    model.WORKERS = tuple(str(p.resolve(strict=True)) for p in (args.old, args.new))
    STORAGE = str(args.storage.resolve(strict=True))
    unittest.main(argv=[__file__, "-v"])
