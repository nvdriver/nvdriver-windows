# Vulkan group: loader, NVIDIA physical device, versions, extensions, vkCreateDevice, compute smoke test.
import ctypes as C, struct, sys
from common import Results, hx

R = Results("vulkan")
u32, u64, vp = C.c_uint32, C.c_uint64, C.c_void_p


def S(name, *fields):
    return type(name, (C.Structure,), {"_fields_": list(fields)})


AppInfo = S("AppInfo", ("sType", u32), ("pNext", vp), ("pApplicationName", C.c_char_p), ("applicationVersion", u32),
            ("pEngineName", C.c_char_p), ("engineVersion", u32), ("apiVersion", u32))
InstInfo = S("InstInfo", ("sType", u32), ("pNext", vp), ("flags", u32), ("pApplicationInfo", C.POINTER(AppInfo)),
             ("enabledLayerCount", u32), ("ppEnabledLayerNames", vp), ("enabledExtensionCount", u32),
             ("ppEnabledExtensionNames", vp))
ExtProp = S("ExtProp", ("extensionName", C.c_char * 256), ("specVersion", u32))
QFP = S("QFP", ("queueFlags", u32), ("queueCount", u32), ("timestampValidBits", u32), ("gran", u32 * 3))
DQCI = S("DQCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("queueFamilyIndex", u32), ("queueCount", u32),
         ("pQueuePriorities", C.POINTER(C.c_float)))
DCI = S("DCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("queueCreateInfoCount", u32),
        ("pQueueCreateInfos", C.POINTER(DQCI)), ("enabledLayerCount", u32), ("ppEnabledLayerNames", vp),
        ("enabledExtensionCount", u32), ("ppEnabledExtensionNames", vp), ("pEnabledFeatures", vp))
BCI = S("BCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("size", u64), ("usage", u32), ("sharingMode", u32),
        ("queueFamilyIndexCount", u32), ("pQueueFamilyIndices", vp))
MemReq = S("MemReq", ("size", u64), ("alignment", u64), ("memoryTypeBits", u32))
MAI = S("MAI", ("sType", u32), ("pNext", vp), ("allocationSize", u64), ("memoryTypeIndex", u32))
MemType = S("MemType", ("propertyFlags", u32), ("heapIndex", u32))
MemHeap = S("MemHeap", ("size", u64), ("flags", u32))
MemProps = S("MemProps", ("memoryTypeCount", u32), ("memoryTypes", MemType * 32), ("memoryHeapCount", u32),
             ("memoryHeaps", MemHeap * 16))
