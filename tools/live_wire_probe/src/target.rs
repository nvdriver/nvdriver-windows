pub fn parse_device_id(id: &str) -> Option<u16> {
    let id = id.strip_prefix("0x").unwrap_or(id);
    if id.is_empty() || id.len() > 4 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(id, 16).ok()
}

pub fn matches_device(requested: Option<u16>, vendor: u32, device: u32) -> bool {
    vendor == 0x10de && requested.is_none_or(|id| u32::from(id) == device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hexadecimal_pci_device_ids() {
        assert_eq!(parse_device_id("249D"), Some(0x249d));
        assert_eq!(parse_device_id("0x249d"), Some(0x249d));
        for invalid in ["", "+123", "0x", "1249d", "g000"] {
            assert_eq!(parse_device_id(invalid), None);
        }
    }

    #[test]
    fn explicit_target_skips_earlier_nvidia_and_other_vendor_adapters() {
        let adapters = [(0x8086, 0x249d), (0x10de, 0x2b85), (0x10de, 0x249d)];
        let find = |target| {
            adapters
                .iter()
                .position(|&(vendor, device)| matches_device(target, vendor, device))
        };
        assert_eq!(find(None), Some(1));
        assert_eq!(find(Some(0x249d)), Some(2));
        assert_eq!(find(Some(0xffff)), None);
    }
}
