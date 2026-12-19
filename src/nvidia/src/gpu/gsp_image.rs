//! Zero-allocation ELF64 parser for NVIDIA GSP-RM firmware containers (`gsp_ga10x.bin`, `gsp_tu10x.bin`).
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/gsp_image.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`)
//! and verified against Windows `621.47` DriverStore `gsp_ga10x.bin` (`.fwversion = "620.85.01"`,
//! `.fwsignature_gb20x`, `.fwsignature_gr10x`).

use crate::gpu::chip_arch::ArchFamily;

/// Known R620/R580 `.fwversion` prefixes/strings across Linux & Windows NVIDIA packages.
pub const FW_VERSION_WINDOWS_621_47: &str = "620.85.01";
pub const FW_VERSION_LINUX_620_70: &str = "620.70.06";
pub const FW_VERSION_LINUX_620_73: &str = "620.73.04";
pub const FW_VERSION_580_178: &str = "580.178.04";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    Truncated,
    BadElfMagic,
    UnsupportedClass,
    BadSectionTable,
    MissingSection,
}

/// Parsed zero-copy view over a DriverStore GSP-RM ELF64 container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GspElfImage<'a> {
    pub fw_image: &'a [u8],
    pub fw_version: &'a [u8],
    pub signature: &'a [u8],
}

/// Returns the `.fwsignature_<chip>` ELF section name for `arch` (normal or Confidential Computing).
pub const fn signature_section_name(arch: ArchFamily, cc_mode: bool) -> Option<&'static [u8]> {
    match (arch, cc_mode) {
        (ArchFamily::Turing, false) => Some(b".fwsignature_tu10x"),
        (ArchFamily::Ampere, false) => Some(b".fwsignature_ga10x"),
        (ArchFamily::Ada, false) => Some(b".fwsignature_ad10x"),
        (ArchFamily::Hopper, false) => Some(b".fwsignature_gh100"),
        (ArchFamily::Hopper, true) => Some(b".fwsignature_cc_gh100"),
        (ArchFamily::Blackwell1, false) => Some(b".fwsignature_gb10x"),
        (ArchFamily::Blackwell1, true) => Some(b".fwsignature_cc_gb10x"),
        (ArchFamily::Blackwell2, false) => Some(b".fwsignature_gb20x"),
        (ArchFamily::Blackwell2, true) => Some(b".fwsignature_cc_gb20x"),
        (ArchFamily::Rubin, false) => Some(b".fwsignature_gr10x"),
        (ArchFamily::Rubin, true) => Some(b".fwsignature_cc_gr10x"),
        _ => None,
    }
}

fn rd16(b: &[u8], off: usize) -> Result<u16, ImageError> {
    let end = off.checked_add(2).ok_or(ImageError::Truncated)?;
    let s = b.get(off..end).ok_or(ImageError::Truncated)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn rd32(b: &[u8], off: usize) -> Result<u32, ImageError> {
    let end = off.checked_add(4).ok_or(ImageError::Truncated)?;
    let s = b.get(off..end).ok_or(ImageError::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd64(b: &[u8], off: usize) -> Result<u64, ImageError> {
    let end = off.checked_add(8).ok_or(ImageError::Truncated)?;
    let s = b.get(off..end).ok_or(ImageError::Truncated)?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn cstr_eq(strtab: &[u8], off: usize, want: &[u8]) -> bool {
    let Some(end) = off.checked_add(want.len() + 1) else {
        return false;
    };
    let Some(got) = strtab.get(off..end) else {
        return false;
    };
    got[want.len()] == 0 && want.iter().zip(got).all(|(a, b)| a == b)
}

impl<'a> GspElfImage<'a> {
    /// Parses `.fwimage`, `.fwversion`, and the requested `.fwsignature_*` section from `elf`.
    pub fn parse(elf: &'a [u8], arch: ArchFamily, cc_mode: bool) -> Result<Self, ImageError> {
        let sig_name = signature_section_name(arch, cc_mode).ok_or(ImageError::MissingSection)?;
        if elf.len() < 64 {
            return Err(ImageError::Truncated);
        }
        if elf[0..4] != [0x7f, b'E', b'L', b'F'] {
            return Err(ImageError::BadElfMagic);
        }
        // ELFCLASS64 (2), ELFDATA2LSB (1)
        if elf[4] != 2 || elf[5] != 1 {
            return Err(ImageError::UnsupportedClass);
        }

        let shoff = rd64(elf, 40)? as usize;
        let shentsize = rd16(elf, 58)? as usize;
        let shnum = rd16(elf, 60)? as usize;
        let shstrndx = rd16(elf, 62)? as usize;
        if shentsize < 64 || shnum == 0 || shstrndx >= shnum {
            return Err(ImageError::BadSectionTable);
        }

        let section_slice = |idx: usize| -> Result<(usize, &'a [u8]), ImageError> {
            let hdr_off = idx
                .checked_mul(shentsize)
                .and_then(|d| shoff.checked_add(d))
                .ok_or(ImageError::BadSectionTable)?;
            let sh_name = rd32(elf, hdr_off)? as usize;
            let s_off = rd64(elf, hdr_off + 24)? as usize;
            let s_size = rd64(elf, hdr_off + 32)? as usize;
            let s_end = s_off.checked_add(s_size).ok_or(ImageError::Truncated)?;
            let data = elf.get(s_off..s_end).ok_or(ImageError::Truncated)?;
            Ok((sh_name, data))
        };

        let (_, strtab) = section_slice(shstrndx)?;
        let mut fw_image: Option<&'a [u8]> = None;
        let mut fw_version: Option<&'a [u8]> = None;
        let mut signature: Option<&'a [u8]> = None;

        for i in 1..shnum {
            let (name_off, data) = section_slice(i)?;
            if cstr_eq(strtab, name_off, b".fwimage") {
                fw_image = Some(data);
            } else if cstr_eq(strtab, name_off, b".fwversion") {
                fw_version = Some(data);
            } else if cstr_eq(strtab, name_off, sig_name) {
                signature = Some(data);
            }
        }

        let fw_image = fw_image.ok_or(ImageError::MissingSection)?;
        let raw_ver = fw_version.ok_or(ImageError::MissingSection)?;
        let trimmed_ver = match raw_ver.iter().position(|&b| b == 0) {
            Some(pos) => &raw_ver[..pos],
            None => raw_ver,
        };
        let signature = signature.ok_or(ImageError::MissingSection)?;

        if fw_image.is_empty() || trimmed_ver.is_empty() || signature.is_empty() {
            return Err(ImageError::MissingSection);
        }

        Ok(Self {
            fw_image,
            fw_version: trimmed_ver,
            signature,
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::path::Path;
    use std::vec;
    use std::vec::Vec;

    fn build_synthetic_gsp_elf(version: &[u8], sig_section: &[u8]) -> Vec<u8> {
        let mut strtab = vec![0u8];
        let mut add_str = |s: &[u8]| -> u32 {
            let off = strtab.len() as u32;
            strtab.extend_from_slice(s);
            strtab.push(0);
            off
        };
        let n_img = add_str(b".fwimage");
        let n_ver = add_str(b".fwversion");
        let n_sig = add_str(sig_section);
        let n_str = add_str(b".shstrtab");

        let img_data = vec![0xAAu8; 64];
        let mut ver_data = version.to_vec();
        ver_data.push(0);
        let sig_data = vec![0x55u8; 32];

        let mut blob = vec![0u8; 64];
        blob[0..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1]);

        let mut push_sec = |data: &[u8]| -> (u64, u64) {
            let off = blob.len() as u64;
            blob.extend_from_slice(data);
            (off, data.len() as u64)
        };
        let (img_off, img_sz) = push_sec(&img_data);
        let (ver_off, ver_sz) = push_sec(&ver_data);
        let (sig_off, sig_sz) = push_sec(&sig_data);
        let (str_off, str_sz) = push_sec(&strtab);

        let shoff = blob.len() as u64;
        blob[40..48].copy_from_slice(&shoff.to_le_bytes());
        blob[58..60].copy_from_slice(&64u16.to_le_bytes());
        blob[60..62].copy_from_slice(&5u16.to_le_bytes());
        blob[62..64].copy_from_slice(&4u16.to_le_bytes());

        let write_shdr = |dst: &mut Vec<u8>, name: u32, off: u64, sz: u64| {
            let mut h = [0u8; 64];
            h[0..4].copy_from_slice(&name.to_le_bytes());
            h[24..32].copy_from_slice(&off.to_le_bytes());
            h[32..40].copy_from_slice(&sz.to_le_bytes());
            dst.extend_from_slice(&h);
        };
        write_shdr(&mut blob, 0, 0, 0);
        write_shdr(&mut blob, n_img, img_off, img_sz);
        write_shdr(&mut blob, n_ver, ver_off, ver_sz);
        write_shdr(&mut blob, n_sig, sig_off, sig_sz);
        write_shdr(&mut blob, n_str, str_off, str_sz);
        blob
    }

    #[test]
    fn parses_synthetic_gb20x_gsp_elf() {
        let elf = build_synthetic_gsp_elf(b"620.85.01", b".fwsignature_gb20x");
        let parsed = GspElfImage::parse(&elf, ArchFamily::Blackwell2, false).unwrap();
        assert_eq!(parsed.fw_version, b"620.85.01");
        assert_eq!(parsed.fw_image.len(), 64);
        assert_eq!(parsed.signature.len(), 32);

        assert_eq!(
            GspElfImage::parse(&elf, ArchFamily::Rubin, false),
            Err(ImageError::MissingSection)
        );
    }

    #[test]
    fn parses_real_621_47_gsp_ga10x_when_present_externally() {
        let p = Path::new(r"C:\Users\Eric\nvdriver-ref\621.47\Display.Driver\gsp_ga10x.bin");
        if !p.is_file() {
            return;
        }
        let bytes = std::fs::read(p).unwrap();
        let gb202 = GspElfImage::parse(&bytes, ArchFamily::Blackwell2, false).unwrap();
        assert_eq!(gb202.fw_version, FW_VERSION_WINDOWS_621_47.as_bytes());
        assert_eq!(gb202.signature.len(), 0x1000);
        assert!(gb202.fw_image.len() > 0x0100_0000);

        let gr100 = GspElfImage::parse(&bytes, ArchFamily::Rubin, false).unwrap();
        assert_eq!(gr100.signature.len(), 0x1000);
    }

    #[test]
    fn parses_local_driverstore_gsp_ga10x_for_ada_and_blackwell_when_present() {
        let candidate = std::env::var("NVDRIVER_GSP_GA10X_PATH")
            .ok()
            .map(std::path::PathBuf::from)
            .or_else(|| {
                let repo = Path::new(r"C:\Windows\System32\DriverStore\FileRepository");
                let entries = std::fs::read_dir(repo).ok()?;
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let s = name.to_string_lossy();
                    if s.starts_with("nv") && s.contains(".inf_amd64_") {
                        let gsp = entry.path().join("gsp_ga10x.bin");
                        if gsp.is_file() {
                            return Some(gsp);
                        }
                    }
                }
                None
            });
        let Some(p) = candidate else {
            return;
        };
        let bytes = std::fs::read(&p).unwrap();
        for arch in [ArchFamily::Ada, ArchFamily::Blackwell2, ArchFamily::Rubin] {
            let parsed = GspElfImage::parse(&bytes, arch, false).unwrap();
            assert!(!parsed.fw_version.is_empty());
            assert_eq!(parsed.signature.len(), 0x1000);
            assert!(parsed.fw_image.len() > 0x0100_0000);
        }
    }
}
