//! Static PCI admission and firmware-selection table covering Maxwell through Rubin,
//! aligned with `nvdriver/src/nvidia/src/hardware.rs` and `nvdriver/abi/hardware/`.
//!
//! Includes unlocked ex-mining CMP SKUs (`CMP 100-100`, `CMP 100-210`, `CMP 170HX`, etc.)
//! with zero artificial brand, mining, or virtualization lockouts.

use crate::gpu::chip_arch::ArchFamily;

pub const NVIDIA_PCI_VENDOR_ID: u16 = 0x10de;
pub const PCI_CLASS_DISPLAY: u8 = 0x03;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Pre-GSP native Rust bring-up (Maxwell, Pascal, Volta).
    PreGsp,
    /// Dual-capable Turing/Ampere/Ada GPUs (GSP-RM preferred).
    BothGsp,
    /// GSP-RM mandatory (Hopper, Blackwell, Rubin).
    GspOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Product {
    pub device: u16,
    pub subvendor: Option<u16>,
    pub subdevice: Option<u16>,
    pub name: &'static str,
    pub family: ArchFamily,
    pub route: Route,
}

const fn p(device: u16, name: &'static str, family: ArchFamily, route: Route) -> Product {
    Product {
        device,
        subvendor: None,
        subdevice: None,
        name,
        family,
        route,
    }
}

