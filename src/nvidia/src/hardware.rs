//! Static PCI admission and firmware-selection table covering Maxwell through Rubin,
//! aligned with `nvdriver/src/nvidia/src/hardware.rs` and `nvdriver/abi/hardware/`.
//!
//! Includes unlocked ex-mining CMP SKUs (`CMP 100-100`, `CMP 100-210`, `CMP 170HX`, etc.)
//! with zero artificial brand, mining, or virtualization lockouts.

use crate::gpu::chip_arch::ArchFamily;

#[rustfmt::skip]
mod chips;
#[rustfmt::skip]
mod device_names;
#[cfg(test)]
#[rustfmt::skip]
mod device_name_vectors;
#[cfg(test)]
mod device_name_tests;

pub use chips::CHIPS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipTuple {
    pub architecture: u32,
    pub implementation: u32,
    pub soc: u32,
}

/// Raw `PMC_BOOT_0` (`0x0`), `PMC_BOOT_1` (`0x4`), and `PMC_BOOT_42` (`0xa00`) register values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootRegisters {
    pub boot0: u32,
    pub boot1: u32,
    pub boot42: u32,
}

pub const NVIDIA_PCI_VENDOR_ID: u16 = 0x10de;
pub const PCI_CLASS_DISPLAY: u8 = 0x03;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Pre-GSP native Rust bring-up (Maxwell, Pascal, Volta).
    PreGsp,
    /// Dual-capable Turing/Ampere/Ada GPUs (GSP-RM preferred).
    BothGsp,
    /// GSP-RM required by the current catalog.
    GspOnly,
    /// Client role depends on firmware preparation and function mode.
    /// See gpu::startup. This does not describe physical firmware usage.
    FirmwarePolicy,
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
    Product {
        device: 0x13bd,
        subvendor: Some(0x10de),
        subdevice: Some(0x1160),
        name: "NVIDIA Tesla M10",
        family: ArchFamily::Maxwell1,
        route: Route::PreGsp,
    },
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
        0x1e81,
        "NVIDIA GeForce RTX 2080 SUPER",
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
        0x1e84,
        "NVIDIA GeForce RTX 2070 SUPER",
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
        0x1ec2,
        "NVIDIA GeForce RTX 2070 SUPER",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1ec7,
        "NVIDIA GeForce RTX 2070 SUPER",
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
        0x1f03,
        "NVIDIA GeForce RTX 2060",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f06,
        "NVIDIA GeForce RTX 2060 SUPER",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f07,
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
        0x1f10,
        "NVIDIA GeForce RTX 2070",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f11,
        "NVIDIA GeForce RTX 2060",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f12,
        "NVIDIA GeForce RTX 2060",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f14,
        "NVIDIA GeForce RTX 2070",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f15,
        "NVIDIA GeForce RTX 2060",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f42,
        "NVIDIA GeForce RTX 2060 SUPER",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f47,
        "NVIDIA GeForce RTX 2060 SUPER",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f50,
        "NVIDIA GeForce RTX 2070",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f51,
        "NVIDIA GeForce RTX 2060",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f54,
        "NVIDIA GeForce RTX 2070",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x1f55,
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
        0x2184,
        "NVIDIA GeForce GTX 1660",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x2187,
        "NVIDIA GeForce GTX 1650 SUPER",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x21c4,
        "NVIDIA GeForce GTX 1660 SUPER",
        ArchFamily::Turing,
        Route::BothGsp,
    ),
    p(
        0x2191,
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
        0x2207,
        "NVIDIA GeForce RTX 3070 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2208,
        "NVIDIA GeForce RTX 3080 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    // The 12 GB card (GA102). Stock 621.47 names it "NVIDIA GeForce RTX 3080" (read by Horizon82 on 1043:886b).
    p(
        0x220a,
        "NVIDIA GeForce RTX 3080",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2216,
        "NVIDIA GeForce RTX 3080",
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
        0x2414,
        "NVIDIA GeForce RTX 3060 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2482,
        "NVIDIA GeForce RTX 3070 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2484,
        "NVIDIA GeForce RTX 3070",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2486,
        "NVIDIA GeForce RTX 3060 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2487,
        "NVIDIA GeForce RTX 3060",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2488,
        "NVIDIA GeForce RTX 3070",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2489,
        "NVIDIA GeForce RTX 3060 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x249c,
        "NVIDIA GeForce RTX 3080 Laptop GPU",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x249d,
        "NVIDIA GeForce RTX 3070 Laptop GPU",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x24a0,
        "NVIDIA GeForce RTX 3070 Ti Laptop GPU",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x24c7,
        "NVIDIA GeForce RTX 3060",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x24c9,
        "NVIDIA GeForce RTX 3060 Ti",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x24dd,
        "NVIDIA GeForce RTX 3070 Laptop GPU",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2503,
        "NVIDIA GeForce RTX 3060",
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
        0x2507,
        "NVIDIA GeForce RTX 3050",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2508,
        "NVIDIA GeForce RTX 3050 OEM",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2520,
        "NVIDIA GeForce RTX 3060 Laptop GPU",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x2544,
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
    p(
        0x2584,
        "NVIDIA GeForce RTX 3050",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x25a0,
        "NVIDIA GeForce RTX 3050 Ti Laptop GPU",
        ArchFamily::Ampere,
        Route::BothGsp,
    ),
    p(
        0x25a2,
        "NVIDIA GeForce RTX 3050 Laptop GPU",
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
        0x2685,
        "NVIDIA GeForce RTX 4090 D",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(
        0x2689,
        "NVIDIA GeForce RTX 4070 Ti SUPER",
        ArchFamily::Ada,
        Route::BothGsp,
    ),
    p(
        0x28a1,
        "NVIDIA GeForce RTX 4050 Laptop GPU",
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
        0x2705,
        "NVIDIA GeForce RTX 4070 Ti SUPER",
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
        0x2783,
        "NVIDIA GeForce RTX 4070 SUPER",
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
        0x2805,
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
        Route::FirmwarePolicy,
    ),
    p(
        0x2b87,
        "NVIDIA GeForce RTX 5090 D",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
    ),
    p(
        0x2bb1,
        "NVIDIA RTX PRO 6000 Blackwell",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
    ),
    p(
        0x2c02,
        "NVIDIA GeForce RTX 5080",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
    ),
    p(
        0x2c05,
        "NVIDIA GeForce RTX 5070 Ti",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
    ),
    p(
        0x2c34,
        "NVIDIA RTX PRO 4000 Blackwell",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
    ),
    p(
        0x2f04,
        "NVIDIA GeForce RTX 5070",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
    ),
    // R620 GB205 RTX 5060 (`arch 0x1b, impl 0x0a`, ports nvdriver/nvdriver 0d12f7f1, #273).
    p(
        0x2f06,
        "NVIDIA GeForce RTX 5060",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
    ),
    p(
        0x2d04,
        "NVIDIA GeForce RTX 5060 Ti",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
    ),
    p(
        0x2d05,
        "NVIDIA GeForce RTX 5060",
        ArchFamily::Blackwell2,
        Route::FirmwarePolicy,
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

/// Extracts `(vendor_id, device_id, subsys_vendor_id, subsys_device_id)` from a
/// 256-byte PCI Type 0 configuration space snapshot (`offsets 0x00..0x04` and `0x2C..0x30`).
pub const fn pci_config_header_ids(header: &[u8; 256]) -> (u16, u16, u16, u16) {
    let vendor_id = u16::from_le_bytes([header[0x00], header[0x01]]);
    let device_id = u16::from_le_bytes([header[0x02], header[0x03]]);
    let subsys_vendor_id = u16::from_le_bytes([header[0x2c], header[0x2d]]);
    let subsys_device_id = u16::from_le_bytes([header[0x2e], header[0x2f]]);
    (vendor_id, device_id, subsys_vendor_id, subsys_device_id)
}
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

/// Exact `rm_get_device_name` PCI `(device, subvendor, subdevice)` product name lookup.
/// Matches the pinned 580.178.04 table in `device_names::DEVICE_NAMES`, falling back to
/// post-580 SKUs (`0x2f06` RTX 5060 and DGX Spark `0x2e12` with subsystem `10de:0000`).
pub fn device_name(device: u16, subvendor: u16, subdevice: u16) -> &'static str {
    let mut name = None;
    for &(row_device, row_subvendor, row_subdevice, row_name) in &device_names::DEVICE_NAMES {
        if row_device != device {
            continue;
        }
        if row_subvendor == 0 && row_subdevice == 0 {
            name = Some(row_name);
        } else if row_subvendor == subvendor && row_subdevice == subdevice {
            name = Some(row_name);
            break;
        }
    }
    if let Some(name) = name
        .and_then(|index| device_names::NAMES.get(usize::from(index)))
        .copied()
    {
        return name;
    }
    if device == 0x2f06 {
        return "NVIDIA GeForce RTX 5060";
    }
    if device == 0x2e12 && subvendor == NVIDIA_PCI_VENDOR_ID && subdevice == 0 {
        return "NVIDIA GB10";
    }
    "Unknown"
}

/// GSP-RM capability flags from `_nv031458rm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirmwareCapability {
    pub supported: bool,
    pub default_enabled: bool,
}

/// `_nv031458rm`; `vgpu_host` must be stable across repeated OS queries.
pub const fn firmware_capability(
    boot42: u32,
    soc_display: bool,
    vgpu_host: bool,
) -> FirmwareCapability {
    let arch = (boot42 >> 24) & 63;
    let supported = soc_display || if vgpu_host { arch > 0x17 } else { arch > 0x15 };
    FirmwareCapability {
        supported,
        default_enabled: supported && !soc_display && !(arch == 0x1b && (boot42 >> 20) & 15 == 0xb),
    }
}

/// Looks up a PCI `(device, subvendor, subdevice)` product entry across `PRODUCTS` and `CMP_UNLOCK_PRODUCTS`.
pub fn product(device: u16, subvendor: u16, subdevice: u16) -> Option<&'static Product> {
    let mut generic = None;
    for p in PRODUCTS.iter().chain(CMP_UNLOCK_PRODUCTS.iter()) {
        if p.device != device {
            continue;
        }
        if (p.subvendor.is_some() || p.subdevice.is_some())
            && p.subvendor == Some(subvendor)
            && p.subdevice == Some(subdevice)
        {
            return Some(p);
        }
        if p.subvendor.is_none() && p.subdevice.is_none() {
            generic = Some(p);
        }
    }
    generic
}

/// Resolves the stock NVIDIA product name for `(device, subvendor, subdevice)` using the full
/// `device_names` table first (6,793 PCI + subsystem rows) and falling back to `product()` for
/// SKUs (such as unlocked CMP boards or Tesla M10 subsystem entries) not in `device_names`.
pub fn known_product_name(device: u16, subvendor: u16, subdevice: u16) -> Option<&'static str> {
    let name = device_name(device, subvendor, subdevice);
    if !crate::le::idx::eq(name.as_bytes(), b"Unknown") {
        Some(name)
    } else {
        product(device, subvendor, subdevice).map(|p| p.name)
    }
}

