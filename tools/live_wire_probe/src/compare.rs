//! Compare a single GB202 WDDM adapter with an independent in-memory RM server.
//! Fixed-size queries, setup and rejection checks on the temporary client only.
#[path = "../../host_cpu.rs"]
mod host_cpu;
#[path = "../../observe_private.rs"]
mod observe_private;
use super::*;
use nv_win_core::rmapi::RmServer;

const DEV: u32 = 0x1001;
const SUB: u32 = 0x2001;
const QUERIES: [(u32, u32, usize); 5] = [
    (DEV, 0x801402, 3),
    (DEV, 0x801307, 3),
    (DEV, 0x801713, 2),
    (DEV, 0x801109, 48),
    (SUB, 0x20801315, 16),
];

// Stock 621.01 method descriptors 0x140ebc600 and 0x140ebbe80.
// Match the single-index PCIe loop at 0x14196a930 and the 69-entry
// framebuffer inventory. Use a flat V2 list in the probe, never a pointer.
const BUS: u32 = 0x20801823;
const FB: u32 = 0x20801303;

struct Query {
    object: u32,
    cmd: u32,
    size: usize,
    indices: std::ops::Range<u32>,
}

fn queries() -> impl Iterator<Item = Query> {
    QUERIES
        .into_iter()
        .map(|(object, cmd, size)| Query {
            object,
            cmd,
            size,
            indices: 0..0,
        })
        .chain((0..52).map(|i| Query {
            object: SUB,
            cmd: BUS,
            size: 0x1a4,
            indices: i..i + 1,
        }))
        .chain([Query {
            object: SUB,
            cmd: FB,
            size: 0x404,
            indices: 0..69,
        }])
}

type Result<T> = std::result::Result<T, String>;

trait Target {
    fn send(&mut self, request: &mut [u8]) -> Result<()>;
}

struct Live {
    handle: Handle,
    adapter: u32,
}

impl Drop for Live {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

impl Target for Live {
    fn send(&mut self, request: &mut [u8]) -> Result<()> {
        let n = send_admin_escape(self.handle, self.adapter, request)
            .map_err(|e| format!("Windows error {e}"))?;
        if n as usize != request.len() + NvAdminIoctlHeader::SIZE {
            return Err(format!("Unexpected reply size {n}"));
        }
        Ok(())
    }
}

impl Target for RmServer {
    fn send(&mut self, request: &mut [u8]) -> Result<()> {
        let n = self
            .dispatch_nvl_escape(None, request)
            .map_err(|s| format!("Core error {:#x}", s.0))?;
        if n != request.len() {
            return Err("Incomplete core reply".into());
        }
        Ok(())
    }
}

fn request<T: Wire>(
    target: &mut impl Target,
    kind: u32,
    header: T,
    size: usize,
) -> Result<(T, Vec<u8>)> {
    request_with_input(target, kind, header, &vec![0; size])
}

fn request_with_input<T: Wire>(
    target: &mut impl Target,
    kind: u32,
    header: T,
    input: &[u8],
) -> Result<(T, Vec<u8>)> {
    let size = input.len();
    let base = NVL_ESC_HEADER_BYTES + T::SIZE;
    let mut buffer = vec![0; base + size];
    make_nvl_header(kind, buffer.len() as u32, 0)
        .encode(&mut buffer[..NVL_ESC_HEADER_BYTES])
        .map_err(|_| "Envelope encoding failed")?;
    header
        .encode(&mut buffer[NVL_ESC_HEADER_BYTES..base])
        .map_err(|_| "Header encoding failed")?;
    buffer[base..].copy_from_slice(input);
    target.send(&mut buffer)?;
    let ack =
        NvlEscapeHeader::decode(&buffer[..NVL_ESC_HEADER_BYTES]).map_err(|_| "Invalid envelope")?;
    if ack.size as usize != buffer.len() || ack.escape_id != kind || ack.reserved1[2] != 1 {
        return Err(format!("Missing acknowledgement for {kind:#x}"));
    }
    let result = T::decode(&buffer[NVL_ESC_HEADER_BYTES..base]).map_err(|_| "Invalid reply")?;
    Ok((result, buffer.split_off(base)))
}

// Release the entire client hierarchy even on setup, transport and comparison errors.
fn with_client<T: Target, R>(
    target: &mut T,
    work: impl FnOnce(&mut T, u32) -> Result<R>,
) -> Result<R> {
    let mut returned = 0u32;
    let (root, _) = request(
        target,
        esc_id::RM_ALLOC_NVOS21,
        RmAlloc21 {
            h_root: 0,
            h_parent: 0,
            h_new: 0,
            class: NV01_ROOT_CLIENT,
            params: (&raw mut returned) as u64,
            status: 0,
            _pad: 0,
        },
        0,
    )?;
    let id = [returned, root.h_root, root.h_new]
        .into_iter()
        .find(|x| *x != 0)
        .unwrap_or(0);
    if root.status != 0 || id == 0 {
        return Err(format!("Cannot open RM client ({:#x})", root.status));
    }
    let result = (|| {
        for (parent, object, class, size) in [
            (id, DEV, NV01_DEVICE_0, 56),
            (DEV, SUB, NV20_SUBDEVICE_0, 4),
        ] {
            let (allocated, _) = request(
                target,
                esc_id::RM_ALLOC_INLINE,
                RmAllocInlineHeader {
                    h_root: id,
                    h_parent: parent,
                    h_new: object,
                    class,
                    params_size: size,
                    status: 0,
                },
                size as usize,
            )?;
            if allocated.status != 0 {
                return Err(format!(
                    "Class {class:#x} setup failed ({:#x})",
                    allocated.status
                ));
            }
        }
        work(target, id)
    })();
    let (free, _) = request(
        target,
        esc_id::RM_FREE,
        RmFree {
            h_root: id,
            h_parent: id,
            h_object: id,
            status: 0,
        },
        0,
    )?;
    if free.status != 0 {
        return Err(format!("RM free failed ({:#x})", free.status));
    }
    result
}

fn query(target: &mut impl Target, client: u32, q: &Query) -> Result<(u32, Vec<u8>)> {
    let (cmd, object, n) = (q.cmd, q.object, q.size);
    let indices = &q.indices;
    let mut input = vec![0; n];
    if !indices.is_empty() {
        input[..4].copy_from_slice(&(indices.len() as u32).to_le_bytes());
        for (i, index) in indices.clone().enumerate() {
            input[4 + 8 * i..8 + 8 * i].copy_from_slice(&index.to_le_bytes());
        }
    }
    let (status, values) = control(target, client, object, cmd, &input)?;
    if status == 0
        && !indices.is_empty()
        && (values[..4] != input[..4]
            || (0..indices.len()).any(|i| {
                let offset = 4 + 8 * i;
                values[offset..offset + 4] != input[offset..offset + 4]
            }))
    {
        return Err(format!("Incomplete or reordered list for {cmd:#x}"));
    }
    Ok((status, values))
}

fn control(
    target: &mut impl Target,
    client: u32,
    object: u32,
    cmd: u32,
    input: &[u8],
) -> Result<(u32, Vec<u8>)> {
    let n = input.len();
    let (reply, values) = request_with_input(
        target,
        esc_id::RM_CONTROL_INLINE,
        RmControlInlineHeader {
            h_client: client,
            h_object: object,
            cmd,
            params_size: n as u32,
            status: 0,
        },
        input,
    )?;
    if reply.cmd != cmd || reply.params_size as usize != n {
        return Err(format!("Wrong command or size for query {cmd:#x}"));
    }
    Ok((reply.status, values))
}

// Flat controls used by the 621.01 topology builder at 0x141943719 and
// 0x14194383e. Only replies cross the pipe. The reference can never supply
// data to the installed driver, including the follow-up engine selection.
const IDS: u32 = 0x20800170;
const ATTR: u32 = 0x20800184;
const SLOTS: usize = 84;
const ROW: usize = 4 * SLOTS;
type Reply = (u32, Vec<u8>);
// Locate the render adapter, including on a display-only virtual desktop.
// Keep only LUID and membership. Close all handles on ambiguous results.
fn compact_mask() -> Result<[u64; 2]> {
    adapter_inputs().map(|(_, bits)| bits)
}

fn adapter_inputs() -> Result<(u64, [u64; 2])> {
    read_adapter(|_, _| Ok(()))
}

fn read_adapter(mut visit: impl FnMut(u32, &[u8]) -> Result<()>) -> Result<(u64, [u64; 2])> {
    let mut req = D3dkmtEnumAdapters2 {
        num_adapters: 0,
        _pad: 0,
        p_adapters: core::ptr::null_mut(),
    };
    if unsafe { D3DKMTEnumAdapters2(&mut req) } != 0 || !(1..=64).contains(&req.num_adapters) {
        return Err("No adapter count".into());
    }
    let mut list = vec![D3dkmtAdapterInfo::default(); req.num_adapters as usize];
    req.p_adapters = list.as_mut_ptr();
    let status = unsafe { D3DKMTEnumAdapters2(&mut req) };
    let mut ok = status == 0 && req.num_adapters as usize <= list.len();
    let mut mask = None;
    let mut why = format!("GB202 render adapter not found (enumeration {status:#x})");
    for a in list.into_iter().filter(|a| a.h_adapter != 0) {
        let mut ids = [0; size_of::<D3dkmtPhysicalAdapterDeviceIds>()];
        let mut ty = [0; 4];
        if ok
            && query_adapter_info_raw(a.h_adapter, 15, &mut ty) == 0
            && ty[0] & 0x45 == 1
            && query_adapter_info_raw(a.h_adapter, 31, &mut ids) == 0
            && ids[4..8] == 0x10deu32.to_le_bytes()
            && ids[8..12] == 0x2b85u32.to_le_bytes()
        {
            let mut data = [0; 0x40d];
            let st = query_adapter_info_raw(a.h_adapter, 0, &mut data);
            ok = st == 0 && mask.is_none() && data[0x10..0x14] == 2u32.to_le_bytes();
            if !ok {
                why = if mask.is_some() {
                    "Ambiguous GB202 render adapters".into()
                } else if st != 0 {
                    format!("Compact query failed {st:#x}")
                } else {
                    "Unexpected compact layout".into()
                };
            }
            if ok {
                if let Err(e) = visit(a.h_adapter, &data) {
                    ok = false;
                    why = e;
                }
            }
            if ok {
                let luid = u64::from(a.luid_low) | (u64::from(a.luid_high as u32) << 32);
                mask = Some((
                    luid,
                    [
                        u64::from_le_bytes(data[0x1c..0x24].try_into().unwrap()),
                        u64::from_le_bytes(data[0x24..0x2c].try_into().unwrap()),
                    ],
                ));
            }
        }
        let close = D3dkmtCloseAdapter {
            h_adapter: a.h_adapter,
        };
        if unsafe { D3DKMTCloseAdapter(&close) } != 0 {
            ok = false;
            why = "Failed to close KMT adapter".into();
        }
    }
    mask.filter(|_| ok).ok_or(why)
}

struct Inventory {
    mask: [u64; 2],
    ids: Reply,
    attrs: Option<Reply>,
}
fn engines(target: &mut impl Target, mask: [u64; 2]) -> Result<Inventory> {
    with_client(target, |t, id| {
        let ids = control(t, id, SUB, IDS, &[0; ROW + 4])?;
        let attrs = if ids.0 == 0 {
            let count = u32::from_le_bytes(ids.1[..4].try_into().unwrap()) as usize;
            if count == 0 || count > SLOTS {
                return Err("Invalid engine count".into());
            }
            let mut input = [0; ROW * 3];
            input[..ROW].copy_from_slice(&ids.1[4..]);
            let reply = control(t, id, SUB, ATTR, &input)?;
            if reply.0 == 0 && reply.1[..ROW] != input[..ROW] {
                return Err("Attribute query changed the selector array".into());
            }
            Some(reply)
        } else {
            None
        };
        Ok(Inventory { ids, attrs, mask })
    })
}

fn require_pipe(handle: Handle) -> Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileType(file: Handle) -> u32;
    }
    if unsafe { GetFileType(handle) } != 3 {
        return Err("Expected a pipe".into());
    }
    Ok(())
}
fn send_reference(live: &mut impl Target, bus: u8) -> Result<usize> {
    use std::io::Write;
    use std::os::windows::io::AsRawHandle;
    let mut out = std::io::stdout().lock();
    require_pipe(out.as_raw_handle())?;
    let inv = engines(live, compact_mask()?)?;
    let mut packet = vec![b'G', b'B', 2, bus];
    for word in inv.mask {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    for (status, data) in std::iter::once(inv.ids).chain(inv.attrs) {
        packet.extend_from_slice(&status.to_le_bytes());
        packet.extend_from_slice(&data);
    }
    out.write_all(&packet)
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())?;
    Ok(0)
}
fn parse_reference(bus: u8, packet: &[u8]) -> Result<Inventory> {
    let head = 8 + 4 + ROW + 16;
    if packet.len() < head || packet[..4] != [b'G', b'B', 2, bus] {
        return Err("Incorrect reference header or PCI bus".into());
    }
    let decode = |p: &[u8]| {
        (
            u32::from_le_bytes(p[..4].try_into().unwrap()),
            p[4..].to_vec(),
        )
    };
    let mask = [
        u64::from_le_bytes(packet[4..12].try_into().unwrap()),
        u64::from_le_bytes(packet[12..20].try_into().unwrap()),
    ];
    let ids = decode(&packet[20..head]);
    let attrs = match (ids.0 == 0, packet.len() - head) {
        (false, 0) => None,
        (true, n) if n == 4 + 3 * ROW => {
            let attrs = decode(&packet[head..]);
            let count = u32::from_le_bytes(ids.1[..4].try_into().unwrap()) as usize;
            if !(1..=SLOTS).contains(&count) || (attrs.0 == 0 && attrs.1[..ROW] != ids.1[4..]) {
                return Err("Invalid reference inventory".into());
            }
            Some(attrs)
        }
        _ => return Err("Reference length mismatch".into()),
    };
    Ok(Inventory { ids, attrs, mask })
}
fn read_reference(bus: u8) -> Result<Inventory> {
    use std::io::Read;
    use std::os::windows::io::AsRawHandle;
    let input = std::io::stdin().lock();
    require_pipe(input.as_raw_handle())?;
    let mut packet = Vec::new();
    input
        .take((33 + 4 * ROW) as u64)
        .read_to_end(&mut packet)
        .map_err(|e| e.to_string())?;
    parse_reference(bus, &packet)
}

