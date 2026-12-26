//! Normal GP106 PF, legacy Falcon 6501, PMU+SEC2 WPR composition.
//!
//! Only these two clients are registered. Original LSFM InitLocked, Load and
//! writer accept this host-side subset; authentication by the HS ACR is not
//! established. SEC2's signature dependency table is retained verbatim.
//! No GR topology, context, netlist, display or media client is constructed.
use super::{
    firmware_pack::{Pack, Record},
    firmware_unpack::Workspace,
    lsf_entry::{self, AllocationRequest, BootstrapOwner, Entry, Loader, Policy},
    lsf_image::Signature,
    nvdec_hs_run as hs,
    wpr_blob::{self as wpr, Client, Composed, Error, Image},
};

pub const PMU_IMAGE: u32 = 0x114f698;
pub const PMU_LOADER: u32 = 0x114f680;
pub const PMU_SIGNATURE: u32 = 0x114b120;
pub const SEC2_IMAGE: u32 = 0x1153af0;
pub const SEC2_LOADER: u32 = 0x1153b08;
pub const SEC2_SIGNATURE: u32 = 0x1153b20;

#[derive(Clone, Copy)]
pub struct Inputs {
    pub region_base: u64,
    /// Bit 20 of 0x10ac08, for the LS signature-presence selection.
    pub debug_word: u32,
    /// Actual configuration words at 0x10a108 and 0x87108.
    pub pmu_hwcfg: u32,
    pub sec2_hwcfg: u32,
}

fn record<'a>(pack: &Pack<'a>, address: u32) -> Result<Record<'a>, Error> {
    pack.descriptor(address).ok_or(Error::Record(address))
}
fn signature<'a>(pack: &Pack<'a>, address: u32, id: u32) -> Result<Signature<'a>, Error> {
    let r = record(pack, address)?;
    if r.header.flags & 1 != 0 || r.stored.len() != 192 {
        return Err(Error::RecordSize(address));
    }
    let signature = Signature::parse(r.stored).map_err(Error::Image)?;
    if signature.falcon_id() != id {
        return Err(Error::RecordSize(address));
    }
    Ok(signature)
}

pub fn scratch_bytes(pack: &Pack<'_>) -> Result<usize, Error> {
    Ok((record(pack, PMU_LOADER)?.header.decoded_size as usize)
        .max(record(pack, SEC2_LOADER)?.header.decoded_size as usize))
}
fn loader(
    pack: &Pack<'_>,
    address: u32,
    workspace: &mut Workspace,
    scratch: &mut [u8],
) -> Result<Loader, Error> {
    let r = record(pack, address)?;
    let bytes = r.header.decoded_size as usize;
    let output = scratch.get_mut(..bytes).ok_or(Error::Scratch)?;
    hs::decode(&r, output, bytes, workspace).map_err(|error| match error {
        hs::Error::Unpack(kind) => Error::Unpack(kind),
        _ => Error::RecordSize(address),
    })?;
    Loader::parse(output).map_err(Error::Entry)
}

fn validated_loader(
    pack: &Pack<'_>,
    address: u32,
    image_bytes: u32,
    hwcfg: u32,
    argument_bytes: u32,
    workspace: &mut Workspace,
    scratch: &mut [u8],
) -> Result<(Loader, u32), Error> {
    let r = record(pack, address)?;
    let bytes = r.header.decoded_size as usize;
    let output = scratch.get_mut(..bytes).ok_or(Error::Scratch)?;
    hs::decode(&r, output, bytes, workspace).map_err(|error| match error {
        hs::Error::Unpack(kind) => Error::Unpack(kind),
        _ => Error::RecordSize(address),
    })?;
    wpr::validated_loader(output, address, image_bytes, hwcfg, argument_bytes)
}

// GP106 ACR properties: +37f=1,+388=0. Interface003365 sets lazy;
// PMU052061 clears it. SEC2+513 is clear in the normal configuration.
const LAZY: Policy = Policy {
    bootstrap_owner: BootstrapOwner::Seven,
    falcon_3a2: true,
    owner_513: false,
};

/// Placement only; no image decoding or hardware work. Same original 512-byte
/// initial cursor, per-client alignment and 128 KiB allocation rounding.
#[inline(never)]
pub fn request(
    pack: &Pack<'_>,
    workspace: &mut Workspace,
    scratch: &mut [u8],
) -> Result<AllocationRequest, Error> {
    let mut cursor = lsf_entry::initial_cursor(2, 0)?;
    for (image, layout, sig, id) in [
        (PMU_IMAGE, PMU_LOADER, PMU_SIGNATURE, 0),
        (SEC2_IMAGE, SEC2_LOADER, SEC2_SIGNATURE, 7),
    ] {
        let mut entry = Entry::from_loader(
            signature(pack, sig, id)?,
            loader(pack, layout, workspace, scratch)?,
            record(pack, image)?.header.decoded_size,
            LAZY,
        );
        cursor = entry.place(cursor)?.next_offset;
    }
    let bytes = cursor
        .checked_add(4095)
        .ok_or(Error::Entry(lsf_entry::Error::Overflow))?
        & !4095;
    AllocationRequest::for_lsf(bytes, false, false, false).map_err(Error::Entry)
}

