//! Component selection and ordered split-RM initialization after successful GSP boot.
//! The caller retains the adapter lease, hardware admission, and all rollback
//! obligations. This plan never admits a new chip or certifies physical evidence.
use super::capability_contract::{ComponentId, ComponentKind as K, InterfaceVersion, Requirement};
use super::chip_arch::{ArchFamily, BootId, MmuFormat};
use super::component_manifest::resolve_dependencies;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopySetup {
    Legacy,
    ClassDatabase,
    Ga100ClassDatabase,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bar1Setup {
    Turing,
    Standard,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TelemetrySetup {
    LegacyControls,
    SuppressedForGmc,
}

/// Provider invocation order of the existing kernel split-RM owner. The
/// display and events providers retain their best-effort/ownership policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Memory { v3: bool, copy: CopySetup },
    Bar1(Bar1Setup),
    SystemMemory,
    Graphics,
    DeviceInfo,
    Display,
    Telemetry(TelemetrySetup),
    CopyPceLce,
    CopyClassDatabase,
    Events,
}

impl Stage {
    /// Exact interface identity for the existing startup execution seam.
    /// Multiple memory instances distinguish the ordered providers, not GPU engines.
    pub const fn requirement(self) -> Requirement {
        let (kind, instance) = match self {
            Self::Memory { .. } => (K::Memory, 0),
            Self::Bar1(_) => (K::Memory, 1),
            Self::SystemMemory => (K::Memory, 2),
            Self::Graphics => (K::Graphics, 0),
            Self::DeviceInfo => (K::Scheduler, 0),
            Self::Display => (K::Display, 0),
            Self::Telemetry(_) => (K::PowerThermal, 0),
            Self::CopyClassDatabase => (K::Copy, 0),
            Self::CopyPceLce => (K::Copy, 1),
            Self::Events => (K::InterruptReset, 0),
        };
        Requirement {
            component: ComponentId { kind, instance },
            version: InterfaceVersion { major: 1, minor: 0 },
        }
    }
}

/// Independently selected startup providers. The existing route and reviewed
/// manifest route use the same component representation and executor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StartupComponents {
    pub v3: bool,
    pub copy: CopySetup,
    pub bar1: Bar1Setup,
    pub telemetry: TelemetrySetup,
}

impl StartupComponents {
    /// Compatibility selection for the existing already-admitted boot path.
    /// This is not permission to activate a different or unknown device.
    pub fn for_existing_boot(boot: BootId, gmc: bool) -> Self {
        let arch = boot.arch_family();
        let ga100 = matches!(arch, Some(ArchFamily::Ampere)) && boot.implementation == 0;
        Self {
            v3: matches!(arch, Some(f) if matches!(f.mmu_format(), MmuFormat::Ver3)),
            copy: match arch {
                _ if ga100 => CopySetup::Ga100ClassDatabase,
                Some(ArchFamily::Turing | ArchFamily::Ada | ArchFamily::Blackwell2) => {
                    CopySetup::ClassDatabase
                }
                _ => CopySetup::Legacy,
            },
            bar1: match arch {
                Some(ArchFamily::Turing) => Bar1Setup::Turing,
                _ => Bar1Setup::Standard,
            },
            telemetry: if gmc {
                TelemetrySetup::SuppressedForGmc
            } else {
                TelemetrySetup::LegacyControls
            },
        }
    }
}

/// Facts observed by the already-admitted boot owner, before split-RM
/// initialization. These are not a physically qualified DeviceScope.
/// The DMA generation is an owner lifecycle value, not a globally unique
/// device incarnation; this snapshot must not be cached across boots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObservedStartup {
    pub pci_domain: u32,
    pub pci_dev_id: u32,
    pub vendor: u16,
    pub product: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub revision: u8,
    pub dma_generation: u64,
    pub chip: BootId,
    pub driver_version: &'static [u8],
    pub gmc: bool,
    pub display_fused_off: bool,
    pub engine_caps: [u32; 3],
}

