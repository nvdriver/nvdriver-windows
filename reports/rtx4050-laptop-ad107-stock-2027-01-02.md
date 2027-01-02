# Stock Windows Hardware Baseline: GeForce RTX 4050 Laptop (AD107, stock 621.14)

- **Tracking Issue:** https://github.com/nvdriver/nvdriver-windows/issues/770

- **Evidence Tag Legend:** `[O]` = live observation measured directly on stock NVIDIA Windows driver `32.0.16.2114` (`621.14`) on this hardware.

## Hardware & Environment `[O]`
- **System:** Acer Nitro V 15 (ANV15-41, hybrid AMD Radeon iGPU + NVIDIA dGPU)
- **GPU:** NVIDIA GeForce RTX 4050 Laptop GPU (`AD107`, PCI ID `10DE:28A1`, Subsystem `1025:1758`, 6 GiB GDDR6)
- **Stock Driver:** `32.0.16.2114` (`621.14`, OEM DriverStore `nvaci.inf_amd64_1592085c73f4d716`)
- **OS:** Windows 11 Build `10.0.26300` (x64)
- **ONNX CUDA Verification (`tools/verify_onnx_gpu.ps1`):** `PASS` (`resnet50-v1-12.onnx`, median `3.681 ms` vs `10.181 ms` CPU, `cos_sim 1.00000000`) `[O]`
- **Firmware Staging (`tools/stage_gsp_firmware.py`):** `PASS` — extracted from the unified OEM DriverStore package (`nvaci.inf_amd64_1592085c73f4d716`):
  - **Applicable to AD107 (Ampere/Ada GSP-RM images):** `gsp_ga10x.bin` (`18,262,168` bytes, SHA-256 `73bd8c91badaff597fce95b158ccc247c8493abcca7f2379cbd5128d00144cf2`), `ucodes_ga10x.bin` (`56,128,512` bytes, SHA-256 `b8f3d94d33cc284da4e0b758f069271818694b2ce8b50769d6a14b46df5d3cbf`) `[O]`
  - **Co-extracted Blackwell GB202 blobs (not part of AD107 boot chain):** `fmc_gb202.bin` (`287,916` bytes, SHA-256 `db9cbe5b10157bab8cf3dce117759a7033d071010a0f03eeb8664ac9b6974844`), `bootloader_gb202.bin` (`290,944` bytes, SHA-256 `d015774a65266560c857bdb69032943dcaa2c92c4c6c587f36d064ec7e505584`) `[O]`

## CUDA Micro-Benchmarks (`perf/harness/cuda_suite.py`) `[O]`
- **`fill` (32x 1M-element PTX kernel):** **88.05 Gelem/s** (median `381,100 ns` over 9 scored samples) `[O]`
- **`dtoh` (4 MiB `cuMemcpyDtoH_v2` PCIe transfer):** **9.89 GB/s** (median `423,900 ns` over 9 scored samples) `[O]`

## Full Capability Sweep (`tools/capsweep/capsweep.py`, 13 Groups) `[O]`
- Raw capture JSON archived locally (`rtx4050_capsweep_final.json`) and summarized in https://github.com/nvdriver/nvdriver-windows/issues/770


- GPU (Win32_VideoController): **NVIDIA GeForce RTX 4050 Laptop GPU**, driver version **32.0.16.2114**
- Run date (UTC): 2027-01-02T11:49:10Z; OS build 10.0.26300; Python 3.12.10
- Source of every value below: `rtx4050_capsweep_final.json` (`capabilities[].evidence`). Nothing here is from documentation or memory.
- Status meaning: PASS = the call/workload succeeded and its self-check held; FAIL = error code or wrong result (code in evidence); NOT TESTABLE HERE = this machine cannot exercise it (reason given).

## Summary

