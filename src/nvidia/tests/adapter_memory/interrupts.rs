//! Synthetic data at the checked write boundary. The vector ordinals,
//! MMU enable bits and mode match the 632 idle profile.
use super::{acquire, release, Driver};
use nv_win_abi::NvStatus;
use nv_win_core::gpu::interrupts::{Call, Device, Platform, Vectors};
use std::cell::{Cell, RefCell};

pub(super) struct Io {
    device: Device,
    locked: Cell<bool>,
    control: Cell<u32>,
    selected: Cell<u8>,
    writes: RefCell<Vec<(u32, u32, bool)>>,
    calls: RefCell<Vec<Call>>,
    diagnostics: RefCell<Vec<u32>>,
}

pub(super) struct Held<'a>(&'a Cell<bool>);
impl Drop for Held<'_> {
    fn drop(&mut self) {
        assert!(self.0.replace(false))
    }
}
impl Platform for Io {
    type Guard<'a> = Held<'a>;
    fn lookup(&self, i: u32) -> Option<&Device> {
        (i == self.device.instance).then_some(&self.device)
    }
    fn enter(&self, i: u32) -> Self::Guard<'_> {
        assert_eq!(i, self.device.instance);
        assert!(!self.locked.replace(true));
        Held(&self.locked)
    }
    fn group_state(&self) -> u8 {
        self.selected.get()
    }
    fn select(&self, v: u8) {
        assert!(!self.locked.get());
        self.selected.set(v)
    }
    fn control(&self) -> u32 {
        self.control.get()
    }
    fn set_control(&self, v: u32) {
        assert!(self.locked.get());
        self.control.set(v)
    }
    fn mode(&self) -> u32 {
        0x100
    }
    fn auxiliary_enter(&self) {
        panic!("unexpected auxiliary entry")
    }
    fn auxiliary_leave(&self) {
        panic!("unexpected auxiliary release")
    }
    fn diagnostic(&self, n: u32) {
        self.diagnostics.borrow_mut().push(n)
    }
    fn write(&self, off: u32, v: u32) {
        assert_eq!(self.selected.get(), 0);
        self.writes.borrow_mut().push((off, v, self.locked.get()));
    }
    fn observe(&self, c: Call) {
        self.calls.borrow_mut().push(c)
    }
}

fn profile() -> Io {
    Io {
        device: Device {
            a4f: true,
            a45: true,
            flag_5479: true,
            flag_2ec: true,
            flag_2ee: true,
            vectors: Vectors {
                mmu: 9,
                vector_308: 64,
                vector_30c: 72,
                vector_314: 151,
                group_2: 0x101,
                group_6: 4,
                mask_2f8: 0x2_0000_0001,
                mask_300: 0xffff_fffe_ffff_ffff,
                mask_520: 0x3_0000_0001,
                ..Default::default()
            },
            ..Default::default()
        },
        locked: Cell::new(false),
        control: Cell::new(0x54),
        selected: Cell::new(0x80),
        writes: RefCell::default(),
        calls: RefCell::default(),
        diagnostics: RefCell::default(),
    }
}

#[test]
fn guard_orders_requests_around_the_inner_device_lock() {
    let mut d = Driver::new(1);
    d.controller = Some(profile());
    let io = d.controller.as_ref().unwrap();
    assert_eq!(acquire(&d, 1, 10), Ok(1));
    assert_eq!(io.control(), 0x54);
    assert_eq!(io.selected.get(), 0x80);
    assert_eq!(release(&d, 1, None, 11), NvStatus::OK);
    assert_eq!(io.control(), 0x55);
    assert!(!io.locked.get());
    assert_eq!(io.selected.get(), 0x80);
    assert_eq!(
        *io.writes.borrow(),
        [
            (0x1408, 0x101, false),
            (0x1410, 0xffff_fffe, false),
            (0x1414, u32::MAX, false),
            (0x1610, 1, false),
            (0x1210, 1 << 23, true),
            (0x1208, 0x101, false),
            (0x1210, 2, false),
            (0x1214, 1, false),
            (0x1608, !0x101, false)
        ]
    );
    let calls = io.calls.borrow();
    assert!(calls.contains(&Call::Mask {
        nonzero_mode: false,
        word: 1,
        bits: 3
    }));
    assert!(calls.contains(&Call::Mask {
        nonzero_mode: true,
        word: 1,
        bits: u32::MAX
    }));
    assert!(io.diagnostics.borrow().is_empty());
}

#[test]
fn route_and_checked_group_masks_use_distinct_invalid_value_rules() {
    let mut io = profile();
    io.device.vectors.group_2 = 0xffff;
    io.device.vectors.group_6 = 0b1010;
    io.device.vectors.base = 0xffff_f000;
    nv_win_core::gpu::interrupts::releasing(&io, 0);
    assert_eq!(*io.diagnostics.borrow(), [0x21c, 0x785, 0x89]);
    assert_eq!(io.writes.borrow()[1], (0x208, 2, false));
    assert_eq!(io.writes.borrow().last(), Some(&(0x608, u32::MAX, false)));
    io.device.secondary = 1;
    io.writes.borrow_mut().clear();
    nv_win_core::gpu::interrupts::acquired(&io, 0);
    assert!(io.writes.borrow().is_empty());
}