/// Comprehensive discrete GPU PCI admission table across Maxwell 1 through Rubin (`[V]`).
pub const PRODUCTS: &[Product] = &[
    // --- Maxwell 1 (GM107 / GM108) ---
    p(
        0x1380,
        "NVIDIA GeForce GTX 750 Ti",
        ArchFamily::Maxwell1,
        Route::PreGsp,
    ),
    p(
        0x1381,
        "NVIDIA GeForce GTX 750",
        ArchFamily::Maxwell1,
        Route::PreGsp,
    ),
    p(
        0x13ba,
        "NVIDIA Quadro K2200",
        ArchFamily::Maxwell1,
        Route::PreGsp,
    ),
    p(
        0x13bb,
        "NVIDIA Quadro K620",
        ArchFamily::Maxwell1,
        Route::PreGsp,
    ),
    p(
        0x1341,
        "NVIDIA GeForce 840M",
        ArchFamily::Maxwell1,
        Route::PreGsp,
    ),
    // --- Maxwell 2 (GM200 / GM204 / GM206) ---
    p(
        0x17c2,
        "NVIDIA GeForce GTX TITAN X",
        ArchFamily::Maxwell2,
        Route::PreGsp,
    ),
    p(
        0x17c8,
        "NVIDIA GeForce GTX 980 Ti",
        ArchFamily::Maxwell2,
        Route::PreGsp,
    ),
    p(
        0x13c0,
        "NVIDIA GeForce GTX 980",
        ArchFamily::Maxwell2,
        Route::PreGsp,
    ),
    p(
        0x13c2,
        "NVIDIA GeForce GTX 970",
        ArchFamily::Maxwell2,
        Route::PreGsp,
    ),
    p(
        0x1401,
        "NVIDIA GeForce GTX 960",
        ArchFamily::Maxwell2,
        Route::PreGsp,
    ),
    p(
        0x17fd,
        "NVIDIA Tesla M40",
        ArchFamily::Maxwell2,
        Route::PreGsp,
    ),
    p(
        0x13f2,
        "NVIDIA Tesla M60",
        ArchFamily::Maxwell2,
        Route::PreGsp,
    ),
    // --- Pascal (GP100 / GP102 / GP104 / GP106 / GP107 / GP108) ---
    p(
        0x15f8,
        "NVIDIA Tesla P100-PCIE-16GB",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x15f9,
        "NVIDIA Tesla P100-SXM2-16GB",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x1b00,
        "NVIDIA TITAN X (Pascal)",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(0x1b02, "NVIDIA TITAN Xp", ArchFamily::Pascal, Route::PreGsp),
    p(
        0x1b06,
        "NVIDIA GeForce GTX 1080 Ti",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x1b38,
        "NVIDIA Tesla P40",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x1b80,
        "NVIDIA GeForce GTX 1080",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x1b81,
        "NVIDIA GeForce GTX 1070",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(0x1bb3, "NVIDIA Tesla P4", ArchFamily::Pascal, Route::PreGsp),
    p(
        0x1c03,
        "NVIDIA GeForce GTX 1060 6GB",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x1c82,
        "NVIDIA GeForce GTX 1050 Ti",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x1d01,
        "NVIDIA GeForce GT 1030",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    // --- Volta (GV100) ---
    p(0x1d81, "NVIDIA TITAN V", ArchFamily::Volta, Route::PreGsp),
    p(
        0x1db1,
        "NVIDIA Tesla V100-SXM2-16GB",
        ArchFamily::Volta,
        Route::PreGsp,
    ),
    p(
        0x1db4,
        "NVIDIA Tesla V100-PCIE-16GB",
        ArchFamily::Volta,
        Route::PreGsp,
    ),
    p(
        0x1db5,
        "NVIDIA Tesla V100-SXM2-32GB",
        ArchFamily::Volta,
        Route::PreGsp,
    ),
    p(
        0x1db6,
        "NVIDIA Tesla V100-PCIE-32GB",
        ArchFamily::Volta,
        Route::PreGsp,
    ),
    p(
        0x1dba,
        "NVIDIA Quadro GV100",
        ArchFamily::Volta,
        Route::PreGsp,
    ),
    // --- Turing (TU102 / TU104 / TU106 / TU116 / TU117) ---
    p(
        0x1e02,
        "NVIDIA TITAN RTX",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1e04,
        "NVIDIA GeForce RTX 2080 Ti",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1e07,
        "NVIDIA GeForce RTX 2080 Ti",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1e82,
        "NVIDIA GeForce RTX 2080",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1e87,
        "NVIDIA GeForce RTX 2080",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1eb8,
        "NVIDIA Tesla T4",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f02,
        "NVIDIA GeForce RTX 2070",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f08,
        "NVIDIA GeForce RTX 2060",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x2182,
        "NVIDIA GeForce GTX 1660 Ti",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f82,
        "NVIDIA GeForce GTX 1650",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    // --- Ampere (GA100 / GA102 / GA104 / GA106 / GA107) ---
    p(
        0x20b0,
        "NVIDIA A100-SXM4-40GB",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x20b2,
        "NVIDIA A100-SXM4-80GB",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x20b5,
        "NVIDIA A100-PCIE-80GB",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x20f1,
        "NVIDIA A100-PCIE-40GB",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2203,
        "NVIDIA GeForce RTX 3090 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2204,
        "NVIDIA GeForce RTX 3090",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2206,
        "NVIDIA GeForce RTX 3080",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2208,
        "NVIDIA GeForce RTX 3080 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2230,
        "NVIDIA RTX A6000",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(0x2235, "NVIDIA A40", ArchFamily::Ampere, Route::BothGsp),
    p(0x2236, "NVIDIA A10", ArchFamily::Ampere, Route::BothGsp),
    p(
        0x2484,
        "NVIDIA GeForce RTX 3070",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    // GA104M. Same id, name, and BothGsp route as nvdriver `hardware/generated.rs`.
    // Issue #6 stock baseline: PCI\VEN_10DE&DEV_249D, rev A1.
    p(
        0x249d,
        "NVIDIA GeForce RTX 3070 Laptop GPU",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2504,
        "NVIDIA GeForce RTX 3060",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2582,
        "NVIDIA GeForce RTX 3050",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    // --- Ada Lovelace (AD102 / AD103 / AD104 / AD106 / AD107) ---
    p(
        0x2684,
        "NVIDIA GeForce RTX 4090",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(
        0x26b1,
        "NVIDIA RTX 6000 Ada Generation",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(0x26b5, "NVIDIA L40", ArchFamily::Ada, Route::BothGsp),
    p(0x26b9, "NVIDIA L40S", ArchFamily::Ada, Route::BothGsp),
    p(
        0x2704,
        "NVIDIA GeForce RTX 4080",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(
        0x2702,
        "NVIDIA GeForce RTX 4080 SUPER",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(
        0x2782,
        "NVIDIA GeForce RTX 4070 Ti",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(
        0x2786,
        "NVIDIA GeForce RTX 4070",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(0x27b8, "NVIDIA L4", ArchFamily::Ada, Route::BothGsp),
    p(
        0x2803,
        "NVIDIA GeForce RTX 4060 Ti",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(
        0x2882,
        "NVIDIA GeForce RTX 4060",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    // --- Hopper (GH100) ---
    p(
        0x2330,
        "NVIDIA H100 SXM5 80GB",
        ArchFamily::Hopper,
        Route::GspOnly,
    ),
    p(
        0x2331,
        "NVIDIA H100 PCIe",
        ArchFamily::Hopper,
        Route::GspOnly,
    ),
    p(
        0x2335,
        "NVIDIA H200 SXM",
        ArchFamily::Hopper,
        Route::GspOnly,
    ),
    p(
        0x2324,
        "NVIDIA H800 PCIe",
        ArchFamily::Hopper,
        Route::GspOnly,
    ),
    // --- Blackwell 1 (GB100 / GB102 / GB10B) ---
    p(
        0x2900,
        "NVIDIA B100",
        ArchFamily::Blackwell1,
        Route::GspOnly,
    ),
    p(
        0x2901,
        "NVIDIA B200",
        ArchFamily::Blackwell1,
        Route::GspOnly,
    ),
    p(
        0x2941,
        "NVIDIA GB200",
        ArchFamily::Blackwell1,
        Route::GspOnly,
    ),
    // --- Blackwell 2 (GB202 / GB203 / GB205 / GB206 / GB207) — Primary Windows Target ---
    p(
        0x2b85,
        "NVIDIA GeForce RTX 5090",
        ArchFamily::Blackwell2,
        Route::GspOnly,
    ),
    p(
        0x2b87,
        "NVIDIA GeForce RTX 5090 D",
        ArchFamily::Blackwell2,
        Route::GspOnly,
    ),
    p(
        0x2bb1,
        "NVIDIA RTX PRO 6000 Blackwell",
        ArchFamily::Blackwell2,
        Route::GspOnly,
    ),
    p(
        0x2c02,
        "NVIDIA GeForce RTX 5080",
        ArchFamily::Blackwell2,
        Route::GspOnly,
    ),
    p(
        0x2c05,
        "NVIDIA GeForce RTX 5070 Ti",
        ArchFamily::Blackwell2,
        Route::GspOnly,
    ),
    p(
        0x2f04,
        "NVIDIA GeForce RTX 5070",
        ArchFamily::Blackwell2,
        Route::GspOnly,
    ),
    p(
        0x2d04,
        "NVIDIA GeForce RTX 5060 Ti",
        ArchFamily::Blackwell2,
        Route::GspOnly,
    ),
    p(
        0x2d05,
        "NVIDIA GeForce RTX 5060",
        ArchFamily::Blackwell2,
        Route::GspOnly,
    ),
    // --- Rubin (GR100) ---
    p(
        0x3000,
        "NVIDIA Rubin GR100",
        ArchFamily::Rubin,
        Route::GspOnly,
    ),
];

/// Ex-mining CMP cards unlocked for full CUDA compute and P2P (aligned 1:1 with `nvdriver`).
pub const CMP_UNLOCK_PRODUCTS: &[Product] = &[
    p(
        0x15c2,
        "NVIDIA CMP 100-100 (GP100 Unlocked)",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x1b07,
        "NVIDIA P102-100 (GP102 Unlocked)",
        ArchFamily::Pascal,
        Route::PreGsp,
    ),
    p(
        0x1db8,
        "NVIDIA CMP 100-210 (GV100 Unlocked)",
        ArchFamily::Volta,
        Route::PreGsp,
    ),
    p(
        0x1d84,
        "NVIDIA CMP 100-210 (GV100 Unlocked)",
        ArchFamily::Volta,
        Route::PreGsp,
    ),
    p(
        0x1df4,
        "NVIDIA CMP 100-210 (GV100 Unlocked)",
        ArchFamily::Volta,
        Route::PreGsp,
    ),
    p(
        0x1e09,
        "NVIDIA CMP 50HX (TU102 Unlocked)",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f0b,
        "NVIDIA CMP 40HX (TU106 Unlocked)",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f0c,
        "NVIDIA CMP 30HX (TU116 Unlocked)",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x2082,
        "NVIDIA CMP 170HX 10GB (GA100 Unlocked)",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x20b9,
        "NVIDIA CMP 170HX (GA100 Unlocked)",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x20c2,
        "NVIDIA CMP 170HX 8GB (GA100 Unlocked)",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x220a,
        "NVIDIA CMP 70HX (GA104 Unlocked)",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x220c,
        "NVIDIA CMP 70HX (GA104 Unlocked)",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x220d,
        "NVIDIA CMP 90HX (GA102 Unlocked)",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
];

/// Looks up a PCI `(vendor, device)` pair in the static admission + CMP unlock tables.
pub fn admit_pci_device(vendor: u16, device: u16) -> Option<&'static Product> {
    if vendor != NVIDIA_PCI_VENDOR_ID {
        return None;
    }
    PRODUCTS
        .iter()
        .find(|prod| prod.device == device)
        .or_else(|| {
            CMP_UNLOCK_PRODUCTS
                .iter()
                .find(|prod| prod.device == device)
        })
}

/// Checks PCI class/subclass (`0x03` Display Controller, VGA `0x00` or 3D `0x02`) and vendor/device.
pub fn pci_admitted(class: u8, subclass: u8, vendor: u16, device: u16) -> bool {
    if class != PCI_CLASS_DISPLAY
        || (subclass & 0xfd) != 0
        || vendor != NVIDIA_PCI_VENDOR_ID
        || device <= 0x1f
    {
        return false;
    }
    admit_pci_device(vendor, device).is_some()
}

/// PCI id words the stock `UMDRIVERPRIVATE` blob stores for one device.
/// `pci_ven_dev` is `(device << 16) | 0x10de`, the same packing as `rmapi`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbePciNeedles {
    pub pci_dev: u32,
    pub pci_ven_dev: u32,
}

/// Selects an admitted NVIDIA device for the read-only wire probe.
/// KMT physical-adapter ids are 32-bit; a value that does not fit a PCI id is rejected.
pub fn probe_select(vendor: u32, device: u32) -> Option<&'static Product> {
    let vendor = u16::try_from(vendor).ok()?;
    let device = u16::try_from(device).ok()?;
    admit_pci_device(vendor, device)
}

pub fn probe_pci_needles(device: u16) -> ProbePciNeedles {
    ProbePciNeedles {
        pci_dev: u32::from(device),
        pci_ven_dev: (u32::from(device) << 16) | u32::from(NVIDIA_PCI_VENDOR_ID),
    }
}

/// `\\.\NvAdminDevice` sizes in the probe were checked on the RTX 5090 only.
pub fn probe_nvadmin_enabled(device: u16) -> bool {
    device == 0x2b85
}

/// Parses `249d`, `0x249d`, or `10de:249d`. An id that is not admitted is rejected.
pub fn parse_probe_device_arg(arg: &str) -> Option<u16> {
    let s = arg.trim();
    let hex = if let Some(rest) = s.strip_prefix("10de:").or_else(|| s.strip_prefix("10DE:")) {
        rest
    } else if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        rest
    } else {
        s
    };
    if hex.is_empty() {
        return None;
    }
    let id = u16::from_str_radix(hex, 16).ok()?;
    admit_pci_device(NVIDIA_PCI_VENDOR_ID, id)?;
    Some(id)
}

/// Index into `seen` `(vendor, device)` pairs.
/// A requested id must be admitted and present. With no request, the first admitted device wins.
pub fn choose_probe_adapter(requested: Option<u16>, seen: &[(u32, u32)]) -> Option<usize> {
    if let Some(want) = requested {
        return seen.iter().position(|&(vendor, device)| {
            probe_select(vendor, device).is_some_and(|prod| prod.device == want)
        });
    }
    seen.iter()
        .position(|&(vendor, device)| probe_select(vendor, device).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admits_rtx_5090_and_rejects_non_nvidia() {
        let rtx5090 = admit_pci_device(0x10de, 0x2b85).expect("RTX 5090 must be admitted");
        assert_eq!(rtx5090.name, "NVIDIA GeForce RTX 5090");
        assert_eq!(rtx5090.family, ArchFamily::Blackwell2);
        assert_eq!(rtx5090.route, Route::GspOnly);

        // Full generation sweep: Maxwell 1 -> Rubin + CMP unlock
        for (dev, expected_family, expected_route) in [
            (0x1380, ArchFamily::Maxwell1, Route::PreGsp),
            (0x17c8, ArchFamily::Maxwell2, Route::PreGsp),
            (0x1b06, ArchFamily::Pascal, Route::PreGsp),
            (0x1db5, ArchFamily::Volta, Route::PreGsp),
            (0x1e04, ArchFamily::Turing, Route::BothGsp),
            (0x20b2, ArchFamily::Ampere, Route::BothGsp),
            (0x249d, ArchFamily::Ampere, Route::BothGsp),
            (0x2684, ArchFamily::Ada, Route::BothGsp),
            (0x2330, ArchFamily::Hopper, Route::GspOnly),
            (0x2901, ArchFamily::Blackwell1, Route::GspOnly),
            (0x2b85, ArchFamily::Blackwell2, Route::GspOnly),
            (0x3000, ArchFamily::Rubin, Route::GspOnly),
            (0x1db8, ArchFamily::Volta, Route::PreGsp), // CMP 100-210 unlocked
            (0x20b9, ArchFamily::Ampere, Route::BothGsp), // CMP 170HX unlocked
        ] {
            let prod = admit_pci_device(0x10de, dev).expect("GPU must be admitted");
            assert_eq!(prod.family, expected_family);
            assert_eq!(prod.route, expected_route);
            assert!(pci_admitted(0x03, 0x00, 0x10de, dev));
            assert!(pci_admitted(0x03, 0x02, 0x10de, dev));
        }

        assert!(admit_pci_device(0x1af4, 0x1050).is_none()); // VirtIO GPU
        assert!(admit_pci_device(0x1002, 0x13c0).is_none()); // AMD iGPU
        assert!(!pci_admitted(0x02, 0x00, 0x10de, 0x2b85)); // non-display PCI class
    }

    #[test]
    fn admits_rtx_3070_laptop_and_selects_it_for_the_probe() {
        let laptop = admit_pci_device(0x10de, 0x249d).expect("RTX 3070 Laptop must be admitted");
        assert_eq!(laptop.name, "NVIDIA GeForce RTX 3070 Laptop GPU");
        assert_eq!(laptop.family, ArchFamily::Ampere);
        assert_eq!(laptop.route, Route::BothGsp);
        assert!(pci_admitted(0x03, 0x00, 0x10de, 0x249d));

        assert_eq!(
            probe_pci_needles(0x249d),
            ProbePciNeedles {
                pci_dev: 0x0000_249d,
                pci_ven_dev: 0x249d_10de,
            }
        );
        assert_eq!(
            probe_pci_needles(0x2b85),
            ProbePciNeedles {
                pci_dev: 0x0000_2b85,
                pci_ven_dev: 0x2b85_10de,
            }
        );

        // Issue #6 capture: Intel Iris Xe first, then the NVIDIA dGPU.
        let seen = [(0x8086u32, 0x46a6u32), (0x10deu32, 0x249du32)];
        assert!(probe_select(0x8086, 0x46a6).is_none());
        assert_eq!(choose_probe_adapter(None, &seen), Some(1));
        assert_eq!(choose_probe_adapter(Some(0x249d), &seen), Some(1));
        assert_eq!(choose_probe_adapter(Some(0x2b85), &seen), None);
        assert_eq!(choose_probe_adapter(None, &[(0x10de, 0x2b85)]), Some(0));

        assert_eq!(parse_probe_device_arg("249d"), Some(0x249d));
        assert_eq!(parse_probe_device_arg("0x249D"), Some(0x249d));
        assert_eq!(parse_probe_device_arg("10de:249d"), Some(0x249d));
        assert_eq!(parse_probe_device_arg("2b85"), Some(0x2b85));
        assert!(parse_probe_device_arg("46a6").is_none());
        assert!(parse_probe_device_arg("249c").is_none());

        assert!(!probe_nvadmin_enabled(0x249d));
        assert!(probe_nvadmin_enabled(0x2b85));
    }
}
