extern crate std;
use super::*;
mod original {
    include!("init_vectors.rs");
}
struct Reads {
    setting: Option<u32>,
    failed: bool,
}
impl Registry for Reads {
    fn read(&mut self, key: Key) -> Result<RegistryRead, NvStatus> {
        if self.failed {
            return Err(NvStatus(0x40));
        }
        let value = match key {
            Key::DisablePerAddressSpaceBigPage => Some(0),
            Key::FermiBigPageSize => self.setting,
            Key::DisableInvalidate => Some(1),
            Key::DisableFaultBuffer => Some(0x102),
            Key::ForceFullNonReplayable => Some(1),
        };
        Ok(RegistryRead {
            status: if value.is_some() {
                NvStatus::OK
            } else {
                NvStatus(0x40)
            },
            value: value.unwrap_or(0),
        })
    }
}
fn properties(optimize: u32, flags: u8, enabled: bool, supported: bool) -> GpuProperties {
    let mut image = std::vec![0;0x6e70];
    image[0x5318..0x531c].copy_from_slice(&optimize.to_le_bytes());
    image[0x90e] = u8::from(flags & 1 != 0);
    image[0x4de2] = u8::from(flags & 2 != 0);
    image[0x92c] = u8::from(enabled);
    image[0x965] = u8::from(supported);
    GpuProperties::from_image(&image, flags & 4 != 0).unwrap()
}
#[test]
fn whole_original_constructor_registry_queries_and_committed_fields() {
    for row in original::REGISTRY {
        let mut state = Initialization::construct_selected(
            RuntimeVariant::PfMonolithic,
            properties(row[0] as u32, row[2] as u8, false, false),
        )
        .unwrap();
        let mut reads = Reads {
            setting: if row[1] < 0 {
                None
            } else {
                Some(row[1] as u32)
            },
            failed: false,
        };
        state.configure(&mut reads).unwrap();
        assert_eq!(
            [
                state.override_big as i64,
                i64::from(state.per_address),
                i64::from(state.disable_invalidate),
                i64::from(state.disable_fault),
                i64::from(state.reduced_non_replayable),
                i64::from(state.queried)
            ],
            row[3..9]
        );
    }
}
#[test]
fn original_page_policy_and_gpu92c_writeback_match() {
    for row in original::POLICY {
        let mut state = Initialization::construct_selected(
            RuntimeVariant::PfMonolithic,
            properties(0, 0, row[2] != 0, row[3] != 0),
        )
        .unwrap();
        state.phase = Phase::Configured;
        state.override_big = row[1];
        state.per_address = row[4] != 0;
        state.initialize_page_policy(row[0]).unwrap();
        assert_eq!(state.configured_big_page(), Some(row[5]));
        assert_eq!(u64::from(state.selected_92c()), row[6]);
    }
}
#[test]
fn unavailable_registry_retains_partial_state_without_ready_or_retry() {
    let mut state = Initialization::construct_selected(
        RuntimeVariant::PfMonolithic,
        properties(0, 0, false, false),
    )
    .unwrap();
    assert!(state.formats().is_err());
    assert_eq!(state.configured_big_page(), None);
    assert_eq!(
        state.configure(&mut Reads {
            setting: None,
            failed: true
        }),
        Err(Error::Service(NvStatus(0x40)))
    );
    assert_eq!(state.phase(), Phase::Failed);
    assert_eq!(state.queried(), 0);
    assert_eq!(state.initialize_page_policy(16 << 30), Err(Error::State));
    assert!(state.formats().is_err());
}

#[test]
fn missing_os_is_not_a_false_platform_default_and_parent_properties_refresh() {
    let image = std::vec![0;0x6e70];
    let pending = GpuProperties::pending_from_image(&image).unwrap();
    let mut state =
        Initialization::construct_selected(RuntimeVariant::PfMonolithic, pending).unwrap();
    assert_eq!(
        state.configure(&mut Reads {
            setting: None,
            failed: true
        }),
        Err(Error::MissingPlatform)
    );
    assert_eq!(state.queried(), 0);
    assert_eq!(state.phase(), Phase::Constructed);
    let actual = properties(1, 0, true, true);
    state.refresh_parent_properties(actual).unwrap();
    state
        .attach_system_os(&super::super::system_os::State::construct_linux())
        .unwrap();
    state
        .configure(&mut Reads {
            setting: None,
            failed: false,
        })
        .unwrap();
    assert_eq!(state.override_big, 131072);
    assert_eq!(
        state.refresh_parent_properties(properties(2, 0, false, false)),
        Err(Error::State)
    );
}
