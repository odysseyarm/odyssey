use odyssey_protocol::marker_hint::MarkerHint;
use odyssey_protocol::v1::{
    BondRecord, BondRef, ConfigId, ConfigValue, OtaRequest, PairingStart, Stream, StreamAction,
    StreamUpdate, TrackingExposure, Vendor, VendorData,
};
use odyssey_protocol::{DATA_SCHEMA_HASH, MarkersReport, WriteRegister};
use tokio::sync::broadcast;

use super::super::model::Model;
use super::super::plant::Distractor;
use super::super::transfer::{encode_request, read_all};
use super::super::{Command, Target, UNIT_UUID};
use super::*;

fn markers_of(message: UnitMsg) -> Option<MarkersReport> {
    match message {
        UnitMsg::MarkersReport(report) => Some(report),
        UnitMsg::SparseMarkersReport(sparse) => MarkersReport::try_from(sparse).ok(),
        _ => None,
    }
}

fn enable(stream: Stream) -> Request {
    Request::StreamUpdate(StreamUpdate {
        stream,
        action: StreamAction::Enable,
    })
}

/// A unit streaming markers with a bright round lamp in view. With `hint` the
/// test plays the hub and names the markers back to it every 100 ms.
fn model_beside_a_lamp(
    auto_exposure: bool,
    hint: bool,
    errors: broadcast::Sender<SimError>,
    duration_ms: u64,
) -> Model {
    let mut model = Model::new(errors, SensorModel::Pag7665qn);
    model
        .command(Target::default(), Command::UnitUsb { plugged: true })
        .unwrap();
    let (sender, mut transfers) = mpsc::channel(1024);
    let unit = model.units.get_mut(&UNIT_UUID).unwrap();
    unit.usb = Some(sender);
    unit.sensor
        .as_mut()
        .unwrap()
        .distractors
        .push(Distractor::Lamp {
            px: [590.0, 40.0],
            intensity: 1.0,
        });
    model.unit_transfer(
        UNIT_UUID,
        &encode_request(1, Request::Hello(HostHello::TO_TRACKER)),
    );
    while transfers.try_recv().is_ok() {}
    let messages = ask(
        &mut model,
        &mut transfers,
        Request::SetAutoExposure(auto_exposure),
    );
    assert!(matches!(answered(&messages), Ok(Response::Ok)));
    model.unit_transfer(UNIT_UUID, &encode_request(2, enable(Stream::Markers)));
    let mut markers = Vec::new();
    for time in (10..=duration_ms).step_by(10) {
        model.tick(time);
        while let Ok(transfer) = transfers.try_recv() {
            for message in read_all::<UnitMsg>(&transfer) {
                if let Some(report) = markers_of(message) {
                    // The lamp is the last point a frame reports.
                    markers = report
                        .points
                        .iter()
                        .filter(|point| **point != nalgebra::Point2::origin())
                        .take(6)
                        .map(|point| [point.x, point.y])
                        .collect();
                }
            }
        }
        if hint && time % 100 == 0 && !markers.is_empty() {
            let request = Request::MarkerHint(MarkerHint::new(&markers, 0));
            model.unit_transfer(UNIT_UUID, &encode_request(2, request));
        }
    }
    model
}

fn exposure(model: &Model) -> u8 {
    Exposure::from_register(model.units[&UNIT_UUID].registers[&EXPOSURE]).steps()
}

#[test]
fn a_frame_shares_its_transfer_with_the_motion_up_to_it() {
    let mut model = Model::new(broadcast::channel(16).0, SensorModel::Pag7665qn);
    let plug = Command::UnitUsb { plugged: true };
    model.command(Target::default(), plug).unwrap();
    let (sender, mut transfers) = mpsc::channel(1024);
    let unit = model.units.get_mut(&UNIT_UUID).unwrap();
    unit.usb = Some(sender);
    for request in [
        Request::Hello(HostHello::TO_TRACKER),
        enable(Stream::Markers),
        enable(Stream::Imu),
    ] {
        model.unit_transfer(UNIT_UUID, &encode_request(1, request));
    }
    let mut frames = 0;
    let mut motion_end = None;
    for time in 1..=100 {
        model.tick(time);
        while let Ok(transfer) = transfers.try_recv() {
            if transfer.0 != Channel::Data {
                continue;
            }
            let messages = read_all::<UnitMsg>(&transfer);
            let [UnitMsg::ImuBatch(motion), frame] = messages.as_slice() else {
                panic!("motion and a frame: {messages:?}");
            };
            let frame = markers_of(frame.clone()).expect("a frame");
            assert_eq!(motion.timestamp, frame.timestamp);
            assert!(motion_end.is_none_or(|end| end == motion.start()));
            motion_end = Some(motion.timestamp);
            frames += 1;
        }
    }
    assert!(frames >= 9, "{frames}");
}

