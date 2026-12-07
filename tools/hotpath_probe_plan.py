#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Generate an offline, exact-module symbol plan and optional bpftrace program.

Does not attach probes, elevate privileges, or load modules. Requires a
separately authorized test environment for live tracing. Inclusive timings
include scheduling/waits and overlap; never sum them as total driver cost.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import shutil
import tempfile

TARGETS = {
    'rmapi_ioctl': r'nv_rs_rmapi_ioctl',
    'rmapi_lock_wrapper': r'nv_rs_rmapi_node_lock',
    'gsp_rpc': r'_R[A-Za-z0-9_]*Ga10xGsp[0-9]+rpc',
    'gsp_rpc_staged': r'_R[A-Za-z0-9_]*Ga10xGsp[0-9]+rpc_inplace_staged',
    'uvm_dma_translate': r'nv_rs_uvm_cpu_to_dma',
    'uvm_dma_find': r'nv_rs_uvm_dma_find',
    'uvm_fault_service': r'nv_rs_uvm_service_replayable_faults',
}


def resolve(nm_output):
    symbols = []
    for line in nm_output.splitlines():
        fields = line.split()
        if len(fields) == 3 and fields[1] in ('t', 'T') and re.fullmatch(r'[A-Za-z0-9_]+', fields[2]):
            symbols.append(fields[2])
    targets, missing, ambiguous = {}, [], {}
    for name, pattern in TARGETS.items():
        matches = [s for s in symbols if re.fullmatch(pattern, s)]
        if len(matches) == 1:
            targets[name] = matches[0]
        elif not matches:
            missing.append(name)
        else:
            ambiguous[name] = matches
    return {'targets': targets, 'missing': missing, 'ambiguous': ambiguous}


def program(plan, seconds):
    if type(seconds) is not int or not 1 <= seconds <= 120:
        raise ValueError('duration must be 1..120 seconds')
    if not plan['targets']:
        raise ValueError('no exact targets')
    blocks = ['// bpftrace 0.24 syntax; run only on a dedicated authorized test GPU.\n// Inclusive wall time; nested calls counted separately, not double timed.']
    for label, symbol in plan['targets'].items():
        if label not in TARGETS or not re.fullmatch(TARGETS[label], symbol):
            raise ValueError('unexpected probe target')
        blocks.append(f'''kprobe:nvidia_rs:{symbol}
{{
    @entered["{label}"] = count();
    if (@depth_{label}[tid(init)] == 0) {{ @start_{label}[tid(init)] = nsecs; }}
    else {{ @nested["{label}"] = count(); }}
    @depth_{label}[tid(init)] = @depth_{label}[tid(init)] + 1;
}}
kretprobe:nvidia_rs:{symbol}
{{
    @returned["{label}"] = count();
    if (@depth_{label}[tid(init)] == 0) {{ @unmatched["{label}"] = count(); }}
    else {{
        @depth_{label}[tid(init)] = @depth_{label}[tid(init)] - 1;
        if (@depth_{label}[tid(init)] == 0) {{
            $delta = nsecs - @start_{label}[tid(init)];
            @wall_ns["{label}"] = hist($delta);
            @total_wall_ns["{label}"] = sum($delta);
            @completed_outer["{label}"] = count();
            delete(@start_{label}, tid(init));
            delete(@depth_{label}, tid(init));
        }}
    }}
}}''')
    blocks.append(f'interval:s:{seconds} {{ exit(); }}')
    # Do not print thread identifiers or in-progress timestamps.
    blocks.append('END {\n' + '\n'.join(f'    clear(@start_{label}); clear(@depth_{label});' for label in plan['targets']) + '\n}')
    return '\n\n'.join(blocks) + '\n'


def module_snapshot(module):
    # Bind symbol extraction to the exact same private bytes as the digest.
    # A replacement of the original path cannot change either observation.
    with tempfile.TemporaryDirectory(prefix='nvdriver-probe-plan-') as tmp:
        snapshot = Path(tmp) / 'nvidia_rs.ko'
        shutil.copyfile(module, snapshot)
        digest = hashlib.sha256(snapshot.read_bytes()).hexdigest()
        raw = subprocess.check_output(['nm', '--defined-only', str(snapshot)], text=True)
        return raw, digest


def publish_plan(out, plan, script):
    if plan['script_sha256'] != hashlib.sha256(script.encode()).hexdigest():
        raise ValueError('script digest mismatch')
    # Reserve the destination exclusively. A durable incomplete marker remains
    # until both fully serialized artifacts have been published; publish the
    # manifest first, so a failed run cannot expose a script without a plan.
    out.mkdir(parents=True, exist_ok=False)
    marker = out / 'INCOMPLETE'
    with marker.open('x') as f:
        f.write('Incomplete; do not run any probe from this directory.\n')
        f.flush()
        os.fsync(f.fileno())
    with tempfile.TemporaryDirectory(prefix='.staging-', dir=out) as tmp:
        staged = Path(tmp)
        for name, data in (('plan.json', json.dumps(plan, indent=2)+'\n'), ('hotpaths.bt', script)):
            with (staged/name).open('x') as f:
                f.write(data)
                f.flush()
                os.fsync(f.fileno())
        os.link(staged/'plan.json', out/'plan.json')
        os.link(staged/'hotpaths.bt', out/'hotpaths.bt')
    dfd = os.open(out, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(dfd)
        marker.unlink()
        os.fsync(dfd)
    finally:
        os.close(dfd)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('module', type=Path)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--seconds', type=int, default=30)
    a = p.parse_args()
    if a.module.name != 'nvidia_rs.ko':
        p.error('expected an uncompressed nvidia_rs.ko')
    raw, digest = module_snapshot(a.module)
    plan = resolve(raw)
    script = program(plan, a.seconds)
    plan.update(schema=1, module_sha256=digest,
                script_sha256=hashlib.sha256(script.encode()).hexdigest(), duration_s=a.seconds,
                scope='Offline symbol plan only; check exact loaded module identity, probe availability and losses on a dedicated test host. Wrapper lock timing excludes direct mutex callers. UVM lookup is not DMA engine time. RPC latency includes firmware waits; overlapping inclusive spans cannot be summed.')
    publish_plan(a.out, plan, script)
    print(json.dumps(plan, indent=2))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
