//! GB202 R620 transport interface selection (621.01, 1402fe6a0).
//!
//! Values are protocol revisions, not function addresses. Each table entry
//! lists the observed version boundaries where its operation changes. Zero
//! denotes the initial binding of that slot, which can itself be a handler.
//! Selection does not imply the corresponding operation is implemented.

/// The two interfaces owned by one transport. Keep the complete version
/// DWORD even though the observed boundaries use only its upper half.
pub struct R620Interfaces {
    version: u32,
    primary: [u16; 205],
    secondary: [u16; 66],
}

impl Default for R620Interfaces {
    fn default() -> Self {
        let mut interfaces = Self {
            version: 0,
            primary: [0; 205],
            secondary: [0; 66],
        };
        interfaces.bind(Self::INITIAL);
        interfaces
    }
}

impl R620Interfaces {
    /// 140648b20, before GSP_INIT.
    pub const INITIAL: u32 = 0x300b_0000;

    /// 14174edf0 then 141752980. A second tag can replace a newer
    /// table with an older one. Restore each default before selection.
    pub fn bind(&mut self, version: u32) {
        self.version = version;
        let v = (version >> 16) as u16;
        for (slot, revisions) in self.primary.iter_mut().zip(PRIMARY.iter()) {
            *slot = selection(v, revisions);
        }
        for (slot, revisions) in self.secondary.iter_mut().zip(SECONDARY.iter()) {
            *slot = selection(v, revisions);
        }
        // The second interface retires this operation at 1A07.
        if v >= 0x1a07 {
            self.secondary[(0xa0 - 8) / 8] = 0;
        }
    }

    pub const fn version(&self) -> u32 {
        self.version
    }

    /// Revision of an operation at a byte offset from P.
    pub fn primary(&self, offset: usize) -> Option<u16> {
        lookup(&self.primary, offset, 0x38)
    }

    /// Revision of an operation at a byte offset from P+998h.
    pub fn secondary(&self, offset: usize) -> Option<u16> {
        lookup(&self.secondary, offset, 8)
    }
}

fn lookup(slots: &[u16], offset: usize, start: usize) -> Option<u16> {
    if offset & 7 != 0 {
        return None;
    }
    slots.get(offset.checked_sub(start)? / 8).copied()
}

fn selection(v: u16, revisions: &[u16]) -> u16 {
    revisions
        .iter()
        .copied()
        .rev()
        .find(|&candidate| candidate <= v)
        .unwrap_or(0)
}