#[test]
fn clipped_markers_without_a_hint_darken_the_exposure_despite_a_lamp() {
    let stock = exposure(&Model::new(broadcast::channel(1).0, SensorModel::Pag7665qn));
    let off = exposure(&model_beside_a_lamp(
        false,
        false,
        broadcast::channel(16).0,
        3000,
    ));
    let on = exposure(&model_beside_a_lamp(
        true,
        false,
        broadcast::channel(16).0,
        3000,
    ));
    assert_eq!(off, stock);
    assert!(on < off, "{on} vs {off}");
}

#[test]
fn a_malformed_hint_is_reported_and_ignored() {
    let (errors, mut reported) = broadcast::channel(16);
    let mut model = model_beside_a_lamp(true, false, errors, 10);
    let mut hint = MarkerHint::new(&[[1, 2]], 0);
    hint.points[3] = [9, 9];
    model.unit_transfer(UNIT_UUID, &encode_request(3, Request::MarkerHint(hint)));
    assert!(matches!(
        reported.try_recv(),
        Ok(SimError::InvalidInput("malformed marker hint"))
    ));
}

fn bond_entry(last: u8) -> BondEntry {
    BondEntry {
        bd_addr: [1, 2, 3, 4, 5, last],
        ltk: [0; 16],
        security_level: 2,
        is_bonded: true,
        irk: None,
    }
}

fn unit_on_usb() -> (Model, mpsc::Receiver<ToHost>) {
    usb_unit(SensorModel::Pag7665qn)
}

fn usb_unit(sensor_model: SensorModel) -> (Model, mpsc::Receiver<ToHost>) {
    let mut model = Model::new(broadcast::channel(16).0, sensor_model);
    let (sender, transfers) = mpsc::channel(16);
    let unit = model.units.get_mut(&UNIT_UUID).unwrap();
    unit.usb = Some(sender);
    unit.plugged = true;
    unit.clear_bonds();
    (model, transfers)
}

/// Sends `request` as request 1 and returns what the unit sent back.
fn ask(
    model: &mut Model,
    transfers: &mut mpsc::Receiver<ToHost>,
    request: Request,
) -> Vec<UnitMsg> {
    let unit = &model.units[&UNIT_UUID];
    if !unit.negotiated(unit.usb_link()) && !matches!(&request, Request::Hello(_)) {
        model.unit_transfer(
            UNIT_UUID,
            &encode_request(1, Request::Hello(HostHello::TO_TRACKER)),
        );
        while transfers.try_recv().is_ok() {}
    }
    model.unit_transfer(UNIT_UUID, &encode_request(1, request));
    let mut messages = Vec::new();
    while let Ok(transfer) = transfers.try_recv() {
        messages.extend(read_all::<UnitMsg>(&transfer));
    }
    messages
}

fn answered(messages: &[UnitMsg]) -> &Result<Response, Error> {
    let Some(UnitMsg::Response { id, result, .. }) = messages.first() else {
        panic!("the unit sent no response: {messages:?}");
    };
    assert_eq!(*id, 1, "a response echoes the request id");
    result
}

fn add_bond(last: u8) -> Request {
    Request::AddBond(BondRecord::from(bond_entry(last)))
}

