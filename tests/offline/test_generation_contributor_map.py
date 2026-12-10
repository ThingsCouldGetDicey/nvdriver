#!/usr/bin/env python3
import contextlib
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("generation_guide", ROOT / "tools/generate_generation_guide.py")
GUIDE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GUIDE)


class ContributorMap(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for _, _, paths, _, guide in GUIDE.DOMAINS:
            for name in (*paths, guide):
                path = self.root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(name, encoding="utf-8")
        self.output = self.root / GUIDE.OUTPUT

    def check(self):
        with contextlib.redirect_stderr(io.StringIO()):
            return GUIDE.main(["--check"], root=self.root)

    def test_missing_stale_and_regenerated_map(self):
        self.assertEqual(self.check(), 1)
        self.assertEqual(GUIDE.main([], root=self.root), 0)
        initial = self.output.read_bytes()
        self.assertEqual(self.check(), 0)
        self.assertEqual(GUIDE.main([], root=self.root), 0)
        self.assertEqual(self.output.read_bytes(), initial)
        source = self.root / GUIDE.DOMAINS[0][2][0]
        source.write_bytes(b"changed")
        self.assertEqual(self.check(), 1)
        self.assertEqual(self.output.read_bytes(), initial)
        self.assertEqual(GUIDE.main([], root=self.root), 0)
        self.assertEqual(self.check(), 0)
        self.assertNotEqual(self.output.read_bytes(), initial)

    def test_missing_source_and_guide(self):
        self.assertEqual(GUIDE.main([], root=self.root), 0)
        source = self.root / GUIDE.DOMAINS[0][2][0]
        original = source.read_bytes()
        source.unlink()
        self.assertEqual(self.check(), 1)
        source.write_bytes(original)
        (self.root / GUIDE.DOMAINS[0][-1]).unlink()
        self.assertEqual(self.check(), 1)

    def test_pending_source_arrival_requires_refresh(self):
        pending = self.root / sorted(GUIDE.PENDING_SOURCES)[0]
        original = pending.read_bytes()
        pending.unlink()
        self.assertEqual(GUIDE.main([], root=self.root), 0)
        self.assertIn(b"Pending upstream integration", self.output.read_bytes())
        self.assertEqual(self.check(), 0)
        pending.write_bytes(original)
        self.assertEqual(self.check(), 1)
        self.assertEqual(GUIDE.main([], root=self.root), 0)
        self.assertEqual(self.check(), 0)

    def test_manual_edits_rejected(self):
        self.assertEqual(GUIDE.main([], root=self.root), 0)
        self.output.write_bytes(self.output.read_bytes() + b"manual edit")
        self.assertEqual(self.check(), 1)

    def test_checked_in_map(self):
        self.assertEqual(GUIDE.main(["--check"], root=ROOT), 0)


if __name__ == "__main__":
    unittest.main()
