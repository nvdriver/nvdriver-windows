//! Base GPU PreInit pass _nv031220rm (matching 580 source: gpuStatePreInit).
//! The selected PF wrapper _nv031221rm calls it last. Every callee is a
//! caller-supplied service: an unavailable service is an outer `Err` and stops
//! the pass. An executed callee reports its own status inside `Ok`.
use super::bringup::ExecutedStatus;
use nv_win_abi::NvStatus;

pub const NOT_SUPPORTED: NvStatus = NvStatus::NOT_SUPPORTED;
/// Engine classes that the pass never removes or deletes.
const CLASS_B33B15: u32 = 0x00b3_3b15;
const DESCRIPTOR_7EF3CB00: u32 = 0x7ef3_cb00;
pub const KERNEL_DISPLAY: u32 = 0x5595_2e00;
pub const INFOROM: u32 = 0xa576_e200;
pub const HDACODEC: u32 = 0x0e16_3900;

/// GPU fields the pass reads and writes. Names carry the original offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Bytes e00, e01 and e02 in one little-endian word.
    pub gpu_e00: u32,
    pub client_423c: u32,
    pub device_4240: u32,
    pub subdevice_4244: u32,
    pub lock_sink_4248: u32,
    pub subdevice_object_4250: u64,
    pub client_object_4258: u64,
    pub chip_info_4358: bool,
    pub byte_d38: u8,
    pub word_cec: u32,
    pub word_cf4: u32,
    pub word_cf8: u32,
    pub mig_92d: bool,
    pub mig_931: bool,
    pub fully_constructed_52f4: bool,
}

/// Fields of the 0x58-byte control result the pass copies into the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipInfo {
    pub byte_0: u8,
    pub word_c: u32,
    pub word_10: u32,
    pub word_14: u32,
}

/// Opaque engine object identity returned by _nv030522rm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Engine(pub u64);

type Service<T> = Result<T, NvStatus>;
type Executed<T> = Result<Result<T, NvStatus>, NvStatus>;

