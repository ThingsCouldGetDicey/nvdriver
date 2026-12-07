import importlib.util
from pathlib import Path
import unittest
import tempfile
from unittest.mock import patch
spec=importlib.util.spec_from_file_location('bench',Path(__file__).resolve().parents[2]/'tools/bench_gsp_sections.py')
mod=importlib.util.module_from_spec(spec);spec.loader.exec_module(mod)
class ReviewRegressionTests(unittest.TestCase):
 def test_oracle(self):
  good=b'x\n'*1024;mod.validate_oracle({'baseline':good,'candidate':good})
  for a,b in [(good,good+b'wrong'),(b'',b'')]:
   with self.assertRaises(ValueError):mod.validate_oracle({'baseline':a,'candidate':b})

 def test_stage_hashes_actual_bytes_and_rejects_mismatch(self):
  with tempfile.TemporaryDirectory() as t:
   root=Path(t);source=root/mod.SRC;source.parent.mkdir(parents=True);source.write_bytes(b'committed source')
   with patch.object(mod,'git_blob',return_value=b'committed source'):
    self.assertEqual(mod.staged_source_hash(root,'head'),mod.sha(b'committed source'))
    source.write_bytes(b'dirty source')
    with self.assertRaises(ValueError):mod.staged_source_hash(root,'head')
 def test_harness_snapshot_is_not_reread_from_live_tree(self):
  with tempfile.TemporaryDirectory() as t:
   root=Path(t);(root/'src/nvidia').mkdir(parents=True);data=b'pinned harness';example=mod.stage_harness(root,data)
   self.assertEqual(example.read_bytes(),data)
   with self.assertRaises(RuntimeError):mod.stage_harness(root,b'changed harness')
   self.assertEqual(example.read_bytes(),data)