SMCI = S("SMCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("codeSize", C.c_size_t), ("pCode", vp))
DSLB = S("DSLB", ("binding", u32), ("descriptorType", u32), ("descriptorCount", u32), ("stageFlags", u32),
         ("pImmutableSamplers", vp))
DSLCI = S("DSLCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("bindingCount", u32), ("pBindings", C.POINTER(DSLB)))
PLCI = S("PLCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("setLayoutCount", u32), ("pSetLayouts", C.POINTER(u64)),
         ("pushConstantRangeCount", u32), ("pPushConstantRanges", vp))
PSSCI = S("PSSCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("stage", u32), ("module", u64),
          ("pName", C.c_char_p), ("pSpecializationInfo", vp))
CPCI = S("CPCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("stage", PSSCI), ("layout", u64),
         ("basePipelineHandle", u64), ("basePipelineIndex", C.c_int32))
DPS = S("DPS", ("type", u32), ("descriptorCount", u32))
DPCI = S("DPCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("maxSets", u32), ("poolSizeCount", u32),
         ("pPoolSizes", C.POINTER(DPS)))
DSAI = S("DSAI", ("sType", u32), ("pNext", vp), ("descriptorPool", u64), ("descriptorSetCount", u32),
         ("pSetLayouts", C.POINTER(u64)))
DBI = S("DBI", ("buffer", u64), ("offset", u64), ("range", u64))
WDS = S("WDS", ("sType", u32), ("pNext", vp), ("dstSet", u64), ("dstBinding", u32), ("dstArrayElement", u32),
        ("descriptorCount", u32), ("descriptorType", u32), ("pImageInfo", vp), ("pBufferInfo", C.POINTER(DBI)),
        ("pTexelBufferView", vp))
CPoolCI = S("CPoolCI", ("sType", u32), ("pNext", vp), ("flags", u32), ("queueFamilyIndex", u32))
CBAI = S("CBAI", ("sType", u32), ("pNext", vp), ("commandPool", u64), ("level", u32), ("commandBufferCount", u32))
CBBI = S("CBBI", ("sType", u32), ("pNext", vp), ("flags", u32), ("pInheritanceInfo", vp))
SubmitInfo = S("SubmitInfo", ("sType", u32), ("pNext", vp), ("waitSemaphoreCount", u32), ("pWaitSemaphores", vp),
               ("pWaitDstStageMask", vp), ("commandBufferCount", u32), ("pCommandBuffers", C.POINTER(vp)),
               ("signalSemaphoreCount", u32), ("pSignalSemaphores", vp))
DriverProps = S("DriverProps", ("sType", u32), ("pNext", vp), ("driverID", u32), ("driverName", C.c_char * 256),
                ("driverInfo", C.c_char * 256), ("conformanceVersion", C.c_uint8 * 4))
Props2 = S("Props2", ("sType", u32), ("pNext", vp), ("properties", C.c_uint8 * 824))


def ver(v):
    return "%d.%d.%d" % (v >> 22, (v >> 12) & 0x3ff, v & 0xfff)


def spirv_compute():
    """Hand-assembled SPIR-V 1.0: layout(local_size_x=64) main(){ buf.data[gid.x] = gid.x*3+7; }"""
    ids = {}

    def i(n):
        return ids.setdefault(n, len(ids) + 1)

    def op(code, *words):
        return [((len(words) + 1) << 16) | code] + list(words)

    def s(text):
        b = text.encode() + b"\0"
        b += b"\0" * (-len(b) % 4)
        return list(struct.unpack("<%dI" % (len(b) // 4), b))

    w = []
    w += op(17, 1)                                   # OpCapability Shader
    w += op(14, 0, 1)                                # OpMemoryModel Logical GLSL450
    w += op(15, 5, i("main"), *s("main"), i("gid"))  # OpEntryPoint GLCompute
    w += op(16, i("main"), 17, 64, 1, 1)             # OpExecutionMode LocalSize 64 1 1
    w += op(71, i("gid"), 11, 28)                    # BuiltIn GlobalInvocationId
    w += op(71, i("rarr"), 6, 4)                     # ArrayStride 4
    w += op(72, i("S"), 0, 35, 0)                    # MemberDecorate Offset 0
    w += op(71, i("S"), 3)                           # BufferBlock
    w += op(71, i("buf"), 34, 0)                     # DescriptorSet 0
    w += op(71, i("buf"), 33, 0)                     # Binding 0
    w += op(19, i("void"))
    w += op(33, i("fn"), i("void"))
    w += op(21, i("uint"), 32, 0)
    w += op(23, i("v3"), i("uint"), 3)
    w += op(32, i("pin_v3"), 1, i("v3"))
    w += op(59, i("pin_v3"), i("gid"), 1)
    w += op(29, i("rarr"), i("uint"))
    w += op(30, i("S"), i("rarr"))
    w += op(32, i("pS"), 2, i("S"))
    w += op(59, i("pS"), i("buf"), 2)
    w += op(43, i("uint"), i("c0"), 0)
    w += op(43, i("uint"), i("c3"), 3)
    w += op(43, i("uint"), i("c7"), 7)
    w += op(32, i("pin_u"), 1, i("uint"))
    w += op(32, i("pu"), 2, i("uint"))
    w += op(54, i("void"), i("main"), 0, i("fn"))
    w += op(248, i("lbl"))
    w += op(65, i("pin_u"), i("p"), i("gid"), i("c0"))
    w += op(61, i("uint"), i("x"), i("p"))
    w += op(132, i("uint"), i("m"), i("x"), i("c3"))
    w += op(128, i("uint"), i("a"), i("m"), i("c7"))
    w += op(65, i("pu"), i("q"), i("buf"), i("c0"), i("x"))
    w += op(62, i("q"), i("a"))
    w += op(253)
    w += op(56)
    hdr = [0x07230203, 0x00010000, 0, len(ids) + 1, 0]
    return struct.pack("<%dI" % (len(hdr) + len(w)), *(hdr + w))


vk = inst = None
with R.test("vulkan.loader") as t:
    vk = C.WinDLL("vulkan-1.dll")
    v = u32(0)
    try:
        r = vk.vkEnumerateInstanceVersion(C.byref(v))
        t.ev["vkEnumerateInstanceVersion"] = r
        t.ev["instance_api_version"] = ver(v.value)
    except AttributeError:
        v.value = 1 << 22
        t.ev["instance_api_version"] = "1.0 (no vkEnumerateInstanceVersion)"
    inst_ver = v.value

if vk is None:
    R.done(); sys.exit(0)


def F(name, restype, *argtypes):
    f = getattr(vk, name)
    f.restype, f.argtypes = restype, list(argtypes)
    return f


with R.test("vulkan.instance") as t:
    want = min(inst_ver, (1 << 22) | (4 << 12))
    app = AppInfo(0, None, b"capsweep", 0, b"capsweep", 0, want)
    ci = InstInfo(1, None, 0, C.pointer(app), 0, None, 0, None)
    h = vp()
    r = F("vkCreateInstance", C.c_int32, vp, vp, vp)(C.byref(ci), None, C.byref(h))
    t.ev["vkCreateInstance"] = r
    t.ev["requested_api_version"] = ver(want)
    if r != 0:
        t.fail("vkCreateInstance VkResult %d" % r)
    else:
        inst = h

if inst is None:
    R.done(); sys.exit(0)

pd = None
pd_api = 0
with R.test("vulkan.physical_device") as t:
    n = u32(0)
    enum = F("vkEnumeratePhysicalDevices", C.c_int32, vp, C.POINTER(u32), vp)
    r = enum(inst, C.byref(n), None)
    t.ev["vkEnumeratePhysicalDevices"] = r
    t.ev["physical_device_count"] = n.value
    devs = (vp * max(n.value, 1))()
    enum(inst, C.byref(n), devs)
    gp = F("vkGetPhysicalDeviceProperties", None, vp, vp)
    allp = []
    for k in range(n.value):
        buf = (C.c_uint8 * 1024)()
        gp(devs[k], buf)
        api, drv, ven, dev, typ = struct.unpack_from("<5I", bytes(buf), 0)
        name = bytes(buf[20:276]).split(b"\0")[0].decode(errors="replace")
        d = {"name": name, "vendor_id": hx(ven, 16), "device_id": hx(dev, 16), "device_type": typ,
             "api_version": ver(api), "driver_version_raw": hx(drv),
             "driver_version_nvidia_decoding": "%d.%d.%d.%d" % (drv >> 22, (drv >> 14) & 0xff, (drv >> 6) & 0xff, drv & 0x3f)}
        allp.append(d)
        if ven == 0x10de and pd is None:
            pd, pd_api = vp(devs[k]), api
            t.ev.update(d)
    t.ev["all_devices"] = allp
    if pd is None:
        t.fail("no physical device with vendorID 0x10DE")

if pd is None:
    R.done(); sys.exit(0)

with R.test("vulkan.api_version") as t:
    t.ev["api_version"] = ver(pd_api)
    t.ev["major"], t.ev["minor"], t.ev["patch"] = pd_api >> 22, (pd_api >> 12) & 0x3ff, pd_api & 0xfff
    t.ok("physical-device apiVersion " + ver(pd_api))

with R.test("vulkan.driver_properties") as t:
    dp = DriverProps(); dp.sType = 1000196000
    p2 = Props2(); p2.sType = 1000059001; p2.pNext = C.cast(C.pointer(dp), vp)
    F("vkGetPhysicalDeviceProperties2", None, vp, vp)(pd, C.byref(p2))
    t.ev["driver_id"] = dp.driverID
    t.ev["driver_name"] = dp.driverName.decode(errors="replace")
    t.ev["driver_info"] = dp.driverInfo.decode(errors="replace")
    t.ev["conformance_version"] = ".".join(str(x) for x in dp.conformanceVersion)

names = []
with R.test("vulkan.device_extensions") as t:
    c = u32(0)
    e = F("vkEnumerateDeviceExtensionProperties", C.c_int32, vp, C.c_char_p, C.POINTER(u32), vp)
    r = e(pd, None, C.byref(c), None)
    arr = (ExtProp * max(c.value, 1))()
    r = e(pd, None, C.byref(c), arr)
    names = sorted(x.extensionName.decode() for x in arr[:c.value])
    t.ev["vkEnumerateDeviceExtensionProperties"] = r
    t.ev["count"] = c.value
    t.ev["names"] = names
    if r != 0 or c.value == 0:
        t.fail("VkResult %d count %d" % (r, c.value))

FEATURE_EXTS = {
    "vulkan.ext.swapchain": ["VK_KHR_swapchain"],
    "vulkan.ext.ray_tracing": ["VK_KHR_ray_tracing_pipeline", "VK_KHR_acceleration_structure", "VK_KHR_ray_query",
                               "VK_KHR_deferred_host_operations"],
    "vulkan.ext.mesh_shader": ["VK_EXT_mesh_shader"],
    "vulkan.ext.fragment_shading_rate": ["VK_KHR_fragment_shading_rate"],
    "vulkan.ext.video_decode": ["VK_KHR_video_queue", "VK_KHR_video_decode_queue", "VK_KHR_video_decode_h264",
                                "VK_KHR_video_decode_h265", "VK_KHR_video_decode_av1"],
    "vulkan.ext.video_encode": ["VK_KHR_video_queue", "VK_KHR_video_encode_queue", "VK_KHR_video_encode_h264",
                                "VK_KHR_video_encode_h265", "VK_KHR_video_encode_av1"],
    "vulkan.ext.hdr_metadata": ["VK_EXT_hdr_metadata"],
    "vulkan.ext.external_memory_win32": ["VK_KHR_external_memory_win32"],
    "vulkan.ext.nv_low_latency2": ["VK_NV_low_latency2"],
    "vulkan.ext.nv_optical_flow": ["VK_NV_optical_flow"],
    "vulkan.ext.nv_cuda_kernel_launch": ["VK_NV_cuda_kernel_launch"],
}
for cid, exts in FEATURE_EXTS.items():
    with R.test(cid) as t:
        t.ev["present"] = [x for x in exts if x in names]
        t.ev["missing"] = [x for x in exts if x not in names]
        if t.ev["missing"]:
            t.fail("device extension(s) not advertised: " + ", ".join(t.ev["missing"]))

dev = None
qfi = None
with R.test("vulkan.create_device") as t:
    n = u32(0)
    gq = F("vkGetPhysicalDeviceQueueFamilyProperties", None, vp, C.POINTER(u32), vp)
    gq(pd, C.byref(n), None)
    q = (QFP * max(n.value, 1))()
    gq(pd, C.byref(n), q)
    t.ev["queue_families"] = [{"flags": hx(x.queueFlags, 16), "count": x.queueCount} for x in q[:n.value]]
    for k in range(n.value):
        if q[k].queueFlags & 2:
            qfi = k
            break
    if qfi is None:
        t.fail("no queue family with VK_QUEUE_COMPUTE_BIT")
    else:
        prio = (C.c_float * 1)(1.0)
        qci = DQCI(2, None, 0, qfi, 1, prio)
        dci = DCI(3, None, 0, 1, C.pointer(qci), 0, None, 0, None, None)
        h = vp()
        r = F("vkCreateDevice", C.c_int32, vp, vp, vp, vp)(pd, C.byref(dci), None, C.byref(h))
        t.ev["vkCreateDevice"] = r
        t.ev["queue_family_index"] = qfi
        if r != 0:
            t.fail("vkCreateDevice VkResult %d" % r)
        else:
            dev = h

if dev is not None:
    with R.test("vulkan.compute_smoke") as t:
        N = 1024
        steps = {}

        def chk(name, r):
            steps[name] = r
            t.ev["steps"] = steps
            if r != 0:
                raise RuntimeError("%s VkResult %d" % (name, r))

        queue = vp()
        F("vkGetDeviceQueue", None, vp, u32, u32, vp)(dev, qfi, 0, C.byref(queue))
        buf = u64()
        bci = BCI(12, None, 0, N * 4, 0x20, 0, 0, None)
        chk("vkCreateBuffer", F("vkCreateBuffer", C.c_int32, vp, vp, vp, vp)(dev, C.byref(bci), None, C.byref(buf)))
        mr = MemReq()
        F("vkGetBufferMemoryRequirements", None, vp, u64, vp)(dev, buf, C.byref(mr))
        mp = MemProps()
        F("vkGetPhysicalDeviceMemoryProperties", None, vp, vp)(pd, C.byref(mp))
        t.ev["memory_heaps"] = [{"size_mib": mp.memoryHeaps[k].size // (1 << 20), "flags": mp.memoryHeaps[k].flags}
                                for k in range(mp.memoryHeapCount)]
        mti = None
        for k in range(mp.memoryTypeCount):
            if (mr.memoryTypeBits >> k) & 1 and (mp.memoryTypes[k].propertyFlags & 6) == 6:
                mti = k
                break
        if mti is None:
            raise RuntimeError("no HOST_VISIBLE|HOST_COHERENT memory type")
        mem = u64()
        mai = MAI(5, None, mr.size, mti)
        chk("vkAllocateMemory", F("vkAllocateMemory", C.c_int32, vp, vp, vp, vp)(dev, C.byref(mai), None, C.byref(mem)))
        chk("vkBindBufferMemory", F("vkBindBufferMemory", C.c_int32, vp, u64, u64, u64)(dev, buf, mem, 0))
        code = spirv_compute()
        cbuf = C.create_string_buffer(code, len(code))
        sm = u64()
        smci = SMCI(16, None, 0, len(code), C.cast(cbuf, vp))
        chk("vkCreateShaderModule", F("vkCreateShaderModule", C.c_int32, vp, vp, vp, vp)(dev, C.byref(smci), None, C.byref(sm)))
        b = DSLB(0, 7, 1, 0x20, None)
        dsl = u64()
        dslci = DSLCI(32, None, 0, 1, C.pointer(b))
        chk("vkCreateDescriptorSetLayout", F("vkCreateDescriptorSetLayout", C.c_int32, vp, vp, vp, vp)(dev, C.byref(dslci), None, C.byref(dsl)))
        pl = u64()
        plci = PLCI(30, None, 0, 1, C.pointer(dsl), 0, None)
        chk("vkCreatePipelineLayout", F("vkCreatePipelineLayout", C.c_int32, vp, vp, vp, vp)(dev, C.byref(plci), None, C.byref(pl)))
        pipe = u64()
        cpci = CPCI(29, None, 0, PSSCI(18, None, 0, 0x20, sm.value, b"main", None), pl.value, 0, -1)
        chk("vkCreateComputePipelines", F("vkCreateComputePipelines", C.c_int32, vp, u64, u32, vp, vp, vp)(
            dev, 0, 1, C.byref(cpci), None, C.byref(pipe)))
        ps = DPS(7, 1)
        pool = u64()
        dpci = DPCI(33, None, 0, 1, 1, C.pointer(ps))
        chk("vkCreateDescriptorPool", F("vkCreateDescriptorPool", C.c_int32, vp, vp, vp, vp)(dev, C.byref(dpci), None, C.byref(pool)))
        ds = u64()
        dsai = DSAI(34, None, pool.value, 1, C.pointer(dsl))
        chk("vkAllocateDescriptorSets", F("vkAllocateDescriptorSets", C.c_int32, vp, vp, vp)(dev, C.byref(dsai), C.byref(ds)))
        dbi = DBI(buf.value, 0, N * 4)
        wds = WDS(35, None, ds.value, 0, 0, 1, 7, None, C.pointer(dbi), None)
        F("vkUpdateDescriptorSets", None, vp, u32, vp, u32, vp)(dev, 1, C.byref(wds), 0, None)
        cpool = u64()
        cpi = CPoolCI(39, None, 0, qfi)
        chk("vkCreateCommandPool", F("vkCreateCommandPool", C.c_int32, vp, vp, vp, vp)(dev, C.byref(cpi), None, C.byref(cpool)))
        cb = vp()
        cbai = CBAI(40, None, cpool.value, 0, 1)
        chk("vkAllocateCommandBuffers", F("vkAllocateCommandBuffers", C.c_int32, vp, vp, vp)(dev, C.byref(cbai), C.byref(cb)))
        cbbi = CBBI(42, None, 1, None)
        chk("vkBeginCommandBuffer", F("vkBeginCommandBuffer", C.c_int32, vp, vp)(cb, C.byref(cbbi)))
        F("vkCmdBindPipeline", None, vp, u32, u64)(cb, 1, pipe)
        F("vkCmdBindDescriptorSets", None, vp, u32, u64, u32, u32, vp, u32, vp)(cb, 1, pl, 0, 1, C.byref(ds), 0, None)
        F("vkCmdDispatch", None, vp, u32, u32, u32)(cb, N // 64, 1, 1)
        chk("vkEndCommandBuffer", F("vkEndCommandBuffer", C.c_int32, vp)(cb))
        cbs = (vp * 1)(cb)
        si = SubmitInfo(4, None, 0, None, None, 1, cbs, 0, None)
        chk("vkQueueSubmit", F("vkQueueSubmit", C.c_int32, vp, u32, vp, u64)(queue, 1, C.byref(si), 0))
        chk("vkQueueWaitIdle", F("vkQueueWaitIdle", C.c_int32, vp)(queue))
        ptr = vp()
        chk("vkMapMemory", F("vkMapMemory", C.c_int32, vp, u64, u64, u64, u32, vp)(dev, mem, 0, N * 4, 0, C.byref(ptr)))
        got = struct.unpack("<%dI" % N, C.string_at(ptr, N * 4))
        bad = [k for k in range(N) if got[k] != k * 3 + 7]
        t.ev["elements"] = N
        t.ev["mismatches"] = len(bad)
        t.ev["first_values"] = list(got[:6])
        t.ev["expected_first_values"] = [k * 3 + 7 for k in range(6)]
        F("vkUnmapMemory", None, vp, u64)(dev, mem)
        F("vkDeviceWaitIdle", C.c_int32, vp)(dev)
        if bad:
            t.fail("%d of %d storage-buffer elements wrong (first bad index %d)" % (len(bad), N, bad[0]))
        else:
            t.ok("SPIR-V compute shader wrote %d uints, read back identical" % N)
    F("vkDestroyDevice", None, vp, vp)(dev, None)

F("vkDestroyInstance", None, vp, vp)(inst, None)
R.done()