fn delta(
    cmd: u32,
    (ls, x): &Reply,
    (rs, y): &Reply,
    source: &str,
    emit: &mut impl FnMut(String),
) -> Result<usize> {
    if ls != rs {
        emit(format!("{cmd:#010x} status live {ls:#x} {source} {rs:#x}"));
        return Ok(1);
    }
    if *ls != 0 {
        return Err(format!("Both failed {cmd:#010x} with {ls:#x}"));
    }
    let expected = if cmd == IDS { 4 + ROW } else { ROW * 3 };
    if x.len() != expected || y.len() != expected {
        return Err("Wrong engine reply length".into());
    }
    for (i, (a, b)) in x.chunks_exact(4).zip(y.chunks_exact(4)).enumerate() {
        if a == b {
            continue;
        }
        let a = u32::from_le_bytes(a.try_into().unwrap());
        let b = u32::from_le_bytes(b.try_into().unwrap());
        let field = match (cmd, i) {
            (IDS, 0) => "count".into(),
            (IDS, _) => format!("engine[{}]", i - 1),
            _ => format!("property{}[{}]", 8 + i / SLOTS, i % SLOTS),
        };
        emit(format!(
            "{cmd:#010x} {field} +{:#x} live {a:#x} {source} {b:#x}",
            4 * i
        ));
    }
    Ok(usize::from(x != y))
}

fn compare_engines(
    live: &mut impl Target,
    shadow: &mut RmServer,
    reference: Option<Inventory>,
    mut emit: impl FnMut(String),
) -> Result<(usize, usize)> {
    let mask = compact_mask()?;
    let left = engines(live, mask)?;
    let source = if reference.is_some() {
        "reference"
    } else {
        "shadow"
    };
    let right = if let Some(other) = reference {
        other
    } else {
        shadow.engines = nv_win_core::rmapi::engines::EngineInventory::from_compact_mask(mask)
            .map_err(|_| {
                "Cannot reconstruct an unambiguous engine order from compact KMT membership"
            })?;
        with_client(shadow, |t, id| {
            let ids = control(t, id, SUB, IDS, &[0; ROW + 4])?;
            // Deliver the identical request to the independent CPU model even
            // when its own enumeration would have selected other engines.
            let attrs = if left.ids.0 == 0 {
                let mut input = [0; ROW * 3];
                input[..ROW].copy_from_slice(&left.ids.1[4..]);
                Some(control(t, id, SUB, ATTR, &input)?)
            } else {
                None
            };
            Ok(Inventory { ids, attrs, mask })
        })?
    };
    let mut n = delta(IDS, &left.ids, &right.ids, source, &mut emit)?;
    if source == "reference" {
        for (i, (&a, b)) in left.mask.iter().zip(right.mask).enumerate() {
            if a != b {
                emit(format!(
                    "compact mask +{:#x} live {a:#x} reference {b:#x}",
                    0x1c + i * 8
                ));
            }
        }
        n += usize::from(left.mask != right.mask);
    }
    if source == "reference" && left.ids.1[4..] != right.ids.1[4..] {
        // Refuse to compare attributes obtained with different selectors.
        return Ok((1, n));
    }
    match (left.attrs, right.attrs) {
        (Some((0x1b, _)), Some((0x1b, _))) => {
            // Expected denial from a user-mode client. No properties returned.
            println!("Coverage includes one matching access denial, zero property payloads");
            Ok((2, n))
        }
        (Some(a), Some(b)) => Ok((2, n + delta(ATTR, &a, &b, source, &mut emit)?)),
        _ => Ok((1, n)),
    }
}

