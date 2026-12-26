//! Allocation contracts from the 621.01 Windows RM registry.
//!
//! [D] 1400f47a0 sorts the 234 descriptors before lookup. The GPU class
//! query is a different inventory. Group external keys by behavior here,
//! without using table positions or kernel pointers as class identities.
//! Admission to a class is separate from implementation of its constructor.
use super::RmServer;
use nv_win_abi::NvStatus;

const INVALID_PARENT: NvStatus = NvStatus(0x36);

#[derive(Clone, Copy)]
pub(super) struct Class {
    bytes: u16,
    required: bool,
    multiple: bool,
    parents: &'static [u32],
}

impl Class {
    const fn optional(bytes: u16, parents: &'static [u32]) -> Self {
        Self {
            bytes,
            required: false,
            multiple: true,
            parents,
        }
    }
    const fn required(bytes: u16, parents: &'static [u32]) -> Self {
        Self {
            required: true,
            ..Self::optional(bytes, parents)
        }
    }
    const fn single(self) -> Self {
        Self {
            multiple: false,
            ..self
        }
    }

    // 1400f4880 returns zero bytes when an optional pointer is absent.
    pub(super) fn accepts_size(self, n: u32) -> bool {
        if n == 0 {
            !self.required
        } else {
            n == u32::from(self.bytes)
        }
    }

    fn accepts_parent(self, parent: u32) -> bool {
        self.parents.is_empty() || self.parents.contains(&family(parent))
    }
}

// Use the lowest public class number as the comparison key for each
// family used by a parent list or a single-instance constraint. This
// groups aliases without changing the class reported by a reference.
pub(super) fn family(class: u32) -> u32 {
    match class {
        0x0000 | 0x0001 | 0x0041 => 0x0000,
        0x906f | 0xa06f | 0xa16f | 0xb06f | 0xc06f | 0xc36f | 0xc46f | 0xc56f | 0xc86f | 0xc96f
        | 0xca6f | 0xcb6f => 0x906f,
        0xb8fa | 0xc6fa | 0xc7fa | 0xc9fa | 0xcdfa | 0xcefa | 0xcffa | 0xd1fa | 0xd2fa => 0xb8fa,
        0xc371 | 0xc671 | 0xc771 | 0xc971 | 0xca71 | 0xcb71 | 0xcc71 => 0xc371,
        0xc570 | 0xc670 | 0xc770 | 0xc970 | 0xca70 | 0xcb70 | 0xcc70 => 0xc570,
        0xc573 | 0xc673 | 0xc773 | 0xc973 | 0xca73 | 0xcb73 | 0xcc73 => 0xc573,
        0xc763 | 0xc863 => 0xc763,
        _ => class,
    }
}

