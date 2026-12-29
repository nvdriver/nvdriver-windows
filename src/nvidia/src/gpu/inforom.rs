//! InfoROM object parser suite (`#![no_std]`, `#![forbid(unsafe_code)]`).
//!
//! Ported from `nvdriver/nvdriver` `src/nvidia/src/gpu/vbios_devinit.rs` (checksums, RFR
//! 128-byte block validation, format-string packed sizing and unpacking, and `ROM`/`RFR`/`ROX`,
//! `IMG`, `OBD`, `OEM`, `ECC` v3/v4.1/v5, `RRL`, `PBL` v2/v3, `PWR`, `SEN`/`EEN`/`DEN`, and
//! `GXI` object decoders).

use nv_win_abi::NvStatus;

#[inline]
fn copy_bytes(dst: &mut [u8], src: &[u8]) {
    crate::le::idx::copy(dst, src);
}

/// InfoROM object header (`"3s2bwb"`, 8 bytes) parsed by `_nv037095rm` / `_nv013828rm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomObjectHeader {
    pub object_type: [u8; 3],
    pub version: u8,
    pub subversion: u8,
    pub size: u16,
    pub checksum: u8,
}

/// InfoROM `ROM` / `RFR` / `ROX` directory entry (`_nv013760rm`: 5 bytes each).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomDirEntry {
    pub object_type: [u8; 3],
    pub offset: u16,
}

/// Decoded InfoROM `ROM` root filesystem directory (`_nv013760rm`: max 19 entries).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomDirectory {
    pub header: InfoRomObjectHeader,
    pub count: u8,
    pub entries: [InfoRomDirEntry; 19],
}

/// Decoded InfoROM `IMG` object (`"3s2bwb16b4w32b"`, 64 bytes, `_nv037086rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomImg {
    pub header: InfoRomObjectHeader,
    pub version_str: [u8; 16],
    pub flags: [u16; 4],
}

/// Decoded InfoROM `OBD` board info object (`"3s2bwbd116b"` 128B / `"3s2bwbd111b3d89b"` 224B, `_nv037346rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomObd {
    pub header: InfoRomObjectHeader,
    pub build_date: u32,
    pub marketing_name: [u8; 24],
    pub serial_number: [u8; 16],
    pub part_number: [u8; 20],
}

/// Decoded InfoROM `OEM` object (`"3s2bwb504b"`, 512 bytes, `_nv037346rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomOem {
    pub header: InfoRomObjectHeader,
    /// First 64 bytes of OEM info payload (full 504B stays in caller buffer to keep stack small).
    pub oem_info_prefix: [u8; 64],
    pub payload_len: u16,
}

/// Decoded InfoROM `ECC` object (v3 / v4.1 / v5 / v6 aggregate SBE/DBE counts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomEcc {
    pub header: InfoRomObjectHeader,
    pub sbe_total: u64,
    pub dbe_total: u64,
}

/// Decoded InfoROM `RRL` row-remapper log summary (`_nv037182rm` / `_nv037183rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomRrl {
    pub header: InfoRomObjectHeader,
    pub flags: u32,
    /// Clamped to `0x200` when `(raw_max - 1) > 0x1ff` per `_nv037182rm` / `_nv037183rm`.
    pub max_entry_count: u32,
    pub valid_entries: u32,
}

/// Decoded InfoROM `PBL` page-blacklist summary (v2.00 / v2.01 / v3.00).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomPbl {
    pub header: InfoRomObjectHeader,
    pub page_size_log2: u8,
    pub retired_count: u8,
    pub max_entries: u16,
    /// Up to 8 first retired page addresses for quick inspection.
    pub sample_pages: [u64; 8],
}

/// Decoded InfoROM `PWR` power/TGP limits object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomPwr {
    pub header: InfoRomObjectHeader,
    pub rated_tgp_mw: u32,
    pub max_tgp_mw: u32,
    pub min_tgp_mw: u32,
}

/// Decoded InfoROM `SEN` / `EEN` / `DEN` thermal/enablement sensor object (`"3s2bwb26d"`, 112B, `_nv037353rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomSen {
    pub header: InfoRomObjectHeader,
    /// Odd-parity bit computed by `_nv037098rm` over the 26-dword array.
    pub parity_enabled: bool,
    pub first_nonzero_word: u32,
}

/// Decoded InfoROM `GXI` GSP/InfoROM metadata object (`_nv037249rm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRomGxi {
    pub header: InfoRomObjectHeader,
    pub activation_state: u8,
    pub metadata_len: u16,
}

/// Exact `inforomCalculateChecksum` (`_nv037353rm` / `_nv013819rm`): two's-complement 8-bit byte sum.
pub fn inforom_calculate_checksum(bytes: &[u8]) -> u8 {
    let sum = bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    0u8.wrapping_sub(sum)
}

