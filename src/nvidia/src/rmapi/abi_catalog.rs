//! Canonical fingerprint input for the compiled RM API catalog.
//! This describes selected catalog metadata, not all wire layouts or behavior.
//! Fixed-width little-endian fields and length prefixes avoid Rust padding,
//! pointers, host endianness and ambiguous concatenations.
use super::abi::Tables;

pub fn visit(t: Tables, mut emit: impl FnMut(&[u8])) {
    emit(b"nvdriver:rm-catalog:v1\0");
    for methods in [t.methods, t.extra] {
        emit(&(methods.len() as u64).to_le_bytes());
        for m in methods {
            for v in [
                m.class,
                m.id,
                m.flags,
                m.access_right,
                m.param_size,
                m.handler,
            ] {
                emit(&v.to_le_bytes());
            }
        }
    }
    emit(&(t.ancestors.len() as u64).to_le_bytes());
    for (class, parents) in t.ancestors {
        emit(&class.to_le_bytes());
        emit(&(parents.len() as u64).to_le_bytes());
        for p in *parents {
            emit(&p.to_le_bytes());
        }
    }
    emit(&(t.resources.len() as u64).to_le_bytes());
    for r in t.resources {
        for v in [
            r.class,
            r.internal_class,
            r.parameter_size,
            u32::from(r.required),
            u32::from(r.multi_instance),
            u32::from(r.any_parent),
            r.flags,
            r.free_priority,
            r.required_rights_count,
        ] {
            emit(&v.to_le_bytes());
        }
        emit(&(r.parents.len() as u64).to_le_bytes());
        for p in r.parents {
            emit(&p.to_le_bytes());
        }
        emit(&(r.class_info_symbol.len() as u64).to_le_bytes());
        emit(r.class_info_symbol.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::rmapi::{
        abi::{self, Abi},
        control_table::ControlMethod,
    };
    use std::vec::Vec;

    fn encode(t: Tables) -> Vec<u8> {
        let mut out = Vec::new();
        visit(t, |b| out.extend_from_slice(b));
        out
    }

    #[test]
    fn canonical_format_has_domain_and_length_boundaries() {
        static M: [ControlMethod; 1] = [ControlMethod {
            class: 0x1020304,
            id: 2,
            flags: 3,
            access_right: 4,
            param_size: 5,
            handler: 6,
        }];
        let a = encode(Tables {
            methods: &M,
            extra: &[],
            ancestors: &[],
            resources: &[],
        });
        let mut expected = b"nvdriver:rm-catalog:v1\0".to_vec();
        expected.extend_from_slice(&1u64.to_le_bytes());
        for v in [0x1020304u32, 2, 3, 4, 5, 6] {
            expected.extend_from_slice(&v.to_le_bytes());
        }
        expected.extend_from_slice(&[0; 24]);
        assert_eq!(a, expected);
        assert_ne!(
            a,
            encode(Tables {
                methods: &[],
                extra: &M,
                ancestors: &[],
                resources: &[]
            })
        );
    }

    #[test]
    fn compiled_catalogs_are_deterministic_and_distinct() {
        let a = encode(abi::tables(Abi::R580));
        assert_eq!(a, encode(abi::tables(Abi::R580)));
        assert!(a.len() > 40_000);
        for profile in crate::profile::PROFILES {
            let t = &profile.tables;
            let make = || Tables {
                methods: t.methods,
                extra: &[],
                ancestors: t.ancestors,
                resources: t.resources,
            };
            let b = encode(make());
            assert_eq!(b, encode(make()));
            assert_ne!(a, b);
        }
    }
}
