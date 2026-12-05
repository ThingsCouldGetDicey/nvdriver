from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from live_upgrade_artifacts import create_manifest
from live_upgrade_journal import Journal
from live_upgrade_simulation import (CHAIN, EFFECTS, Fixture, SimulatedInterruption,
                                     create_simulation, reconcile_simulation, run_simulation)
from live_upgrade_transaction import Environment, Phase as P, Preflight


class SimulationTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.old = self.root / "old"
        self.new = self.root / "new"
        for folder, content in ((self.old, b"old"), (self.new, b"new")):
            folder.mkdir()
            (folder / "driver.ko").write_bytes(content)
        self.args = (self.old, create_manifest(self.old, "test", {"driver.ko": "module"}),
                     self.new, create_manifest(self.new, "test", {"driver.ko": "module"}),
                     "test")
        self.path = self.root / "tx.db"

    def test_complete_bound_transaction(self):
        with create_simulation(self.path, *self.args) as j:
            result = run_simulation(j, Fixture(), *self.args)
            self.assertEqual(result["phase"], "COMMITTED")
            self.assertFalse(result["live_activation_supported"])
        with Journal(self.path) as j:
            self.assertEqual(j.snapshot()[0], 8)
            self.assertNotEqual(j.generation_binding()["old_sha256"],
                                j.generation_binding()["new_sha256"])

    def test_wrong_or_changed_artifacts_fail_before_transition(self):
        with create_simulation(self.path, *self.args) as j:
            wrong = (self.args[2], self.args[3], self.args[0], self.args[1], "test")
            with self.assertRaisesRegex(ValueError, "binding mismatch"):
                run_simulation(j, Fixture(), *wrong)
            (self.new / "driver.ko").write_bytes(b"mutated")
            with self.assertRaises(ValueError):
                run_simulation(j, Fixture(), *self.args)
            self.assertIs(j.snapshot()[1].phase, P.STAGED)

    def test_every_recorded_boundary_requires_observation_not_replay(self):
        for i, event in enumerate(CHAIN):
            for point in ("after_journal", "after_effect"):
                if point == "after_effect" and event not in EFFECTS:
                    continue
                with self.subTest(event=event.name, point=point):
                    path = self.root / f"{event.name}-{point}.db"
                    fixture = Fixture()
                    with create_simulation(path, *self.args) as j:
                        with self.assertRaises(SimulatedInterruption):
                            run_simulation(j, fixture, *self.args, interrupt=(event, point))
                    with Journal(path) as j:
                        self.assertEqual(j.snapshot()[0], i + 1)
                        before = vars(fixture).copy()
                        with self.assertRaisesRegex(ValueError, "nonfresh"):
                            run_simulation(j, fixture, *self.args)
                        result = reconcile_simulation(j, fixture)
                        self.assertEqual(vars(fixture), before)
                        if event is CHAIN[-1]:
                            self.assertEqual(result["phase"], "COMMITTED")
                        elif fixture.evidence().old_identity_and_session_restored:
                            self.assertEqual(result["phase"], "ROLLED_BACK")
                        else:
                            self.assertEqual(result["phase"], "ROLLBACK_REQUIRED")
                            # Supply a separate synthetic observation of old
                            # restoration, never invoke an automatic action.
                            self.assertEqual(reconcile_simulation(j, Fixture())["phase"], "ROLLED_BACK")

    def test_nonfixture_rejected_and_legacy_journal_not_bound(self):
        with create_simulation(self.path, *self.args) as j:
            with self.assertRaises(TypeError):
                run_simulation(j, object(), *self.args)
            self.assertIs(j.snapshot()[1].phase, P.STAGED)
        env = Environment("linux", "test", "test", "simulation", "simulation",
                          "simulation", "simulation", "simulation")
        with Journal(self.root / "legacy.db", create=True, environment=env,
                     preflight=Preflight()) as legacy:
            self.assertIsNone(legacy.generation_binding())
            with self.assertRaisesRegex(ValueError, "binding mismatch"):
                run_simulation(legacy, Fixture(), *self.args)
            with self.assertRaisesRegex(ValueError, "bound simulation"):
                reconcile_simulation(legacy, Fixture())


if __name__ == "__main__":
    unittest.main()
