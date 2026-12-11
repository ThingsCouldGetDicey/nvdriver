use super::capability_contract::Requirement;
use super::component_manifest::{
    BindError, BoundPlan, DeviceScope, ExecutionError, Firmware, Implementation, Manifest, Policy,
    RegistryPlan, ResolveFrame,
};
use super::gsp_runtime_plan::{
    ObservedStartup, RegisteredPlan, ResolvedStartup, Stage, StartupIdentity, StartupPlan,
    StartupProvider,
};

/// Compatibility alias for existing generated provider fixtures.
pub const fn requirement(stage: Stage) -> Requirement {
    stage.requirement()
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReviewedError<E> {
    EvidenceMissing,
    Binding(BindError),
    InvalidStartup,
    StaleScope,
    Provider(E),
}

/// A single-use prepared selection. The plan is owned, with no borrowed
/// provider pointers or mutable manifest entries surviving preflight.
/// The owner must hold the device lease and supply independently verified
/// current scope at execution. This type does not authenticate evidence.
pub struct PreparedStartup {
    scope: DeviceScope,
    plan: ResolvedStartup,
}

impl PreparedStartup {
    /// Compare to the legacy selector without invoking hardware providers.
    /// A difference is a review finding, never an implicit fallback.
    pub fn matches_existing(
        &self,
        current: DeviceScope,
        gmc: bool,
    ) -> Result<bool, ReviewedError<core::convert::Infallible>> {
        if self.scope != current {
            return Err(ReviewedError::StaleScope);
        }
        Ok(
            self.plan.components()
                == StartupPlan::for_existing_boot(current.chip, gmc).components(),
        )
    }

    /// Consume the prepared selection, rechecking exact scope before any
    /// provider call. The original owner still controls cleanup on error.
    pub fn execute<E>(
        self,
        current: DeviceScope,
        invoke: impl FnMut(Stage) -> Result<(), E>,
    ) -> Result<(), ReviewedError<E>> {
        if self.scope != current {
            return Err(ReviewedError::StaleScope);
        }
        self.plan.execute(invoke).map_err(ReviewedError::Provider)
    }
}

/// Preflight the entire startup without invoking any provider.
/// Post-startup observations cannot authorize earlier stages. The caller
/// must establish complete, current scope BEFORE preparation and execution.
/// No new hardware admission or independent qualification is implied.
pub fn prepare_reviewed<E>(
    scope: DeviceScope,
    manifest: &Manifest<'_>,
    order: &[Requirement],
    providers: &[Implementation<'_, Stage>],
) -> Result<PreparedStartup, ReviewedError<E>> {
    require_evidence(scope)?;
    let bound = BoundPlan::new(
        manifest,
        scope,
        order,
        order,
        Policy::PhysicallyQualified,
        providers,
    )
    .map_err(ReviewedError::Binding)?;
    prepare_bound(scope, &bound)
}

/// Resolve dependencies from requested roots, then bind the actual startup
/// providers. The owner still supplies verified scope and qualified contracts.
pub fn prepare_reviewed_roots<E>(
    scope: DeviceScope,
    manifest: &Manifest<'_>,
    roots: &[Requirement],
    output: &mut [Requirement],
    stack: &mut [Option<ResolveFrame>],
    providers: &[Implementation<'_, Stage>],
) -> Result<PreparedStartup, ReviewedError<E>> {
    require_evidence(scope)?;
    let bound = BoundPlan::from_roots(
        manifest,
        scope,
        roots,
        Policy::PhysicallyQualified,
        output,
        stack,
        providers,
    )
    .map_err(ReviewedError::Binding)?;
    prepare_bound(scope, &bound)
}

/// Select the reviewed startup providers directly from a shared registry.
/// Other devices and interface versions can coexist without caller filtering.
#[allow(clippy::too_many_arguments)]
pub fn prepare_reviewed_registry<E>(
    scope: DeviceScope,
    manifest: &Manifest<'_>,
    roots: &[Requirement],
    output: &mut [Requirement],
    stack: &mut [Option<ResolveFrame>],
    registry: &[Implementation<'_, Stage>],
    selected: &mut [usize],
) -> Result<PreparedStartup, ReviewedError<E>> {
    require_evidence(scope)?;
    let bound = RegistryPlan::from_roots(
        manifest,
        scope,
        roots,
        Policy::PhysicallyQualified,
        output,
        stack,
        registry,
        selected,
    )
    .map_err(ReviewedError::Binding)?;
    let order = bound.order(scope).map_err(ReviewedError::Binding)?;
    prepare_order(scope, order, |index, _| {
        bound
            .provider_at(scope, index)
            .map_err(ReviewedError::Binding)?
            .copied()
            .ok_or(ReviewedError::InvalidStartup)
    })
}

/// Reviewed selection tied both to independently established scope and to
/// the owner's current observations. Neither value authenticates the other.
/// The owner must retain the device lease and establish a fresh exact scope.
pub struct PreparedObservedStartup {
    prepared: PreparedStartup,
    observed: ObservedStartup,
}

impl PreparedObservedStartup {
    /// Consume a reviewed selection against the owner's actual executable
    /// registration plan. Validate the entire selected sequence before
    /// invoking any implementation. The caller is responsible for the
    /// reviewed executable lineage, the fresh scope and the device lease.
    /// This method does not authenticate function pointers or admit silicon.
    pub fn execute_registered<T, E>(
        self,
        current: DeviceScope,
        observed: ObservedStartup,
        registered: &RegisteredPlan<'_, StartupProvider<T>>,
        mut invoke: impl FnMut(&T) -> Result<(), E>,
    ) -> Result<(), ReviewedError<E>> {
        if self.observed != observed || self.prepared.scope != current {
            return Err(ReviewedError::StaleScope);
        }
        let expected = self.prepared.plan.stages();
        if registered.len() != expected.len() {
            return Err(ReviewedError::InvalidStartup);
        }
        for (index, &stage) in expected.iter().enumerate() {
            if registered.provider_at(index).map(|p| p.identity)
                != Some(StartupIdentity::Existing(stage))
            {
                return Err(ReviewedError::InvalidStartup);
            }
        }
        registered
            .execute(|provider| invoke(&provider.implementation))
            .map_err(ReviewedError::Provider)
    }

    pub fn execute<E>(
        self,
        current: DeviceScope,
        observed: ObservedStartup,
        invoke: impl FnMut(Stage) -> Result<(), E>,
    ) -> Result<(), ReviewedError<E>> {
        if self.observed != observed {
            return Err(ReviewedError::StaleScope);
        }
        self.prepared.execute(current, invoke)
    }
}

fn scope_matches_observed(scope: DeviceScope, observed: ObservedStartup) -> bool {
    // Linux pci_dev_id is PCI_DEVID(bus, devfn), independent of domain.
    // DMA generation is NOT the independently established scope generation.
    let pci = scope.pci;
    pci.slot < 32
        && pci.function < 8
        && observed.vendor == 0x10de
        && observed.pci_domain == pci.domain
        && observed.pci_dev_id
            == (u32::from(pci.bus) << 8 | u32::from(pci.slot) << 3 | u32::from(pci.function))
        && observed.chip == scope.chip
        && observed.product == scope.product
        && observed.subsystem_vendor == scope.subsystem_vendor
        && observed.subsystem_device == scope.subsystem_device
}

/// Bind a reviewed registry to the current owner-admitted startup graph,
/// including optional providers absent on this card. This is a parity
/// bridge, not admission for new hardware or evidence authentication.
/// Scope must come from independently verified current evidence; a live
/// observation alone cannot establish its firmware/topology/limit digests.
#[allow(clippy::too_many_arguments)]
pub fn prepare_observed_registry<E>(
    scope: DeviceScope,
    observed: ObservedStartup,
    manifest: &Manifest<'_>,
    roots: &[Requirement],
    output: &mut [Requirement],
    stack: &mut [Option<ResolveFrame>],
    registry: &[Implementation<'_, Stage>],
    selected: &mut [usize],
) -> Result<PreparedObservedStartup, ReviewedError<E>> {
    require_evidence(scope)?;
    if !scope_matches_observed(scope, observed) {
        return Err(ReviewedError::StaleScope);
    }
    let plan = observed
        .resolve()
        .map_err(|_| ReviewedError::InvalidStartup)?;
    let bound = RegistryPlan::from_roots(
        manifest,
        scope,
        roots,
        Policy::PhysicallyQualified,
        output,
        stack,
        registry,
        selected,
    )
    .map_err(ReviewedError::Binding)?;
    let order = bound.order(scope).map_err(ReviewedError::Binding)?;
    if order.len() != plan.stages().len() {
        return Err(ReviewedError::InvalidStartup);
    }
    for (index, (&required, &expected)) in order.iter().zip(plan.stages()).enumerate() {
        let actual = bound
            .provider_at(scope, index)
            .map_err(ReviewedError::Binding)?;
        if required != expected.requirement() || actual != Some(&expected) {
            return Err(ReviewedError::InvalidStartup);
        }
    }
    Ok(PreparedObservedStartup {
        prepared: PreparedStartup { scope, plan },
        observed,
    })
}

/// A single-use, exact bound executable plan. The selected implementations
/// remain borrowed from the immutable registry used during preflight;
/// callers cannot substitute another registry at execution. The owner must
/// independently verify evidence, implementation lineage and hold the lease.
pub struct QualifiedStartup<'a, T> {
    scope: DeviceScope,
    observed: ObservedStartup,
    bound: RegistryPlan<'a, StartupProvider<T>>,
}

impl<T> QualifiedStartup<'_, T> {
    pub fn execute<E>(
        self,
        current: DeviceScope,
        observed: ObservedStartup,
        mut invoke: impl FnMut(Requirement, &T) -> Result<(), E>,
    ) -> Result<(), ReviewedError<E>> {
        if self.scope != current || self.observed != observed {
            return Err(ReviewedError::StaleScope);
        }
        self.bound
            .execute(current, |requirement, provider| {
                invoke(requirement, &provider.implementation)
            })
            .map_err(|error| match error {
                ExecutionError::ForeignScope => ReviewedError::StaleScope,
                ExecutionError::Provider { error, .. } => ReviewedError::Provider(error),
            })
    }
}

/// Resolve reviewed extension roots through the exact scoped executable
/// registry. Every mandatory existing stage must remain in its original
/// relative order; extension contracts may add independently reviewed work.
/// No extension can impersonate an existing stage, replace a fused-off
/// provider, or run merely because it appears in the registry. This is not
/// admission of new silicon or independent authentication of evidence.
/// In the absence of a verified owner-supplied manifest the existing
/// admitted startup remains the production path.
#[allow(clippy::too_many_arguments)]
pub fn prepare_qualified_executables<'a, T, E>(
    scope: DeviceScope,
    observed: ObservedStartup,
    manifest: &Manifest<'_>,
    roots: &[Requirement],
    output: &'a mut [Requirement],
    stack: &mut [Option<ResolveFrame>],
    registry: &'a [Implementation<'a, StartupProvider<T>>],
    selected: &'a mut [usize],
) -> Result<QualifiedStartup<'a, T>, ReviewedError<E>> {
    require_evidence(scope)?;
    if !scope_matches_observed(scope, observed) {
        return Err(ReviewedError::StaleScope);
    }
    let existing = observed
        .resolve()
        .map_err(|_| ReviewedError::InvalidStartup)?;
    let bound = RegistryPlan::from_roots(
        manifest,
        scope,
        roots,
        Policy::PhysicallyQualified,
        output,
        stack,
        registry,
        selected,
    )
    .map_err(ReviewedError::Binding)?;
    let mut next = 0;
    for (i, &required) in bound
        .order(scope)
        .map_err(ReviewedError::Binding)?
        .iter()
        .enumerate()
    {
        let provider = bound
            .provider_at(scope, i)
            .map_err(ReviewedError::Binding)?
            .ok_or(ReviewedError::InvalidStartup)?;
        if required != provider.requirement() {
            return Err(ReviewedError::InvalidStartup);
        }
        match provider.identity {
            StartupIdentity::Existing(stage) => {
                if existing.stages().get(next) != Some(&stage) {
                    return Err(ReviewedError::InvalidStartup);
                }
                next += 1;
            }
            StartupIdentity::Extension(req) => {
                if !matches!(
                    req.component.kind,
                    super::capability_contract::ComponentKind::Extension { .. }
                ) {
                    return Err(ReviewedError::InvalidStartup);
                }
            }
        }
    }
    if next != existing.stages().len() {
        return Err(ReviewedError::InvalidStartup);
    }
    Ok(QualifiedStartup {
        scope,
        observed,
        bound,
    })
}