static PRIMARY: [&[u16]; 205] = [
    &[0x0300],                                                 // +038
    &[0x2800],                                                 // +040
    &[0x1e0c],                                                 // +048
    &[0x1a09],                                                 // +050
    &[0x2706],                                                 // +058
    &[0x090b],                                                 // +060
    &[],                                                       // +068
    &[0x2807],                                                 // +070
    &[0x1e0c],                                                 // +078
    &[0x1c0c],                                                 // +080
    &[0x1c05],                                                 // +088
    &[0x1f0a],                                                 // +090
    &[],                                                       // +098
    &[0x0700],                                                 // +0a0
    &[0x1a0e],                                                 // +0a8
    &[0x1a05],                                                 // +0b0
    &[0x1a0c],                                                 // +0b8
    &[0x1d06, 0x3008],                                         // +0c0
    &[],                                                       // +0c8
    &[0x0300],                                                 // +0d0
    &[0x1c04],                                                 // +0d8
    &[0x1c05],                                                 // +0e0
    &[0x1a0e],                                                 // +0e8
    &[0x2f02],                                                 // +0f0
    &[0x0300],                                                 // +0f8
    &[0x290b],                                                 // +100
    &[0x0300],                                                 // +108
    &[0x0300],                                                 // +110
    &[0x0300],                                                 // +118
    &[0x1a1d, 0x2b09],                                         // +120
    &[0x1a09],                                                 // +128
    &[0x2b0d, 0x3006],                                         // +130
    &[0x2405, 0x2e01],                                         // +138
    &[0x0300],                                                 // +140
    &[0x1a1f],                                                 // +148
    &[0x2809, 0x2b11, 0x2d01],                                 // +150
    &[0x1e05],                                                 // +158
    &[0x2102],                                                 // +160
    &[0x1a1f],                                                 // +168
    &[0x0300],                                                 // +170
    &[0x1a10],                                                 // +178
    &[],                                                       // +180
    &[0x1e06],                                                 // +188
    &[0x1a0e],                                                 // +190
    &[0x1a20],                                                 // +198
    &[0x1a09],                                                 // +1a0
    &[0x1301],                                                 // +1a8
    &[0x1a0a],                                                 // +1b0
    &[],                                                       // +1b8
    &[0x1f0e],                                                 // +1c0
    &[0x1a0e],                                                 // +1c8
    &[0x1400],                                                 // +1d0
    &[0x1a1a],                                                 // +1d8
    &[0x0300, 0x2c05],                                         // +1e0
    &[0x2909],                                                 // +1e8
    &[0x2e0b],                                                 // +1f0
    &[0x1a09],                                                 // +1f8
    &[0x2f02],                                                 // +200
    &[0x2509],                                                 // +208
    &[0x0300],                                                 // +210
    &[0x1e0e],                                                 // +218
    &[0x0300],                                                 // +220
    &[0x0700],                                                 // +228
    &[0x1a10],                                                 // +230
    &[0x0500],                                                 // +238
    &[0x0300],                                                 // +240
    &[0x1a0c],                                                 // +248
    &[0x2107],                                                 // +250
    &[0x2a06],                                                 // +258
    &[0x1f0d],                                                 // +260
    &[0x1a09],                                                 // +268
    &[0x1e0a],                                                 // +270
    &[0x2303],                                                 // +278
    &[0x2103],                                                 // +280
    &[0x1a1f],                                                 // +288
    &[0x2108],                                                 // +290
    &[0x2406],                                                 // +298
    &[0x1e04],                                                 // +2a0
    &[0x2907],                                                 // +2a8
    &[0x2108],                                                 // +2b0
    &[0x1a0e],                                                 // +2b8
    &[0x2907],                                                 // +2c0
    &[0x1e05],                                                 // +2c8
    &[0x1f0a],                                                 // +2d0
    &[0x1f0d],                                                 // +2d8
    &[0x2b12],                                                 // +2e0
    &[0x1a0a],                                                 // +2e8
    &[0x1a0c],                                                 // +2f0
    &[0x0300],                                                 // +2f8
    &[0x2700, 0x2b00],                                         // +300
    &[0x1c05],                                                 // +308
    &[0x1a16],                                                 // +310
    &[0x1a10],                                                 // +318
    &[0x1a0a],                                                 // +320
    &[0x1a09],                                                 // +328
    &[0x0300],                                                 // +330
    &[0x0300],                                                 // +338
    &[0x1a0c],                                                 // +340
    &[0x1a1f],                                                 // +348
    &[0x1c0b],                                                 // +350
    &[0x1b04],                                                 // +358
    &[0x2701],                                                 // +360
    &[0x1c0a],                                                 // +368
    &[0x1301, 0x3002, 0x300a],                                 // +370
    &[0x250e],                                                 // +378
    &[0x2907],                                                 // +380
    &[],                                                       // +388
    &[0x1a0e],                                                 // +390
    &[],                                                       // +398
    &[0x1a0f],                                                 // +3a0
    &[0x1a1e],                                                 // +3a8
    &[0x0300],                                                 // +3b0
    &[0x1e0a],                                                 // +3b8
    &[0x1a1a],                                                 // +3c0
    &[0x2a05],                                                 // +3c8
    &[0x1a10],                                                 // +3d0
    &[0x1a09],                                                 // +3d8
    &[],                                                       // +3e0
    &[0x1812],                                                 // +3e8
    &[0x2106],                                                 // +3f0
    &[0x3007],                                                 // +3f8
    &[0x1a09],                                                 // +400
    &[0x1c05],                                                 // +408
    &[0x0300, 0x1f07],                                         // +410
    &[0x2105],                                                 // +418
    &[0x1a08],                                                 // +420
    &[0x0300],                                                 // +428
    &[0x0300],                                                 // +430
    &[0x1a0a],                                                 // +438
    &[0x290c, 0x2e01],                                         // +440
    &[0x1a0a],                                                 // +448
    &[0x2604, 0x2b07],                                         // +450
    &[0x1a10],                                                 // +458
    &[0x1a09],                                                 // +460
    &[0x1f0c],                                                 // +468
    &[0x2108],                                                 // +470
    &[0x1a1f],                                                 // +478
    &[0x1a0c],                                                 // +480
    &[0x290a],                                                 // +488
    &[0x1c08],                                                 // +490
    &[0x0600],                                                 // +498
    &[0x1a14],                                                 // +4a0
    &[0x2305],                                                 // +4a8
    &[0x2302],                                                 // +4b0
    &[0x2106],                                                 // +4b8
    &[0x2907],                                                 // +4c0
    &[0x1f0d],                                                 // +4c8
    &[0x1201],                                                 // +4d0
    &[0x0600],                                                 // +4d8
    &[0x1a0e],                                                 // +4e0
    &[0x0300, 0x2c05],                                         // +4e8
    &[0x250c],                                                 // +4f0
    &[0x2a01],                                                 // +4f8
    &[0x1a0f],                                                 // +500
    &[0x2504],                                                 // +508
    &[0x1a10],                                                 // +510
    &[0x2806],                                                 // +518
    &[0x2902],                                                 // +520
    &[0x0801],                                                 // +528
    &[0x2908],                                                 // +530
    &[0x2701, 0x2d00],                                         // +538
    &[0x2512],                                                 // +540
    &[0x1c02],                                                 // +548
    &[0x1a0f],                                                 // +550
    &[0x2a05],                                                 // +558
    &[0x0908],                                                 // +560
    &[0x1a0f],                                                 // +568
    &[0x210b],                                                 // +570
    &[0x1a1c],                                                 // +578
    &[0x1e0b],                                                 // +580
    &[0x1c0a],                                                 // +588
    &[0x1a0e],                                                 // +590
    &[0x1f0a],                                                 // +598
    &[0x1500],                                                 // +5a0
    &[0x1a09],                                                 // +5a8
    &[0x1a10],                                                 // +5b0
    &[0x1a23],                                                 // +5b8
    &[0x0300],                                                 // +5c0
    &[0x0300],                                                 // +5c8
    &[0x1a0e],                                                 // +5d0
    &[0x1704, 0x2508, 0x2600, 0x2700, 0x2906, 0x2b04, 0x2c01], // +5d8
    &[],                                                       // +5e0
    &[0x1c05],                                                 // +5e8
    &[0x1c05],                                                 // +5f0
    &[0x1a0a],                                                 // +5f8
    &[0x1402],                                                 // +600
    &[0x290a],                                                 // +608
    &[0x2511, 0x2a04, 0x2b03, 0x2b05, 0x2b0c, 0x2b13, 0x2e0c], // +610
    &[0x1f05, 0x2a00, 0x2b0e, 0x2e08],                         // +618
    &[0x0300],                                                 // +620
    &[0x1c05],                                                 // +628
    &[0x1e0e],                                                 // +630
    &[0x1d05],                                                 // +638
    &[0x0600, 0x2b0f, 0x2e07, 0x3004],                         // +640
    &[0x1c04],                                                 // +648
    &[0x1500],                                                 // +650
    &[0x1f04],                                                 // +658
    &[0x251b, 0x3006],                                         // +660
    &[0x0300],                                                 // +668
    &[0x1e07],                                                 // +670
    &[0x0707],                                                 // +678
    &[0x1a0e],                                                 // +680
    &[0x2605],                                                 // +688
    &[0x1a09],                                                 // +690
    &[0x1f0b, 0x2e04, 0x2e0d],                                 // +698
];

