//! DriverEntry PCI inventory (621.01, 14197DDC0). The host bridge
//! selection is independent of the graphics PDO and of the display list.
use nv_win_abi::{wddm::UMDRIVERPRIVATE_SIZE_621, NtStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bridge {
    pub vendor: u16,
    pub device: u16,
    /// The raw +2C and +2E words depend on the PCI header type.
    pub subvendor: u16,
    pub subdevice: u16,
}

impl Bridge {
    pub const EMPTY: Self = Self {
        vendor: 0,
        device: 0,
        subvendor: 0,
        subdevice: 0,
    };
    /// 141957B6E. Only the full R620 NVDX result has this layout.
    pub fn write_private(self, b: &mut [u8]) {
        if b.len() == UMDRIVERPRIVATE_SIZE_621 {
            b[0xcdb8..0xcdbc].copy_from_slice(&u32::from(self.device).to_le_bytes());
            b[0xcdbc..0xcdc0].copy_from_slice(&u32::from(self.vendor).to_le_bytes());
        }
    }
}

pub struct Display {
    pub bus: u32,
    pub device: u32,
    pub config: [u8; 256],
    pub flags: [u8; 5],
}

pub struct Link {
    pub primary: u32,
    pub secondary: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    Bus,
    Address,
}

/// An enumeration owns one reference per index. A present interface
/// needs close even when the get or set callback was missing.
pub trait Provider {
    fn begin(&mut self) -> Option<usize>;
    fn allow_missing(&mut self) -> bool;
    fn enumerated(&self, index: usize) -> bool;
    fn open(&mut self, index: usize) -> Option<bool>;
    fn config(&mut self, index: usize, out: &mut [u8; 256]) -> bool;
    fn property(&mut self, index: usize, key: Property) -> Option<u32>;
    fn close(&mut self);
    fn release(&mut self, index: usize);
    fn diagnostic(&mut self);
    fn end(&mut self);
}

/// Driver-wide, resident storage. Initialize in place before the
/// first scan. Keep the prior bridge if no new entry qualifies.
pub struct Inventory {
    pub bridge: Bridge,
    displays: [Display; 32],
    links: [Link; 64],
    display_count: usize,
    link_count: usize,
}

impl Inventory {
    pub const EMPTY: Self = Self {
        bridge: Bridge::EMPTY,
        displays: [const {
            Display {
                bus: 0,
                device: 0,
                config: [0; 256],
                flags: [0; 5],
            }
        }; 32],
        links: [const {
            Link {
                primary: 0,
                secondary: 0,
            }
        }; 64],
        display_count: 0,
        link_count: 0,
    };
    pub fn displays(&self) -> &[Display] {
        &self.displays[..self.display_count]
    }
    pub fn links(&self) -> &[Link] {
        &self.links[..self.link_count]
    }

    #[inline(never)]
    pub fn scan(&mut self, p: &mut impl Provider) -> NtStatus {
        let mut counts = [0usize; 2];
        if let Some(n) = p.begin() {
            for i in 0..n {
                if p.enumerated(i)
                    && let Some(complete) = p.open(i)
                {
                    if complete {
                        self.inspect(p, i, &mut counts);
                    }
                    p.close();
                }
                p.release(i);
            }
            p.end();
        } else if !p.allow_missing() {
            return NtStatus::INSUFFICIENT_RESOURCES;
        }
        [self.display_count, self.link_count] = counts;
        NtStatus::SUCCESS
    }

    #[inline(never)]
    fn inspect(&mut self, p: &mut impl Provider, index: usize, counts: &mut [usize; 2]) {
        let mut b = [0; 256];
        if !p.config(index, &mut b) {
            return;
        }
        let Some(bus) = p.property(index, Property::Bus) else {
            return;
        };
        let Some(address) = p.property(index, Property::Address) else {
            return;
        };
        let device = address >> 16;
        let word = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let vendor = word(0);
        let id = word(2);
        let class = b[11];
        let subclass = b[10];
        if (bus == 0 && device == 0 && matches!(class, 5 | 6))
            || (class == 6 && (vendor == 0x10de || (vendor == 0x17cb && bus == 0x200)))
        {
            self.bridge = Bridge {
                vendor,
                device: id,
                subvendor: word(0x2c),
                subdevice: word(0x2e),
            };
        }
        if class == 3 && (subclass & 0x7f == 0 || vendor == 0x10de) {
            // Stock diagnoses reaching 32 slots. Do not write past them.
            if let Some(row) = self.displays.get_mut(counts[0]) {
                row.bus = bus;
                row.device = device;
                row.config.copy_from_slice(&b);
                row.flags[0] = 0;
                row.flags[1] = u8::from(subclass == 2);
                row.flags[2] = u8::from(b[4] & 1 != 0 && subclass != 2);
                row.flags[4] = u8::from((bus == 0 || vendor == 0x1002) && subclass & 0x7f == 0);
                counts[0] += 1;
            }
            if counts[0] >= self.displays.len() {
                p.diagnostic();
            }
        }
        if vendor == 0x10de && matches!(id, 0x1b3 | 0x5b0..=0x5bf) {
            if let Some(link) = self.links.get_mut(counts[1]) {
                link.primary = u32::from(b[0x18]);
                link.secondary = u32::from(b[0x19]);
                counts[1] += 1;
            } else {
                p.diagnostic();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rmapi::RmServer;
    extern crate std;

    #[test]
    fn host_identity_is_independent_of_the_graphics_pdo() {
        let mut rm = RmServer::new();
        rm.host_bridge = Bridge {
            vendor: 0x10de,
            device: 0x5b0,
            subvendor: 0x5555,
            subdevice: 0x6666,
        };
        let mut reply = std::vec![0;UMDRIVERPRIVATE_SIZE_621];
        rm.write_private(None, 1, &mut reply).unwrap();
        assert_eq!(&reply[0xcdb8..0xcdc0], &[0xb0, 5, 0, 0, 0xde, 0x10, 0, 0]);
        rm.init_zeroed();
        assert_eq!(rm.host_bridge, Bridge::EMPTY);
        reply.fill(0xa5);
        let n = reply.len() - 1;
        Bridge::EMPTY.write_private(&mut reply[..n]);
        assert!(reply.iter().all(|&v| v == 0xa5));
    }
}