// 1402c5f16..5fde. Parent lists are expressed in the same public keys.
// Roots are handled separately. The five transformed descriptors with
// no list are exempt from the ordinary parent-class test.
pub(super) fn lookup(class: u32) -> Option<Class> {
    Some(match class {
        0x0000 | 0x0001 | 0x0041 => Class::optional(4, &[]).single(),
        0x0002 => Class::required(32, &[]),
        0x0004 | 0x0100 | 0x208f | 0x402c | 0x85b6 | 0xb6b9 | 0xc310 | 0xc369 | 0xc371 | 0xc671
        | 0xc771 | 0xc971 | 0xca71 | 0xcb71 | 0xcbca | 0xcc71 => {
            Class::optional(0, &[0x2080]).single()
        }
        0x0005 | 0x0078 | 0x0079 | 0x007e => Class::required(24, &[]),
        0x000f => Class::required(16, &[0x0000]).single(),
        0x0020 => Class::optional(4, &[0x0000]).single(),
        0x003e | 0x50a0 => Class::required(128, &[0x0080]),
        0x003f | 0x0076 | 0x844c | 0xa080 | 0xa083 | 0xc372 => Class::optional(0, &[0x0080]),
        0x0040 => Class::required(128, &[0x0080, 0x2080]),
        0x0060 | 0x30f1 => Class::required(4, &[0x0000]),
        0x0070 | 0x00c2 | 0x90e8 => Class::required(24, &[0x0080]),
        0x0071 => Class::required(40, &[0x0080]),
        0x0072 => Class::required(32, &[0x2080]),
        0x0073 | 0x90ec | 0xc570 | 0xc670 | 0xc770 | 0xc970 | 0xca70 | 0xcb70 | 0xcc70 => {
            Class::optional(0, &[0x0080]).single()
        }
        0x007d | 0x9074 | 0x95a1 | 0xc076 | 0xcba2 => Class::optional(0, &[0x906f]),
        0x0080 => Class::optional(56, &[0x0000]),
        0x0081..=0x0083 => Class::required(152, &[0x0080, 0x2080]),
        0x008f | 0x9096 | 0x90e6 | 0x90e7 | 0xa081 | 0xc361 | 0xc461 | 0xc561 => {
            Class::optional(0, &[0x2080])
        }
        0x0090 | 0x0093 => Class::optional(0, &[0x906f, 0xa06c]),
        0x0091 => Class::required(4, &[0x906f]),
        0x0092 => Class::required(32, &[0x0073]),
        0x00b1 => Class::required(120, &[0x0080, 0x2080]),
        0x00c1 => Class::required(304, &[0x0080]),
        0x00c3 | 0xc58b => Class::required(4, &[0x0080]),
        0x00da | 0xb0ce => Class::required(16, &[0x2080]),
        0x00db | 0x00de | 0xb0cd | 0xb2cc | 0xcdcd => Class::required(8, &[0x2080]),
        0x00e0 => Class::required(244, &[0x0000]),
        0x00f1 => Class::required(32, &[0x0000]).single(),
        0x00f8 => Class::required(48, &[0x2080]),
        0x00f9 => Class::required(64, &[0x0000]),
        0x00fb => Class::required(32, &[0x0000]),
        0x00fd | 0x503b => Class::required(88, &[0x0000]),
        0x00fe => Class::required(24, &[0x2080]),
        0x0101 => Class::optional(0, &[0x0080, 0x2080]).single(),
        0x2080 => Class::optional(4, &[0x0080]),
        0x2081 | 0x2082 => Class::optional(4, &[0x2080]),
        0x503c => Class::optional(4, &[0x2080]).single(),
        0x5080 => Class::optional(1, &[0x906f]),
        0x77cc | 0xc639 | 0xc640 => Class::required(8, &[0x0000]).single(),
        0x83de | 0x83df => Class::required(12, &[0x0080]),
        0x900e => Class::optional(0, &[0x0000]).single(),
        0x9010 => Class::required(32, &[0x0080, 0x2080]),
        0x902d | 0xa140 | 0xb097 | 0xb0c0 | 0xb197 | 0xb1c0 | 0xc097 | 0xc0c0 | 0xc197 | 0xc1c0
        | 0xc397 | 0xc3c0 | 0xc597 | 0xc5c0 | 0xc697 | 0xc6c0 | 0xc797 | 0xc7c0 | 0xc997
        | 0xc9c0 | 0xcb97 | 0xcbc0 | 0xcd40 | 0xcd97 | 0xcdc0 | 0xce97 | 0xcec0 | 0xcf97
        | 0xcfc0 => Class::optional(16, &[0x906f]),
        0x9067 => Class::required(16, &[0xa06c]),
        0x906f | 0xa06f | 0xa16f | 0xb06f | 0xc06f | 0xc36f | 0xc46f | 0xc56f | 0xc86f | 0xc96f
        | 0xca6f | 0xcb6f => Class::required(376, &[0x0080, 0xa06c]),
        0x9072 => Class::required(12, &[0x906f]),
        0x90cc => Class::optional(0, &[0x2080, 0x906f, 0xa06c]),
        0x90cd => Class::required(72, &[0x0000]),
        0x90ce => Class::required(128, &[0x0000]),
        0x90d0 => Class::required(104, &[0x0000]),
        0x90f1 => Class::required(56, &[0x0080, 0x2080]),
        0xa06c => Class::required(32, &[0x0080]),
        0xa082 => Class::required(56, &[0x2080]).single(),
        0xa084 => Class::required(88, &[0x2080]).single(),
        0xa0bc | 0xa0bd => Class::required(20, &[0x2080]),
        0xb0b5 | 0xc0b5 | 0xc1b5 | 0xc3b5 | 0xc5b5 | 0xc6b5 | 0xc7b5 | 0xc8b5 | 0xc9b5 | 0xcab5
        | 0xcbb5 => Class::optional(8, &[0x906f]),
        0xb1cc => Class::required(4, &[0x906f, 0xa06c]),
        0xb297 => Class::required(12, &[0x2080]),
        0xa0b0 | 0xb0b0 | 0xb4b7 | 0xb6b0 | 0xb8b0 | 0xb8d1 | 0xc0b7 | 0xc1b0 | 0xc1b7 | 0xc2b0
        | 0xc2b7 | 0xc3b0 | 0xc3b7 | 0xc4b0 | 0xc4b7 | 0xc4d1 | 0xc6b0 | 0xc7b0 | 0xc7b7
        | 0xc9b0 | 0xc9b7 | 0xc9d1 | 0xcdb0 | 0xcdd1 | 0xcdfa | 0xceb0 | 0xceb7 | 0xced0
        | 0xcfb0 | 0xcfb7 | 0xcfd1 | 0xd0b7 | 0xd1b0 | 0xd1b7 | 0xd2b0 | 0xd2d1 => {
            Class::optional(12, &[0x906f])
        }
        0xb8fa | 0xc6fa | 0xc7fa | 0xc9fa | 0xcefa | 0xcffa | 0xd1fa | 0xd2fa => {
            Class::optional(12, &[0x906f]).single()
        }
        0xc365 | 0xcbce => Class::required(4, &[0x2080]),
        0xc572 => Class::required(384, &[0x0080, 0xa06c]),
        0xc573 | 0xc673 | 0xc773 | 0xc973 | 0xca73 | 0xcb73 | 0xcc73 => {
            Class::optional(0, &[0xc570]).single()
        }
        0xc574 => Class::required(8, &[0x0080, 0xa06c]),
        0xc57a | 0xc67a | 0xc97a | 0xca7a | 0xcb7a | 0xcc7a => Class::required(16, &[0xc570]),
        0xc57b | 0xc57d | 0xc57e | 0xc67b | 0xc67d | 0xc67e | 0xc77d | 0xc77f | 0xc97b | 0xc97d
        | 0xc97e | 0xca7b | 0xca7d | 0xca7e | 0xcb7b | 0xcb7d | 0xcb7e | 0xcc7b | 0xcc7d
        | 0xcc7e => Class::required(40, &[0xc570]),
        0xc637 => Class::required(16, &[0x2080]).single(),
        0xc638 => Class::required(16, &[0xc637]).single(),
        0xc661 | 0xc761 => Class::optional(2, &[0x2080]),
        0xc763 | 0xc863 => Class::required(528, &[0x2080]).single(),
        0xcb33 => Class::optional(4, &[0x0000]),
        0xcbcb => Class::optional(8, &[0x2080]),
        0xcbcc => Class::optional(16, &[0x2080]).single(),
        0xd0cd => Class::required(8, &[0x2080]).single(),
        _ => return None,
    })
}

impl RmServer {
    // Ordinary allocations pass through 1402c5bc0 before 1402798e0.
    // Duplicate requests and legacy memory/DMA packets enter independently.
    pub(super) fn check_class(
        &self,
        client: u32,
        parent: u32,
        handle: u32,
        class: u32,
    ) -> Result<(), NvStatus> {
        if !self.has_client(client) {
            return Err(NvStatus::INVALID_CLIENT);
        }
        let rule = lookup(class).ok_or(NvStatus::INVALID_CLASS)?;
        if handle == client && !rule.parents.is_empty() {
            return Err(INVALID_PARENT);
        }
        let parent_class = if parent == client {
            super::rm_class::NV01_ROOT_CLIENT
        } else {
            self.objects[self.object_index(client, parent)?].class_id
        };
        if !rule.multiple
            && self.objects.iter().any(|o| {
                o.in_use
                    && o.h_client == client
                    && o.h_parent == parent
                    && family(o.class_id) == family(class)
            })
        {
            return Err(NvStatus::STATE_IN_USE);
        }
        if !rule.accepts_parent(parent_class) {
            return Err(INVALID_PARENT);
        }
        Ok(())
    }
}
