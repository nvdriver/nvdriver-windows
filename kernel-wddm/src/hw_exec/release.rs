//! Channel and VA ownership for the delegated RM transport.
//! A software withdrawal and a successful device operation are separate
//! facts. Keep ambiguous results attached to the original owner.
use super::{
    GspRuntimeSession, HwChannel, HwVaSpace, MappedBar0, NvStatus, CTRL_CHAN_STOP_CHANNEL,
    CTRL_GPU_EVICT_CTX, ENGINE_GR0,
};

#[repr(u8)]
pub(super) enum Owner {
    Empty = 0,
    Registered { device: u32 } = 1,
    Ordinary { device: u32, subdevice: u32 } = 2,
    Unresolved = 3,
}

impl HwVaSpace {
    pub(crate) fn record_directory(&mut self, client: u32, device: u32, handle: u32) {
        self.rm_client = client;
        self.rm_device = device;
        self.gsp_vaspace_handle = handle;
        self.uncertain_owner = false;
    }

    pub(super) fn owned_by(&self, client: u32, device: u32) -> bool {
        self.in_use
            && !self.uncertain_owner
            && self.gsp_vaspace_handle != 0
            && client != 0
            && self.rm_client == client
            && device != 0
            && self.rm_device == device
    }

    pub(super) fn release_directory(
        &mut self,
        gsp: Option<&mut GspRuntimeSession>,
        bar: &mut MappedBar0,
    ) -> bool {
        if self.gsp_vaspace_handle == 0 {
            return true;
        }
        let Some(g) = gsp.filter(|g| {
            g.ready && self.owned_by(g.static_info.internal_client, g.static_info.internal_device)
        }) else {
            return false;
        };
        match g.forward_rm_free_live(bar, self.rm_client, self.rm_device, self.gsp_vaspace_handle) {
            Ok(NvStatus::OK) => {
                self.record_directory(0, 0, 0);
                true
            }
            // The existing reaper may repeat a rejected request. A
            // lost reply cannot authorize a second FREE of the same ID.
            Ok(_) => false,
            Err(_) => {
                self.uncertain_owner = true;
                false
            }
        }
    }
}

struct Session<'a> {
    gsp: &'a mut GspRuntimeSession,
    bar: &'a mut MappedBar0,
    client: u32,
    /// A request got no reply. The firmware may still be working on it, so
    /// nothing more is asked in this pass.
    silent: bool,
    /// The object whose free got no reply, in this pass or an earlier one.
    unanswered: u32,
}

impl Session<'_> {
    fn control(&mut self, target: u32, cmd: u32, data: &mut [u8]) -> bool {
        let reply = self
            .gsp
            .forward_rm_control_obj_live(self.bar, self.client, target, cmd, data);
        self.silent |= reply.is_err();
        matches!(reply, Ok(NvStatus::OK))
    }

    fn free(&mut self, parent: u32, object: &mut u32) -> bool {
        if *object == 0 {
            return true;
        }
        // 1402FA1C2, 1402FE2B4. The synchronous status is authoritative.
        if parent == 0 {
            return false;
        }
        let reply = self
            .gsp
            .forward_rm_free_live(self.bar, self.client, parent, *object);
        self.silent |= reply.is_err();
        match reply {
            Ok(NvStatus::OK) => {}
            // The free sent before got no reply and this one finds no
            // object: the firmware finished the first after the wait
            // ended. Its reply was dropped by sequence, so this is the
            // only answer there will be, and the object is gone.
            Ok(NvStatus::OBJECT_NOT_FOUND) if self.unanswered == *object => {
                crate::klog::record(b"HwFreeLate", u64::from(*object), u64::from(parent), 0, 0);
            }
            Ok(_) => return false,
            Err(_) => {
                self.unanswered = *object;
                return false;
            }
        }
        if self.unanswered == *object {
            self.unanswered = 0;
        }
        *object = 0;
        true
    }
}

/// How a release talks to the firmware.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Release {
    /// The channel made progress until it was withdrawn. `STOP_CHANNEL`
    /// waits for it to go idle, and a refused step ends the release.
    Orderly,
    /// The channel is known hung (`HwHung`, timeout recovery, or a release
    /// that already failed). `STOP_CHANNEL` is immediate, and a refused stop
    /// or eviction does not keep the objects from being freed. Only a
    /// request without a reply ends the pass.
    Forced,
}

/// Result of another pass over a channel whose release did not finish.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Retry {
    Released,
    /// The firmware answered and refused: the slot stays quarantined.
    Kept,
    /// No reply: the firmware is busy, do not ask about other channels.
    Silent,
}