pub trait Services {
    /// _nv006750rm(GPU+4118, GPU, 0, GPU).
    fn create_prereq_tracker(&mut self) -> Service<ExecutedStatus>;
    /// GPU+118.
    fn init_branding(&mut self) -> Service<ExecutedStatus>;
    /// GPU+120.
    fn rtd3_gc6_data(&mut self) -> Service<()>;
    fn nv030279(&mut self) -> Service<()>;
    /// GPU+450.
    fn determine_self_hosted(&mut self) -> Service<()>;
    /// _nv054113rm.
    fn gpu_lock_owned(&mut self) -> Service<bool>;
    /// Words 5d828, 5d82c and 5d830 of the GPU+1fa0 object; `None` when null.
    fn firmware_handles_1fa0(&mut self) -> Service<Option<[u32; 3]>>;
    /// _nv054239rm(4) then _nv054281rm: client, device and subdevice handles.
    fn allocate_client_and_device(&mut self) -> Executed<[u32; 3]>;
    /// _nv056331rm(_nv029076rm, client).
    fn client_under_lock(&mut self, client: u32) -> Executed<u64>;
    /// _nv058711rm(client object, subdevice).
    fn subdevice_by_handle(&mut self, client_object: u64, subdevice: u32) -> Executed<u64>;
    /// _nv013534rm.
    fn free_internal_objects(&mut self) -> Service<()>;
    /// Word 110 of the GPU+1fa8 object; `None` when null.
    fn guest_client_1fa8(&mut self) -> Service<Option<u32>>;
    fn nv054215(&mut self, client: u32, object: u32) -> Service<()>;
    /// Byte 7e of the system object.
    fn system_7e(&mut self) -> Service<bool>;
    /// _nv054239rm(4) then its +8 method with a null parent and class.
    fn allocate_lock_sink(&mut self) -> Executed<u32>;
    /// _nv052687rm(0x58) and zero fill; `false` is allocation failure.
    fn allocate_chip_info(&mut self) -> Service<bool>;
    /// GPU+4298 control 0x20800a36 on the retained buffer.
    fn chip_info_control(&mut self, client: u32, subdevice: u32) -> Executed<ChipInfo>;
    fn free_chip_info(&mut self) -> Service<()>;
    /// _nv030236rm.
    fn construct_user_register_access_map(&mut self) -> Service<ExecutedStatus>;
    /// GPU+148.
    fn build_generic_falcon_list(&mut self) -> Service<ExecutedStatus>;
    /// _nv030184rm.
    fn build_video_engine_list(&mut self) -> Service<ExecutedStatus>;
    /// GPU+460.
    fn validate_mig(&mut self) -> Service<bool>;
    fn nv042366(&mut self) -> Service<ExecutedStatus>;
    /// GPU+dc0 and GPU+da0.
    fn descriptor_count(&mut self) -> Service<u32>;
    fn descriptor(&mut self, index: u32) -> Service<u32>;
    /// _nv030522rm.
    fn engine(&mut self, descriptor: u32) -> Service<Option<Engine>>;
    fn engine_byte_48(&mut self, engine: Engine) -> Service<bool>;
    /// Engine vtable +98.
    fn engine_is_present(&mut self, engine: Engine) -> Service<bool>;
    /// _nv030269rm.
    fn destroy_missing_engine(&mut self, engine: Engine) -> Service<()>;
    /// _nv030262rm.
    fn delete_engine_class(&mut self, descriptor: u32) -> Service<ExecutedStatus>;
    /// GPU+d98 and word 4 of each GPU+d90 record.
    fn class_count(&mut self) -> Service<u32>;
    fn class_at(&mut self, index: u32) -> Service<u32>;
    /// GPU+130(GPU, class, 0).
    fn class_retained(&mut self, class: u32) -> Service<bool>;
    fn nv030260(&mut self, class: u32) -> Service<ExecutedStatus>;
    fn nv031235(&mut self) -> Service<ExecutedStatus>;
    /// _nv026840rm(engine, 2, data) and _nv026839rm(engine, 2, data).
    fn log_transition_pre(&mut self, engine: Engine) -> Service<()>;
    fn log_transition_post(&mut self, engine: Engine) -> Service<()>;
    /// _nv026850rm.
    fn engine_pre_init(&mut self, engine: Engine) -> Service<ExecutedStatus>;
    /// _nv030463rm count query for a descriptor.
    fn class_list_count(&mut self, descriptor: u32) -> Executed<u32>;
    /// Allocation of count*4 bytes and the filling _nv030463rm query.
    fn class_list_fill(&mut self, descriptor: u32, count: u32) -> Executed<u32>;
    fn class_list_item(&mut self, index: u32) -> Service<u32>;
    fn class_list_free(&mut self) -> Service<()>;
    /// _nv030258rm.
    fn delete_class(&mut self, class: u32) -> Service<()>;
    fn nv030928(&mut self) -> Service<bool>;
    /// GPU+468.
    fn init_optimus(&mut self) -> Service<()>;
    /// _nv047869rm(0xe813abb, code, argument).
    fn log(&mut self, code: u32, argument: Option<u32>);
    /// _nv047868rm(0xe813abb, code).
    fn note(&mut self, code: u32);
    /// _nv046745rm(line).
    fn assert_site(&mut self, line: u32);
    /// _nv046747rm(status, line).
    fn assert_status(&mut self, status: NvStatus, line: u32);
    /// _nv046752rm(4, status, line).
    fn assert_level4(&mut self, status: NvStatus, line: u32);
}

fn failed<S: Services>(services: &mut S, status: NvStatus, line: u32) -> NvStatus {
    services.log((line << 16) | 0x1000, Some(status.0));
    services.assert_status(status, line);
    status
}

fn checked<S: Services>(
    services: &mut S,
    executed: ExecutedStatus,
    line: u32,
) -> Result<(), NvStatus> {
    match executed.status() {
        NvStatus::OK => Ok(()),
        status => Err(failed(services, status, line)),
    }
}