| Group | PASS | FAIL | NOT TESTABLE HERE | seconds |
|---|---:|---:|---:|---:|
| display | 7 | 0 | 11 | 0.2 |
| nvml | 22 | 0 | 1 | 2.6 |
| nvapi | 17 | 0 | 1 | 0.3 |
| vulkan | 20 | 0 | 0 | 0.3 |
| d3d12 | 16 | 0 | 0 | 0.4 |
| d3d11 | 3 | 0 | 0 | 0.4 |
| opengl | 1 | 0 | 3 | 1.3 |
| opencl | 4 | 0 | 0 | 1.3 |
| cuda | 6 | 0 | 0 | 0.2 |
| directml | 1 | 0 | 1 | 1.2 |
| ngx | 7 | 0 | 2 | 4.3 |
| video_decode | 5 | 0 | 10 | 1.6 |
| nvenc | 2 | 0 | 7 | 0.2 |
| **total** *(98 capability checks + 13 `__process__` helper completions)* | **111** | **0** | **36** | |

## Group: display

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `wddm.open_adapter` | PASS | D3DKMTOpenAdapterFromLuid=0x00000000 |  |
| `wddm.driver_model_version` | PASS | NTSTATUS=0x00000000; KMT_DRIVERVERSION_raw=3200; wddm_version=3.2 |  |
| `wddm.adapter_type` | PASS | NTSTATUS=0x00000000; raw=0x00002313 |  |
| `wddm.hardware_scheduling_caps` | PASS | NTSTATUS=0x00000000; raw=0x0000000B; HwSchSupported=1; HwSchEnabled=1; HwSchEnabledByDefault=0; IndependentVidPnVSyncControl=1 |  |
| `wddm.adapter_perfdata` | PASS | NTSTATUS=0x00000000; PhysicalAdapterIndex=0; MemoryFrequency=6001000000; MaxMemoryFrequency=8001000000; MaxMemoryFrequencyOC=8001000000; MemoryBandwidth=0; PCIEBandwidth=0; FanRPM=0; Power=0; Temperature=482; PowerStateOverride... |  |
| `display.attached_outputs` | PASS | nvidia_adapter_dxgi_output_count=1 | 2 desktop display device(s); DXGI outputs enumerated on the NVIDIA adapter: 1 |
| `display.hdr_output` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDR10 / scRGB output (HDR metadata to a sink) needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.vrr_gsync` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | VRR / G-SYNC / G-SYNC Compatible needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.dsc` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | Display Stream Compression needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.dp_mst` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | DisplayPort MST topologies needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.hdmi21_frl` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDMI 2.1 FRL link training / 4K120, 8K60 modes needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.physical_scanout_mpo` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | scanout and multi-plane overlays on a physical NVIDIA head needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.deep_color_scanout` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | 10-bit / 12-bit per component scanout needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.hdmi_dp_audio` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | audio over HDMI / DisplayPort needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.hdcp` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | HDCP 1.4 / 2.3 link protection needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.multi_monitor` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | multi-monitor modesetting / hot-plug on NVIDIA heads needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.edid_dpaux` | NOT TESTABLE HERE | nvidia_adapter_dxgi_output_count=1 | EDID / DP-AUX / DDC reads from a real monitor needs a physical display sink driven by an NVIDIA output. Desktop displays on this machine as enumerated by EnumDisplayDevices: \\.\DISPLAY1 on adapter 'AMD Radeon(TM) Graphics', \\.\DISPLAY6 on adapter 'NVIDIA GeForce RTX 4050 Laptop GPU'. The sweep has no test for this feature and changes no display settings. |
| `display.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=17; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: nvml

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvidia_smi.summary` | PASS | rc=0; ERR_cells=0 |  |
| `nvidia_smi.query_full` | PASS | rc=0; ERR_cells=0; NA_cells=101; line_count=288 |  |
| `nvidia_smi.query_gpu_csv` | PASS |  |  |
| `nvml.init` | PASS | nvmlInit_v2=0; nvmlSystemGetDriverVersion=0; driver_version=621.14; nvmlSystemGetNVMLVersion=0; nvml_version=13.621.14; nvmlDeviceGetCount_v2=0; device_count=1; nvmlDeviceGetHandleByIndex_v2=0 |  |
| `nvml.name` | PASS | name=NVIDIA GeForce RTX 4050 Laptop GPU |  |
| `nvml.identity` | PASS | uuid=GPU-169e5941-7e66-e5e0-6a4d-78ad6e292714; vbios_version=95.07.43.00.ae; board_part_number=; architecture_enum=8 | passed (nvmlDeviceGetUUID, nvmlDeviceGetVbiosVersion, nvmlDeviceGetBoardPartNumber, nvmlDeviceGetArchitecture); optional SKU-unsupported: nvmlDeviceGetSerial |
| `nvml.pci_info` | PASS | bus_id=00000000:01:00.0; domain=0; bus=1; device=0; pci_device_id=0x28A110DE; pci_subsystem_id=0x17581025; link_gen_current=2; link_gen_max=4; link_width_current=8; link_width_max=8 |  |
| `nvml.temperature` | PASS | gpu_temp_c=48 |  |
| `nvml.temperature_thresholds` | PASS | shutdown_c=101; slowdown_c=91; gpu_max_c=105 |  |
| `nvml.temperature_thresholds_memory_acoustic` | NOT TESTABLE HERE |  | NVML_ERROR_NOT_SUPPORTED (3) on mobile SKU: threshold_mem_max, threshold_acoustic_min, threshold_acoustic_curr, threshold_acoustic_max |
| `nvml.power_draw` | PASS | power_draw_mw=7265; power_draw_w=7.26 |  |
| `nvml.power_limits` | PASS | default_limit_mw=60000; enforced_limit_mw=60000; min_limit_mw=5000; max_limit_mw=75000; default_limit_w=60.0; enforced_limit_w=60.0; min_limit_w=5.0; max_limit_w=75.0 | passed (nvmlDeviceGetPowerManagementDefaultLimit, nvmlDeviceGetEnforcedPowerLimit, nvmlDeviceGetPowerManagementLimitConstraints); optional SKU-unsupported: nvmlDeviceGetPowerManagementLimit |
| `nvml.total_energy` | PASS | total_energy_mj=21809028 |  |
| `nvml.clocks` | PASS | current_graphics_mhz=615; max_graphics_mhz=3105; current_sm_mhz=615; max_sm_mhz=3105; current_mem_mhz=810; max_mem_mhz=8001; current_video_mhz=1035; max_video_mhz=2415 |  |
| `nvml.pstate` | PASS | performance_state=P5; raw=5 |  |
| `nvml.fan` | PASS | num_fans=0 | passed (nvmlDeviceGetNumFans); optional SKU-unsupported: nvmlDeviceGetFanSpeed |
| `nvml.memory` | PASS | total_mib=6141; free_mib=5397; used_mib=743 |  |
| `nvml.utilization` | PASS | gpu_percent=38; memory_percent=20 |  |
| `nvml.encoder` | PASS | encoder_utilization_percent=0; sampling_period_us=100000; encoder_capacity_h264_percent=100; encoder_capacity_hevc_percent=100; encoder_capacity_av1_percent=100; encoder_sessions_count=0 |  |
| `nvml.decoder` | PASS | decoder_utilization_percent=11; sampling_period_us=100000 |  |
| `nvml.process_lists` | PASS | nvmlDeviceGetComputeRunningProcesses_v3_count_reported=3; nvmlDeviceGetComputeRunningProcesses_v3_raw_rc=7; nvmlDeviceGetGraphicsRunningProcesses_v3_count_reported=3; nvmlDeviceGetGraphicsRunningProcesses_v3_raw_rc=7 |  |
| `nvml.shutdown` | PASS | nvmlShutdown=0 |  |
| `nvml.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=2.6; records_written=22; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: nvapi

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvapi.initialize` | PASS | NvAPI_Initialize=0 (NVAPI_OK) |  |
| `nvapi.interface_version` | PASS | NvAPI_GetInterfaceVersionString=0 (NVAPI_OK); interface_version=NVidia Complete Version 1.10; NvAPI_SYS_GetDriverAndBranchVersion=0 (NVAPI_OK); driver_version=62114; build_branch=r621_02 |  |
| `nvapi.enum_physical_gpus` | PASS | NvAPI_EnumPhysicalGPUs=0 (NVAPI_OK); gpu_count=1 |  |
| `nvapi.full_name` | PASS | full_name=NVIDIA GeForce RTX 4050 Laptop GPU |  |
| `nvapi.identity` | PASS | device_id=0x28A110DE; subsystem_id=0x17581025; revision_id=0xA1; ext_device_id=0x28A1; bus_id=1; gpu_type=2; bus_type=3; physical_framebuffer_kb=6287872; virtual_framebuffer_kb=6288384; gpu_core_count=2560; pcie_downstream_widt... |  |
| `nvapi.thermal_settings` | PASS | sensor_count=1 |  |
| `nvapi.all_clock_frequencies` | PASS | current_struct_version=3; base_struct_version=3; boost_struct_version=3 |  |
| `nvapi.pstates20` | PASS | sizeof_struct=7416; struct_version_tried_last=3; num_pstates=5; num_clocks=3; num_base_voltages=0; is_editable_flag=1 |  |
| `nvapi.pstates_info_ex` | PASS | num_pstates=5; num_clocks=2; num_voltages=0 |  |
| `nvapi.current_pstate` | PASS | current_pstate=P5 |  |
| `nvapi.dynamic_pstates_utilization` | PASS |  |  |
| `nvapi.usages` | PASS | note=undocumented interface; layout from public open-source tools, decoded values INFERRED |  |
| `nvapi.memory_info` | PASS |  |  |
| `nvapi.tach_reading` | NOT TESTABLE HERE |  | NVAPI_NOT_SUPPORTED (-104) on mobile SKU: NvAPI_GPU_GetTachReading |
| `nvapi.power_policies_topology` | PASS | policies_info_units=pcm = thousandths of a percent of the default power target (INFERRED) |  |
| `nvapi.connected_display_ids` | PASS | connected_display_count=1 |  |
| `nvapi.unload` | PASS | NvAPI_Unload=0 (NVAPI_OK) |  |
| `nvapi.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.3; records_written=17; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: vulkan

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `vulkan.loader` | PASS | vkEnumerateInstanceVersion=0; instance_api_version=1.4.357 |  |
| `vulkan.instance` | PASS | vkCreateInstance=0; requested_api_version=1.4.0 |  |
| `vulkan.physical_device` | PASS | vkEnumeratePhysicalDevices=0; physical_device_count=2; name=NVIDIA GeForce RTX 4050 Laptop GPU; vendor_id=0x10DE; device_id=0x28A1; device_type=2; api_version=1.4.357; driver_version_raw=0x9B438000; driver_version_nvidia_decodi... |  |
| `vulkan.api_version` | PASS | api_version=1.4.357; major=1; minor=4; patch=357 | physical-device apiVersion 1.4.357 |
| `vulkan.driver_properties` | PASS | driver_id=4; driver_name=NVIDIA; driver_info=621.14; conformance_version=1.4.3.3 |  |
| `vulkan.device_extensions` | PASS | vkEnumerateDeviceExtensionProperties=0; count=292 |  |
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
| `vulkan.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.3; records_written=19; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: d3d12

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `dxgi.adapter_desc` | PASS | description=NVIDIA GeForce RTX 4050 Laptop GPU; vendor_id=0x10DE; device_id=0x28A1; subsys_id=0x17581025; revision=161; dedicated_video_memory=6207569920; dedicated_system_memory=0; shared_system_memory=16809086976; dedicated_v... |  |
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
| `d3d12.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.4; records_written=15; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: d3d11

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `d3d11.create_device` | PASS | adapter=NVIDIA GeForce RTX 4050 Laptop GPU; feature_level=12_1; feature_level_raw=0xC100 |  |
| `d3d11.compute_smoke` | PASS | GetDeviceRemovedReason=0x00000000; elements=1024; mismatches=0 | cs_5_0 compute shader wrote 1024 uints, staging readback identical |
| `d3d11.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.4; records_written=2; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: opengl

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `opengl.context` | NOT TESTABLE HERE | RegisterClassW=49706; CreateWindowExW=True; ChoosePixelFormat=14; GL_VENDOR=ATI Technologies Inc.; GL_RENDERER=AMD Radeon(TM) Graphics; GL_VERSION=4.6.0 Compatibility Profile Context 26.11.2.261112; GL_SHADING_LANGUAGE_VERSION=... | hybrid GPU routed opengl32.dll to primary iGPU (ATI Technologies Inc. / AMD Radeon(TM) Graphics) |
| `opengl.core_profile_context` | NOT TESTABLE HERE |  | skipped because opengl32.dll routed to hybrid iGPU (ATI Technologies Inc.) |
| `opengl.fbo_smoke` | NOT TESTABLE HERE |  | skipped because opengl32.dll routed to hybrid iGPU (ATI Technologies Inc.) |
| `opengl.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=1.3; records_written=3; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: opencl

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `opencl.platforms` | PASS | clGetPlatformIDs=0; platform_count=2; nvidia_platform_name=NVIDIA CUDA; nvidia_platform_vendor=NVIDIA Corporation; nvidia_platform_version=OpenCL 3.0 CUDA 13.5.41 |  |
| `opencl.device` | PASS | clGetDeviceIDs=0; gpu_device_count=1; name=NVIDIA GeForce RTX 4050 Laptop GPU; vendor=NVIDIA Corporation; driver_version=621.14; device_version=OpenCL 3.0 CUDA; opencl_c_version=OpenCL C 1.2 ; global_mem_size=6438780928; max_co... |  |
| `opencl.kernel_smoke` | PASS | clCreateContext=0; clCreateCommandQueue=0; clCreateProgramWithSource=0; clBuildProgram=0; clCreateKernel=0; clCreateBuffer=0; clSetKernelArg=0; clEnqueueNDRangeKernel=0; clEnqueueReadBuffer=0; clFinish=0; elements=1024; mismatc... | OpenCL C kernel wrote 1024 uints, readback identical |
| `opencl.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=1.3; records_written=3; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: cuda

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `cuda.init` | PASS | cuInit=0; cuDriverGetVersion=0; driver_api_version_raw=13050; driver_api_version=13.5 |  |
| `cuda.device` | PASS | cuDeviceGetCount=0; device_count=1; cuDeviceGet=0; cuDeviceGetName=0; name=NVIDIA GeForce RTX 4050 Laptop GPU; cuDeviceTotalMem_v2=0; total_memory=6438780928; total_memory_mib=6140; compute_capability_major=8; compute_capabilit... |  |
| `cuda.context` | PASS | cuCtxCreate_v2=0; cuMemGetInfo_v2=0; free_mib=5080; total_mib=6140; cuCtxGetApiVersion=0; ctx_api_version=3020 |  |
| `cuda.ptx_kernel` | PASS | cuModuleGetFunction=0; cuMemAlloc_v2=0; cuLaunchKernel=0; cuCtxSynchronize=0; cuMemcpyDtoH_v2=0; elements=1024; mismatches=0; cuMemFree_v2=0; cuModuleUnload=0 | hand-written PTX kernel wrote 1024 uints, cuMemcpyDtoH readback identical |
| `cuda.context_destroy` | PASS | cuCtxDestroy_v2=0 |  |
| `cuda.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=5; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: directml

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `directml.runtime` | NOT TESTABLE HERE | package_dir_present=False | DirectML dependency missing: No module named 'numpy' |
| `directml.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=1.2; records_written=1; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: ngx

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `ngx.core_dll` | PASS | file_version=32.0.16.2114; bytes=1438952 |  |
| `ngx.dlss_feature_dll_search` | NOT TESTABLE HERE | search_complete=True; seconds=1.3; found_count=0 | no nvngx_dlss.dll under the searched game/program folders (search complete); none was downloaded |
| `ngx.d3d12_init` | PASS | abi_source=INFERRED (see header of helpers\g_ngx.py); not taken from the NGX SDK; sdk_api_version_passed=0x15; NVSDK_NGX_D3D12_GetCapabilityParameters=0x00000001 (Success) |  |
| `ngx.parameter_abi_check` | PASS | abi_source=INFERRED vtable slots (Get ull=8, float=9, uint=11, int=12); bogus_name_result=0xBAD00010 (Fail_UnsupportedParameter) | bogus name fails with an NGX error code, real name succeeds, int and uint getters agree (value 0) |
| `ngx.dlss_super_resolution` | NOT TESTABLE HERE | abi_source=INFERRED, empirically validated in ngx.parameter_abi_check | SuperSampling.Available = 0, and no nvngx_dlss.dll (DLSS Super Resolution feature DLL) exists on this VM, so the answer cannot be attributed to the driver |
| `ngx.dlss_frame_generation` | PASS | abi_source=INFERRED, empirically validated in ngx.parameter_abi_check | FrameGeneration.Available = 1 (FeatureInitResult 0x00000001 (Success)) |
| `ngx.dlss_ray_reconstruction` | PASS | abi_source=INFERRED, empirically validated in ngx.parameter_abi_check | SuperSamplingDenoising.Available = 1 (FeatureInitResult 0x00000001 (Success)) |
| `ngx.shutdown` | PASS | abi_source=INFERRED; NVSDK_NGX_D3D12_DestroyParameters=0x00000001 (Success); NVSDK_NGX_D3D12_Shutdown=0x00000001 (Success) |  |
| `ngx.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=4.3; records_written=8; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: video_decode

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvdec.cuvid_caps` | PASS | cuInit=0; cuCtxCreate_v2=0; num_nvdecs_max=1 | 20 supported codec/chroma/depth configurations |
| `nvdec.sample_clips` | NOT TESTABLE HERE |  | tools\ffmpeg\...\bin\ffmpeg.exe not found; see README.md for the download |
| `nvdec.cuda.h264` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvdec.d3d11va.h264` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvdec.d3d12va.h264` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvdec.cuda.hevc` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvdec.d3d11va.hevc` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvdec.d3d12va.hevc` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvdec.cuda.av1` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvdec.d3d11va.av1` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvdec.d3d12va.av1` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `video.d3d11_decoder_profiles` | PASS | D3D11CreateDevice(VIDEO_SUPPORT)=0x00000000; QueryInterface_ID3D11VideoDevice=0x00000000; count=27 |  |
| `video.d3d12_decode_profiles` | PASS | QueryInterface_ID3D12VideoDevice=0x00000000; DECODE_PROFILE_COUNT_hr=0x00000000; count=17; DECODE_PROFILES_hr=0x00000000 |  |
| `video.d3d12_encoder_codecs` | PASS |  | D3D12 video encode supported for: H264, HEVC, AV1 |
| `video_decode.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=1.6; records_written=14; job_assigned=True; tree_stopped=True | group subprocess completed |

## Group: nvenc

| Capability id | Status | Evidence (scalar fields; full detail in the JSON) | Detail |
|---|---|---|---|
| `nvenc.api_version` | PASS | NvEncodeAPIGetMaxSupportedVersion=0; max_supported_version_raw=0x00D1; max_supported_version=13.1 |  |
| `nvenc.ffmpeg_tool` | NOT TESTABLE HERE |  | tools\ffmpeg\...\bin\ffmpeg.exe not found; see README.md for the download |
| `nvenc.h264` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvenc.hevc` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvenc.hevc_main10` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvenc.av1` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvenc.av1_10bit` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvenc.session_limit` | NOT TESTABLE HERE |  | ffmpeg tool missing |
| `nvenc.__process__` | PASS | exit_code=0; exit_code_hex=0x00000000; seconds=0.2; records_written=8; job_assigned=True; tree_stopped=True | group subprocess completed |

