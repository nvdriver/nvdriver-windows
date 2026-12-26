//! The process callback against synthetic adapters and process IDs.
use super::*;
use core::ptr::{from_mut, null_mut};
use nv_win_core::rmapi::rm_class::NV01_ROOT_CLIENT;
use nv_win_core::rmapi::RmServer;

/// The callback only looks at whether the creation info is null.
const CREATED: Pvoid = core::ptr::dangling_mut::<u64>().cast();

/// The host spinlock does not raise the simulated IRQL, which the nested one checks.
fn notify(pid: u64, create_info: Pvoid) {
    crate::host::set_irql(2);
    unsafe { on_process_notify(null_mut(), pid as usize as Handle, create_info) };
    crate::host::set_irql(0);
}

/// Allocates a root client through the NVOS21 escape and returns its status.
fn root(server: &mut RmServer, pid: u64) -> u32 {
    let mut packet = root_request();
    server
        .with_caller(pid, |s| s.dispatch_nvl_escape(None, &mut packet))
        .unwrap();
    u32::from_le_bytes(packet[0x48..0x4c].try_into().unwrap())
}

pub(crate) fn root_request() -> [u8; 0x50] {
    let mut packet = [0; 0x50];
    for (at, value) in [
        (0x00, nv_win_abi::wddm::NVL_ESC_SIGNATURE),
        (0x04, nv_win_abi::wddm::NVL_ESC_VERSION_1_2),
        (0x08, 0x50),
        (0x0c, nv_win_abi::wddm::NVL_ESC_CLIENT_SIGNATURE),
        (0x10, nv_win_abi::wddm::esc_id::RM_ALLOC_NVOS21),
        (0x3c, NV01_ROOT_CLIENT),
    ] {
        packet[at..at + 4].copy_from_slice(&u32::to_le_bytes(value));
    }
    packet
}

/// How many clients `pid` still has. Releases them.
fn left(server: &mut RmServer, pid: u64) -> usize {
    core::iter::from_fn(|| server.release_process_client(pid).then_some(())).count()
}

#[test]
fn exit_releases_the_clients_of_that_process_on_a_started_adapter() {
    WddmAdapterContext::with_test_adapter(|ctx| {
        const GONE: u64 = 0x1_0000_0001;
        const ALIVE: u64 = 0x1_0000_0002;
        let p = from_mut(ctx);
        let server = unsafe { &raw mut (*p).rm_server };
        for pid in [GONE, GONE, ALIVE] {
            assert_eq!(root(unsafe { &mut *server }, pid), 0);
        }
        // Not started yet, then a process creation with the same ID.
        notify(GONE, null_mut());
        add_adapter(p);
        add_adapter(p);
        notify(GONE, CREATED);
        assert!(unsafe { (*server).release_process_client(GONE) });

        notify(GONE, null_mut());
        assert_eq!(left(unsafe { &mut *server }, GONE), 0);

        // One removal is enough after the repeated add, and stops all access.
        remove_adapter(p);
        notify(ALIVE, null_mut());
        assert_eq!(left(unsafe { &mut *server }, ALIVE), 1);
    });
}

#[test]
fn a_thousand_exits_never_fill_the_client_table() {
    WddmAdapterContext::with_test_adapter(|ctx| {
        let p = from_mut(ctx);
        let server = unsafe { &raw mut (*p).rm_server };
        add_adapter(p);
        for pid in 0x2_0000_0000..0x2_0000_03e8 {
            assert_eq!(root(unsafe { &mut *server }, pid), 0);
            notify(pid, null_mut());
        }
        remove_adapter(p);
    });
}

#[test]
fn registration_is_idempotent() {
    use crate::host::PROCESS_CALLBACKS;
    unsafe {
        assert!(register().is_success() && register().is_success());
        assert_eq!(PROCESS_CALLBACKS.load(Ordering::Acquire), 1);
        unregister();
        unregister();
        assert_eq!(PROCESS_CALLBACKS.load(Ordering::Acquire), 0);
        assert!(register().is_success());
        unregister();
    }
}
