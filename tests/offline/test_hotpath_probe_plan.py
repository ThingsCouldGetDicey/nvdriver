import importlib.util
from pathlib import Path
import unittest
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
