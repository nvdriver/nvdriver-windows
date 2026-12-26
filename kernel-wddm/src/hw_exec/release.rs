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
    /// The last request: its object, and its reply as `release_continues`
    /// takes it.
    object: u32,
    reply: Result<u32, u32>,
    /// A request got no reply. The firmware may still be working on it, so
    /// nothing more is asked in this pass.
    silent: bool,
    /// The object whose free got no reply, in this pass or an earlier one.
    unanswered: u32,
    /// Nothing is sent at or after this time (microseconds of interrupt
    /// time; 0 = no bound): the pass ends as it does at a missing reply,
    /// and the next pass resumes. Set for the passes over quarantined
    /// channels, which run beside healthy work.
    deadline_us: u64,
    /// The bound ended the pass; nothing went unanswered.
    expired: bool,
    /// The requests go to a channel known hung (a forced release, or the
    /// immediate stop of a hung holder). The firmware answers them only
    /// after its own recovery of the channel, so a missing reply is not
    /// counted towards the session's fatal state.
    hung: bool,
}

impl Session<'_> {
    fn note(&mut self, object: u32, reply: Result<NvStatus, NvStatus>) -> bool {
        self.object = object;
        self.reply = match reply {
            Ok(s) => Ok(s.0),
            Err(e) => Err(e.0),
        };
        self.silent |= self.reply.is_err();
        self.reply == Ok(NvStatus::OK.0)
    }

    /// True once the pass's time is used up. The request is not sent.
    fn out_of_time(&mut self, object: u32) -> bool {
        if self.deadline_us == 0 || super::now_us() < self.deadline_us {
            return false;
        }
        self.object = object;
        self.reply = Err(NvStatus::TIMEOUT.0);
        self.silent = true;
        self.expired = true;
        true
    }

    fn control(&mut self, target: u32, cmd: u32, data: &mut [u8]) -> bool {
        if self.out_of_time(target) {
            return false;
        }
        self.gsp.health.expect_silence(self.hung);
        let reply = self
            .gsp
            .forward_rm_control_obj_live(self.bar, self.client, target, cmd, data);
        self.gsp.health.expect_silence(false);
        self.note(target, reply)
    }

    fn free(&mut self, parent: u32, object: &mut u32) -> bool {
        if *object == 0 {
            return true;
        }
        // 1402FA1C2, 1402FE2B4. The synchronous status is authoritative.
        if parent == 0 {
            self.object = *object;
            self.reply = Ok(NvStatus::INVALID_ARGUMENT.0);
            return false;
        }
        if self.out_of_time(*object) {
            return false;
        }
        self.gsp.health.expect_silence(self.hung);
        let reply = self
            .gsp
            .forward_rm_free_live(self.bar, self.client, parent, *object);
        self.gsp.health.expect_silence(false);
        self.note(*object, reply);
        match self.reply {
            Ok(0) => {}
            // The free sent before got no reply and this one finds no
            // object: the firmware finished the first after the wait
            // ended. Its reply was dropped by sequence, so this is the
            // only answer there will be, and the object is gone.
            Ok(s) if s == NvStatus::OBJECT_NOT_FOUND.0 && self.unanswered == *object => {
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

    /// The release stops at `step`: `RelFail` with the context, the step,
    /// the object of the request that ended it and its reply (bit 63: there
    /// was none). Steps: 3 stop of a sibling channel, 4 stop, 5 eviction,
    /// 6 object, 7 channel, 8 object of a sibling channel, 9 sibling
    /// channel, 10 context share, 11 group, 12 ZCull unbind and 13
    /// preemption unbind (both only without a reply). Always false.
    fn stopped(&self, context: u32, step: u64) -> bool {
        let reply = match self.reply {
            Ok(s) => u64::from(s),
            Err(e) => (1 << 63) | u64::from(e),
        };
        crate::klog::record(
            b"RelFail",
            u64::from(context),
            step,
            u64::from(self.object),
            reply,
        );
        false
    }
}

/// `HwChannel::forced_done`: the eviction was answered (bits 0.. are the
/// stops of the member channels, the channel itself last).
const FORCED_EVICTED: u64 = 1 << 63;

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
    /// The pass's time was used up before the release finished: nothing
    /// went unanswered, and the next pass resumes.
    Expired,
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
            object: 0,
            reply: Ok(0),
            silent: false,
            unanswered: 0,
            deadline_us: 0,
            expired: false,
            hung: false,
        };
        if session.free(self.tsg_handle, &mut self.chan_handle)
            && session.free(self.tsg_handle, &mut self.sib_share_handle)
            && session.free(self.tsg_handle, &mut self.share_handle)
            && (self.leave_group() || session.free(device, &mut self.tsg_handle))
        {
            self.retire_storage(storage);
        }
    }

    /// A channel that joined another context's group gives the handle up
    /// without a FREE: the group is its owner's. False for an owner.
    fn leave_group(&mut self) -> bool {
        if self.guest_of == 0 {
            return false;
        }
        self.tsg_handle = 0;
        self.guest_of = 0;
        true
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
        self.orphan = false;
        self.holder_stuck = false;
        self.holder_stopped = false;
        self.context_handle = 0;
        self.stuck = false;
        self.release_begun = false;
        self.release_silent = false;
        self.stuck_subdevice = 0;
        self.free_unanswered = 0;
        self.stuck_context = 0;
    }

    /// Stop this channel and its siblings and free nothing: a group's
    /// holder whose context was destroyed with work unfinished. True when
    /// every STOP was accepted; the release then does not repeat them.
    /// `immediate`: the holder is known hung, the stop does not wait.
    #[inline(never)]
    pub(super) fn stop_members(
        &mut self,
        gsp: Option<&mut GspRuntimeSession>,
        bar: &mut MappedBar0,
        immediate: bool,
    ) -> bool {
        let Some(g) = gsp.filter(|s| s.ready) else {
            return false;
        };
        let mut session = Session {
            gsp: g,
            bar,
            client: self.rm_client,
            object: 0,
            reply: Ok(0),
            silent: false,
            unanswered: 0,
            deadline_us: 0,
            expired: false,
            hung: false,
        };
        session.hung = immediate;
        let mut stopped = true;
        for i in 0..=super::GR0_SIBLING_COUNT {
            let member = match self.siblings.get(i) {
                Some(sibling) => sibling.chan_handle,
                None => self.chan_handle,
            };
            if member != 0 {
                stopped &=
                    session.control(member, CTRL_CHAN_STOP_CHANNEL, &mut [u8::from(immediate)]);
                // No reply: the firmware is busy, the rest is not asked.
                if session.silent {
                    break;
                }
            }
        }
        self.holder_stopped = stopped;
        stopped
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
        let context = self.context_handle;
        self.release_silent = false;
        self.release_expired = false;
        // Steps 1 and 2 of `RelFail`: no firmware session, and a channel
        // that is still admitted or does not belong to this session (`c`:
        // bit 0 admitted, bit 1 registered queue, bits 4.. the owner kind).
        let refused = |step: u64, why: u64| {
            crate::klog::record(b"RelFail", u64::from(context), step, why, 0);
            false
        };
        let Some(g) = gsp.filter(|s| s.ready) else {
            return refused(1, 0);
        };
        let client = self.rm_client;
        let device = g.static_info.internal_device;
        if self.ready || self.primary_bound() || !self.matches_session(va, g) {
            let owner = match self.owner {
                Owner::Empty => 0,
                Owner::Registered { .. } => 1,
                Owner::Ordinary { .. } => 2,
                Owner::Unresolved => 3,
            };
            return refused(
                2,
                u64::from(self.ready) | (u64::from(self.primary_bound()) << 1) | (owner << 4),
            );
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
            object: 0,
            reply: Ok(0),
            silent: false,
            unanswered: self.free_unanswered,
            deadline_us: self.pass_deadline_us,
            expired: false,
            hung: false,
        };
        let done = self.release_ordinary(&mut session, device, subdevice, mode);
        self.release_silent = session.silent;
        self.release_expired = session.expired;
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
            self.release_expired = false;
            return if self.release_objects(va, Some(g), bar, Release::Forced) {
                self.stuck = false;
                Retry::Released
            } else if self.release_expired {
                Retry::Expired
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
            object: 0,
            reply: Ok(0),
            silent: false,
            unanswered: self.free_unanswered,
            deadline_us: self.pass_deadline_us,
            expired: false,
            hung: false,
        };
        let done = self.release_ordinary(&mut session, device, subdevice, Release::Forced);
        self.free_unanswered = session.unanswered;
        if !done {
            return if session.expired {
                Retry::Expired
            } else if session.silent {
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
        session.hung = forced;
        // A quarantined channel has given its context up (`quarantine`).
        let context = if self.stuck {
            self.stuck_context
        } else {
            self.context_handle
        };
        let graphics = matches!(self.node_ordinal, 0 | 3 | 4);
        let plan = nv_win_core::wddm_state::release_plan(self.enable_sent, graphics);
        let parent = self.chan_handle;
        let group = self.tsg_handle;
        // Keep the established delegated commands separate from the
        // physical 1402BA310 -> A06F0301 and 141997F09 local paths.
        // Orderly: a rejected STOP must not progress to eviction or
        // destruction, unless the channel was never enabled
        // (`release_plan`): `RelStop` then records the refusal and the
        // release goes on. Forced: bImmediate = 1, so the firmware does not
        // wait for a channel that cannot go idle, and its status is not a
        // gate (the stock callers only assert on it). A request without a
        // reply ends the pass in either mode.
        let mut members = [0u32; super::GR0_SIBLING_COUNT + 1];
        for (member, sibling) in members.iter_mut().zip(&self.siblings) {
            *member = sibling.chan_handle;
        }
        members[super::GR0_SIBLING_COUNT] = parent;
        // A quarantined channel keeps what the firmware has answered
        // (`forced_done`): a bounded pass that ends between requests must
        // not start at the first stop again, or a firmware that answers
        // slowly never reaches the frees. Nothing restarts such a channel.
        let keeps = forced && self.stuck;
        for (i, &member) in members.iter().enumerate() {
            if member == 0 || self.holder_stopped || (keeps && self.forced_done >> i & 1 != 0) {
                continue;
            }
            if session.control(member, CTRL_CHAN_STOP_CHANNEL, &mut [u8::from(forced)]) {
                if keeps {
                    self.forced_done |= 1 << i;
                }
                continue;
            }
            let last = i == super::GR0_SIBLING_COUNT;
            if keeps && !session.silent {
                // Answered and refused: not a gate, and not asked again.
                self.forced_done |= 1 << i;
            }
            if session.silent
                || (!forced
                    && !nv_win_core::wddm_state::release_continues(
                        session.reply,
                        plan.stop_required,
                    ))
            {
                return session.stopped(context, if last { 4 } else { 3 });
            }
            crate::klog::record(
                b"RelStop",
                u64::from(context),
                u64::from(member),
                u64::from(session.reply.unwrap_or(0)),
                u64::from(forced),
            );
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
                return session.stopped(context, 12);
            }
            self.zcull_bound = false;
        }
        if self.gfxp_bound {
            // 621.47 141992e84 -> 140e743b0: the unbind (every address
            // zero, mode 0) before the buffers go away.
            let mut unbind = nv_win_core::wddm_state::gfxp_bind_params(client, group, None);
            let detached = session.control(
                subdevice,
                nv_win_core::wddm_state::CTRL_INTERNAL_GR_CTXSW_PREEMPTION_BIND,
                &mut unbind,
            );
            crate::klog::record(b"GfxpOff", u64::from(group), u64::from(detached), 0, 0);
            if session.silent {
                return session.stopped(context, 13);
            }
            self.gfxp_bound = false;
        }
        if plan.evict && parent != 0 && !(keeps && self.forced_done & FORCED_EVICTED != 0) {
            let mut eviction = [0u8; 20];
            eviction[..4].copy_from_slice(&ENGINE_GR0.to_le_bytes());
            eviction[4..8].copy_from_slice(&client.to_le_bytes());
            eviction[12..16].copy_from_slice(&client.to_le_bytes());
            eviction[16..].copy_from_slice(&parent.to_le_bytes());
            if !session.control(subdevice, CTRL_GPU_EVICT_CTX, &mut eviction) {
                if session.silent
                    || (!forced
                        && !nv_win_core::wddm_state::release_continues(
                            session.reply,
                            plan.evict_required,
                        ))
                {
                    return session.stopped(context, 5);
                }
                // A channel that never ran and has no context to evict, or
                // a forced release: recorded, and the objects are freed
                // below.
                let status = session.reply.unwrap_or(0);
                crate::klog::record(
                    b"RelEvict",
                    u64::from(context),
                    u64::from(parent),
                    u64::from(status),
                    u64::from(forced),
                );
            }
            if keeps {
                self.forced_done |= FORCED_EVICTED;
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
                return session.stopped(context, 6);
            }
        }
        if !session.free(group, &mut self.chan_handle) {
            return session.stopped(context, 7);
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
                    return session.stopped(context, 8);
                }
            }
            if !session.free(group, &mut sibling.chan_handle) {
                return session.stopped(context, 9);
            }
        }
        if !session.free(group, &mut self.sib_share_handle)
            || !session.free(group, &mut self.share_handle)
        {
            return session.stopped(context, 10);
        }
        if !self.leave_group() && !session.free(device, &mut self.tsg_handle) {
            return session.stopped(context, 11);
        }
        if !plan.stop_required {
            crate::klog::record(b"RelHalf", u64::from(context), u64::from(parent), 0, 0);
        }
        true
    }
}