#[test]
fn a_unit_detects_shots_by_the_threshold_until_told_and_keeps_the_choice_only_once_saved() {
    let (mut model, mut transfers) = usb_unit(SensorModel::Pag7665qn);
    let selected = |model: &mut Model, transfers: &mut _| {
        let messages = ask(model, transfers, Request::GetShotDetectionModes);
        let Ok(Response::ShotDetectionModes(modes)) = answered(&messages) else {
            panic!("no answer: {messages:?}");
        };
        modes.selected
    };
    assert_eq!(
        selected(&mut model, &mut transfers),
        ShotDetectionMode::Threshold
    );
    for (saved, kept) in [
        (false, ShotDetectionMode::Threshold),
        (true, ShotDetectionMode::Smart),
    ] {
        let mut requests = vec![Request::SetShotDetectionMode(ShotDetectionMode::Smart)];
        requests.extend(saved.then_some(Request::FlashSettings));
        for request in requests {
            let messages = ask(&mut model, &mut transfers, request);
            assert!(matches!(answered(&messages), Ok(Response::Ok)));
        }
        assert_eq!(
            selected(&mut model, &mut transfers),
            ShotDetectionMode::Smart
        );
        let unit = model.units.get_mut(&UNIT_UUID).unwrap();
        unit.configs = unit.persisted;
        assert_eq!(selected(&mut model, &mut transfers), kept);
    }
    let later = Request::SetShotDetectionMode(ShotDetectionMode::Unknown(2));
    let messages = ask(&mut model, &mut transfers, later);
    assert!(matches!(answered(&messages), Err(Error::InvalidArgument)));
    assert_eq!(
        selected(&mut model, &mut transfers),
        ShotDetectionMode::Smart
    );
}

#[test]
fn only_the_threshold_drops_shots_that_come_too_soon() {
    for (mode, counted) in [
        (ShotDetectionMode::Threshold, 1),
        (ShotDetectionMode::Smart, 2),
    ] {
        let (mut model, mut transfers) = usb_unit(SensorModel::Pag7665qn);
        let request = Request::SetShotDetectionMode(mode);
        let messages = ask(&mut model, &mut transfers, request);
        assert!(matches!(answered(&messages), Ok(Response::Ok)));
        for _ in 0..2 {
            model
                .command(Target::unit(UNIT_UUID), Command::Shot)
                .expect("the unit shoots");
        }
        assert_eq!(model.units[&UNIT_UUID].shots, counted);
    }
}

#[test]
fn tracking_exposure_validates_and_old_sensor_reports_unsupported() {
    let (mut model, mut transfers) = unit_on_usb();
    let pair = |exposure, gain| Request::SetTrackingExposure(TrackingExposure { exposure, gain });
    // Without bit 7 the sensor subtracts frames, and markers only show while the unit moves.
    let (bank, address) = EXPOSURE;
    let raw = Request::WriteRegister(WriteRegister {
        port: Port::Nf,
        bank,
        address,
        data: 5,
    });
    assert!(matches!(
        answered(&ask(&mut model, &mut transfers, raw)),
        Ok(Response::Ok)
    ));
    let unit = model.units.get_mut(&UNIT_UUID).unwrap();
    assert_eq!(unit.registers[&EXPOSURE], 0x80 | 5);
    assert_eq!(unit.registers[&(0xff, address)], 0x80 | 5);
    unit.registers.insert(EXPOSURE, 20);
    assert!(matches!(
        answered(&ask(&mut model, &mut transfers, pair(20, 4))),
        Ok(Response::Ok)
    ));
    assert!(matches!(
        answered(&ask(&mut model, &mut transfers, pair(20, 4))),
        Ok(Response::Ok)
    ));
    let unit = &model.units[&UNIT_UUID];
    assert_eq!(unit.registers[&EXPOSURE], 0x80 | 0x14);
    assert_eq!(unit.registers[&(0, 0x68)], 4);
    assert!(!unit.sensor.as_ref().unwrap().adaptive());
    for invalid in [(0, 4), (128, 4), (20, 0), (20, 9)] {
        assert!(matches!(
            answered(&ask(&mut model, &mut transfers, pair(invalid.0, invalid.1))),
            Err(Error::InvalidArgument)
        ));
    }

    let mut old_model = Model::new(broadcast::channel(16).0, SensorModel::Paj7025);
    old_model
        .command(Target::default(), Command::UnitUsb { plugged: true })
        .unwrap();
    let (sender, mut old_transfers) = mpsc::channel(16);
    old_model.units.get_mut(&UNIT_UUID).unwrap().usb = Some(sender);
    let response = ask(&mut old_model, &mut old_transfers, pair(20, 4));
    assert!(matches!(answered(&response), Err(Error::Unsupported)));
}

