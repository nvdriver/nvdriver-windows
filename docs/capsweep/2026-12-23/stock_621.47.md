# Capability sweep: driver 32.0.16.2147 (621.47)

- GPU (Win32_VideoController): **NVIDIA GeForce RTX 5090**, driver version **32.0.16.2147**
- Run date (UTC): 2026-12-23T22:45:04Z; OS build 10.0.26300; Python 3.14.7
- Source of every value below: `stock_621.47.json` (`capabilities[].evidence`). Nothing here is from documentation or memory.
- Status meaning: PASS = the call/workload succeeded and its self-check held; FAIL = error code or wrong result (code in evidence); NOT TESTABLE HERE = this machine cannot exercise it (reason given).

## Summary

| Group | PASS | FAIL | NOT TESTABLE HERE | seconds |
|---|---:|---:|---:|---:|
| display | 7 | 0 | 11 | 0.1 |
| nvml | 22 | 1 | 0 | 2.0 |
| nvapi | 17 | 1 | 0 | 0.1 |
| vulkan | 20 | 0 | 0 | 0.2 |
| d3d12 | 16 | 0 | 0 | 0.3 |
| d3d11 | 3 | 0 | 0 | 0.2 |
| opengl | 4 | 0 | 0 | 0.3 |
| opencl | 4 | 0 | 0 | 0.2 |
| cuda | 6 | 0 | 0 | 0.2 |
| directml | 3 | 0 | 0 | 0.5 |
| ngx | 9 | 0 | 0 | 2.8 |
| video_decode | 15 | 0 | 0 | 6.9 |
| nvenc | 9 | 0 | 0 | 14.8 |
| **total** | **135** | **2** | **11** | |

## Group: display

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `wddm.open_adapter` | PASS | D3DKMTOpenAdapterFromLuid=0x00000000 |  |
| `wddm.driver_model_version` | PASS | NTSTATUS=0x00000000; KMT_DRIVERVERSION_raw=3200; wddm_version=3.2 |  |
| `wddm.adapter_type` | PASS | NTSTATUS=0x00000000; raw=0x0000231B |  |
| `wddm.hardware_scheduling_caps` | PASS | NTSTATUS=0x00000000; raw=0x0000000B; HwSchSupported=1; HwSchEnabled=1; HwSchEnabledByDefault=0; IndependentVidPnVSyncControl=1 |  |
| `wddm.adapter_perfdata` | PASS | NTSTATUS=0x00000000; PhysicalAdapterIndex=0; MemoryFrequency=405000000; MaxMemoryFrequency=14001000000; MaxMemoryFrequencyOC=14001000000; MemoryBandwidth=0; PCIEBandwidth=0; FanRPM=0; Power=4; Temperature=318; PowerStateOverrid... |  |
| `display.attached_outputs` | PASS | nvidia_adapter_dxgi_output_count=1 | 1 desktop display device(s); DXGI outputs enumerated on the NVIDIA adapter: 1 |
| `display.hdr_output` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDR10 / scRGB output (HDR metadata to a sink) needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.vrr_gsync` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | VRR / G-SYNC / G-SYNC Compatible needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.dsc` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | Display Stream Compression needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.dp_mst` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | DisplayPort MST topologies needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.hdmi21_frl` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDMI 2.1 FRL link training / 4K120, 8K60 modes needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.physical_scanout_mpo` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | scanout and multi-plane overlays on a physical NVIDIA head needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.deep_color_scanout` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | 10-bit / 12-bit per component scanout needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.hdmi_dp_audio` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | audio over HDMI / DisplayPort needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.hdcp` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDCP 1.4 / 2.3 link protection needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.multi_monitor` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | multi-monitor modesetting / hot-plug on NVIDIA heads needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.edid_dpaux` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | EDID / DP-AUX / DDC reads from a real monitor needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY5 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.1; records_written=17 | group subprocess completed |

## Group: nvml

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvidia_smi.summary` | PASS | rc=0; ERR_cells=0 |  |
| `nvidia_smi.query_full` | PASS | rc=0; ERR_cells=0; NA_cells=99; line_count=295 |  |
| `nvidia_smi.query_gpu_csv` | PASS |  |  |
| `nvml.init` | PASS | nvmlInit_v2=0; nvmlSystemGetDriverVersion=0; driver_version=621.47; nvmlSystemGetNVMLVersion=0; nvml_version=13.621.47; nvmlDeviceGetCount_v2=0; device_count=1; nvmlDeviceGetHandleByIndex_v2=0 |  |
| `nvml.name` | PASS | name=NVIDIA GeForce RTX 5090 |  |
| `nvml.identity` | PASS | uuid=GPU-<redacted>; vbios_version=98.02.2e.00.af; board_part_number=; serial=0; architecture_enum=10 |  |
| `nvml.pci_info` | PASS | bus_id=00000000:06:00.0; domain=0; bus=6; device=0; pci_device_id=0x2B8510DE; pci_subsystem_id=0x176119DA; link_gen_current=1; link_gen_max=5; link_width_current=16; link_width_max=16 |  |
| `nvml.temperature` | PASS | gpu_temp_c=32 |  |
| `nvml.temperature_thresholds` | PASS | shutdown_c=96; slowdown_c=93; gpu_max_c=90 |  |
| `nvml.temperature_thresholds_memory_acoustic` | FAIL |  | non-zero NVML return: threshold_mem_max=3 (Not Supported), threshold_acoustic_min=3 (Not Supported), threshold_acoustic_curr=3 (Not Supported), threshold_acoustic_max=3 (Not Supported) |
| `nvml.power_draw` | PASS | power_draw_mw=3741; power_draw_w=3.74 |  |
| `nvml.power_limits` | PASS | limit_mw=575000; default_limit_mw=575000; enforced_limit_mw=575000; min_limit_mw=400000; max_limit_mw=600000; limit_w=575.0; default_limit_w=575.0; enforced_limit_w=575.0; min_limit_w=400.0; max_limit_w=600.0 |  |
| `nvml.total_energy` | PASS | total_energy_mj=4861932 |  |
| `nvml.clocks` | PASS | current_graphics_mhz=195; max_graphics_mhz=3090; current_sm_mhz=195; max_sm_mhz=3090; current_mem_mhz=405; max_mem_mhz=14001; current_video_mhz=600; max_video_mhz=3090 |  |
| `nvml.pstate` | PASS | performance_state=P8; raw=8 |  |
| `nvml.fan` | PASS | num_fans=3; fan_speed_percent=0 |  |
| `nvml.memory` | PASS | total_mib=32607; free_mib=31946; used_mib=660 |  |
| `nvml.utilization` | PASS | gpu_percent=0; memory_percent=0 |  |
| `nvml.encoder` | PASS | encoder_utilization_percent=0; sampling_period_us=100000; encoder_capacity_h264_percent=100; encoder_capacity_hevc_percent=100; encoder_capacity_av1_percent=100; encoder_sessions_count=0 |  |
| `nvml.decoder` | PASS | decoder_utilization_percent=0; sampling_period_us=100000 |  |
| `nvml.process_lists` | PASS | nvmlDeviceGetComputeRunningProcesses_v3_count_reported=7; nvmlDeviceGetComputeRunningProcesses_v3_raw_rc=7; nvmlDeviceGetGraphicsRunningProcesses_v3_count_reported=7; nvmlDeviceGetGraphicsRunningProcesses_v3_raw_rc=7 |  |
| `nvml.shutdown` | PASS | nvmlShutdown=0 |  |
| `nvml.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=2.0; records_written=22 | group subprocess completed |

