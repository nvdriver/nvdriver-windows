# Capability sweep: driver 20.0.16.2534

- GPU (Win32_VideoController): **NVIDIA GeForce RTX 5090 (nvdriver-windows)**, driver version **20.0.16.2534**
- Run date (UTC): 2026-12-24T01:27:09Z; OS build 10.0.26300; Python 3.14.7
- Source of every value below: `nvdriver_2534.json` (`capabilities[].evidence`). Nothing here is from documentation or memory.
- Status meaning: PASS = the call/workload succeeded and its self-check held; FAIL = error code or wrong result (code in evidence); NOT TESTABLE HERE = this machine cannot exercise it (reason given).

## Summary

| Group | PASS | FAIL | NOT TESTABLE HERE | seconds |
|---|---:|---:|---:|---:|
| display | 6 | 1 | 11 | 0.1 |
| nvml | 20 | 3 | 0 | 2.2 |
| nvapi | 3 | 1 | 0 | 0.1 |
| vulkan | 18 | 1 | 0 | 0.2 |
| d3d12 | 16 | 0 | 0 | 0.4 |
| d3d11 | 3 | 0 | 0 | 0.2 |
| opengl | 3 | 1 | 0 | 0.2 |
| opencl | 3 | 1 | 0 |  |
| cuda | 2 | 4 | 0 |  |
| directml | 3 | 0 | 0 | 1.1 |
| ngx | 3 | 5 | 0 | 6.2 |
| video_decode | 3 | 12 | 0 |  |
| nvenc | 2 | 7 | 0 |  |
| **total** | **85** | **36** | **11** | |