impl HwChannel {
    /// A channel cache hit and its eventual release must name the
    /// same RM allocation domain, even when the WDDM handle is unchanged.
    pub(super) fn matches_session(&self, va: &HwVaSpace, g: &GspRuntimeSession) -> bool {
        let info = &g.static_info;
        if self.rm_client != info.internal_client
            || !va.owned_by(self.rm_client, info.internal_device)
            || self.chan_handle == 0
            || self.tsg_handle == 0
        {
            return false;
        }
        match self.owner {
            Owner::Ordinary { device, subdevice } => {
                device == info.internal_device
                    && (!matches!(self.node_ordinal, 0 | 3 | 4)
                        || (subdevice != 0 && subdevice == info.internal_subdevice))
            }
            Owner::Registered { device } => device == info.internal_device,
            Owner::Empty | Owner::Unresolved => false,
        }
    }

    /// An unstarted group may be unwound only after the candidate
    /// child is known absent. Retain each parent until its FREE succeeds.
    #[inline(never)]
    pub(super) fn rollback_start(
        &mut self,
        gsp: &mut GspRuntimeSession,
        bar: &mut MappedBar0,
        storage: Option<&mut super::private::Reservation>,
    ) {
        self.owner = Owner::Unresolved;
        let device = gsp.static_info.internal_device;
        let mut session = Session {
            gsp,
            bar,
            client: self.rm_client,
            silent: false,
            unanswered: 0,
        };
        if session.free(self.tsg_handle, &mut self.chan_handle)
            && session.free(device, &mut self.tsg_handle)
        {
            self.retire_storage(storage);
        }
    }

    #[inline(never)]
    pub(super) fn retire_storage(&mut self, storage: Option<&mut super::private::Reservation>) {
        use super::Ordering;
        // Registered queues already belong to the VA. Private channels
        // transfer their mapped storage to the preallocated reservation.
        if let Some(storage) = storage {
            storage.retain(self);
        }
        self.owner = Owner::Empty;
        self.work_submit_token = 0;
        self.class_output = 0;
        self.main_ctx_va = 0;
        self.patch_ctx_va = 0;
        self.zcull_ctx_va = 0;
        self.zcull_bound = false;
        self.instance_dma.take();
        self.userd_dma.take();
        self.mthdbuf_dma.take();
        self.err_notif_dma.take();
        self.num_siblings = 0;
        for sib in &mut self.siblings {
            sib.ready = false;
            sib.work_submit_token = 0;
            sib.submitted_fence.clear();
            sib.sem_cpu_va.store(0, Ordering::Release);
            sib.chan_handle = 0;
            sib.compute_handle = 0;
            sib.gr3d_handle = 0;
            sib.twod_handle = 0;
            sib.i2m_handle = 0;
            sib.i2m_class = 0;
            sib.grce_handle = 0;
            sib.instance_dma.take();
            sib.userd_dma.take();
            sib.mthdbuf_dma.take();
        }
        self.in_use = false;
        self.ready = false;
        self.context_handle = 0;
        self.stuck = false;
        self.release_begun = false;
        self.release_silent = false;
        self.stuck_subdevice = 0;
        self.free_unanswered = 0;
        self.stuck_context = 0;
    }

    /// The caller has withdrawn admission under the manager guard or
    /// joined the last worker. Match the complete allocation domain before
    /// issuing the first operation. Closing a child can invalidate handles
    /// even if later cleanup fails (1402C5773, 1402C5784).
    #[inline(never)]
    pub(super) fn release_objects(
        &mut self,
        va: &mut HwVaSpace,
        gsp: Option<&mut GspRuntimeSession>,
        bar: &mut MappedBar0,
        mode: Release,
    ) -> bool {
        let Some(g) = gsp.filter(|s| s.ready) else {
            return false;
        };
        let client = self.rm_client;
        let device = g.static_info.internal_device;
        if self.ready || self.primary_bound() || !self.matches_session(va, g) {
            return false;
        }
        let Owner::Ordinary { subdevice, .. } = self.owner else {
            return self.release_service(va, Some(g), bar);
        };
        // From here on the firmware has been asked. A pass that does not
        // finish leaves a slot `quarantine` can keep and `release_stuck`
        // can resume: the handles still set are the objects still owned.
        self.owner = Owner::Unresolved;
        if self.chan_handle == 0 {
            // Construction stopped before the channel existed: there is
            // nothing to stop, and the partial tree is kept as it is.
            return false;
        }
        self.stuck_subdevice = subdevice;
        self.release_begun = true;
        g.drain_events_to_klog(bar);
        let mut session = Session {
            gsp: g,
            bar,
            client,
            silent: false,
            unanswered: self.free_unanswered,
        };
        let done = self.release_ordinary(&mut session, device, subdevice, mode);
        self.release_silent = session.silent;
        self.free_unanswered = session.unanswered;
        if !done {
            return false;
        }
        self.owner = Owner::Empty;
        self.release_begun = false;
        true
    }