impl ObservedStartup {
    /// Resolve only providers usable with the current observed facts.
    /// Existing firmware admission and lifecycle ownership remain unchanged.
    pub fn resolve(self) -> Result<ResolvedStartup, StartupGraphError> {
        StartupPlan::for_existing_boot(self.chip, self.gmc)
            .resolve_with_display(!self.display_fused_off)
    }
}

/// Short-lived selection for an already booted device. It is not a cached
/// DeviceScope or a substitute for firmware/topology/board evidence in Manifest.
#[derive(Debug, Eq, PartialEq)]
pub struct StartupPlan {
    components: StartupComponents,
}

impl StartupPlan {
    /// Internal construction from preflight-validated provider choices.
    pub(super) const fn from_reviewed_choices(
        v3: bool,
        copy: CopySetup,
        bar1: Bar1Setup,
        telemetry: TelemetrySetup,
    ) -> Self {
        Self {
            components: StartupComponents {
                v3,
                copy,
                bar1,
                telemetry,
            },
        }
    }

    /// Preserve the existing selectors, using the common provider representation.
    pub fn for_existing_boot(boot: BootId, gmc: bool) -> Self {
        Self {
            components: StartupComponents::for_existing_boot(boot, gmc),
        }
    }

    pub const fn components(&self) -> StartupComponents {
        self.components
    }

    /// Diagnostic encoding of the exact selected policy (version 2).
    /// No hardware operations: bit 0 MMU v3, bit 1 copy class DB,
    /// bit 2 Turing BAR1, bit 3 suppressed GMC telemetry,
    /// bit 4 GA100 PCE-LCE setup.
    pub const fn observation_bits(&self) -> u32 {
        self.components.v3 as u32
            | (((!matches!(self.components.copy, CopySetup::Legacy)) as u32) << 1)
            | ((matches!(self.components.bar1, Bar1Setup::Turing) as u32) << 2)
            | ((matches!(self.components.telemetry, TelemetrySetup::SuppressedForGmc) as u32) << 3)
            | ((matches!(self.components.copy, CopySetup::Ga100ClassDatabase) as u32) << 4)
    }

    /// Resolve the selected providers before invoking any hardware callback.
    /// The existing admitted route requires no invented qualification scope.
    #[inline(never)]
    pub fn resolve(&self) -> Result<ResolvedStartup, StartupGraphError> {
        self.resolve_with_display(true)
    }

