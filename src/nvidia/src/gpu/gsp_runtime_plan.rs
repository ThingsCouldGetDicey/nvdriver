//! Component selection and ordered split-RM initialization after successful GSP boot.
//! The caller retains the adapter lease, hardware admission, and all rollback
//! obligations. This plan never admits a new chip or certifies physical evidence.
use super::capability_contract::{ComponentId, ComponentKind as K, InterfaceVersion, Requirement};
use super::chip_arch::{ArchFamily, BootId, MmuFormat};
use super::component_manifest::ResolveFrame;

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
    /// Diagnostic encoding of the exact selected policy (version 2).
    /// No hardware operations: bit 0 MMU v3, bit 1 copy class DB,
    /// bit 2 Turing BAR1, bit 3 suppressed GMC telemetry,
    /// bit 4 GA100 PCE-LCE setup.
    pub const fn observation_bits(&self) -> u32 {
        self.v3 as u32
            | (((!matches!(self.copy, CopySetup::Legacy)) as u32) << 1)
            | ((matches!(self.bar1, Bar1Setup::Turing) as u32) << 2)
            | ((matches!(self.telemetry, TelemetrySetup::SuppressedForGmc) as u32) << 3)
            | ((matches!(self.copy, CopySetup::Ga100ClassDatabase) as u32) << 4)
    }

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

/// Local graph root, not a hardware engine identifier.
pub const STARTUP_ROOT: u16 = 10;

/// Payloads are supplied by the admitted owner: diagnostic stages or actual
/// executable implementations use identical dependency registrations.
pub struct StartupImplementations<T> {
    pub memory: T,
    pub bar1: T,
    pub system_memory: T,
    pub graphics: T,
    pub device_info: T,
    pub display: T,
    pub telemetry: T,
    pub copy_pce_lce: T,
    pub copy_class_db: T,
    pub events: T,
}

/// An executable implementation with the exact existing startup contract.
/// The owner supplies the implementation; the tag does not authenticate
/// executable code or establish physical qualification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartupIdentity {
    Existing(Stage),
    /// Explicit extension namespace; no existing stage or version fallback.
    Extension(Requirement),
}

pub struct StartupProvider<T> {
    pub identity: StartupIdentity,
    pub implementation: T,
}

impl<T> StartupProvider<T> {
    pub const fn new(stage: Stage, implementation: T) -> Self {
        Self {
            identity: StartupIdentity::Existing(stage),
            implementation,
        }
    }

    pub fn extension(requirement: Requirement, implementation: T) -> Option<Self> {
        if matches!(requirement.component.kind, K::Extension { .. }) {
            Some(Self {
                identity: StartupIdentity::Extension(requirement),
                implementation,
            })
        } else {
            None
        }
    }

    pub const fn requirement(&self) -> Requirement {
        match self.identity {
            StartupIdentity::Existing(stage) => stage.requirement(),
            StartupIdentity::Extension(requirement) => requirement,
        }
    }
}

impl StartupComponents {
    /// Use the same dependency declarations for executable and reviewed
    /// selections. Stage metadata is attached to the owner-supplied callbacks
    /// before graph resolution, not reconstructed from callback addresses.
    pub fn executable_registrations<T>(
        self,
        display: bool,
        implementations: StartupImplementations<T>,
    ) -> [RegisteredProvider<'static, StartupProvider<T>>; 10] {
        self.registrations(
            display,
            StartupImplementations {
                memory: StartupProvider::new(
                    Stage::Memory {
                        v3: self.v3,
                        copy: self.copy,
                    },
                    implementations.memory,
                ),
                bar1: StartupProvider::new(Stage::Bar1(self.bar1), implementations.bar1),
                system_memory: StartupProvider::new(
                    Stage::SystemMemory,
                    implementations.system_memory,
                ),
                graphics: StartupProvider::new(Stage::Graphics, implementations.graphics),
                device_info: StartupProvider::new(Stage::DeviceInfo, implementations.device_info),
                display: StartupProvider::new(Stage::Display, implementations.display),
                telemetry: StartupProvider::new(
                    Stage::Telemetry(self.telemetry),
                    implementations.telemetry,
                ),
                copy_pce_lce: StartupProvider::new(Stage::CopyPceLce, implementations.copy_pce_lce),
                copy_class_db: StartupProvider::new(
                    Stage::CopyClassDatabase,
                    implementations.copy_class_db,
                ),
                events: StartupProvider::new(Stage::Events, implementations.events),
            },
        )
    }
}