/// Verifies an InfoROM object's byte-sum checksum (8-bit sum of all bytes == 0).
pub fn inforom_verify_checksum(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

/// Exact `_nv013819rm` (`0x68de8b0`): validates a 128-byte InfoROM RFR/ROX filesystem block
/// (16-byte block header + 112-byte payload). If bit 3 of `header[0]` is set, checksum is skipped.
/// Otherwise sums all 127 bytes excluding `header[8]` and checks `header[8] == 0u8.wrapping_sub(sum)`.
pub fn inforom_validate_rfr_block(header: &[u8; 16], payload: &[u8; 0x70]) -> NvStatus {
    if ((header[0] >> 3) & 1) != 0 {
        return NvStatus::OK;
    }
    let mut sum = 0u8;
    for (i, &b) in header.iter().enumerate() {
        if i != 8 {
            sum = sum.wrapping_add(b);
        }
    }
    for &b in payload.iter() {
        sum = sum.wrapping_add(b);
    }
    if header[8] == 0u8.wrapping_sub(sum) {
        NvStatus::OK
    } else {
        NvStatus(0x25) // NV_ERR_INVALID_DATA
    }
}

/// Exact `_nv013828rm` (`0x68e20c0`): validates expected 3-byte object type and packed size
/// against the raw 8-byte InfoROM object header.
pub fn inforom_validate_object_header(
    expected_type: &[u8; 3],
    expected_size: u16,
    packed: &[u8],
) -> NvStatus {
    if packed.len() < 8 {
        return NvStatus(0x25);
    }
    let actual_size = u16::from_le_bytes([packed[5], packed[6]]);
    if actual_size != expected_size {
        return NvStatus(0x25);
    }
    if packed[0] != expected_type[0]
        || packed[1] != expected_type[1]
        || packed[2] != expected_type[2]
    {
        return NvStatus(0x25);
    }
    NvStatus::OK
}

/// Exact `_nv036917rm` (`0x68e1890`): `inforomCalcPackedObjectSize(fmt)`.
/// Returns `0` on invalid format character or odd `'n'` nibble count.
pub fn inforom_packed_object_size(fmt: &[u8]) -> u32 {
    let mut i = 0usize;
    let mut total = 0u32;
    while i < fmt.len() && fmt[i] != 0 {
        let has_digits = fmt[i].is_ascii_digit();
        let mut count = 0u32;
        if has_digits {
            while i < fmt.len() && fmt[i].is_ascii_digit() {
                count = count
                    .wrapping_mul(10)
                    .wrapping_add(u32::from(fmt[i] - b'0'));
                i += 1;
            }
            if (count as u16) == 0 {
                count = 1;
            }
        } else {
            count = 1;
        }
        if i >= fmt.len() || fmt[i] == 0 {
            return 0;
        }
        let ch = fmt[i];
        i += 1;
        match ch {
            b's' | b'b' | b'x' => total = total.wrapping_add(count),
            b'w' => total = total.wrapping_add(count.wrapping_mul(2)),
            b't' => total = total.wrapping_add(count.wrapping_mul(3)),
            b'd' => total = total.wrapping_add(count.wrapping_mul(4)),
            b'q' => total = total.wrapping_add(count.wrapping_mul(8)),
            b'n' => {
                if !has_digits || (count & 1) != 0 {
                    return 0;
                }
                total = total.wrapping_add(u32::from((count as u16) >> 1));
            }
            _ => return 0,
        }
    }
    total
}

/// Exact `_nv037381rm` (`0x68e1af0`): `inforomUnpackObject(fmt, packed, unpacked)`.
/// Returns `Ok(bytes_written)` on success or `Err(NvStatus(0x44))` on format/bounds error.
pub fn inforom_unpack_object(fmt: &[u8], packed: &[u8], out: &mut [u8]) -> Result<usize, NvStatus> {
    let mut fi = 0usize;
    let mut pi = 0usize;
    let mut oi = 0usize;
    while fi < fmt.len() && fmt[fi] != 0 {
        let mut count = 1u16;
        if fmt[fi].is_ascii_digit() {
            let mut acc = 0u16;
            while fi < fmt.len() && fmt[fi].is_ascii_digit() {
                acc = acc.wrapping_mul(10).wrapping_add(u16::from(fmt[fi] - b'0'));
                fi += 1;
            }
            count = if acc == 0 { 1 } else { acc };
        }
        if fi >= fmt.len() || fmt[fi] == 0 {
            return Err(NvStatus(0x44));
        }
        let ch = fmt[fi];
        fi += 1;
        match ch {
            b'x' => {
                let n = count as usize;
                let src = packed.get(pi..pi + n).ok_or(NvStatus(0x44))?;
                let adv = (n + 3) & !3;
                if oi + adv > out.len() {
                    return Err(NvStatus(0x44));
                }
                copy_bytes(&mut out[oi..oi + n], src);
                pi += n;
                oi += adv;
            }
            b'n' => {
                if (count & 1) != 0 {
                    return Err(NvStatus(0x44));
                }
                let mut rem = count;
                while rem > 0 {
                    let b = *packed.get(pi).ok_or(NvStatus(0x44))?;
                    pi += 1;
                    if oi + 8 > out.len() {
                        return Err(NvStatus(0x44));
                    }
                    crate::le::idx::put_u32(out, oi, u32::from(b & 0xf));
                    crate::le::idx::put_u32(out, oi + 4, u32::from(b >> 4));
                    oi += 8;
                    rem -= 2;
                }
            }
            b's' | b'b' | b'w' | b't' | b'd' | b'q' => {
                for _ in 0..count {
                    match ch {
                        b's' => {
                            let b = *packed.get(pi).ok_or(NvStatus(0x44))?;
                            pi += 1;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            let v = (b as i8) as i32 as u32;
                            crate::le::idx::put_u32(out, oi, v);
                            oi += 4;
                        }
                        b'b' => {
                            let b = *packed.get(pi).ok_or(NvStatus(0x44))?;
                            pi += 1;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            crate::le::idx::put_u32(out, oi, u32::from(b));
                            oi += 4;
                        }
                        b'w' => {
                            let s = packed.get(pi..pi + 2).ok_or(NvStatus(0x44))?;
                            pi += 2;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            let v = u32::from(crate::le::idx::u16(s, 0));
                            crate::le::idx::put_u32(out, oi, v);
                            oi += 4;
                        }
                        b't' => {
                            let s = packed.get(pi..pi + 3).ok_or(NvStatus(0x44))?;
                            pi += 3;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            let v =
                                u32::from(s[0]) | (u32::from(s[1]) << 8) | (u32::from(s[2]) << 16);
                            crate::le::idx::put_u32(out, oi, v);
                            oi += 4;
                        }
                        b'd' => {
                            let s = packed.get(pi..pi + 4).ok_or(NvStatus(0x44))?;
                            pi += 4;
                            if oi + 4 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            crate::le::idx::copy(&mut out[oi..oi + 4], s);
                            oi += 4;
                        }
                        b'q' => {
                            let s = packed.get(pi..pi + 8).ok_or(NvStatus(0x44))?;
                            pi += 8;
                            if oi + 8 > out.len() {
                                return Err(NvStatus(0x44));
                            }
                            crate::le::idx::copy(&mut out[oi..oi + 8], s);
                            oi += 8;
                        }
                        _ => unreachable!(),
                    }
                }
            }
            _ => return Err(NvStatus(0x44)),
        }
    }
    Ok(oi)
}

/// Exact `_nv037098rm` (`0x68e10f0`): scans `words` for the first non-zero 32-bit word and
/// returns `popcount(word) & 1 != 0` (used for `SEN`/`EEN`/`DEN` InfoROM objects).
pub fn inforom_first_nonzero_parity(words: &[u32]) -> bool {
    for &w in words {
        if w != 0 {
            return (w.count_ones() & 1) != 0;
        }
    }
    false
}

/// Parses an 8-byte InfoROM object header, optionally verifying the inner object
/// checksum byte. Flat-ROM callers must pass `verify_checksum = true`; GP100/GV100
/// block-FS callers pass `false` because that format does not maintain the byte. It has
/// a checksum per block instead, which is not checked with state bit 3 set.
fn parse_inforom_header_with_checksum(
    raw: &[u8],
    verify_checksum: bool,
) -> Result<InfoRomObjectHeader, NvStatus> {
    if raw.len() < 8 {
        return Err(NvStatus(0x25));
    }
    let size = crate::le::idx::u16(raw, 5);
    // For `PBL` stock looks at the version before the size (stock divergence SD-104).
    if (size as usize) < 8 || (size as usize) > raw.len() {
        return Err(NvStatus(0x25));
    }
    if verify_checksum && !inforom_verify_checksum(&raw[..size as usize]) {
        return Err(NvStatus(0x25));
    }
    Ok(InfoRomObjectHeader {
        object_type: [raw[0], raw[1], raw[2]],
        version: raw[3],
        subversion: raw[4],
        size,
        checksum: raw[7],
    })
}

/// Parses and checksum-validates an 8-byte InfoROM object header.
pub fn parse_inforom_header(raw: &[u8]) -> Result<InfoRomObjectHeader, NvStatus> {
    parse_inforom_header_with_checksum(raw, true)
}

/// Parses an InfoROM `ROM` / `RFR` / `ROX` root directory object (`_nv013760rm`).
pub fn parse_inforom_directory(raw: &[u8]) -> Result<InfoRomDirectory, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if !crate::le::idx::eq(&header.object_type, b"ROM")
        && !crate::le::idx::eq(&header.object_type, b"RFR")
        && !crate::le::idx::eq(&header.object_type, b"ROX")
    {
        return Err(NvStatus(0x25));
    }
    let max_slots = match header.size {
        0x40 => 10usize,
        0x70 => 19usize,
        _ => return Err(NvStatus(0x25)),
    };
    let mut entries = [InfoRomDirEntry {
        object_type: [0; 3],
        offset: 0,
    }; 19];
    let mut count = 0usize;
    for slot in 0..max_slots {
        let off = 0xe + slot * 5;
        let b0 = raw[off];
        let b1 = raw[off + 1];
        let b2 = raw[off + 2];
        let is_zero = b0 == 0 && b1 == 0 && b2 == 0;
        let is_erased = (b0 & b1 & b2) == 0xff;
        if !is_zero && !is_erased {
            entries[count] = InfoRomDirEntry {
                object_type: [b0, b1, b2],
                offset: u16::from_le_bytes([raw[off + 3], raw[off + 4]]),
            };
            count += 1;
        }
    }
    Ok(InfoRomDirectory {
        header,
        count: count as u8,
        entries,
    })
}

