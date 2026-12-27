#[test]
fn gp106_complete_native_cpu_constructors_and_architecture() {
    let profile = Profile::from_normal_pci(&PciSelection {
        boot42: 0x136a1000,
        boot4: 0,
        virtualization_8f020: None,
        linux_is_virtfn: false,
    })
    .unwrap();
    for case in 0..8u32 {
        let mut b = Backend {
            gpu: vec![0xa7; GPU_BYTES],
            arena: vec![if case < 4 { 0xa5 } else { 0 }; 0xcc],
            next: BASE + 0x10000,
            allocations: 0,
            fail: [0, 1, 99, 99][case as usize % 4],
            diagnostic: false,
        };
        let identity = Identity {
            word_c9c: case,
            word_ca8: case * 17,
            owner_9d0: BASE + 0x30000,
            uuid: if case & 2 != 0 {
                Some(core::array::from_fn(|i| (case + i as u32) as u8))
            } else {
                None
            },
        };
        let result = construct(&mut b, NonZeroU64::new(BASE).unwrap(), profile, &identity).unwrap();
        assert_eq!(matches!(result, Outcome::Constructed(_)), case % 4 >= 2);
        assert_eq!(b.allocations, if case % 4 == 0 { 1 } else { 2 });
        if let Outcome::Constructed(_) = result {
            assert_eq!(
                u32::from_le_bytes(b.gpu[0xc9c..0xca0].try_into().unwrap()),
                case
            );
            assert_eq!(
                u32::from_le_bytes(b.gpu[0xca8..0xcac].try_into().unwrap()),
                case * 17
            );
            assert_eq!(
                u64::from_le_bytes(b.gpu[0x9d0..0x9d8].try_into().unwrap()),
                BASE + 0x30000
            );
        }
    }
    let arch = crate::gpu::gpu_arch::Architecture::construct(
        NonZeroU64::new(BASE + 0x30000).unwrap(),
        crate::gpu::gpu_arch::Key {
            architecture: 0x13,
            implementation: 6,
            hidrev: 0,
            tegra_type: 0,
        },
    )
    .unwrap();
    assert!(!arch.image().is_empty());
    assert_eq!(arch.method_value(0x68), Ok(0x2f));
    for at in [0x70, 0x78, 0x80] {
        assert_eq!(arch.method_value(at), Ok(0));
    }
}
