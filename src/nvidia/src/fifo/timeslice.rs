//! Channel-group member selection and accounting for _nv055564rm.
//! Keep the actual TSG lock and member references through selection and use.
use nv_win_abi::NvStatus;

pub struct Member {
    pub eligible: bool,
    pub remaining: u32,
    pub threshold: u32,
    pub limit: u32,
    pub selected_flag: bool,
    pub current_flag: bool,
    pub force_switch: bool,
    /// Runtime and accounting fields from member offsets 0x20, 0x28 and 0x30.
    pub runtime: u64,
    pub usage: u64,
    pub debt: u64,
}

pub struct Selection {
    pub current: u32,
    pub fixed: u32,
    pub elapsed: u32,
    pub charge: u32,
    pub usage_limit: u64,
    pub use_usage_scan: bool,
    pub use_fallback: bool,
    /// The real fallback scan cursor; u32::MAX starts before slot zero.
    pub fallback_cursor: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Diagnostic {
    NormalizeUsage,
    OverUsage { member: u32, fallback_scan: bool },
    NoCandidate { fallback_scan: bool },
}

/// Advance the original selector using the live ordered member list. The
/// extra member at index count has its own accounting and may be selected
/// when the fallback scan runs. Preserve it across calls.
pub fn select_member(
    policy: u32,
    state: &mut Selection,
    members: &mut [Member],
    fallback: &mut Member,
    mut diagnostic: impl FnMut(Diagnostic),
) -> Result<(), NvStatus> {
    match policy {
        1 => select_round_robin(&mut state.current, members),
        2 | 3 => {
            if state.use_fallback || state.use_usage_scan {
                let mut selected = scan_usage(policy, state, members, fallback, &mut diagnostic)?;
                if selected.is_none() {
                    diagnostic(Diagnostic::NormalizeUsage);
                    normalize_usage(members);
                    selected = scan_usage(policy, state, members, fallback, &mut diagnostic)?;
                }
                if let Some(index) = selected {
                    state.current = index;
                } else {
                    diagnostic(Diagnostic::NoCandidate {
                        fallback_scan: state.use_fallback,
                    });
                    if state.use_fallback {
                        state.current = members.len() as u32;
                    }
                }
            } else if let Some(index) = least_runtime(policy, state, members) {
                state.current = index;
            }
            if !state.use_fallback {
                let count = members.len();
                let selected = if state.current as usize == count {
                    fallback
                } else {
                    members
                        .get_mut(state.current as usize)
                        .ok_or(NvStatus::INVALID_ARGUMENT)?
                };
                update_quota(selected);
            }
        }
        4 => state.current = state.fixed,
        _ => state.current = 0,
    }
    Ok(())
}

fn least_runtime(policy: u32, state: &Selection, members: &[Member]) -> Option<u32> {
    let mut best = i64::MAX;
    let mut selected = None;
    for (index, member) in members.iter().enumerate() {
        if policy == 2 && !member.eligible {
            continue;
        }
        let elapsed = if index == state.current as usize {
            state.elapsed
        } else {
            0
        };
        let runtime = member.runtime.wrapping_add(u64::from(elapsed)) as i64;
        if runtime < best {
            best = runtime;
            selected = Some(index as u32);
        }
    }
    selected
}

fn update_quota(member: &mut Member) {
    if member.limit == 1 {
        member.selected_flag = false;
        return;
    }
    let reload = member.remaining == 0 || member.remaining > member.limit;
    let remaining = if reload {
        member.limit
    } else {
        member.remaining
    };
    member.remaining = remaining.wrapping_sub(1);
    member.selected_flag = reload || remaining > member.threshold;
}

fn normalize_usage(members: &mut [Member]) {
    let minimum = members
        .iter()
        .filter(|member| member.eligible)
        .map(|member| member.usage)
        .min()
        .unwrap_or(u64::MAX);
    for member in members {
        member.usage = if member.eligible {
            member.usage - minimum
        } else {
            0
        };
    }
}

fn debit(member: &mut Member, amount: u64) {
    let deficit = amount.saturating_sub(member.usage);
    member.usage = member.usage.saturating_sub(amount);
    member.debt = member.debt.wrapping_add(deficit);
}

fn charge_skip(members: &mut [Member], fallback: &mut Member, index: usize, state: &Selection) {
    if state.charge == 0 {
        return;
    }
    debit(&mut members[index], u64::from(state.charge));
    if state.use_fallback {
        let debt = core::mem::take(&mut members[index].debt);
        let discounted = debt - (debt >> 3);
        let distributed = discounted.min(0x50eaf7);
        debit(fallback, discounted - distributed);
        let share = distributed / members.len() as u64;
        for member in members {
            debit(member, share);
        }
    }
}

fn scan_usage(
    policy: u32,
    state: &mut Selection,
    members: &mut [Member],
    fallback: &mut Member,
    diagnostic: &mut impl FnMut(Diagnostic),
) -> Result<Option<u32>, NvStatus> {
    let count = members.len() as u32;
    if state.use_fallback && fallback.debt >= 1_000_000 {
        return Ok(Some(count));
    }
    let mut index = if state.use_fallback {
        state.fallback_cursor
    } else {
        state.current
    };
    for _ in 0..count {
        let next = index.wrapping_add(1);
        index = if state.use_fallback {
            if next == count {
                0
            } else {
                next
            }
        } else {
            next % count
        };
        let member = members
            .get(index as usize)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if state.use_fallback {
            state.fallback_cursor = index;
        } else if policy == 2 && !member.eligible {
            continue;
        }
        let over_limit = member.usage >= state.usage_limit;
        if !over_limit && (!state.use_fallback || member.eligible) {
            return Ok(Some(index));
        }
        if over_limit {
            diagnostic(Diagnostic::OverUsage {
                member: index,
                fallback_scan: state.use_fallback,
            });
        }
        charge_skip(members, fallback, index as usize, state);
        // The original only checks the fallback debt immediately on this
        // particular skipped-member branch.
        if state.use_fallback && !over_limit && fallback.debt >= 1_000_000 {
            return Ok(Some(count));
        }
    }
    Ok(None)
}

/// Advance over eligible members and update the original quota for each
/// examined candidate. The owner supplies the live ordered member array.
pub fn select_round_robin(current: &mut u32, members: &mut [Member]) {
    let count = members.len();
    if count == 0 {
        return;
    }
    let mut index = *current;
    for _ in 0..count {
        index = (index.wrapping_add(1) as usize % count) as u32;
        let member = &mut members[index as usize];
        if !member.eligible {
            continue;
        }
        if member.limit == 1 {
            member.selected_flag = false;
            *current = index;
            return;
        }

        let reload = member.remaining == 0 || member.remaining > member.limit;
        let remaining = if reload {
            member.limit
        } else {
            member.remaining
        };
        member.remaining = remaining.wrapping_sub(1);
        let above_threshold = remaining > member.threshold;
        if index == 0 || (!reload && !above_threshold) {
            member.selected_flag = reload || above_threshold;
            *current = index;
            return;
        }
    }
}

/// _nv015990rm tests an index change, the selected member's forced update
/// byte, and the XOR of selected/current flags. A member may require a switch
/// even when the numeric index stays identical.
pub fn needs_switch(previous: u32, selected: u32, members: &[Member]) -> Result<bool, NvStatus> {
    if previous != selected {
        return Ok(true);
    }
    let member = members
        .get(selected as usize)
        .ok_or(NvStatus::INVALID_ARGUMENT)?;
    Ok(member_requires_switch(member))
}

pub(super) fn member_requires_switch(member: &Member) -> bool {
    member.force_switch || member.selected_flag != member.current_flag
}

#[cfg(test)]
#[path = "timeslice_tests.rs"]
mod tests;
