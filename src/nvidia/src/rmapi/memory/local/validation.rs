//! Ordinary class 40h constructor admission before accounting and heap selection.
//! The caller owns the client, ancestor and execution context. Duplication
//! takes a distinct constructor path.
use super::{put, wide, word, PLACEMENT};
use nv_win_abi::NvStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    Log,
    Check,
    Detail(NvStatus),
}

pub trait Context {
    /// Current execution context +28, signed. Missing context is an error.
    fn level(&mut self) -> Option<i32>;
    /// 1401AA340. Both global subordinate bytes +58/+59 must be set.
    fn global_override(&mut self) -> bool;
    /// 1402A13F0. Resolve the current ancestor's capability on demand.
    fn domain(&mut self) -> Result<bool, NvStatus>;
    fn domain_enabled(&self) -> bool;
    fn diagnostic(&mut self, site: u32, action: Report);
}

/// 14054CE24. The default comes from the selected ancestor's +1DC.
/// It applies even when the following validation fails.
pub fn admit(context: &mut impl Context, ancestor_mode: u32, p: &mut [u8; 128]) -> NvStatus {
    let primary = word(p, 24);
    if primary & PLACEMENT == 0 {
        put(p, 24, primary | ((ancestor_mode & 3) << 27));
    }
    let status = validate(context, p);
    if status != NvStatus::OK {
        context.diagnostic(0x273, Report::Detail(status));
    }
    status
}

/// 140938AB0. Keep the mutations preceding each error. Packet copyback
/// and the later primary/secondary policy checks are separate stages.
pub fn validate(context: &mut impl Context, p: &mut [u8; 128]) -> NvStatus {
    let Some(level) = context.level() else {
        context.diagnostic(0x30, Report::Check);
        return NvStatus(0x40);
    };
    if (level < 2 && word(p, 0x70) != 0) || wide(p, 0x40) == 0 {
        return NvStatus::INVALID_ARGUMENT;
    }
    let flags = (word(p, 8) & !0x0200_0000) | 0x8000;
    p[0x60..0x68].fill(0);
    put(p, 8, flags);
    if matches!(word(p, 0), 0 | 0xdeaf_0000..=0xdeaf_0003 | u32::MAX) {
        return NvStatus(0x39);
    }
    let secondary = word(p, 0x1c);
    if secondary & 0x80000 != 0 && !context.global_override() && level < 2 {
        return NvStatus(0x1b);
    }
    if matches!(word(p, 4), 3 | 5 | 8) {
        put(p, 0x1c, secondary | 0x40000);
    }
    if flags & 0x20000 == 0 && (wide(p, 0x30) != 0 || wide(p, 0x38) != 0) {
        context.diagnostic(0x8e, Report::Check);
        return NvStatus::INVALID_ARGUMENT;
    }
    let system = word(p, 0x18) & 0x0600_0000 != 0;
    if flags & 0x40000 != 0 && !system {
        context.diagnostic(0x98, Report::Log);
        return NvStatus::INVALID_ARGUMENT;
    }
    if secondary & 0x0800_0000 != 0 {
        if system {
            context.diagnostic(0x9f, Report::Detail(NvStatus(4)));
            return NvStatus::INVALID_ARGUMENT;
        }
        match context.domain() {
            Err(status) => {
                context.diagnostic(0xa3, Report::Detail(status));
                return status;
            }
            Ok(enabled) if enabled && context.domain_enabled() => {}
            Ok(_) => {
                context.diagnostic(0xa6, Report::Detail(NvStatus(4)));
                return NvStatus::INVALID_ARGUMENT;
            }
        }
    }
    if flags & 0x0408_0000 == 0x0408_0000 {
        put(p, 8, flags & !0x400);
    }
    NvStatus::OK
}
