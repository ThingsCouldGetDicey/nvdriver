//! Borrow the live owner's engine observations; never infer a runlist from
//! architecture identity. Keep the existing class-list and UVM projections
//! distinct from the stricter work-submit path.
use super::chip_arch::{ArchFamily, BootId};
use super::class_list_gmc::Engines;
use super::ga10x_gsp::nv2080_to_rm_engine_type;

#[derive(Clone, Copy)]
pub struct EngineTopology<'a> {
    runlists: &'a [u8; 64],
    valid: &'a [bool; 64],
    caps: &'a [u32; 3],
}

impl<'a> EngineTopology<'a> {
    pub const fn new(runlists: &'a [u8; 64], valid: &'a [bool; 64], caps: &'a [u32; 3]) -> Self {
        Self {
            runlists,
            valid,
            caps,
        }
    }

    /// Zero is a valid observed runlist, distinct from an unreported slot.
    pub fn observed_runlist(&self, client_engine: u32) -> Option<u8> {
        let rm = nv2080_to_rm_engine_type(client_engine)?;
        if self.valid.get(rm).copied().unwrap_or(false) {
            self.runlists.get(rm).copied()
        } else {
            None
        }
    }

    /// Historical UVM registration projection. It did not require the validity
    /// bit and defaulted an unknown client engine to GR0. Preserve that ABI.
    pub fn uvm_runlist(&self, client_engine: u32) -> u32 {
        let rm = nv2080_to_rm_engine_type(client_engine).unwrap_or(1);
        u32::from(self.runlists.get(rm).copied().unwrap_or(0))
    }

    pub fn work_submit_token(
        &self,
        policy: DoorbellPolicy,
        client_engine: u32,
        chid: u32,
    ) -> Option<u32> {
        let runlist = self.observed_runlist(client_engine)?;
        Some(policy.encode(runlist, chid))
    }
}

impl Engines for EngineTopology<'_> {
    fn in_fifo(&self, engine_type: u32) -> bool {
        // Existing GMC class database projection indexes the reported FIFO
        // slots directly. Do not silently replace it with the RM translation.
        self.valid
            .get(engine_type as usize)
            .copied()
            .unwrap_or(false)
    }

    fn in_caps(&self, engine_type: u32) -> bool {
        self.caps
            .get((engine_type / 32) as usize)
            .is_some_and(|w| w >> (engine_type % 32) & 1 != 0)
    }
}

/// Reusable submission interface, independent of the reported runlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoorbellPolicy {
    Legacy,
    Runlist,
}

impl DoorbellPolicy {
    pub const fn for_existing_boot(boot: BootId) -> Self {
        if matches!(boot.arch_family(), Some(ArchFamily::Blackwell2)) {
            Self::Runlist
        } else {
            Self::Legacy
        }
    }

    pub const fn encode(self, runlist: u8, chid: u32) -> u32 {
        ((matches!(self, Self::Runlist) as u32) << 30) | ((runlist as u32) << 16) | (chid & 0xfff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_engine_types_preserve_distinct_existing_projections() {
        for seed in 0..64 {
            let runlists = core::array::from_fn(|i| (i * 17 + seed) as u8);
            let valid = core::array::from_fn(|i| (i + seed) % 3 != 0);
            let caps = [0xaabb_1234, 0x8000_0001, 0x5555_aaaa];
            let t = EngineTopology::new(&runlists, &valid, &caps);
            for client in 0..=256u32 {
                let expected = nv2080_to_rm_engine_type(client).and_then(|i| {
                    if i < 64 && valid[i] {
                        Some(runlists[i])
                    } else {
                        None
                    }
                });
                assert_eq!(t.observed_runlist(client), expected);
                let old_index = nv2080_to_rm_engine_type(client).unwrap_or(1);
                assert_eq!(
                    t.uvm_runlist(client),
                    if old_index < 64 {
                        u32::from(runlists[old_index])
                    } else {
                        0
                    }
                );
                assert_eq!(t.in_fifo(client), client < 64 && valid[client as usize]);
                assert_eq!(
                    t.in_caps(client),
                    client < 96 && caps[(client / 32) as usize] >> (client % 32) & 1 != 0
                );
                for policy in [DoorbellPolicy::Legacy, DoorbellPolicy::Runlist] {
                    for chid in [0, 1, 0xfff, 0x1000, u32::MAX] {
                        assert_eq!(
                            t.work_submit_token(policy, client, chid),
                            expected.map(|rl| u32::from(policy == DoorbellPolicy::Runlist) << 30
                                | u32::from(rl) << 16
                                | (chid & 0xfff))
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn independent_cards_distinguish_zero_from_absent() {
        let runlists = [0; 64];
        let mut valid = [false; 64];
        valid[1] = true;
        let a = EngineTopology::new(&runlists, &valid, &[2, 0, 0]);
        let b = EngineTopology::new(&runlists, &[false; 64], &[0; 3]);
        assert_eq!(a.observed_runlist(1), Some(0));
        assert_eq!(b.observed_runlist(1), None);
        assert_eq!(
            a.work_submit_token(DoorbellPolicy::Runlist, 1, 7),
            Some(0x4000_0007)
        );
        assert_eq!(b.work_submit_token(DoorbellPolicy::Runlist, 1, 7), None);
        for arch in 0..64 {
            for implementation in 0..16 {
                let boot = BootId::decode(0, arch << 24 | implementation << 20);
                assert_eq!(
                    DoorbellPolicy::for_existing_boot(boot) == DoorbellPolicy::Runlist,
                    arch == 0x1b
                );
            }
        }
    }
}