/// Parses an InfoROM `IMG` object (`"3s2bwb16b4w32b"`, 64 bytes, `_nv037086rm`).
pub fn parse_inforom_img(raw: &[u8]) -> Result<InfoRomImg, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if inforom_validate_object_header(b"IMG", 64, raw) != NvStatus::OK {
        return Err(NvStatus(0x25));
    }
    let mut version_str = [0u8; 16];
    copy_bytes(&mut version_str, &raw[8..24]);
    let flags = [
        u16::from_le_bytes([raw[24], raw[25]]),
        u16::from_le_bytes([raw[26], raw[27]]),
        u16::from_le_bytes([raw[28], raw[29]]),
        u16::from_le_bytes([raw[30], raw[31]]),
    ];
    Ok(InfoRomImg {
        header,
        version_str,
        flags,
    })
}

/// Parses an InfoROM `OBD` board info object (`"3s2bwbd116b"` 128B or `"3s2bwbd111b3d89b"` 224B).
pub fn parse_inforom_obd(raw: &[u8]) -> Result<InfoRomObd, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if !crate::le::idx::eq(&header.object_type, b"OBD") || header.size < 128 {
        return Err(NvStatus(0x25));
    }
    let build_date = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let mut marketing_name = [0u8; 24];
    let mut serial_number = [0u8; 16];
    let mut part_number = [0u8; 20];
    copy_bytes(&mut marketing_name, &raw[12..36]);
    copy_bytes(&mut serial_number, &raw[36..52]);
    copy_bytes(&mut part_number, &raw[52..72]);
    Ok(InfoRomObd {
        header,
        build_date,
        marketing_name,
        serial_number,
        part_number,
    })
}

/// Parses an InfoROM `OEM` object (`"3s2bwb504b"`, 512 bytes, `_nv037346rm`).
pub fn parse_inforom_oem(raw: &[u8]) -> Result<InfoRomOem, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if inforom_validate_object_header(b"OEM", 512, raw) != NvStatus::OK {
        return Err(NvStatus(0x25));
    }
    let mut oem_info_prefix = [0u8; 64];
    copy_bytes(&mut oem_info_prefix, &raw[8..72]);
    Ok(InfoRomOem {
        header,
        oem_info_prefix,
        payload_len: 504,
    })
}