fn require_evidence<E>(scope: DeviceScope) -> Result<(), ReviewedError<E>> {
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
    Ok(())
}

fn prepare_bound<E>(
    scope: DeviceScope,
    bound: &BoundPlan<'_, Stage>,
) -> Result<PreparedStartup, ReviewedError<E>> {
    let order = bound.order(scope).map_err(ReviewedError::Binding)?;
    prepare_order(scope, order, |_, r| {
        bound
            .provider(scope, r)
            .copied()
            .map_err(ReviewedError::Binding)
    })
}

fn prepare_order<E>(
    scope: DeviceScope,
    order: &[Requirement],
    provider: impl Fn(usize, Requirement) -> Result<Stage, ReviewedError<E>>,
) -> Result<PreparedStartup, ReviewedError<E>> {
    let stage = |index: usize| -> Result<Stage, ReviewedError<E>> {
        let r = *order.get(index).ok_or(ReviewedError::InvalidStartup)?;
        let s = provider(index, r)?;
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
    let plan = StartupPlan::from_reviewed_choices(v3, copy, bar1, telemetry)
        .resolve()
        .map_err(|_| ReviewedError::InvalidStartup)?;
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
    Ok(PreparedStartup { scope, plan })
}

/// Immediate prepare-and-execute convenience path. No legacy fallback on
/// validation or provider failure.
pub fn execute_reviewed<E>(
    scope: DeviceScope,
    manifest: &Manifest<'_>,
    order: &[Requirement],
    providers: &[Implementation<'_, Stage>],
    invoke: impl FnMut(Stage) -> Result<(), E>,
) -> Result<(), ReviewedError<E>> {
    prepare_reviewed(scope, manifest, order, providers)?.execute(scope, invoke)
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
    fn qualified_extension_binds_exact_shared_executable_payloads() {
        use super::super::capability_contract::{ComponentId, ComponentKind, InterfaceVersion};
        use super::super::gsp_runtime_plan::{StartupImplementations, STARTUP_ROOT};
        let s = DeviceScope {
            chip: BootId::decode(0, 0x1b210100),
            ..scope()
        };
        let observed = ObservedStartup {
            pci_domain: s.pci.domain,
            pci_dev_id: 0x100,
            vendor: 0x10de,
            product: s.product,
            subsystem_vendor: s.subsystem_vendor,
            subsystem_device: s.subsystem_device,
            revision: 0,
            dma_generation: 7,
            chip: s.chip,
            driver_version: b"615.71.09",
            gmc: true,
            display_fused_off: true,
            engine_caps: [1, 2, 3],
        };
        let callbacks = observed.components().executable_registrations(
            false,
            StartupImplementations {
                memory: 1u16,
                bar1: 2,
                system_memory: 3,
                graphics: 4,
                device_info: 5,
                display: 6,
                telemetry: 7,
                copy_pce_lce: 8,
                copy_class_db: 9,
                events: 10,
            },
        );
        let mut positions = [0; 10];
        let mut graph_stack = [None; 10];
        let baseline = RegisteredPlan::resolve(
            &callbacks,
            &[STARTUP_ROOT],
            &mut positions,
            &mut graph_stack,
        )
        .unwrap();
        let mut providers: Vec<_> = (0..baseline.len())
            .map(|i| baseline.provider_at(i).unwrap())
            .collect();
        let req = Requirement {
            component: ComponentId {
                kind: ComponentKind::Extension {
                    namespace: 42,
                    kind: 1,
                },
                instance: 0,
            },
            version: InterfaceVersion { major: 1, minor: 0 },
        };
        let extension = StartupProvider::extension(req, 42u16).unwrap();
        assert!(StartupProvider::extension(STAGES[0].requirement(), 99).is_none());
        providers.push(&extension);
        let order: Vec<_> = providers.iter().map(|p| p.requirement()).collect();
        let entries: Vec<_> = order
            .iter()
            .enumerate()
            .map(|(i, r)| Candidate {
                scope: s,
                contract: Contract {
                    component: r.component,
                    version: r.version,
                    requires: if i == 0 { &[] } else { &order[i - 1..i] },
                },
                capability: Capability::Compatible {
                    activation: Activation::Disabled,
                    qualification: Qualification::Physical,
                },
            })
            .collect();
        let registry: Vec<_> = providers
            .iter()
            .rev()
            .map(|p| Implementation {
                scope: s,
                requirement: p.requirement(),
                provider: *p,
            })
            .collect();
        let mut output = [req; 10];
        let mut stack = [None; 10];
        let mut selected = [0; 10];
        let manifest = Manifest::new(s, &entries).unwrap();
        let mut calls = Vec::new();
        let plan = prepare_qualified_executables::<_, i32>(
            s,
            observed,
            &manifest,
            &[req],
            &mut output,
            &mut stack,
            &registry,
            &mut selected,
        )
        .unwrap();
        plan.execute(s, observed, |r, v| {
            assert_eq!(r, order[calls.len()]);
            calls.push(*v);
            Ok::<(), i32>(())
        })
        .unwrap();
        assert_eq!(calls, [1, 2, 3, 4, 5, 7, 9, 10, 42]);
        let plan = prepare_qualified_executables::<_, i32>(
            s,
            observed,
            &manifest,
            &[req],
            &mut output,
            &mut stack,
            &registry,
            &mut selected,
        )
        .unwrap();
        assert_eq!(
            plan.execute::<i32>(
                s,
                ObservedStartup {
                    dma_generation: 8,
                    ..observed
                },
                |_, _| panic!("stale execution")
            ),
            Err(ReviewedError::StaleScope)
        );
        let mut offline = entries.clone();
        offline.last_mut().unwrap().capability = Capability::Compatible {
            activation: Activation::Disabled,
            qualification: Qualification::Offline,
        };
        let m = Manifest::new(s, &offline).unwrap();
        assert!(matches!(
            prepare_qualified_executables::<_, i32>(
                s,
                observed,
                &m,
                &[req],
                &mut output,
                &mut stack,
                &registry,
                &mut selected
            ),
            Err(ReviewedError::Binding(BindError::Plan(
                super::super::component_manifest::Error::Unqualified(_)
            )))
        ));
        // Removing a dependency may not silently remove mandatory startup.
        let mut missing = entries.clone();
        missing.last_mut().unwrap().contract.requires = &[];
        let m = Manifest::new(s, &missing).unwrap();
        assert!(matches!(
            prepare_qualified_executables::<_, i32>(
                s,
                observed,
                &m,
                &[req],
                &mut output,
                &mut stack,
                &registry,
                &mut selected
            ),
            Err(ReviewedError::InvalidStartup)
        ));
        // Provider failure stops before the independently registered extension.
        let plan = prepare_qualified_executables::<_, i32>(
            s,
            observed,
            &manifest,
            &[req],
            &mut output,
            &mut stack,
            &registry,
            &mut selected,
        )
        .unwrap();
        let mut failed = Vec::new();
        assert_eq!(
            plan.execute(s, observed, |_, v| {
                failed.push(*v);
                if *v == 3 {
                    Err(-5)
                } else {
                    Ok::<(), i32>(())
                }
            }),
            Err(ReviewedError::Provider(-5))
        );
        assert_eq!(failed, [1, 2, 3]);
    }

    #[test]
    fn observed_registry_matches_optional_display_and_rechecks_owner_facts() {
        let s = DeviceScope {
            chip: BootId::decode(0, 0x1b210100),
            ..scope()
        };
        for display_fused_off in [false, true] {
            let observed = ObservedStartup {
                pci_domain: s.pci.domain,
                pci_dev_id: 0x100,
                vendor: 0x10de,
                product: s.product,
                subsystem_vendor: s.subsystem_vendor,
                subsystem_device: s.subsystem_device,
                revision: 0,
                dma_generation: 7,
                chip: s.chip,
                driver_version: b"615.71.09",
                gmc: true,
                display_fused_off,
                engine_caps: [1, 2, 3],
            };
            let stages: Vec<_> = STAGES
                .iter()
                .copied()
                .filter(|st| !display_fused_off || *st != Stage::Display)
                .collect();
            let order: Vec<_> = stages.iter().copied().map(requirement).collect();
            let entries: Vec<_> = stages
                .iter()
                .enumerate()
                .map(|(i, st)| {
                    let r = requirement(*st);
                    Candidate {
                        scope: s,
                        contract: Contract {
                            component: r.component,
                            version: r.version,
                            requires: if i == 0 { &[] } else { &order[i - 1..i] },
                        },
                        capability: Capability::Compatible {
                            activation: Activation::Disabled,
                            qualification: Qualification::Physical,
                        },
                    }
                })
                .collect();
            let manifest = Manifest::new(s, &entries).unwrap();
            let registry: Vec<_> = STAGES
                .iter()
                .rev()
                .map(|st| Implementation {
                    scope: s,
                    requirement: requirement(*st),
                    provider: st,
                })
                .collect();
            let mut output = [order[0]; STAGES.len()];
            let mut stack = [None; STAGES.len()];
            let mut selected = [0; STAGES.len()];
            let mut prepare = |scope, facts| {
                prepare_observed_registry::<i32>(
                    scope,
                    facts,
                    &manifest,
                    &order[order.len() - 1..],
                    &mut output,
                    &mut stack,
                    &registry,
                    &mut selected,
                )
            };
            let mut calls = Vec::new();
            prepare(s, observed)
                .unwrap()
                .execute(s, observed, |stage| {
                    calls.push(stage);
                    Ok::<(), i32>(())
                })
                .unwrap();
            assert_eq!(calls, stages);
            use super::super::gsp_runtime_plan::{StartupImplementations, STARTUP_ROOT};
            let c = observed.components();
            let implementations = || StartupImplementations {
                memory: 1u16,
                bar1: 2,
                system_memory: 3,
                graphics: 4,
                device_info: 5,
                display: 6,
                telemetry: 7,
                copy_pce_lce: 8,
                copy_class_db: 9,
                events: 10,
            };
            let registered = c.executable_registrations(!display_fused_off, implementations());
            let mut positions = [0; 10];
            let mut frames = [None; 10];
            let plan =
                RegisteredPlan::resolve(&registered, &[STARTUP_ROOT], &mut positions, &mut frames)
                    .unwrap();
            let mut callbacks = Vec::new();
            prepare(s, observed)
                .unwrap()
                .execute_registered(s, observed, &plan, |v| {
                    callbacks.push(*v);
                    Ok::<(), i32>(())
                })
                .unwrap();
            assert_eq!(
                callbacks,
                if display_fused_off {
                    std::vec![1, 2, 3, 4, 5, 7, 9, 10]
                } else {
                    std::vec![1, 2, 3, 4, 5, 6, 7, 9, 10]
                }
            );
            assert_eq!(
                prepare(s, observed).unwrap().execute_registered::<_, i32>(
                    s,
                    ObservedStartup {
                        dma_generation: 8,
                        ..observed
                    },
                    &plan,
                    |_| panic!("stale callback executed")
                ),
                Err(ReviewedError::StaleScope)
            );
            let wrong = c.executable_registrations(display_fused_off, implementations());
            let wrong_plan =
                RegisteredPlan::resolve(&wrong, &[STARTUP_ROOT], &mut positions, &mut frames)
                    .unwrap();
            assert_eq!(
                prepare(s, observed).unwrap().execute_registered::<_, i32>(
                    s,
                    observed,
                    &wrong_plan,
                    |_| panic!("mismatched callback executed")
                ),
                Err(ReviewedError::InvalidStartup)
            );

            for changed in [
                ObservedStartup {
                    dma_generation: 8,
                    ..observed
                },
                ObservedStartup {
                    driver_version: b"different",
                    ..observed
                },
                ObservedStartup {
                    display_fused_off: !display_fused_off,
                    ..observed
                },
                ObservedStartup {
                    engine_caps: [4, 5, 6],
                    ..observed
                },
            ] {
                assert_eq!(
                    prepare(s, observed)
                        .unwrap()
                        .execute::<i32>(s, changed, |_| panic!("stale plan executed")),
                    Err(ReviewedError::StaleScope)
                );
            }
            assert!(matches!(
                prepare(
                    s,
                    ObservedStartup {
                        pci_dev_id: 0x108,
                        ..observed
                    }
                ),
                Err(ReviewedError::StaleScope)
            ));
            assert!(matches!(
                prepare(
                    s,
                    ObservedStartup {
                        display_fused_off: !display_fused_off,
                        ..observed
                    }
                ),
                Err(ReviewedError::InvalidStartup)
            ));
            assert!(matches!(
                prepare(
                    DeviceScope {
                        firmware: Firmware::VerifiedNoFirmware,
                        ..s
                    },
                    observed
                ),
                Err(ReviewedError::EvidenceMissing)
            ));
        }
    }

    #[test]
    fn prepared_plan_rechecks_scope_and_compares_without_dispatch() {
        // Synthetic reviewed scope; a compatible choice is not physical evidence.
        let s = DeviceScope {
            chip: BootId::decode(0, 0x1b210100),
            ..scope()
        };
        let order = STAGES.map(requirement);
        let entries = STAGES
            .iter()
            .enumerate()
            .map(|(i, st)| {
                let r = requirement(*st);
                Candidate {
                    scope: s,
                    contract: Contract {
                        component: r.component,
                        version: r.version,
                        requires: if i == 0 { &[] } else { &order[i - 1..i] },
                    },
                    capability: Capability::Compatible {
                        activation: Activation::Disabled,
                        qualification: Qualification::Physical,
                    },
                }
            })
            .collect::<Vec<_>>();
        let manifest = Manifest::new(s, &entries).unwrap();
        let providers = STAGES
            .iter()
            .map(|st| Implementation {
                scope: s,
                requirement: requirement(*st),
                provider: st,
            })
            .collect::<Vec<_>>();
        let prepared = || prepare_reviewed::<i32>(s, &manifest, &order, &providers).unwrap();
        let mut output = [order[0]; STAGES.len()];
        let mut stack = [None; STAGES.len()];
        let automatic = prepare_reviewed_roots::<i32>(
            s,
            &manifest,
            &order[order.len() - 1..],
            &mut output,
            &mut stack,
            &providers,
        )
        .unwrap();
        let mut automatic_calls = Vec::new();
        automatic
            .execute(s, |stage| {
                automatic_calls.push(stage);
                Ok::<(), i32>(())
            })
            .unwrap();
        assert_eq!(automatic_calls, STAGES);
        let foreign = DeviceScope {
            generation: NonZeroU64::new(2).unwrap(),
            ..s
        };
        let mut registry = STAGES
            .iter()
            .map(|st| Implementation {
                scope: foreign,
                requirement: requirement(*st),
                provider: st,
            })
            .collect::<Vec<_>>();
        registry.extend(STAGES.iter().rev().map(|st| Implementation {
            scope: s,
            requirement: requirement(*st),
            provider: st,
        }));
        let mut selected = [0; STAGES.len()];
        let prepared_registry = prepare_reviewed_registry::<i32>(
            s,
            &manifest,
            &order[order.len() - 1..],
            &mut output,
            &mut stack,
            &registry,
            &mut selected,
        )
        .unwrap();
        let mut registry_calls = Vec::new();
        prepared_registry
            .execute(s, |stage| {
                registry_calls.push(stage);
                Ok::<(), i32>(())
            })
            .unwrap();
        assert_eq!(registry_calls, STAGES);

        let mut short = [None; 1];
        assert!(matches!(
            prepare_reviewed_roots::<i32>(
                s,
                &manifest,
                &order[order.len() - 1..],
                &mut output,
                &mut short,
                &providers
            ),
            Err(ReviewedError::Binding(_))
        ));

        let stale = DeviceScope {
            generation: NonZeroU64::new(2).unwrap(),
            ..s
        };
        assert_eq!(
            prepared().matches_existing(stale, true),
            Err(ReviewedError::StaleScope)
        );
        let matching = StartupPlan::for_existing_boot(s.chip, true);
        let mut expected = Vec::new();
        matching
            .resolve()
            .unwrap()
            .execute(|st| {
                expected.push(st);
                Ok::<(), i32>(())
            })
            .unwrap();
        assert_eq!(expected, STAGES);
        assert_eq!(prepared().matches_existing(s, true), Ok(true));
        assert_eq!(prepared().matches_existing(s, false), Ok(false));
        for changed in [
            stale,
            DeviceScope {
                board_limits_digest: [9; 32],
                ..s
            },
            DeviceScope {
                topology_digest: [8; 32],
                ..s
            },
        ] {
            let mut calls = 0;
            assert_eq!(
                prepared().execute(changed, |_| {
                    calls += 1;
                    Ok::<(), i32>(())
                }),
                Err(ReviewedError::StaleScope)
            );
            assert_eq!(calls, 0);
        }
        let mut calls = Vec::new();
        assert_eq!(
            prepared().execute(s, |stage| {
                calls.push(stage);
                Ok::<(), i32>(())
            }),
            Ok(())
        );
        assert_eq!(calls, STAGES);
    }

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
    fn ga100_copy_mapping_requires_its_own_ordered_provider() {
        let s = DeviceScope {
            chip: BootId::decode(0, 0x17000000),
            ..scope()
        };
        let mut stages = Vec::new();
        StartupPlan::for_existing_boot(s.chip, false)
            .resolve()
            .unwrap()
            .execute(|stage| {
                stages.push(stage);
                Ok::<(), i32>(())
            })
            .unwrap();
        assert_eq!(
            &stages[7..],
            &[Stage::CopyPceLce, Stage::CopyClassDatabase, Stage::Events]
        );
        let order = stages.iter().copied().map(requirement).collect::<Vec<_>>();
        assert_ne!(order[7], order[8]);
        let (result, calls) = fixture(s, &stages, Qualification::Physical, &order, s, None);
        assert_eq!(result, Ok(()));
        assert_eq!(calls, stages);
        let (result, calls) = fixture(s, &stages, Qualification::Physical, &order, s, Some(8));
        assert_eq!(result, Err(ReviewedError::Provider(-12)));
        assert_eq!(calls, &stages[..8]);
        stages.remove(7);
        let order = stages.iter().copied().map(requirement).collect::<Vec<_>>();
        let (result, calls) = fixture(s, &stages, Qualification::Physical, &order, s, None);
        assert_eq!(result, Err(ReviewedError::InvalidStartup));
        assert!(calls.is_empty());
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