#[test]
fn hello_names_the_protocol_and_claims_no_ota() {
    let (mut model, mut transfers) = unit_on_usb();
    let request = Request::Hello(HostHello::TO_TRACKER);
    let messages = ask(&mut model, &mut transfers, request);
    let Ok(Response::Hello(hello)) = answered(&messages) else {
        panic!("Hello is answered: {messages:?}");
    };
    assert_eq!(hello.kind, DeviceKind::Tracker);
    assert_eq!(hello.serial, UNIT_UUID);
    assert_eq!(hello.protocol, HostHello::TO_TRACKER.protocol);
    assert_eq!(hello.data_schema_hash, DATA_SCHEMA_HASH);
    assert_eq!(usize::from(hello.max_message), USB_TRANSFER);
    assert!(hello.capabilities.contains(Capabilities::BOND_MANAGEMENT));
    assert!(!hello.capabilities.contains(Capabilities::OTA));
}

#[test]
fn incompatible_hello_blocks_control_until_compatible_hello() {
    let (mut model, mut transfers) = unit_on_usb();
    let messages = ask(
        &mut model,
        &mut transfers,
        Request::Hello(HostHello {
            protocol: [1, 0, 0],
        }),
    );
    let Ok(Response::Hello(hello)) = answered(&messages) else {
        panic!("Hello is answered: {messages:?}");
    };
    assert_eq!(hello.protocol, HostHello::TO_TRACKER.protocol);

    model.unit_transfer(
        UNIT_UUID,
        &encode_request(1, Request::ReadProp(PropId::Uuid)),
    );
    let transfer = transfers
        .try_recv()
        .expect("unnegotiated request is refused");
    let messages = read_all::<UnitMsg>(&transfer);
    assert!(matches!(answered(&messages), Err(Error::Unsupported)));

    model.unit_transfer(
        UNIT_UUID,
        &encode_request(
            1,
            Request::StreamUpdate(StreamUpdate {
                stream: Stream::Imu,
                action: StreamAction::Enable,
            }),
        ),
    );
    let transfer = transfers
        .try_recv()
        .expect("unnegotiated stream is refused");
    let messages = read_all::<UnitMsg>(&transfer);
    assert!(matches!(answered(&messages), Err(Error::Unsupported)));
    assert!(!model.units[&UNIT_UUID].wanted().imu);

    let messages = ask(
        &mut model,
        &mut transfers,
        Request::Hello(HostHello::TO_TRACKER),
    );
    let Ok(Response::Hello(hello)) = answered(&messages) else {
        panic!("Hello is answered: {messages:?}");
    };
    assert_eq!(hello.protocol, HostHello::TO_TRACKER.protocol);
    let messages = ask(&mut model, &mut transfers, Request::ReadProp(PropId::Uuid));
    assert!(matches!(answered(&messages), Ok(Response::Prop(_))));
}

#[test]
fn a_request_the_unit_cannot_decode_is_answered_unsupported() {
    let (mut model, mut transfers) = unit_on_usb();
    let mut request = encode_request(1, Request::CancelPairing);
    // Byte 3 starts the command key, after the length, the message tag and the header byte.
    request[3] ^= 0xff;
    model.unit_transfer(UNIT_UUID, &request);
    let transfer = transfers.try_recv().expect("the request is refused");
    let messages = read_all::<UnitMsg>(&transfer);
    assert!(
        matches!(answered(&messages), Err(Error::Unsupported)),
        "{messages:?}"
    );
}

