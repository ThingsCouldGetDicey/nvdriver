//! Offline per-device composition candidates; no hardware activation or dispatch.
use super::capability_contract::{Capability, ComponentId, Contract, Requirement};
use super::{chip_arch::BootId, gv100::load::access::PciAddress};
use core::num::NonZeroU64;

/// Firmware identity and interface evidence must be explicit; "unknown" never
/// matches a verified no-firmware path. Hashes are supplied by the evidence owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Firmware {
    VerifiedNoFirmware,
    Verified {
        image_digest: [u8; 32],
        abi_digest: [u8; 32],
    },
}

/// Evidence scope includes a generation to prevent stale reuse after rebind.
/// Topology and limits digests represent externally verified board facts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceScope {
    pub pci: PciAddress,
    pub generation: NonZeroU64,
    pub chip: BootId,
    pub product: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub firmware: Firmware,
    pub topology_digest: [u8; 32],
    pub board_limits_digest: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Candidate<'a> {
    pub scope: DeviceScope,
    pub contract: Contract<'a>,
    pub capability: Capability,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Policy {
    CompatibilityOnly,
    PhysicallyQualified,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    ForeignScope,
    Duplicate(ComponentId),
    Missing(ComponentId),
    VersionMismatch(ComponentId),
    Unavailable(ComponentId),
    Unqualified(ComponentId),
}

/// A validated, immutable view of exactly one device's component metadata.
/// Does not establish that the caller's evidence is authentic or current.
pub struct Manifest<'a> {
    scope: DeviceScope,
    entries: &'a [Candidate<'a>],
}

