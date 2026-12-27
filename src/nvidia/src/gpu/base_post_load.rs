//! Base GPU StatePostLoad pass _nv031219rm (matching 580 source:
//! gpuStatePostLoad with _gpuSetVgpuMgrConfig and _gpuPropagateP2PCapsToAllGpus
//! inlined). Every callee is a caller-supplied service: an unavailable service
//! is an outer `Err` and stops the pass. An executed callee reports its own
//! status inside `Ok`.
use super::bringup::ExecutedStatus;
use nv_win_abi::NvStatus;

pub const NOT_SUPPORTED: NvStatus = NvStatus::NOT_SUPPORTED;
/// Status of a failed _nv052687rm allocation.
pub const NO_MEMORY: NvStatus = NvStatus(0x51);
/// Engine transition id passed to _nv026840rm, _nv026839rm and _nv013524rm.
pub const TRANSITION_POST_LOAD: u32 = 6;
/// First-failure categories written to GPU+6990.
pub const FAILURE_POST_LOAD_ENGINE: u32 = 0x15;
pub const FAILURE_POST_LOAD_UNKNOWN: u32 = 0x16;
/// Entries of the control 0x20800ab5 and 0x20800ab6 parameter blocks, and of
/// the two 0x80-byte id and instance allocations.
pub const MAX_PEERS: usize = 32;

/// Opaque allocation identity returned by _nv052687rm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer(pub u64);

/// GPU fields the pass reads and writes. Names carry the original offsets.
/// The fields are a snapshot: only the services that receive the state can
/// change them while the pass runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Bytes e00, e01 and e02 in one little-endian word.
    pub gpu_e00: u32,
    pub gpu_c9c: u32,
    pub gpu_ca4: u32,
    /// GPU+23b0 is not null.
    pub gpu_23b0: bool,
    pub client_423c: u32,
    pub subdevice_4244: u32,
    pub gpu_543e: bool,
    pub gpu_97e: bool,
    pub gpu_6901: bool,
    /// The 0x88-byte allocation filled by control 0x2080013f; `None` when null.
    pub gpu_4360: Option<Buffer>,
    /// First-failure record: category and status.
    pub failure_6990: u32,
    pub failure_6994: u32,
    /// Temporary P2P buffer handles whose `free` failed during teardown so the
    /// caller retains ownership and can retry freeing them without leaking.
    pub retained_p2p_buffers: [Option<Buffer>; 3],
}

impl State {
    /// Retries freeing any temporary P2P buffer handles retained after a prior
    /// `free` error. Attempts every retained handle, clears those that succeed,
    /// and returns the first error encountered.
    pub fn retry_free_retained<S: Services>(&mut self, services: &mut S) -> Service<()> {
        let mut first_err = None;
        for slot in &mut self.retained_p2p_buffers {
            if let Some(buffer) = *slot {
                match services.free(Some(buffer)) {
                    Ok(()) => *slot = None,
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                    }
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// Opaque engine object identity returned by _nv030522rm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Engine(pub u64);

/// Opaque GPU object identity: this GPU or an iterated GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gpu(pub u64);

/// One 0x28-byte entry of the control 0x20800ab5 parameter block. The pass
/// writes the first two words and _nv000117rm the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerInfo {
    pub gpu_id: u32,
    pub gpu_instance: u32,
    pub p2p_caps: u32,
    pub optimal_read_ces: u32,
    pub optimal_write_ces: u32,
    pub caps_status: [u8; 9],
    pub bus_peer_id: u32,
    pub bus_egm_peer_id: u32,
}

impl PeerInfo {
    pub const ZERO: Self = Self {
        gpu_id: 0,
        gpu_instance: 0,
        p2p_caps: 0,
        optimal_read_ces: 0,
        optimal_write_ces: 0,
        caps_status: [0; 9],
        bus_peer_id: 0,
        bus_egm_peer_id: 0,
    };
}

/// The 0x504-byte control 0x20800ab5 parameter block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetP2pCaps {
    pub count: u32,
    pub infos: [PeerInfo; MAX_PEERS],
}

impl SetP2pCaps {
    pub const ZERO: Self = Self {
        count: 0,
        infos: [PeerInfo::ZERO; MAX_PEERS],
    };

    /// Zeroes `self` in place without constructing a large temporary on the stack.
    pub fn zero_in_place(&mut self) {
        self.count = 0;
        self.infos.fill(PeerInfo::ZERO);
    }
}

/// The 0x84-byte control 0x20800ab6 parameter block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoveP2pCaps {
    pub count: u32,
    pub gpu_ids: [u32; MAX_PEERS],
}

impl RemoveP2pCaps {
    pub const ZERO: Self = Self {
        count: 0,
        gpu_ids: [0; MAX_PEERS],
    };