/// Parses an InfoROM `ECC` object (v3 / v4.1 / v5 / v6 aggregate SBE/DBE counts).
///
/// For `v4.1` (`_nv037406rm` `"3s2bwb2d..."`, `_nv037265rm`), each of the 16 FB
/// partitions at packed `raw[0x10 + p*20..]` holds 4 `(u32 sbe, u8 dbe)` pairs
/// (`ltc[0], ltc[1], subp[0], subp[1]`).
pub fn parse_inforom_ecc(raw: &[u8]) -> Result<InfoRomEcc, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if !crate::le::idx::eq(&header.object_type, b"ECC") || header.size < 24 {
        return Err(NvStatus(0x25));
    }
    let (sbe_total, dbe_total) = match header.version {
        3 => {
            let sbe = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) as u64;
            let dbe = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]) as u64;
            (sbe, dbe)
        }
        4 if header.subversion == 1 => {
            let mut sbe = 0u64;
            let mut dbe = 0u64;
            if !for_each_inforom_ecc_v41_partition(&header, raw, |_, entry| {
                sbe = sbe
                    .saturating_add(u64::from(entry[4]))
                    .saturating_add(u64::from(entry[6]));
                dbe = dbe
                    .saturating_add(u64::from(entry[5]))
                    .saturating_add(u64::from(entry[7]));
            }) {
                return Err(NvStatus(0x25));
            }
            (sbe, dbe)
        }
        5 | 6 => {
            let sbe = u64::from_le_bytes([
                raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
            ]);
            let dbe = u64::from_le_bytes([
                raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23],
            ]);
            (sbe, dbe)
        }
        _ => return Err(NvStatus(0x56)), // NV_ERR_NOT_SUPPORTED
    };
    Ok(InfoRomEcc {
        header,
        sbe_total,
        dbe_total,
    })
}

#[inline]
fn decode_inforom_ecc_v41_partition(raw: &[u8], b: usize) -> [u32; 8] {
    [
        crate::le::idx::u32(raw, b),
        u32::from(raw[b + 4]),
        crate::le::idx::u32(raw, b + 5),
        u32::from(raw[b + 9]),
        crate::le::idx::u32(raw, b + 10),
        u32::from(raw[b + 14]),
        crate::le::idx::u32(raw, b + 15),
        u32::from(raw[b + 19]),
    ]
}

#[inline]
fn for_each_inforom_ecc_v41_partition(
    header: &InfoRomObjectHeader,
    raw: &[u8],
    mut visit: impl FnMut(usize, [u32; 8]),
) -> bool {
    const NEEDED: usize = 0x10 + 16 * 20;
    if !crate::le::idx::eq(&header.object_type, b"ECC")
        || header.version != 4
        || header.subversion != 1
        || header.size < NEEDED as u16
        || raw.len() < NEEDED
    {
        return false;
    }
    let mut p = 0usize;
    while p < 16 {
        visit(p, decode_inforom_ecc_v41_partition(raw, 0x10 + p * 20));
        p += 1;
    }
    true
}

/// Decodes InfoROM `ECC` v4.1 per-partition counters into `out` in place (`0` kernel stack,
/// no `memcpy`/`memset`), matching `_nv037406rm` + `_nv037265rm`.
/// Each `[u32; 8]` partition holds `[ltc0_sbe, ltc0_dbe, ltc1_sbe, ltc1_dbe, fb0_sbe, fb0_dbe, fb1_sbe, fb1_dbe]`.
/// Set `verify_checksum = false` when decoding an object already verified at the JFFS block level.
#[inline(never)]
pub fn parse_inforom_ecc_v41_into_with_checksum(
    raw: &[u8],
    verify_checksum: bool,
    out: &mut [[u32; 8]; 16],
) -> bool {
    let Ok(header) = parse_inforom_header_with_checksum(raw, verify_checksum) else {
        return false;
    };
    for_each_inforom_ecc_v41_partition(&header, raw, |p, entry| {
        let mut k = 0usize;
        while k < 8 {
            out[p][k] = entry[k];
            k += 1;
        }
    })
}

/// Decodes InfoROM `ECC` v4.1 per-partition counters into `out` in place, verifying the
/// inner object checksum (`inforom_verify_checksum`).
pub fn parse_inforom_ecc_v41_into(raw: &[u8], out: &mut [[u32; 8]; 16]) -> bool {
    parse_inforom_ecc_v41_into_with_checksum(raw, true, out)
}

/// Parses an InfoROM `RRL` row-remapper log object (`_nv037182rm` / `_nv037183rm`).
pub fn parse_inforom_rrl(raw: &[u8]) -> Result<InfoRomRrl, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if !crate::le::idx::eq(&header.object_type, b"RRL") || header.size < 20 {
        return Err(NvStatus(0x25));
    }
    let flags = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let raw_max = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
    let max_entry_count = if raw_max.wrapping_sub(1) > 0x1ff {
        0x200
    } else {
        raw_max
    };
    let valid_entries = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]);
    Ok(InfoRomRrl {
        header,
        flags,
        max_entry_count,
        valid_entries,
    })
}

/// Maximum number of retired pages in an InfoROM `PBL` v2.00 / v3.00 object (`_nv037253rm`).
pub const INFOROM_PBL_MAX_ENTRIES: usize = 64;

