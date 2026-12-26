//! Adapter-owned RM identity. Each WDDM context currently owns one physical
//! adapter. Separate registration (including the full PCI key), completion of
//! initialization and eligibility for attached-device lookups.
use super::controls::cmd::*;
use super::groups::{DeviceGroups, GpuProperties, NO_DEVICE};
use nv_win_abi::NvStatus;

/// Synchronous, unique temporary storage. Windows lends a nonpaged
/// buffer to the visitor and releases it on return, including errors.
pub type ControlStorage = fn(usize, &mut dyn FnMut(&mut [u8]) -> NvStatus) -> NvStatus;

#[inline(never)]
pub(super) fn local_storage(size: usize, visit: &mut dyn FnMut(&mut [u8]) -> NvStatus) -> NvStatus {
    // Standalone wire callers have no WDK allocator.
    let mut bytes = [0; 384];
    match bytes.get_mut(..size) {
        Some(out) => visit(out),
        None => NvStatus(0x51),
    }
}

const VACANT: u32 = u32::MAX;
const NOT_READY: NvStatus = NvStatus(0x40);
const UUID_BYTES: usize = 16;
/// `GPU-` and the dashed hexadecimal UUID with its terminator.
const UUID_TEXT_BYTES: usize = 41;

#[derive(Clone, Copy)]
pub(super) struct Registration {
    pub id: u32,
    key: u64,
    pub groups: DeviceGroups,
    pub properties: GpuProperties,
    pub virtualization: Option<super::virtualization::Device>,
    pub virtual_memory: Option<super::memory::legacy::virtual_memory::Provider>,
    pub context_dma: Option<super::memory::legacy::Provider>,
    pub memory_service: Option<super::memory::public::Service>,
    pub heap_constructor: Option<super::memory::objects::Constructor>,
    pub heap_query: Option<super::framebuffer::Query>,
    status: Option<NvStatus>,
    uuid: [u8; UUID_BYTES],
}

impl Registration {
    pub const EMPTY: Self = Self {
        id: VACANT,
        key: 0,
        groups: DeviceGroups::EMPTY,
        properties: GpuProperties::single_board(VACANT),
        virtualization: None,
        virtual_memory: None,
        context_dma: None,
        memory_service: None,
        heap_constructor: None,
        heap_query: None,
        status: None,
        uuid: [0; UUID_BYTES],
    };

    pub fn probe(key: u64, address: u64) -> Self {
        let id = super::registered_gpu_id(key, address);
        Self {
            id,
            key,
            properties: GpuProperties::single_board(id),
            ..Self::EMPTY
        }
    }

    // Explicitly supplied adapter for the standalone wire model. No UUID
    // can be recovered from an encoded PCI ID.
    pub const fn active(id: u32) -> Self {
        Self {
            id,
            key: ((id as u64 >> 16) << 32) | (id & 0xffff) as u64,
            status: Some(NvStatus::OK),
            groups: DeviceGroups::SINGLE,
            virtualization: None,
            virtual_memory: None,
            context_dma: None,
            memory_service: None,
            heap_constructor: None,
            heap_query: None,
            properties: GpuProperties::single_board(id),
            uuid: [0; UUID_BYTES],
        }
    }

    // M+764 and the object map are published together here. 14010A65B
    // precedes status availability, 14010BE43 rolls the instance back.
    pub fn attach(&mut self, instance: u32) {
        if self.id != VACANT && instance < NO_DEVICE {
            if self.groups.instance() != instance {
                self.virtual_memory = None;
                self.context_dma = None;
                self.memory_service = None;
                self.heap_constructor = None;
                self.heap_query = None;
            }
            self.groups.publish(instance);
        }
    }

    pub fn detach(&mut self) {
        self.groups.publish(NO_DEVICE);
        self.virtualization = None;
        self.virtual_memory = None;
        self.context_dma = None;
        self.memory_service = None;
        self.heap_constructor = None;
        self.heap_query = None;
        self.uuid = [0; UUID_BYTES];
    }