## Group: nvapi

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvapi.initialize` | PASS | NvAPI_Initialize=0 (NVAPI_OK) |  |
| `nvapi.interface_version` | PASS | NvAPI_GetInterfaceVersionString=0 (NVAPI_OK); interface_version=NVidia Complete Version 1.10; NvAPI_SYS_GetDriverAndBranchVersion=0 (NVAPI_OK); driver_version=62147; build_branch=r621_44 |  |
| `nvapi.enum_physical_gpus` | PASS | NvAPI_EnumPhysicalGPUs=0 (NVAPI_OK); gpu_count=1 |  |
| `nvapi.full_name` | PASS | full_name=NVIDIA GeForce RTX 5090 |  |
| `nvapi.identity` | PASS | device_id=0x2B8510DE; subsystem_id=0x176119DA; revision_id=0xA1; ext_device_id=0x2B85; bus_id=6; gpu_type=2; bus_type=3; physical_framebuffer_kb=33361664; virtual_framebuffer_kb=33389568; gpu_core_count=21760; pcie_downstream_w... |  |
| `nvapi.thermal_settings` | PASS | sensor_count=1 |  |
| `nvapi.all_clock_frequencies` | PASS | current_struct_version=3; base_struct_version=3; boost_struct_version=3 |  |
| `nvapi.pstates20` | PASS | sizeof_struct=7416; struct_version_tried_last=3; num_pstates=5; num_clocks=3; num_base_voltages=0; is_editable_flag=1 |  |
| `nvapi.pstates_info_ex` | PASS | num_pstates=5; num_clocks=2; num_voltages=0 |  |
| `nvapi.current_pstate` | PASS | current_pstate=P8 |  |
| `nvapi.dynamic_pstates_utilization` | PASS |  |  |
| `nvapi.usages` | PASS | note=undocumented interface; layout from public open-source tools, decoded values INFERRED |  |
| `nvapi.memory_info` | PASS |  |  |
| `nvapi.tach_reading` | FAIL |  | NvAPI_GPU_GetTachReading = -104 (NVAPI_NOT_SUPPORTED) |
| `nvapi.power_policies_topology` | PASS | policies_info_units=pcm = thousandths of a percent of the default power target (INFERRED) |  |
| `nvapi.connected_display_ids` | PASS | connected_display_count=1 |  |
| `nvapi.unload` | PASS | NvAPI_Unload=0 (NVAPI_OK) |  |
| `nvapi.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.1; records_written=17 | group subprocess completed |