#[test]
fn a_unit_whose_descriptor_reads_protocol_zero_ignores_every_transfer() {
    let (mut model, _transfers) = unit_on_usb();
    model
        .command(
            Target::default(),
            Command::UnitInterfaceProtocol { protocol: 0 },
        )
        .unwrap();
    // Re-enumeration dropped the endpoint, so a host that reached the unit anyway gets nothing.
    let (sender, mut silent) = mpsc::channel(16);
    model.units.get_mut(&UNIT_UUID).unwrap().usb = Some(sender);
    model.unit_transfer(
        UNIT_UUID,
        &encode_request(1, Request::Hello(HostHello::TO_TRACKER)),
    );
    model.tick(2000);
    silent.try_recv().unwrap_err();
}

#[test]
fn streams_report_only_while_enabled() {
    let (mut model, mut transfers) = unit_on_usb();
    let reports = |model: &mut Model, transfers: &mut mpsc::Receiver<ToHost>, to: u64| {
        model.tick(to);
        let mut imu = 0;
        while let Ok(transfer) = transfers.try_recv() {
            imu += read_all::<UnitMsg>(&transfer)
                .iter()
                .filter(|message| matches!(message, UnitMsg::ImuBatch(_)))
                .count();
        }
        imu
    };
    assert_eq!(reports(&mut model, &mut transfers, 100), 0);
    let messages = ask(&mut model, &mut transfers, enable(Stream::Imu));
    assert!(matches!(answered(&messages), Ok(Response::Ok)));
    assert!(reports(&mut model, &mut transfers, 200) > 0);
    let messages = ask(
        &mut model,
        &mut transfers,
        Request::StreamUpdate(StreamUpdate {
            stream: Stream::Imu,
            action: StreamAction::DisableAll,
        }),
    );
    assert!(matches!(answered(&messages), Ok(Response::Ok)));
    assert_eq!(reports(&mut model, &mut transfers, 300), 0);
}

#[test]
fn spot_stream_reports_frame_settings_without_enabling_markers() {
    let (mut model, mut transfers) = unit_on_usb();
    let messages = ask(&mut model, &mut transfers, enable(Stream::Spots));
    assert!(matches!(answered(&messages), Ok(Response::Ok)));
    model.tick(20);
    let mut seen = false;
    while let Ok(transfer) = transfers.try_recv() {
        for message in read_all::<UnitMsg>(&transfer) {
            if let UnitMsg::SpotsReport(report) = message {
                if !seen {
                    assert_eq!((report.exposure, report.gain), (40, 4));
                    assert!(report.spots.iter().any(|spot| spot.area > 0));
                }
                seen = true;
            } else {
                assert!(markers_of(message).is_none());
            }
        }
    }
    assert!(seen);
}

#[test]
fn flashing_after_auto_adjustment_preserves_configured_gain() {
    use odyssey_protocol::{Register, WriteRegister};

    let (mut model, mut transfers) = unit_on_usb();
    let write = Request::WriteRegister(WriteRegister {
        port: Port::Nf,
        bank: 0,
        address: 0x68,
        data: 3,
    });
    let messages = ask(&mut model, &mut transfers, write);
    assert!(matches!(answered(&messages), Ok(Response::Ok)));
    let unit = model.units.get_mut(&UNIT_UUID).unwrap();
    unit.registers.insert((0, 0x68), 8);
    let configured = Request::ReadRegister(Register {
        port: Port::Wf,
        bank: 0xff,
        address: 0x68,
    });
    let messages = ask(&mut model, &mut transfers, configured);
    assert!(matches!(
        answered(&messages),
        Ok(Response::Register(ReadRegisterResponse { data: 3, .. }))
    ));
    for request in [Request::FlashSettings, Request::Reboot] {
        let messages = ask(&mut model, &mut transfers, request);
        assert!(matches!(answered(&messages), Ok(Response::Ok)));
    }
    model.tick(model.time_ms + 50);
    assert_eq!(model.units[&UNIT_UUID].registers[&(0, 0x68)], 3);
}

#[test]
fn a_pair_that_auto_exposure_already_reached_is_kept_too() {
    let (mut model, mut transfers) = unit_on_usb();
    let unit = model.units.get_mut(&UNIT_UUID).unwrap();
    unit.registers
        .insert(EXPOSURE, Exposure::from_steps(20).register());
    unit.registers.insert(GAIN, 8);
    for request in [
        Request::SetTrackingExposure(TrackingExposure {
            exposure: 20,
            gain: 8,
        }),
        Request::FlashSettings,
        Request::Reboot,
    ] {
        let messages = ask(&mut model, &mut transfers, request);
        assert!(matches!(answered(&messages), Ok(Response::Ok)));
    }
    model.tick(model.time_ms + 50);
    assert_eq!(exposure(&model), 20);
    assert_eq!(model.units[&UNIT_UUID].registers[&GAIN], 8);
}

