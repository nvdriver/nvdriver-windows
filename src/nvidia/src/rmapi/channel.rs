//! Local RM channel object bindings on physical, unpartitioned R620.
//! Construction of the underlying resource precedes the binding query.
//! Neither operation here schedules a channel or sends a GSP RPC.
use super::{allocation, engines, RmServer};
use crate::gpu::inventory::Binding;
use nv_win_abi::NvStatus;

pub mod list;
pub mod reset;
pub mod table;

pub use table::{
    apply_scrub_release_table, group_status, is_compute_class, is_compute_mmio_class,
    is_copy_class, is_gr_class, prepare_dropped_boot, release_unpinned, release_userd_orphan,
    release_video_final, release_video_if_unreferenced, release_video_scrub, restarts,
    reusable_block, scrub_destruct_waited, scrub_freed_video, scrub_release, select_veid,
    with_channels_disabled, zero_client_heap, zero_granted_video, Channel, ChannelInfo,
    ChannelRequest, ContextBuffer, Engine, FaultRecoveryDisposition, FaultRecoveryOutcome,
    FaultRecoveryRequest, GrObject, Group, GroupRequest, Instance, IsolationId, KernelIds,
    MemoryInfo, NoEngine, Notifier, Object as ChannelObject, ObjectRequest, PageDir, Phase,
    PromoteEntry, RamfcPolicy, Resolver, RetiredUserd, RunlistInterleaveMode, RunlistOwner,
    SchedulePending, ScrubRelease, Share, ShareRequest, SpaceInfo, Table, UserdFileOwner, UvmPin,
    CHANNELS, CHANNEL_PARAMS, CHID_BLOCK, CLASS_3D_VOLTA, CLASS_CHANNEL, CLASS_CHANNEL_MAXWELL,
    CLASS_CHANNEL_PASCAL, CLASS_COMPUTE, CLASS_COMPUTE_MAXWELL_A, CLASS_COMPUTE_MAXWELL_B,
    CLASS_COMPUTE_PASCAL_A, CLASS_COMPUTE_PASCAL_B, CLASS_COPY, CLASS_COPY_MAXWELL,
    CLASS_COPY_PASCAL_A, CLASS_COPY_PASCAL_B, CLASS_FAULT_BUFFER_MAXWELL, CLASS_GRAPHICS_CONTEXT,
    CLASS_GROUP, CLASS_GROUP_CONTEXT, CLASS_I2M, CLASS_NVDEC, CLASS_NVDEC_GM107, CLASS_NVDEC_GP100,
    CLASS_NVDEC_GP104, CLASS_NVENC, CLASS_NVENC_GM107, CLASS_NVENC_GP100, CLASS_NVENC_GP104,
    CLASS_PHYSICAL_CHANNEL, CLASS_SHARE, CLASS_TWOD, CMD_CHANNEL_BIND, CMD_CHANNEL_LIST,
    CMD_CHANNEL_SCHEDULE, CMD_CLASS_ENGINE_ID, CMD_CTX_BUFFER_SIZE, CMD_EVICT_CTX, CMD_PREEMPT,
    CMD_PROMOTE_CTX, CMD_SCHEDULE, CMD_SET_CHANNEL_PROPERTIES, CMD_SET_TIMESLICE,
    CMD_SET_WORK_SUBMIT_TOKEN_NOTIF, CMD_WORK_SUBMIT_TOKEN, CONTEXT_BUFFERS,
    DEFAULT_TIMESLICE_SCALE, DEFAULT_TIMESLICE_TIMEOUT, DEFAULT_TIMESLICE_US, ENGDESC_COPY,
    ENGDESC_GR0, ENGDESC_NVDEC, ENGDESC_NVENC, ENGINE_COPY0, ENGINE_GR0, ENGINE_GR7, ENGINE_NVDEC0,
    ENGINE_NVENC0, GROUPS, GROUP_PARAMS, INVALID_CHANNEL, LEGACY_SUBCONTEXTS, MAX_GROUP_CHANNELS,
    MAX_SUBCONTEXTS, NOTIFICATION_BYTES, NOTIFY_WORK_SUBMIT_TOKEN, OBJECTS, PROMOTE_MAX_ENTRIES,
    RECOVERY_ZERO_BYTES, RUNQUEUES, SHARES, SHARE_ASYNC, SHARE_ASYNC_PREFER_LOWER, SHARE_PARAMS,
    SHARE_SPECIFIED, SHARE_SYNC,
};
pub(crate) use table::{collect_ended_scrubs, settle_scrub_fault, ScrubSettle};

pub const GET_CLASS_ENGINE_ID: u32 = 0x906f_0101;
const SOFTWARE: u32 = 0x95a6_f500;

/// Successful 1405AC630 construction remembers the registration owner.
/// A software token is meaningful only within the owning channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Object {
    registration: Binding,
    software_id: u16,
}