#[cfg(test)]
#[test]
fn only_engine_deltas_and_complete_pairs() {
    let mut packet = vec![b'G', b'B', 2, 9];
    packet.resize(32 + 4 * ROW, 0);
    packet[24] = 1;
    packet[28] = 1;
    packet[32 + ROW] = 1;
    let inv = parse_reference(9, &packet).unwrap();
    assert!(parse_reference(8, &packet).is_err());
    assert!(parse_reference(9, &packet[1..]).is_err());
    assert!(parse_reference(9, &packet[..packet.len() - 1]).is_err());
    let mut out = vec![];
    let mut changed = inv.attrs.unwrap();
    assert_eq!(
        delta(ATTR, &changed, &changed, "reference", &mut |_| panic!()),
        Ok(0)
    );
    let original = changed.clone();
    changed.1[ROW * 2 + 4] = 3;
    assert_eq!(
        delta(ATTR, &changed, &original, "reference", &mut |s| out.push(s)),
        Ok(1)
    );
    assert_eq!(
        out,
        ["0x20800184 property10[1] +0x2a4 live 0x3 reference 0x0"]
    );
    packet[32 + ROW] = 2;
    assert!(parse_reference(9, &packet).is_err());
    packet.push(0);
    assert!(parse_reference(9, &packet).is_err());
}

fn compare(
    live: &mut impl Target,
    shadow: &mut impl Target,
    first_difference: bool,
    mut emit: impl FnMut(String),
) -> Result<(usize, usize)> {
    with_client(live, |left, a| {
        with_client(shadow, |right, b| {
            let mut differences = 0;
            let mut paired = 0;
            for q in queries() {
                let cmd = q.cmd;
                let label = if cmd == BUS {
                    format!("{cmd:#010x}[{:#x}]", q.indices.start)
                } else {
                    format!("{cmd:#010x}")
                };
                let (ls, x) = query(left, a, &q)?;
                let (rs, y) = query(right, b, &q)?;
                paired += 1;
                if ls != rs {
                    emit(format!("{label} status live {ls:#x} shadow {rs:#x}"));
                    differences += 1;
                } else if ls != 0 {
                    return Err(format!("Both queries failed for {cmd:#x} ({ls:#x})"));
                } else if x != y {
                    differences += 1;
                    for (i, (u, v)) in x.iter().zip(y.iter()).enumerate() {
                        if u != v {
                            emit(format!("{label} +{i:#04x} live {u:02x} shadow {v:02x}"));
                        }
                    }
                }
                if first_difference && differences > 0 {
                    break;
                }
            }
            Ok((paired, differences))
        })
    })
}

// NV0000_CTRL_CMD_SYSTEM_GET_CPU_INFO, stock 621.01 at 0x1402dda60.
// The CPU name is private. Only report whether it differs.
fn compare_cpu(
    live: &mut impl Target,
    shadow: &mut impl Target,
    mut emit: impl FnMut(String),
) -> Result<usize> {
    fn fetch(target: &mut impl Target) -> Result<(u32, Vec<u8>)> {
        with_client(target, |t, id| {
            query(
                t,
                id,
                &Query {
                    object: id,
                    cmd: 0x102,
                    size: 0x6c,
                    indices: 0..0,
                },
            )
        })
    }
    let (l, a) = fetch(live)?;
    let (r, b) = fetch(shadow)?;
    if l != r {
        emit(format!("0x102 status live {l:#x} shadow {r:#x}"));
        return Ok(1);
    }
    if l != 0 {
        return Err(format!("Both CPU controls failed {l:#x}"));
    }
    let mut n = 0;
    for (name, offset) in [
        ("type", 0),
        ("capabilities", 4),
        ("mhz", 8),
        ("l1_kib", 12),
        ("other_cache_kib", 16),
        ("line_bytes", 20),
        ("processors", 24),
        ("cores", 28),
        ("family", 0x54),
        ("model", 0x58),
        ("stepping", 0x5c),
        ("leaf4_cores", 0x60),
        ("platform", 0x64),
        ("device_result", 0x68),
    ] {
        let x = u32::from_le_bytes(a[offset..offset + 4].try_into().unwrap());
        let y = u32::from_le_bytes(b[offset..offset + 4].try_into().unwrap());
        if x != y {
            n += 1;
            emit(format!(
                "0x102 {name} +{offset:#x} live {x:#x} shadow {y:#x}"
            ));
        }
    }
    if a[32..0x54] != b[32..0x54] {
        emit("0x102 CPU name differs".into());
        n += 1;
    }
    Ok(n)
}

// Read-only NVOS54. The only inputs are public copy IDs, GPFIFO B,
// and selector zero. Inspect the partner hypothesis independently of
// whether the hardware mask or partitioning policy takes precedence.
const PARTNERS: u32 = 0x20800147;
const COPY: u64 = 0x3ff0_0000_0007_fe00;
const PARTNER_BYTES: usize = 0x90;

fn partner_list(live: &mut Live, client: u32, engine: u32) -> Result<Reply> {
    let mut data = [0u8; PARTNER_BYTES];
    data[..4].copy_from_slice(&engine.to_le_bytes());
    data[4..8].copy_from_slice(&0xca6fu32.to_le_bytes());
    let header = nv_win_abi::RmControl {
        h_client: client,
        h_object: SUB,
        cmd: PARTNERS,
        flags: 0,
        params: data.as_mut_ptr() as u64,
        params_size: PARTNER_BYTES as u32,
        status: 0,
    };
    let (reply, _) = request(live, esc_id::RM_CONTROL, header, 0)?;
    if reply.cmd != PARTNERS
        || reply.params_size as usize != PARTNER_BYTES
        || reply.h_client != client
        || reply.h_object != SUB
    {
        return Err("Incorrect partner header".into());
    }
    let mut values = Vec::new();
    if reply.status == 0 {
        let count = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
        if count > 32
            || data[..4] != engine.to_le_bytes()
            || data[4..8] != 0xca6fu32.to_le_bytes()
            || data[8..12] != [0; 4]
        {
            return Err("Invalid partner list".into());
        }
        values.extend_from_slice(&data[16..16 + 4 * count]);
    }
    Ok((reply.status, values))
}

fn partner_packet(live: &mut Live, bus: u8) -> Result<usize> {
    use std::{io::Write, os::windows::io::AsRawHandle};
    let mut out = std::io::stdout().lock();
    require_pipe(out.as_raw_handle())?;
    let selected = compact_mask()?[0] & COPY;
    if selected == 0 {
        return Err("No copy engines".into());
    }
    let mut bytes = vec![b'C', b'E', 1, bus];
    bytes.extend_from_slice(&selected.to_le_bytes());
    with_client(live, |t, client| {
        for id in (0..64).filter(|i| selected & (1u64 << i) != 0) {
            let (status, values) = partner_list(t, client, id)?;
            if status != 0 {
                return Err(format!(
                    "Partner request for engine {id} failed {status:#x}"
                ));
            }
            bytes.push((values.len() / 4) as u8);
            bytes.extend_from_slice(&values);
        }
        Ok(())
    })?;
    out.write_all(&bytes)
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())?;
    Ok(0)
}

fn decode_partners(bus: u8, bytes: &[u8]) -> Result<Vec<(u32, &[u8])>> {
    if bytes.len() < 12 || bytes[..4] != [b'C', b'E', 1, bus] {
        return Err("Bad partner header".into());
    }
    let selected = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
    if selected == 0 || selected & !COPY != 0 {
        return Err("Invalid copy selection".into());
    }
    let mut data = &bytes[12..];
    let mut records = Vec::new();
    for id in (0..64).filter(|i| selected & (1u64 << i) != 0) {
        let (&count, tail) = data.split_first().ok_or("Missing partner count")?;
        let (values, rest) = tail
            .split_at_checked(usize::from(count) * 4)
            .ok_or("Short partner list")?;
        if count > 32
            || values
                .chunks_exact(4)
                .any(|v| !(1..SLOTS as u32).contains(&u32::from_le_bytes(v.try_into().unwrap())))
        {
            return Err("Invalid partner reference".into());
        }
        records.push((id, values));
        data = rest;
    }
    if !data.is_empty() {
        return Err("Trailing partner bytes".into());
    }
    Ok(records)
}