## Group: display

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `wddm.open_adapter` | PASS | D3DKMTOpenAdapterFromLuid=0x00000000 |  |
| `wddm.driver_model_version` | PASS | NTSTATUS=0x00000000; KMT_DRIVERVERSION_raw=2600; wddm_version=2.6 |  |
| `wddm.adapter_type` | PASS | NTSTATUS=0x00000000; raw=0x0000031B |  |
| `wddm.hardware_scheduling_caps` | FAIL | NTSTATUS=0x00000000; raw=0x00000000; HwSchSupported=0; HwSchEnabled=0; HwSchEnabledByDefault=0; IndependentVidPnVSyncControl=0 | HwSchSupported = 0 |
| `wddm.adapter_perfdata` | PASS | NTSTATUS=0x00000000; PhysicalAdapterIndex=0; MemoryFrequency=0; MaxMemoryFrequency=0; MaxMemoryFrequencyOC=0; MemoryBandwidth=0; PCIEBandwidth=0; FanRPM=0; Power=0; Temperature=326; PowerStateOverride=0; temperature_c=32.6; pow... |  |
| `display.attached_outputs` | PASS | nvidia_adapter_dxgi_output_count=1 | 1 desktop display device(s); DXGI outputs enumerated on the NVIDIA adapter: 1 |
| `display.hdr_output` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDR10 / scRGB output (HDR metadata to a sink) needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.vrr_gsync` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | VRR / G-SYNC / G-SYNC Compatible needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.dsc` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | Display Stream Compression needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.dp_mst` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | DisplayPort MST topologies needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.hdmi21_frl` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDMI 2.1 FRL link training / 4K120, 8K60 modes needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.physical_scanout_mpo` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | scanout and multi-plane overlays on a physical NVIDIA head needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.deep_color_scanout` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | 10-bit / 12-bit per component scanout needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.hdmi_dp_audio` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | audio over HDMI / DisplayPort needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.hdcp` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDCP 1.4 / 2.3 link protection needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.multi_monitor` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | multi-monitor modesetting / hot-plug on NVIDIA heads needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.edid_dpaux` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | EDID / DP-AUX / DDC reads from a real monitor needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY2 on adapter 'Virtual Display Driver'. The sweep has no test for this feature and changes no display settings. |
| `display.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.1; records_written=17 | group subprocess completed |

## Group: nvml

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvidia_smi.summary` | PASS | rc=0; ERR_cells=0 |  |
| `nvidia_smi.query_full` | PASS | rc=0; ERR_cells=0; NA_cells=94; line_count=265 |  |
| `nvidia_smi.query_gpu_csv` | PASS |  |  |
| `nvml.init` | PASS | nvmlInit_v2=0; nvmlSystemGetDriverVersion=0; driver_version=621.47; nvmlSystemGetNVMLVersion=0; nvml_version=13.621.47; nvmlDeviceGetCount_v2=0; device_count=1; nvmlDeviceGetHandleByIndex_v2=0 |  |
| `nvml.name` | PASS | name=NVIDIA GeForce RTX 5090 |  |
| `nvml.identity` | PASS | uuid=GPU-<redacted>; vbios_version=98.02.2E.00.01; board_part_number=; serial=0; architecture_enum=10 |  |
| `nvml.pci_info` | PASS | bus_id=00000000:06:00.0; domain=0; bus=6; device=0; pci_device_id=0x2B8510DE; pci_subsystem_id=0x176119DA; link_gen_current=5; link_gen_max=5; link_width_current=16; link_width_max=16 |  |
| `nvml.temperature` | PASS | gpu_temp_c=32 |  |
| `nvml.temperature_thresholds` | PASS | shutdown_c=96; slowdown_c=93; gpu_max_c=90 |  |
| `nvml.temperature_thresholds_memory_acoustic` | FAIL |  | non-zero NVML return: threshold_mem_max=3 (Not Supported), threshold_acoustic_min=3 (Not Supported), threshold_acoustic_curr=3 (Not Supported), threshold_acoustic_max=3 (Not Supported) |
| `nvml.power_draw` | PASS | power_draw_mw=12197; power_draw_w=12.2 |  |
| `nvml.power_limits` | PASS | limit_mw=575000; default_limit_mw=575000; enforced_limit_mw=575000; min_limit_mw=400000; max_limit_mw=600000; limit_w=575.0; default_limit_w=575.0; enforced_limit_w=575.0; min_limit_w=400.0; max_limit_w=600.0 |  |
| `nvml.total_energy` | PASS | total_energy_mj=4767289 |  |
| `nvml.clocks` | PASS | current_graphics_mhz=2407; max_graphics_mhz=0; current_sm_mhz=2407; max_sm_mhz=0; current_mem_mhz=14001; max_mem_mhz=0; current_video_mhz=1950; max_video_mhz=0 |  |
| `nvml.pstate` | PASS | performance_state=P8; raw=8 |  |
| `nvml.fan` | PASS | num_fans=3; fan_speed_percent=0 |  |
| `nvml.memory` | PASS | total_mib=32607; free_mib=32187; used_mib=420 |  |
| `nvml.utilization` | PASS | gpu_percent=0; memory_percent=1 |  |
| `nvml.encoder` | FAIL | encoder_utilization_percent=0; sampling_period_us=200000; encoder_capacity_h264_percent=100; encoder_capacity_hevc_percent=100; encoder_capacity_av1_percent=100; encoder_sessions_count=0 | non-zero NVML return: nvmlDeviceGetEncoderSessions=3 (Not Supported) |
| `nvml.decoder` | PASS | decoder_utilization_percent=0; sampling_period_us=200000 |  |
| `nvml.process_lists` | FAIL | nvmlDeviceGetComputeRunningProcesses_v3_count_reported=0; nvmlDeviceGetComputeRunningProcesses_v3_raw_rc=3; nvmlDeviceGetGraphicsRunningProcesses_v3_count_reported=0; nvmlDeviceGetGraphicsRunningProcesses_v3_raw_rc=3 | non-zero NVML return: nvmlDeviceGetComputeRunningProcesses_v3=3 (Not Supported), nvmlDeviceGetGraphicsRunningProcesses_v3=3 (Not Supported) |
| `nvml.shutdown` | PASS | nvmlShutdown=0 |  |
| `nvml.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=2.2; records_written=22 | group subprocess completed |

## Group: nvapi

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvapi.initialize` | PASS | NvAPI_Initialize=0 (NVAPI_OK) |  |
| `nvapi.interface_version` | PASS | NvAPI_GetInterfaceVersionString=0 (NVAPI_OK); interface_version=NVidia Complete Version 1.10; NvAPI_SYS_GetDriverAndBranchVersion=0 (NVAPI_OK); driver_version=62147; build_branch=r621_44 |  |
| `nvapi.enum_physical_gpus` | FAIL | NvAPI_EnumPhysicalGPUs=0 (NVAPI_OK); gpu_count=0 | NvAPI_EnumPhysicalGPUs = 0 (NVAPI_OK), count 0 |
| `nvapi.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.1; records_written=3 | group subprocess completed |

## Group: vulkan

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `vulkan.loader` | PASS | vkEnumerateInstanceVersion=0; instance_api_version=1.4.357 |  |
| `vulkan.instance` | PASS | vkCreateInstance=0; requested_api_version=1.4.0 |  |
| `vulkan.physical_device` | PASS | vkEnumeratePhysicalDevices=0; physical_device_count=1; name=NVIDIA GeForce RTX 5090; vendor_id=0x10DE; device_id=0x2B85; device_type=2; api_version=1.4.357; driver_version_raw=0x9B4BC000; driver_version_nvidia_decoding=621.47.0.0 |  |
| `vulkan.api_version` | PASS | api_version=1.4.357; major=1; minor=4; patch=357 | physical-device apiVersion 1.4.357 |
| `vulkan.driver_properties` | PASS | driver_id=4; driver_name=NVIDIA; driver_info=621.47; conformance_version=1.4.3.3 |  |
| `vulkan.device_extensions` | PASS | vkEnumerateDeviceExtensionProperties=0; count=293 |  |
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
| `vulkan.create_device` | FAIL | vkCreateDevice=-3; queue_family_index=0 | vkCreateDevice VkResult -3 |
| `vulkan.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=18 | group subprocess completed |

## Group: d3d12

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `dxgi.adapter_desc` | PASS | description=NVIDIA GeForce RTX 5090 (nvdriver-windows); vendor_id=0x10DE; device_id=0x2B85; subsys_id=0x176119DA; revision=161; dedicated_video_memory=32212254720; dedicated_system_memory=0; shared_system_memory=8554504192; ded... |  |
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
| `d3d12.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.4; records_written=15 | group subprocess completed |

## Group: d3d11

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `d3d11.create_device` | PASS | adapter=NVIDIA GeForce RTX 5090 (nvdriver-windows); feature_level=12_1; feature_level_raw=0xC100 |  |
| `d3d11.compute_smoke` | PASS | GetDeviceRemovedReason=0x00000000; elements=1024; mismatches=0 | cs_5_0 compute shader wrote 1024 uints, staging readback identical |
| `d3d11.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=2 | group subprocess completed |