/// Compose into caller-owned CPU storage. The region address enters the boot
/// descriptors; it must be the final primary WPR allocation, not its shadow.
#[inline(never)]
pub fn compose_into(
    pack: &Pack<'_>,
    inputs: &Inputs,
    workspace: &mut Workspace,
    scratch: &mut [u8],
    output: &mut [u8],
    composed: &mut Composed,
) -> Result<(), Error> {
    let image = record(pack, PMU_IMAGE)?;
    let (pmu_loader, pmu_arguments) = validated_loader(
        pack,
        PMU_LOADER,
        image.header.decoded_size,
        inputs.pmu_hwcfg,
        0x30,
        workspace,
        scratch,
    )?;
    let mut pmu = Client {
        entry: Entry::from_loader(
            signature(pack, PMU_SIGNATURE, 0)?,
            pmu_loader,
            image.header.decoded_size,
            Policy {
                falcon_3a2: false,
                ..LAZY
            },
        ),
        image: Image::Packed(image),
        dma_context: 0,
        arguments: Some(pmu_arguments),
        required: true,
    };
    compose_sec2(pack, inputs, workspace, scratch, output, composed, &mut pmu)
}

// Separate frame: retain only one client per frame in the kernel build.
#[inline(never)]
fn compose_sec2<'a>(
    pack: &Pack<'a>,
    inputs: &Inputs,
    workspace: &mut Workspace,
    scratch: &mut [u8],
    output: &mut [u8],
    composed: &mut Composed,
    pmu: &mut Client<'a>,
) -> Result<(), Error> {
    let image = record(pack, SEC2_IMAGE)?;
    let (sec2_loader, sec2_arguments) = validated_loader(
        pack,
        SEC2_LOADER,
        image.header.decoded_size,
        inputs.sec2_hwcfg,
        0x78,
        workspace,
        scratch,
    )?;
    let mut sec2 = Client {
        entry: Entry::from_loader(
            signature(pack, SEC2_SIGNATURE, 7)?,
            sec2_loader,
            image.header.decoded_size,
            LAZY,
        ),
        image: Image::Packed(image),
        dma_context: 6,
        arguments: Some(sec2_arguments),
        required: true,
    };
    wpr::compose_into(
        &mut [pmu, &mut sec2],
        inputs.region_base,
        inputs.debug_word >> 20 & 1 != 0,
        workspace,
        output,
        composed,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::{boxed::Box, path::PathBuf, vec};
    #[test]
    #[ignore = "requires tools/gp106/wpr.py and acr_firmware.py original outputs"]
    fn compare_original_gp106_two_client_wpr() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let bytes =
            std::fs::read(root.join("target/firmware/nvidia-rs/580.178.04/gp106-acr.fw")).unwrap();
        let pack = Pack::parse(&bytes).unwrap();
        let mut workspace = Box::new(Workspace::new());
        let size = scratch_bytes(&pack).unwrap();
        let mut scratch = vec![0xa5; size + 64];
        let request = request(&pack, &mut workspace, &mut scratch[..size]).unwrap();
        assert_eq!(
            (
                request.logical_bytes,
                request.allocation_bytes,
                request.alignment
            ),
            (0x82000, 0xa0000, 0x20000)
        );
        assert_eq!(request.attributes, [12, 12]);
        let mut index = 0;
        for region_base in [0x40000, 0x17f000000] {
            for debug in [0, 1] {
                for (pmu_hwcfg, sec2_hwcfg) in [(0x20000, 0x20000), (0x30000, 0x28000)] {
                    let expected =
                        std::fs::read(root.join(std::format!("target/gp106-acr/wpr-{index}.bin")))
                            .unwrap();
                    let mut output = vec![0xa5; request.logical_bytes as usize + 64];
                    let mut composed = Composed::EMPTY;
                    compose_into(
                        &pack,
                        &Inputs {
                            region_base,
                            debug_word: debug << 20,
                            pmu_hwcfg,
                            sec2_hwcfg,
                        },
                        &mut workspace,
                        &mut scratch[..size],
                        &mut output[..expected.len()],
                        &mut composed,
                    )
                    .unwrap();
                    assert_eq!(
                        output[..expected.len()]
                            .iter()
                            .zip(&expected)
                            .position(|(a, b)| a != b),
                        None,
                        "first mismatching byte in case {index}"
                    );
                    assert_eq!(composed.count, 2);
                    assert_eq!(composed.request, request);
                    assert_eq!(composed.clients[0].unwrap().falcon_id, 0);
                    assert_eq!(composed.clients[1].unwrap().falcon_id, 7);
                    assert!(output[expected.len()..].iter().all(|v| *v == 0xa5));
                    index += 1;
                }
            }
        }
        assert!(scratch[size..].iter().all(|v| *v == 0xa5));
    }

    #[test]
    fn gp106_rejects_malformed_loader_ranges_and_zero_dmem() {
        let sig = |falcon_id: u32| {
            let mut s = [0u8; 192];
            s[..64].fill(0x11);
            s[64..68].copy_from_slice(&1u32.to_le_bytes());
            s[68..72].copy_from_slice(&1u32.to_le_bytes());
            s[72..76].copy_from_slice(&falcon_id.to_le_bytes());
            s[76..80].copy_from_slice(&1u32.to_le_bytes());
            s[80..84].copy_from_slice(&1u32.to_le_bytes());
            s.to_vec()
        };
        let loader_bytes = |code_size: u32| {
            let mut b = vec![0u8; 0x88];
            b[8..12].copy_from_slice(&4u32.to_le_bytes());
            for (offset, w) in [0x58, 0x5c, 0x64, 0x68, 0x70, 0x78, 0x7c, 0x80, 0x84]
                .into_iter()
                .zip([0x100u32, 0, 0x100, 0x100, 0, 0, code_size, 0x80, 0x80])
            {
                b[offset..offset + 4].copy_from_slice(&w.to_le_bytes());
            }
            b
        };
        let build_pack = |pmu_loader: std::vec::Vec<u8>, sec2_loader: std::vec::Vec<u8>| {
            let pmu_img = vec![0xaa; 0x200];
            let sec2_img = vec![0xbb; 0x200];
            let pmu_sig = sig(0);
            let sec2_sig = sig(7);
            let rows = [
                (PMU_IMAGE, 0, 0, pmu_img.len() as u32, 2, pmu_img.as_slice()),
                (
                    PMU_LOADER,
                    0,
                    0,
                    pmu_loader.len() as u32,
                    2,
                    pmu_loader.as_slice(),
                ),
                (
                    PMU_SIGNATURE,
                    0,
                    0,
                    pmu_sig.len() as u32,
                    2,
                    pmu_sig.as_slice(),
                ),
                (
                    SEC2_IMAGE,
                    0,
                    0,
                    sec2_img.len() as u32,
                    2,
                    sec2_img.as_slice(),
                ),
                (
                    SEC2_LOADER,
                    0,
                    0,
                    sec2_loader.len() as u32,
                    2,
                    sec2_loader.as_slice(),
                ),
                (
                    SEC2_SIGNATURE,
                    0,
                    0,
                    sec2_sig.len() as u32,
                    2,
                    sec2_sig.as_slice(),
                ),
            ];
            crate::gpu::firmware_pack::tests::build(&rows)
        };
        let run = |pack_bytes: &[u8], pmu_hwcfg: u32, sec2_hwcfg: u32| {
            let pack = Pack::parse(pack_bytes).unwrap();
            let mut workspace = Box::new(Workspace::new());
            let mut scratch = vec![0u8; scratch_bytes(&pack).unwrap()];
            let mut output = vec![0u8; 0x4000];
            let mut composed = Composed::EMPTY;
            compose_into(
                &pack,
                &Inputs {
                    region_base: 0x40000,
                    debug_word: 0,
                    pmu_hwcfg,
                    sec2_hwcfg,
                },
                &mut workspace,
                &mut scratch,
                &mut output,
                &mut composed,
            )
        };

        let hwcfg_ok = 0x400e_0100;
        let good = build_pack(loader_bytes(0x100), loader_bytes(0x100));
        assert_eq!(run(&good, 0, hwcfg_ok), Err(Error::Layout(PMU_LOADER)));
        assert_eq!(run(&good, hwcfg_ok, 0), Err(Error::Layout(SEC2_LOADER)));

        let bad_pmu = build_pack(loader_bytes(0x200), loader_bytes(0x100));
        assert_eq!(
            run(&bad_pmu, hwcfg_ok, hwcfg_ok),
            Err(Error::Layout(PMU_LOADER))
        );
        let bad_sec2 = build_pack(loader_bytes(0x100), loader_bytes(0x200));
        assert_eq!(
            run(&bad_sec2, hwcfg_ok, hwcfg_ok),
            Err(Error::Layout(SEC2_LOADER))
        );
    }
}