#[test]
fn four_bonds_fill_the_unit_and_the_fifth_is_refused() {
    let (mut model, mut transfers) = unit_on_usb();
    for last in 0..MAX_BONDS as u8 {
        let messages = ask(&mut model, &mut transfers, add_bond(last));
        assert!(matches!(answered(&messages), Ok(Response::Ok)));
    }
    let messages = ask(&mut model, &mut transfers, add_bond(9));
    assert!(matches!(answered(&messages), Err(Error::Failed)));
    let messages = ask(
        &mut model,
        &mut transfers,
        Request::StartPairing(PairingStart { timeout_ms: 1000 }),
    );
    assert!(matches!(answered(&messages), Ok(Response::Ok)));
    assert!(
        matches!(
            messages.get(1),
            Some(UnitMsg::PairingResult(PairingResult {
                result: Err(PairingError::BondsFull)
            }))
        ),
        "{messages:?}"
    );
    assert!(model.units[&UNIT_UUID].pairing_deadline.is_none());
}

#[test]
fn a_cancel_is_reported_also_when_no_pairing_runs() {
    let (mut model, mut transfers) = unit_on_usb();
    let messages = ask(&mut model, &mut transfers, Request::CancelPairing);
    assert!(matches!(answered(&messages), Ok(Response::Ok)));
    assert!(
        matches!(
            messages.get(1),
            Some(UnitMsg::PairingResult(PairingResult {
                result: Err(PairingError::Cancelled)
            }))
        ),
        "{messages:?}"
    );
}

#[test]
fn clearing_the_bonds_leaves_pairing_to_end_with_a_result() {
    let (mut model, mut transfers) = unit_on_usb();
    let start = Request::StartPairing(PairingStart { timeout_ms: 1000 });
    ask(&mut model, &mut transfers, start);
    model
        .command(Target::default(), Command::ClearBonds)
        .unwrap();
    model
        .command(Target::default(), Command::Advance { millis: 1000 })
        .unwrap();
    let ended = std::iter::from_fn(|| transfers.try_recv().ok())
        .flat_map(|transfer| read_all::<UnitMsg>(&transfer))
        .any(|message| matches!(message, UnitMsg::PairingResult(_)));
    assert!(ended, "whoever waits for the result gets one");
}

#[test]
fn starting_pairing_again_only_restarts_its_timeout() {
    let (mut model, mut transfers) = unit_on_usb();
    let start = |timeout_ms| Request::StartPairing(PairingStart { timeout_ms });
    ask(&mut model, &mut transfers, start(1000));
    for last in 0..MAX_BONDS as u8 {
        ask(&mut model, &mut transfers, add_bond(last));
    }
    let messages = ask(&mut model, &mut transfers, start(5000));
    assert!(matches!(
        messages.as_slice(),
        [UnitMsg::Response {
            result: Ok(Response::Ok),
            ..
        }]
    ));
    let deadline = model.units[&UNIT_UUID].pairing_deadline;
    assert_eq!(deadline, Some(model.time_ms + 5000));
}

#[test]
fn values_the_firmware_does_not_know_are_unsupported() {
    let (mut model, mut transfers) = unit_on_usb();
    let update = |stream, action| Request::StreamUpdate(StreamUpdate { stream, action });
    for request in [
        Request::ReadConfig(ConfigId::Unknown(99)),
        update(Stream::Unknown(99), StreamAction::Enable),
        update(Stream::Imu, StreamAction::Unknown(99)),
    ] {
        let messages = ask(&mut model, &mut transfers, request);
        assert!(
            matches!(answered(&messages), Err(Error::Unsupported)),
            "{messages:?}"
        );
    }
}