impl StartupComponents {
    pub fn registrations<T>(
        self,
        display: bool,
        implementations: StartupImplementations<T>,
    ) -> [RegisteredProvider<'static, T>; 10] {
        // These are local graph keys, not firmware engine IDs or interface
        // versions. Each registration owns its declared dependencies.
        const MEMORY: u16 = 1;
        const BAR1: u16 = 2;
        const SYSTEM: u16 = 3;
        const GRAPHICS: u16 = 4;
        const DEVICE: u16 = 5;
        const DISPLAY: u16 = 6;
        const TELEMETRY: u16 = 7;
        const PCE: u16 = 8;
        const COPY: u16 = 9;
        const EVENTS: u16 = STARTUP_ROOT;
        [
            RegisteredProvider::new(MEMORY, implementations.memory, &[]),
            RegisteredProvider::new(BAR1, implementations.bar1, &[MEMORY]),
            RegisteredProvider::new(SYSTEM, implementations.system_memory, &[BAR1]),
            RegisteredProvider::new(GRAPHICS, implementations.graphics, &[SYSTEM]),
            RegisteredProvider::new(DEVICE, implementations.device_info, &[GRAPHICS]),
            RegisteredProvider::new(DISPLAY, implementations.display, &[DEVICE]),
            RegisteredProvider::new(
                TELEMETRY,
                implementations.telemetry,
                if display { &[DISPLAY] } else { &[DEVICE] },
            ),
            RegisteredProvider::new(PCE, implementations.copy_pce_lce, &[TELEMETRY]),
            RegisteredProvider::new(
                COPY,
                implementations.copy_class_db,
                if self.copy == CopySetup::Ga100ClassDatabase {
                    &[PCE]
                } else {
                    &[TELEMETRY]
                },
            ),
            RegisteredProvider::new(
                EVENTS,
                implementations.events,
                if self.copy == CopySetup::Legacy {
                    &[TELEMETRY]
                } else {
                    &[COPY]
                },
            ),
        ]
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
    pub fn components(self) -> StartupComponents {
        StartupComponents::for_existing_boot(self.chip, self.gmc)
    }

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

    pub const fn observation_bits(&self) -> u32 {
        self.components.observation_bits()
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
        let providers = c.registrations(
            display,
            StartupImplementations {
                memory: Stage::Memory {
                    v3: c.v3,
                    copy: c.copy,
                },
                bar1: Stage::Bar1(c.bar1),
                system_memory: Stage::SystemMemory,
                graphics: Stage::Graphics,
                device_info: Stage::DeviceInfo,
                display: Stage::Display,
                telemetry: Stage::Telemetry(c.telemetry),
                copy_pce_lce: Stage::CopyPceLce,
                copy_class_db: Stage::CopyClassDatabase,
                events: Stage::Events,
            },
        );
        let mut positions = [0usize; 10];
        let mut scratch = [None; 10];
        let selected =
            RegisteredPlan::resolve(&providers, &[STARTUP_ROOT], &mut positions, &mut scratch)?;
        let mut order = [Stage::Events; 10];
        let length = selected.len();
        for (i, slot) in order[..length].iter_mut().enumerate() {
            *slot = *selected.provider_at(i).ok_or(StartupGraphError::Capacity)?;
        }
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
    Missing(u16),
    Ambiguous(u16),
}

/// One owner-admitted provider and its local dependency keys.
/// This is an execution graph, not a physical qualification manifest.
/// The owner establishes compatibility before registering a provider.
pub struct RegisteredProvider<'a, T> {
    key: u16,
    provider: T,
    requires: &'a [u16],
}

impl<'a, T> RegisteredProvider<'a, T> {
    pub const fn new(key: u16, provider: T, requires: &'a [u16]) -> Self {
        Self {
            key,
            provider,
            requires,
        }
    }
}

/// Immutable selection of a caller-owned provider registry. Dependencies
/// are resolved once before any callbacks; execution uses direct indices.
/// Unselected providers never run and cannot change selected bindings.
pub struct RegisteredPlan<'a, T> {
    providers: &'a [RegisteredProvider<'a, T>],
    positions: &'a [usize],
}