    /// Another pass over a quarantined channel, always `Release::Forced`.
    #[inline(never)]
    pub(super) fn release_stuck(
        &mut self,
        va: &mut HwVaSpace,
        gsp: Option<&mut GspRuntimeSession>,
        bar: &mut MappedBar0,
    ) -> Retry {
        let Some(g) = gsp.filter(|s| s.ready) else {
            return Retry::Kept;
        };
        let client = self.rm_client;
        let device = g.static_info.internal_device;
        if !self.stuck {
            return Retry::Kept;
        }
        if !self.release_begun {
            // The first pass never reached the firmware (no session then).
            self.release_silent = false;
            return if self.release_objects(va, Some(g), bar, Release::Forced) {
                self.stuck = false;
                Retry::Released
            } else if self.release_silent {
                Retry::Silent
            } else {
                Retry::Kept
            };
        }
        if self.ready
            || client == 0
            || client != g.static_info.internal_client
            || !va.owned_by(client, device)
            || self.tsg_handle == 0
        {
            return Retry::Kept;
        }
        let subdevice = self.stuck_subdevice;
        g.drain_events_to_klog(bar);
        let mut session = Session {
            gsp: g,
            bar,
            client,
            silent: false,
            unanswered: self.free_unanswered,
        };
        let done = self.release_ordinary(&mut session, device, subdevice, Release::Forced);
        self.free_unanswered = session.unanswered;
        if !done {
            return if session.silent {
                Retry::Silent
            } else {
                Retry::Kept
            };
        }
        self.owner = Owner::Empty;
        self.release_begun = false;
        self.stuck = false;
        Retry::Released
    }

    /// The firmware half of an ordinary channel's release. Resumable: a
    /// handle already freed is zero and is skipped.
    #[inline(never)]
    fn release_ordinary(
        &mut self,
        session: &mut Session<'_>,
        device: u32,
        subdevice: u32,
        mode: Release,
    ) -> bool {
        let client = session.client;
        let forced = mode == Release::Forced;
        let graphics = matches!(self.node_ordinal, 0 | 3 | 4);
        let parent = self.chan_handle;
        let group = self.tsg_handle;
        // Keep the established delegated commands separate from the
        // physical 1402BA310 -> A06F0301 and 141997F09 local paths.
        // Orderly: a rejected STOP must not progress to eviction or
        // destruction. Forced: bImmediate = 1, so the firmware does not wait
        // for a channel that cannot go idle, and its status is not a gate
        // (the stock callers only assert on it); a missing reply still is.
        let mut stop = [u8::from(forced)];
        for sibling in &self.siblings {
            if sibling.chan_handle != 0
                && !session.control(sibling.chan_handle, CTRL_CHAN_STOP_CHANNEL, &mut stop)
                && (!forced || session.silent)
            {
                return false;
            }
        }
        if parent != 0
            && !session.control(parent, CTRL_CHAN_STOP_CHANNEL, &mut stop)
            && (!forced || session.silent)
        {
            return false;
        }
        if self.zcull_bound && parent != 0 {
            // 621.47 14198d890 -> 14198d0e0(context, 0): detach the image
            // before its owner goes away. The stock caller ignores the
            // result, and the channel is destroyed below either way.
            let mut unbind = nv_win_core::wddm_state::zcull_bind_params(client, parent, 0);
            let detached = session.control(
                subdevice,
                nv_win_core::wddm_state::CTRL_INTERNAL_GR_CTXSW_ZCULL_BIND,
                &mut unbind,
            );
            crate::klog::record(
                b"GrZcOff",
                u64::from(parent),
                self.zcull_ctx_va,
                u64::from(detached),
                0,
            );
            if session.silent {
                return false;
            }
            self.zcull_bound = false;
        }
        if graphics && parent != 0 {
            let mut eviction = [0u8; 20];
            eviction[..4].copy_from_slice(&ENGINE_GR0.to_le_bytes());
            eviction[4..8].copy_from_slice(&client.to_le_bytes());
            eviction[12..16].copy_from_slice(&client.to_le_bytes());
            eviction[16..].copy_from_slice(&parent.to_le_bytes());
            if !session.control(subdevice, CTRL_GPU_EVICT_CTX, &mut eviction)
                && (!forced || session.silent)
            {
                return false;
            }
        }
        for child in [
            &mut self.compute_handle,
            &mut self.gr3d_handle,
            &mut self.i2m_handle,
            &mut self.twod_handle,
            &mut self.copy_handle,
        ] {
            if !session.free(parent, child) {
                return false;
            }
        }
        if !session.free(group, &mut self.chan_handle) {
            return false;
        }
        for sibling in &mut self.siblings {
            let member = sibling.chan_handle;
            for child in [
                &mut sibling.compute_handle,
                &mut sibling.gr3d_handle,
                &mut sibling.twod_handle,
                &mut sibling.i2m_handle,
                &mut sibling.grce_handle,
            ] {
                if !session.free(member, child) {
                    return false;
                }
            }
            if !session.free(group, &mut sibling.chan_handle) {
                return false;
            }
        }
        session.free(device, &mut self.tsg_handle)
    }
}
