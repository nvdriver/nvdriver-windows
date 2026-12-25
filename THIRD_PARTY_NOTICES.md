# Third-party notices

nvdriver-windows is licensed under the MIT License (see `LICENSE`). Parts of it
are written with reference to other open-source work. This file keeps the
notices those licences ask for.

## NVIDIA open-gpu-kernel-modules

Source: https://github.com/NVIDIA/open-gpu-kernel-modules (MIT; the kernel
interface layer there is dual MIT/GPLv2).

Some files in this repository take register names and offsets, class and
control numbers, structure layouts or the order of a hardware sequence from
that source. No file is copied from it. Where a file follows that source
closely, the file says so in its comments.

Files that currently refer to it:

- `kernel-wddm/src/gsp_session.rs`
- `kernel-wddm/src/hw_exec.rs`
- `src/nvidia/src/gpu/ga10x_gsp.rs`
- `src/nvidia/src/gpu/gsp_boot.rs`
- `src/nvidia/src/gpu/gsp_image.rs`
- `src/nvidia/src/gpu/gsp_live.rs`
- `src/nvidia/src/gpu/gsp_sequencer.rs`
- `src/nvidia/src/mmu.rs`
- `src/nvidia/src/rmapi/mod.rs`
- `src/nvidia/src/wddm_state.rs`

Notice:

```
Copyright (c) NVIDIA CORPORATION & AFFILIATES. All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a
copy of this software and associated documentation files (the "Software"),
to deal in the Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, sublicense,
and/or sell copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL
THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

## Adding to this file

A change that ports an algorithm, a table or a sequence from another project
adds the file to the list above (or a new section for a new source), and says
in the file's own comments which part follows which source. NVIDIA binaries,
firmware and decompiled code are never committed; see `AGENTS.md`.