fn gr_associated(values: &[u8]) -> bool {
    values
        .chunks_exact(4)
        .any(|v| (1..=8).contains(&u32::from_le_bytes(v.try_into().unwrap())))
}

fn compare_partners(live: &mut Live, bus: u8) -> Result<usize> {
    use std::{io::Read, os::windows::io::AsRawHandle};
    let input = std::io::stdin().lock();
    require_pipe(input.as_raw_handle())?;
    let mut bytes = Vec::new();
    input
        .take(13 + 20 * 129)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let records = decode_partners(bus, &bytes)?;
    let visible = compact_mask()?[0] & COPY;
    let mut n = 0;
    let mut tested = 0;
    let mut exceptions = 0;
    let mut hidden = 0;
    with_client(live, |t, client| {
        for &(id, expected) in &records {
            let (status, data) = partner_list(t, client, id)?;
            if status != 0 {
                println!("0x20800147 engine {id} status live {status:#x} reference 0");
                n += 1;
                continue;
            }
            if data != expected {
                println!(
                    "0x20800147 engine {id} partner IDs differ, counts live {} reference {}",
                    data.len() / 4,
                    expected.len() / 4
                );
                n += 1;
            }
            let absent = visible & (1u64 << id) == 0;
            let predicted = id != 9 && gr_associated(&data);
            tested += 1;
            hidden += usize::from(absent);
            if predicted != absent {
                exceptions += 1;
                println!("Partner hypothesis disagrees for engine {id}, predicted hidden {predicted}, observed hidden {absent}");
            }
        }
        Ok(())
    })?;
    println!("Compared {} partner controls, {n} differing replies. Tested {tested} lists, {hidden} hidden engines, {exceptions} exceptions to partner hypothesis",records.len());
    Ok(n + exceptions)
}

#[test]
fn bounded_partner_records() {
    let mut bytes = vec![b'C', b'E', 1, 4];
    bytes.extend_from_slice(&((1u64 << 9) | (1u64 << 61)).to_le_bytes());
    bytes.extend([0, 2, 19, 0, 0, 0, 8, 0, 0, 0]);
    let rows = decode_partners(4, &bytes).unwrap();
    assert_eq!((rows[0].0, rows[1].0), (9, 61));
    assert!(!gr_associated(rows[0].1));
    assert!(gr_associated(rows[1].1));
    assert!(!gr_associated(&9u32.to_le_bytes()));
    assert!(decode_partners(4, &bytes[..bytes.len() - 1]).is_err());
    bytes[4] = 1;
    assert!(decode_partners(4, &bytes).is_err());
}

// Diagnostic: 0x14012b250 accepts a candidate only if a count-only
// supported-class lookup succeeds with a nonzero count. Check the
// necessary condition via 0x1404a9710, never supply a class list.
fn compare_classes(live: &mut Live, extra: u64) -> Result<usize> {
    if extra & !COPY != 0 {
        return Err("Expected only base copy engines".into());
    }
    let visible = compact_mask()?[0] & COPY;
    let selected = visible | extra;
    if selected == 0 {
        return Err("No selected engines".into());
    }
    let mut n = 0;
    let mut checked = 0;
    with_client(live, |t, client| {
        for id in (0u32..64).filter(|i| selected & (1u64 << i) != 0) {
            let mut data = [0u8; 16];
            data[..4].copy_from_slice(&id.to_le_bytes());
            let request_header = nv_win_abi::RmControl {
                h_client: client,
                h_object: SUB,
                cmd: 0x20800124,
                flags: 0,
                params: data.as_mut_ptr() as u64,
                params_size: 16,
                status: 0,
            };
            let (r, _) = request(t, esc_id::RM_CONTROL, request_header, 0)?;
            if r.cmd != 0x20800124
                || r.params_size != 16
                || r.h_client != client
                || r.h_object != SUB
                || r.status != 0
                || data[..4] != id.to_le_bytes()
                || data[8..] != [0; 8]
            {
                return Err(format!(
                    "Class count incomplete for engine {id} ({:#x})",
                    r.status
                ));
            }
            let count = u32::from_le_bytes(data[4..8].try_into().unwrap());
            let present = visible & (1u64 << id) != 0;
            if present != (count > 0) {
                println!(
                    "Class membership differs for engine {id}, count {count}, visible {present}"
                );
                n += 1;
            }
            checked += 1;
        }
        Ok(())
    })?;
    println!("Compared {checked} class counts with compact membership, {n} exceptions");
    Ok(n)
}

