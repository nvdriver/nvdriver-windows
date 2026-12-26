extern crate std;
use super::*;
use std::vec::Vec;
struct Vector {
    request: u32,
    present: bool,
    attached: bool,
    reset917: bool,
    reset918: u16,
    reset926: bool,
    trace: bool,
    simulation: bool,
    samples: &'static [(u8, u64)],
    detach_at: usize,
    status: u32,
    attached_checks: usize,
    diagnostics: &'static [u8],
}
include!("delay_oracle_vectors.rs");
struct Backend {
    gpu: Option<GpuState>,
    samples: Vec<(u8, u64)>,
    consumed: usize,
    detach_at: usize,
    attached_checks: usize,
    diagnostics: Vec<u8>,
    sample_error_at: Option<usize>,
    trace_request: u32,
}
impl Backend {
    fn from_vector(v: &Vector) -> Self {
        Self {
            gpu: v.present.then_some(GpuState {
                attached_915: v.attached,
                reset_917: v.reset917,
                reset_918: v.reset918,
                reset_926: v.reset926,
                trace_4de0: v.trace,
                simulation_4de2: v.simulation,
            }),
            samples: v.samples.to_vec(),
            consumed: 0,
            detach_at: v.detach_at,
            attached_checks: 0,
            diagnostics: Vec::new(),
            sample_error_at: None,
            trace_request: v.request,
        }
    }
    fn sample(&mut self, kind: u8) -> Result<u64, TimerError> {
        if self.sample_error_at == Some(self.consumed) {
            return Err(TimerError::Unavailable(NvStatus(0xffff)));
        }
        let (expected, value) = self.samples[self.consumed];
        assert_eq!(kind, expected);
        self.consumed += 1;
        if self.detach_at == self.consumed {
            self.gpu.as_mut().unwrap().attached_915 = false;
        }
        Ok(value)
    }
}
impl Io for Backend {
    fn gpu_state(&mut self) -> Result<Option<GpuState>, NvStatus> {
        Ok(self.gpu)
    }
    fn attached_now(&mut self) -> Result<bool, NvStatus> {
        self.attached_checks += 1;
        let gpu = self.gpu.unwrap();
        Ok(gpu.attached_915 && gpu.reset_918 as u8 == 0)
    }
    fn trace_enabled_now(&mut self) -> Result<bool, NvStatus> {
        Ok(self.gpu.unwrap().trace_4de0)
    }
    fn time_lo_ns(&mut self) -> Result<LowSample, TimerError> {
        self.sample(0).map(|v| LowSample::Direct(v as u32))
    }
    fn time_ns(&mut self) -> Result<Sample, TimerError> {
        self.sample(1).map(Sample::Stable)
    }
    fn diagnostic(&mut self, event: Diagnostic) {
        self.diagnostics.push(match event {
            Diagnostic::Enter(request) => {
                assert_eq!(request, self.request_for_trace());
                1
            }
            Diagnostic::TooLong => 2,
            Diagnostic::Exit => 3,
        });
    }
}
impl Backend {
    fn request_for_trace(&self) -> u32 {
        self.trace_request
    }
}
#[test]
fn original_delay_instruction_vectors_match_modes_guards_polling_and_diagnostics() {
    for vector in VECTORS {
        let mut backend = Backend::from_vector(vector);
        backend.trace_request = vector.request;
        assert_eq!(
            delay_ns(&mut backend, vector.request, NonZeroU32::new(256).unwrap()),
            Ok(NvStatus(vector.status))
        );
        assert_eq!(backend.consumed, vector.samples.len());
        assert_eq!(backend.attached_checks, vector.attached_checks);
        assert_eq!(backend.diagnostics, vector.diagnostics);
    }
}
#[test]
fn stalled_timer_and_failed_sample_never_claim_completed_delay() {
    let vector = VECTORS
        .iter()
        .find(|v| v.request == 12000 && v.samples.len() == 2 && v.status == 0)
        .unwrap();
    let mut backend = Backend::from_vector(vector);
    backend.samples = [(1, 0), (1, 0)].to_vec();
    assert_eq!(
        delay_ns(&mut backend, 12000, NonZeroU32::new(1).unwrap()),
        Err(Error::SafetyLimit)
    );
    assert_eq!(backend.consumed, 2);
    assert_eq!(backend.attached_checks, 1);
    for failed in 0..2 {
        let mut backend = Backend::from_vector(vector);
        backend.sample_error_at = Some(failed);
        assert_eq!(
            delay_ns(&mut backend, 12000, NonZeroU32::new(2).unwrap()),
            Err(Error::Timer(TimerError::Unavailable(NvStatus(0xffff))))
        );
    }
}