/// Retired-page entries decoded from an InfoROM `PBL` object, in the order stock
/// `_nv057676rm` serializes them into `NV2080_CTRL_FB_GET_OFFLINED_PAGES_PARAMS.offlined[]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PblEntries {
    /// `OK` once a list was read, also one without pages. Otherwise what stock's
    /// `FB_GET_OFFLINED_PAGES` returns for the reason that there is none.
    pub status: NvStatus,
    /// Number of valid entries in each array (stock's `validEntries`).
    pub count: usize,
    /// 28-bit 4 KiB page frame numbers with ECC on (reply `+0`).
    pub ecc_on: [u32; INFOROM_PBL_MAX_ENTRIES],
    /// 28-bit page frame numbers with ECC off (reply `+8`).
    pub ecc_off: [u32; INFOROM_PBL_MAX_ENTRIES],
    /// Bits `[31:29]` of the ECC-off word: the retirement source (reply `+20`).
    pub sources: [u8; INFOROM_PBL_MAX_ENTRIES],
    /// Upper dword of the ECC-off word: the RBC address (reply `+16`).
    pub rbc: [u32; INFOROM_PBL_MAX_ENTRIES],
    /// Per-page timestamp; only the v3.00 object carries the array (reply `+28`).
    pub timestamps: [u32; INFOROM_PBL_MAX_ENTRIES],
}

impl PblEntries {
    /// No list was read: 0x56, what `_nv037253rm` makes of every failed version lookup.
    pub const NOT_READ: NvStatus = NvStatus::NOT_SUPPORTED;
    pub const EMPTY: Self = Self {
        status: Self::NOT_READ,
        count: 0,
        ecc_on: [0; INFOROM_PBL_MAX_ENTRIES],
        ecc_off: [0; INFOROM_PBL_MAX_ENTRIES],
        sources: [0; INFOROM_PBL_MAX_ENTRIES],
        rbc: [0; INFOROM_PBL_MAX_ENTRIES],
        timestamps: [0; INFOROM_PBL_MAX_ENTRIES],
    };

    pub const fn new() -> Self {
        Self::EMPTY
    }
    /// Forgets the list; the arrays past `count` are never read.
    pub fn clear(&mut self) {
        self.status = Self::NOT_READ;
        self.count = 0;
    }
}

impl Default for PblEntries {
    fn default() -> Self {
        Self::new()
    }
}

/// Slots in each of the two page arrays of a `PBL` object. Checks in stock's order: the version
/// (`_nv037253rm`, 0x56), the size word, which must be the size that belongs to the version, and
/// the tag (both `_nv013828rm`, 0x25).
fn inforom_pbl_array_slots(header: &InfoRomObjectHeader, raw: &[u8]) -> Result<u8, NvStatus> {
    let (size, slots) = match (header.version, header.subversion) {
        (2, 0) => (1040, 64),
        (2, 1) => (336, 20),
        (3, 0) => (1292, 64),
        _ => return Err(NvStatus(0x56)),
    };
    match inforom_validate_object_header(b"PBL", size, raw) {
        NvStatus::OK => Ok(slots),
        refused => Err(refused),
    }
}

/// Decodes all retired-page entries from a raw InfoROM `PBL` object using the exact
/// stock 580.178.04 `_nv037253rm` / `_nv057676rm` packed layout:
/// - v2.00 (`"3s2bwb3b128q5b"`, 1040 B): 64 × `u64` ECC-on at `+11`, 64 × `u64` ECC-off at `+523`
/// - v2.01 (`"3s2bwb3b40q5b"`, 336 B): 20 × `u64` ECC-on at `+11`, 20 × `u64` ECC-off at `+171`
/// - v3.00 (`"3s2bwb3b128q64d1b"`, 1292 B): the v2.00 arrays, then 64 × `u32` timestamps at `+1035`
///
/// `out.ecc_on` / `out.ecc_off` are the 28-bit 4 KiB page frame numbers
/// (`low32 & 0x0fff_ffff`; physical VRAM byte address = `pfn << 12`), `out.sources` holds
/// bits `[31:29]` of the ECC-off low word (retirement cause: SBE/DBE), `out.rbc` the upper
/// dword of the ECC-off word and `out.timestamps` the v3.00 per-page timestamps (zero for
/// the v2.x objects, which have no timestamp array).
pub fn parse_inforom_pbl_entries(
    raw: &[u8],
    out: &mut PblEntries,
) -> Result<(InfoRomObjectHeader, usize), NvStatus> {
    parse_inforom_pbl_entries_with_checksum(raw, true, out)
}

/// Like [`parse_inforom_pbl_entries`], but allows callers that read the object from the
/// GP100/GV100 block-FS InfoROM to skip the inner object checksum byte, which that format
/// does not maintain. See [`parse_inforom_header_with_checksum`].
pub fn parse_inforom_pbl_entries_with_checksum(
    raw: &[u8],
    verify_checksum: bool,
    out: &mut PblEntries,
) -> Result<(InfoRomObjectHeader, usize), NvStatus> {
    let header = parse_inforom_header_with_checksum(raw, verify_checksum)?;
    let array_slots = usize::from(inforom_pbl_array_slots(&header, raw)?);
    // Only the v3.00 object limits the count itself; 0 and more than 64 mean 64.
    let max_valid = match (header.version, raw[10]) {
        (3, cap @ 1..=64) => usize::from(cap),
        _ => array_slots,
    };
    let ecc_on_base = 11usize;
    let ecc_off_base = ecc_on_base + array_slots * 8;
    // v3.00 appends one 32-bit timestamp per page after the two 64-bit arrays.
    let timestamp_base = if (header.version, header.subversion) == (3, 0) {
        ecc_off_base + array_slots * 8
    } else {
        usize::MAX
    };
    let count = usize::from(raw[9])
        .min(max_valid)
        .min(INFOROM_PBL_MAX_ENTRIES);
    let mut valid = 0usize;
    let mut i = 0usize;
    while i < count {
        let on_off = ecc_on_base + i * 8;
        let off_off = ecc_off_base + i * 8;
        if off_off + 8 > raw.len() {
            break;
        }
        let on_lo = crate::le::idx::u32(raw, on_off);
        let off_lo = crate::le::idx::u32(raw, off_off);
        out.ecc_on[valid] = on_lo & 0x0fff_ffff;
        out.ecc_off[valid] = off_lo & 0x0fff_ffff;
        out.sources[valid] = (off_lo >> 29) as u8;
        out.rbc[valid] = crate::le::idx::u32(raw, off_off + 4);
        out.timestamps[valid] =
            if timestamp_base != usize::MAX && timestamp_base + i * 4 + 4 <= raw.len() {
                crate::le::idx::u32(raw, timestamp_base + i * 4)
            } else {
                0
            };
        valid += 1;
        i += 1;
    }
    out.count = valid;
    out.status = NvStatus::OK;
    Ok((header, valid))
}