    /// Zeroes `self` in place.
    pub fn zero_in_place(&mut self) {
        self.count = 0;
        self.gpu_ids.fill(0);
    }
}

/// Caller-owned scratch storage for [`post_load`] P2P capability propagation.
///
/// Keeping these >1 KiB buffers out of the call stack satisfies the Windows
/// kernel's 1,024-byte stack-frame limit (`SetP2pCaps` alone exceeds 1 KiB).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct P2pScratch {
    pub params: SetP2pCaps,
    pub remove: RemoveP2pCaps,
    pub gpu_ids: [u32; MAX_PEERS],
    pub instances: [u32; MAX_PEERS],
}

impl P2pScratch {
    pub const ZERO: Self = Self {
        params: SetP2pCaps::ZERO,
        remove: RemoveP2pCaps::ZERO,
        gpu_ids: [0; MAX_PEERS],
        instances: [0; MAX_PEERS],
    };

    /// Zeroes all scratch fields in place without creating large stack temporaries.
    pub fn zero_in_place(&mut self) {
        self.params.zero_in_place();
        self.remove.zero_in_place();
        self.gpu_ids.fill(0);
        self.instances.fill(0);
    }
}

type Service<T> = Result<T, NvStatus>;
type Executed<T> = Result<Result<T, NvStatus>, NvStatus>;

