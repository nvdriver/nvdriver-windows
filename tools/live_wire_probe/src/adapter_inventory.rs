use core::ptr;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct D3dkmtAdapterInfo {
    pub h_adapter: u32,
    pub luid_low: u32,
    pub luid_high: i32,
    pub num_of_sources: u32,
    b_precise_present_regions_preferred: i32,
}

#[repr(C)]
pub(super) struct EnumAdapters3 {
    filter: u64,
    num_adapters: u32,
    p_adapters: *mut D3dkmtAdapterInfo,
}

pub(super) fn enumerate(
    mut call: impl FnMut(&mut EnumAdapters3) -> i32,
) -> Result<Vec<D3dkmtAdapterInfo>, String> {
    let mut request = EnumAdapters3 {
        filter: 1, // D3DKMT_ENUMADAPTERS_FILTER.IncludeComputeOnly
        num_adapters: 0,
        p_adapters: ptr::null_mut(),
    };
    let status = call(&mut request);
    if status != 0 {
        return Err(format!(
            "D3DKMTEnumAdapters3(count): 0x{:08x}",
            status as u32
        ));
    }
    let capacity = request.num_adapters as usize;
    let mut adapters = Vec::new();
    if capacity == 0 {
        return Ok(adapters);
    }
    adapters
        .try_reserve_exact(capacity)
        .map_err(|e| e.to_string())?;
    adapters.resize(capacity, D3dkmtAdapterInfo::default());
    request.p_adapters = adapters.as_mut_ptr();
    let status = call(&mut request);
    if status != 0 {
        return Err(format!(
            "D3DKMTEnumAdapters3(list): 0x{:08x}",
            status as u32
        ));
    }
    if request.num_adapters as usize > capacity {
        return Err("D3DKMTEnumAdapters3 returned more adapters than allocated".into());
    }
    adapters.truncate(request.num_adapters as usize);
    Ok(adapters)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn sdk_x64_layout() {
        assert_eq!(size_of::<EnumAdapters3>(), 24);
        assert_eq!(offset_of!(EnumAdapters3, num_adapters), 8);
        assert_eq!(offset_of!(EnumAdapters3, p_adapters), 16);
        assert_eq!(size_of::<D3dkmtAdapterInfo>(), 20);
        assert_eq!(offset_of!(D3dkmtAdapterInfo, num_of_sources), 12);
    }

    #[test]
    fn requests_compute_only_and_keeps_only_returned_rows() {
        let rows = enumerate(|request| {
            assert_eq!(request.filter, 1);
            if request.p_adapters.is_null() {
                assert_eq!(request.num_adapters, 0);
                request.num_adapters = 2;
            } else {
                assert_eq!(request.num_adapters, 2);
                // The caller provided storage for two initialized entries.
                unsafe { (*request.p_adapters).h_adapter = 17 };
                request.num_adapters = 1;
            }
            0
        })
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].h_adapter, 17);
    }

    #[test]
    fn propagates_list_failure() {
        let result = enumerate(|request| {
            if request.p_adapters.is_null() {
                request.num_adapters = 1;
                0
            } else {
                0xc000_0023_u32 as i32
            }
        });
        assert_eq!(
            result.err().as_deref(),
            Some("D3DKMTEnumAdapters3(list): 0xc0000023")
        );
    }
}
