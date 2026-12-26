//! 621.01 singleton device, aperture zero and instance zero.
//! Window accesses and direct aperture accesses are mutually exclusive.
use super::{rejection, route, walk, List, Route, Validation, WindowAccess};

/// The platform owns the registration list, including the head, detached
/// list and active walker count. A walker pins its nodes across callbacks.
pub trait Observers: List {
    fn under_lock(&mut self, op: impl FnOnce(&mut Self));
    fn walkers(&self) -> u32;
    fn set_walkers(&mut self, n: u32);
    fn pending(&self) -> bool;
    fn clear_pending(&mut self);
    fn set_first(&mut self, key: Option<Self::Key>);
    fn set_next(&mut self, key: Self::Key, next: Option<Self::Key>);
    fn retired(&self) -> Option<Self::Key>;
    fn set_retired(&mut self, key: Self::Key);
}

pub trait WriteObservers: Observers {
    /// The callback receives the value before the width. Its result is ignored.
    /// The platform skips the invocation for a null callback.
    fn on_write(&mut self, key: Self::Key, offset: u32, value: u32, width: u32, flags: u32);
}

// 140327BA0. Splice out all marked registrations at the last exit.
// Save the successor before reusing the link for the secondary list.
fn retire(list: &mut impl Observers) {
    let mut previous = None;
    let mut item = list.first();
    while let Some(key) = item {
        item = list.next(key);
        if list.registration(key).flags & 4 == 0 {
            previous = Some(key);
            continue;
        }
        list.set_next(key, list.retired());
        list.set_retired(key);
        if let Some(prev) = previous {
            list.set_next(prev, item)
        } else {
            list.set_first(item)
        }
    }
}

fn pinned<L: Observers, T>(list: &mut L, action: impl FnOnce(&mut L) -> T) -> T {
    list.under_lock(|l| l.set_walkers(l.walkers().wrapping_add(1)));
    let result = action(list);
    list.under_lock(|l| {
        let remaining = l.walkers().wrapping_sub(1);
        l.set_walkers(remaining);
        if remaining == 0 && l.pending() {
            retire(l);
            l.clear_pending();
        }
    });
    result
}

/// 140327BF0 after context and list presence checks.
pub fn observe_read(list: &mut (impl Observers + super::Traversal), offset: u32) -> Option<u32> {
    pinned(list, |l| super::observe(l, offset))
}

/// 140327D90 after context and list presence checks. A set bit 1
/// suppresses the final store without stopping later callbacks.
pub fn observe_write(list: &mut impl WriteObservers, offset: u32, value: u32) -> bool {
    let (flags, _) = pinned(list, |l| {
        walk(l, offset, |l, key, prior| {
            l.on_write(key, offset, value, 32, prior);
            None
        })
    });
    flags & 2 != 0
}

pub trait WriteAperture: Validation + WriteObservers + WindowAccess {
    /// The provider retains its adapter and descriptor through this scope.
    fn scope(&mut self, enter: bool);
    fn redirect_write(&mut self, offset: u32, value: u32) -> bool;
    /// Increment the attempt counter, then resolve/cache descriptor zero.
    fn begin_write(&mut self);
    /// Bit 3 of the supplied thread context, false for a null context.
    fn observers_disabled(&self) -> bool;
    fn write_window(&mut self, relative: u32, value: u32);
    /// Reload the descriptor mapping and perform the DWORD store.
    fn store(&mut self, dword_index: u32, value: u32);
    fn barrier(&mut self);
}

fn checked(io: &mut impl WriteAperture, offset: u32, value: u32) {
    if io.redirect_write(offset, value) {
        return;
    }
    io.begin_write();
    if rejection(io, offset).is_some() {
        return;
    }
    if io.first().is_some() && !io.observers_disabled() && observe_write(io, offset, value) {
        return;
    }
    match route(io, offset) {
        Route::Aperture(index) => {
            io.store(index, value);
            io.barrier();
        }
        Route::Window(relative) => io.write_window(relative, value),
        Route::Consumed => {}
    }
}

/// 14012EF00, ordinary singleton scope. The outer operation has no
/// completion result. The counter includes rejected and intercepted writes.
pub fn write_gb202(io: &mut impl WriteAperture, offset: u32, value: u32) {
    io.scope(true);
    checked(io, offset, value);
    io.scope(false);
}