pub trait Services {
    /// _nv049674rm: the counter value. A failed read leaves the original's
    /// zero initial value in place.
    fn performance_counter(&mut self) -> Executed<u64>;
    /// Byte 260 of the GPU+23b0 object.
    fn gpu_23b0_byte_260(&mut self) -> Service<bool>;
    /// Pointer +1d8 of the GPU+23b0 object, called with (GPU, object, 2).
    fn gpu_23b0_method_1d8(&mut self) -> Service<ExecutedStatus>;
    /// GPU+dc0 and GPU+db0.
    fn descriptor_count(&mut self) -> Service<u32>;
    fn descriptor(&mut self, index: u32) -> Service<u32>;
    /// _nv030522rm.
    fn engine(&mut self, descriptor: u32) -> Service<Option<Engine>>;
    /// Word 4c of the engine object.
    fn engine_word_4c(&mut self, engine: Engine) -> Service<u32>;
    /// _nv026840rm(engine, transition, data) and _nv026839rm(engine, transition, data).
    fn log_transition_pre(&mut self, engine: Engine, transition: u32) -> Service<()>;
    fn log_transition_post(&mut self, engine: Engine, transition: u32) -> Service<()>;
    /// Engine vtable +70.
    fn engine_post_load(&mut self, engine: Engine, flags: u32) -> Service<ExecutedStatus>;
    /// _nv054117rm(0, 0). The original ignores its result.
    fn release_gpu_locks(&mut self) -> Service<()>;
    /// _nv054115rm(0, 0x400001).
    fn acquire_gpu_locks(&mut self) -> Service<ExecutedStatus>;
    /// _nv013524rm(GPU, GPU+6998, transition, word 4c, start time, GPU+db0
    /// list, index). The original reads GPU+6990 again after it.
    fn store_engine_failure(
        &mut self,
        state: &mut State,
        transition: u32,
        word_4c: u32,
        start: u64,
        index: u32,
    ) -> Service<()>;
    /// _nv036619rm.
    fn nv036619(&mut self) -> Service<bool>;
    /// _nv042363rm: the low byte of its result.
    fn nv042363(&mut self) -> Service<u8>;
    /// GPU+4298 control 0x2080400b with a one-byte parameter.
    fn control_2080400b(
        &mut self,
        client: u32,
        subdevice: u32,
        value: u8,
    ) -> Service<ExecutedStatus>;
    /// _nv052687rm(size); `None` when null.
    fn allocate(&mut self, size: u32) -> Service<Option<Buffer>>;
    /// _nv052701rm(pointer). The original also passes null pointers.
    fn free(&mut self, buffer: Option<Buffer>) -> Service<()>;
    /// _nv052705rm(pointer, 0, size).
    fn zero(&mut self, buffer: Buffer, size: u32) -> Service<()>;
    /// _nv031400rm: attach count and attach mask.
    fn attach_info(&mut self) -> Executed<(u32, u32)>;
    /// _nv031424rm(mask, iterator).
    fn next_gpu(&mut self, mask: u32, iterator: &mut u32) -> Service<Option<Gpu>>;
    /// This GPU object as a loop subject.
    fn this_gpu(&mut self) -> Service<Gpu>;
    /// Byte 52f3 and words ca4, c9c, 423c and 4244 of a GPU object.
    fn gpu_byte_52f3(&mut self, gpu: Gpu) -> Service<bool>;
    fn gpu_word_ca4(&mut self, gpu: Gpu) -> Service<u32>;
    fn gpu_word_c9c(&mut self, gpu: Gpu) -> Service<u32>;
    fn gpu_word_423c(&mut self, gpu: Gpu) -> Service<u32>;
    fn gpu_word_4244(&mut self, gpu: Gpu) -> Service<u32>;
    /// _nv000117rm(ids, count, and the six result fields of `info`).
    fn p2p_caps(
        &mut self,
        gpu_ids: [u32; 2],
        count: u32,
        info: &mut PeerInfo,
    ) -> Service<ExecutedStatus>;
    /// +4298 control 0x20800ab5 of a GPU object with the 0x504-byte block
    /// held in `buffer`.
    fn control_20800ab5(
        &mut self,
        gpu: Gpu,
        handles: (u32, u32),
        buffer: Buffer,
        params: &SetP2pCaps,
    ) -> Service<ExecutedStatus>;
    /// +4298 control 0x20800ab6 of a GPU object with a 0x84-byte block.
    fn control_20800ab6(
        &mut self,
        gpu: Gpu,
        handles: (u32, u32),
        params: &RemoveP2pCaps,
    ) -> Service<ExecutedStatus>;
    /// _nv042370rm.
    fn nv042370(&mut self) -> Service<ExecutedStatus>;
    /// GPU+4298 control 0x2080013f with the zeroed 0x88-byte GPU+4360 block.
    fn control_2080013f(
        &mut self,
        client: u32,
        subdevice: u32,
        buffer: Buffer,
    ) -> Service<ExecutedStatus>;
    /// _nv030360rm(GPU, GPU+9b0).
    fn nv030360(&mut self) -> Service<ExecutedStatus>;
    /// GPU+448: the low byte of its result is not zero.
    fn gpu_448(&mut self) -> Service<bool>;
    /// _nv031135rm(GPU, 0).
    fn nv031135(&mut self) -> Service<()>;
    /// The original has no bound here and writes entry 32 past its
    /// allocations. The sink names the outer error that ends the pass.
    fn capacity_exceeded(&mut self) -> NvStatus;
    /// _nv047869rm(0xe813abb, code, argument).
    fn log(&mut self, code: u32, argument: Option<u32>);
    /// _nv046745rm(line).
    fn assert_site(&mut self, line: u32);
    /// _nv046747rm(status, line).
    fn assert_status(&mut self, status: NvStatus, line: u32);
    /// _nv046751rm(4, line).
    fn check_level4(&mut self, line: u32);
    /// _nv046752rm(4, status, line).
    fn check_status_level4(&mut self, status: NvStatus, line: u32);
}

/// Records a category only while the first-failure record is empty.
fn record(state: &mut State, category: u32, status: NvStatus) -> NvStatus {
    if state.failure_6990 == 0 {
        state.failure_6990 = category;
        state.failure_6994 = status.0;
    }
    status
}