    #[inline(never)]
    fn resolve_with_display(&self, display: bool) -> Result<ResolvedStartup, StartupGraphError> {
        let c = self.components;
        let memory = Stage::Memory {
            v3: c.v3,
            copy: c.copy,
        };
        let bar1 = Stage::Bar1(c.bar1);
        let telemetry = Stage::Telemetry(c.telemetry);
        let mut order = [Stage::Events; 10];
        let mut scratch = [None; 10];
        let length = resolve_dependencies(
            &[Stage::Events],
            &mut order,
            &mut scratch,
            |_| Ok(()),
            |stage, index| {
                Ok(if index != 0 {
                    None
                } else {
                    match stage {
                        Stage::Memory { .. } => None,
                        Stage::Bar1(_) => Some(memory),
                        Stage::SystemMemory => Some(bar1),
                        Stage::Graphics => Some(Stage::SystemMemory),
                        Stage::DeviceInfo => Some(Stage::Graphics),
                        Stage::Display => Some(Stage::DeviceInfo),
                        Stage::Telemetry(_) => Some(if display {
                            Stage::Display
                        } else {
                            Stage::DeviceInfo
                        }),
                        Stage::CopyPceLce => Some(telemetry),
                        Stage::CopyClassDatabase => {
                            Some(if c.copy == CopySetup::Ga100ClassDatabase {
                                Stage::CopyPceLce
                            } else {
                                telemetry
                            })
                        }
                        Stage::Events => Some(if c.copy == CopySetup::Legacy {
                            telemetry
                        } else {
                            Stage::CopyClassDatabase
                        }),
                    }
                })
            },
            |_| StartupGraphError::Cycle,
            || StartupGraphError::Capacity,
        )?
        .len();
        Ok(ResolvedStartup {
            components: c,
            order,
            length,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupGraphError {
    Cycle,
    Capacity,
}

/// The fully resolved startup sequence. Only successful preflight produces
/// this value; no dependency traversal occurs between hardware callbacks.
#[derive(Debug, PartialEq, Eq)]
pub struct ResolvedStartup {
    components: StartupComponents,
    order: [Stage; 10],
    length: usize,
}

impl ResolvedStartup {
    pub const fn components(&self) -> StartupComponents {
        self.components
    }

    pub fn stages(&self) -> &[Stage] {
        &self.order[..self.length]
    }

    /// Stop immediately on required-provider failure. The existing boot
    /// owner retains cleanup and resource lifetime responsibilities.
    pub fn execute<E>(&self, mut provider: impl FnMut(Stage) -> Result<(), E>) -> Result<(), E> {
        for &stage in self.stages() {
            provider(stage)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    #[test]
    fn observed_display_fuse_changes_only_display_provider() {
        for a in 0..64 {
            for i in 0..16 {
                let chip = BootId::decode(0, a << 24 | i << 20);
                for gmc in [false, true] {
                    let facts = ObservedStartup {
                        pci_domain: 0,
                        pci_dev_id: 0x100,
                        vendor: 0x10de,
                        product: 1,
                        subsystem_vendor: 2,
                        subsystem_device: 3,
                        revision: 0,
                        dma_generation: 1,
                        chip,
                        driver_version: b"580.178.04",
                        gmc,
                        display_fused_off: false,
                        engine_caps: [0; 3],
                    };
                    let old = StartupPlan::for_existing_boot(chip, gmc).resolve().unwrap();
                    let enabled = facts.resolve().unwrap();
                    assert_eq!(old.stages(), enabled.stages());
                    let fused = ObservedStartup {
                        display_fused_off: true,
                        ..facts
                    }
                    .resolve()
                    .unwrap();
                    let expected: Vec<_> = old
                        .stages()
                        .iter()
                        .copied()
                        .filter(|s| *s != Stage::Display)
                        .collect();
                    assert_eq!(fused.stages(), expected);
                    assert_eq!(fused.components(), old.components());
                }
            }
        }
    }

    // Independent record of the previous kernel control flow, including the
    // original per-family and profile decisions. Do not change alongside a
    // new provider policy without reviewing the resulting delta.
    fn previous(boot: BootId, gmc: bool) -> Vec<Stage> {
        let arch = boot.arch_family();
        let v3 = arch.map(|f| f.mmu_format()) == Some(MmuFormat::Ver3);
        let ga100 = boot
            .profile()
            .is_some_and(|p| p.family == ArchFamily::Ampere && p.boot42_impl == 0);
        let ce = ga100
            || matches!(
                arch,
                Some(ArchFamily::Turing | ArchFamily::Ada | ArchFamily::Blackwell2)
            );
        let mut stages = std::vec![
            Stage::Memory {
                v3,
                copy: if ga100 {
                    CopySetup::Ga100ClassDatabase
                } else if ce {
                    CopySetup::ClassDatabase
                } else {
                    CopySetup::Legacy
                }
            },
            Stage::Bar1(if arch == Some(ArchFamily::Turing) {
                Bar1Setup::Turing
            } else {
                Bar1Setup::Standard
            }),
            Stage::SystemMemory,
            Stage::Graphics,
            Stage::DeviceInfo,
            Stage::Display,
            Stage::Telemetry(if gmc {
                TelemetrySetup::SuppressedForGmc
            } else {
                TelemetrySetup::LegacyControls
            }),
        ];
        if ga100 {
            stages.push(Stage::CopyPceLce);
        }
        if ce {
            stages.push(Stage::CopyClassDatabase);
        }
        stages.push(Stage::Events);
        stages
    }

    #[test]
    fn diagnostic_bits_match_executed_stage_choices() {
        for a in 0..64 {
            for i in 0..16 {
                for gmc in [false, true] {
                    let plan =
                        StartupPlan::for_existing_boot(BootId::decode(0, a << 24 | i << 20), gmc);
                    let observed = plan.observation_bits();
                    let mut bits = 0;
                    plan.resolve()
                        .unwrap()
                        .execute(|stage| {
                            match stage {
                                Stage::Memory { v3, copy } => {
                                    bits |=
                                        u32::from(v3) | (u32::from(copy != CopySetup::Legacy) << 1);
                                }
                                Stage::Bar1(mode) => {
                                    bits |= u32::from(mode == Bar1Setup::Turing) << 2
                                }
                                Stage::Telemetry(mode) => {
                                    bits |= u32::from(mode == TelemetrySetup::SuppressedForGmc) << 3
                                }
                                Stage::CopyPceLce => bits |= 1 << 4,
                                _ => {}
                            }
                            Ok::<(), i32>(())
                        })
                        .unwrap();
                    assert_eq!(observed, bits);
                }
            }
        }
    }

    #[test]
    fn all_boot_tuples_and_abi_modes_match_previous_startup_order() {
        for a in 0..64 {
            for i in 0..16 {
                let boot = BootId::decode(0, a << 24 | i << 20);
                for gmc in [false, true] {
                    let mut actual = Vec::new();
                    StartupPlan::for_existing_boot(boot, gmc)
                        .resolve()
                        .unwrap()
                        .execute(|stage| {
                            actual.push(stage);
                            Ok::<(), i32>(())
                        })
                        .unwrap();
                    assert_eq!(actual, previous(boot, gmc));
                }
            }
        }
    }

    #[test]
    fn ga100_mapping_is_before_class_database_and_not_used_by_ga102() {
        let ga100 = previous(BootId::decode(0, 0x17000000), false);
        let ga102 = previous(BootId::decode(0, 0x17200000), false);
        assert_eq!(
            ga100[0],
            Stage::Memory {
                v3: false,
                copy: CopySetup::Ga100ClassDatabase
            }
        );
        assert_eq!(
            &ga100[7..],
            &[Stage::CopyPceLce, Stage::CopyClassDatabase, Stage::Events]
        );
        assert!(!ga102.contains(&Stage::CopyPceLce));
        let mut actual = Vec::new();
        StartupPlan::for_existing_boot(BootId::decode(0, 0x17000000), false)
            .resolve()
            .unwrap()
            .execute(|s| {
                actual.push(s);
                Ok::<(), i32>(())
            })
            .unwrap();
        assert_eq!(actual, ga100);
    }

    #[test]
    fn every_provider_failure_stops_before_dependent_stages() {
        for (arch, gmc) in [
            (0x16, false),
            (0x17, false),
            (0x19, true),
            (0x1b, false),
            (0x3f, true),
        ] {
            let boot = BootId::decode(0, arch << 24);
            let expected = previous(boot, gmc);
            for stop in 0..expected.len() {
                let mut actual = Vec::new();
                let result = StartupPlan::for_existing_boot(boot, gmc)
                    .resolve()
                    .unwrap()
                    .execute(|stage| {
                        actual.push(stage);
                        if actual.len() == stop + 1 {
                            Err(-12)
                        } else {
                            Ok(())
                        }
                    });
                assert_eq!(result, Err(-12));
                assert_eq!(actual, &expected[..=stop]);
            }
        }
    }

    #[test]
    fn independent_device_plans_do_not_share_policy() {
        let a = StartupPlan::for_existing_boot(BootId::decode(0, 0x16200000), false);
        let b = StartupPlan::for_existing_boot(BootId::decode(0, 0x19200000), true);
        let mut aa = Vec::new();
        let mut bb = Vec::new();
        b.resolve()
            .unwrap()
            .execute(|s| {
                bb.push(s);
                Ok::<(), i32>(())
            })
            .unwrap();
        a.resolve()
            .unwrap()
            .execute(|s| {
                aa.push(s);
                Ok::<(), i32>(())
            })
            .unwrap();
        assert_eq!(aa, previous(BootId::decode(0, 0x16200000), false));
        assert_eq!(bb, previous(BootId::decode(0, 0x19200000), true));
        assert_ne!(aa, bb);
    }
}
