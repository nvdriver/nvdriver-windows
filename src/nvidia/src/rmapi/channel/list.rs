//! Device FIFO_GET_CHANNELLIST, 140416280. The private CPU RM caller
//! supplies two resident arrays. No pointer from a flat control packet
//! is interpreted or forwarded to GSP.
use nv_win_abi::NvStatus;

pub const COMMAND: u32 = 0x0080_170d;

/// Fields of a resolved physical FIFO resource. The allocator owns
/// these values independently of the class constructor serial at +8C.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub channel: u32,
    pub namespace: u32,
}

/// The caller pins the Device and its client for the whole query.
/// Resolve each handle anew, including repeated handles.
pub trait Directory {
    /// 1402B4BE0. Both an absent reference and a failed channel cast
    /// yield no identity for this element.
    fn resolve(&mut self, handle: u32) -> Option<Identity>;
    /// GPU +546F. False if the device has no GPU.
    fn include_namespace(&self) -> bool;
    fn list_diagnostic(&mut self, category: u32, reason: u32);
}

/// The private service has already established the array lifetimes.
/// Represent a missing array by an empty slice. Reject a short slice
/// before the first lookup or write, even for a large requested count.
pub fn query(
    directory: &mut dyn Directory,
    count: u32,
    handles: &[u32],
    output: &mut [u32],
) -> NvStatus {
    let count = count as usize;
    if count == 0 || handles.len() < count || output.len() < count {
        let reason = if count == 0 { 0x006b_0000 } else { 0x0071_0000 };
        directory.list_diagnostic(0x0e94_c7b5, reason);
        return NvStatus::INVALID_ARGUMENT;
    }
    for (&handle, value) in handles[..count].iter().zip(output.iter_mut()) {
        *value = match directory.resolve(handle) {
            None => u32::MAX,
            Some(id) if directory.include_namespace() => id.channel | (id.namespace << 16),
            Some(id) => id.channel,
        };
    }
    NvStatus::OK
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Device {
        calls: u32,
        diagnostic: u32,
    }
    impl Directory for Device {
        fn resolve(&mut self, h: u32) -> Option<Identity> {
            self.calls += 1;
            (h == 7).then_some(Identity {
                channel: 0x8000_0001,
                namespace: 0x1234_00ef,
            })
        }
        fn include_namespace(&self) -> bool {
            self.calls == 3
        }
        fn list_diagnostic(&mut self, category: u32, reason: u32) {
            assert_eq!(category, 0x0e94_c7b5);
            self.diagnostic = reason;
        }
    }

    #[test]
    fn absent_resource_marks_one_entry_and_keeps_the_remaining_order() {
        let mut device = Device::default();
        let mut ids = [0x5555; 4];
        assert_eq!(query(&mut device, 3, &[7, 0, 7, 9], &mut ids), NvStatus::OK);
        assert_eq!(ids, [0x8000_0001, u32::MAX, 0x80ef_0001, 0x5555]);
        assert_eq!((device.calls, device.diagnostic), (3, 0));
    }

    #[test]
    fn validate_both_arrays_before_writing() {
        let mut device = Device::default();
        for (n, inputs, outputs) in [(0, 0, 0), (1, 0, 1), (1, 1, 0), (2, 2, 1), (u32::MAX, 2, 2)] {
            let mut ids = [42; 2];
            assert_eq!(
                query(&mut device, n, &[7; 2][..inputs], &mut ids[..outputs]),
                NvStatus::INVALID_ARGUMENT
            );
            assert_eq!((device.calls, ids), (0, [42; 2]));
            assert_eq!(
                device.diagnostic,
                if n == 0 { 0x006b_0000 } else { 0x0071_0000 }
            );
        }
    }
}
