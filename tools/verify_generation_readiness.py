#!/usr/bin/env python3
"""End-to-end synthetic generation-readiness regression. No physical GPU I/O."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

import generation_integration as generation

ROOT = Path(__file__).resolve().parents[1]

RUST = r'''
use std::num::NonZeroU64;
use nv_rs_abi::NvStatus;
use nv_rs_core::{
    gpu::{
        bringup::ExecutedStatus,
        capability_contract::{Activation, Capability, Qualification},
        chip_arch::BootId,
        class_list_gmc::{admitted_class_db, class_list, local_class_db, Eng, Engines, ReportedEngine, LOCAL_CLASS_CHIPS},
        component_manifest::{BindError, BoundPlan, Candidate, DeviceScope, Firmware, Implementation, Manifest, Policy},
        engine_set::{Binding, Bodies, Callback, Class, Construction, Dispatcher, EngineSet, List, Order, Slot},
        gv100::load::access::PciAddress,
    },
    profile::{ChipClasses, PROFILES},
};
include!("contracts.rs");

#[derive(Default)]
struct Context { ready: bool, callbacks: usize }
type Provider = fn(&mut Context);

struct Evidence(bool);
impl Engines for Evidence {
    fn in_fifo(&self, _: u32) -> bool { false }
    fn in_caps(&self, t: u32) -> bool { t == 80 && self.0 }
}

#[derive(Default)]
struct SimulatedBodies { calls: Vec<Callback> }
impl Bodies for SimulatedBodies {
    fn call(&mut self, callback: &Callback, _: u32) -> Result<ExecutedStatus, NvStatus> {
        self.calls.push(*callback);
        Ok(ExecutedStatus::completed(NvStatus::OK))
    }
    fn is_present(&mut self, _: &Callback) -> Result<bool, NvStatus> { Err(NvStatus::NOT_SUPPORTED) }
    fn gpu_slot_128(&mut self, _: u32) -> Result<bool, NvStatus> { Ok(true) }
}
fn memory(ctx: &mut Context) { assert!(!ctx.ready); ctx.ready = true; }
fn extension(ctx: &mut Context) {
    assert!(ctx.ready);
    static ROWS: [(u32, Eng); 2] = [(0xf001, Eng::Gpu), (0xf002, Eng::Reported(ReportedEngine::Caps(80)))];
    let identity = BootId::decode(0, TARGET_BOOT42);
    let rows = [ChipClasses { name: "synthetic", chip_id: identity.chip_id, classes: &ROWS }];
    assert!(admitted_class_db(&rows, LOCAL_CLASS_CHIPS, identity.architecture, identity.implementation).is_none());
    // Test-only explicit admission, never a production permission update.
    let db = admitted_class_db(&rows, &[identity.chip_id], identity.architecture, identity.implementation).unwrap();
    let mut out = [0; 2];
    assert_eq!(class_list(db, &Evidence(false), &mut out), Ok(1));
    assert_eq!(class_list(db, &Evidence(true), &mut out), Ok(2));
    assert_eq!(out, [0xf001, 0xf002]);

    let id = 0x00ff_ffff;
    let mut stage = [None; 14];
    for slot in [Slot::PreInitLocked, Slot::Load, Slot::Unload, Slot::StateDestroy] {
        stage[slot.index()] = Some(Binding { wrapper: 0xff00_0001, body: id, hal_slot: 0 });
    }
    let classes = [Class { class_id: id, name: "synthetic", gpu_offset: 0, fields: 1, early: false, gv100_instances: 0, stage }];
    let mut set = EngineSet::build(&[Order { class_id: id, flags: 15 }], |_| 1, |_| Construction::Constructed).unwrap();
    let mut bodies = SimulatedBodies::default();
    let mut d = Dispatcher::with_classes(&mut set, &mut bodies, &classes).unwrap();
    for (list, slot) in [(List::Init, Slot::PreInitLocked), (List::Load, Slot::Load), (List::Unload, Slot::Unload), (List::Destroy, Slot::StateDestroy)] {
        let descriptors = d.set.list(list).to_vec();
        for descriptor in descriptors {
            assert_eq!(d.stage(descriptor, slot, 0), Ok(ExecutedStatus::completed(NvStatus::OK)));
        }
    }
    assert_eq!(d.bodies.calls.len(), 4);
    ctx.callbacks = d.bodies.calls.len();
}

fn main() {
    let scope = DeviceScope {
        pci: PciAddress { domain: 0, bus: 1, slot: 1, function: 0 },
        generation: NonZeroU64::new(1).unwrap(),
        chip: BootId::decode(0, TARGET_BOOT42),
        product: 0xffff, subsystem_vendor: 0xffff, subsystem_device: 0xffff,
        firmware: Firmware::VerifiedNoFirmware,
        topology_digest: [1; 32], board_limits_digest: [2; 32],
    };
    assert_eq!(CONTRACTS.len(), 2);
    let candidates = CONTRACTS.iter().map(|c| Candidate {
        scope, contract: *c,
        capability: Capability::Compatible { activation: Activation::Disabled, qualification: Qualification::Offline },
    }).collect::<Vec<_>>();
    let m = Manifest::new(scope, &candidates).unwrap();
    let memory_provider: Provider = memory;
    let extension_provider: Provider = extension;
    let providers = ORDER.iter().map(|r| Implementation {
        scope, requirement: *r,
        provider: match r.component.kind {
            ComponentKind::Memory => &memory_provider,
            ComponentKind::Extension { namespace: 1, kind: 42 } => &extension_provider,
            _ => panic!("unexpected synthetic contract"),
        }
    }).collect::<Vec<_>>();
    let b = BoundPlan::new(&m, scope, ORDER, ORDER, Policy::CompatibilityOnly, &providers).unwrap();
    let mut ctx = Context::default();
    for r in b.order(scope).unwrap() { b.provider(scope, *r).unwrap()(&mut ctx); }
    assert_eq!(ctx.callbacks, 4);
    let stale = DeviceScope { generation: NonZeroU64::new(2).unwrap(), ..scope };
    assert_eq!(b.provider(stale, ORDER[0]), Err(BindError::ForeignScope));
    assert!(BoundPlan::new(&m, scope, ORDER, ORDER, Policy::PhysicallyQualified, &providers).is_err());

    let mut baseline_cases = 0;
    for p in PROFILES {
        for a in 0..64u32 {
            for i in 0..16u32 {
                let old = if a == 0x19 {
                    p.class_db.iter().find(|r| r.chip_id == 0x190 | i).map(|r| r.classes)
                } else { None };
                assert_eq!(local_class_db(p, a << 4, i), old);
                baseline_cases += 1;
            }
        }
    }
    println!("generated contracts={}, simulated lifecycle callbacks={}, unchanged historical route selections={}", CONTRACTS.len(), ctx.callbacks, baseline_cases);
}
'''


def main():
    root = ROOT
    base = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    plan = generation.create(root, base, "17:2", "3f:1")
    target = Path(os.environ.get("CARGO_TARGET_DIR", str(root / "target"))).resolve()
    target.mkdir(parents=True, exist_ok=True)
    # Observation file must be repo-relative; keep it in an ignored worktree directory.
    (root / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="generation-readiness-", dir=root / "target") as tmp:
        p = Path(tmp)
        db = p / "class-db.json"
        db.write_text(json.dumps({"source_version": "synthetic-fixture",
            "chips": {"GA102": [["OLD", 1, "ENG_GPU", None]], "FX101": [["OLD", 1, "ENG_GPU", None], ["NEW", 2, "ENG_SYNTHETIC", 0]]},
            "chip_ids": {"GA102": 0x172, "FX101": 0x3f1},
            "unknown_engine_kinds": [["FX101", "ENG_SYNTHETIC"]]}))
        plan = generation.observe(root, plan, db)
        if generation.check(root, plan)["decisions"]["unknown"] != 11:
            raise RuntimeError("observation unexpectedly promoted unknown components")
        ref = plan["class_observation"]["evidence"]
        for c in plan["components"]:
            if c["kind"] == "memory":
                c.update(decision="reuse", interface=[1, 0], reference_interface=[1, 0],
                         evidence=[ref], note="Synthetic provider reuse, not physical evidence")
            else:
                c.update(decision="absent", evidence=[ref], note="Not part of this deliberately minimal synthetic fixture")
        plan["components"].append(dict(kind="extension:1:42", instance=0, decision="new",
             interface=[1, 0], evidence=[ref], note="Synthetic provider, not real engine semantics",
             requires=[dict(kind="memory", instance=0, interface=[1, 0])]))
        rendered = generation.render(root, plan)
        (p / "src").mkdir()
        (p / "src/contracts.rs").write_text(rendered)
        (p / "src/main.rs").write_text(RUST)
        (p / "Cargo.toml").write_text(
            '[package]\nname = "nvdriver-generation-readiness"\nversion = "0.0.0"\nedition = "2024"\n'
            '[dependencies]\nnv-rs-core = { path = ' + json.dumps(str(root / "src/nvidia")) + ' }\n'
            'nv-rs-abi = { path = ' + json.dumps(str(root / "src/common/abi")) + ' }\n[workspace]\n')
        result = subprocess.run([os.environ.get("CARGO", "cargo"), "run", "--quiet", "--offline",
            "--manifest-path", str(p / "Cargo.toml")], cwd=root, env=dict(os.environ, CARGO_TARGET_DIR=str(target)),
            check=True, capture_output=True, text=True)
        print(result.stdout.strip())
        print("source_sha256=" + hashlib.sha256(rendered.encode()).hexdigest())
        print("Scope: synthetic generated-provider integration only; no physical support asserted.")


if __name__ == "__main__":
    main()