## Group: opengl

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `opengl.context` | PASS | RegisterClassW=49709; CreateWindowExW=True; ChoosePixelFormat=11; GL_VENDOR=NVIDIA Corporation; GL_RENDERER=NVIDIA GeForce RTX 5090/PCIe/SSE2; GL_VERSION=4.6.0 NVIDIA 621.47; GL_SHADING_LANGUAGE_VERSION=4.60 NVIDIA | 4.6.0 NVIDIA 621.47 / NVIDIA GeForce RTX 5090/PCIe/SSE2 |
| `opengl.core_profile_context` | PASS | core_version_requested=4.6; GL_VERSION=4.6.0 NVIDIA 621.47; GL_RENDERER=NVIDIA GeForce RTX 5090/PCIe/SSE2; GL_NUM_EXTENSIONS=404; GL_MAJOR_VERSION=4; GL_MINOR_VERSION=6 |  |
| `opengl.fbo_smoke` | FAIL | framebuffer_status=0x8CDD | exception: RuntimeError: framebuffer incomplete 0x8CDD |
| `opengl.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=3 | group subprocess completed |

## Group: opencl

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `opencl.platforms` | PASS | clGetPlatformIDs=0; platform_count=1; nvidia_platform_name=NVIDIA CUDA; nvidia_platform_vendor=NVIDIA Corporation; nvidia_platform_version=OpenCL 3.0 CUDA 13.5.78 |  |
| `opencl.device` | PASS | clGetDeviceIDs=0; gpu_device_count=1; name=NVIDIA GeForce RTX 5090; vendor=NVIDIA Corporation; driver_version=621.47; device_version=OpenCL 3.0 CUDA; opencl_c_version=OpenCL C 1.2 ; global_mem_size=34190917632; max_compute_unit... |  |
| `opencl.kernel_smoke` | FAIL |  | exception: OSError: exception: access violation reading 0x0000000000000070 |
| `opencl.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=40.9; records_written=3 | group subprocess completed (first full run 17:13; exit code not kept, 3 PASS 1 FAIL printed by the orchestrator; 40.9 s against 0.2 s on stock) |

## Group: cuda

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `cuda.init` | PASS | cuInit=0; cuDriverGetVersion=0; driver_api_version_raw=13050; driver_api_version=13.5 |  |
| `cuda.device` | PASS | cuDeviceGetCount=0; device_count=1; cuDeviceGet=0; cuDeviceGetName=0; name=NVIDIA GeForce RTX 5090; cuDeviceTotalMem_v2=0; total_memory=34190917632; total_memory_mib=32607; compute_capability_major=12; compute_capability_minor=... |  |
| `cuda.context` | FAIL | HwHung=node 0 context of the CUDA process, fence 0x3e5 submitted / 0x3e4 done; USERD=GP_GET 0, GP_PUT 3 (channel never fetched); bugcheck=0x116; runs=2 | guest bugcheck 0x116 VIDEO_TDR_FAILURE (nvdriver_wddm.sys) during cuCtxCreate_v2; reproduced 2 of 2 (2026-12-23 17:14 and 17:21 local, minidumps 122326-7078-01.dmp and 122326-6187-01.dmp) |
| `cuda.ptx_kernel` | FAIL |  | not reached: the guest bugchecked in the first context test (see the first FAIL record of this group) |
| `cuda.context_destroy` | FAIL |  | not reached: the guest bugchecked in the first context test (see the first FAIL record of this group) |
| `cuda.__process__` | FAIL | records_written=2; guest_bugcheck=0x116 | group subprocess did not finish: guest bugcheck 0x116 VIDEO_TDR_FAILURE (nvdriver_wddm.sys) during cuCtxCreate_v2; reproduced 2 of 2 (2026-12-23 17:14 and 17:21 local, minidumps 122326-7078-01.dmp and 122326-6187-01.dmp) |

## Group: directml

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `directml.runtime` | PASS | package_dir_present=True; onnxruntime_version=1.24.4; numpy_version=2.5.5; bundled_DirectML_dll=True |  |
| `directml.inference` | PASS | dxgi_adapter_index=0; adapter=NVIDIA GeForce RTX 5090 (nvdriver-windows); avg_ms_over_20_runs=0.288; max_abs_err_vs_cpu=8.940696716308594e-08; cos_sim_vs_cpu=1.0000001192092896; cpu_fallback_disabled=True | Conv/Relu/GlobalAveragePool/Flatten/MatMul ran on DirectML (CPU fallback disabled), max_abs_err=8.94e-08 |
| `directml.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=1.1; records_written=2 | group subprocess completed |

## Group: ngx

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `ngx.core_dll` | PASS | file_version=32.0.16.2147; bytes=1438952 |  |
| `ngx.dlss_feature_dll_search` | PASS | search_complete=True; seconds=5.7; found_count=18 |  |
| `ngx.d3d12_init` | FAIL | abi_source=INFERRED (see header of helpers\g_ngx.py); not taken from the NGX SDK | NVSDK_NGX_D3D12_Init_Ext = 0xBAD00001 (Fail_FeatureNotSupported) |
| `ngx.dlss_super_resolution` | FAIL |  | NGX did not initialise (see ngx.core_dll / ngx.d3d12_init) |
| `ngx.dlss_frame_generation` | FAIL |  | NGX did not initialise (see ngx.core_dll / ngx.d3d12_init) |
| `ngx.dlss_ray_reconstruction` | FAIL |  | NGX did not initialise (see ngx.core_dll / ngx.d3d12_init) |
| `ngx.shutdown` | FAIL | abi_source=INFERRED; NVSDK_NGX_D3D12_Shutdown=0xBAD00007 (Fail_NotInitialized) | 0xBAD00007 (Fail_NotInitialized) |
| `ngx.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=6.2; records_written=7 | group subprocess completed |