## Group: vulkan

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `vulkan.loader` | PASS | vkEnumerateInstanceVersion=0; instance_api_version=1.4.357 |  |
| `vulkan.instance` | PASS | vkCreateInstance=0; requested_api_version=1.4.0 |  |
| `vulkan.physical_device` | PASS | vkEnumeratePhysicalDevices=0; physical_device_count=1; name=NVIDIA GeForce RTX 5090; vendor_id=0x10DE; device_id=0x2B85; device_type=2; api_version=1.4.357; driver_version_raw=0x9B4BC000; driver_version_nvidia_decoding=621.47.0.0 |  |
| `vulkan.api_version` | PASS | api_version=1.4.357; major=1; minor=4; patch=357 | physical-device apiVersion 1.4.357 |
| `vulkan.driver_properties` | PASS | driver_id=4; driver_name=NVIDIA; driver_info=621.47; conformance_version=1.4.3.3 |  |
| `vulkan.device_extensions` | PASS | vkEnumerateDeviceExtensionProperties=0; count=295 |  |
| `vulkan.ext.swapchain` | PASS |  |  |
| `vulkan.ext.ray_tracing` | PASS |  |  |
| `vulkan.ext.mesh_shader` | PASS |  |  |
| `vulkan.ext.fragment_shading_rate` | PASS |  |  |
| `vulkan.ext.video_decode` | PASS |  |  |
| `vulkan.ext.video_encode` | PASS |  |  |
| `vulkan.ext.hdr_metadata` | PASS |  |  |
| `vulkan.ext.external_memory_win32` | PASS |  |  |
| `vulkan.ext.nv_low_latency2` | PASS |  |  |
| `vulkan.ext.nv_optical_flow` | PASS |  |  |
| `vulkan.ext.nv_cuda_kernel_launch` | PASS |  |  |
| `vulkan.create_device` | PASS | vkCreateDevice=0; queue_family_index=0 |  |
| `vulkan.compute_smoke` | PASS | elements=1024; mismatches=0 | SPIR-V compute shader wrote 1024 uints, read back identical |
| `vulkan.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=19 | group subprocess completed |

## Group: d3d12

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `dxgi.adapter_desc` | PASS | description=NVIDIA GeForce RTX 5090; vendor_id=0x10DE; device_id=0x2B85; subsys_id=0x176119DA; revision=161; dedicated_video_memory=33750515712; dedicated_system_memory=0; shared_system_memory=8554504192; dedicated_video_memory... |  |
| `dxgi.video_memory_info` | PASS | QueryInterface_IDXGIAdapter3=0x00000000 |  |
| `d3d12.create_device` | PASS | created_at_feature_level=12_2 |  |
| `d3d12.max_feature_level` | PASS | hr=0x00000000; max_feature_level=12_2; max_feature_level_raw=0xC200 |  |
| `d3d12.shader_model` | PASS | highest_shader_model=6.8; raw=0x68 |  |
| `d3d12.options` | PASS | hr=0x00000000; DoublePrecisionFloatShaderOps=1; OutputMergerLogicOp=1; MinPrecisionSupport=2; TiledResourcesTier=4; ResourceBindingTier=3; PSSpecifiedStencilRefSupported=0; TypedUAVLoadAdditionalFormats=1; ROVsSupported=1; Cons... |  |
| `d3d12.tiled_resources_tier` | PASS | value=4; resource_binding_tier=3; resource_heap_tier=2; conservative_rasterization_tier=3 |  |
| `d3d12.dxr_tier` | PASS | feature_id=27; hr=0x00000000; SRGBTiledResourceTier3=1; RenderPassesTier=0; RaytracingTier=12; value=12; meaning=TIER_1_2 | RaytracingTier = 12 (TIER_1_2) |
| `d3d12.vrs_tier` | PASS | feature_id=30; hr=0x00000000; AdditionalShadingRatesSupported=1; PerPrimitiveShadingRateSupportedWithViewportIndexing=1; VariableShadingRateTier=2; ShadingRateImageTileSize=16; BackgroundProcessingSupported=1; value=2; meaning=... | VariableShadingRateTier = 2 (TIER_2) |
| `d3d12.mesh_shader_tier` | PASS | feature_id=32; hr=0x00000000; MeshShaderTier=10; SamplerFeedbackTier=90; value=10; meaning=TIER_1 | MeshShaderTier = 10 (TIER_1) |
| `d3d12.sampler_feedback_tier` | PASS | feature_id=32; hr=0x00000000; MeshShaderTier=10; SamplerFeedbackTier=90; value=90; meaning=TIER_0_9 | SamplerFeedbackTier = 90 (TIER_0_9) |
| `d3d12.enhanced_barriers` | PASS | feature_id=41; hr=0x00000000; MSPrimitivesPipelineStatisticIncludesCulledPrimitives=1; EnhancedBarriersSupported=1; RelaxedFormatCastingSupported=1; value=1; meaning=supported | EnhancedBarriersSupported = 1 (supported) |
| `d3d12.gpu_upload_heaps` | PASS | feature_id=45; hr=0x00000000; DynamicDepthBiasSupported=1; GPUUploadHeapSupported=1; value=1; meaning=supported | GPUUploadHeapSupported = 1 (supported) |
| `d3d12.work_graphs_tier` | PASS | feature_id=53; hr=0x00000000; WorkGraphsTier=10; ExecuteIndirectTier=11; SampleCmpGradientAndBiasSupported=1; ExtendedCommandInfoSupported=1; value=10; meaning=TIER_1_0 | WorkGraphsTier = 10 (TIER_1_0) |
| `d3d12.compute_smoke` | PASS | fence_wait=0; GetDeviceRemovedReason=0x00000000; elements=1024; mismatches=0 | cs_5_0 compute shader wrote 1024 uints to a UAV buffer, readback identical |
| `d3d12.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.3; records_written=15 | group subprocess completed |

## Group: d3d11

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `d3d11.create_device` | PASS | adapter=NVIDIA GeForce RTX 5090; feature_level=12_1; feature_level_raw=0xC100 |  |
| `d3d11.compute_smoke` | PASS | GetDeviceRemovedReason=0x00000000; elements=1024; mismatches=0 | cs_5_0 compute shader wrote 1024 uints, staging readback identical |
| `d3d11.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=2 | group subprocess completed |

## Group: opengl

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `opengl.context` | PASS | RegisterClassW=49743; CreateWindowExW=True; ChoosePixelFormat=11; GL_VENDOR=NVIDIA Corporation; GL_RENDERER=NVIDIA GeForce RTX 5090/PCIe/SSE2; GL_VERSION=4.6.0 NVIDIA 621.47; GL_SHADING_LANGUAGE_VERSION=4.60 NVIDIA | 4.6.0 NVIDIA 621.47 / NVIDIA GeForce RTX 5090/PCIe/SSE2 |
| `opengl.core_profile_context` | PASS | core_version_requested=4.6; GL_VERSION=4.6.0 NVIDIA 621.47; GL_RENDERER=NVIDIA GeForce RTX 5090/PCIe/SSE2; GL_NUM_EXTENSIONS=404; GL_MAJOR_VERSION=4; GL_MINOR_VERSION=6 |  |
| `opengl.fbo_smoke` | PASS | framebuffer_status=0x8CD5; glGetError=0x0000 | offscreen RGBA8 FBO clear + glReadPixels returned the clear colour |
| `opengl.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.3; records_written=3 | group subprocess completed |

