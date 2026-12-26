//! Which WDDM nodes a non-stall interrupt vector stands for (issue #153).
//!
//! GSP-RM answers `NV2080_CTRL_CMD_INTERNAL_INTR_GET_KERNEL_TABLE` with the
//! vectors of every engine. Layout and engine indices are those of NVIDIA's
//! open kernel modules 620.85.02 (`ctrl2080internal.h`, `engine_idx.h`,
//! read by `intrInitInterruptTable_KERNEL`). The first decoder of this table
//! for this driver is AcidSecs's (`ec580b0`, `gpu/cpu_intr.rs`); it kept the
//! enable bits, this one keeps the engine of each vector.

use crate::rmapi::{channel_engine, engines::EngineInventory, NODE_COUNT};

pub const CMD: u32 = 0x2080_0a5c;
/// `NV2080_CTRL_INTERNAL_INTR_MAX_TABLE_SIZE`.
const ENTRIES: usize = 128;
/// Engine index (u16), PMC mask, stall vector, non-stall vector.
const ENTRY: usize = 16;
/// Count, entries, padding, eight subtree masks (u64), the disabled vector.
pub const SIZE: usize = 4 + ENTRIES * ENTRY + 4 + 8 * 8 + 8;
/// The vectors this driver enables: 0..15, stock's measured leaf 0.
pub const VECTORS: usize = 16;

const _: () = assert!(NODE_COUNT <= u32::BITS as usize);

/// One node mask per enabled vector. An engine can serve several nodes.
pub type VectorNodes = [u32; VECTORS];

/// `MC_ENGINE_IDX_*` as the public RM engine ID, for the engines that carry
/// this driver's channels: GR0 and the twenty copy engines.
const fn public_engine(index: u16) -> Option<u32> {
    match index {
        84 => Some(1),
        15..=24 => Some(index as u32 - 15 + 9),
        25..=34 => Some(index as u32 - 25 + 52),
        _ => None,
    }
}

/// Decodes a finished [`CMD`] reply. `None` when the reply is short or its
/// count is not believable: then no vector may be taken for any node.
pub fn vector_nodes(reply: &[u8], inventory: &EngineInventory) -> Option<VectorNodes> {
    decode(reply, |node| {
        channel_engine(node, Some(inventory)).map(|engine| engine.id())
    })
}

fn decode(reply: &[u8], engine_of: impl Fn(u32) -> Option<u32>) -> Option<VectorNodes> {
    if reply.len() < SIZE {
        return None;
    }
    let word =
        |at: usize| u32::from_le_bytes([reply[at], reply[at + 1], reply[at + 2], reply[at + 3]]);
    let count = word(0) as usize;
    if count == 0 || count > ENTRIES {
        return None;
    }
    let mut nodes = [0; VECTORS];
    for at in (0..count).map(|i| 4 + i * ENTRY) {
        // `NV_INTR_VECTOR_INVALID` is all ones and fails the lookup as well.
        let Some(slot) = nodes.get_mut(word(at + 12) as usize) else {
            continue;
        };
        let Some(engine) = public_engine(u16::from_le_bytes([reply[at], reply[at + 1]])) else {
            continue;
        };
        for node in 0..NODE_COUNT as u32 {
            if engine_of(node) == Some(engine) {
                *slot |= 1 << node;
            }
        }
    }
    Some(nodes)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};

    fn reply(entries: &[(u16, u32)]) -> Vec<u8> {
        let mut bytes = vec![0u8; SIZE];
        bytes[..4].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        for (i, (engine, vector)) in entries.iter().enumerate() {
            let at = 4 + i * ENTRY;
            bytes[at..at + 2].copy_from_slice(&engine.to_le_bytes());
            // The padding after the u16 and the stall vector must not count.
            bytes[at + 2..at + 4].fill(0xff);
            bytes[at + 8..at + 12].copy_from_slice(&7u32.to_le_bytes());
            bytes[at + 12..at + 16].copy_from_slice(&vector.to_le_bytes());
        }
        bytes
    }

    /// Nodes 0 and 3 on GR0, 1 on CE2, 2 on CE11, the others on nothing.
    fn engine_of(node: u32) -> Option<u32> {
        [Some(1), Some(11), Some(53), Some(1)]
            .get(node as usize)
            .copied()
            .flatten()
    }

    #[test]
    fn the_reply_has_the_size_of_the_open_header() {
        assert_eq!(SIZE, 2128);
    }

    #[test]
    fn a_vector_stands_for_every_node_of_its_engine() {
        let nodes = decode(&reply(&[(84, 0), (17, 3), (26, 5)]), engine_of).unwrap();
        let mut want = [0; VECTORS];
        want[0] = 1 << 0 | 1 << 3;
        want[3] = 1 << 1;
        want[5] = 1 << 2;
        assert_eq!(nodes, want);
    }

    #[test]
    fn engines_that_share_a_vector_are_joined() {
        let nodes = decode(&reply(&[(17, 4), (26, 4)]), engine_of).unwrap();
        assert_eq!(nodes[4], 1 << 1 | 1 << 2);
    }

    #[test]
    fn other_engines_and_other_vectors_are_left_out() {
        // GR1, CE0 (no node here), NVDEC0; a vector outside the enabled
        // sixteen; the invalid vector.
        let table = reply(&[(85, 0), (15, 1), (65, 2), (84, 16), (17, u32::MAX)]);
        assert_eq!(decode(&table, engine_of), Some([0; VECTORS]));
    }

    #[test]
    fn copy_engine_indices_become_the_ids_of_the_inventory() {
        let ids: Vec<_> = (15..=34).map(|i| public_engine(i).unwrap()).collect();
        assert_eq!(ids, (9..=18).chain(52..=61).collect::<Vec<_>>());
        assert_eq!((public_engine(14), public_engine(35)), (None, None));
    }

    #[test]
    fn an_unbelievable_reply_is_refused() {
        let mut table = reply(&[(84, 0)]);
        assert_eq!(decode(&table[..SIZE - 1], engine_of), None);
        table[..4].fill(0);
        assert_eq!(decode(&table, engine_of), None);
        table[..4].copy_from_slice(&129u32.to_le_bytes());
        assert_eq!(decode(&table, engine_of), None);
        // The full table is still read.
        let full = reply(&[(84, 0); ENTRIES]);
        assert_eq!(decode(&full, engine_of).unwrap()[0], 1 << 0 | 1 << 3);
    }

    #[test]
    fn vectors_skip_graphics_partners_and_include_copy_aliases() {
        // GR0 reserves CE0 and CE1. The ordinary copy nodes use CE2 and CE3.
        let inventory = crate::rmapi::tests::copy_inventory(&[1, 9, 10, 11, 12], [9, 10]);
        let table = reply(&[(84, 0), (15, 1), (16, 2), (17, 3), (18, 15)]);
        let mut want = [0; VECTORS];
        want[0] = 1 << 0 | 1 << 3 | 1 << 4;
        want[3] = 1 << 1 | 1 << 5;
        want[15] = 1 << 2 | 1 << 6 | 1 << 7 | 1 << 8;
        assert_eq!(vector_nodes(&table, &inventory), Some(want));
    }
}
