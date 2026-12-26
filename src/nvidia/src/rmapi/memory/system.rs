//! Private class 3E entry of 14015DE50. It can request a mapping before
//! returning the allocation. The adapter's CPU alias is a separate call.
use super::{put, word, Allocation, NvStatus};

/// 14195EB90. The requested limit is inclusive. No caller CPU pointer
/// enters the packet and the trailing four bytes are zero.
pub(super) fn packet(owner: super::Handles, handle: u32, flags: u32, limit: u64) -> [u8; 48] {
    let mut b = [0; 48];
    put(&mut b, 0, owner.client);
    put(&mut b, 4, owner.device);
    put(&mut b, 8, handle);
    put(&mut b, 12, 0x3e);
    put(&mut b, 16, flags);
    b[32..40].copy_from_slice(&limit.to_le_bytes());
    put(&mut b, 40, NvStatus::NOT_SUPPORTED.0);
    b
}

pub enum Request<'a> {
    Allocate(Allocation<'a>),
    /// Offset and flags are both zero at context slot +18.
    Map {
        client: u32,
        device: u32,
        handle: u32,
        bytes: u64,
        address: &'a mut u64,
    },
    Free {
        client: u32,
        handle: u32,
    },
}

/// 1403D4F00 after the stricter 14015D63D checks.
fn parameters(flags: u32, bytes: u64) -> Result<[u8; 128], NvStatus> {
    let kind = (flags >> 12) & 15;
    if flags & 0xf00 != 0 || flags & 0x30000 == 0x10000 || kind > 5 {
        return Err(NvStatus(0x29));
    }
    let mut b = [0; 128];
    put(&mut b, 0, 0x7368_696d);
    if flags & 0x80000 != 0 {
        put(&mut b, 4, 13);
    }
    let primary = if flags & 0xf0 != 0 {
        0x0a00_0000
    } else {
        0x1200_0000
    };
    let mut secondary = if flags & (1 << 18) != 0 { 4 } else { 8 };
    secondary |= (flags & (1 << 20)) >> 4;
    secondary |= (flags & (3 << 21)) << 1;
    secondary |= (flags & (1 << 27)) << 4;
    let selector = flags & 0x0600_0000;
    if selector != 0x0600_0000 {
        secondary |= selector;
    }
    put(&mut b, 8, (flags & 0x80000) << 6);
    put(&mut b, 24, primary | (kind << 29));
    put(&mut b, 28, secondary);
    b[64..72].copy_from_slice(&bytes.to_le_bytes());
    Ok(b)
}

/// Only for the class 3E slot. No other table entry shares this contract.
#[inline(never)]
pub fn dispatch(packet: &mut [u8; 48], send: impl FnMut(Request<'_>) -> NvStatus) -> NvStatus {
    let status = system(packet, send);
    put(packet, 40, status.0);
    status
}

fn system(packet: &mut [u8; 48], mut send: impl FnMut(Request<'_>) -> NvStatus) -> NvStatus {
    if word(packet, 12) != 0x3e {
        return NvStatus::NOT_SUPPORTED;
    }
    let flags = word(packet, 16);
    let bytes = u64::from_le_bytes(packet[32..40].try_into().unwrap()).wrapping_add(1);
    let mut parameters = match parameters(flags, bytes) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let client = word(packet, 0);
    let device = word(packet, 4);
    // The constructor changes a temporary handle, never the request field.
    let mut handle = word(packet, 8);
    packet[24..32].fill(0);
    let status = send(Request::Allocate(Allocation {
        client,
        device,
        handle: &mut handle,
        class: 0x3e,
        parameters: &mut parameters,
    }));
    if status != NvStatus::OK || flags >= 0x4000_0000 {
        return status;
    }
    let mut address = 0;
    let status = send(Request::Map {
        client,
        device,
        handle,
        bytes,
        address: &mut address,
    });
    packet[24..32].copy_from_slice(&address.to_le_bytes());
    if status != NvStatus::OK {
        send(Request::Free { client, handle });
    }
    status
}