## Group: opencl

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `opencl.platforms` | PASS | clGetPlatformIDs=0; platform_count=1; nvidia_platform_name=NVIDIA CUDA; nvidia_platform_vendor=NVIDIA Corporation; nvidia_platform_version=OpenCL 3.0 CUDA 13.5.78 |  |
| `opencl.device` | PASS | clGetDeviceIDs=0; gpu_device_count=1; name=NVIDIA GeForce RTX 5090; vendor=NVIDIA Corporation; driver_version=621.47; device_version=OpenCL 3.0 CUDA; opencl_c_version=OpenCL C 1.2 ; global_mem_size=34162343936; max_compute_unit... |  |
| `opencl.kernel_smoke` | PASS | clCreateContext=0; clCreateCommandQueue=0; clCreateProgramWithSource=0; clBuildProgram=0; clCreateKernel=0; clCreateBuffer=0; clSetKernelArg=0; clEnqueueNDRangeKernel=0; clEnqueueReadBuffer=0; clFinish=0; elements=1024; mismatc... | OpenCL C kernel wrote 1024 uints, readback identical |
| `opencl.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=3 | group subprocess completed |

## Group: cuda

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `cuda.init` | PASS | cuInit=0; cuDriverGetVersion=0; driver_api_version_raw=13050; driver_api_version=13.5 |  |
| `cuda.device` | PASS | cuDeviceGetCount=0; device_count=1; cuDeviceGet=0; cuDeviceGetName=0; name=NVIDIA GeForce RTX 5090; cuDeviceTotalMem_v2=0; total_memory=34162343936; total_memory_mib=32579; compute_capability_major=12; compute_capability_minor=... |  |
| `cuda.context` | PASS | cuCtxCreate_v2=0; cuMemGetInfo_v2=0; free_mib=30991; total_mib=32579; cuCtxGetApiVersion=0; ctx_api_version=3020 |  |
| `cuda.ptx_kernel` | PASS | cuModuleGetFunction=0; cuMemAlloc_v2=0; cuLaunchKernel=0; cuCtxSynchronize=0; cuMemcpyDtoH_v2=0; elements=1024; mismatches=0; cuMemFree_v2=0; cuModuleUnload=0 | hand-written PTX kernel wrote 1024 uints, cuMemcpyDtoH readback identical |
| `cuda.context_destroy` | PASS | cuCtxDestroy_v2=0 |  |
| `cuda.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=5 | group subprocess completed |

## Group: directml

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `directml.runtime` | PASS | package_dir_present=True; onnxruntime_version=1.24.4; numpy_version=2.5.5; bundled_DirectML_dll=True |  |
| `directml.inference` | PASS | dxgi_adapter_index=0; adapter=NVIDIA GeForce RTX 5090; avg_ms_over_20_runs=0.184; max_abs_err_vs_cpu=8.940696716308594e-08; cos_sim_vs_cpu=1.0000001192092896; cpu_fallback_disabled=True | Conv/Relu/GlobalAveragePool/Flatten/MatMul ran on DirectML (CPU fallback disabled), max_abs_err=8.94e-08 |
| `directml.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.5; records_written=2 | group subprocess completed |

## Group: ngx

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `ngx.core_dll` | PASS | file_version=32.0.16.2147; bytes=1438952 |  |
| `ngx.dlss_feature_dll_search` | PASS | search_complete=True; seconds=0.7; found_count=18 |  |
| `ngx.d3d12_init` | PASS | abi_source=INFERRED (see header of helpers\g_ngx.py); not taken from the NGX SDK; sdk_api_version_passed=0x15; NVSDK_NGX_D3D12_GetCapabilityParameters=0x00000001 (Success) |  |
| `ngx.parameter_abi_check` | PASS | abi_source=INFERRED vtable slots (Get ull=8, float=9, uint=11, int=12); bogus_name_result=0xBAD00010 (Fail_UnsupportedParameter) | bogus name fails with an NGX error code, real name succeeds, int and uint getters agree (value 1) |
| `ngx.dlss_super_resolution` | PASS | abi_source=INFERRED, empirically validated in ngx.parameter_abi_check | SuperSampling.Available = 1 (FeatureInitResult 0x00000001 (Success)) |
| `ngx.dlss_frame_generation` | PASS | abi_source=INFERRED, empirically validated in ngx.parameter_abi_check | FrameGeneration.Available = 1 (FeatureInitResult 0x00000001 (Success)) |
| `ngx.dlss_ray_reconstruction` | PASS | abi_source=INFERRED, empirically validated in ngx.parameter_abi_check | SuperSamplingDenoising.Available = 1 (FeatureInitResult 0x00000001 (Success)) |
| `ngx.shutdown` | PASS | abi_source=INFERRED; NVSDK_NGX_D3D12_DestroyParameters=0x00000001 (Success); NVSDK_NGX_D3D12_Shutdown=0x00000001 (Success) |  |
| `ngx.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=2.8; records_written=8 | group subprocess completed |

