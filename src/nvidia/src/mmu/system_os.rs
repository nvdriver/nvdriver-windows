//! Immutable OBJOS properties from original006676 ->021635 ->049714 on Linux.
//! SYS+200 and GPU+1e60 share this OS object; byte54 is bIsSimMods.
#[derive(Clone, Copy)]
pub struct State {
    properties: [u8; 16],
}
impl State {
    pub fn construct_linux() -> Self {
        // Original006676 zeros its0x58-byte allocation. 021635/049714 then
        // initialize these three properties; all other property bytes stay zero.
        let mut properties = [0; 16];
        properties[3] = 1;
        properties[6] = 1;
        properties[7] = 1;
        Self { properties }
    }
    pub fn properties(&self) -> &[u8; 16] {
        &self.properties
    }
    pub fn is_sim_mods(&self) -> bool {
        self.properties[12] != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    include!("system_os_vectors.rs");
    #[test]
    fn actual_original_linux_object_properties() {
        let state = State::construct_linux();
        assert_eq!(*state.properties(), PROPERTIES);
        assert!(!state.is_sim_mods());
    }
}