    pub fn complete(&mut self, status: NvStatus, uuid: [u8; UUID_BYTES]) {
        if self.id != VACANT {
            self.status = Some(status);
            if status != NvStatus::OK {
                self.virtual_memory = None;
                self.context_dma = None;
                self.memory_service = None;
                self.heap_constructor = None;
                self.heap_query = None;
            }
            if self.attached() {
                self.uuid = uuid;
            }
        }
    }

    // 14011094C removes the ID and eligibility flags. The old key and
    // last published result remain visible via equality with the vacant
    // ID in the first slot. Registration overwrites the key and clears
    // readiness. Only the detached public ID is invalidated here.
    pub fn remove(&mut self) {
        self.detach();
        self.id = VACANT;
    }

    pub fn attached(&self) -> bool {
        self.groups.instance() != NO_DEVICE && self.id != VACANT
    }

    pub fn uuid(&self) -> Option<&[u8; UUID_BYTES]> {
        // 14067a750 checks the whole 16-byte prefix against zero.
        (self.attached() && self.uuid != [0; UUID_BYTES]).then_some(&self.uuid)
    }

    /// Decodes `(domain, bus, device)` from the registered PCI key, matching
    /// `NV0000_CTRL_CMD_GPU_GET_PCI_INFO`.
    pub(super) const fn pci_bdf(&self) -> (u32, u16, u16) {
        (
            (self.key >> 32) as u32,
            ((self.key >> 8) & 0xff) as u16,
            (self.key & 0xff) as u16,
        )
    }

    /// Exact output widths come from the 621.01 RM command tables.
    pub(super) fn size(op: u32) -> Option<usize> {
        Some(match op {
            NV0000_CTRL_CMD_GPU_GET_ATTACHED_IDS | NV0000_CTRL_CMD_GPU_DETACH_IDS => 128,
            NV0000_CTRL_CMD_GPU_ATTACH_IDS => 132,
            NV0000_CTRL_CMD_GPU_GET_PROBED_IDS => 384,
            NV0000_CTRL_CMD_GPU_GET_ID_INFO => 40,
            NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2 => 32,
            NV0000_CTRL_CMD_GPU_GET_INIT_STATUS => 8,
            NV0000_CTRL_CMD_GPU_GET_PCI_INFO | NV0000_CTRL_CMD_GPU_GET_DRAIN_AND_RESET => 12,
            NV0000_CTRL_CMD_GPU_GET_ACTIVE_DEVICE_IDS
            | NV0000_CTRL_CMD_GPU_ASYNC_ATTACH_ID
            | NV0000_CTRL_CMD_GPU_WAIT_ATTACH_ID => 4,
            NV0000_CTRL_CMD_GPU_GET_UUID_FROM_GPU_ID | NV2080_CTRL_CMD_GPU_GET_GID_INFO => 268,
            NV0000_CTRL_CMD_GPU_GET_UUID_INFO => 272,
            _ => return None,
        })
    }