fn unknown(state: &mut State, status: NvStatus) -> NvStatus {
    record(state, FAILURE_POST_LOAD_UNKNOWN, status)
}

/// _nv047869rm with the status, then _nv046752rm(4, status, line).
fn checked<S: Services>(services: &mut S, line: u32, status: NvStatus) {
    services.log((line << 16) | 0x1000, Some(status.0));
    services.check_status_level4(status, line);
}

/// The per-engine PostLoad loop. `start` is the counter read at pass entry.
/// The inner `Err` is the executed failure, already recorded.
fn post_load_engines<S: Services>(
    services: &mut S,
    state: &mut State,
    flags: u32,
    start: u64,
) -> Service<Result<(), NvStatus>> {
    for index in 0..services.descriptor_count()? {
        let descriptor = services.descriptor(index)?;
        let Some(engine) = services.engine(descriptor)? else {
            continue;
        };
        services.log_transition_pre(engine, TRANSITION_POST_LOAD)?;
        let executed = services.engine_post_load(engine, flags);
        services.log_transition_post(engine, TRANSITION_POST_LOAD)?;
        let status = executed?.status();
        if status != NvStatus::OK && status != NOT_SUPPORTED {
            if state.failure_6990 != 0 {
                return Ok(Err(status));
            }
            state.failure_6990 = FAILURE_POST_LOAD_ENGINE;
            state.failure_6994 = status.0;
            let word_4c = services.engine_word_4c(engine)?;
            services.store_engine_failure(state, TRANSITION_POST_LOAD, word_4c, start, index)?;
            return Ok(Err(unknown(state, status)));
        }
        services.release_gpu_locks()?;
        let locked = services.acquire_gpu_locks()?.status();
        if locked != NvStatus::OK {
            return Ok(Err(unknown(state, locked)));
        }
    }
    Ok(Ok(()))
}

/// Whether the P2P passes visit a GPU object: byte 52f3 set, or this GPU.
fn visited<S: Services>(services: &mut S, gpu: Gpu, this: Gpu) -> Service<bool> {
    Ok(services.gpu_byte_52f3(gpu)? || gpu == this)
}

fn handles<S: Services>(services: &mut S, gpu: Gpu) -> Service<(u32, u32)> {
    Ok((services.gpu_word_423c(gpu)?, services.gpu_word_4244(gpu)?))
}

/// Control 0x20800ab6 on every visited GPU object the iterator returns before
/// its position reaches `failing`. The control status is only logged.
fn remove_p2p_caps<S: Services>(
    services: &mut S,
    state: &State,
    scratch: &mut P2pScratch,
    mask: u32,
    this: Gpu,
    failing: u32,
) -> Service<()> {
    let mut iterator = 0;
    while let Some(gpu) = services.next_gpu(mask, &mut iterator)? {
        if iterator == failing {
            break;
        }
        scratch.remove.zero_in_place();
        if !visited(services, gpu, this)? {
            continue;
        }
        if gpu == this {
            let mut peers = 0;
            while let Some(peer) = services.next_gpu(mask, &mut peers)? {
                if visited(services, peer, this)? {
                    let Some(slot) = scratch
                        .remove
                        .gpu_ids
                        .get_mut(scratch.remove.count as usize)
                    else {
                        return Err(services.capacity_exceeded());
                    };
                    *slot = services.gpu_word_ca4(peer)?;
                    scratch.remove.count += 1;
                }
            }
        } else {
            scratch.remove.count = 1;
            scratch.remove.gpu_ids[0] = state.gpu_ca4;
        }
        let handles = handles(services, gpu)?;
        let status = services
            .control_20800ab6(gpu, handles, &scratch.remove)?
            .status();
        if status != NvStatus::OK {
            checked(services, 0xfac, status);
        }
    }
    Ok(())
}