## Group: video_decode

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvdec.cuvid_caps` | PASS | cuInit=0; cuCtxCreate_v2=0; num_nvdecs_max=2 | 26 supported codec/chroma/depth configurations |
| `nvdec.sample_clips` | PASS |  | software-encoded (CPU) 60-frame 1280x720 4:2:0 8-bit clips, independent of NVENC |
| `nvdec.cuda.h264` | PASS | path=NVDEC through CUDA (cuvid/nvdec hwaccel); software_decode_md5=d7daea6d94e985673934f7dd1a21a2c9; ffmpeg_rc=0; hw_decode_md5=d7daea6d94e985673934f7dd1a21a2c9 | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `nvdec.d3d11va.h264` | PASS | path=D3D11 video decode (DXVA2 on D3D11); software_decode_md5=d7daea6d94e985673934f7dd1a21a2c9; ffmpeg_rc=0; hw_decode_md5=d7daea6d94e985673934f7dd1a21a2c9 | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `nvdec.d3d12va.h264` | PASS | path=D3D12 video decode; software_decode_md5=d7daea6d94e985673934f7dd1a21a2c9; ffmpeg_rc=0; hw_decode_md5=d7daea6d94e985673934f7dd1a21a2c9 | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `nvdec.cuda.hevc` | PASS | path=NVDEC through CUDA (cuvid/nvdec hwaccel); software_decode_md5=ac5a415609e27f8c3ee3a8caa377326a; ffmpeg_rc=0; hw_decode_md5=ac5a415609e27f8c3ee3a8caa377326a | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `nvdec.d3d11va.hevc` | PASS | path=D3D11 video decode (DXVA2 on D3D11); software_decode_md5=ac5a415609e27f8c3ee3a8caa377326a; ffmpeg_rc=0; hw_decode_md5=ac5a415609e27f8c3ee3a8caa377326a | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `nvdec.d3d12va.hevc` | PASS | path=D3D12 video decode; software_decode_md5=ac5a415609e27f8c3ee3a8caa377326a; ffmpeg_rc=0; hw_decode_md5=ac5a415609e27f8c3ee3a8caa377326a | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `nvdec.cuda.av1` | PASS | path=NVDEC through CUDA (cuvid/nvdec hwaccel); software_decode_md5=51e3298844633366ebf5eda8dcc6101b; ffmpeg_rc=0; hw_decode_md5=51e3298844633366ebf5eda8dcc6101b | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `nvdec.d3d11va.av1` | PASS | path=D3D11 video decode (DXVA2 on D3D11); software_decode_md5=51e3298844633366ebf5eda8dcc6101b; ffmpeg_rc=0; hw_decode_md5=51e3298844633366ebf5eda8dcc6101b | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `nvdec.d3d12va.av1` | PASS | path=D3D12 video decode; software_decode_md5=51e3298844633366ebf5eda8dcc6101b; ffmpeg_rc=0; hw_decode_md5=51e3298844633366ebf5eda8dcc6101b | 60 frames decoded on the GPU (hw frames required by hwdownload), MD5 identical to software decode |
| `video.d3d11_decoder_profiles` | PASS | D3D11CreateDevice(VIDEO_SUPPORT)=0x00000000; QueryInterface_ID3D11VideoDevice=0x00000000; count=30 |  |
| `video.d3d12_decode_profiles` | PASS | QueryInterface_ID3D12VideoDevice=0x00000000; DECODE_PROFILE_COUNT_hr=0x00000000; count=23; DECODE_PROFILES_hr=0x00000000 |  |
| `video.d3d12_encoder_codecs` | PASS |  | D3D12 video encode supported for: H264, HEVC, AV1 |
| `video_decode.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=6.9; records_written=14 | group subprocess completed |

## Group: nvenc

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvenc.api_version` | PASS | NvEncodeAPIGetMaxSupportedVersion=0; max_supported_version_raw=0x00D1; max_supported_version=13.1 |  |
| `nvenc.ffmpeg_tool` | PASS | path_relative=tools\ffmpeg\ffmpeg-9.1-essentials_build\bin\ffmpeg.exe |  |
| `nvenc.h264` | PASS | ffmpeg_rc=0; seconds=0.34; output_bytes=1484888 | 60 frames 1280x720 encoded, h264 High yuv420p |
| `nvenc.hevc` | PASS | ffmpeg_rc=0; seconds=0.35; output_bytes=1428097 | 60 frames 1280x720 encoded, hevc Main yuv420p |
| `nvenc.hevc_main10` | PASS | ffmpeg_rc=0; seconds=0.35; output_bytes=1430231 | 60 frames 1280x720 encoded, hevc Main 10 yuv420p10le |
| `nvenc.av1` | PASS | ffmpeg_rc=0; seconds=0.38; output_bytes=1391180 | 60 frames 1280x720 encoded, av1 Main yuv420p |
| `nvenc.av1_10bit` | PASS | ffmpeg_rc=0; seconds=0.4; output_bytes=1394751 | 60 frames 1280x720 encoded, av1 Main yuv420p10le |
| `nvenc.session_limit` | PASS | max_tested=12; sessions_opened=12; sessions_alive_and_advancing_at_peak=12; nvidia_smi_at_peak(sessionCount, averageFps, utilization.encoder)=12, 30, 7; gpu_temp_c_at_peak=34.38; nvidia_smi_after_teardown=0, 0, 0; max_concurren... | 12 concurrent sessions open and encoding; no refusal up to the test ceiling of 12 |
| `nvenc.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=14.8; records_written=8 | group subprocess completed |

## README / PARITY_AND_UNLOCKS claims vs what this driver shows

Each row is a capability or unlock statement made in the nvdriver-windows `README.md` or `docs/PARITY_AND_UNLOCKS.md` (read-only inputs; line numbers refer to those files at repository commit 15af8af). The sweep says nothing about nvdriver's behaviour: the right-hand columns only report what the driver measured in this JSON shows for the same capability. Coverage is MEASURED (a sweep test exercises that capability directly), PARTIAL (the sweep measures a narrower thing than the claim; the note says what is missing) or `not covered by the sweep`.

Driver measured in this file: **32.0.16.2147**. The column "measured here" is only about that driver.

