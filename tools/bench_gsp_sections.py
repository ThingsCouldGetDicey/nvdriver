#!/usr/bin/env python3
"""Build and compare actual pinned arena implementations, with a mock backend."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile

ROOT=Path(__file__).resolve().parents[1]
HARNESS=ROOT/'tools/bench_gsp_sections.rs'
SRC='src/nvidia/src/gpu/gsp_image.rs'

def sha(x):return hashlib.sha256(x).hexdigest()
def validate_oracle(proof):
 if proof['baseline'] != proof['candidate'] or len(proof['baseline'].splitlines()) < 1024:
  raise ValueError('differential oracle output mismatch or incomplete coverage')

def main():
 p=argparse.ArgumentParser(description=__doc__);p.add_argument('base');p.add_argument('--pairs',type=int,default=9);a=p.parse_args();base=subprocess.check_output(['git','rev-parse',a.base],cwd=ROOT,text=True).strip();head=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip();cpu=min(os.sched_getaffinity(0));cases=[]
 with tempfile.TemporaryDirectory(prefix='nvdriver-gsp-bench-') as tmp:
  d=Path(tmp);old=d/'baseline';bins={};compilers={}
  subprocess.run(['git','worktree','add','--detach',str(old),base],cwd=ROOT,check=True,stdout=subprocess.DEVNULL)
  try:
   for name,src in [('baseline',old),('candidate',ROOT)]:
    compilers[name]=subprocess.check_output(['rustc','--version','--verbose'],cwd=src,text=True)
    target=d/f'target-{name}'
    example=src/'src/nvidia/examples/bench_gsp_sections.rs';example.parent.mkdir(exist_ok=True)
    if example.exists():raise RuntimeError('benchmark example path already exists')
    example.write_bytes(HARNESS.read_bytes())
    try:
     subprocess.run(['cargo','build','-p','nv-rs-core','--release','--example','bench_gsp_sections','--target-dir',str(target)],cwd=src,check=True,stdout=subprocess.DEVNULL)
     b=d/name if name!='baseline' else d/'baseline-bin'
     import shutil
     shutil.copy2(target/'release/examples/bench_gsp_sections',b);bins[name]=b
    finally:example.unlink()
   os.sched_setaffinity(0,{cpu})
   proof={name:subprocess.check_output([str(b),'verify']) for name,b in bins.items()}
   validate_oracle(proof)
   for n,long,pattern in [(1,0,'hit'),(1,0,'miss'),(4,0,'hit'),(4,0,'miss'),(32,0,'hit'),(32,0,'miss'),(126,0,'hit'),(126,0,'miss'),(32,256,'hit'),(32,256,'miss')]:
    pairs=[]
    for i in range(a.pairs):
     row={}
     for name in (['baseline','candidate'] if i%2==0 else ['candidate','baseline']):row[name]=list(map(float,subprocess.check_output([str(bins[name]),str(n),str(long),pattern],text=True).split()))
     pairs.append(row)
    summary={}
    for name in bins:
     x=sorted(v for p in pairs for v in p[name]);summary[name]={'median_ns':statistics.median(x),'p99_batch_mean_ns':x[(99*len(x)+99)//100-1]}
    cases.append({'sections':n,'extra_name_bytes':long,'pattern':pattern,'pairs':pairs,'summary':summary})
  finally:subprocess.run(['git','worktree','remove','--force',str(old)],cwd=ROOT,check=True)
 print(json.dumps({'base':base,'candidate_head':head,'base_source_sha256':sha(subprocess.check_output(['git','show',f'{base}:{SRC}'],cwd=ROOT)),'candidate_source_sha256':sha((ROOT/SRC).read_bytes()),'harness_sha256':sha(HARNESS.read_bytes()),'script_sha256':sha(Path(__file__).read_bytes()),'cpu':cpu,'host':platform.platform(),'rustc':compilers['candidate'],'compilers':compilers,'oracle_comparisons':1024,'oracle_sha256':sha(proof['baseline']),'method':'actual ELF section lookup, synthetic valid and malformed fixtures, alternating paired processes, p99 batch means; no GPU measurements','cases':cases},indent=2))
if __name__=='__main__':main()
