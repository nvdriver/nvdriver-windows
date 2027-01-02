//! CPU-virtual and physical UpdatePageTable. Keep Windows pointer handling here and
//! hardware encoding in the OS-independent core.
use super::*;
use nv_win_core::mmu::update::{Entry, Error, Level, Policy, Segment, Tables, Update};

use paging::table::{Physical, Source};

struct CpuTable<'a> {
    input: Input<'a>,
    dst: *mut u64,
    ctx: *const WddmAdapterContext,
}

struct Input<'a>(&'a DxgkBuildPagingUpdatePageTable);
impl Source for Input<'_> {
    fn entry(&self, secondary: bool, index: u32) -> Entry {
        let ptr = if secondary {
            // Our current 47-bit four-level profile advertises a 4 KiB
            // source only. A missing 64 KiB bank is inactive in this layout.
            if self.0.p_page_table_entries_64kb.is_null() {
                return Entry::default();
            }
            self.0.p_page_table_entries_64kb
        } else {
            self.0.p_page_table_entries
        };
        // SAFETY: Windows supplies a DXGK_PTE per source entry, or only
        // entry zero when Repeat is set. The writer bounds the index.
        unsafe { ptr.add(index as usize).read() }
    }

    fn resolve(&self, id: u32) -> Segment {
        // Same two roles and GPU base addresses as fill_segment_descriptor4.
        // BAR1's CPU translated resource is not a GPU page-table base.
        Segment::resolve(
            id,
            segments::COUNT,
            15,
            u32::from(id == segments::APERTURE),
            0,
        )
    }

    fn record(&mut self, _address: u64, _bytes: u64) {
        // 14199b600 requires adapter +1A50 bit 4 and a resident range
        // bitmap. This adapter has no such bitmap enabled.
    }
}

impl Tables for CpuTable<'_> {
    fn source(&self, secondary: bool, index: u32) -> Entry {
        self.input.entry(secondary, index)
    }
    fn segment(&self, id: u32) -> Segment {
        self.input.resolve(id)
    }
    fn load(&self, word: usize) -> u64 {
        // SAFETY: only called on an entry already emitted into this table.
        unsafe { self.dst.add(word).read_volatile() }
    }

    fn store(&mut self, word: usize, value: u64) {
        // Keep the private mapping and its lock scope while this adapter
        // still uses a single hardware page as its level-three root.
        if self.input.0.page_table_level == 3 && word == crate::hw_exec::KMD_PD2_INDEX {
            // SAFETY: this CPU table must be resident throughout the DDI.
            let root = unsafe { MmGetPhysicalAddress(self.dst.cast()) };
            let _guard = unsafe { (&*(&raw const (*self.ctx).state_lock)).lock_raise_to_dpc() };
            let bound = unsafe {
                (&*(&raw const (*self.ctx).wddm_state))
                    .private_root_entry(root)
                    .unwrap_or(value)
            };
            unsafe { self.dst.add(word).write_volatile(bound) };
        } else {
            // SAFETY: the writer validates word capacity against the published
            // level geometry before issuing any write.
            unsafe { self.dst.add(word).write_volatile(value) };
        }
    }

    fn track(&mut self, address: u64, bytes: u64) {
        self.input.record(address, bytes)
    }
}

