"""Offline coverage for source-defined generation discovery."""
import copy
import sys
import tempfile
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
import gmc_class_db as db
import driver_profile as profile


class DiscoveryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.ref = self.root / db.REF_FILE
        self.hal = self.root / db.HAL_FILE
        self.ref.parent.mkdir(parents=True)
        self.hal.parent.mkdir(parents=True)
        self.ref.write_text("#define NV_PMC_BOOT_42_ARCHITECTURE_FUTURE 0x3f\n"
                            "#define NV_PMC_BOOT_42_IMPLEMENTATION_1 0x1\n")
        self.hal.write_text("{ NV_PMC_BOOT_42_ARCHITECTURE_FUTURE, NV_PMC_BOOT_42_IMPLEMENTATION_1, 0x0 }, // FX101\n"
                            "{ 0x0, 0x0, 0x0 }, // DISABLED (disabled)\n"
                            "{ NV_PMC_BOOT_42_ARCHITECTURE_FUTURE, NV_PMC_BOOT_42_IMPLEMENTATION_1, 0x1 }, // SOC\n")

    def test_source_tuple_not_name_arithmetic(self):
        self.assertEqual(db.discovered_chips(self.root), {"FX101": 0x3f1})

    def test_duplicate_identity_and_unknown_constant_rejected(self):
        old = self.hal.read_text()
        self.hal.write_text(old + old.splitlines()[0].replace("FX101", "OTHER") + "\n")
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            db.discovered_chips(self.root)
        self.hal.write_text(old.replace("IMPLEMENTATION_1", "IMPLEMENTATION_2", 1))
        with self.assertRaisesRegex(ValueError, "unresolved"):
            db.discovered_chips(self.root)

    def test_render_exact_explicit_chip_identity(self):
        data = {"source_version":"2","chips":{"FX101":[["CLASS",1,"ENG_GPU",None]]},
                "chip_ids":{"FX101":0x3f1},"engine_types":{}}
        self.assertIn("chip_id: 0x3f1", profile.render_class_db("2", data))
        old = copy.deepcopy(data)
        old["source_version"] = "1"
        old["chip_ids"]["FX101"] = 0x3f2
        delta = profile.class_db_delta_items("2", "1", data, old)
        self.assertTrue(any(i["id"] == "hardware:chip-id:FX101" and i["blocking"] for i in delta))

    def test_review_only_never_rendered_and_legacy_identity_preserved(self):
        data = {"chips":{"AD102":[]},"engine_types":{}}
        self.assertEqual(db.chip_ids(data), {"AD102":0x192})
        with self.assertRaisesRegex(ValueError, "changed chip identity"):
            db.chip_ids(dict(data,chip_ids={"AD102":0x193}))
        with self.assertRaisesRegex(ValueError, "review-only"):
            db.rows(dict(data, review_only=True), "AD102")


if __name__ == "__main__":
    unittest.main()