// The x64 WDK's D3DKMT_QUERYSTATISTICS is 808 bytes, aligned to 8.
// LUID is at +4. QueryResult begins at +24. QuerySegment is at +800.
// Only commit limits of aperture segments are retained. Segment indices
// can differ across drivers, so compare the sorted multiset, preserving
// duplicate limits and the all-ones sentinel.
#[derive(Debug, PartialEq)]
struct Apertures {
    segments: u32,
    limits: Vec<u64>,
}
impl Apertures {
    fn collect(luid: u64) -> Result<Self> {
        #[link(name = "gdi32")]
        unsafe extern "system" {
            fn D3DKMTQueryStatistics(p: *mut u64) -> i32;
        }
        if luid == 0 {
            return Err("Missing adapter LUID".into());
        }
        let query = |kind: u32, index: u32| -> Result<(u64, u32)> {
            let mut q = [0u64; 101];
            q[0] = u64::from(kind) | (luid << 32);
            q[1] = luid >> 32;
            q[100] = u64::from(index);
            // SAFETY: complete zeroed x64 structure and no embedded pointers
            // in the adapter (0) or segment (3) request.
            let status = unsafe { D3DKMTQueryStatistics(q.as_mut_ptr()) };
            if status != 0 {
                return Err(format!("Statistics {kind} failed {status:#x}"));
            }
            Ok((q[3], q[8] as u32))
        };
        let segments = query(0, 0)?.0 as u32;
        if !(1..=64).contains(&segments) {
            return Err("Invalid segment count".into());
        }
        let mut limits = Vec::new();
        for segment in 0..segments {
            let (limit, aperture) = query(3, segment)?;
            if aperture != 0 {
                limits.push(limit);
            }
        }
        if limits.is_empty() {
            return Err("No aperture coverage".into());
        }
        limits.sort_unstable();
        Ok(Self { segments, limits })
    }
    fn encode(&self, bus: u8) -> Vec<u8> {
        let mut packet = vec![
            b'A',
            b'P',
            1,
            bus,
            self.segments as u8,
            self.limits.len() as u8,
        ];
        for n in &self.limits {
            packet.extend_from_slice(&n.to_le_bytes());
        }
        packet
    }
    fn decode(bus: u8, packet: &[u8]) -> Result<Self> {
        if packet.len() < 6
            || packet[..4] != [b'A', b'P', 1, bus]
            || !(1..=64).contains(&packet[4])
            || !(1..=packet[4]).contains(&packet[5])
            || packet.len() != 6 + 8 * usize::from(packet[5])
        {
            return Err("Invalid aperture reference".into());
        }
        let limits: Vec<_> = packet[6..]
            .as_chunks::<8>()
            .0
            .iter()
            .copied()
            .map(u64::from_le_bytes)
            .collect();
        if !limits.is_sorted() {
            return Err("Unordered aperture reference".into());
        }
        Ok(Self {
            segments: u32::from(packet[4]),
            limits,
        })
    }
    fn delta(&self, reference: &Self, mut emit: impl FnMut(String)) -> usize {
        let mut n = 0;
        if self.segments != reference.segments {
            emit(format!(
                "Segment count live {} reference {}",
                self.segments, reference.segments
            ));
            n += 1;
        }
        let mut missing = reference.limits.clone();
        for &limit in &self.limits {
            if let Some(i) = missing.iter().position(|&v| v == limit) {
                missing.remove(i);
            } else {
                emit(format!("Aperture limit {limit:#x} only on live adapter"));
                n += 1;
            }
        }
        for limit in missing {
            emit(format!(
                "Aperture limit {limit:#x} only on reference adapter"
            ));
            n += 1;
        }
        n
    }
}
fn compare_apertures(bus: u8, send: bool) -> Result<usize> {
    use std::io::{Read, Write};
    use std::os::windows::io::AsRawHandle;
    if send {
        let mut out = std::io::stdout().lock();
        require_pipe(out.as_raw_handle())?;
        let info = Apertures::collect(adapter_inputs()?.0)?;
        out.write_all(&info.encode(bus))
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let input = std::io::stdin().lock();
    require_pipe(input.as_raw_handle())?;
    let mut packet = Vec::new();
    input
        .take(6 + 64 * 8 + 1)
        .read_to_end(&mut packet)
        .map_err(|e| e.to_string())?;
    let reference = Apertures::decode(bus, &packet)?;
    let current = Apertures::collect(adapter_inputs()?.0)?;
    let n = current.delta(&reference, |s| println!("{s}"));
    println!(
        "Compared segment count and {} live / {} reference aperture limits, {n} differences",
        current.limits.len(),
        reference.limits.len()
    );
    Ok(n)
}
#[test]
fn aperture_deltas_never_emit_common_entries() {
    let a = Apertures {
        segments: 4,
        limits: vec![3, 3, u64::MAX],
    };
    let p = a.encode(6);
    let b = Apertures::decode(6, &p).unwrap();
    assert_eq!(b, a);
    assert_eq!(a.delta(&b, |_| panic!()), 0);
    let c = Apertures {
        segments: 4,
        limits: vec![3, u64::MAX],
    };
    let mut lines = Vec::new();
    assert_eq!(a.delta(&c, |s| lines.push(s)), 1);
    assert_eq!(lines, ["Aperture limit 0x3 only on live adapter"]);
    assert!(Apertures::decode(5, &p).is_err());
    for i in 0..p.len() {
        assert!(Apertures::decode(6, &p[..i]).is_err());
    }
    let mut bad = p.clone();
    bad[6] = 4;
    assert!(Apertures::decode(6, &bad).is_err());
    bad.push(0);
    assert!(Apertures::decode(6, &bad).is_err());
}

// Reissue the same fixed read on each installation. The prior reply is
// never an input to KMT. 621.01 nvwgf2umx 0x180a2c3a1 has +0x14 clear.
// No debugger or admin client in this mode. Only a binary pipe may carry
// the short-lived packet. Match the bus and layout before comparing.
const NVDX_SIZE: usize = nv_win_abi::wddm::UMDRIVERPRIVATE_SIZE_621;
fn nvdx_request() -> Vec<u8> {
    let mut input = vec![0; NVDX_SIZE];
    let fields = [0x4e56_4441u32, 0x10004, NVDX_SIZE as u32, 0x4e56_4458, 1];
    for (word, v) in input.as_chunks_mut::<4>().0.iter_mut().zip(fields) {
        word.copy_from_slice(&v.to_le_bytes());
    }
    input
}
fn verify_private(reply: &[u8]) -> Result<()> {
    if reply.len() != NVDX_SIZE
        || reply[0x30..0x34] != 0x2b85u32.to_le_bytes()
        || reply[0x3c..0x40] != 0x2b85_10deu32.to_le_bytes()
    {
        return Err("Missing full GB202 reply".into());
    }
    Ok(())
}
// Test identity on the originating process and boot. Keep raw offset
// differences even when both relationships are satisfied. The reporter
// never prints the actual identifiers. 0x141975c54 and 0x141957738.
fn identity_flags(data: &[u8], pid: u32, luid: u64) -> u8 {
    let caller = pid != 0 && data[0x7c6f..0x7c73] == pid.to_le_bytes();
    let adapter = luid != 0 && data[0xccac..0xccb4] == luid.to_le_bytes();
    u8::from(caller) | (u8::from(adapter) << 1)
}
fn identity_delta(live: u8, reference: u8, mut emit: impl FnMut(String)) -> usize {
    let mut n = 0;
    for (mask, name) in [
        (1, "reply_pid_equals_caller_pid"),
        (2, "reply_luid_equals_adapter_luid"),
    ] {
        if (live ^ reference) & mask != 0 {
            n += 1;
            emit(format!(
                "{name} live {} reference {}",
                live & mask != 0,
                reference & mask != 0
            ));
        }
    }
    n
}
fn nvdx_reply() -> Result<(Vec<u8>, u8)> {
    let mut data = nvdx_request();
    let (luid, _) = read_adapter(|handle, _| {
        let status = query_adapter_info_raw(handle, 0, &mut data);
        if status != 0 {
            return Err(format!("NVDX unavailable {status:#x}"));
        }
        verify_private(&data)
    })?;
    if luid == 0 {
        return Err("Missing enumerated LUID".into());
    }
    let flags = identity_flags(&data, std::process::id(), luid);
    Ok((data, flags))
}
fn parse_nvdx(bus: u8, packet: &[u8]) -> Result<(&[u8], u8)> {
    if packet.len() != 5 + NVDX_SIZE || packet[..4] != [b'D', b'X', 2, bus] || packet[4] > 3 {
        return Err("Invalid NVDX packet or bus".into());
    }
    verify_private(&packet[5..])?;
    Ok((&packet[5..], packet[4]))
}
fn compare_nvdx(bus: u8, send: bool) -> Result<usize> {
    use std::io::{Read, Write};
    use std::os::windows::io::AsRawHandle;
    if send {
        let mut output = std::io::stdout().lock();
        require_pipe(output.as_raw_handle())?;
        let (data, flags) = nvdx_reply()?;
        output
            .write_all(&[b'D', b'X', 2, bus, flags])
            .and_then(|_| output.write_all(&data))
            .and_then(|_| output.flush())
            .map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let input = std::io::stdin().lock();
    require_pipe(input.as_raw_handle())?;
    let mut packet = Vec::new();
    input
        .take((NVDX_SIZE + 6) as u64)
        .read_to_end(&mut packet)
        .map_err(|e| e.to_string())?;
    let (reference, source_flags) = parse_nvdx(bus, &packet)?;
    let (live, flags) = nvdx_reply()?;
    let n = identity_delta(flags, source_flags, |line| println!("{line}"));
    let bytes =
        observe_private::compare_payloads(&live, reference, "reference", |s| println!("{s}"))
            .map_err(String::from)?;
    println!("Compared 2 identity relationships, {n} differences");
    Ok(bytes + n)
}
#[test]
fn paired_identities_are_local_and_redacted() {
    let mut a = nvdx_request();
    let pid = 0xfad0_1234u32;
    let luid = 0x11ff_7788_3344_0022u64;
    assert_eq!(identity_flags(&a, 0, 0), 0);
    a[0x7c6f..0x7c73].copy_from_slice(&pid.to_le_bytes());
    a[0xccac..0xccb4].copy_from_slice(&luid.to_le_bytes());
    assert_eq!(identity_flags(&a, pid, luid), 3);
    assert_eq!(identity_flags(&a, pid ^ 0x10000, luid), 2);
    assert_eq!(identity_flags(&a, pid, luid ^ (1 << 48)), 1);
    assert_eq!(identity_delta(3, 3, |_| panic!()), 0);
    let mut result = Vec::new();
    assert_eq!(identity_delta(2, 3, |s| result.push(s)), 1);
    assert_eq!(
        result,
        ["reply_pid_equals_caller_pid live false reference true"]
    );
}
#[test]
fn private_packet_requires_exact_layout_and_same_bus() {
    let mut reply = nvdx_request();
    assert_eq!(
        &reply[..20],
        b"ADVN\x04\x00\x01\x00\xf8\xcd\0\0XDVN\x01\0\0\0"
    );
    assert!(reply[20..].iter().all(|&x| x == 0));
    let mut packet = vec![b'D', b'X', 2, 2, 3];
    packet.extend_from_slice(&reply);
    assert!(parse_nvdx(2, &packet).is_err());
    reply[0x30..0x34].copy_from_slice(&0x2b85u32.to_le_bytes());
    reply[0x3c..0x40].copy_from_slice(&0x2b85_10deu32.to_le_bytes());
    packet[5..].copy_from_slice(&reply);
    assert_eq!(parse_nvdx(2, &packet).unwrap(), (reply.as_slice(), 3));
    assert!(parse_nvdx(3, &packet).is_err());
    assert!(parse_nvdx(2, &packet[1..]).is_err());
    packet[2] = 0;
    assert!(parse_nvdx(2, &packet).is_err());
    packet[2] = 2;
    packet[4] = 4;
    assert!(parse_nvdx(2, &packet).is_err());
    packet[4] = 3;
    packet.push(0);
    assert!(parse_nvdx(2, &packet).is_err());
}

// Class lists have a count and at most 200 IDs. Compare the active
// ordered prefixes only, since the V2 provider need not touch the tail.
fn class_ids(data: &[u8]) -> Result<&[u8]> {
    let (count, list) = data.split_at_checked(4).ok_or("No class count")?;
    let n = u32::from_le_bytes(count.try_into().unwrap()) as usize;
    if !(1..=200).contains(&n) {
        return Err("Unexpected class count".into());
    }
    list.get(..4 * n)
        .ok_or_else(|| "Short class inventory".into())
}
fn diff_class_ids(
    source: &str,
    ids: &[u8],
    reference: &[u8],
    mut emit: impl FnMut(String),
) -> usize {
    if ids == reference {
        return 0;
    }
    if ids.len() != reference.len() {
        emit(format!(
            "{source} count {} full {}",
            ids.len() / 4,
            reference.len() / 4
        ));
    }
    if let Some((index, (a, b))) = ids
        .as_chunks::<4>()
        .0
        .iter()
        .zip(reference.as_chunks::<4>().0)
        .enumerate()
        .find(|(_, (a, b))| a != b)
    {
        emit(format!(
            "{source} first difference at slot {index}, {:#x} full {:#x}",
            u32::from_le_bytes(*a),
            u32::from_le_bytes(*b)
        ));
    }
    1
}
fn compare_device_classes(live: &mut Live) -> Result<usize> {
    let mut kmt = None;
    read_adapter(|handle, compact| {
        let mut full = vec![0; 0xcdf8];
        let status = query_adapter_info_raw(handle, 0, &mut full);
        if status != 0 || full[0x3c..0x40] != 0x2b8510deu32.to_le_bytes() {
            return Err(format!("Missing full GB202 class list {status:#x}"));
        }
        kmt = Some((
            class_ids(&full[0xb998..])?.to_vec(),
            class_ids(&compact[0xe9..])?.to_vec(),
        ));
        Ok(())
    })?;
    let (full, compact) = kmt.ok_or("Missing KMT inventory")?;
    let (status, flat) = with_client(live, |t, client| {
        control(t, client, DEV, 0x00800292, &[0; 0x324])
    })?;
    if status != 0 {
        return Err(format!("Device class list unavailable {status:#x}"));
    }
    let ids = class_ids(&flat)?;
    let n = diff_class_ids("compact", &compact, &full, |s| println!("{s}"))
        + diff_class_ids("0x800292", ids, &full, |s| println!("{s}"));
    println!(
        "Compared two ordered class lists against {} full KMT IDs, {n} differing replies",
        full.len() / 4
    );
    Ok(n)
}
#[test]
fn class_deltas_bound_counts_and_suppress_matches() {
    assert!(class_ids(&[0; 4]).is_err());
    assert!(class_ids(&201u32.to_le_bytes()).is_err());
    assert!(class_ids(&200u32.to_le_bytes()).is_err());
    let mut block = [0; 0x324];
    block[0] = 200;
    let ids = class_ids(&block).unwrap();
    assert_eq!(ids.len(), 800);
    assert_eq!(diff_class_ids("test", ids, ids, |_| panic!()), 0);
    let mut diff = Vec::new();
    assert_eq!(
        diff_class_ids("test", &[7, 0, 0, 0], ids, |s| diff.push(s)),
        1
    );
    assert_eq!(diff.len(), 2);
}

// The INFO command reads six values from FB_GET_INFO_V2. Sample the
// control on either side of INFO. Never feed a live value to the shadow.
const HEAP_IDS: [u32; 6] = [0x16, 9, 0x10, 0x11, 0x12, 0x13];

fn heap_counters(target: &mut impl Target, client: u32) -> Result<[u32; 6]> {
    let mut input = [0; 0x404];
    input[..4].copy_from_slice(&6u32.to_le_bytes());
    for (entry, index) in input[4..].chunks_exact_mut(8).zip(HEAP_IDS) {
        entry[..4].copy_from_slice(&index.to_le_bytes());
    }
    let (status, b) = control(target, client, SUB, FB, &input)?;
    if status != 0 || b.len() != input.len() || b[..4] != input[..4] {
        return Err(format!("FB heap query failed ({status:#x})"));
    }
    let mut values = [0; 6];
    for (i, value) in values.iter_mut().enumerate() {
        let at = 4 + 8 * i;
        if b[at..at + 4] != input[at..at + 4] {
            return Err("Reordered FB selectors".into());
        }
        *value = u32::from_le_bytes(b[at + 4..at + 8].try_into().unwrap());
    }
    Ok(values)
}

fn heap_outputs(values: [u32; 6]) -> [u64; 5] {
    let [available, a, b, x, y, z] = values.map(u64::from);
    [a + b, available, z, y, x].map(|v| v << 10)
}

#[derive(Debug, Eq, PartialEq)]
struct HeapSample {
    before: [u32; 6],
    bytes: [u64; 5],
    after: [u32; 6],
}

/// All requested handles already belong to this test's client. These are
/// ordinary ownership conflicts. Never submit a fresh backing request.
fn heap_conflict(
    target: &mut impl Target,
    client: u32,
    parent: u32,
    existing: u32,
) -> Result<[u8; 184]> {
    use nv_win_abi::wddm::RmVidHeapControl;
    if !matches!(existing, DEV | SUB) {
        return Err("Expected an existing child".into());
    }
    let mut input = RmVidHeapControl {
        h_root: client,
        h_object_parent: parent,
        function: 2,
        h_vaspace: 0,
        ivc_heap_number: 0,
        _pad0: 0,
        status: 0,
        total: 0x1234,
        free: 0x5678,
        data: [0; 144],
    };
    for (offset, value) in [
        (0x2c, existing),
        (0x34, 0x1400c),
        (0x38, 0x0080_0000),
        (0x58, 0x2000),
        (0x90, 8),
    ] {
        input.data[offset - 0x28..offset - 0x24].copy_from_slice(&value.to_le_bytes());
    }
    let (reply, _) = request(target, esc_id::RM_VID_HEAP_CONTROL, input, 0)?;
    if reply.h_root != client || reply.h_object_parent != parent {
        return Err("Heap reply changed the client or parent".into());
    }
    let mut bytes = [0; 184];
    reply
        .encode(&mut bytes)
        .map_err(|_| "Heap reply encoding failed")?;
    bytes[..8].fill(0);
    Ok(bytes)
}

// 621.01 RM switches at 1418BFEF0 and 1418C3E40. Keep this independent of the
// port's packet names and decoders. No positive allocation is requested.
const MEMORY_CASES: [(u32, usize, usize); 9] = [
    (0x0500_000a, 48, 40),
    (0x0500_0022, 48, 40),
    (0x0500_001b, 48, 40),
    (0x0500_0020, 64, 56),
    (0x0500_001c, 32, 24),
    (0x0500_0021, 48, 40),
    (0x0500_000b, 20, 16),
    (0x0500_001d, 56, 48),
    (0x0500_001e, 16, 12),
];

fn memory_case(target: &mut impl Target, client: u32, index: usize) -> Result<(u32, Vec<u8>)> {
    let &(id, n, status) = MEMORY_CASES.get(index).ok_or("Unknown memory case")?;
    let mut bytes = vec![0; NVL_ESC_HEADER_BYTES + n];
    make_nvl_header(id, bytes.len() as u32, 0)
        .encode(&mut bytes[..NVL_ESC_HEADER_BYTES])
        .map_err(|_| "Memory envelope")?;
    let payload = &mut bytes[NVL_ESC_HEADER_BYTES..];
    // with_client creates exactly DEV and SUB. Use an occupied child for
    // allocation and a missing child for the unowned alias checks.
    const MISSING: u32 = 0x3001;
    if [0, DEV, SUB, MISSING, MISSING + 1].contains(&client) {
        return Err("Ambiguous client identifier".into());
    }
    let mut put = |at: usize, v: u32| payload[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0, client);
    put(4, DEV);
    put(status, 0x56);
    match id {
        0x0500_000b => {
            put(8, SUB);
            put(12, 0x2080);
        }
        0x0500_001d => {
            // Missing memory must fail the parent query before allocation.
            // Also reserve the requested handle against unexpected dispatch.
            put(8, SUB);
            put(12, 2);
            put(24, MISSING);
            put(40, 4095);
        }
        0x0500_001e => {
            put(4, MISSING + 1);
            put(8, MISSING);
        }
        0x0500_000a | 0x0500_0022 => {
            put(8, SUB);
            put(12, 0x3e);
            put(16, 0x4000_2010);
            put(32, 0x1fff);
        }
        0x0500_001b | 0x0500_001c => {
            put(8, MISSING);
            if id == 0x0500_001b {
                put(24, 4096);
            }
        }
        0x0500_0020 | 0x0500_0021 => {
            put(8, MISSING);
            put(12, MISSING + 1);
            if id == 0x0500_0020 {
                put(24, 4096);
                put(32, 0x100);
            }
        }
        _ => return Err("Unknown selector".into()),
    }
    target.send(&mut bytes)?;
    let h = NvlEscapeHeader::decode(&bytes[..NVL_ESC_HEADER_BYTES])
        .map_err(|_| "Invalid memory response")?;
    if h.escape_id != id || h.reserved1[2] != 1 || h.size as usize != bytes.len() {
        return Err(format!(
            "Missing acknowledgement for {id:#x}, classification {}",
            h.reserved1[2] as i32
        ));
    }
    let payload = &mut bytes[NVL_ESC_HEADER_BYTES..];
    if payload[..4] != client.to_le_bytes() {
        return Err("Changed client in memory response".into());
    }
    payload[..4].fill(0);
    let result = u32::from_le_bytes(payload[status..status + 4].try_into().unwrap());
    Ok((result, payload.to_vec()))
}

fn compare_memory(left: &mut impl Target, right: &mut impl Target) -> Result<usize> {
    with_client(left, |live, a| {
        with_client(right, |shadow, b| {
            let mut differences = 0;
            for (i, &(id, _, _)) in MEMORY_CASES.iter().enumerate() {
                let (st, x) = memory_case(live, a, i)?;
                if st == 0 {
                    return Err(format!("Unexpected stock acceptance for {id:#x}"));
                }
                let (other, y) = memory_case(shadow, b, i)?;
                let offsets: Vec<_> = (0..x.len())
                    .step_by(4)
                    .filter(|&k| x[k..k + 4] != y[k..k + 4])
                    .collect();
                differences += usize::from(!offsets.is_empty());
                println!("Memory {id:#x} live={st:#x} shadow={other:#x} offsets={offsets:x?}");
            }
            println!(
                "Compared {} memory requests, {differences} differences",
                MEMORY_CASES.len()
            );
            Ok(differences)
        })
    })
}

#[test]
fn memory_probe_uses_only_conflicts_or_absent_objects() {
    struct Observe(usize);
    impl Target for Observe {
        fn send(&mut self, b: &mut [u8]) -> Result<()> {
            let (id, n, status) = MEMORY_CASES[self.0];
            assert_eq!(b.len(), 48 + n);
            assert_eq!(&b[16..20], &id.to_le_bytes());
            let p = &b[48..];
            let get = |n| u32::from_le_bytes(p[n..n + 4].try_into().unwrap());
            assert_eq!((get(0), get(status)), (11, 0x56));
            if id != 0x0500_001e {
                assert_eq!(get(4), DEV);
            }
            if id == 0x0500_000b {
                assert_eq!((get(8), get(12)), (SUB, 0x2080));
            } else if id == 0x0500_001d {
                assert_eq!((get(8), get(12), get(24), get(40)), (SUB, 2, 0x3001, 4095));
            } else if id == 0x0500_001e {
                assert_eq!((get(4), get(8)), (0x3002, 0x3001));
            } else if self.0 < 2 {
                assert_eq!((get(8), get(12), get(16)), (SUB, 0x3e, 0x4000_2010));
            } else {
                assert_eq!(get(8), 0x3001);
                if id == 0x0500_0020 || id == 0x0500_0021 {
                    assert_eq!(get(12), 0x3002);
                }
                assert_eq!(&p[16..24], &[0; 8]);
            }
            b[44..48].copy_from_slice(&1u32.to_le_bytes());
            Ok(())
        }
    }
    for i in 0..MEMORY_CASES.len() {
        assert!(memory_case(&mut Observe(i), SUB, i).is_err());
        assert_eq!(memory_case(&mut Observe(i), 11, i).unwrap().0, 0x56);
    }
}

fn compare_heap_admission(left: &mut impl Target, right: &mut impl Target) -> Result<usize> {
    with_client(left, |live, a| {
        with_client(right, |shadow, b| {
            let mut differences = 0;
            for (label, p, q, existing) in [
                ("device", DEV, DEV, SUB),
                ("subdevice", SUB, SUB, DEV),
                ("root", a, b, DEV),
                ("zero", 0, 0, SUB),
            ] {
                let x = heap_conflict(live, a, p, existing)?;
                if x[0x14..0x18] == [0; 4] {
                    return Err(format!("Stock accepted an occupied handle under {label}"));
                }
                let y = heap_conflict(shadow, b, q, existing)?;
                let offsets: Vec<_> = (8..184)
                    .step_by(4)
                    .filter(|&i| x[i..i + 4] != y[i..i + 4])
                    .collect();
                if !offsets.is_empty() {
                    differences += 1;
                    let status =
                        |data: &[u8]| u32::from_le_bytes(data[0x14..0x18].try_into().unwrap());
                    println!(
                        "Conflict {label} live={:#x} shadow={:#x} offsets={:x?}",
                        status(&x),
                        status(&y),
                        offsets
                    );
                }
            }
            println!("Compared 4 heap conflicts, {differences} differences");
            Ok(differences)
        })
    })
}

#[test]
fn heap_conflict_guard_refuses_fresh_handles_before_dispatch() {
    struct NoSend;
    impl Target for NoSend {
        fn send(&mut self, _: &mut [u8]) -> Result<()> {
            panic!("fresh handle reached dispatch")
        }
    }
    for handle in [0, 0xff00_00ff, 0xff00_00fa] {
        assert!(heap_conflict(&mut NoSend, 1, DEV, handle).is_err());
    }
}

fn heap_sample(target: &mut impl Target, client: u32, object: u32) -> Result<HeapSample> {
    use nv_win_abi::wddm::RmVidHeapControl;
    let before = heap_counters(target, client)?;
    let input = RmVidHeapControl {
        h_root: client,
        h_object_parent: object,
        function: 5,
        h_vaspace: 0,
        ivc_heap_number: 0,
        _pad0: 0,
        status: 0,
        total: 0,
        free: 0,
        data: [0; 144],
    };
    let (mut reply, _) = request(target, esc_id::RM_VID_HEAP_CONTROL, input, 0)?;
    if reply.status != 0 {
        return Err(format!("INFO failed ({:#x})", reply.status));
    }
    let at = |offset| u64::from_le_bytes(reply.data[offset..offset + 8].try_into().unwrap());
    let bytes = [reply.total, reply.free, at(8), at(16), at(24)];
    reply.total = 0;
    reply.free = 0;
    reply.data[8..32].fill(0);
    if reply != input {
        return Err("INFO wrote outside the five output fields".into());
    }
    Ok(HeapSample {
        before,
        bytes,
        after: heap_counters(target, client)?,
    })
}

fn compare_heap(left: &mut impl Target, right: &mut impl Target) -> Result<usize> {
    with_client(left, |live, a| {
        with_client(right, |shadow, b| {
            let mut differences = 0;
            for (kind, object) in [("device", DEV), ("subdevice", SUB)] {
                let x = heap_sample(live, a, object)?;
                let y = heap_sample(shadow, b, object)?;
                let delta: Vec<_> = [0x18, 0x20, 0x30, 0x38, 0x40]
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, offset)| (x.bytes[i] != y.bytes[i]).then_some(offset))
                    .collect();
                let changed: Vec<_> = HEAP_IDS
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, id)| (x.before[i] != x.after[i]).then_some(id))
                    .collect();
                let live_match =
                    x.bytes == heap_outputs(x.before) && x.bytes == heap_outputs(x.after);
                let shadow_match =
                    y.bytes == heap_outputs(y.before) && y.bytes == heap_outputs(y.after);
                println!("INFO {kind} live={x:?} shadow={y:?} changed={changed:x?} fields={delta:x?} live_match={live_match} shadow_match={shadow_match}");
                differences +=
                    usize::from(x != y || !live_match || !shadow_match || !changed.is_empty());
            }
            Ok(differences)
        })
    })
}