/// Internal client, device, subdevice and lock-sink handles. The inner `Err`
/// is the executed failure status, already logged at the inner site.
fn allocate_internal_objects<S: Services>(
    services: &mut S,
    state: &mut State,
) -> Service<Result<(), NvStatus>> {
    let e01 = state.gpu_e00 & 0xff00 != 0;
    let e02 = state.gpu_e00 & 0x00ff_0000 != 0;
    if e01 {
        if !e02 {
            if let Some([client, device, subdevice]) = services.firmware_handles_1fa0()? {
                state.client_423c = client;
                state.device_4240 = device;
                state.subdevice_4244 = subdevice;
                return lock_sink(services, state);
            }
            services.log(0x1d6b_0000, None);
            services.assert_site(0x1d6b);
        }
        services.log(0x0523_0000, None);
        services.assert_site(0x523);
        return Ok(Err(NvStatus(0x40)));
    }
    if e02 {
        state.client_423c = match services.guest_client_1fa8()? {
            Some(client) => client,
            None => {
                services.log(0x0510_0000, None);
                services.assert_site(0x510);
                0xc1e0_0000
            }
        };
        state.device_4240 = 0xabcd_0080;
        state.subdevice_4244 = 0xabcd_2080;
        return lock_sink(services, state);
    }
    let [client, device, subdevice] = match services.allocate_client_and_device()? {
        Ok(handles) => handles,
        Err(status) => return Ok(Err(failed(services, status, 0x533))),
    };
    state.client_423c = client;
    state.device_4240 = device;
    state.subdevice_4244 = subdevice;
    let status = match services.client_under_lock(client)? {
        Ok(object) => {
            state.client_object_4258 = object;
            match services.subdevice_by_handle(object, subdevice)? {
                Ok(object) => {
                    state.subdevice_object_4250 = object;
                    return lock_sink(services, state);
                }
                Err(status) => failed(services, status, 0x538),
            }
        }
        Err(status) => failed(services, status, 0x536),
    };
    services.free_internal_objects()?;
    Ok(Err(status))
}

fn lock_sink<S: Services>(services: &mut S, state: &mut State) -> Service<Result<(), NvStatus>> {
    if state.gpu_e00 & 0x00ff_ff00 != 0 {
        services.nv054215(state.client_423c, state.subdevice_4244)?;
        services.nv054215(state.client_423c, state.device_4240)?;
    }
    if !services.system_7e()? {
        state.lock_sink_4248 = 0;
        return Ok(Ok(()));
    }
    match services.allocate_lock_sink()? {
        Ok(handle) => {
            state.lock_sink_4248 = handle;
            Ok(Ok(()))
        }
        Err(status) => {
            services.log(0x0551_1000, Some(status.0));
            services.assert_level4(status, 0x551);
            services.free_internal_objects()?;
            Ok(Err(status))
        }
    }
}

fn init_chip_info<S: Services>(
    services: &mut S,
    state: &mut State,
) -> Service<Result<(), NvStatus>> {
    state.chip_info_4358 = services.allocate_chip_info()?;
    if !state.chip_info_4358 {
        services.log(0x04c8_0000, None);
        services.assert_site(0x4c8);
        return Ok(Err(NvStatus(0x51)));
    }
    match services.chip_info_control(state.client_423c, state.subdevice_4244)? {
        Ok(info) => {
            state.byte_d38 = info.byte_0;
            state.word_cec = info.word_c;
            state.word_cf4 = info.word_10;
            state.word_cf8 = info.word_14;
            Ok(Ok(()))
        }
        Err(status) => {
            let status = failed(services, status, 0x4cc);
            services.free_chip_info()?;
            state.chip_info_4358 = false;
            Ok(Err(status))
        }
    }
}

/// gpuRemoveMissingEngines: its status is asserted, never returned on its own.
fn remove_missing_engines<S: Services>(services: &mut S, state: &State) -> Service<NvStatus> {
    let mut status = NvStatus::OK;
    for index in 0..services.descriptor_count()? {
        let descriptor = services.descriptor(index)?;
        if descriptor >> 8 == CLASS_B33B15 {
            continue;
        }
        if let Some(engine) = services.engine(descriptor)? {
            if !services.engine_byte_48(engine)? && services.engine_is_present(engine)? {
                continue;
            }
            services.destroy_missing_engine(engine)?;
        }
        status = services.delete_engine_class(descriptor)?.status();
        if status != NvStatus::OK {
            services.log(0x08b6_0000, None);
            services.assert_site(0x8b6);
        }
    }
    let plain = state.gpu_e00 & 0x00ff_ffff == 0;
    for index in 0..services.class_count()? {
        let class = services.class_at(index)?;
        if class >> 8 == CLASS_B33B15
            || class == DESCRIPTOR_7EF3CB00
            || services.engine(class)?.is_some()
        {
            continue;
        }
        if plain || !services.class_retained(class)? {
            let deleted = services.nv030260(class)?.status();
            if deleted != NvStatus::OK {
                return Ok(failed(services, deleted, 0x8e0));
            }
        }
    }
    let rebuilt = services.nv031235()?.status();
    if rebuilt != NvStatus::OK {
        status = failed(services, rebuilt, 0x8e5);
    }
    Ok(status)
}