    #[inline(never)]
    pub fn query(&self, op: u32, out: &mut [u8], pool: Option<ControlStorage>) -> NvStatus {
        let Some(n) = Self::size(op) else {
            return NvStatus::NOT_SUPPORTED;
        };
        let Some(b) = out.get_mut(..n) else {
            return NvStatus::INVALID_ARGUMENT;
        };
        let requested = get(b, 0);
        let first_slot = requested == self.id;
        let registered = self.id != VACANT && first_slot;
        let live = registered && self.attached();
        match op {
            NV0000_CTRL_CMD_GPU_GET_ATTACHED_IDS => {
                // 14010be70 compacts eligible instances, then pads to 32.
                b.fill(0xff);
                if self.attached() {
                    put(b, 0, self.id);
                }
            }
            NV0000_CTRL_CMD_GPU_GET_PROBED_IDS => {
                // 14010e220. Two 32-ID arrays and a parallel array whose
                // unused tail belongs to the caller. No excluded GPU here.
                b[..256].fill(0xff);
                if self.id != VACANT {
                    put(b, 0, self.id);
                    put(b, 256, 0);
                }
            }
            NV0000_CTRL_CMD_GPU_GET_ACTIVE_DEVICE_IDS => put(b, 0, self.groups.active()),
            NV0000_CTRL_CMD_GPU_GET_ID_INFO | NV0000_CTRL_CMD_GPU_GET_ID_INFO_V2 => {
                let device = self.groups.device();
                if !live || device == NO_DEVICE {
                    return NvStatus::INVALID_ARGUMENT;
                }
                // 14010D3E0 and 14010D370. Translate only after both
                // lookups succeed. Leave the caller's pointer untouched.
                let base = if op == NV0000_CTRL_CMD_GPU_GET_ID_INFO {
                    24
                } else {
                    16
                };
                let members = self.groups.mask(device).unwrap_or_default();
                put(b, 4, self.properties.flags(members));
                put(b, 8, device);
                put(b, 12, self.properties.subdevice);
                put(b, base, self.properties.activity);
                put(b, base + 4, self.properties.board);
                put(b, base + 8, self.groups.instance());
                put(b, base + 12, u32::MAX);
            }
            NV0000_CTRL_CMD_GPU_GET_INIT_STATUS => {
                // 14010d6f0. Equality can also select a vacant slot. A
                // completed failure is returned in-band with NV_OK.
                if !registered && requested != VACANT {
                    return NvStatus::INVALID_ARGUMENT;
                }
                let Some(status) = self.status.filter(|_| first_slot) else {
                    return NOT_READY;
                };
                put(b, 4, status.0);
            }
            NV0000_CTRL_CMD_GPU_GET_PCI_INFO | NV0000_CTRL_CMD_GPU_GET_DRAIN_AND_RESET => {
                if !registered && requested != VACANT {
                    return NvStatus::OBJECT_NOT_FOUND;
                }
                if op == NV0000_CTRL_CMD_GPU_GET_PCI_INFO {
                    // 1402dc370 reads the full registered key, not the
                    // caller's truncated ID. The other slots are clear.
                    let key = if first_slot { self.key } else { 0 };
                    put(b, 4, (key >> 32) as u32);
                    put(
                        b,
                        8,
                        ((key >> 8) as u32 & 255) | (((key & 255) as u32) << 16),
                    );
                } else {
                    // 14010f9c0. No drain request is active for this owner.
                    put(b, 4, 0);
                    put(b, 8, 0);
                }
            }
            NV0000_CTRL_CMD_GPU_ATTACH_IDS
            | NV0000_CTRL_CMD_GPU_DETACH_IDS
            | NV0000_CTRL_CMD_GPU_ASYNC_ATTACH_ID => {
                return self.validate_ids(op, b, pool.unwrap_or(local_storage));
            }
            // The 621.01 table binds 290h to 140006210.
            NV0000_CTRL_CMD_GPU_WAIT_ATTACH_ID => {}
            NV0000_CTRL_CMD_GPU_GET_UUID_FROM_GPU_ID => {
                if !live {
                    return NvStatus::OBJECT_NOT_FOUND;
                }
                return self.write_uuid(b, 8, 264);
            }
            NV0000_CTRL_CMD_GPU_GET_UUID_INFO => return self.uuid_info(b),
            NV2080_CTRL_CMD_GPU_GET_GID_INFO => {
                // 1404aace0. An indexed UUID has a distinct provider and
                // never aliases the physical GPU's ordinary UUID.
                match get(b, 4) & 0x38 {
                    0 => return self.write_uuid(b, 12, 8),
                    8 if get(b, 4) & 4 != 0 => return NvStatus(0x29),
                    8 => return NvStatus::NOT_SUPPORTED,
                    _ => return NvStatus(0x3b),
                }
            }
            _ => return NvStatus::NOT_SUPPORTED,
        }
        NvStatus::OK
    }