#[test]
fn info_conversion_uses_64_bit_addition_and_all_five_fields() {
    let sum = 2 * u64::from(u32::MAX);
    assert_eq!(
        heap_outputs([1, u32::MAX, u32::MAX, 2, 3, 4]),
        [1024 * sum, 1024, 4096, 3072, 2048]
    );
    let mut s = RmServer::new();
    with_client(&mut s, |t, c| {
        let d = heap_sample(t, c, DEV)?;
        let h = heap_sample(t, c, SUB)?;
        assert_eq!(d, h);
        Ok(())
    })
    .unwrap();
}

// Only the private hierarchy just created by with_client. Never send
// objects or ordinals obtained from the other responder.
fn subdevice_fields(t: &mut impl Target, c: u32) -> Result<[Reply; 4]> {
    let mut params = [0; 16];
    params[..4].copy_from_slice(&DEV.to_le_bytes());
    params[4] = 2;
    let dev = control(t, c, c, 0xd02, &params)?;
    let index = control(t, c, DEV, 0x800293, &[0; 8])?;
    params[..4].copy_from_slice(&SUB.to_le_bytes());
    let sub = control(t, c, c, 0xd02, &params)?;
    params[4] = 1;
    let parent = control(t, c, c, 0xd02, &params)?;
    Ok([dev, index, sub, parent])
}

