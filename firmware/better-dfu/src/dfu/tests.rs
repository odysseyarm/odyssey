use super::*;

struct Sink;

impl FirmwareWriter for Sink {
    const WRITE_SIZE: usize = 1;
    type Error = ();

    fn write_for_target(&mut self, _: DfuTarget, _: usize, _: &[u8]) -> Result<(), ()> {
        Ok(())
    }

    fn mark_updated_for_target(&mut self, _: DfuTarget) -> Result<(), ()> {
        Ok(())
    }

    #[cfg(feature = "integrity")]
    fn component_for_target(&self, _: DfuTarget) -> Option<Component> {
        None
    }
}

/// Keeps the target of the last write.
struct Recorder<'a>(&'a Cell<Option<DfuTarget>>);

impl FirmwareWriter for Recorder<'_> {
    const WRITE_SIZE: usize = 1;
    type Error = ();

    fn write_for_target(&mut self, target: DfuTarget, _: usize, _: &[u8]) -> Result<(), ()> {
        self.0.set(Some(target));
        Ok(())
    }

    fn mark_updated_for_target(&mut self, _: DfuTarget) -> Result<(), ()> {
        Ok(())
    }

    #[cfg(feature = "integrity")]
    fn component_for_target(&self, _: DfuTarget) -> Option<Component> {
        None
    }
}

fn send<W: FirmwareWriter, R: Reset>(
    control: &mut Control<'_, W, R, 4>,
    request: u8,
    value: u16,
    data: &[u8],
) {
    let mut req = embassy_usb::control::Request::parse(&[0x21, request, 0, 0, 0, 0, 0, 0]);
    req.value = value;
    req.length = data.len() as u16;
    let _response = control.control_out(req, data);
}

struct NoReset;

impl Reset for NoReset {
    fn sys_reset(&self) {
        panic!("Unexpected system reset");
    }
}

struct ResetCounter<'a>(&'a Cell<usize>);

impl Reset for ResetCounter<'_> {
    fn sys_reset(&self) {
        self.0.set(self.0.get() + 1);
    }
}

#[test]
fn detach_stalls_without_reset_from_each_dfu_phase() {
    for state in [
        State::DfuIdle,
        State::Download,
        State::ManifestSync,
        State::Error,
    ] {
        let resets = Cell::new(0);
        let mut control = Control::<_, _, 4>::new(
            Sink,
            DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
            ResetCounter(&resets),
            true,
        );
        control.interface = Some(InterfaceNumber(0));
        control.state = state;
        let req =
            embassy_usb::control::Request::parse(&[0x21, Request::Detach as u8, 0, 0, 0, 0, 0, 0]);

        assert!(matches!(
            control.control_out(req, &[]),
            Some(OutResponse::Rejected)
        ));
        assert!(control.state == State::Error);
        assert_eq!(control.status, Status::ErrStalledPkt);
        assert_eq!(resets.get(), 0);
    }
}

#[test]
fn manifestation_status_returns_while_deferred_reset_is_requested() {
    let resets = Cell::new(0);
    let mut control = Control::<_, _, 4>::new(
        Sink,
        DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
        ResetCounter(&resets),
        true,
    );
    control.interface = Some(InterfaceNumber(0));
    control.state = State::ManifestSync;
    let req =
        embassy_usb::control::Request::parse(&[0xa1, Request::GetStatus as u8, 0, 0, 0, 0, 6, 0]);
    let mut buf = [0; 6];

    let Some(InResponse::Accepted(response)) = control.control_in(req, &mut buf) else {
        panic!("GETSTATUS was not accepted");
    };
    assert_eq!(response[4], State::Manifest as u8);
    assert_eq!(resets.get(), 1);
    let detach =
        embassy_usb::control::Request::parse(&[0x21, Request::Detach as u8, 0, 0, 0, 0, 0, 0]);
    assert!(control.control_out(detach, &[]).is_none());
    assert!(control.state == State::ManifestWaitReset);
    assert_eq!(resets.get(), 1);
}

#[test]
fn download_attempt_stays_recorded_after_errors_abort_reset_and_alt_changes() {
    for (value, length, data) in [
        (0, 1, &[1][..]),
        (0, 2, &[1][..]),
        (1, 0, &[][..]),
        (0, 0, &[][..]),
    ] {
        let flag = Cell::new(false);
        let mut control = Control::<_, _, 4>::new(Sink, DfuAttributes::CAN_DOWNLOAD, NoReset, true);
        control.interface = Some(InterfaceNumber(0));
        control.set_download_started_flag(&flag);
        let mut req =
            embassy_usb::control::Request::parse(&[0x21, Request::Dnload as u8, 0, 0, 0, 0, 0, 0]);
        req.value = value;
        req.length = length;

        req.index = 1;
        assert!(control.control_out(req, data).is_none());
        assert!(!flag.get());
        req.index = 0;
        control.attrs = DfuAttributes::empty();
        assert!(control.control_out(req, data).is_none());
        assert!(!flag.get());
        control.attrs = DfuAttributes::CAN_DOWNLOAD;

        let _response = control.control_out(req, data);
        assert!(flag.get());
        req.request = Request::Abort as u8;
        req.length = 0;
        assert!(matches!(
            control.control_out(req, &[]),
            Some(OutResponse::Accepted)
        ));
        assert!(flag.get());
        control.reset();
        assert!(flag.get());
        control.set_alternate_setting(InterfaceNumber(0), 1);
        assert!(flag.get());
    }
}

#[test]
fn a_download_after_abort_or_clear_status_goes_to_the_selected_setting() {
    for (alternate, target) in [
        (0, DfuTarget::AppBankB),
        (1, DfuTarget::NetCore),
        (2, DfuTarget::Bootloader),
    ] {
        for request in [Request::Abort, Request::ClrStatus] {
            let written = Cell::new(None);
            let mut control = Control::<_, _, 4>::new(
                Recorder(&written),
                DfuAttributes::CAN_DOWNLOAD,
                NoReset,
                true,
            );
            control.interface = Some(InterfaceNumber(0));
            control.set_alternate_setting(InterfaceNumber(0), alternate);
            send(&mut control, request as u8, 0, &[]);
            send(&mut control, Request::Dnload as u8, 0, &[1]);
            assert_eq!(written.get(), Some(target));

            // A setting selected in the middle of a download counts after it.
            control.state = State::Download;
            control.set_alternate_setting(InterfaceNumber(0), 1);
            send(&mut control, Request::Dnload as u8, 1, &[1]);
            assert!(control.state == State::Error);
            assert_eq!(written.get(), Some(target));
            send(&mut control, request as u8, 0, &[]);
            send(&mut control, Request::Dnload as u8, 0, &[1]);
            assert_eq!(written.get(), Some(DfuTarget::NetCore));
        }
    }
}

#[test]
fn firmware_version_descriptor_matches_only_registered_index() {
    let version_index = StringIndex(4);
    let descriptor = Some((version_index, "1.2.3-nightly.20260619.gabcdef"));
    assert_eq!(
        firmware_version_string(version_index, descriptor),
        Some("1.2.3-nightly.20260619.gabcdef")
    );
    assert_eq!(firmware_version_string(StringIndex(5), descriptor), None);
}