/// The body of the P2P propagation that runs with all three allocations held.
/// This GPU is told about every visited GPU; every other visited GPU is told
/// about this GPU. The inner `Err` is the executed failure, after the removal
/// pass over the GPUs handled before it.
fn set_p2p_caps<S: Services>(
    services: &mut S,
    state: &State,
    buffer: Buffer,
    scratch: &mut P2pScratch,
) -> Service<Result<(), NvStatus>> {
    let mask = match services.attach_info()? {
        Ok((_count, mask)) => mask,
        Err(status) => {
            checked(services, 0xf3b, status);
            return Ok(Err(status));
        }
    };
    let this = services.this_gpu()?;
    scratch.gpu_ids.fill(0);
    scratch.instances.fill(0);
    let mut iterator = 0;
    let failure = 'gpus: loop {
        let Some(gpu) = services.next_gpu(mask, &mut iterator)? else {
            return Ok(Ok(()));
        };
        if !visited(services, gpu, this)? {
            continue;
        }
        services.zero(buffer, 0x504)?;
        scratch.params.zero_in_place();
        if gpu == this {
            let mut peers = 0;
            let mut count = 0u32;
            while let Some(peer) = services.next_gpu(mask, &mut peers)? {
                if visited(services, peer, this)? {
                    let slot = count as usize;
                    if slot >= MAX_PEERS {
                        return Err(services.capacity_exceeded());
                    }
                    scratch.gpu_ids[slot] = services.gpu_word_ca4(peer)?;
                    scratch.instances[slot] = services.gpu_word_c9c(peer)?;
                    count += 1;
                }
            }
            scratch.params.count = count;
        } else {
            scratch.params.count = 1;
            scratch.gpu_ids[0] = state.gpu_ca4;
            scratch.instances[0] = state.gpu_c9c;
        }
        for index in 0..scratch.params.count as usize {
            let info = &mut scratch.params.infos[index];
            info.gpu_id = scratch.gpu_ids[index];
            info.gpu_instance = scratch.instances[index];
            let own = services.gpu_word_ca4(gpu)?;
            let count = if info.gpu_id == own { 1 } else { 2 };
            let status = services.p2p_caps([own, info.gpu_id], count, info)?.status();
            if status != NvStatus::OK {
                checked(services, 0xf71, status);
                break 'gpus status;
            }
        }
        let handles = handles(services, gpu)?;
        let status = services
            .control_20800ab5(gpu, handles, buffer, &scratch.params)?
            .status();
        if status != NvStatus::OK {
            checked(services, 0xf7d, status);
            break status;
        }
    };
    remove_p2p_caps(services, state, scratch, mask, this, iterator)?;
    Ok(Err(failure))
}

/// _gpuPropagateP2PCapsToAllGpus: the three allocations around the body.
///
/// Every acquired buffer handle is freed on all exit paths (including outer
/// `Err` from later allocations, `attach_info`, `zero`, `p2p_caps`, or
/// controls). If any `free` call returns `Err`, the remaining handles are
/// still freed and any unfreed handle is retained in
/// `state.retained_p2p_buffers` for caller teardown.
fn propagate_p2p_caps<S: Services>(
    services: &mut S,
    state: &mut State,
    scratch: &mut P2pScratch,
) -> Service<Result<(), NvStatus>> {
    if state.retained_p2p_buffers.iter().any(Option::is_some) {
        return Err(NvStatus::STATE_IN_USE);
    }
    let Some(params) = services.allocate(0x504)? else {
        services.log(0x0f2b_0000, None);
        services.check_level4(0xf2b);
        return Ok(Err(NO_MEMORY));
    };
    let mut gpu_ids = None;
    let mut instances = None;
    let body: Service<Result<(), NvStatus>> = match services.allocate(0x80) {
        Err(err) => Err(err),
        Ok(None) => {
            services.log(0x0f31_0000, None);
            services.check_level4(0xf31);
            Ok(Err(NO_MEMORY))
        }
        Ok(Some(ids)) => {
            gpu_ids = Some(ids);
            match services.allocate(0x80) {
                Err(err) => Err(err),
                Ok(None) => {
                    services.log(0x0f37_0000, None);
                    services.check_level4(0xf37);
                    Ok(Err(NO_MEMORY))
                }
                Ok(Some(inst)) => {
                    instances = Some(inst);
                    set_p2p_caps(services, state, params, scratch)
                }
            }
        }
    };
    // On normal/executed paths (`body.is_ok()`), pass all three handles in
    // order (including `None` for unallocated blocks) to match the original
    // `_nv052701rm` sequence. On outer errors, free every acquired handle so
    // no allocation leaks. Always attempt every free and retain any handle
    // whose `free` failed.
    let mut first_free_err = None;
    let handles = [Some(params), gpu_ids, instances];
    for (slot, handle) in handles.into_iter().enumerate() {
        if body.is_err() && handle.is_none() {
            continue;
        }
        if let Err(err) = services.free(handle) {
            if let Some(buffer) = handle {
                state.retained_p2p_buffers[slot] = Some(buffer);
            }
            if first_free_err.is_none() {
                first_free_err = Some(err);
            }
        }
    }
    match body {
        Err(err) => Err(err),
        Ok(result) => match first_free_err {
            Some(err) => Err(err),
            None => Ok(result),
        },
    }
}