fn compare_subdevice(live: &mut impl Target, shadow: &mut impl Target) -> Result<usize> {
    let a = with_client(live, subdevice_fields)?;
    let b = with_client(shadow, subdevice_fields)?;
    let mut count = 0;
    for ((name, (s, x)), (r, y)) in ["device_class", "index_zero", "subdevice_class", "parent"]
        .into_iter()
        .zip(a)
        .zip(b)
    {
        let equal = s == r && x == y;
        println!("SUB {name} live={s:#x} shadow={r:#x} equal={equal}");
        count += usize::from(!equal || s != 0);
    }
    Ok(count)
}

#[test]
fn attached_subdevice_resolves_both_directions() {
    let mut s = RmServer::new();
    let values = with_client(&mut s, subdevice_fields).unwrap();
    for ((status, data), (start, val)) in values.into_iter().zip([
        (8, NV01_DEVICE_0),
        (4, SUB),
        (8, NV20_SUBDEVICE_0),
        (8, DEV),
    ]) {
        assert_eq!(status, 0);
        assert_eq!(&data[start..start + 4], &val.to_le_bytes());
    }
}

pub(super) fn run() -> Result<usize> {
    let mut args = std::env::args_os().skip(2);
    let usage = "Expected --compare-gb202 [--subdevice|--heap-info|--heap-admission|--memory-admission|--send-nvdx|--read-nvdx|--class-inventory|--send-apertures|--read-apertures|--workload-context|--first-difference|--cpu|--engines|--send-reference|--read-reference|--send-partners|--read-partners|--classes HEX_COPY_MASK]";
    let option = args.next().unwrap_or_default();
    let flag = option.to_str().ok_or(usage)?;
    let extra = if flag == "--classes" {
        let s = args.next().ok_or(usage)?;
        u64::from_str_radix(s.to_str().ok_or(usage)?, 16).map_err(|_| usage)?
    } else {
        0
    };
    if args.next().is_some()
        || !matches!(
            flag,
            "" | "--subdevice"
                | "--heap-info"
                | "--heap-admission"
                | "--memory-admission"
                | "--send-nvdx"
                | "--read-nvdx"
                | "--send-apertures"
                | "--read-apertures"
                | "--class-inventory"
                | "--workload-context"
                | "--first-difference"
                | "--cpu"
                | "--engines"
                | "--send-reference"
                | "--read-reference"
                | "--send-partners"
                | "--read-partners"
                | "--classes"
        )
    {
        return Err(usage.into());
    }
    // Feed the same PCI identity to the shadow, independently of RM replies.
    let bus = std::process::Command::new("powershell.exe").args([
        "-NoProfile", "-NonInteractive", "-Command",
        "$d=@(Get-CimInstance Win32_VideoController | Where-Object { $_.PNPDeviceID -like 'PCI*VEN_10DE&DEV_2B85*' -and $_.ConfigManagerErrorCode -eq 0 }); if ($d.Count -ne 1) {exit 1}; (Get-PnpDeviceProperty -InstanceId $d[0].PNPDeviceID -KeyName DEVPKEY_Device_BusNumber).Data"
    ]).output().map_err(|e| e.to_string())?;
    let bus = String::from_utf8_lossy(&bus.stdout)
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|&b| b != 0 && bus.status.success())
        .ok_or("Expected one GB202 PCI bus")?;
    if matches!(flag, "--send-nvdx" | "--read-nvdx") {
        return compare_nvdx(bus, flag == "--send-nvdx");
    }
    if matches!(flag, "--send-apertures" | "--read-apertures") {
        return compare_apertures(bus, flag == "--send-apertures");
    }
    if flag == "--workload-context" {
        // No admin client. Only EnumAdapters2 and read-only KMT queries
        // provide the two inputs missing from the offline responder.
        let (luid, bits) = adapter_inputs()?;
        if luid == 0 {
            return Err("Missing adapter LUID".into());
        }
        let engines = nv_win_core::rmapi::engines::EngineInventory::from_compact_mask(bits)
            .map_err(|_| "Unrecognized compact membership")?;
        let bytes = host_cpu::physical_bytes().ok_or("Missing physical memory size")?;
        return observe_private::compare(
            std::io::stdin().lock(),
            u32::from(bus) << 8,
            Some(observe_private::AdapterInputs { luid, engines }),
            &host_cpu::capture(),
            bytes,
            |line| println!("{line}"),
        )
        .map_err(String::from);
    }
    let handle = open_admin();
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err("Cannot open NvAdminDevice".into());
    }
    let mut live = Live { handle, adapter: 0 };
    let (ok, ret, buf) = enumerate(handle, 1);
    if ok == 0 || ret as usize != buf.len() || buf[4..8] != 1u32.to_le_bytes() {
        return Err("Expected one WDDM adapter".into());
    }
    live.adapter = u32::from_le_bytes(buf[8..12].try_into().unwrap());
    if flag == "--class-inventory" {
        return compare_device_classes(&mut live);
    }
    let mut shadow = RmServer::new();
    shadow.set_gpu_id(u32::from(bus) << 8);
    if flag == "--subdevice" {
        return compare_subdevice(&mut live, &mut shadow);
    }
    if flag == "--memory-admission" {
        return compare_memory(&mut live, &mut shadow);
    }
    if flag == "--heap-admission" {
        return compare_heap_admission(&mut live, &mut shadow);
    }
    if flag == "--heap-info" {
        return compare_heap(&mut live, &mut shadow);
    }
    if flag == "--classes" {
        return compare_classes(&mut live, extra);
    }
    if flag == "--send-partners" {
        return partner_packet(&mut live, bus);
    }
    if flag == "--read-partners" {
        return compare_partners(&mut live, bus);
    }
    if flag == "--send-reference" {
        return send_reference(&mut live, bus);
    }
    if matches!(flag, "--engines" | "--read-reference") {
        let reference = if flag == "--read-reference" {
            Some(read_reference(bus)?)
        } else {
            None
        };
        let (paired, n) = compare_engines(&mut live, &mut shadow, reference, |s| println!("{s}"))?;
        let coverage = if flag == "--read-reference" {
            "plus both compact mask words"
        } else {
            "using compact mask membership"
        };
        println!("Compared {paired} engine control(s) {coverage}, {n} differing replies");
        return Ok(n);
    }
    if flag == "--cpu" {
        shadow.set_cpu_info(host_cpu::capture());
        let n = compare_cpu(&mut live, &mut shadow, |s| println!("{s}"))?;
        println!("Compared CPU control, {n} differences");
        return Ok(n);
    }
    let (paired, n) = compare(&mut live, &mut shadow, flag == "--first-difference", |s| {
        println!("{s}")
    })?;
    println!("Compared {paired} controls, {n} differences");
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matching_queries_emit_nothing() {
        assert_eq!(
            compare_cpu(&mut RmServer::new(), &mut RmServer::new(), |_| panic!(
                "unexpected CPU mismatch"
            )),
            Ok(0)
        );
        assert_eq!(
            compare(
                &mut RmServer::new(),
                &mut RmServer::new(),
                true,
                |_| panic!("unexpected mismatch")
            ),
            Ok((58, 0))
        );
    }
    #[test]
    fn check_indexed_payloads() {
        with_client(&mut RmServer::new(), |target, id| {
            for (i, q) in queries().skip(5).enumerate() {
                let (status, values) = query(target, id, &q)?;
                assert_eq!(status, 0);
                let words: Vec<_> = values
                    .chunks_exact(4)
                    .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
                    .collect();
                let count = words[0] as usize;
                let ids = words[1..1 + 2 * count].iter().step_by(2).copied();
                if i < 52 {
                    assert_eq!((q.cmd, values.len()), (BUS, 420));
                    assert!(ids.eq([i as u32]));
                } else {
                    assert_eq!((i, q.cmd, values.len()), (52, FB, 1028));
                    assert!(ids.eq(0..69));
                }
            }
            Ok(())
        })
        .unwrap();
    }

    struct Altered(RmServer, bool);
    impl Target for Altered {
        fn send(&mut self, request: &mut [u8]) -> Result<()> {
            self.0.send(request)?;
            let reply = NvlEscapeHeader::decode(&request[..NVL_ESC_HEADER_BYTES]).unwrap();
            if reply.escape_id == esc_id::RM_CONTROL_INLINE {
                if self.1 {
                    return Err("Interrupted".into());
                }
                if request.len() == NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE + 2 {
                    *request.last_mut().unwrap() ^= 4;
                }
            }
            Ok(())
        }
    }
    #[test]
    fn report_only_changed_bytes_and_refuse_incomplete_pairs() {
        let mut events = Vec::new();
        let mut changed = Altered(RmServer::new(), false);
        let mut other = RmServer::new();
        assert_eq!(
            compare(&mut changed, &mut other, true, |s| events.push(s)),
            Ok((3, 1))
        );
        assert_eq!(events, ["0x00801713 +0x01 live 24 shadow 20"]);
        events.clear();
        // Reopening the same client hierarchy also checks cleanup on early exit.
        assert_eq!(
            compare(&mut changed, &mut other, false, |s| events.push(s)),
            Ok((58, 1))
        );
        assert_eq!(events, ["0x00801713 +0x01 live 24 shadow 20"]);
        changed.1 = true;
        assert!(compare(&mut changed, &mut other, true, |_| panic!(
            "unexpected mismatch"
        ))
        .is_err());
    }
}