/// Extracts the SoC key from `PMC_BOOT_0` (matching the 580.178.04 `CHIPS` matcher).
pub const fn soc_key(boot0: u32) -> u32 {
    let a = (boot0 >> 8) & 255;
    let mut b = (boot0 >> 4) & 15;
    if a == 0x23 && b == 10 {
        b = 4;
    }
    (a << 4) | b
}

/// Exact 113-tuple 580.178.04 factory chip dispatch gate.
pub fn chip_dispatch(boot0: u32, boot42: u32, factory_slots: &[bool; 113]) -> Option<usize> {
    CHIPS
        .iter()
        .enumerate()
        .find(|(i, t)| {
            factory_slots[*i]
                && if t.soc == 0 {
                    boot42 != 0
                        && t.architecture == (boot42 >> 24) & 63
                        && t.implementation == (boot42 >> 20) & 15
                } else {
                    t.soc == soc_key(boot0)
                }
        })
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tu106_geforce_admission_matches_inf() {
        let inf = include_str!("../../../packaging/inf/nvdriver_wddm.inf");
        for (device, name) in [
            (0x1f02, "NVIDIA GeForce RTX 2070"),
            (0x1f03, "NVIDIA GeForce RTX 2060"),
            (0x1f06, "NVIDIA GeForce RTX 2060 SUPER"),
            (0x1f07, "NVIDIA GeForce RTX 2070"),
            (0x1f08, "NVIDIA GeForce RTX 2060"),
            (0x1f10, "NVIDIA GeForce RTX 2070"),
            (0x1f11, "NVIDIA GeForce RTX 2060"),
            (0x1f12, "NVIDIA GeForce RTX 2060"),
            (0x1f14, "NVIDIA GeForce RTX 2070"),
            (0x1f15, "NVIDIA GeForce RTX 2060"),
            (0x1f42, "NVIDIA GeForce RTX 2060 SUPER"),
            (0x1f47, "NVIDIA GeForce RTX 2060 SUPER"),
            (0x1f50, "NVIDIA GeForce RTX 2070"),
            (0x1f51, "NVIDIA GeForce RTX 2060"),
            (0x1f54, "NVIDIA GeForce RTX 2070"),
            (0x1f55, "NVIDIA GeForce RTX 2060"),
        ] {
            let prod = admit_pci_device(NVIDIA_PCI_VENDOR_ID, device).unwrap();
            assert_eq!(prod.name, name);
            assert_eq!(prod.family, ArchFamily::Turing);
            assert_eq!(prod.route, Route::BothGsp);
            assert_eq!(PRODUCTS.iter().filter(|p| p.device == device).count(), 1);
            let matches = inf
                .lines()
                .filter_map(|line| line.split_once(r"PCI\VEN_10DE&DEV_"))
                .filter_map(|(_, suffix)| u16::from_str_radix(suffix.get(..4)?, 16).ok())
                .filter(|id| *id == device)
                .count();
            assert_eq!(matches, 1, "INF must bind {device:04x} exactly once");
            assert!(pci_admitted(0x03, 0x00, NVIDIA_PCI_VENDOR_ID, device));
            assert!(pci_admitted(0x03, 0x02, NVIDIA_PCI_VENDOR_ID, device));
            assert!(!pci_admitted(0x04, 0x00, NVIDIA_PCI_VENDOR_ID, device));
            assert!(admit_pci_device(0x1002, device).is_none());
        }
        assert!(admit_pci_device(NVIDIA_PCI_VENDOR_ID, 0x1f04).is_none());
        assert!(admit_pci_device(NVIDIA_PCI_VENDOR_ID, 0x1f2e).is_none());
    }

    #[test]
    fn admits_rtx_5090_and_rejects_non_nvidia() {
        let rtx5090 = admit_pci_device(0x10de, 0x2b85).expect("RTX 5090 must be admitted");
        assert_eq!(rtx5090.name, "NVIDIA GeForce RTX 5090");
        assert_eq!(rtx5090.family, ArchFamily::Blackwell2);
        assert_eq!(rtx5090.route, Route::FirmwarePolicy);

        // GA102 with 12 GB, identity as read from a live card with stock 621.47 (10de:220a)
        let ga102_12g = admit_pci_device(0x10de, 0x220a).expect("RTX 3080 12 GB must be admitted");
        assert_eq!(ga102_12g.name, "NVIDIA GeForce RTX 3080");
        assert_eq!(ga102_12g.family, ArchFamily::Ampere);
        assert_eq!(ga102_12g.route, Route::BothGsp);

        // GA104, identity as read from a live card (reports/rtx3070ti-ga104-vfio-2026-12-22.md)
        let rtx3070ti = admit_pci_device(0x10de, 0x2482).expect("RTX 3070 Ti must be admitted");
        assert_eq!(rtx3070ti.name, "NVIDIA GeForce RTX 3070 Ti");
        assert_eq!(rtx3070ti.family, ArchFamily::Ampere);
        assert_eq!(rtx3070ti.route, Route::BothGsp);

        // Ampere GA102/GA104/GA106 & Turing/Ada SKUs synced with nvdriver/nvdriver
        for (dev, expected_name, expected_family) in [
            (0x2208, "NVIDIA GeForce RTX 3080 Ti", ArchFamily::Ampere),
            (0x2482, "NVIDIA GeForce RTX 3070 Ti", ArchFamily::Ampere),
            (0x2486, "NVIDIA GeForce RTX 3060 Ti", ArchFamily::Ampere),
            (
                0x24dd,
                "NVIDIA GeForce RTX 3070 Laptop GPU",
                ArchFamily::Ampere,
            ),
            (0x2504, "NVIDIA GeForce RTX 3060", ArchFamily::Ampere),
            (0x2507, "NVIDIA GeForce RTX 3050", ArchFamily::Ampere),
            (0x2705, "NVIDIA GeForce RTX 4070 Ti SUPER", ArchFamily::Ada),
            (0x2783, "NVIDIA GeForce RTX 4070 SUPER", ArchFamily::Ada),
            (0x2d05, "NVIDIA GeForce RTX 5060", ArchFamily::Blackwell2),
            (0x2f06, "NVIDIA GeForce RTX 5060", ArchFamily::Blackwell2),
            (0x1f06, "NVIDIA GeForce RTX 2060 SUPER", ArchFamily::Turing),
        ] {
            let prod = admit_pci_device(0x10de, dev).expect("GPU must be admitted");
            assert_eq!(prod.name, expected_name);
            assert_eq!(prod.family, expected_family);
        }

        // Full generation sweep: Maxwell 1 -> Rubin + CMP unlock
        for (dev, expected_family, expected_route) in [
            (0x1380, ArchFamily::Maxwell1, Route::PreGsp),
            (0x17c8, ArchFamily::Maxwell2, Route::PreGsp),
            (0x1b06, ArchFamily::Pascal, Route::PreGsp),
            (0x1db5, ArchFamily::Volta, Route::PreGsp),
            (0x1e04, ArchFamily::Turing, Route::BothGsp),
            (0x20b2, ArchFamily::Ampere, Route::BothGsp),
            (0x2684, ArchFamily::Ada, Route::BothGsp),
            (0x28a1, ArchFamily::Ada, Route::BothGsp),
            (0x2330, ArchFamily::Hopper, Route::GspOnly),
            (0x2901, ArchFamily::Blackwell1, Route::GspOnly),
            (0x2187, ArchFamily::Turing, Route::BothGsp),
            (0x2b85, ArchFamily::Blackwell2, Route::FirmwarePolicy),
            (0x2f04, ArchFamily::Blackwell2, Route::FirmwarePolicy),
            (0x2f06, ArchFamily::Blackwell2, Route::FirmwarePolicy),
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

        let mut cfg = [0u8; 256];
        cfg[0x00..0x02].copy_from_slice(&0x10deu16.to_le_bytes());
        cfg[0x02..0x04].copy_from_slice(&0x2c05u16.to_le_bytes());
        cfg[0x2c..0x2e].copy_from_slice(&0x1462u16.to_le_bytes());
        cfg[0x2e..0x30].copy_from_slice(&0x5310u16.to_le_bytes());
        assert_eq!(
            pci_config_header_ids(&cfg),
            (0x10de, 0x2c05, 0x1462, 0x5310)
        );
    }
}
