use super::*;

extern crate std;

#[test]
fn fragmented_space_and_duplicate_release() {
    let mut memory = CommandMemory::new(0x400, 128).unwrap();
    for offset in [0x400, 0x420, 0x440, 0x460] {
        assert_eq!(memory.allocate(20), Allocation::Allocated { offset });
    }
    assert_eq!(memory.release(0x400), Ok(()));
    assert_eq!(memory.release(0x440), Ok(()));
    assert_eq!(memory.release(0x440), Err(INVALID_STATE));
    assert_eq!(memory.largest_free_bytes(), 32);
    assert_eq!(memory.allocate(33), Allocation::Pending);
    assert_eq!(memory.release(0x420), Ok(()));
    assert_eq!(memory.allocate(64), Allocation::Allocated { offset: 0x400 });
    assert_eq!(memory.release(0x420), Err(INVALID_STATE));
    assert_eq!(memory.release(0x400), Ok(()));
}

#[test]
#[ignore = "requires the original legacy PMU allocator transcript"]
fn compare_original_pmu_command_memory() {
    let path = std::env::var_os("NV_RS_PMU_COMMAND_MEMORY_ORACLE").unwrap();
    let data = std::fs::read_to_string(path).unwrap();
    let mut memory = None;
    let mut count = 0;
    for line in data.lines() {
        let mut fields = line.split_whitespace();
        let action = fields.next().unwrap();
        let mut number = || u32::from_str_radix(fields.next().unwrap(), 16).unwrap();
        match action {
            "init" => {
                let offset = number();
                let bytes = number();
                let status = number();
                let result = CommandMemory::new(offset, bytes);
                assert_eq!(
                    result.as_ref().err().map_or(0, |err| err.0),
                    status,
                    "{line}"
                );
                memory = result.ok();
            }
            "alloc" => {
                let bytes = number() as u16;
                let done = number();
                let status = number();
                let offset = number();
                let expected = match (done, status) {
                    (1, 0) => Allocation::Allocated { offset },
                    (0, 0x51) => Allocation::Pending,
                    (1, _) => Allocation::Rejected(NvStatus(status)),
                    _ => panic!("unexpected original callback result {line}"),
                };
                assert_eq!(memory.as_mut().unwrap().allocate(bytes), expected, "{line}");
            }
            "free" => {
                let offset = number();
                let status = number();
                let result = memory.as_mut().unwrap().release(offset);
                assert_eq!(result.err().map_or(0, |err| err.0), status, "{line}");
            }
            _ => panic!("invalid oracle line {line}"),
        }
        assert_eq!(
            memory.as_ref().map_or(0, CommandMemory::largest_free_bytes),
            number(),
            "{line}"
        );
        count += 1;
    }
    assert_eq!(count, 2012);
}