static SECONDARY: [&[u16]; 66] = [
    &[0x1a18],         // +008
    &[0x1a0d, 0x2409], // +010
    &[0x0300, 0x3004], // +018
    &[0x2b10],         // +020
    &[0x0300],         // +028
    &[
        0x1501, 0x2406, 0x2602, 0x2704, 0x2801, 0x2808, 0x2c02, 0x3009,
    ], // +030
    &[0x2201],         // +038
    &[0x1503],         // +040
    &[0x2506],         // +048
    &[0x2001, 0x2408], // +050
    &[0x1a07, 0x2f04, 0x3001], // +058
    &[0x2501],         // +060
    &[0x1b05, 0x1c06, 0x2e09], // +068
    &[0x2b10],         // +070
    &[0x1a0d, 0x2d03], // +078
    &[0x250e],         // +080
    &[0x1a1f],         // +088
    &[0x0300, 0x1201], // +090
    &[0x250e, 0x2700, 0x2701, 0x2a07, 0x2b08, 0x2e03, 0x2e0c], // +098
    &[0x1807],         // +0a0
    &[0x1a07],         // +0a8
    &[0x2004, 0x2e01], // +0b0
    &[0x180b, 0x2513], // +0b8
    &[0x1b05, 0x2507], // +0c0
    &[0x1a07, 0x2500], // +0c8
    &[
        0x1b05, 0x1c03, 0x1d03, 0x2b01, 0x2d02, 0x2e09, 0x2f06, 0x3000,
    ], // +0d0
    &[0x1b05],         // +0d8
    &[
        0x1b04, 0x1c01, 0x1e02, 0x2101, 0x2202, 0x2300, 0x2402, 0x2403, 0x2407, 0x2900, 0x2c03,
        0x2e06,
    ], // +0e0
    &[0x2302, 0x2401], // +0e8
    &[0x2b06],         // +0f0
    &[0x2505, 0x2705, 0x2804], // +0f8
    &[0x1a0d, 0x1c09, 0x2702], // +100
    &[0x1807, 0x2405, 0x2e01], // +108
    &[0x0300, 0x3004], // +110
    &[0x1d04],         // +118
    &[0x0700, 0x1a19, 0x210c], // +120
    &[0x0300],         // +128
    &[0x2905],         // +130
    &[0x2b06],         // +138
    &[0x0300, 0x250e], // +140
    &[0x2b0a, 0x3005], // +148
    &[0x1201, 0x2405, 0x2802], // +150
    &[0x2601],         // +158
    &[0x0500],         // +160
    &[0x0700],         // +168
    &[0x210a, 0x2e0a], // +170
    &[0x1502, 0x2b11], // +178
    &[0x1b05],         // +180
    &[0x0300],         // +188
    &[0x250b],         // +190
    &[0x1e02],         // +198
    &[0x1600],         // +1a0
    &[0x1a0f, 0x1c09], // +1a8
    &[0x1a07],         // +1b0
    &[0x2503],         // +1b8
    &[0x2500, 0x2c07], // +1c0
    &[0x1a07, 0x1a11, 0x1b01, 0x2603, 0x2903], // +1c8
    &[0x1b05, 0x1e03, 0x1f01, 0x2a02, 0x2b0b, 0x2e02, 0x2f00], // +1d0
    &[0x0400, 0x3004], // +1d8
    &[0x0300, 0x2b02], // +1e0
    &[0x0601, 0x1b00, 0x250f, 0x2a08, 0x2e05, 0x2f01], // +1e8
    &[0x1f08],         // +1f0
    &[0x1e09, 0x3003], // +1f8
    &[0x1b05],         // +200
    &[0x1b05],         // +208
    &[0x0600, 0x2b0f, 0x2e07, 0x3004], // +210
];
