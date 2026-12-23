# OpenCL group: ICD loader, NVIDIA platform/device strings, tiny kernel.
import ctypes as C, struct, sys
from common import Results, hx

R = Results("opencl")
vp, u32, i32 = C.c_void_p, C.c_uint32, C.c_int32
cl = None
plat = devh = None

with R.test("opencl.platforms") as t:
    cl = C.WinDLL("OpenCL.dll")
    cl.clCreateContext.restype = vp
    cl.clCreateCommandQueue.restype = vp
    cl.clCreateProgramWithSource.restype = vp
    cl.clCreateKernel.restype = vp
    cl.clCreateBuffer.restype = vp
    cl.clGetPlatformInfo.argtypes = [vp, u32, C.c_size_t, vp, vp]
    cl.clGetDeviceIDs.argtypes = [vp, C.c_uint64, u32, vp, vp]
    cl.clGetDeviceInfo.argtypes = [vp, u32, C.c_size_t, vp, vp]
    n = u32(0)
    r = cl.clGetPlatformIDs(0, None, C.byref(n))
    t.ev["clGetPlatformIDs"] = r
    t.ev["platform_count"] = n.value
    ps = (vp * max(n.value, 1))()
    cl.clGetPlatformIDs(n.value, ps, None)

    def pinfo(p, what):
        b = C.create_string_buffer(4096)
        cl.clGetPlatformInfo(p, what, 4096, b, None)
        return b.value.decode(errors="replace")
    plats = []
    for k in range(n.value):
        d = {"name": pinfo(ps[k], 0x0902), "vendor": pinfo(ps[k], 0x0903), "version": pinfo(ps[k], 0x0901)}
        plats.append(d)
        if "NVIDIA" in d["vendor"].upper() and plat is None:
            plat = vp(ps[k])
            t.ev.update({"nvidia_platform_" + a: b for a, b in d.items()})
    t.ev["platforms"] = plats
    if plat is None:
        t.fail("no OpenCL platform with an NVIDIA vendor string is registered (clGetPlatformIDs=%d, %d platform(s))" % (r, n.value))

if plat is not None:
    with R.test("opencl.device") as t:
        n = u32(0)
        r = cl.clGetDeviceIDs(plat, 4, 0, None, C.byref(n))  # CL_DEVICE_TYPE_GPU
        t.ev["clGetDeviceIDs"] = r
        t.ev["gpu_device_count"] = n.value
        if r != 0 or n.value == 0:
            t.fail("clGetDeviceIDs(GPU) = %d, count %d" % (r, n.value))
        else:
            ds = (vp * n.value)()
            cl.clGetDeviceIDs(plat, 4, n.value, ds, None)
            devh = vp(ds[0])

            def dstr(what):
                b = C.create_string_buffer(8192)
                rr = cl.clGetDeviceInfo(devh, what, 8192, b, None)
                return b.value.decode(errors="replace") if rr == 0 else "error %d" % rr

            def dint(what, size=8):
                b = C.c_uint64(0)
                rr = cl.clGetDeviceInfo(devh, what, size, C.byref(b), None)
                return b.value if rr == 0 else "error %d" % rr
            t.ev["name"] = dstr(0x102B)
            t.ev["vendor"] = dstr(0x102C)
            t.ev["driver_version"] = dstr(0x102D)
            t.ev["device_version"] = dstr(0x102F)
            t.ev["opencl_c_version"] = dstr(0x103D)
            t.ev["global_mem_size"] = dint(0x101F)
            t.ev["max_compute_units"] = dint(0x1002, 4)
            ext = dstr(0x1030).split()
            t.ev["extension_count"] = len(ext)
            t.ev["extensions"] = sorted(ext)

if devh is not None:
    with R.test("opencl.kernel_smoke") as t:
        N = 1024
        err = i32(0)
        devs = (vp * 1)(devh)
        ctx = cl.clCreateContext(None, 1, devs, None, None, C.byref(err))
        t.ev["clCreateContext"] = err.value
        if not ctx:
            raise RuntimeError("clCreateContext error %d" % err.value)
        cl.clCreateCommandQueue.argtypes = [vp, vp, C.c_uint64, vp]
        q = cl.clCreateCommandQueue(ctx, devh, 0, C.byref(err))
        t.ev["clCreateCommandQueue"] = err.value
        src = b"__kernel void fill(__global uint* o){ size_t i = get_global_id(0); o[i] = (uint)i*3u+7u; }"
        sp = (C.c_char_p * 1)(src)
        cl.clCreateProgramWithSource.argtypes = [vp, u32, vp, vp, vp]
        prog = cl.clCreateProgramWithSource(ctx, 1, sp, None, C.byref(err))
        t.ev["clCreateProgramWithSource"] = err.value
        cl.clBuildProgram.argtypes = [vp, u32, vp, C.c_char_p, vp, vp]
        r = cl.clBuildProgram(prog, 1, devs, b"", None, None)
        t.ev["clBuildProgram"] = r
        if r != 0:
            b = C.create_string_buffer(8192)
            cl.clGetProgramBuildInfo.argtypes = [vp, vp, u32, C.c_size_t, vp, vp]
            cl.clGetProgramBuildInfo(prog, devh, 0x1183, 8192, b, None)
            t.ev["build_log"] = b.value.decode(errors="replace")[:1000]
            raise RuntimeError("clBuildProgram error %d" % r)
        cl.clCreateKernel.argtypes = [vp, C.c_char_p, vp]
        k = cl.clCreateKernel(prog, b"fill", C.byref(err))
        t.ev["clCreateKernel"] = err.value
        cl.clCreateBuffer.argtypes = [vp, C.c_uint64, C.c_size_t, vp, vp]
        mem = vp(cl.clCreateBuffer(ctx, 1, N * 4, None, C.byref(err)))  # CL_MEM_READ_WRITE
        t.ev["clCreateBuffer"] = err.value
        cl.clSetKernelArg.argtypes = [vp, u32, C.c_size_t, vp]
        r = cl.clSetKernelArg(k, 0, 8, C.byref(mem))
        t.ev["clSetKernelArg"] = r
        gws = (C.c_size_t * 1)(N)
        cl.clEnqueueNDRangeKernel.argtypes = [vp, vp, u32, vp, vp, vp, u32, vp, vp]
        r = cl.clEnqueueNDRangeKernel(q, k, 1, None, gws, None, 0, None, None)
        t.ev["clEnqueueNDRangeKernel"] = r
        out = (u32 * N)()
        cl.clEnqueueReadBuffer.argtypes = [vp, vp, u32, C.c_size_t, C.c_size_t, vp, u32, vp, vp]
        r = cl.clEnqueueReadBuffer(q, mem, 1, 0, N * 4, out, 0, None, None)
        t.ev["clEnqueueReadBuffer"] = r
        cl.clFinish.argtypes = [vp]
        t.ev["clFinish"] = cl.clFinish(q)
        bad = [i for i in range(N) if out[i] != i * 3 + 7]
        t.ev["elements"] = N
        t.ev["mismatches"] = len(bad)
        t.ev["first_values"] = list(out[:6])
        if r != 0 or bad:
            t.fail("read error %d, %d mismatches" % (r, len(bad)))
        else:
            t.ok("OpenCL C kernel wrote %d uints, readback identical" % N)

R.done()