/// Parses an InfoROM `PBL` page-blacklist object (v2.00 `"3s2bwb3b128q5b"`,
/// v2.01 `"3s2bwb3b40q5b"`, v3.00 `"3s2bwb3b128q64d1b"`).
pub fn parse_inforom_pbl(raw: &[u8]) -> Result<InfoRomPbl, NvStatus> {
    let header = parse_inforom_header(raw)?;
    let array_slots = inforom_pbl_array_slots(&header, raw)?;
    // Per-array retired-page capacity (ECC-on and ECC-off describe the same pages in two
    // ECC modes). Only v3.00 caps the count via byte 10; 0 and > 64 mean full capacity.
    let max_entries = match (header.version, raw[10]) {
        (3, cap @ 1..=64) => u16::from(cap),
        _ => u16::from(array_slots),
    };
    let page_size_log2 = raw[8];
    let retired_count = raw[9];
    let mut sample_pages = [0u64; 8];
    let take = usize::from(retired_count)
        .min(usize::from(max_entries))
        .min(8);
    for (idx, dst) in sample_pages.iter_mut().enumerate().take(take) {
        let off = 11 + idx * 8;
        let lo = crate::le::idx::u32(raw, off);
        *dst = u64::from(lo & 0x0fff_ffff) << 12;
    }
    Ok(InfoRomPbl {
        header,
        page_size_log2,
        retired_count,
        max_entries,
        sample_pages,
    })
}

/// Parses an InfoROM `PWR` power/TGP limits object.
pub fn parse_inforom_pwr(raw: &[u8]) -> Result<InfoRomPwr, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if !crate::le::idx::eq(&header.object_type, b"PWR") || header.size < 20 {
        return Err(NvStatus(0x25));
    }
    Ok(InfoRomPwr {
        header,
        rated_tgp_mw: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
        max_tgp_mw: u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
        min_tgp_mw: u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]),
    })
}

/// Parses an InfoROM `SEN` / `EEN` / `DEN` object (`"3s2bwb26d"`, 112 bytes, `_nv037353rm`).
pub fn parse_inforom_sen(raw: &[u8]) -> Result<InfoRomSen, NvStatus> {
    parse_inforom_sen_with_checksum(raw, true)
}

/// [`parse_inforom_sen`] with the checksum check optional, as in [`parse_inforom_header_with_checksum`].
pub fn parse_inforom_sen_with_checksum(raw: &[u8], verify: bool) -> Result<InfoRomSen, NvStatus> {
    let header = parse_inforom_header_with_checksum(raw, verify)?;
    if (!crate::le::idx::eq(&header.object_type, b"SEN")
        && !crate::le::idx::eq(&header.object_type, b"EEN")
        && !crate::le::idx::eq(&header.object_type, b"DEN"))
        || header.size != 112
    {
        return Err(NvStatus(0x25));
    }
    let mut words = [0u32; 26];
    let mut first_nonzero_word = 0u32;
    for (idx, dst) in words.iter_mut().enumerate() {
        let off = 8 + idx * 4;
        let w = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        *dst = w;
        if first_nonzero_word == 0 && w != 0 {
            first_nonzero_word = w;
        }
    }
    Ok(InfoRomSen {
        header,
        parity_enabled: inforom_first_nonzero_parity(&words),
        first_nonzero_word,
    })
}

