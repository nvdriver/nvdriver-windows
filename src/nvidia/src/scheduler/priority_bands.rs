//! SetupPriorityBands data transformations. See analysis/closed-driver-621/wddm-priority-bands.md.

#[derive(Clone, Copy)]
#[repr(C)]
pub struct PriorityBands {
    pub grace: [u64; 4],
    pub process_quantum: [u64; 4],
    pub process_grace: [u64; 4],
    pub target_normal_percentage: u32,
}

impl PriorityBands {
    /// Primary scheduler, engine +0x418. Caller holds the engine lock.
    pub fn engine_update(&self) -> [u64; 3] {
        [
            u64::from(self.target_normal_percentage),
            self.process_quantum[2],
            self.process_grace[2],
        ]
    }

    /// Alternate scheduler, +0x990. The cache has no command or node tag.
    fn alternate_cache(&self, percentage_override: u32) -> [u8; 56] {
        let mut cache = [0; 56];
        let values = self
            .grace
            .iter()
            .chain(&self.process_quantum)
            .chain(&self.process_grace);
        for (dst, value) in cache[4..52].as_chunks_mut::<4>().0.iter_mut().zip(values) {
            *dst = (*value as u32).to_le_bytes();
        }
        cache[52] = if percentage_override == 0 {
            self.target_normal_percentage
        } else {
            percentage_override
        } as u8;
        cache
    }

    /// Visit present (engine, node flags, node ID) tuples in engine-major order.
    pub fn update_alternate(
        &self,
        cache: &mut [u8; 56],
        percentage_override: u32,
        nodes: impl IntoIterator<Item = (u32, u32, u8)>,
        mut send: impl FnMut(u32, &[u8; 56]),
    ) {
        *cache = [0; 56];
        for (engine, flags, id) in nodes {
            if flags & (1 << 25) != 0 {
                *cache = self.alternate_cache(percentage_override);
                let mut command = *cache;
                command[0] = 4;
                command[1] = id;
                send(engine, &command);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_preserves_high_halves_and_alternate_truncates() {
        assert_eq!(core::mem::size_of::<PriorityBands>(), 0x68);
        assert_eq!(
            core::mem::offset_of!(PriorityBands, target_normal_percentage),
            0x60
        );
        let bands = PriorityBands {
            grace: [0, 1, 2, 3],
            process_quantum: [4, 5, 0x10_00000006, 7],
            process_grace: [8, 9, 0x14_0000000a, 11],
            target_normal_percentage: 0x12345678,
        };
        assert_eq!(
            bands.engine_update(),
            [0x12345678, 0x10_00000006, 0x14_0000000a]
        );
        let mut cache = [0xcc; 56];
        bands.update_alternate(&mut cache, 0, [(0, !(1 << 25), 3)], |_, _| unreachable!());
        assert_eq!(cache, [0; 56]);
        let mut expected = [0; 56];
        for i in 0..12 {
            expected[4 + i * 4] = i as u8;
        }
        expected[52] = 0x78;
        assert_eq!(bands.alternate_cache(256)[52], 0);
        assert_eq!(bands.alternate_cache(345)[52], 89);
        let mut calls = 0;
        bands.update_alternate(
            &mut cache,
            0,
            [(0, 1 << 25, 0xa7), (1, 0, 2), (1, 1 << 25, 0xa8)],
            |engine, command| {
                assert_eq!(engine, calls);
                let mut tagged = expected;
                tagged[..2].copy_from_slice(&[4, 0xa7 + calls as u8]);
                assert_eq!(*command, tagged);
                calls += 1;
            },
        );
        assert_eq!(calls, 2);
        assert_eq!(cache, expected);
    }
}