impl<'a, T> RegisteredPlan<'a, T> {
    fn locate(
        providers: &[RegisteredProvider<'_, T>],
        key: u16,
    ) -> Result<usize, StartupGraphError> {
        let mut selected = None;
        for (index, candidate) in providers.iter().enumerate() {
            if candidate.key == key && selected.replace(index).is_some() {
                return Err(StartupGraphError::Ambiguous(key));
            }
        }
        selected.ok_or(StartupGraphError::Missing(key))
    }

    /// Use caller-owned scratch, with no heap allocation or recursive DFS.
    /// Roots and dependencies are local keys; selected positions are dense
    /// registry indices. Resolve each root independently into one order.
    #[inline(never)]
    pub fn resolve(
        providers: &'a [RegisteredProvider<'a, T>],
        roots: &[u16],
        positions: &'a mut [usize],
        scratch: &mut [Option<ResolveFrame<usize>>],
    ) -> Result<Self, StartupGraphError> {
        // Resolve keys to registry indices before traversing each edge,
        // preserving declaration order. The shared visited prefix avoids
        // retraversing dependencies already selected by another root.
        let mut count = 0;
        for &root in roots {
            let root = Self::locate(providers, root)?;
            if positions[..count].contains(&root) {
                continue;
            }
            // Extend the same selected prefix across all requested roots.
            count = super::component_manifest::resolve_dependencies_append(
                &[root],
                positions,
                count,
                scratch,
                |_| Ok(()),
                |index, dep| {
                    providers[index]
                        .requires
                        .get(dep)
                        .map(|key| Self::locate(providers, *key))
                        .transpose()
                },
                |_| StartupGraphError::Cycle,
                || StartupGraphError::Capacity,
            )?
            .len();
        }
        Ok(Self {
            providers,
            positions: &positions[..count],
        })
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    pub fn provider_at(&self, index: usize) -> Option<&'a T> {
        self.positions
            .get(index)
            .map(|&position| &self.providers[position].provider)
    }

    pub fn execute<E>(&self, mut invoke: impl FnMut(&T) -> Result<(), E>) -> Result<(), E> {
        for &position in self.positions {
            invoke(&self.providers[position].provider)?;
        }
        Ok(())
    }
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