/// Parses an InfoROM `GXI` GSP/InfoROM metadata object (`_nv037249rm`).
pub fn parse_inforom_gxi(raw: &[u8]) -> Result<InfoRomGxi, NvStatus> {
    let header = parse_inforom_header(raw)?;
    if !crate::le::idx::eq(&header.object_type, b"GXI") || header.size < 16 {
        return Err(NvStatus(0x25));
    }
    let activation_state = raw[8];
    Ok(InfoRomGxi {
        header,
        activation_state,
        metadata_len: header.size.saturating_sub(8),
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    fn finalize_inforom(buf: &mut [u8], tag: &[u8; 3], ver: u8, subver: u8) {
        let sz = buf.len() as u16;
        buf[0..3].copy_from_slice(tag);
        buf[3] = ver;
        buf[4] = subver;
        buf[5..7].copy_from_slice(&sz.to_le_bytes());
        buf[7] = 0;
        buf[7] = inforom_calculate_checksum(buf);
    }

    #[test]
    fn inforom_format_size_unpack_checksum_and_all_objects_parse() {
        // Exact _nv036917rm sizes
        assert_eq!(inforom_packed_object_size(b"3s2bwb"), 8);
        assert_eq!(inforom_packed_object_size(b"3s2bwb16b4w32b"), 64);
        assert_eq!(inforom_packed_object_size(b"3s2bwbd116b"), 128);
        assert_eq!(inforom_packed_object_size(b"3s2bwbd111b3d89b"), 224);
        assert_eq!(inforom_packed_object_size(b"3s2bwb504b"), 512);
        assert_eq!(inforom_packed_object_size(b"3s2bwb26d"), 112);
        assert_eq!(inforom_packed_object_size(b"3s2bwb3b128q5b"), 1040);
        assert_eq!(inforom_packed_object_size(b"3s2bwb3b40q5b"), 336);
        assert_eq!(inforom_packed_object_size(b"3s2bwb3b128q64d1b"), 1292);
        assert_eq!(inforom_packed_object_size(b"3n"), 0); // odd nibbles rejected

        // RFR 128B block validation (_nv013819rm)
        let mut rfr_hdr = [0u8; 16];
        let mut rfr_pay = [0x11u8; 0x70];
        rfr_hdr[0] = 0x01; // bit 3 clear -> checksum enforced
        rfr_hdr[1..4].copy_from_slice(b"OBD");
        let mut sum = 0u8;
        for (i, &b) in rfr_hdr.iter().enumerate() {
            if i != 8 {
                sum = sum.wrapping_add(b);
            }
        }
        for &b in &rfr_pay {
            sum = sum.wrapping_add(b);
        }
        rfr_hdr[8] = 0u8.wrapping_sub(sum);
        assert_eq!(inforom_validate_rfr_block(&rfr_hdr, &rfr_pay), NvStatus::OK);
        rfr_pay[0] ^= 1;
        assert_eq!(
            inforom_validate_rfr_block(&rfr_hdr, &rfr_pay),
            NvStatus(0x25)
        );
        rfr_hdr[0] |= 1 << 3; // skip bit
        assert_eq!(inforom_validate_rfr_block(&rfr_hdr, &rfr_pay), NvStatus::OK);

        // ROM directory (_nv013760rm)
        let mut rom_dir = [0u8; 0x40];
        rom_dir[0x0e..0x13].copy_from_slice(&[b'O', b'B', b'D', 0x00, 0x01]);
        rom_dir[0x13..0x18].copy_from_slice(&[0xff, 0xff, 0xff, 0x00, 0x00]);
        rom_dir[0x18..0x1d].copy_from_slice(&[b'I', b'M', b'G', 0x40, 0x02]);
        finalize_inforom(&mut rom_dir, b"ROM", 1, 0);
        let dir = parse_inforom_directory(&rom_dir).unwrap();
        assert_eq!(dir.count, 2);
        assert_eq!(&dir.entries[0].object_type, b"OBD");
        assert_eq!(dir.entries[0].offset, 0x0100);
        assert_eq!(&dir.entries[1].object_type, b"IMG");
        assert_eq!(dir.entries[1].offset, 0x0240);

        // IMG
        let mut img = [0u8; 64];
        img[8..24].copy_from_slice(b"G500.0200.00.02\0");
        finalize_inforom(&mut img, b"IMG", 1, 0);
        let parsed_img = parse_inforom_img(&img).unwrap();
        assert_eq!(&parsed_img.version_str[..15], b"G500.0200.00.02");

        // OBD
        let mut obd = [0u8; 128];
        obd[8..12].copy_from_slice(&0x5a00_1234u32.to_le_bytes());
        obd[12..22].copy_from_slice(b"Tesla V100");
        obd[36..44].copy_from_slice(b"03245180");
        obd[52..62].copy_from_slice(b"692-2G500-");
        finalize_inforom(&mut obd, b"OBD", 1, 0);
        let parsed_obd = parse_inforom_obd(&obd).unwrap();
        assert_eq!(parsed_obd.build_date, 0x5a00_1234);
        assert_eq!(&parsed_obd.marketing_name[..10], b"Tesla V100");

        // OEM
        let mut oem = [0u8; 512];
        oem[8..14].copy_from_slice(b"NVIDIA");
        finalize_inforom(&mut oem, b"OEM", 1, 0);
        assert_eq!(
            &parse_inforom_oem(&oem).unwrap().oem_info_prefix[..6],
            b"NVIDIA"
        );

        // ECC v5
        let mut ecc = [0u8; 32];
        ecc[8..16].copy_from_slice(&42u64.to_le_bytes());
        ecc[16..24].copy_from_slice(&3u64.to_le_bytes());
        finalize_inforom(&mut ecc, b"ECC", 5, 0);
        let parsed_ecc = parse_inforom_ecc(&ecc).unwrap();
        assert_eq!((parsed_ecc.sbe_total, parsed_ecc.dbe_total), (42, 3));

        // RRL clamping (_nv037182rm)
        let mut rrl = [0u8; 32];
        rrl[12..16].copy_from_slice(&0u32.to_le_bytes()); // 0 -> clamped to 0x200
        rrl[16..20].copy_from_slice(&7u32.to_le_bytes());
        finalize_inforom(&mut rrl, b"RRL", 1, 0);
        let parsed_rrl = parse_inforom_rrl(&rrl).unwrap();
        assert_eq!(parsed_rrl.max_entry_count, 0x200);
        assert_eq!(parsed_rrl.valid_entries, 7);

        // PBL v2.01 (20 slots per array; low 28 bits = 4 KiB PFN, upper bits are flags/RBC)
        let mut pbl = [0u8; 336];
        pbl[8] = 12;
        pbl[9] = 1;
        let pbl_word: u64 = (0xdead_beefu64 << 32) | u64::from((0x5u32 << 28) | 0x0001_2345);
        pbl[11..19].copy_from_slice(&pbl_word.to_le_bytes());
        finalize_inforom(&mut pbl, b"PBL", 2, 1);
        let parsed_pbl = parse_inforom_pbl(&pbl).unwrap();
        assert_eq!(parsed_pbl.max_entries, 20);
        assert_eq!(parsed_pbl.sample_pages[0], 0x1234_5000);

        // PBL v3.00 caps max_entries via byte 10 when 1..=64
        let mut pbl3 = [0u8; 1292];
        pbl3[8] = 12;
        pbl3[9] = 3;
        pbl3[10] = 2;
        pbl3[11..19].copy_from_slice(&u64::from(0x0000_000au32).to_le_bytes());
        pbl3[19..27].copy_from_slice(&u64::from(0x0000_000bu32).to_le_bytes());
        pbl3[27..35].copy_from_slice(&u64::from(0x0000_000cu32).to_le_bytes());
        finalize_inforom(&mut pbl3, b"PBL", 3, 0);
        let parsed_pbl3 = parse_inforom_pbl(&pbl3).unwrap();
        assert_eq!(parsed_pbl3.max_entries, 2);
        assert_eq!(parsed_pbl3.sample_pages[..3], [0xa000, 0xb000, 0]);

        // PWR
        let mut pwr = [0u8; 24];
        pwr[8..12].copy_from_slice(&300_000u32.to_le_bytes());
        pwr[12..16].copy_from_slice(&350_000u32.to_le_bytes());
        pwr[16..20].copy_from_slice(&150_000u32.to_le_bytes());
        finalize_inforom(&mut pwr, b"PWR", 1, 0);
        let parsed_pwr = parse_inforom_pwr(&pwr).unwrap();
        assert_eq!(parsed_pwr.rated_tgp_mw, 300_000);

        // SEN (_nv037098rm popcount parity)
        let mut sen = [0u8; 112];
        sen[12..16].copy_from_slice(&0b1011u32.to_le_bytes()); // popcount=3 -> odd -> true
        finalize_inforom(&mut sen, b"SEN", 1, 0);
        let parsed_sen = parse_inforom_sen(&sen).unwrap();
        assert!(parsed_sen.parity_enabled);
        assert_eq!(parsed_sen.first_nonzero_word, 0b1011);

        // GXI
        let mut gxi = [0u8; 24];
        gxi[8] = 1;
        finalize_inforom(&mut gxi, b"GXI", 1, 0);
        assert_eq!(parse_inforom_gxi(&gxi).unwrap().activation_state, 1);
    }

    /// Stock takes a list only at the exact size of its version and with the right tag. The version
    /// is checked first. Byte 10 limits the count, here two, in version 3.0 only.
    #[test]
    fn pbl_size_must_be_the_size_of_its_version() {
        let parse = |tag: &[u8; 3], version: u8, sub: u8, size: usize| {
            let mut pbl = [0u8; 1536];
            pbl[9..11].copy_from_slice(&[2, 1]);
            finalize_inforom(&mut pbl[..size], tag, version, sub);
            let mut entries = PblEntries::new();
            let list = parse_inforom_pbl_entries(&pbl, &mut entries).map(|(_, count)| count);
            assert_eq!(entries.count, list.unwrap_or(0));
            assert_eq!(parse_inforom_pbl(&pbl).map(|_| ()), list.map(|_| ()));
            list
        };
        for (version, sub, size, count) in [(2, 0, 1040, 2), (2, 1, 336, 2), (3, 0, 1292, 1)] {
            assert_eq!(parse(b"PBL", version, sub, size), Ok(count));
            for (tag, wrong) in [
                (b"PBL", 8),
                (b"PBL", size - 1),
                (b"PBL", size + 1),
                (b"RRL", size),
            ] {
                assert_eq!(parse(tag, version, sub, wrong), Err(NvStatus(0x25)));
                assert_eq!(parse(tag, version, 7, wrong), Err(NvStatus(0x56)));
            }
        }
    }

    #[test]
    fn pbl_v2_entries_carry_rbc_but_no_timestamp() {
        // A v2.00 PBL has no timestamp array (that is v3.00 only), but its ECC-off words
        // still carry the upper dword that stock `_nv057676rm` reports as `rbcAddress`.
        let mut pbl = [0u8; 1040];
        pbl[8] = 12; // 4 KiB pages
        pbl[9] = 1;
        pbl[11..15].copy_from_slice(&0x0012_3456u32.to_le_bytes());
        pbl[523..527].copy_from_slice(&((5u32 << 29) | 0x0011_0001).to_le_bytes());
        pbl[527..531].copy_from_slice(&0xfeed_faceu32.to_le_bytes());
        finalize_inforom(&mut pbl, b"PBL", 2, 0);
        let mut entries = PblEntries::new();
        let (_, count) = parse_inforom_pbl_entries(&pbl, &mut entries).unwrap();
        assert_eq!(count, 1);
        assert_eq!(entries.ecc_on[0], 0x0012_3456);
        assert_eq!(entries.ecc_off[0], 0x0011_0001);
        assert_eq!(entries.sources[0], 5);
        assert_eq!(entries.rbc[0], 0xfeed_face);
        assert_eq!(entries.timestamps[0], 0);
    }

    #[test]
    fn inforom_ecc_v41_parses_4032b_object_and_partitions() {
        let mut ecc = std::vec![0u8; 4032];
        // Partition 1 (`0x10 + 1*20`): ltc0=(5,1), ltc1=(0,0), fb0=(12,2), fb1=(3,0)
        let p1 = 0x10 + 20;
        ecc[p1..p1 + 4].copy_from_slice(&5u32.to_le_bytes());
        ecc[p1 + 4] = 1;
        ecc[p1 + 10..p1 + 14].copy_from_slice(&12u32.to_le_bytes());
        ecc[p1 + 14] = 2;
        ecc[p1 + 15..p1 + 19].copy_from_slice(&3u32.to_le_bytes());
        finalize_inforom(&mut ecc, b"ECC", 4, 1);

        let parsed = parse_inforom_ecc(&ecc).expect("v4.1 ECC object parses");
        assert_eq!((parsed.header.version, parsed.header.subversion), (4, 1));
        assert_eq!((parsed.sbe_total, parsed.dbe_total), (15, 2));

        let mut parts = [[0u32; 8]; 16];
        assert!(parse_inforom_ecc_v41_into(&ecc, &mut parts));
        assert_eq!(parts[1], [5, 1, 0, 0, 12, 2, 3, 0]);
        assert_eq!(parts[0], [0; 8]);
    }
}
