//! 1405B4E20. Class 2 has a second lookup after reference creation.
//! The late flag rejection leaves an initialized state for teardown.
use super::{word, NvStatus};
pub mod worker;

/// Constructor arguments and initial scalar values. No driver pointers
/// are imported into the provider's object representation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub selector: u32,
    pub offset: u64,
    pub flags: u32,
    pub flag_one: bool,
    pub mode: u32,
    pub attribute: u32,
    pub limit: u64,
    pub kind: u32,
    pub base: u64,
    pub secondary: u64,
    pub mask: u64,
    pub allocation: u64,
    pub descriptor: u64,
    pub instance: u32,
    pub bindings: u32,
}

/// The first callback resolves a memory reference and returns its parent.
/// The final link is from the memory reference to the new context. Its
/// result does not replace a successful construction status.
pub fn initialize<M: Copy, T>(
    state: &mut Option<State>,
    parent: u32,
    p: &[u8; 32],
    find: impl FnOnce(u32) -> Result<(u32, M), NvStatus>,
    create: impl FnOnce(&State, M) -> Result<T, NvStatus>,
    link: impl FnOnce(M, &T) -> NvStatus,
) -> Result<T, NvStatus> {
    let (actual, memory) = find(word(p, 8))?;
    if actual != parent {
        return Err(NvStatus(0x36));
    }
    let flags = word(p, 4);
    if flags & 3 == 3 {
        return Err(NvStatus(0x29));
    }
    let s = state.insert(State {
        selector: word(p, 0),
        offset: u64::from_le_bytes(p[16..24].try_into().unwrap()),
        flags,
        flag_one: flags & 3 == 1,
        mode: 1 - ((flags >> 28) & 1),
        attribute: (flags >> 20) & 1,
        limit: u64::from_le_bytes(p[24..32].try_into().unwrap()),
        mask: u64::MAX,
        ..State::default()
    });
    if flags & (1 << 29) == 0 {
        return Err(NvStatus(0x29));
    }
    let result = create(s, memory)?;
    link(memory, &result);
    Ok(result)
}

// 1405B42F6 converts the referenced resource to the memory base class.
// These 25 keys contain 4789F2 in the 621.01 inheritance table.
pub(super) fn memory_class(class: u32) -> bool {
    matches!(class,0x3e..=0x40|0x70..=0x72|0x76|0x81..=0x83|0xb1|0xc1..=0xc3|0xde|0xf8|0xf9|0xfd|0x50a0|0x90ce|0xc361|0xc461|0xc561|0xc661|0xc761)
}