    // 1402dbf90, 1402dc070, 1402dbee0. These validate membership in a
    // snapshot. They do not perform the attach or detach themselves.
    #[inline(never)]
    fn validate_ids(&self, op: u32, b: &[u8], storage: ControlStorage) -> NvStatus {
        let single = op == NV0000_CTRL_CMD_GPU_ASYNC_ATTACH_ID;
        if !single && get(b, 0) == 0xffff {
            return NvStatus::OK;
        }
        let (provider, bytes) = if op == NV0000_CTRL_CMD_GPU_DETACH_IDS {
            (NV0000_CTRL_CMD_GPU_GET_ATTACHED_IDS, 128)
        } else {
            (NV0000_CTRL_CMD_GPU_GET_PROBED_IDS, 384)
        };
        storage(bytes, &mut |snapshot| {
            let result = self.query(provider, snapshot, None);
            if result != NvStatus::OK {
                return result;
            }
            // Only the first 32 IDs are searchable. The excluded list,
            // metadata array and 215h tail DWORD are separate fields.
            let ordinary = snapshot[..128]
                .as_chunks::<4>()
                .0
                .iter()
                .take_while(|&id| get(id, 0) != VACANT);
            for word in b.as_chunks::<4>().0.iter().take(32) {
                let requested = get(word, 0);
                if !single && requested == VACANT {
                    break;
                }
                if !ordinary.clone().any(|id| get(id, 0) == requested) {
                    return NvStatus::INVALID_ARGUMENT;
                }
            }
            NvStatus::OK
        })
    }

    #[inline(never)]
    fn write_uuid(&self, b: &mut [u8], data: usize, length: usize) -> NvStatus {
        let flags = get(b, 4);
        if flags & 4 != 0 {
            return NvStatus(0x29);
        }
        let Some(raw) = self.uuid() else {
            return NOT_READY;
        };
        // 1401243a0, 140279760 and 1400ed270. The length includes the
        // terminator only in ASCII mode. Do not clear unused output bytes.
        if flags & 3 == 2 {
            b[data..data + UUID_BYTES].copy_from_slice(raw);
            put(b, length, UUID_BYTES as u32);
        } else {
            b[data..data + UUID_TEXT_BYTES].copy_from_slice(&uuid_text(raw));
            put(b, length, UUID_TEXT_BYTES as u32);
        }
        NvStatus::OK
    }

    /// `NV0000_CTRL_CMD_GPU_GET_UUID_INFO` (272 bytes): `gpuUuid[256]` and `flags`
    /// (`+0x100`) in; GPU id (`+0x104`), device instance (`+0x108`) and subdevice
    /// instance (`+0x10c`) out.
    ///
    /// READ in the 620 source (`cliresCtrlCmdGpuGetUuidInfo`, `gpumgrGetGpuFromUuid`):
    /// the attached GPUs are asked for their UUID in the caller's format, a SHA-256
    /// request (flags bit 2) is refused by that query and ends the search with nothing
    /// found. Binary format compares 16 bytes, the text format the 41 bytes with the
    /// terminator. Nothing found is `0x57` with the outputs untouched. Not measured on
    /// Windows: no client in the stock capture sends it (#211).
    #[inline(never)]
    fn uuid_info(&self, b: &mut [u8]) -> NvStatus {
        let flags = get(b, 0x100);
        let device = self.groups.device();
        let Some(raw) = self
            .uuid()
            .filter(|_| flags & 4 == 0 && device != NO_DEVICE)
        else {
            return NvStatus::OBJECT_NOT_FOUND;
        };
        let matches = if flags & 3 == 2 {
            b[..UUID_BYTES] == raw[..]
        } else {
            b[..UUID_TEXT_BYTES] == uuid_text(raw)
        };
        if !matches {
            return NvStatus::OBJECT_NOT_FOUND;
        }
        put(b, 0x104, self.id);
        put(b, 0x108, device);
        put(b, 0x10c, self.properties.subdevice);
        NvStatus::OK
    }
}

/// `GPU-xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` with its terminator (1400ed270).
fn uuid_text(raw: &[u8; UUID_BYTES]) -> [u8; UUID_TEXT_BYTES] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = [0u8; UUID_TEXT_BYTES];
    text[..4].copy_from_slice(b"GPU-");
    let mut pos = 4;
    for (i, &v) in raw.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            text[pos] = b'-';
            pos += 1;
        }
        text[pos] = HEX[usize::from(v >> 4)];
        text[pos + 1] = HEX[usize::from(v & 15)];
        pos += 2;
    }
    text
}
fn get(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn put(b: &mut [u8], at: usize, value: u32) {
    b[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