## Group: video_decode

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvdec.cuvid_caps` | FAIL |  | exception: RuntimeError: NOT RUN on nvdriver 2534: cuCtxCreate_v2 bugchecks the guest (0x116), see cuda.context |
| `nvdec.sample_clips` | PASS |  | software-encoded (CPU) 60-frame 1280x720 4:2:0 8-bit clips, independent of NVENC |
| `nvdec.cuda.h264` | FAIL | path=NVDEC through CUDA (cuvid/nvdec hwaccel) | NOT RUN on nvdriver 2534: ffmpeg -hwaccel cuda creates a CUDA context, which bugchecks the guest (0x116), see cuda.context |
| `nvdec.d3d11va.h264` | FAIL | path=D3D11 video decode (DXVA2 on D3D11); software_decode_md5=d7daea6d94e985673934f7dd1a21a2c9; ffmpeg_rc=4294967256 | ffmpeg exited 4294967256: [vost#0:0/rawvideo @ 0000020b3a302300] Terminating thread with error: Invalid argument \| [out#0/md5 @ 0000020b384ce100] Nothing was written into output file, because at least one of its streams received no packets. |
| `nvdec.d3d12va.h264` | FAIL | path=D3D12 video decode; software_decode_md5=d7daea6d94e985673934f7dd1a21a2c9; ffmpeg_rc=4294967274 | ffmpeg exited 4294967274: Error opening output file -. \| Error opening output files: Invalid argument |
| `nvdec.cuda.hevc` | FAIL | path=NVDEC through CUDA (cuvid/nvdec hwaccel) | NOT RUN on nvdriver 2534: ffmpeg -hwaccel cuda creates a CUDA context, which bugchecks the guest (0x116), see cuda.context |
| `nvdec.d3d11va.hevc` | FAIL | path=D3D11 video decode (DXVA2 on D3D11); software_decode_md5=ac5a415609e27f8c3ee3a8caa377326a; ffmpeg_rc=4294967256 | ffmpeg exited 4294967256: [vf#0:0 @ 000001cd4003a340] Terminating thread with error: Function not implemented \| [out#0/md5 @ 000001cd3ffbf3c0] Nothing was written into output file, because at least one of its streams received no packets. |
| `nvdec.d3d12va.hevc` | FAIL | path=D3D12 video decode; software_decode_md5=ac5a415609e27f8c3ee3a8caa377326a; ffmpeg_rc=4294967274 | ffmpeg exited 4294967274: Error opening output file -. \| Error opening output files: Invalid argument |
| `nvdec.cuda.av1` | FAIL | path=NVDEC through CUDA (cuvid/nvdec hwaccel) | NOT RUN on nvdriver 2534: ffmpeg -hwaccel cuda creates a CUDA context, which bugchecks the guest (0x116), see cuda.context |
| `nvdec.d3d11va.av1` | FAIL | path=D3D11 video decode (DXVA2 on D3D11); software_decode_md5=51e3298844633366ebf5eda8dcc6101b; ffmpeg_rc=69 | ffmpeg exited 69: [vost#0:0/rawvideo @ 0000015418682d00] Terminating thread with error: Invalid argument \| [out#0/md5 @ 000001541862f400] Nothing was written into output file, because at least one of its streams received no packets. |
| `nvdec.d3d12va.av1` | FAIL | path=D3D12 video decode; software_decode_md5=51e3298844633366ebf5eda8dcc6101b; ffmpeg_rc=4294967274 | ffmpeg exited 4294967274: Error opening output file -. \| Error opening output files: Invalid argument |
| `video.d3d11_decoder_profiles` | PASS | D3D11CreateDevice(VIDEO_SUPPORT)=0x00000000; QueryInterface_ID3D11VideoDevice=0x00000000; count=27 |  |
| `video.d3d12_decode_profiles` | FAIL | QueryInterface_ID3D12VideoDevice=0x80004002 | ID3D12VideoDevice not available |
| `video.d3d12_encoder_codecs` | FAIL |  | exception: RuntimeError: ID3D12VideoDevice not available |
| `video_decode.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; records_written=14 | derived run (a3/nvdec_nocuda.py): the three CUDA-context tests were NOT RUN because cuCtxCreate_v2 bugchecks the guest; all other tests ran unchanged |