/// Returns the executed original status. The caller holds the GPU locks and
/// supplies `scratch` from pool/caller storage to keep >1 KiB P2P blocks off
/// the kernel stack.
pub fn post_load<S: Services>(
    services: &mut S,
    state: &mut State,
    scratch: &mut P2pScratch,
    flags: u32,
) -> Service<NvStatus> {
    let start = match services.performance_counter()? {
        Ok(start) => start,
        Err(status) => {
            services.log(0x0ffe_1000, Some(status.0));
            services.assert_status(status, 0xffe);
            0
        }
    };
    if state.gpu_e00 & 0x00ff_ff00 == 0 && state.gpu_23b0 && services.gpu_23b0_byte_260()? {
        let status = services.gpu_23b0_method_1d8()?.status();
        if status != NvStatus::OK {
            services.log(0x100b_1000, Some(status.0));
            return Ok(unknown(state, status));
        }
    }
    if let Err(status) = post_load_engines(services, state, flags, start)? {
        return Ok(status);
    }
    if services.nv036619()? {
        let value = services.nv042363()?;
        let status = services
            .control_2080400b(state.client_423c, state.subdevice_4244, value)?
            .status();
        if status != NvStatus::OK {
            checked(services, 0xfce, status);
            checked(services, 0x104f, status);
            return Ok(unknown(state, status));
        }
    }
    if state.gpu_543e && state.gpu_e00 & 0xff00 != 0 {
        if let Err(status) = propagate_p2p_caps(services, state, scratch)? {
            checked(services, 0x1058, status);
            return Ok(unknown(state, status));
        }
        let status = services.nv042370()?.status();
        if status != NvStatus::OK {
            checked(services, 0x105e, status);
            return Ok(unknown(state, status));
        }
    }
    if state.gpu_e00 & 0x00ff_00ff == 0 {
        if state.gpu_4360.is_some() {
            return Err(NvStatus::STATE_IN_USE);
        }
        state.gpu_4360 = services.allocate(0x88)?;
        if let Some(buffer) = state.gpu_4360 {
            let board_res = match services.zero(buffer, 0x88) {
                Ok(()) => services
                    .control_2080013f(state.client_423c, state.subdevice_4244, buffer)
                    .map(|executed| executed.status()),
                Err(err) => Err(err),
            };
            match board_res {
                Ok(NvStatus::OK) => {}
                Ok(_status) => {
                    services.free(Some(buffer))?;
                    state.gpu_4360 = None;
                }
                Err(err) => {
                    if services.free(Some(buffer)).is_ok() {
                        state.gpu_4360 = None;
                    }
                    return Err(err);
                }
            }
        }
    }
    if !services.nv036619()? && services.nv030360()?.status() != NvStatus::OK {
        services.log(0x108b_0000, None);
        services.assert_site(0x108b);
        return Ok(NvStatus::OK);
    }
    if services.gpu_448()? {
        if !state.gpu_97e {
            state.gpu_97e = true;
            services.nv031135()?;
        }
        state.gpu_6901 = false;
    }
    Ok(NvStatus::OK)
}

#[cfg(test)]
#[path = "base_post_load_tests.rs"]
mod tests;
