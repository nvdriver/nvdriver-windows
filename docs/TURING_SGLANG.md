# SGLang on Turing: let the kernels testify

**Status: experimental.** A local 8 GB RTX 2070 is the target, not a supported
SGLang deployment or verified experimental Windows miniport. See the
[owner-reported hardware baseline](TU106_STOCK_BASELINE.md).

The i7-10750H (6 cores / 12 threads) can keep Pi, Node.js, databases and agent
orchestration busy. The RTX 2070 should handle the model work, and system RAM
can hold application data or offloaded weights. Do not confuse system RAM with
available VRAM, or CUDA installation with working model inference.

## Where the compatibility problem actually lives

- RTX 2070 is Turing / SM75, so start with FP16, not BF16 or FP8 tensor kernels.
- The [SGLang supported-hardware list](https://github.com/sgl-project/sglang#supported-hardware)
  does not list RTX 20-series; an [installation-doc issue](https://github.com/sgl-project/sglang/issues/31352)
  also discusses stale SM75 compatibility claims.
- [SGLang issue #38515](https://github.com/sgl-project/sglang/issues/38515) reports
  an RTX 2080 Ti (same compute capability) where the packaged RMSNorm kernel
  fails but SiLU/GELU kernels work. This is third-party evidence, not a
  reproduction on the owner's RTX 2070. A driver recognizing Turing will not
  magically synthesize a missing SM75 kernel image.
- WSL runs through the Windows host's GPU virtualization stack. Follow the
  [NVIDIA WSL CUDA guide](https://docs.nvidia.com/cuda/wsl-user-guide/index.html)
  if applicable: keep the stock Windows driver, do not install a Linux display
  driver inside WSL. Native Linux and WSL are different environments. Neither
  proves this experimental WDDM driver works.

## Stage A: inventory the actual Python environment

From the fork root, in the **same virtual environment** intended for SGLang
(WSL/Linux if applicable), use the stock driver:

~~~bash
nvidia-smi
python tools/turing_sglang_preflight.py
~~~

Default mode records host kind and installed distribution versions. It does not
import PyTorch or SGLang, launch a server, install packages or download files.
Missing package metadata is an observation, not a failed hardware test.
The CUDA version displayed by nvidia-smi describes the driver capability, not
necessarily the installed toolkit or PyTorch's CUDA build.

## Stage B: test known risk points one operation at a time

Only with a working stock NVIDIA driver and existing CUDA-enabled packages,
verify the correct CUDA ordinal (which can differ from nvidia-smi's index).
For example, if the RTX 2070 is CUDA ordinal zero:

~~~bash
python tools/turing_inference_probe.py --driver-label stock --compute --device 0
python tools/turing_sglang_preflight.py --device 0
~~~

The second command checks three small deterministic FP16 GPU operations against
CPU FP32 references with fixed absolute/relative tolerances:

- PyTorch math-backend causal attention (not a fused FlashAttention benchmark).
- Installed legacy `sgl_kernel.rmsnorm`, a known potential SM75 failure point.
- Installed legacy `sgl_kernel.silu_and_mul`, a useful contrast if RMSNorm lacks
  a kernel image.

Each operation uses a fresh subprocess, bounded to 60 seconds by default
(`--timeout` permits 10–120 seconds per operation). Wrong GPU, CPU fallback,
wrong dtype/shape, nonfinite values, numerical mismatch, missing package/API,
worker error and timeout cannot count as success. No architecture spoofing.
A CUDA launch error reporting a missing image or invalid device function is
classified as a kernel-architecture error; report the exact installed version
and operation before attributing its cause. The SiLU contrast runs in a
separate process after that specific RMSNorm error only; unexpected failures
and timeouts stop the remaining checks.

The newer `sglang-kernel` distribution is also recorded if present; a version
with a different kernel import/API may need a new explicit adapter. Do not
silently swap packages or claim the renamed API was tested. Neither the
PyTorch architecture list nor three good operations proves the SGLang server
is usable. The JSON deliberately keeps `sglang_server_verified` false.

Save and review output locally; worker errors can include private paths.
No model weights, driver changes, or benchmark load in this probe. Stop on
hang, timeout or display reset; do not retry repeatedly on a daily driver.
Experimental driver testing is restricted to the repository's isolated lab
process after a completed stock baseline and six-step offline gate.

## Stage C: candidate server test (not yet authorized as supported)

Only after Stage B passes and after verifying the locally installed SGLang
version's CLI, find what the installed version actually exposes:

~~~bash
python -m sglang.launch_server --help
~~~

Do not blindly install the newest wheel or paste an old launch command.
Check the advertised model, dtype, GPU-memory, context, concurrency and
graph options. The [upstream attention backend docs](https://github.com/sgl-project/sglang/blob/main/docs/docs/advanced_features/attention_backend.mdx)
show `torch_native`; some releases advertise `pytorch` for sampling.
Use these only when the installed CLI supports them, and explicitly disable
CUDA graphs if the installed release exposes the corresponding switch.
These choices reduce reliance on some accelerated paths, not all custom ops.

For a first *manual* server experiment, use an already-local trusted model
around 0.5–1B parameters in FP16, one request at a time, a small context
(e.g. 512–1024 tokens), conservative static GPU memory allocation, and a
loopback-only listener. Record the exact launch flags and package versions.
Do not enable remote model code, FP8, BF16, or unsupported fused attention.
Verify actual GPU execution and a fixed short greedy prompt, record token IDs,
peak memory, failures, and cleanup. Do not assume 8 GB of framebuffer is all
free for the model. If initialization fails, record the first failing call
rather than spending the entire night playing dependency roulette.

## Decision gates

- CUDA or PyTorch attention fails: resolve the stock environment first.
- PyTorch passes, SGLang kernel fails: investigate that operation's wheel and
  SM75 build/fallback in SGLang upstream. A Windows kernel patch is not evidence
  of a fix for a user-space architecture gap.
- All operations pass: try the bounded local-model experiment; still unverified.
- Server fails on SM75: keep llama.cpp / Ollama with an SM75-capable CUDA build
  as the local inference fallback. Compare identical models and report offload.
- Server works on stock: record that result and exact versions separately from
  any future Windows miniport testing or WSL virtualization verification.

We're trying to make the GPU useful, not win an argument with CUDA.
