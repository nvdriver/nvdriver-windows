// An offline responder built from the same Rust core used in the miniport.
#![deny(unsafe_code)]
// Only the platform adapter reads native counters.
#[allow(unsafe_code)]
mod host_cpu;
mod observe_private;
use nv_win_core::{
    rmapi::{fill_node_metadata, fill_umdriver_private_with_inventory},
    wddm_state::SCHEDULER_NODES,
};
use std::io::{self, BufRead, Write};
fn main() {
    let mut args = std::env::args().skip(1);
    let id = args.next().unwrap().parse::<u32>().unwrap();
    let mode = args.next().unwrap();
    let identity = observe_private::gb202();
    let cpu = host_cpu::capture();
    let physical_bytes = host_cpu::physical_bytes().unwrap_or_else(|| {
        eprintln!("Incomplete comparison. Cannot read total physical memory");
        std::process::exit(2)
    });
    if mode == "--workload" {
        let code = match observe_private::compare(
            io::stdin().lock(),
            id,
            None,
            &cpu,
            physical_bytes,
            |line| println!("{line}"),
        ) {
            Ok(0) => 0,
            Ok(_) => 1,
            Err(message) => {
                eprintln!("Incomplete comparison. {message}");
                2
            }
        };
        std::process::exit(code);
    }
    let luid = mode.parse::<u64>().unwrap();
    // Only the explicit adapter consistency test supplies compact
    // membership. A workload observation remains independent of the GPU.
    // The KMT caller is the controller process. Read its PID over the
    // same private pipe, independently of the driver's response.
    let mut pid = [0; 4];
    std::io::Read::read_exact(&mut io::stdin().lock(), &mut pid).unwrap();
    let pid = u32::from_le_bytes(pid);
    assert_ne!(pid, 0);
    let mut mask = [0; 16];
    std::io::Read::read_exact(&mut io::stdin().lock(), &mut mask).unwrap();
    let engines = nv_win_core::rmapi::engines::EngineInventory::from_compact_mask([
        u64::from_le_bytes(mask[..8].try_into().unwrap()),
        u64::from_le_bytes(mask[8..].try_into().unwrap()),
    ])
    .expect("Unexpected adapter engine identifiers");
    for input in io::stdin().lock().lines() {
        let line = input.unwrap();
        let (kind, n) = line.split_once(' ').unwrap();
        let value = n.parse::<u32>().unwrap();
        let mut data;
        match kind {
            "0" if value == 0xcdf8 => {
                data = vec![0u8; value as usize];
                fill_umdriver_private_with_inventory(
                    Some(identity),
                    1,
                    id,
                    &cpu,
                    &engines,
                    physical_bytes,
                    &mut data,
                )
                .unwrap();
                nv_win_core::rmapi::fill_private_empty_process_table(
                    Some(identity),
                    pid,
                    &mut data,
                );
                data[0xccac..0xccb4].copy_from_slice(&luid.to_le_bytes());
            }
            "25" if value < SCHEDULER_NODES => {
                data = vec![0u8; 0x4e];
                data[..4].copy_from_slice(&value.to_le_bytes());
                fill_node_metadata(value, false, &mut data[4..]).unwrap();
            }
            _ => panic!("unmodeled adapter query"),
        }
        io::stdout().write_all(&data).unwrap();
        io::stdout().flush().unwrap();
    }
}