| # | Claim (source) | Coverage | Measured here (JSON key = value) | Note |
|---:|---|---|---|---|
| 1 | WDDM 3.3 kernel-mode miniport (README.md:21,23,116,128) | MEASURED | `wddm.driver_model_version` / `wddm_version` = **3.2**<br>`wddm.driver_model_version` / `KMT_DRIVERVERSION_raw` = **3200** | WDDM driver-model version the installed driver reports through D3DKMTQueryAdapterInfo(KMTQAITYPE_DRIVERVERSION). |
| 2 | WDDM 2.4 miniport (`0x9006`/`0x2400`), Wave 16 status rows (PARITY_AND_UNLOCKS.md:29,40,44,55,59) | MEASURED | `wddm.driver_model_version` / `wddm_version` = **3.2** | Same measurement as the row above; the two documents state different WDDM versions. |
| 3 | HAGS (hardware-accelerated GPU scheduling) in the miniport (README.md:192) | MEASURED | `wddm.hardware_scheduling_caps` / `HwSchSupported` = **1**<br>`wddm.hardware_scheduling_caps` / `HwSchEnabled` = **1** | KMTQAITYPE_WDDM_2_7_CAPS bits. |
| 4 | `DXGKQAITYPE_ADAPTERPERFDATA` live temperature (PARITY_AND_UNLOCKS.md:44,55) | MEASURED | `wddm.adapter_perfdata` / `temperature_c` = **31.8**<br>`wddm.adapter_perfdata` / `NTSTATUS` = **0x00000000** |  |
| 5 | Vulkan 1.4; live RTX 5090 enumeration (`physical_devices = 1`) (README.md:24,102,206; PARITY_AND_UNLOCKS.md:80) | MEASURED | `vulkan.api_version` / `api_version` = **1.4.357**<br>`vulkan.physical_device` / `physical_device_count` = **1**<br>`vulkan.physical_device` / `name` = **NVIDIA GeForce RTX 5090**<br>`vulkan.create_device` / `vkCreateDevice` = **0**<br>`vulkan.device_extensions` / `count` = **295**<br>`vulkan.compute_smoke` status = **PASS** | physical_device_count is the loader's total (all vendors); see all_devices in the JSON. |
| 6 | Vulkan `nvoglv64.dll` ICD init (PARITY_AND_UNLOCKS.md:29,43,60) | MEASURED | `vulkan.driver_properties` / `driver_name` = **NVIDIA**<br>`vulkan.driver_properties` / `driver_info` = **621.47** | The sweep records the ICD's VkPhysicalDeviceDriverProperties; it does not record the ICD DLL file name. |
| 7 | OpenGL 4.6 (WGL probe) (README.md:24,102,206; PARITY_AND_UNLOCKS.md:80) | MEASURED | `opengl.context` / `GL_VERSION` = **4.6.0 NVIDIA 621.47**<br>`opengl.context` / `GL_RENDERER` = **NVIDIA GeForce RTX 5090/PCIe/SSE2**<br>`opengl.core_profile_context` / `core_version_requested` = **4.6**<br>`opengl.fbo_smoke` status = **PASS** |  |
| 8 | D3D12 3D graphics / D3D12 games (Cyberpunk 2077, Black Myth: Wukong, Togges) and their FPS figures (README.md:24,34-48,130,178; PARITY_AND_UNLOCKS.md:80) | PARTIAL | `d3d12.create_device` / `created_at_feature_level` = **12_2**<br>`d3d12.max_feature_level` / `max_feature_level` = **12_2**<br>`d3d12.shader_model` / `highest_shader_model` = **6.8**<br>`d3d12.dxr_tier` / `meaning` = **TIER_1_2**<br>`d3d12.mesh_shader_tier` / `meaning` = **TIER_1**<br>`d3d12.vrs_tier` / `meaning` = **TIER_2**<br>`d3d12.sampler_feedback_tier` / `meaning` = **TIER_0_9**<br>`d3d12.enhanced_barriers` / `value` = **1**<br>`d3d12.gpu_upload_heaps` / `value` = **1**<br>`d3d12.tiled_resources_tier` / `value` = **4**<br>`d3d12.compute_smoke` status = **PASS** | The sweep measures device creation, feature tiers and a compute dispatch. It runs no game, renders no rasterised frame and measures no FPS; game and benchmark figures are not covered. |
| 9 | D3D11 compute + 3D graphics / D3D11 games (Untitled Goose Game, Wobbly Life) (README.md:24,130; PARITY_AND_UNLOCKS.md:80) | PARTIAL | `d3d11.create_device` / `feature_level` = **12_1**<br>`d3d11.compute_smoke` status = **PASS** | Device creation and a compute shader only; no D3D11 rasterisation and no game. |
| 10 | DXGI adapter 'RTX 5090' with `30720 MiB` (PARITY_AND_UNLOCKS.md:60) | MEASURED | `dxgi.adapter_desc` / `description` = **NVIDIA GeForce RTX 5090**<br>`dxgi.adapter_desc` / `dedicated_video_memory_mib` = **32187**<br>`dxgi.video_memory_info` / `local/budget_mib` = **31419**<br>`dxgi.video_memory_info` / `non_local/budget_mib` = **7494** |  |
| 11 | CUDA 13.5: `cuInit=0`, compute capability 12.0, 170 SMs, 32,607 MiB, PCI bus 6; context + kernel launch (README.md:24,96,129,206; PARITY_AND_UNLOCKS.md:29,43,58,80) | MEASURED | `cuda.init` / `cuInit` = **0**<br>`cuda.init` / `driver_api_version` = **13.5**<br>`cuda.device` / `name` = **NVIDIA GeForce RTX 5090**<br>`cuda.device` / `compute_capability` = **12.0**<br>`cuda.device` / `multiprocessor_count` = **170**<br>`cuda.device` / `total_memory_mib` = **32579**<br>`cuda.device` / `pci_bus_id` = **6**<br>`cuda.context` / `cuCtxCreate_v2` = **0**<br>`cuda.ptx_kernel` status = **PASS** | The PCI bus number is a property of the VM topology, not of the driver. |
| 12 | `llama.cpp` tok/s, CUDA Graphs, `strata`, ONNX Runtime CUDA EP + cuDNN 9 results (README.md:24,96,97; PARITY_AND_UNLOCKS.md:51,58) | not covered by the sweep | - | No CUDA toolkit, cuDNN, model or llama.cpp is installed by the sweep; only the driver-level CUDA API and one PTX kernel are exercised (previous row). |
| 13 | DirectML (ONNX Runtime DirectML EP on D3D12): PASS, `cos_sim = 1.00000000` (README.md:24,98,130,206; PARITY_AND_UNLOCKS.md:51,60,80) | MEASURED | `directml.inference` status = **PASS**<br>`directml.inference` / `max_abs_err_vs_cpu` = **8.940696716308594e-08**<br>`directml.inference` / `cos_sim_vs_cpu` = **1.0000001192092896**<br>`directml.inference` / `avg_ms_over_20_runs` = **0.184**<br>`directml.runtime` / `onnxruntime_version` = **1.24.4** | A different, much smaller model than the one behind the documents' 31.59 ms / 31.66 ms figures, so the timings are not comparable; only 'an inference runs on the NVIDIA adapter and matches CPU' is the same capability. |
| 14 | Inbox Windows ML (`Windows.AI.MachineLearning.dll`) inference (README.md:99; PARITY_AND_UNLOCKS.md:51,60) | not covered by the sweep | - | The sweep has no WinRT Windows.AI.MachineLearning test. |
| 15 | Hardware NVDEC H.264 / HEVC / AV1; `nvcuvid.dll` capability probe: `2x NVDEC`, up to `8192x8192` (README.md:24,100,206) | MEASURED | `nvdec.cuvid_caps` / `num_nvdecs_max` = **2**<br>`nvdec.cuvid_caps` / `caps/H264_420_8bit` = **{"supported": 1, "num_nvdecs": 2, "max_width": 8192, "max_height": 8192, "max_mb_count": 262144, "min_width": 48, "min_height": 64, "output_format_mask": "0x...**<br>`nvdec.cuvid_caps` / `caps/HEVC_420_8bit` = **{"supported": 1, "num_nvdecs": 2, "max_width": 8192, "max_height": 8192, "max_mb_count": 262144, "min_width": 144, "min_height": 144, "output_format_mask": "...**<br>`nvdec.cuvid_caps` / `caps/AV1_420_8bit` = **{"supported": 1, "num_nvdecs": 2, "max_width": 8192, "max_height": 8192, "max_mb_count": 262144, "min_width": 128, "min_height": 128, "output_format_mask": "...**<br>`nvdec.cuda.h264` status = **PASS**<br>`nvdec.cuda.hevc` status = **PASS**<br>`nvdec.cuda.av1` status = **PASS**<br>`nvdec.d3d11va.h264` status = **PASS**<br>`nvdec.d3d11va.hevc` status = **PASS**<br>`nvdec.d3d11va.av1` status = **PASS**<br>`nvdec.d3d12va.h264` status = **PASS**<br>`nvdec.d3d12va.hevc` status = **PASS**<br>`nvdec.d3d12va.av1` status = **PASS**<br>`video.d3d11_decoder_profiles` / `count` = **30**<br>`video.d3d12_decode_profiles` / `count` = **23** |  |
| 16 | Unlimited / unlocked concurrent NVENC sessions (`10 / 10`), no consumer GeForce session cap, `NVENC_SESSIONS_UNLIMITED = 0xFFFF` (README.md:24,101,118,206; PARITY_AND_UNLOCKS.md:42,74,81) | MEASURED | `nvenc.session_limit` / `max_concurrent_sessions` = **12**<br>`nvenc.session_limit` / `refused_at_session` = **None**<br>`nvenc.session_limit` / `max_tested` = **12**<br>`nvenc.session_limit` / `limit_hit` = **False**<br>`nvenc.h264` status = **PASS**<br>`nvenc.hevc` status = **PASS**<br>`nvenc.av1` status = **PASS**<br>`nvenc.api_version` / `max_supported_version` = **13.1** | Ramp of concurrent 1280x720 H.264 sessions through ffmpeg, ceiling 12. The documents' test used nvEncodeAPI64.dll directly and stopped at 10. |
| 17 | Full encoder telemetry (no brand-based telemetry throttling) (PARITY_AND_UNLOCKS.md:74) | PARTIAL | `nvml.encoder` status = **PASS**<br>`nvml.encoder` / `encoder_stats` = **{"session_count": 0, "average_fps": 0, "average_latency_us": 0}**<br>`nvenc.session_limit` / `nvidia_smi_at_peak(sessionCount, averageFps, utilization.encoder)` = **12, 30, 7** | The sweep reads the NVML encoder getters and the nvidia-smi session count while sessions are open; it does not define what 'full' telemetry is. |
| 18 | `nvidia-smi` / `nvidia-smi -q` with `rc = 0` and `0 ERR!`; unrestricted NVML telemetry (README.md:24,103,120,206; PARITY_AND_UNLOCKS.md:29,43,57,80) | MEASURED | `nvidia_smi.summary` / `rc` = **0**<br>`nvidia_smi.summary` / `ERR_cells` = **0**<br>`nvidia_smi.query_full` / `rc` = **0**<br>`nvidia_smi.query_full` / `ERR_cells` = **0**<br>`nvidia_smi.query_full` / `NA_cells` = **99**<br>`nvidia_smi.query_gpu_csv` / `fields_reporting_NA` = **[]**<br>`nvml.init` / `nvml_version` = **13.621.47** |  |
| 19 | nvidia-smi values: GPU temp, `T.Limit`, power `41-43W / 575W`, `P0`, VRAM `0MiB / 32607MiB`, UUID, part number, GSP firmware version (PARITY_AND_UNLOCKS.md:29,57) | MEASURED | `nvml.temperature` / `gpu_temp_c` = **32**<br>`nvml.power_draw` / `power_draw_w` = **3.74**<br>`nvml.power_limits` / `limit_w` = **575.0**<br>`nvml.power_limits` / `default_limit_w` = **575.0**<br>`nvml.power_limits` / `min_limit_w` = **400.0**<br>`nvml.power_limits` / `max_limit_w` = **600.0**<br>`nvml.pstate` / `performance_state` = **P8**<br>`nvml.memory` / `total_mib` = **32607**<br>`nvml.memory` / `used_mib` = **660**<br>`nvml.identity` / `uuid` = **GPU-<redacted>**<br>`nvml.identity` / `board_part_number` = ****<br>`nvidia_smi.query_full` / `fields/GSP Firmware Version` = **N/A**<br>`nvidia_smi.query_full` / `fields/Temperature / GPU Current T.Limit Temp` = **58 C** | Temperature, power draw and memory use are instantaneous readings taken during the sweep. |
| 20 | nvidia-smi Bus-Id; clock fields (README.md:103; PARITY_AND_UNLOCKS.md:57) | MEASURED | `nvml.pci_info` / `bus_id` = **00000000:06:00.0**<br>`nvml.clocks` / `current_graphics_mhz` = **195**<br>`nvml.clocks` / `current_mem_mhz` = **405**<br>`nvml.clocks` / `max_graphics_mhz` = **3090**<br>`nvml.clocks` / `max_mem_mhz` = **14001**<br>`nvapi.all_clock_frequencies` / `current_khz` = **{"GRAPHICS": 195000, "MEMORY": 405000, "VIDEO": 600000}** | Clock readings are instantaneous. The bus id depends on the VM topology. |
| 21 | NVAPI controls / telemetry, clocks and power (README.md:128; PARITY_AND_UNLOCKS.md:43) | MEASURED | `nvapi.initialize` status = **PASS**<br>`nvapi.interface_version` / `interface_version` = **NVidia Complete Version 1.10**<br>`nvapi.full_name` / `full_name` = **NVIDIA GeForce RTX 5090**<br>`nvapi.thermal_settings` status = **PASS**<br>`nvapi.all_clock_frequencies` status = **PASS**<br>`nvapi.pstates20` status = **PASS**<br>`nvapi.power_policies_topology` status = **PASS** | Read-only NVAPI getters only. |
| 22 | VFIO / virtualization restrictions removed (no Error 43 / hypervisor throttling); no vGPU / hypervisor CPUID penalties or GRID timers (README.md:119; PARITY_AND_UNLOCKS.md:73) | PARTIAL | `nvidia_smi.summary` / `rc` = **0**<br>`nvidia_smi.query_full` / `fields/GPU Virtualization Mode / Virtualization Mode` = **Pass-Through**<br>`cuda.ptx_kernel` status = **PASS** | The sweep ran inside a VM (a VirtIO display adapter is listed in header.win32_video_controllers) and the measured driver was loaded and working there. There is no dedicated test for hypervisor gating, throttling timers or vGPU licensing. |
| 23 | PCIe P2P / BAR1 P2P without brand gating; Resizable BAR1 (README.md:120; PARITY_AND_UNLOCKS.md:70,71) | not covered by the sweep | - | No P2P or BAR-size test in the sweep. |
| 24 | TCC / Datacenter mode (README.md:120) | PARTIAL | `cuda.device` / `tcc_driver` = **0**<br>`nvidia_smi.query_full` / `fields/Driver Model / Current` = **WDDM** | Only the current driver model is read; switching models is a driver-state change the sweep must not make. |
| 25 | Blackwell video engine classes `NVDEC` / `NVENC` / `OFA` / `NVJPG` advertised (PARITY_AND_UNLOCKS.md:42,81) | PARTIAL | `nvdec.cuvid_caps` status = **PASS**<br>`nvenc.h264` status = **PASS**<br>`vulkan.ext.nv_optical_flow` status = **PASS**<br>`nvdec.cuvid_caps` / `caps/JPEG_420_8bit` = **{"supported": 1, "num_nvdecs": 1, "max_width": 32768, "max_height": 16384, "max_mb_count": 67108864, "min_width": 64, "min_height": 64, "output_format_mask":...** | NVDEC and NVENC are exercised. For OFA only the Vulkan VK_NV_optical_flow extension's presence is read, and for JPEG only the cuvid capability answer; RM engine-class lists are not queried. |
| 26 | No workstation / perf-mode brand downgrades; opt-in memory / clock tuning (PARITY_AND_UNLOCKS.md:75,76) | not covered by the sweep | - | Tuning needs set-type calls, which the sweep never makes. Related read-only data: `nvapi.pstates20` (editable flags and delta ranges as reported). |
| 27 | Windows desktop output: VidPn, multi-monitor, DP/HDMI/eDP, HDR, VRR/G-Sync, MPO3, HDCP, DP-AUX/EDID (README.md:131,179,192; PARITY_AND_UNLOCKS.md:42,59) | NOT TESTABLE HERE | `display.hdr_output` status = **NOT TESTABLE HERE**<br>`display.vrr_gsync` status = **NOT TESTABLE HERE**<br>`display.physical_scanout_mpo` status = **NOT TESTABLE HERE**<br>`display.hdcp` status = **NOT TESTABLE HERE**<br>`display.multi_monitor` status = **NOT TESTABLE HERE**<br>`display.attached_outputs` / `desktop_display_devices` = **[{"device": "\\\\.\\DISPLAY5", "adapter_string": "Virtual Display Driver", "monitor_string": "Generic PnP Monitor", "primary": true}]** | The only desktop display enumerated is on the adapter named in the evidence (a virtual display driver); the sweep has no physical-sink tests. |
| 28 | DLSS / NGX, OpenCL, D3D12 video encode, Vulkan ray tracing / video extensions ((not claimed in either document)) | MEASURED (no claim to compare) | `ngx.d3d12_init` status = **PASS**<br>`ngx.dlss_super_resolution` status = **PASS**<br>`opencl.device` / `device_version` = **OpenCL 3.0 CUDA**<br>`opencl.kernel_smoke` status = **PASS**<br>`video.d3d12_encoder_codecs` status = **PASS**<br>`vulkan.ext.ray_tracing` status = **PASS**<br>`vulkan.ext.video_decode` status = **PASS**<br>`vulkan.ext.video_encode` status = **PASS** | Listed so the same rows exist when the sweep is run on another driver. |
| 29 | Kernel hygiene gate, pure `#![no_std]` Rust, import/stack/SIMD properties of `nvdriver_wddm.sys` (README.md:104,112-114; PARITY_AND_UNLOCKS.md:39) | not covered by the sweep | - | Build properties of a driver binary, not runtime capabilities; outside the sweep. |

