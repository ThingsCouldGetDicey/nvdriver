use super::capability_contract::{ComponentId, ComponentKind as K, InterfaceVersion, Requirement};
use super::component_manifest::{
    BindError, BoundPlan, DeviceScope, Firmware, Implementation, Manifest, Policy,
};
use super::gsp_runtime_plan::{Stage, StartupPlan};

/// Exact interface identity for the existing startup execution seam.
/// Multiple memory instances distinguish the ordered providers, not GPU engines.
pub const fn requirement(stage: Stage) -> Requirement {
    let (kind, instance) = match stage {
        Stage::Memory { .. } => (K::Memory, 0),
        Stage::Bar1(_) => (K::Memory, 1),
        Stage::SystemMemory => (K::Memory, 2),
        Stage::Graphics => (K::Graphics, 0),
        Stage::DeviceInfo => (K::Scheduler, 0),
        Stage::Display => (K::Display, 0),
        Stage::Telemetry(_) => (K::PowerThermal, 0),
        Stage::CopyClassDatabase => (K::Copy, 0),
        Stage::Events => (K::InterruptReset, 0),
    };
    Requirement {
        component: ComponentId { kind, instance },
        version: InterfaceVersion { major: 1, minor: 0 },
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReviewedError<E> {
    EvidenceMissing,
    Binding(BindError),
    InvalidStartup,
    Provider(E),
}

/// Preflight the entire startup before calling even the first provider.
/// Caller owns verified live evidence, device lifetime and cleanup. The
/// manifest cannot authenticate evidence by itself. Never construct one
/// from placeholders in the kernel. No new hardware admission is implied.
pub fn execute_reviewed<E>(
    scope: DeviceScope,
    manifest: &Manifest<'_>,
    order: &[Requirement],
    providers: &[Implementation<'_, Stage>],
    invoke: impl FnMut(Stage) -> Result<(), E>,
) -> Result<(), ReviewedError<E>> {
    // A split-RM startup necessarily follows firmware boot. Reject missing
    // digest sentinels; nonzero hashes are not by themselves proof.
    let Firmware::Verified {
        image_digest,
        abi_digest,
    } = scope.firmware
    else {
        return Err(ReviewedError::EvidenceMissing);
    };
    if image_digest == [0; 32]
        || abi_digest == [0; 32]
        || scope.topology_digest == [0; 32]
        || scope.board_limits_digest == [0; 32]
    {
        return Err(ReviewedError::EvidenceMissing);
    }
    let bound = BoundPlan::new(
        manifest,
        scope,
        order,
        order,
        Policy::PhysicallyQualified,
        providers,
    )
    .map_err(ReviewedError::Binding)?;
    let stage = |index: usize| -> Result<Stage, ReviewedError<E>> {
        let r = *order.get(index).ok_or(ReviewedError::InvalidStartup)?;
        let s = *bound.provider(scope, r).map_err(ReviewedError::Binding)?;
        if requirement(s) != r {
            return Err(ReviewedError::InvalidStartup);
        }
        Ok(s)
    };
    let Stage::Memory { v3, copy } = stage(0)? else {
        return Err(ReviewedError::InvalidStartup);
    };
    let Stage::Bar1(bar1) = stage(1)? else {
        return Err(ReviewedError::InvalidStartup);
    };
    let Stage::Telemetry(telemetry) = stage(6)? else {
        return Err(ReviewedError::InvalidStartup);
    };
    let plan = StartupPlan::from_reviewed_choices(v3, copy, bar1, telemetry);
    let mut i = 0;
    plan.execute(|expected| {
        if stage(i)? != expected {
            return Err(ReviewedError::InvalidStartup);
        }
        i += 1;
        Ok(())
    })?;
    if i != order.len() {
        return Err(ReviewedError::InvalidStartup);
    }
    // The same executor used by boot_rm; no second lifecycle authority.
    plan.execute(invoke).map_err(ReviewedError::Provider)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::super::gsp_runtime_plan::{Bar1Setup, CopySetup, TelemetrySetup};
    use super::super::{
        capability_contract::{Activation, Capability, Contract, Qualification},
        chip_arch::BootId,
        component_manifest::Candidate,
        gv100::load::access::PciAddress,
    };
    use super::*;
    use core::num::NonZeroU64;
    use std::vec::Vec;

    fn scope() -> DeviceScope {
        DeviceScope {
            pci: PciAddress {
                domain: 0,
                bus: 1,
                slot: 0,
                function: 0,
            },
            generation: NonZeroU64::new(1).unwrap(),
            chip: BootId::decode(0, 0x3f100000),
            product: 0xffff,
            subsystem_vendor: 0xffff,
            subsystem_device: 0xffff,
            firmware: Firmware::Verified {
                image_digest: [1; 32],
                abi_digest: [2; 32],
            },
            topology_digest: [3; 32],
            board_limits_digest: [4; 32],
        }
    }
    fn fixture(
        s: DeviceScope,
        stages: &[Stage],
        q: Qualification,
        order: &[Requirement],
        actual: DeviceScope,
        fail: Option<usize>,
    ) -> (Result<(), ReviewedError<i32>>, Vec<Stage>) {
        let entries = stages
            .iter()
            .enumerate()
            .map(|(i, st)| {
                let r = requirement(*st);
                // Explicit dependency on the preceding stage.
                Candidate {
                    scope: s,
                    contract: Contract {
                        component: r.component,
                        version: r.version,
                        requires: if i == 0 { &[] } else { &order[i - 1..i] },
                    },
                    capability: Capability::Compatible {
                        activation: Activation::Disabled,
                        qualification: q,
                    },
                }
            })
            .collect::<Vec<_>>();
        let m = Manifest::new(s, &entries).unwrap();
        let providers = stages
            .iter()
            .map(|st| Implementation {
                scope: s,
                requirement: requirement(*st),
                provider: st,
            })
            .collect::<Vec<_>>();
        let mut calls = Vec::new();
        let result = execute_reviewed(actual, &m, order, &providers, |st| {
            calls.push(st);
            if fail == Some(calls.len()) {
                Err(-12)
            } else {
                Ok(())
            }
        });
        (result, calls)
    }
    const STAGES: [Stage; 9] = [
        Stage::Memory {
            v3: true,
            copy: CopySetup::ClassDatabase,
        },
        Stage::Bar1(Bar1Setup::Standard),
        Stage::SystemMemory,
        Stage::Graphics,
        Stage::DeviceInfo,
        Stage::Display,
        Stage::Telemetry(TelemetrySetup::SuppressedForGmc),
        Stage::CopyClassDatabase,
        Stage::Events,
    ];
    #[test]
    fn reviewed_plan_uses_shared_executor_and_propagates_failure() {
        let s = scope();
        let order = STAGES.map(requirement);
        // Synthetic caller-attested Physical flag tests the policy boundary;
        // this is not actual hardware qualification.
        let (result, calls) = fixture(s, &STAGES, Qualification::Physical, &order, s, None);
        assert_eq!(result, Ok(()));
        assert_eq!(calls, STAGES);
        for i in 1..=STAGES.len() {
            let (result, calls) = fixture(s, &STAGES, Qualification::Physical, &order, s, Some(i));
            assert_eq!(result, Err(ReviewedError::Provider(-12)));
            assert_eq!(calls, &STAGES[..i]);
        }
    }
    #[test]
    fn legacy_copy_policy_requires_no_copy_stage() {
        let s = scope();
        let mut stages = STAGES.to_vec();
        stages[0] = Stage::Memory {
            v3: false,
            copy: CopySetup::Legacy,
        };
        let order = stages.iter().copied().map(requirement).collect::<Vec<_>>();
        let (result, calls) = fixture(s, &stages, Qualification::Physical, &order, s, None);
        assert_eq!(result, Err(ReviewedError::InvalidStartup));
        assert!(calls.is_empty());
        stages.remove(7);
        let order = stages.iter().copied().map(requirement).collect::<Vec<_>>();
        let (result, calls) = fixture(s, &stages, Qualification::Physical, &order, s, None);
        assert_eq!(result, Ok(()));
        assert_eq!(calls, stages);
    }

    #[test]
    fn exact_identity_and_version_are_required_before_dispatch() {
        let s = scope();
        let mut order = STAGES.map(requirement);
        let other_firmware = DeviceScope {
            firmware: Firmware::Verified {
                image_digest: [5; 32],
                abi_digest: [2; 32],
            },
            ..s
        };
        let no_firmware = DeviceScope {
            firmware: Firmware::VerifiedNoFirmware,
            ..s
        };
        let other_board = DeviceScope {
            board_limits_digest: [6; 32],
            ..s
        };
        for actual in [other_firmware, no_firmware, other_board] {
            let (result, calls) =
                fixture(s, &STAGES, Qualification::Physical, &order, actual, None);
            assert!(result.is_err());
            assert!(calls.is_empty());
        }
        order[0].version.minor = 1;
        let (result, calls) = fixture(s, &STAGES, Qualification::Physical, &order, s, None);
        assert!(result.is_err());
        assert!(calls.is_empty());
    }

    #[test]
    fn incomplete_offline_foreign_and_wrong_order_never_invoke_provider() {
        let s = scope();
        let order = STAGES.map(requirement);
        let stale = DeviceScope {
            generation: NonZeroU64::new(2).unwrap(),
            ..s
        };
        let missing = DeviceScope {
            topology_digest: [0; 32],
            ..s
        };
        for (actual, q) in [
            (s, Qualification::Offline),
            (stale, Qualification::Physical),
            (missing, Qualification::Physical),
        ] {
            let (result, calls) = fixture(s, &STAGES, q, &order, actual, None);
            assert!(result.is_err());
            assert!(calls.is_empty());
        }
        let mut wrong = STAGES;
        wrong.swap(3, 4);
        let (result, calls) = fixture(
            s,
            &wrong,
            Qualification::Physical,
            &wrong.map(requirement),
            s,
            None,
        );
        assert_eq!(result, Err(ReviewedError::InvalidStartup));
        assert!(calls.is_empty());
        let short = &STAGES[..8];
        let (result, calls) = fixture(s, short, Qualification::Physical, &order[..8], s, None);
        assert_eq!(result, Err(ReviewedError::InvalidStartup));
        assert!(calls.is_empty());
    }
}