## Group: nvenc

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvenc.api_version` | PASS | NvEncodeAPIGetMaxSupportedVersion=0; max_supported_version_raw=0x00D1; max_supported_version=13.1 |  |
| `nvenc.ffmpeg_tool` | PASS | path_relative=tools\ffmpeg\ffmpeg-9.1-essentials_build\bin\ffmpeg.exe |  |
| `nvenc.h264` | FAIL | bugcheck=0x116; runs=1 | guest bugcheck 0x116 VIDEO_TDR_FAILURE (nvdriver_wddm.sys) in the first ffmpeg h264_nvenc encode (it opens a CUDA context); one run, 2026-12-23 17:30 local, minidump 122326-5500-01.dmp; same klog signature as the cuda group (HwHung node 0 fence 0x441 submitted / 0x440 done, RstTmoWhy 2 -> ResetFromTimeout C0000001) |
| `nvenc.hevc` | FAIL |  | not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group) |
| `nvenc.hevc_main10` | FAIL |  | not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group) |
| `nvenc.av1` | FAIL |  | not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group) |
| `nvenc.av1_10bit` | FAIL |  | not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group) |
| `nvenc.session_limit` | FAIL |  | not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group) |
| `nvenc.__process__` | FAIL | records_written=2; guest_bugcheck=0x116 | group subprocess did not finish: guest bugcheck 0x116 VIDEO_TDR_FAILURE (nvdriver_wddm.sys) in the first ffmpeg h264_nvenc encode (it opens a CUDA context); one run, 2026-12-23 17:30 local, minidump 122326-5500-01.dmp; same klog signature as the cuda group (HwHung node 0 fence 0x441 submitted / 0x440 done, RstTmoWhy 2 -> ResetFromTimeout C0000001) |

## README / PARITY_AND_UNLOCKS claims vs what this driver shows

Each row is a capability or unlock statement made in the nvdriver-windows `README.md` or `docs/PARITY_AND_UNLOCKS.md` (read-only inputs; line numbers refer to those files at repository commit 15af8af). The sweep says nothing about nvdriver's behaviour: the right-hand columns only report what the driver measured in this JSON shows for the same capability. Coverage is MEASURED (a sweep test exercises that capability directly), PARTIAL (the sweep measures a narrower thing than the claim; the note says what is missing) or `not covered by the sweep`.

Driver measured in this file: **20.0.16.2534**. The column "measured here" is only about that driver.

| # | Claim (source) | Coverage | Measured here (JSON key = value) | Note |
|---:|---|---|---|---|
| 1 | WDDM 3.3 kernel-mode miniport (README.md:21,23,116,128) | MEASURED | `wddm.driver_model_version` / `wddm_version` = **2.6**<br>`wddm.driver_model_version` / `KMT_DRIVERVERSION_raw` = **2600** | WDDM driver-model version the installed driver reports through D3DKMTQueryAdapterInfo(KMTQAITYPE_DRIVERVERSION). |
| 2 | WDDM 2.4 miniport (`0x9006`/`0x2400`), Wave 16 status rows (PARITY_AND_UNLOCKS.md:29,40,44,55,59) | MEASURED | `wddm.driver_model_version` / `wddm_version` = **2.6** | Same measurement as the row above; the two documents state different WDDM versions. |
| 3 | HAGS (hardware-accelerated GPU scheduling) in the miniport (README.md:192) | MEASURED | `wddm.hardware_scheduling_caps` / `HwSchSupported` = **0**<br>`wddm.hardware_scheduling_caps` / `HwSchEnabled` = **0** | KMTQAITYPE_WDDM_2_7_CAPS bits. |
| 4 | `DXGKQAITYPE_ADAPTERPERFDATA` live temperature (PARITY_AND_UNLOCKS.md:44,55) | MEASURED | `wddm.adapter_perfdata` / `temperature_c` = **32.6**<br>`wddm.adapter_perfdata` / `NTSTATUS` = **0x00000000** |  |
| 5 | Vulkan 1.4; live RTX 5090 enumeration (`physical_devices = 1`) (README.md:24,102,206; PARITY_AND_UNLOCKS.md:80) | MEASURED | `vulkan.api_version` / `api_version` = **1.4.357**<br>`vulkan.physical_device` / `physical_device_count` = **1**<br>`vulkan.physical_device` / `name` = **NVIDIA GeForce RTX 5090**<br>`vulkan.create_device` / `vkCreateDevice` = **-3**<br>`vulkan.device_extensions` / `count` = **293**<br>`vulkan.compute_smoke` status = **(capability id vulkan.compute_smoke not in this JSON)** | physical_device_count is the loader's total (all vendors); see all_devices in the JSON. |
| 6 | Vulkan `nvoglv64.dll` ICD init (PARITY_AND_UNLOCKS.md:29,43,60) | MEASURED | `vulkan.driver_properties` / `driver_name` = **NVIDIA**<br>`vulkan.driver_properties` / `driver_info` = **621.47** | The sweep records the ICD's VkPhysicalDeviceDriverProperties; it does not record the ICD DLL file name. |
| 7 | OpenGL 4.6 (WGL probe) (README.md:24,102,206; PARITY_AND_UNLOCKS.md:80) | MEASURED | `opengl.context` / `GL_VERSION` = **4.6.0 NVIDIA 621.47**<br>`opengl.context` / `GL_RENDERER` = **NVIDIA GeForce RTX 5090/PCIe/SSE2**<br>`opengl.core_profile_context` / `core_version_requested` = **4.6**<br>`opengl.fbo_smoke` status = **FAIL** |  |
| 8 | D3D12 3D graphics / D3D12 games (Cyberpunk 2077, Black Myth: Wukong, Togges) and their FPS figures (README.md:24,34-48,130,178; PARITY_AND_UNLOCKS.md:80) | PARTIAL | `d3d12.create_device` / `created_at_feature_level` = **12_2**<br>`d3d12.max_feature_level` / `max_feature_level` = **12_2**<br>`d3d12.shader_model` / `highest_shader_model` = **6.8**<br>`d3d12.dxr_tier` / `meaning` = **TIER_1_2**<br>`d3d12.mesh_shader_tier` / `meaning` = **TIER_1**<br>`d3d12.vrs_tier` / `meaning` = **TIER_2**<br>`d3d12.sampler_feedback_tier` / `meaning` = **TIER_0_9**<br>`d3d12.enhanced_barriers` / `value` = **1**<br>`d3d12.gpu_upload_heaps` / `value` = **1**<br>`d3d12.tiled_resources_tier` / `value` = **4**<br>`d3d12.compute_smoke` status = **PASS** | The sweep measures device creation, feature tiers and a compute dispatch. It runs no game, renders no rasterised frame and measures no FPS; game and benchmark figures are not covered. |
| 9 | D3D11 compute + 3D graphics / D3D11 games (Untitled Goose Game, Wobbly Life) (README.md:24,130; PARITY_AND_UNLOCKS.md:80) | PARTIAL | `d3d11.create_device` / `feature_level` = **12_1**<br>`d3d11.compute_smoke` status = **PASS** | Device creation and a compute shader only; no D3D11 rasterisation and no game. |
| 10 | DXGI adapter 'RTX 5090' with `30720 MiB` (PARITY_AND_UNLOCKS.md:60) | MEASURED | `dxgi.adapter_desc` / `description` = **NVIDIA GeForce RTX 5090 (nvdriver-windows)**<br>`dxgi.adapter_desc` / `dedicated_video_memory_mib` = **30720**<br>`dxgi.video_memory_info` / `local/budget_mib` = **29952**<br>`dxgi.video_memory_info` / `non_local/budget_mib` = **7494** |  |
| 11 | CUDA 13.5: `cuInit=0`, compute capability 12.0, 170 SMs, 32,607 MiB, PCI bus 6; context + kernel launch (README.md:24,96,129,206; PARITY_AND_UNLOCKS.md:29,43,58,80) | MEASURED | `cuda.init` / `cuInit` = **0**<br>`cuda.init` / `driver_api_version` = **13.5**<br>`cuda.device` / `name` = **NVIDIA GeForce RTX 5090**<br>`cuda.device` / `compute_capability` = **12.0**<br>`cuda.device` / `multiprocessor_count` = **170**<br>`cuda.device` / `total_memory_mib` = **32607**<br>`cuda.device` / `pci_bus_id` = **6**<br>`cuda.context` / `cuCtxCreate_v2` = **(no evidence key cuCtxCreate_v2; status FAIL: guest bugcheck 0x116 VIDEO_TDR_FAILURE (nvdriver_wddm.sys) during cuCtxCreate_v2; reproduced 2 of 2 (2026-12-23 17:14 and 17:21 local, minidumps 122326-7078-01.dmp and 122326-6187-01.dmp))**<br>`cuda.ptx_kernel` status = **FAIL** | The PCI bus number is a property of the VM topology, not of the driver. |
| 12 | `llama.cpp` tok/s, CUDA Graphs, `strata`, ONNX Runtime CUDA EP + cuDNN 9 results (README.md:24,96,97; PARITY_AND_UNLOCKS.md:51,58) | not covered by the sweep | - | No CUDA toolkit, cuDNN, model or llama.cpp is installed by the sweep; only the driver-level CUDA API and one PTX kernel are exercised (previous row). |
| 13 | DirectML (ONNX Runtime DirectML EP on D3D12): PASS, `cos_sim = 1.00000000` (README.md:24,98,130,206; PARITY_AND_UNLOCKS.md:51,60,80) | MEASURED | `directml.inference` status = **PASS**<br>`directml.inference` / `max_abs_err_vs_cpu` = **8.940696716308594e-08**<br>`directml.inference` / `cos_sim_vs_cpu` = **1.0000001192092896**<br>`directml.inference` / `avg_ms_over_20_runs` = **0.288**<br>`directml.runtime` / `onnxruntime_version` = **1.24.4** | A different, much smaller model than the one behind the documents' 31.59 ms / 31.66 ms figures, so the timings are not comparable; only 'an inference runs on the NVIDIA adapter and matches CPU' is the same capability. |
| 14 | Inbox Windows ML (`Windows.AI.MachineLearning.dll`) inference (README.md:99; PARITY_AND_UNLOCKS.md:51,60) | not covered by the sweep | - | The sweep has no WinRT Windows.AI.MachineLearning test. |
| 15 | Hardware NVDEC H.264 / HEVC / AV1; `nvcuvid.dll` capability probe: `2x NVDEC`, up to `8192x8192` (README.md:24,100,206) | MEASURED | `nvdec.cuvid_caps` / `num_nvdecs_max` = **(no evidence key num_nvdecs_max; status FAIL: exception: RuntimeError: NOT RUN on nvdriver 2534: cuCtxCreate_v2 bugchecks the guest (0x116), see cuda.context)**<br>`nvdec.cuvid_caps` / `caps/H264_420_8bit` = **(no evidence key caps/H264_420_8bit; status FAIL: exception: RuntimeError: NOT RUN on nvdriver 2534: cuCtxCreate_v2 bugchecks the guest (0x116), see cuda.context)**<br>`nvdec.cuvid_caps` / `caps/HEVC_420_8bit` = **(no evidence key caps/HEVC_420_8bit; status FAIL: exception: RuntimeError: NOT RUN on nvdriver 2534: cuCtxCreate_v2 bugchecks the guest (0x116), see cuda.context)**<br>`nvdec.cuvid_caps` / `caps/AV1_420_8bit` = **(no evidence key caps/AV1_420_8bit; status FAIL: exception: RuntimeError: NOT RUN on nvdriver 2534: cuCtxCreate_v2 bugchecks the guest (0x116), see cuda.context)**<br>`nvdec.cuda.h264` status = **FAIL**<br>`nvdec.cuda.hevc` status = **FAIL**<br>`nvdec.cuda.av1` status = **FAIL**<br>`nvdec.d3d11va.h264` status = **FAIL**<br>`nvdec.d3d11va.hevc` status = **FAIL**<br>`nvdec.d3d11va.av1` status = **FAIL**<br>`nvdec.d3d12va.h264` status = **FAIL**<br>`nvdec.d3d12va.hevc` status = **FAIL**<br>`nvdec.d3d12va.av1` status = **FAIL**<br>`video.d3d11_decoder_profiles` / `count` = **27**<br>`video.d3d12_decode_profiles` / `count` = **(no evidence key count; status FAIL: ID3D12VideoDevice not available)** |  |
| 16 | Unlimited / unlocked concurrent NVENC sessions (`10 / 10`), no consumer GeForce session cap, `NVENC_SESSIONS_UNLIMITED = 0xFFFF` (README.md:24,101,118,206; PARITY_AND_UNLOCKS.md:42,74,81) | MEASURED | `nvenc.session_limit` / `max_concurrent_sessions` = **(no evidence key max_concurrent_sessions; status FAIL: not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group))**<br>`nvenc.session_limit` / `refused_at_session` = **(no evidence key refused_at_session; status FAIL: not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group))**<br>`nvenc.session_limit` / `max_tested` = **(no evidence key max_tested; status FAIL: not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group))**<br>`nvenc.session_limit` / `limit_hit` = **(no evidence key limit_hit; status FAIL: not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group))**<br>`nvenc.h264` status = **FAIL**<br>`nvenc.hevc` status = **FAIL**<br>`nvenc.av1` status = **FAIL**<br>`nvenc.api_version` / `max_supported_version` = **13.1** | Ramp of concurrent 1280x720 H.264 sessions through ffmpeg, ceiling 12. The documents' test used nvEncodeAPI64.dll directly and stopped at 10. |
| 17 | Full encoder telemetry (no brand-based telemetry throttling) (PARITY_AND_UNLOCKS.md:74) | PARTIAL | `nvml.encoder` status = **FAIL**<br>`nvml.encoder` / `encoder_stats` = **{"session_count": 0, "average_fps": 0, "average_latency_us": 0}**<br>`nvenc.session_limit` / `nvidia_smi_at_peak(sessionCount, averageFps, utilization.encoder)` = **(no evidence key nvidia_smi_at_peak(sessionCount, averageFps, utilization.encoder); status FAIL: not reached: the guest bugchecked in the first encode test (see the first FAIL record of this group))** | The sweep reads the NVML encoder getters and the nvidia-smi session count while sessions are open; it does not define what 'full' telemetry is. |
| 18 | `nvidia-smi` / `nvidia-smi -q` with `rc = 0` and `0 ERR!`; unrestricted NVML telemetry (README.md:24,103,120,206; PARITY_AND_UNLOCKS.md:29,43,57,80) | MEASURED | `nvidia_smi.summary` / `rc` = **0**<br>`nvidia_smi.summary` / `ERR_cells` = **0**<br>`nvidia_smi.query_full` / `rc` = **0**<br>`nvidia_smi.query_full` / `ERR_cells` = **0**<br>`nvidia_smi.query_full` / `NA_cells` = **94**<br>`nvidia_smi.query_gpu_csv` / `fields_reporting_NA` = **["display_active"]**<br>`nvml.init` / `nvml_version` = **13.621.47** |  |
| 19 | nvidia-smi values: GPU temp, `T.Limit`, power `41-43W / 575W`, `P0`, VRAM `0MiB / 32607MiB`, UUID, part number, GSP firmware version (PARITY_AND_UNLOCKS.md:29,57) | MEASURED | `nvml.temperature` / `gpu_temp_c` = **32**<br>`nvml.power_draw` / `power_draw_w` = **12.2**<br>`nvml.power_limits` / `limit_w` = **575.0**<br>`nvml.power_limits` / `default_limit_w` = **575.0**<br>`nvml.power_limits` / `min_limit_w` = **400.0**<br>`nvml.power_limits` / `max_limit_w` = **600.0**<br>`nvml.pstate` / `performance_state` = **P8**<br>`nvml.memory` / `total_mib` = **32607**<br>`nvml.memory` / `used_mib` = **420**<br>`nvml.identity` / `uuid` = **GPU-<redacted>**<br>`nvml.identity` / `board_part_number` = ****<br>`nvidia_smi.query_full` / `fields/GSP Firmware Version` = **620.67.01**<br>`nvidia_smi.query_full` / `fields/Temperature / GPU Current T.Limit Temp` = **57 C** | Temperature, power draw and memory use are instantaneous readings taken during the sweep. |
| 20 | nvidia-smi Bus-Id; clock fields (README.md:103; PARITY_AND_UNLOCKS.md:57) | MEASURED | `nvml.pci_info` / `bus_id` = **00000000:06:00.0**<br>`nvml.clocks` / `current_graphics_mhz` = **2407**<br>`nvml.clocks` / `current_mem_mhz` = **14001**<br>`nvml.clocks` / `max_graphics_mhz` = **0**<br>`nvml.clocks` / `max_mem_mhz` = **0**<br>`nvapi.all_clock_frequencies` / `current_khz` = **(capability id nvapi.all_clock_frequencies not in this JSON)** | Clock readings are instantaneous. The bus id depends on the VM topology. |
| 21 | NVAPI controls / telemetry, clocks and power (README.md:128; PARITY_AND_UNLOCKS.md:43) | MEASURED | `nvapi.initialize` status = **PASS**<br>`nvapi.interface_version` / `interface_version` = **NVidia Complete Version 1.10**<br>`nvapi.full_name` / `full_name` = **(capability id nvapi.full_name not in this JSON)**<br>`nvapi.thermal_settings` status = **(capability id nvapi.thermal_settings not in this JSON)**<br>`nvapi.all_clock_frequencies` status = **(capability id nvapi.all_clock_frequencies not in this JSON)**<br>`nvapi.pstates20` status = **(capability id nvapi.pstates20 not in this JSON)**<br>`nvapi.power_policies_topology` status = **(capability id nvapi.power_policies_topology not in this JSON)** | Read-only NVAPI getters only. |
| 22 | VFIO / virtualization restrictions removed (no Error 43 / hypervisor throttling); no vGPU / hypervisor CPUID penalties or GRID timers (README.md:119; PARITY_AND_UNLOCKS.md:73) | PARTIAL | `nvidia_smi.summary` / `rc` = **0**<br>`nvidia_smi.query_full` / `fields/GPU Virtualization Mode / Virtualization Mode` = **Pass-Through**<br>`cuda.ptx_kernel` status = **FAIL** | The sweep ran inside a VM (a VirtIO display adapter is listed in header.win32_video_controllers) and the measured driver was loaded and working there. There is no dedicated test for hypervisor gating, throttling timers or vGPU licensing. |
| 23 | PCIe P2P / BAR1 P2P without brand gating; Resizable BAR1 (README.md:120; PARITY_AND_UNLOCKS.md:70,71) | not covered by the sweep | - | No P2P or BAR-size test in the sweep. |
| 24 | TCC / Datacenter mode (README.md:120) | PARTIAL | `cuda.device` / `tcc_driver` = **0**<br>`nvidia_smi.query_full` / `fields/Driver Model / Current` = **WDDM** | Only the current driver model is read; switching models is a driver-state change the sweep must not make. |
| 25 | Blackwell video engine classes `NVDEC` / `NVENC` / `OFA` / `NVJPG` advertised (PARITY_AND_UNLOCKS.md:42,81) | PARTIAL | `nvdec.cuvid_caps` status = **FAIL**<br>`nvenc.h264` status = **FAIL**<br>`vulkan.ext.nv_optical_flow` status = **PASS**<br>`nvdec.cuvid_caps` / `caps/JPEG_420_8bit` = **(no evidence key caps/JPEG_420_8bit; status FAIL: exception: RuntimeError: NOT RUN on nvdriver 2534: cuCtxCreate_v2 bugchecks the guest (0x116), see cuda.context)** | NVDEC and NVENC are exercised. For OFA only the Vulkan VK_NV_optical_flow extension's presence is read, and for JPEG only the cuvid capability answer; RM engine-class lists are not queried. |
| 26 | No workstation / perf-mode brand downgrades; opt-in memory / clock tuning (PARITY_AND_UNLOCKS.md:75,76) | not covered by the sweep | - | Tuning needs set-type calls, which the sweep never makes. Related read-only data: `nvapi.pstates20` (editable flags and delta ranges as reported). |
| 27 | Windows desktop output: VidPn, multi-monitor, DP/HDMI/eDP, HDR, VRR/G-Sync, MPO3, HDCP, DP-AUX/EDID (README.md:131,179,192; PARITY_AND_UNLOCKS.md:42,59) | NOT TESTABLE HERE | `display.hdr_output` status = **NOT TESTABLE HERE**<br>`display.vrr_gsync` status = **NOT TESTABLE HERE**<br>`display.physical_scanout_mpo` status = **NOT TESTABLE HERE**<br>`display.hdcp` status = **NOT TESTABLE HERE**<br>`display.multi_monitor` status = **NOT TESTABLE HERE**<br>`display.attached_outputs` / `desktop_display_devices` = **[{"device": "\\\\.\\DISPLAY2", "adapter_string": "Virtual Display Driver", "monitor_string": "Generic PnP Monitor", "primary": true}]** | The only desktop display enumerated is on the adapter named in the evidence (a virtual display driver); the sweep has no physical-sink tests. |
| 28 | DLSS / NGX, OpenCL, D3D12 video encode, Vulkan ray tracing / video extensions ((not claimed in either document)) | MEASURED (no claim to compare) | `ngx.d3d12_init` status = **FAIL**<br>`ngx.dlss_super_resolution` status = **FAIL**<br>`opencl.device` / `device_version` = **OpenCL 3.0 CUDA**<br>`opencl.kernel_smoke` status = **FAIL**<br>`video.d3d12_encoder_codecs` status = **FAIL**<br>`vulkan.ext.ray_tracing` status = **PASS**<br>`vulkan.ext.video_decode` status = **PASS**<br>`vulkan.ext.video_encode` status = **PASS** | Listed so the same rows exist when the sweep is run on another driver. |
| 29 | Kernel hygiene gate, pure `#![no_std]` Rust, import/stack/SIMD properties of `nvdriver_wddm.sys` (README.md:104,112-114; PARITY_AND_UNLOCKS.md:39) | not covered by the sweep | - | Build properties of a driver binary, not runtime capabilities; outside the sweep. |