    pub const fn observation_bits(&self) -> u32 {
        self.components.observation_bits()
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
                    assert_eq!(old.observation_bits(), enabled.observation_bits());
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

    #[test]
    fn executable_registrations_share_real_startup_graph_and_extend_it() {
        type Callback = fn(&mut Vec<u16>) -> Result<(), i32>;
        let c = StartupComponents::for_existing_boot(BootId::decode(0, 0x1700_0000), false);
        let implementations = StartupImplementations::<Callback> {
            memory: |v| {
                v.push(1);
                Ok(())
            },
            bar1: |v| {
                v.push(2);
                Ok(())
            },
            system_memory: |v| {
                v.push(3);
                Ok(())
            },
            graphics: |v| {
                v.push(4);
                Ok(())
            },
            device_info: |v| {
                v.push(5);
                Ok(())
            },
            display: |v| {
                v.push(6);
                Ok(())
            },
            telemetry: |v| {
                v.push(7);
                Ok(())
            },
            copy_pce_lce: |v| {
                v.push(8);
                Ok(())
            },
            copy_class_db: |v| {
                v.push(9);
                Ok(())
            },
            events: |v| {
                v.push(10);
                Ok(())
            },
        };
        let [a, b, c, d, e, f, g, h, i, j] = c.registrations(false, implementations);
        let providers = [
            a,
            b,
            c,
            d,
            e,
            f,
            g,
            h,
            i,
            j,
            RegisteredProvider::new(
                42,
                (|v: &mut Vec<u16>| {
                    v.push(42);
                    Ok(())
                }) as Callback,
                &[STARTUP_ROOT],
            ),
            RegisteredProvider::new(
                43,
                (|_: &mut Vec<u16>| panic!("unselected")) as Callback,
                &[],
            ),
        ];
        let mut positions = [0; 10];
        let mut scratch = [None; 10];
        let plan = RegisteredPlan::resolve(
            &providers,
            &[STARTUP_ROOT, 42],
            &mut positions,
            &mut scratch,
        )
        .unwrap();
        let mut calls = Vec::new();
        plan.execute(|f| f(&mut calls)).unwrap();
        assert_eq!(calls, [1, 2, 3, 4, 5, 7, 8, 9, 10, 42]);
    }

    #[test]
    fn registered_extension_executes_without_central_stage_changes() {
        let providers = [
            RegisteredProvider::new(90, 3, &[20, 30]),
            RegisteredProvider::new(20, 1, &[]),
            RegisteredProvider::new(30, 2, &[20]),
            RegisteredProvider::new(91, 4, &[30]),
            RegisteredProvider::new(99, 99, &[]),
        ];
        let mut positions = [0; 4];
        let mut stack = [None; 3];
        let plan =
            RegisteredPlan::resolve(&providers, &[90, 91], &mut positions, &mut stack).unwrap();
        let mut calls = Vec::new();
        plan.execute(|value| {
            calls.push(*value);
            Ok::<(), i32>(())
        })
        .unwrap();
        assert_eq!(calls, [1, 2, 3, 4]);
        assert_eq!(plan.provider_at(4), None);
        let mut calls = Vec::new();
        assert_eq!(
            plan.execute(|value| {
                calls.push(*value);
                if *value == 2 {
                    Err(-1)
                } else {
                    Ok(())
                }
            }),
            Err(-1)
        );
        assert_eq!(calls, [1, 2]);
    }

    #[test]
    fn registered_graph_preflight_rejects_invalid_selected_dependencies() {
        let missing = [RegisteredProvider::new(1, (), &[2])];
        let ambiguous = [
            RegisteredProvider::new(1, (), &[]),
            RegisteredProvider::new(1, (), &[]),
        ];
        let cyclic = [
            RegisteredProvider::new(1, (), &[2]),
            RegisteredProvider::new(2, (), &[1]),
        ];
        let mut positions = [0; 2];
        let mut stack = [None; 2];
        for (providers, expected) in [
            (&missing[..], StartupGraphError::Missing(2)),
            (&ambiguous[..], StartupGraphError::Ambiguous(1)),
            (&cyclic[..], StartupGraphError::Cycle),
        ] {
            assert_eq!(
                RegisteredPlan::resolve(providers, &[1], &mut positions, &mut stack).err(),
                Some(expected)
            );
        }
        let valid = [
            RegisteredProvider::new(1, (), &[2]),
            RegisteredProvider::new(2, (), &[]),
        ];
        assert_eq!(
            RegisteredPlan::resolve(&valid, &[1], &mut positions[..1], &mut stack).err(),
            Some(StartupGraphError::Capacity)
        );
        assert_eq!(
            RegisteredPlan::resolve(&valid, &[1], &mut positions, &mut stack)
                .unwrap()
                .len(),
            2
        );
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