impl Object {
    pub fn uses_id(self, id: u16) -> bool {
        self.registration.owner == SOFTWARE && self.software_id == id
    }

    fn bind_word(self) -> u32 {
        if self.registration.owner == SOFTWARE {
            u32::from(self.software_id)
        } else {
            self.registration.class & 0xffff
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cursor(u16);
impl Cursor {
    pub const NEW: Self = Self(0);

    /// 1402BCD80. The resource traversal is rooted at this channel.
    /// It restarts after a collision. A direct wrap can select zero. A
    /// collision retains the previous match, skipping zero on that pass.
    pub fn assign(
        &mut self,
        registration: Binding,
        mut used: impl FnMut(u16) -> bool,
    ) -> Result<Object, NvStatus> {
        let mut object = Object {
            registration,
            software_id: 0,
        };
        if registration.owner == SOFTWARE {
            let first = self.0;
            let mut collided = false;
            loop {
                self.0 = self.0.wrapping_add(1);
                if self.0 == first {
                    return Err(NvStatus::INSUFFICIENT_RESOURCES);
                }
                if self.0 == 0 {
                    if collided {
                        continue;
                    }
                } else if used(self.0) {
                    collided = true;
                    continue;
                }
                object.software_id = self.0;
                break;
            }
        }
        Ok(object)
    }
}

/// 1402B91E0 and 1402B4980 on the local route. The lookup must resolve
/// a live object in the supplied client's direct children of the channel.
/// A key lookup failure leaves the newly written class visible.
pub fn query(
    client: u32,
    packet: &mut [u8; 16],
    lookup: impl FnOnce(u32) -> Option<Object>,
) -> NvStatus {
    let [handle, word, class, engine] = packet.as_chunks_mut::<4>().0 else {
        unreachable!()
    };
    let child = u32::from_le_bytes(*handle);
    if child == 0 {
        return NvStatus::OBJECT_NOT_FOUND;
    }
    if child == client {
        return NvStatus::INVALID_ARGUMENT;
    }
    let Some(object) = lookup(child) else {
        return NvStatus::OBJECT_NOT_FOUND;
    };
    *class = object.registration.class.to_le_bytes();
    let Some(selector) = object.registration.engine_selector() else {
        return NvStatus::INVALID_ARGUMENT;
    };
    *word = object.bind_word().to_le_bytes();
    *engine = engines::public_id(selector).to_le_bytes();
    NvStatus::OK
}

/// Engine input of a committed group or a channel on the F.551 path.
/// The stored ID is internal. Public aliases are normalized exactly once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Route {
    selector: u8,
    second: bool,
}

impl Route {
    /// Selector for an exact FIFO-table lookup (source 2).
    pub fn selector(self) -> u32 {
        u32::from(self.selector)
    }
    /// 140547E4B and 140547FEF. Applies to both explicit groups and
    /// groups created from a channel allocation on physical GB202.
    pub fn group(engine: u32) -> Result<Self, NvStatus> {
        let selector = engines::internal_id(engine);
        if !matches!(selector, 1 | 9..=83) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(Self {
            selector: selector as u8,
            second: false,
        })
    }

    /// 1402B71CC and 1402B7F87. An omitted engine can inherit from an
    /// existing TSG. A new group must independently admit the input.
    pub fn channel(parent: Option<Self>, engine: u32, flags: u32) -> Result<Self, NvStatus> {
        let group = match parent {
            Some(g) => g,
            None => Self::group(engine)?,
        };
        if (1..84).contains(&engine) && engines::internal_id(engine) != u32::from(group.selector) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        Ok(Self {
            second: flags & 0x10 != 0,
            ..group
        })
    }

    /// 1405AC630 uses the registered software owner directly. For an
    /// engine class the exact registration must exist on the channel's
    /// engine. A GR copy partner comes from the association query, never
    /// from CAB5 parameters or a fallback WDDM node.
    pub fn registration(
        self,
        class: u32,
        engines: &engines::EngineInventory,
    ) -> Result<Binding, NvStatus> {
        if let Some(sw) = Binding::gb202(class, SOFTWARE) {
            return Ok(sw);
        }
        let mut selector = self.selector();
        if selector == 1 && class == 0xcab5 {
            selector = engines::internal_id(engines.gr_related(u32::from(self.second))?);
        }
        if !engines.registered(selector) {
            return Err(NvStatus::INVALID_CLASS);
        }
        Binding::for_engine(class, selector).ok_or(NvStatus::INVALID_CLASS)
    }
}

impl RmServer {
    pub(super) fn register_channel_resource(
        &mut self,
        index: usize,
        input: Option<&[u8]>,
    ) -> Result<(), NvStatus> {
        let child = self.objects[index];
        let family = allocation::family(child.class_id);
        if matches!(family, 0xa06c | 0x906f) {
            // Legacy pointer forms do not carry these bytes here.
            let Some(data) = input else {
                return Ok(());
            };
            let read = |at: usize| -> Result<u32, NvStatus> {
                let word = data.get(at..at + 4).ok_or(NvStatus::INVALID_ARGUMENT)?;
                Ok(u32::from_le_bytes(word.try_into().unwrap()))
            };
            let route = if family == 0xa06c {
                Route::group(read(12)?)?
            } else {
                let parent = &self.objects[self.object_index(child.h_client, child.h_parent)?];
                let group = if parent.class_id == 0xa06c {
                    Some(parent.engine.ok_or(NvStatus(0x40))?)
                } else {
                    None
                };
                Route::channel(group, read(0x88)?, read(0x14)?)?
            };
            self.objects[index].engine = Some(route);
            return Ok(());
        }
        if !matches!(
            child.class_id,
            0x5080
                | 0x9072
                | 0x9074
                | 0x007d
                | 0xc076
                | 0x902d
                | 0xcd40
                | 0xce97
                | 0xcec0
                | 0xcab5
                | 0xcba2
                | 0x95a1
                | 0xcfb0
                | 0xcfb7
                | 0xcfd1
                | 0xcffa
        ) {
            return Ok(());
        }
        let parent = self.object_index(child.h_client, child.h_parent)?;
        let Some(route) = self.objects[parent].engine else {
            return Ok(());
        };
        let binding = route.registration(child.class_id, &self.engines)?;
        let mut cursor = self.objects[parent].channel_cursor;
        let object = cursor.assign(binding, |id| {
            self.objects.iter().any(|o| {
                o.in_use
                    && o.h_client == child.h_client
                    && o.h_parent == child.h_parent
                    && o.channel_child.is_some_and(|other| other.uses_id(id))
            })
        });
        self.objects[parent].channel_cursor = cursor;
        self.objects[index].channel_child = Some(object?);
        Ok(())
    }

    pub(super) fn channel_binding(&self, client: u32, channel: u32, params: &mut [u8]) -> NvStatus {
        let Ok(index) = self.object_index(client, channel) else {
            return NvStatus::OBJECT_NOT_FOUND;
        };
        if allocation::family(self.objects[index].class_id) != 0x906f {
            return NvStatus::NOT_SUPPORTED;
        }
        let Ok(packet) = params.try_into() else {
            return NvStatus::INVALID_ARGUMENT;
        };
        query(client, packet, |handle| {
            let o = &self.objects[self.object_index(client, handle).ok()?];
            if o.h_parent != channel {
                return None;
            }
            o.channel_child
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SW: Binding = Binding {
        class: 0x5080,
        owner: SOFTWARE,
    };
    #[test]
    fn collision_search_wraps_and_exhaustion_restores_the_start() {
        let mut c = Cursor(u16::MAX);
        let obj = c
            .assign(SW, |_| panic!("direct wrap bypasses traversal"))
            .unwrap();
        assert!(obj.uses_id(0));
        let mut c = Cursor(u16::MAX - 1);
        let mut checks = 0;
        let obj = c
            .assign(SW, |i| {
                assert_ne!(i, 0);
                checks += 1;
                i == u16::MAX || i == 1
            })
            .unwrap();
        assert_eq!(checks, 3);
        assert!(obj.uses_id(2));
        let mut c = Cursor(58);
        assert_eq!(
            c.assign(SW, |_| true),
            Err(NvStatus::INSUFFICIENT_RESOURCES)
        );
        assert_eq!(c, Cursor(58));
        assert!(c.assign(SW, |_| false).unwrap().uses_id(59));
    }

    #[test]
    fn lookup_failure_writes_only_class_after_a_successful_cast() {
        let mut p = [0x5a; 16];
        p[..4].copy_from_slice(&0x91u32.to_le_bytes());
        let mut expected = p;
        let mut c = Cursor::NEW;
        let binding = Binding {
            class: 0xcafe_5080,
            owner: 0xb33b_1500,
        };
        let bad = c.assign(binding, |_| panic!()).unwrap();
        expected[8..12].copy_from_slice(&binding.class.to_le_bytes());
        assert_eq!(query(3, &mut p, |_| Some(bad)), NvStatus::INVALID_ARGUMENT);
        assert_eq!(p, expected);
        let ordinary = c
            .assign(
                Binding {
                    owner: 0x793c_eb04,
                    ..binding
                },
                |_| panic!(),
            )
            .unwrap();
        assert_eq!(query(3, &mut p, |_| Some(ordinary)), NvStatus::OK);
        expected[4..8].copy_from_slice(&0x5080u32.to_le_bytes());
        expected[12..].copy_from_slice(&13u32.to_le_bytes());
        assert_eq!(p, expected);
        assert_eq!(c, Cursor::NEW);
    }
}
