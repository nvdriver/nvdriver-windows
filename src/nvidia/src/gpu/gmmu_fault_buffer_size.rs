//! GV100 KernelGmmu function at +368, _nv040937rm(gpu, kernel_gmmu, index,
//! unused): rewrites one of the registers 0x100e34 + 0x14 * index and returns
//! the size its low twenty bits give. The first-open trace of the original
//! driver shows it for index 0 and then index 1.
use crate::gpu::registers::RegisterIo;
use nv_win_abi::NvStatus;

/// Register of index 0; each further index is 0x14 higher.
pub const REGISTER_0: u32 = 0x10_0e34;
pub const BIT_30: u32 = 0x4000_0000;
pub const LOW_FIELD: u32 = 0x000f_ffff;
/// Value the index-0 rewrite puts in the low field.
pub const REWRITE_VALUE: u32 = 0x2800;
/// Arguments of the diagnostics made when the rewrite does not read back.
pub const LOG_MODULE: u32 = 0x0e42_704e;
pub const LOG_LOCATION: u32 = 0x0186_0000;
pub const LOG_LINE: u32 = 0x186;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    /// Byte 54 of the GPU+1e60 object, which the original reads untested.
    pub gpu_1e60_54: bool,
    pub gpu_90e: bool,
    pub gpu_4de2: bool,
}

pub trait Services: RegisterIo {
    /// _nv047869rm(module, location).
    fn log(&mut self, module: u32, location: u32) -> Result<(), NvStatus>;
    /// _nv046745rm(line).
    fn nv046745(&mut self, line: u32) -> Result<(), NvStatus>;
}

/// Returns the value the original returns: the low field of the last read,
/// shifted left by five.
pub fn fault_buffer_size<S: Services>(
    services: &mut S,
    inputs: Inputs,
    index: u32,
) -> Result<u32, NvStatus> {
    let rewrite = (inputs.gpu_1e60_54 && inputs.gpu_90e) || inputs.gpu_4de2;
    if rewrite && index == 0 {
        let value = services.read32(REGISTER_0)?;
        services.write32(REGISTER_0, value & !BIT_30)?;
        let value = services.read32(REGISTER_0)?;
        services.write32(REGISTER_0, value & !LOW_FIELD | REWRITE_VALUE)?;
        let field = services.read32(REGISTER_0)? & LOW_FIELD;
        if field != REWRITE_VALUE {
            services.log(LOG_MODULE, LOG_LOCATION)?;
            services.nv046745(LOG_LINE)?;
        }
        return Ok(field << 5);
    }
    let register = REGISTER_0.wrapping_add(index.wrapping_mul(5).wrapping_mul(4));
    let value = services.read32(register)?;
    services.write32(register, value | BIT_30)?;
    Ok((services.read32(register)? & LOW_FIELD) << 5)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{format, string::String, vec::Vec};

    struct Model {
        reads: Vec<u32>,
        trace: Vec<String>,
    }
    impl RegisterIo for Model {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            let value = self.reads.remove(0);
            self.trace.push(format!("r:{offset:x}:{value:x}"));
            Ok(value)
        }
        fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
            self.trace.push(format!("w:{offset:x}:{value:x}"));
            Ok(())
        }
    }
    impl Services for Model {
        fn log(&mut self, module: u32, location: u32) -> Result<(), NvStatus> {
            self.trace.push(format!("log:{module:x}:{location:x}"));
            Ok(())
        }
        fn nv046745(&mut self, line: u32) -> Result<(), NvStatus> {
            self.trace.push(format!("nv046745:{line:x}"));
            Ok(())
        }
    }

    const PLAIN: Inputs = Inputs {
        gpu_1e60_54: false,
        gpu_90e: false,
        gpu_4de2: false,
    };

    #[test]
    fn first_open_reproduces_the_physical_register_sequence() {
        // Lines 37591 to 37596 of the V100 transcript of the original driver.
        let mut model = Model {
            reads: [0x6000_2061, 0x6000_2061, 0x4000_1800, 0x4000_1800].into(),
            trace: Vec::new(),
        };
        assert_eq!(fault_buffer_size(&mut model, PLAIN, 0), Ok(0x4_0c20));
        assert_eq!(fault_buffer_size(&mut model, PLAIN, 1), Ok(0x3_0000));
        assert_eq!(
            model.trace,
            [
                "r:100e34:60002061",
                "w:100e34:60002061",
                "r:100e34:60002061",
                "r:100e48:40001800",
                "w:100e48:40001800",
                "r:100e48:40001800"
            ]
        );
    }

    #[test]
    fn index_zero_rewrite_reports_a_failed_readback() {
        let inputs = Inputs {
            gpu_4de2: true,
            ..PLAIN
        };
        let mut model = Model {
            reads: [0x6000_2061, 0x2000_2061, 0x2000_2801].into(),
            trace: Vec::new(),
        };
        assert_eq!(fault_buffer_size(&mut model, inputs, 0), Ok(0x5_0020));
        assert_eq!(
            model.trace,
            [
                "r:100e34:60002061",
                "w:100e34:20002061",
                "r:100e34:20002061",
                "w:100e34:20002800",
                "r:100e34:20002801",
                "log:e42704e:1860000",
                "nv046745:186"
            ]
        );
    }

    #[test]
    #[ignore = "requires the hash-pinned original KernelGmmu +368 oracle"]
    fn compare_original_gmmu_fault_buffer_size() {
        let path = std::env::var_os("NV_RS_GMMU_FAULT_BUFFER_SIZE_ORACLE")
            .expect("generate the oracle first");
        let fixture = std::fs::read_to_string(path).unwrap();
        let hex = |word: &str| u32::from_str_radix(word, 16).unwrap();
        let (mut count, mut rewrites) = (0, 0);
        for line in fixture.lines() {
            let fields: Vec<&str> = line.split(';').collect();
            let [inputs, reads, result, expected] = fields.as_slice() else {
                panic!("malformed KernelGmmu oracle");
            };
            let words: Vec<u32> = inputs.split_whitespace().map(hex).collect();
            let [index, byte_54, gpu_90e, gpu_4de2] = words.as_slice() else {
                panic!("malformed KernelGmmu oracle");
            };
            let mut model = Model {
                reads: reads.split_whitespace().map(hex).collect(),
                trace: Vec::new(),
            };
            rewrites += usize::from(model.reads.len() == 3);
            let inputs = Inputs {
                gpu_1e60_54: *byte_54 != 0,
                gpu_90e: *gpu_90e != 0,
                gpu_4de2: *gpu_4de2 != 0,
            };
            let actual = fault_buffer_size(&mut model, inputs, *index).unwrap();
            assert_eq!(actual, hex(result), "{line}");
            assert!(model.reads.is_empty(), "{line}");
            assert_eq!(model.trace.join(" "), *expected, "{line}");
            count += 1;
        }
        assert_eq!((count, rewrites), (3334, 1225));
    }
}