/// The caller holds both passive paging mutexes and supplies a live WDK
/// update union. Only entry pointers are followed, never hProcess or
/// hAllocation. No WDK pointer is retained after the callback.
pub(super) unsafe fn apply(
    ctx: *mut WddmAdapterContext,
    arg: &mut DxgkArgBuildPagingBuffer,
) -> Result<(), NtStatus> {
    let u = unsafe {
        arg.payload
            .as_ptr()
            .cast::<DxgkBuildPagingUpdatePageTable>()
            .read()
    };
    let level = match u.page_table_level {
        0 => Level::Leaf,
        1 => Level::Middle,
        2 | 3 => Level::Upper,
        _ => return Err(NtStatus::INVALID_PARAMETER),
    };
    let physical = match u.update_mode {
        0 => false,
        // 1419a32eb diagnoses physical levels above two. The CPU
        // profile still publishes a fourth level for its private mapping.
        2 if u.page_table_level <= 2 && u.page_table_address_lo as u32 == segments::LOCAL => true,
        _ => return Err(NtStatus::NOT_SUPPORTED),
    };
    let active = arg.multipass_offset < u.num_page_table_entries;
    if active
        && (u.p_page_table_entries.is_null()
            || !u.p_page_table_entries.is_aligned()
            || (level == Level::Middle && !u.p_page_table_entries_64kb.is_aligned()))
    {
        return Err(NtStatus::INVALID_PARAMETER);
    }
    let system = if u.h_process.is_null() {
        false
    } else {
        let _guard = unsafe { (&*(&raw const (*ctx).state_lock)).lock_raise_to_dpc() };
        unsafe { (&*(&raw const (*ctx).wddm_state)).system_mapping(u.h_process as usize) }
    };
    let request = Update {
        level,
        start: u.start_index,
        count: u.num_page_table_entries,
        progress: arg.multipass_offset,
        flags: u.flags,
        protection: u.driver_protection,
        allocation_offset: u.allocation_offset_in_bytes,
        first_va: u.first_pte_virtual_address,
    };
    // Chips other than architecture 1B0h keep the allocation kind 6, so
    // the flags of the policy have no effect there.
    let policy = Policy {
        system,
        ..Policy::CARD
    };
    if physical {
        // 14199e140, 1419a2de3. LOCAL has base zero. The two-segment
        // profile does not enable the optional adapter displacement.
        // No secondary placement or allocation association is available
        // on the unallocated branch. Never encode a guessed allocation kind.
        if !u.h_allocation.is_null()
            || active && level == Level::Middle && u.p_page_table_entries_64kb.is_null()
        {
            return Err(NtStatus::NOT_SUPPORTED);
        }
        let table = u.page_table_address_hi;
        let stride = if level == Level::Middle { 16 } else { 8 };
        let end = (u64::from(request.start) + u64::from(request.count)) * stride;
        let bar1_size = unsafe { (&raw const (*ctx).adapter.bar1.size).read() };
        let fb_bytes = unsafe { (&raw const (*ctx).fb_bytes).read() };
        if active
            && (end > 4096
                || table & 7 != 0
                || table.checked_add(end).is_none_or(|end| {
                    end > segments::local_bytes(segments::local_span(bar1_size, fb_bytes))
                }))
        {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        let args = Physical {
            table,
            request,
            policy,
            allocation: None,
            source: &mut Input(&u),
        };
        // SAFETY: VidMm retains the system context, source arrays and
        // disjoint private and writable DMA ranges until we return.
        let step = unsafe {
            build_dma_with(ctx, arg, |ctx, id, packet, out, private| {
                let buffer = {
                    let _guard = (&*(&raw const (*ctx).state_lock)).lock_raise_to_dpc();
                    (&mut *(&raw mut (*ctx).paging_batches))
                        .prepare_table(id, packet, out, private)?
                };
                let encoded = buffer.encode(args)?;
                let _guard = (&*(&raw const (*ctx).state_lock)).lock_raise_to_dpc();
                let step = encoded.commit(&mut *(&raw mut (*ctx).paging_batches))?;
                Ok((step.bytes, step))
            })
        }
        .map_err(NtStatus)?;
        arg.multipass_offset = step.written.progress;
        return if step.more {
            Err(NtStatus(0xc01e_0001u32 as i32))
        } else {
            Ok(())
        };
    }
    let dst = u.page_table_address_lo as *mut u64;
    if active && (dst.is_null() || !dst.is_aligned()) {
        return Err(NtStatus::INVALID_PARAMETER);
    }
    // 141994e80 refreshes the candidate even when the CPU does all
    // writes. A CPU-only callback may have no DMA or private allocation.
    if !arg.p_dma_buffer.is_null() || !arg.p_dma_buffer_private_data.is_null() {
        unsafe { build_page_dma(ctx, arg, None, None) }.map_err(NtStatus)?;
    }
    if !active {
        return Ok(());
    }
    // 621.47 1419b22a0 and 1419b1fb0. The allocation supplies B+7d for a
    // compression-eligible mapping and B+7e otherwise (1400a64d0). Usage
    // bit 25 takes the adapter +C18C path (`Policy::CARD`).
    let named = !u.h_allocation.is_null() && (level == Level::Middle || level == Level::Leaf);
    let mapped = if named {
        unsafe { allocation::Mapped::of(ctx, u.h_allocation) }
    } else {
        None
    };
    let alloc_placement = if named {
        let (kinds, usage, attr) = mapped.as_ref().map_or(
            (
                nv_win_core::wddm_state::allocation::kinds::PteKinds::PLAIN,
                0,
                8,
            ),
            |m| (m.kinds(), m.usage(), m.cache_attr()),
        );
        Some(nv_win_core::mmu::update::Placement::of(
            kinds.kinds,
            kinds.compressed,
            usage,
            attr,
        ))
    } else {
        None
    };
    let mut tables = CpuTable {
        input: Input(&u),
        dst,
        ctx: ctx.cast_const(),
    };
    // fill_page_table_level_desc currently publishes 4096 bytes for every
    // level. The 44-bit OS root spans multiple hardware pages on stock.
    let result = request
        .write_pages(
            &mut tables,
            4096 / size_of::<u64>(),
            policy,
            alloc_placement,
            mapped.as_ref().map(allocation::Mapped::pages),
        )
        .map_err(|e| match e {
            Error::Bounds => NtStatus::INVALID_PARAMETER,
            Error::MissingAllocation => NtStatus::NOT_SUPPORTED,
        })?;
    core::sync::atomic::fence(Ordering::SeqCst);
    crate::hw_exec::mark_pt_dirty();
    arg.multipass_offset = result.progress;
    Ok(())
}

/// DXGK_OPERATION_FLUSH_TLB, 621.01 141995cc0. Emit in order between
/// the updates and first consumer. The Windows root is the logical PD2
/// on the external path and cannot be encoded directly in MEM_OP_C.
#[inline(never)]
pub(super) unsafe fn flush(
    ctx: *mut WddmAdapterContext,
    arg: &mut DxgkArgBuildPagingBuffer,
) -> Result<(), NtStatusRaw> {
    let request = unsafe {
        arg.payload
            .as_ptr()
            .cast::<DxgkBuildPagingFlushTlb>()
            .read()
    };
    // native_preemption_for_model derives these fields from the probed
    // architecture, so every Blackwell2 chip passes. Older architectures need
    // their own verified producer. Never turn a missing channel into a BAR0
    // flush. dxgmms2 bugchecks 0x10E (0xB) on any failure returned here.
    let caps = unsafe { (&raw const (*ctx).preemption_caps).read() };
    if !caps.architecture_1b0 || !caps.wide_signal {
        return Err(NtStatus::NOT_SUPPORTED.raw());
    }
    let Some(system) = (unsafe { arg.h_system_context.cast::<WddmContextWrapper>().as_ref() })
    else {
        return Err(NtStatus::INVALID_PARAMETER.raw());
    };
    let handle = system.handle;
    if system.policy.class != 0 || system.node_ordinal != nv_win_core::wddm_state::PAGING_NODE {
        return Err(NtStatus::INVALID_PARAMETER.raw());
    }
    unsafe {
        build_dma_with(ctx, arg, |ctx, id, packet, dma, private| {
            let _guard = (&*(&raw const (*ctx).state_lock)).lock_raise_to_dpc();
            let state = &mut *(&raw mut (*ctx).wddm_state);
            let command = match state.channel_flush(
                handle,
                request.h_process as usize,
                request.start_virtual_address,
                request.end_virtual_address,
            ) {
                Some(cmd) => cmd,
                None => match state.channel_flush_global(handle) {
                    Some(cmd) => cmd,
                    None => {
                        // System paging context has no installed directory yet (e.g.
                        // before first SetRootPageTable). Never return INVALID_PARAMETER
                        // to VIDMM_GLOBAL::FlushGpuVaTlb, which bugchecks 0x10E (0xB).
                        klog::record(
                            b"FlshPre",
                            u64::from(handle),
                            request.h_process as u64,
                            request.start_virtual_address,
                            request.end_virtual_address,
                        );
                        return Ok((0, ()));
                    }
                },
            };
            let n = (&mut *(&raw mut (*ctx).paging_batches))
                .flush_channel(id, packet, command, dma, private)?;
            Ok((n, ()))
        })
    }
}
