import importlib.util
from pathlib import Path
import unittest
import hashlib
import json
import tempfile
from unittest.mock import patch
spec=importlib.util.spec_from_file_location('probe',Path(__file__).resolve().parents[2]/'tools/hotpath_probe_plan.py')
p=importlib.util.module_from_spec(spec);spec.loader.exec_module(p)


class ProbePlanTests(unittest.TestCase):
    def test_exact_symbols_exclude_prefixes_and_data(self):
        plan=p.resolve('0000 T nv_rs_uvm_cpu_to_dma\n0001 T __pfx_nv_rs_uvm_cpu_to_dma\n0002 D nv_rs_uvm_dma_find\n0003 t _RNvMs7_12Ga10xGsp18rpc_inplace_staged\n')
        self.assertEqual(plan['targets'],{'gsp_rpc_staged':'_RNvMs7_12Ga10xGsp18rpc_inplace_staged','uvm_dma_translate':'nv_rs_uvm_cpu_to_dma'})
        self.assertIn('uvm_dma_find',plan['missing'])
        script=p.program(plan,30)
        self.assertIn('kretprobe:nvidia_rs:nv_rs_uvm_cpu_to_dma',script)
        self.assertIn('clear(@start_uvm_dma_translate)',script)
        self.assertNotIn('__pfx_',script)

    def test_ambiguous_never_guessed(self):
        plan=p.resolve('0001 T nv_rs_rmapi_node_lock\n0002 t nv_rs_rmapi_node_lock\n')
        self.assertIn('rmapi_lock_wrapper',plan['ambiguous'])
        self.assertFalse(plan['targets'])
        with self.assertRaises(ValueError):p.program(plan,30)

    def test_bad_duration_and_injected_target(self):
        plan=p.resolve('0001 T nv_rs_rmapi_ioctl')
        for n in (0,121,True):
            with self.assertRaises(ValueError):p.program(plan,n)
        plan['targets']['rmapi_ioctl']='*'
        with self.assertRaises(ValueError):p.program(plan,30)

    def test_namespace_independent_thread_keys(self):
        script=p.program(p.resolve('0001 T nv_rs_rmapi_ioctl'),30)
        self.assertIn('@depth_rmapi_ioctl[tid(init)]',script)
        self.assertIn('delete(@start_rmapi_ioctl, tid(init))',script)
        self.assertNotIn('[tid]',script)
        self.assertNotIn(', tid)',script)

    def test_hash_and_symbols_use_same_private_snapshot(self):
        with tempfile.TemporaryDirectory() as tmp:
            module=Path(tmp)/'nvidia_rs.ko'
            module.write_bytes(b'old module')
            def nm(args, **kwargs):
                snapshot=Path(args[-1])
                self.assertNotEqual(snapshot,module)
                self.assertEqual(snapshot.read_bytes(),b'old module')
                module.write_bytes(b'new module')
                return '0001 T nv_rs_rmapi_ioctl'
            with patch.object(p.subprocess,'check_output',side_effect=nm):
                symbols,digest=p.module_snapshot(module)
            self.assertEqual(symbols,'0001 T nv_rs_rmapi_ioctl')
            self.assertEqual(digest,hashlib.sha256(b'old module').hexdigest())

    def test_complete_plan_and_no_clobber(self):
        with tempfile.TemporaryDirectory() as t:
            out=Path(t)/'output';script='probe\n';plan={'script_sha256':hashlib.sha256(script.encode()).hexdigest()}
            p.publish_plan(out,plan,script)
            self.assertEqual(json.loads((out/'plan.json').read_text()),plan)
            self.assertEqual((out/'hotpaths.bt').read_text(),script)
            self.assertFalse((out/'INCOMPLETE').exists())
            with self.assertRaises(FileExistsError):p.publish_plan(out,plan,script)

    def test_interruption_before_script_publication_is_marked(self):
        with tempfile.TemporaryDirectory() as t:
            out=Path(t)/'output';script='probe\n';plan={'script_sha256':hashlib.sha256(script.encode()).hexdigest()}
            real=p.os.link
            def fail_script(src,dst,**kwargs):
                if Path(dst).name=='hotpaths.bt':raise OSError('interrupted')
                real(src,dst,**kwargs)
            with patch.object(p.os,'link',side_effect=fail_script):
                with self.assertRaises(OSError):p.publish_plan(out,plan,script)
            self.assertTrue((out/'INCOMPLETE').exists())
            self.assertFalse((out/'hotpaths.bt').exists())

    def test_rebound_destination_never_clears_another_marker(self):
        with tempfile.TemporaryDirectory() as t:
            out=Path(t)/'output';moved=Path(t)/'moved';script='probe\n'
            plan={'script_sha256':hashlib.sha256(script.encode()).hexdigest()}
            real=p.os.fsync
            def rebind(fd):
                real(fd)
                if p.stat.S_ISDIR(p.os.fstat(fd).st_mode) and not moved.exists() and (out/'hotpaths.bt').exists():
                    out.rename(moved);out.mkdir();(out/'INCOMPLETE').write_text('second run')
            with patch.object(p.os,'fsync',side_effect=rebind):
                with self.assertRaisesRegex(RuntimeError,'rebound'):p.publish_plan(out,plan,script)
            self.assertEqual((out/'INCOMPLETE').read_text(),'second run')
            self.assertFalse((out/'hotpaths.bt').exists())
            self.assertTrue((moved/'INCOMPLETE').exists())

    def test_lock_hold_requires_complete_unambiguous_wrapper_group(self):
        raw = '0001 T nv_rs_rmapi_node_lock\n0002 T nv_rs_rmapi_node_trylock\n0003 T nv_rs_rmapi_node_unlock\n'
        plan = p.resolve(raw)
        self.assertTrue(plan['lock_hold_available'])
        script = p.program(plan, 30)
        self.assertIn('kretprobe:nvidia_rs:nv_rs_rmapi_node_trylock', script)
        self.assertIn('if (retval != 0)', script)
        self.assertIn('kprobe:nvidia_rs:nv_rs_rmapi_node_unlock', script)
        self.assertIn('@wrapper_hold_ns = hist', script)
        self.assertIn('@wrapper_unmatched_unlock', script)
        self.assertIn('@wrapper_duplicate_acquire', script)
        self.assertIn('clear(@wrapper_held_since)', script)
        for bad in (raw.replace('0003 T nv_rs_rmapi_node_unlock\n',''),raw+'0004 t nv_rs_rmapi_node_trylock\n'):
            partial = p.resolve(bad)
            self.assertFalse(partial['lock_hold_available'])
            self.assertNotIn('@wrapper_hold_ns', p.program(partial, 30))

    def test_lock_group_rejects_modified_symbol(self):
        plan = p.resolve('0001 T nv_rs_rmapi_node_lock\n0002 T nv_rs_rmapi_node_trylock\n0003 T nv_rs_rmapi_node_unlock')
        plan['lock_hold_targets']['unlock'] = '*'
        with self.assertRaises(ValueError):
            p.program(plan, 30)