/// One request for each endpoint of a tracker.
fn every_request() -> Vec<Request> {
    let register = odyssey_protocol::Register {
        port: Port::Nf,
        bank: 0,
        address: 0,
    };
    let requests = vec![
        Request::SupportedEndpoints,
        Request::Hello(HostHello::TO_TRACKER),
        Request::ReadProp(PropId::Uuid),
        Request::ReadConfig(ConfigId::SuppressMs),
        Request::WriteConfig(ConfigValue::SuppressMs(1)),
        Request::FlashSettings,
        Request::SetName(DeviceName::default()),
        Request::ListBonds,
        add_bond(1),
        Request::RemoveBond(BondRef { addr: [0; 6] }),
        Request::ClearBonds,
        Request::StartPairing(PairingStart { timeout_ms: 1 }),
        Request::CancelPairing,
        Request::Reboot,
        enable(Stream::Markers),
        Request::ReadRegister(register),
        Request::WriteRegister(WriteRegister {
            port: Port::Nf,
            bank: 0,
            address: 0,
            data: 0,
        }),
        Request::MarkerHint(MarkerHint::new(&[], 0)),
        Request::Vendor(Vendor {
            tag: 0,
            data: VendorData {
                len: 0,
                data: [0; VendorData::CAPACITY],
            },
        }),
        Request::ImageCommand(ImageCommand::Stop { generation: 1 }),
        Request::Ota(OtaRequest::default()),
        Request::PowerOff,
        Request::NrfDfu(OtaRequest::default()),
        Request::GetAutoExposure,
        Request::SetAutoExposure(false),
        Request::SetTrackingExposure(TrackingExposure {
            exposure: 10,
            gain: 1,
        }),
        Request::GetShotDetectionModes,
        Request::SetShotDetectionMode(ShotDetectionMode::Smart),
    ];
    for key in rpc::TRACKER_ENDPOINT_KEYS {
        assert!(requests.iter().any(|request| request.key() == *key));
    }
    requests
}

#[test]
fn a_unit_answers_exactly_the_requests_it_lists() {
    for sensor_model in [SensorModel::Pag7665qn, SensorModel::Paj7025] {
        let (mut model, mut transfers) = usb_unit(sensor_model);
        let messages = ask(&mut model, &mut transfers, Request::SupportedEndpoints);
        let Ok(Response::SupportedEndpoints(listed)) = answered(&messages) else {
            panic!("no endpoint list: {messages:?}");
        };
        for request in every_request() {
            let (mut model, mut transfers) = usb_unit(sensor_model);
            let key = request.key();
            let name = format!("{sensor_model:?} {request:?}");
            let messages = ask(&mut model, &mut transfers, request);
            let refused = matches!(answered(&messages), Err(Error::Unsupported));
            assert_eq!(listed.contains(&key), !refused, "{name}");
        }

        let hello = model.units[&UNIT_UUID].hello(model.units[&UNIT_UUID].usb_link());
        let hint_key = rpc::endpoint_key::<rpc::tracker_endpoints::MarkerHintEp>();
        assert_eq!(
            hello.capabilities.contains(Capabilities::MARKER_HINT),
            listed.contains(&hint_key),
            "{sensor_model:?}"
        );
    }
}

#[test]
fn list_and_remove_bonds_follow_the_firmware() {
    let (mut model, mut transfers) = unit_on_usb();
    for last in [1, 2] {
        let messages = ask(&mut model, &mut transfers, add_bond(last));
        assert!(matches!(answered(&messages), Ok(Response::Ok)));
    }
    let messages = ask(&mut model, &mut transfers, Request::ListBonds);
    let Ok(Response::Bonds(slots)) = answered(&messages) else {
        panic!("ListBonds is answered: {messages:?}");
    };
    assert_eq!(slots.len(), 2);
    assert!(slots.iter().all(|slot| !slot.connected));
    let remove = || {
        Request::RemoveBond(BondRef {
            addr: bond_entry(2).bd_addr,
        })
    };
    let messages = ask(&mut model, &mut transfers, remove());
    assert!(matches!(answered(&messages), Ok(Response::Ok)));
    let messages = ask(&mut model, &mut transfers, remove());
    assert!(matches!(answered(&messages), Err(Error::InvalidArgument)));
}
