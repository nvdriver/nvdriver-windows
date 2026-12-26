use super::*;

#[derive(Default)]
struct Context {
    seen: Option<u32>,
    diagnostics: u32,
    fail_diagnostic: bool,
}
impl Diagnostics for Context {
    fn missing_event_callback(&mut self) -> Result<(), NvStatus> {
        self.diagnostics += 1;
        if self.fail_diagnostic {
            Err(NvStatus::NOT_SUPPORTED)
        } else {
            Ok(())
        }
    }
}
fn callback(context: &mut Context, event: &mut Event<Context, u32>) {
    context.seen = Some(event.flags());
    *event.payload_mut() += 1;
    event.set_flags(event.flags() | 0x84);
}
#[test]
fn callback_observes_queued_flag_and_its_mutations_precede_clear() {
    let mut context = Context::default();
    let mut event = Event::from_owner(0x104, Some(callback), 7);
    assert_eq!(
        service_os_timer(&mut context, Some(&mut event))
            .unwrap()
            .status(),
        NvStatus::OK
    );
    assert_eq!(context.seen, Some(0x104));
    assert_eq!(event.flags(), 0x180);
    assert_eq!(*event.payload(), 8);
    assert_eq!(context.diagnostics, 0);
}
#[test]
fn missing_callback_and_unavailable_diagnostic_are_distinct() {
    let mut context = Context::default();
    let mut event = Event::from_owner(0x104, None, ());
    assert_eq!(
        service_os_timer(&mut context, Some(&mut event))
            .unwrap()
            .status(),
        NvStatus(0x3f)
    );
    assert_eq!(event.flags(), 0x104);
    assert_eq!(
        service_os_timer::<_, ()>(&mut context, None)
            .unwrap()
            .status(),
        NvStatus(0x3f)
    );
    assert_eq!(context.diagnostics, 2);
    context.fail_diagnostic = true;
    assert_eq!(
        service_os_timer::<_, ()>(&mut context, None).unwrap_err(),
        NvStatus::NOT_SUPPORTED
    );
}
