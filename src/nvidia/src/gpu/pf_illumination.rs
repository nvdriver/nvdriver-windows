//! Logo illumination child _nv030828rm and GPIO PWM routing _nv029941rm.
//! This configures LED brightness, not a GPU engine clock. Display/IP bindings
//! and VBIOS GPIO records must belong to the retained GPU/engine objects.
use super::super::bringup::ExecutedStatus;
use nv_win_abi::NvStatus;
pub const LOGO_FUNCTION: u32 = 0x9e;
pub const SLI_FUNCTION: u32 = 0x9f;
pub const INVALID_INDEX: u32 = u32::MAX;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub mode_6aac: u32,
    pub function_6ab4: u32,
    pub brightness_6ab8: u32,
    pub sli_function_6ab0: u32,
    pub sli_brightness_6abc: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpioBinding {
    Gv100Nv029937,
    InvalidNv029936,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpioRoute {
    pub controller_count_330: u32,
    pub function_controller_360: u32,
    pub extended_399c: bool,
    pub function_mask_25e0: u64,
    pub gpio_count_25dc: u32,
    /// Lowest selected GPIO's VBIOS function tag at +75c; ff means absent.
    pub tag_75c: u8,
    pub line_controller_35d0: u32,
    pub route_byte_763: u8,
    pub binding: GpioBinding,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayBinding {
    /// Exact original callbacks _nv024751rm/_nv023426rm, not an availability default.
    NotSupported,
    /// Original _nv024753rm write / _nv023428rm read, selected by initialized Display IP.
    SorPwm,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub owner: u64,
    pub pwm_count_1ab8: u32,
    pub binding: DisplayBinding,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Topology {
    pub gpio: GpioRoute,
    pub display: Option<Display>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub gpu_mask_0c: u32,
    pub active_1c: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuIdentity {
    pub physical_instance_c9c: u32,
    pub device_instance_cac: u32,
    pub within_device_cb0: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Diagnostic {
    UnsupportedGpioController(u32),
}
pub trait Io {
    /// Snapshot the actual retained GPIO/display tables and HAL bindings.
    /// No Display-IP9/engine presence/readiness default is permitted. Source
    /// tables and engine identity cannot be replaced/freed during this call.
    fn illumination_topology(&mut self, function: u32) -> Result<Topology, NvStatus>;
    /// Actual ordered GPU-group registry under the owning RM/API lock.
    fn illumination_groups(&mut self) -> Result<&[Group], NvStatus>;
    /// Registered device's GPU mask (_nv031395/_nv031338), not a PCI BDF mask.
    fn illumination_device_mask(&mut self, device_instance: u32) -> Result<u32, NvStatus>;
    fn illumination_read32(&mut self, owner: u64, register: u32) -> Result<u32, NvStatus>;
    /// Execute the selected _nv024753rm hardware write. It requires actual
    /// display MMIO, GPIO mode changes, timeout ownership and scheduler policy.
    /// These transitive operations are not implemented by a success fallback.
    fn illumination_write(
        &mut self,
        owner: u64,
        function: u32,
        brightness: u32,
    ) -> Result<ExecutedStatus, NvStatus>;
    fn illumination_diagnostic(&mut self, event: Diagnostic);
}
/// _nv029968rm picks the lowest asserted line and bounds it by the actual GPIO
/// table count. The all-zero mask is ff, not trailing_zeros(0)'s width64.
pub fn gpio_line(route: GpioRoute) -> u32 {
    if route.function_mask_25e0 == 0 {
        return 0xff;
    }
    let line = route.function_mask_25e0.trailing_zeros();
    if line >= route.gpio_count_25dc {
        0xff
    } else {
        line
    }
}
/// Selected GV100 _nv029937rm uses VBIOS routing, not a guessed PWM number.
pub fn gpio_pwm_index<I: Io>(io: &mut I, route: GpioRoute) -> u32 {
    let controller = route.function_controller_360;
    if controller >= route.controller_count_330 {
        return INVALID_INDEX;
    }
    if controller != 0 {
        io.illumination_diagnostic(Diagnostic::UnsupportedGpioController(controller));
        return INVALID_INDEX;
    }
    if !route.extended_399c || gpio_line(route) == 0xff {
        return INVALID_INDEX;
    }
    match route.binding {
        GpioBinding::InvalidNv029936 => INVALID_INDEX,
        GpioBinding::Gv100Nv029937 => {
            if route.tag_75c == 0xff
                || route.line_controller_35d0 >= route.controller_count_330
                || !(0x80..0xa4).contains(&route.route_byte_763)
            {
                return INVALID_INDEX;
            }
            u32::from((route.route_byte_763 - 0x80) >> 2)
        }
    }
}
fn display_callback<I: Io>(
    io: &mut I,
    topology: Topology,
    function: u32,
    brightness: &mut u32,
    read: bool,
) -> Result<NvStatus, NvStatus> {
    // GV100 GPU+668/+670 wrappers return GENERIC when DISP is absent.
    let Some(display) = topology.display else {
        return Ok(NvStatus(0xffff));
    };
    if display.binding == DisplayBinding::NotSupported {
        return Ok(NvStatus::NOT_SUPPORTED);
    }
    if !read {
        return Ok(io
            .illumination_write(display.owner, function, *brightness)?
            .status());
    }
    let index = gpio_pwm_index(io, topology.gpio);
    if index >= display.pwm_count_1ab8 {
        return Ok(NvStatus::NOT_SUPPORTED);
    }
    let period = io.illumination_read32(display.owner, index * 0x800 + 0x61c080)?;
    let duty = io.illumination_read32(display.owner, index * 0x800 + 0x61c084)?;
    if let Some(computed) = (duty & 0xffffff).wrapping_mul(100).checked_div(period) {
        *brightness = computed;
    }
    Ok(NvStatus::OK)
}
pub fn initialize_logo<I: Io>(io: &mut I, state: &mut State) -> Result<NvStatus, NvStatus> {
    state.function_6ab4 = 0xff;
    let topology = io.illumination_topology(LOGO_FUNCTION)?;
    let index = gpio_pwm_index(io, topology.gpio);
    let display_path = topology.display.is_some_and(|d| index < d.pwm_count_1ab8);
    // Both selected GV100 GPU wrappers delegate to the same DISP callbacks.
    // Keep original route choice for its software policy publication below.
    let read = state.brightness_6ab8 == u32::MAX;
    let status = display_callback(
        io,
        topology,
        LOGO_FUNCTION,
        &mut state.brightness_6ab8,
        read,
    )?;
    if status != NvStatus::OK {
        return Ok(status);
    }
    state.function_6ab4 = LOGO_FUNCTION;
    if state.mode_6aac == 2 {
        state.mode_6aac = u32::from(display_path);
    }
    Ok(NvStatus::OK)
}
/// _nv031434 selects the largest active group containing this physical GPU.
/// Ties keep the first group in the original registry iteration order.
pub fn sli_group_mask(groups: &[Group], physical_instance: u32) -> u32 {
    let bit = 1u32.wrapping_shl(physical_instance);
    let mut selected = 0;
    let mut population = 0;
    for group in groups {
        let count = group.gpu_mask_0c.count_ones();
        if group.gpu_mask_0c & bit != 0 && count > population && group.active_1c != 0 {
            selected = group.gpu_mask_0c;
            population = count;
        }
    }
    selected
}
/// _nv030592 uses the within-device GPU index only for multi-GPU devices.
pub fn gpu_mask(identity: GpuIdentity, device_mask: u32) -> u32 {
    let instance = if device_mask.count_ones() < 2 {
        identity.physical_instance_c9c
    } else {
        identity.within_device_cb0
    };
    1u32.wrapping_shl(instance)
}
/// Selected GV100 PF GPU+140 (_nv030846rm). Its cached LOGO brightness chooses
/// fallback read/write, while the direct Display path uses cached SLI brightness.
pub fn initialize_sli<I: Io>(
    io: &mut I,
    state: &mut State,
    identity: GpuIdentity,
) -> Result<NvStatus, NvStatus> {
    state.sli_function_6ab0 = 0xff;
    let topology = io.illumination_topology(SLI_FUNCTION)?;
    if state.mode_6aac == 2 {
        let index = gpio_pwm_index(io, topology.gpio);
        if topology.display.is_some_and(|d| index < d.pwm_count_1ab8) {
            state.mode_6aac = 1;
        }
    }
    let group = sli_group_mask(io.illumination_groups()?, identity.physical_instance_c9c);
    let mask = gpu_mask(
        identity,
        io.illumination_device_mask(identity.device_instance_cac)?,
    );
    if group == 0 {
        return Ok(NvStatus::OK);
    }
    if state.mode_6aac == 1 {
        if topology.display.is_none() {
            return Ok(NvStatus::NOT_SUPPORTED);
        }
        let read = state.sli_brightness_6abc == u32::MAX;
        let status = display_callback(
            io,
            topology,
            SLI_FUNCTION,
            &mut state.sli_brightness_6abc,
            read,
        )?;
        if status == NvStatus::OK {
            state.sli_function_6ab0 = SLI_FUNCTION;
        }
        return Ok(status);
    }
    let primary = group.isolate_lowest_one() == mask;
    if !primary && group & mask != mask {
        return Ok(NvStatus::OK);
    }
    let read = state.brightness_6ab8 == u32::MAX;
    let status = display_callback(
        io,
        topology,
        SLI_FUNCTION,
        &mut state.sli_brightness_6abc,
        read,
    )?;
    if status != NvStatus::OK {
        return Ok(status);
    }
    if primary {
        state.sli_function_6ab0 = SLI_FUNCTION;
    }
    if state.mode_6aac == 2 {
        state.mode_6aac = 0;
    }
    Ok(NvStatus::OK)
}
#[cfg(test)]
#[path = "pf_illumination_tests.rs"]
mod tests;