fn missing_engine<S: Services>(
    services: &mut S,
    descriptor: u32,
    engine: Engine,
) -> Service<NvStatus> {
    match descriptor {
        KERNEL_DISPLAY => {
            if let Ok(count) = services.class_list_count(descriptor)? {
                if let Ok(count) = services.class_list_fill(descriptor, count)? {
                    for index in 0..count {
                        let class = services.class_list_item(index)?;
                        services.delete_class(class)?;
                    }
                }
                services.class_list_free()?;
            }
        }
        INFOROM => services.note(0x0a9c_0000),
        HDACODEC => services.note(0x0a97_0000),
        _ => {
            services.log(0x0aa1_0000, None);
            services.log(0x0aa5_0000, None);
            services.assert_site(0xaa5);
        }
    }
    services.destroy_missing_engine(engine)?;
    let status = services.delete_engine_class(descriptor)?.status();
    if status != NvStatus::OK {
        services.log(0x0aae_0000, None);
        services.assert_site(0xaae);
    }
    Ok(status)
}

/// Returns the executed original status. The caller holds the GPU locks.
pub fn pre_init<S: Services>(services: &mut S, state: &mut State) -> Service<NvStatus> {
    let tracker = services.create_prereq_tracker()?;
    if let Err(status) = checked(services, tracker, 0xa2f) {
        return Ok(status);
    }
    let branding = services.init_branding()?;
    if let Err(status) = checked(services, branding, 0xa34) {
        return Ok(status);
    }
    services.rtd3_gc6_data()?;
    services.nv030279()?;
    services.determine_self_hosted()?;
    if !services.gpu_lock_owned()? {
        services.log(0x0a4e_0000, None);
        services.assert_site(0xa4e);
        return Ok(NvStatus::INVALID_LOCK_STATE);
    }
    if let Err(status) = allocate_internal_objects(services, state)? {
        return Ok(failed(services, status, 0xa50));
    }
    if let Err(status) = init_chip_info(services, state)? {
        return Ok(failed(services, status, 0xa51));
    }
    let map = services.construct_user_register_access_map()?;
    if let Err(status) = checked(services, map, 0xa52) {
        return Ok(status);
    }
    let falcons = services.build_generic_falcon_list()?;
    if let Err(status) = checked(services, falcons, 0xa53) {
        return Ok(status);
    }
    let video = services.build_video_engine_list()?;
    if let Err(status) = checked(services, video, 0xa56) {
        return Ok(status);
    }
    if state.mig_92d {
        state.mig_92d = services.validate_mig()?;
        if !state.mig_92d {
            state.mig_931 = false;
        }
        let status = services.nv042366()?.status();
        if status != NvStatus::OK {
            services.log(0x0a63_1000, Some(status.0));
            services.assert_level4(status, 0xa63);
            return Ok(status);
        }
    }
    let mut status = remove_missing_engines(services, state)?;
    if status != NvStatus::OK {
        services.log(0x0a68_0000, None);
        services.assert_site(0xa68);
    }
    state.fully_constructed_52f4 = true;
    for index in 0..services.descriptor_count()? {
        let descriptor = services.descriptor(index)?;
        let Some(engine) = services.engine(descriptor)? else {
            continue;
        };
        services.log_transition_pre(engine)?;
        let executed = services.engine_pre_init(engine);
        services.log_transition_post(engine)?;
        status = executed?.status();
        if status == NOT_SUPPORTED {
            status = missing_engine(services, descriptor, engine)?;
        } else if status != NvStatus::OK {
            break;
        }
    }
    if !services.nv030928()? {
        services.delete_class(0xa083)?;
    }
    if state.gpu_e00 & 0xff != 0 {
        services.delete_class(0xde)?;
    }
    services.init_optimus()?;
    Ok(status)
}

#[cfg(test)]
#[path = "base_pre_init_tests.rs"]
mod tests;
