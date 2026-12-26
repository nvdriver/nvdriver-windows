//! VBIOS Devinit and POST GPIO helpers.
//!
//! Full PMU cold-POST Devinit orchestration depends on `acr_load` and is ported
//! alongside the Pre-GSP ACR load/unload stack.

pub mod gm107_gpio;