impl<'a> Manifest<'a> {
    pub fn new(scope: DeviceScope, entries: &'a [Candidate<'a>]) -> Result<Self, Error> {
        for (i, entry) in entries.iter().enumerate() {
            if entry.scope != scope {
                return Err(Error::ForeignScope);
            }
            if entries[..i]
                .iter()
                .any(|p| p.contract.component == entry.contract.component)
            {
                return Err(Error::Duplicate(entry.contract.component));
            }
        }
        Ok(Self { scope, entries })
    }

    fn find(&self, required: Requirement, policy: Policy) -> Result<&Candidate<'a>, Error> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.contract.component == required.component)
            .ok_or(Error::Missing(required.component))?;
        if !entry.contract.matches(required) {
            return Err(Error::VersionMismatch(required.component));
        }
        if !entry.capability.compatible() {
            return Err(Error::Unavailable(required.component));
        }
        if policy == Policy::PhysicallyQualified && !entry.capability.physically_qualified() {
            return Err(Error::Unqualified(required.component));
        }
        Ok(entry)
    }

    /// Resolve a single required component and its immediate dependencies.
    /// This is candidate selection only. Transitive/cyclic dependency validation
    /// and lifecycle ordering are separate gates before any activation.
    pub fn resolve(
        &self,
        scope: DeviceScope,
        required: Requirement,
        policy: Policy,
    ) -> Result<&Candidate<'a>, Error> {
        if scope != self.scope {
            return Err(Error::ForeignScope);
        }
        let entry = self.find(required, policy)?;
        for dep in entry.contract.requires {
            self.find(*dep, policy)?;
        }
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::super::capability_contract::{
        Activation, ComponentKind, InterfaceVersion, Qualification,
    };
    use super::*;

    const VERSION: InterfaceVersion = InterfaceVersion { major: 1, minor: 0 };
    const MEM: ComponentId = ComponentId {
        kind: ComponentKind::Memory,
        instance: 0,
    };
    const NEW: ComponentId = ComponentId {
        kind: ComponentKind::Extension {
            namespace: 1,
            kind: 42,
        },
        instance: 0,
    };
    const DEP: [Requirement; 1] = [Requirement {
        component: MEM,
        version: VERSION,
    }];

    fn scope(slot: u8) -> DeviceScope {
        DeviceScope {
            pci: PciAddress {
                domain: 0,
                bus: 1,
                slot,
                function: 0,
            },
            generation: NonZeroU64::new(1).unwrap(),
            chip: BootId::decode(0, 0x1720_0000),
            product: 1,
            subsystem_vendor: 2,
            subsystem_device: 3,
            firmware: Firmware::Verified {
                image_digest: [1; 32],
                abi_digest: [2; 32],
            },
            topology_digest: [3; 32],
            board_limits_digest: [4; 32],
        }
    }
    fn entry<'a>(
        scope: DeviceScope,
        id: ComponentId,
        deps: &'a [Requirement],
        qualification: Qualification,
    ) -> Candidate<'a> {
        Candidate {
            scope,
            contract: Contract {
                component: id,
                version: VERSION,
                requires: deps,
            },
            capability: Capability::Compatible {
                activation: Activation::Disabled,
                qualification,
            },
        }
    }
    fn req(id: ComponentId) -> Requirement {
        Requirement {
            component: id,
            version: VERSION,
        }
    }

    #[test]
    fn synthetic_component_reuses_memory_contract() {
        let s = scope(1);
        let entries = [
            entry(s, NEW, &DEP, Qualification::Offline),
            entry(s, MEM, &[], Qualification::Offline),
        ];
        let m = Manifest::new(s, &entries).unwrap();
        assert_eq!(
            m.resolve(s, req(NEW), Policy::CompatibilityOnly),
            Ok(&entries[0])
        );
        assert_eq!(
            m.resolve(s, req(NEW), Policy::PhysicallyQualified),
            Err(Error::Unqualified(NEW))
        );
        let reversed = [entries[1], entries[0]];
        assert_eq!(
            Manifest::new(s, &reversed)
                .unwrap()
                .resolve(s, req(NEW), Policy::CompatibilityOnly),
            Ok(&entries[0])
        );
    }

    #[test]
    fn exact_identity_rejects_foreign_and_stale_contexts() {
        let s = scope(1);
        let entries = [entry(s, MEM, &[], Qualification::Physical)];
        let m = Manifest::new(s, &entries).unwrap();
        for wrong in [
            scope(2),
            DeviceScope {
                generation: NonZeroU64::new(2).unwrap(),
                ..s
            },
            DeviceScope {
                chip: BootId::decode(0, 0x1920_0000),
                ..s
            },
            DeviceScope {
                firmware: Firmware::VerifiedNoFirmware,
                ..s
            },
            DeviceScope {
                firmware: Firmware::Verified {
                    image_digest: [1; 32],
                    abi_digest: [9; 32],
                },
                ..s
            },
            DeviceScope {
                topology_digest: [9; 32],
                ..s
            },
            DeviceScope {
                board_limits_digest: [9; 32],
                ..s
            },
            DeviceScope {
                subsystem_device: 4,
                ..s
            },
        ] {
            assert_eq!(
                m.resolve(wrong, req(MEM), Policy::CompatibilityOnly),
                Err(Error::ForeignScope)
            );
            assert!(matches!(
                Manifest::new(wrong, &entries),
                Err(Error::ForeignScope)
            ));
        }
    }

    #[test]
    fn mixed_devices_remain_isolated() {
        let a = scope(1);
        let b = DeviceScope {
            chip: BootId::decode(0, 0x1920_0000),
            ..scope(2)
        };
        let ae = [entry(a, MEM, &[], Qualification::Physical)];
        let be = [entry(b, MEM, &[], Qualification::Offline)];
        let am = Manifest::new(a, &ae).unwrap();
        let bm = Manifest::new(b, &be).unwrap();
        assert!(am.resolve(a, req(MEM), Policy::PhysicallyQualified).is_ok());
        assert_eq!(
            bm.resolve(b, req(MEM), Policy::PhysicallyQualified),
            Err(Error::Unqualified(MEM))
        );
        assert_eq!(
            am.resolve(b, req(MEM), Policy::CompatibilityOnly),
            Err(Error::ForeignScope)
        );
    }

    #[test]
    fn missing_wrong_version_absent_and_duplicate_fail_closed() {
        let s = scope(1);
        let new = entry(s, NEW, &DEP, Qualification::Physical);
        let mem = entry(s, MEM, &[], Qualification::Physical);
        let only = [new];
        assert_eq!(
            Manifest::new(s, &only)
                .unwrap()
                .resolve(s, req(NEW), Policy::CompatibilityOnly),
            Err(Error::Missing(MEM))
        );
        let wrong = [
            new,
            Candidate {
                contract: Contract {
                    version: InterfaceVersion { major: 2, minor: 0 },
                    ..mem.contract
                },
                ..mem
            },
        ];
        assert_eq!(
            Manifest::new(s, &wrong)
                .unwrap()
                .resolve(s, req(NEW), Policy::CompatibilityOnly),
            Err(Error::VersionMismatch(MEM))
        );
        for capability in [
            Capability::Unknown,
            Capability::Absent,
            Capability::Discovered,
            Capability::Implemented,
        ] {
            let absent = [new, Candidate { capability, ..mem }];
            assert_eq!(
                Manifest::new(s, &absent)
                    .unwrap()
                    .resolve(s, req(NEW), Policy::CompatibilityOnly),
                Err(Error::Unavailable(MEM))
            );
        }
        assert!(matches!(
            Manifest::new(s, &[mem, mem]),
            Err(Error::Duplicate(MEM))
        ));
    }

    #[test]
    fn physical_policy_applies_to_immediate_dependencies() {
        let s = scope(1);
        let entries = [
            entry(s, NEW, &DEP, Qualification::Physical),
            entry(s, MEM, &[], Qualification::Offline),
        ];
        assert_eq!(
            Manifest::new(s, &entries)
                .unwrap()
                .resolve(s, req(NEW), Policy::PhysicallyQualified),
            Err(Error::Unqualified(MEM))
        );
    }
}
