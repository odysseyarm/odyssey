use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use odyssey_hub_server_interface as proto;
use proto::device_event::DeviceEventOneof;
use proto::service_server::{Service, ServiceServer};
use tonic::transport::Endpoint;
use tonic::{Response, Status};

use super::*;

const DEVICE: [u8; 6] = [1, 2, 3, 4, 5, 6];

type Stream<T> = UnboundedReceiver<Result<T, Status>>;
type Sender<T> = UnboundedSender<Result<T, Status>>;

/// A hub with one device and one screen.
#[derive(Clone, Default)]
struct Hub(Arc<Mutex<HubState>>);

#[derive(Default)]
struct HubState {
    too_old: bool,
    shot_lookback_ms: u32,
    saved: usize,
    /// The open streams. Dropping them ends the session's connection.
    devices: Option<Sender<proto::DeviceListReply>>,
    screens: Option<Sender<proto::ScreenListReply>>,
    events: Option<Sender<proto::Event>>,
    lookbacks: Option<Sender<proto::GetShotDelayReply>>,
}

/// Opens a stream that begins with `first`.
fn open<T>(slot: &mut Option<Sender<T>>, first: Option<T>) -> Response<Stream<T>> {
    let (sender, stream) = unbounded();
    if let Some(first) = first {
        sender.unbounded_send(Ok(first)).unwrap();
    }
    *slot = Some(sender);
    Response::new(stream)
}

/// Implements the hub's service. It answers the calls in `calls` and `streams` like an old hub.
macro_rules! service {
    (
        calls { $($call:ident($request:ident) -> $reply:ident;)* }
        streams { $($stream:ident = $open:ident($wanted:ident) -> $item:ident;)* }
        $($answered:item)*
    ) => {
        #[tonic::async_trait]
        impl Service for Hub {
            $(async fn $call(
                &self,
                _: tonic::Request<proto::$request>,
            ) -> Result<Response<proto::$reply>, Status> {
                Err(Status::unimplemented(""))
            })*
            $(type $stream = Stream<proto::$item>;
            async fn $open(
                &self,
                _: tonic::Request<proto::$wanted>,
            ) -> Result<Response<Stream<proto::$item>>, Status> {
                Err(Status::unimplemented(""))
            })*
            $($answered)*
        }
    };
}

service! {
    calls {
        get_device_list(DeviceListRequest) -> DeviceListReply;
        get_accessory_map(AccessoryMapRequest) -> AccessoryMapReply;
        update_accessory_info_map(AccessoryInfoMap) -> EmptyReply;
        forget_accessory(ForgetAccessoryRequest) -> EmptyReply;
        assign_accessory(AssignAccessoryRequest) -> EmptyReply;
        get_screen_info_by_id(ScreenInfoByIdRequest) -> ScreenInfoReply;
        get_screen_list(ScreenListRequest) -> ScreenListReply;
        write_vendor(WriteVendorRequest) -> EmptyReply;
        read_register(ReadRegisterRequest) -> ReadRegisterReply;
        write_register(WriteRegisterRequest) -> EmptyReply;
        flash_settings(FlashSettingsRequest) -> EmptyReply;
        clear_zero(Device) -> ZeroReply;
        reset_zero(Device) -> ZeroReply;
        zero(ZeroRequest) -> ZeroReply;
        reset_shot_delay(Device) -> ResetShotDelayReply;
        get_shot_delay(Device) -> GetShotDelayReply;
        set_shot_delay(SetShotDelayRequest) -> EmptyReply;
        save_shot_delay(Device) -> EmptyReply;
    }
    streams {
        SubscribeAccessoryMapStream =
            subscribe_accessory_map(SubscribeAccessoryMapRequest) -> AccessoryMapReply;
        HoldMarkersStream = hold_markers(HoldMarkersRequest) -> EmptyReply;
    }

    type SubscribeDeviceListStream = Stream<proto::DeviceListReply>;
    async fn subscribe_device_list(
        &self,
        _: tonic::Request<proto::SubscribeDeviceListRequest>,
    ) -> Result<Response<Stream<proto::DeviceListReply>>, Status> {
        let device_list = vec![device()];
        let list = proto::DeviceListReply { device_list };
        Ok(open(&mut self.state().devices, Some(list)))
    }

    type SubscribeScreenListStream = Stream<proto::ScreenListReply>;
    async fn subscribe_screen_list(
        &self,
        _: tonic::Request<proto::SubscribeScreenListRequest>,
    ) -> Result<Response<Stream<proto::ScreenListReply>>, Status> {
        let mut state = self.state();
        if state.too_old {
            return Err(Status::unimplemented(""));
        }
        let corner = Some(Vector2::default());
        let bounds = proto::ScreenBounds { tl: corner, tr: corner, bl: corner, br: corner };
        let screens = vec![proto::ScreenInfoReply { id: 2, bounds: Some(bounds) }];
        Ok(open(&mut state.screens, Some(proto::ScreenListReply { screens })))
    }

    type SubscribeEventsStream = Stream<proto::Event>;
    async fn subscribe_events(
        &self,
        _: tonic::Request<proto::SubscribeEventsRequest>,
    ) -> Result<Response<Stream<proto::Event>>, Status> {
        Ok(open(&mut self.state().events, None))
    }

    type SubscribeShotDelayStream = Stream<proto::GetShotDelayReply>;
    async fn subscribe_shot_delay(
        &self,
        _: tonic::Request<proto::SubscribeShotDelayRequest>,
    ) -> Result<Response<Stream<proto::GetShotDelayReply>>, Status> {
        let mut state = self.state();
        let delay_ms = state.shot_lookback_ms;
        Ok(open(&mut state.lookbacks, Some(proto::GetShotDelayReply { delay_ms })))
    }

    async fn save_zero(
        &self,
        _: tonic::Request<proto::Device>,
    ) -> Result<Response<proto::ZeroReply>, Status> {
        self.state().saved += 1;
        let result = proto::device_event::SaveZeroResultEvent { success: true };
        self.send(DeviceEventOneof::SaveZeroResult(result));
        Ok(Response::new(proto::ZeroReply::default()))
    }
}

fn device() -> proto::Device {
    proto::Device {
        uuid: DEVICE.to_vec(),
        ..Default::default()
    }
}

impl Hub {
    fn state(&self) -> MutexGuard<'_, HubState> {
        self.0.lock().unwrap()
    }

    fn send(&self, event: DeviceEventOneof) {
        let event = proto::DeviceEvent {
            device: Some(device()),
            device_event_oneof: Some(event),
        };
        let event = proto::Event {
            event_oneof: Some(proto::event::EventOneof::Device(event)),
        };
        let state = self.state();
        let events = state.events.as_ref().expect("the session is connected");
        events.unbounded_send(Ok(event)).unwrap();
    }

    fn aim(&self, timestamp: u32) {
        let pose = Some(proto::Pose {
            rotation: Some(proto::Matrix3x3::default()),
            translation: Some(proto::Matrix3x1::default()),
        });
        self.send(DeviceEventOneof::Tracking(
            proto::device_event::TrackingEvent {
                timestamp,
                aimpoint: Some(Vector2 { x: 0.5, y: 0.5 }),
                pose,
                distance: 2.0,
                screen_id: 2,
                aim_pose: pose,
            },
        ));
    }

    fn impact(&self, timestamp: u32) {
        let impact = proto::device_event::ImpactEvent { timestamp };
        self.send(DeviceEventOneof::Impact(impact));
    }

    fn quit(&self) {
        let mut state = self.state();
        state.devices = None;
        state.screens = None;
        state.events = None;
        state.lookbacks = None;
    }
}

struct Game {
    hub: Hub,
    session: Session,
    /// Runs the hub.
    _runtime: tokio::runtime::Runtime,
}

/// Runs `hub` until the runtime is dropped. Returns its address too.
fn serve(hub: Hub) -> (tokio::runtime::Runtime, String) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0");
    let listener = runtime.block_on(listener).unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let connections = futures::stream::unfold(listener, async |listener| {
        let connection = listener.accept().await.map(|(connection, _)| connection);
        Some((connection, listener))
    });
    let server = tonic::transport::Server::builder().add_service(ServiceServer::new(hub));
    runtime.spawn(server.serve_with_incoming(connections));
    (runtime, address)
}

async fn connect(address: &str) -> Result<Client, ClientError> {
    let endpoint = Endpoint::from_shared(address.to_owned())?;
    Ok(Client::over(endpoint.connect().await?))
}

impl Game {
    fn start(hub: Hub) -> Self {
        let (runtime, address) = serve(hub.clone());
        Self {
            hub,
            session: Session::start(async move || connect(&address).await).unwrap(),
            _runtime: runtime,
        }
    }

    fn connected(hub: Hub) -> Self {
        let mut game = Self::start(hub);
        game.play_until(|session| !session.devices().is_empty() && !session.screens().is_empty());
        game
    }

    /// Plays frames until `done`.
    fn play_until(&mut self, mut done: impl FnMut(&mut Session) -> bool) {
        let session = &mut self.session;
        wait_until(|| {
            session.update();
            done(session)
        });
    }

    fn next_event(&mut self) -> SessionEvent {
        let mut event = None;
        self.play_until(|session| {
            event = session.next_event();
            event.is_some()
        });
        event.unwrap()
    }
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "it never happened"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_session_follows_a_hub_that_restarts() {
    let mut game = Game::connected(Hub::default());
    assert_eq!(game.session.desktop(), Desktop::Connected);
    assert_eq!(game.session.devices()[0].uuid, DEVICE);
    assert_eq!(game.session.screens()[0].id.get(), 2);
    game.hub.aim(1000);
    game.play_until(|session| session.aim(DEVICE).is_some());

    game.hub.impact(1000);
    let inbox = Arc::clone(&game.session.inbox);
    wait_until(|| lock(&inbox).events.len() == 1);
    game.hub.quit();
    // The game stalls meanwhile, so it takes the shot only afterwards.
    wait_until(|| lock(&inbox).desktop == Desktop::NotRunning);
    game.session.update();
    assert_eq!(game.session.desktop(), Desktop::NotRunning);
    assert_eq!(game.session.devices(), []);
    assert!(game.session.screens().is_empty());
    assert!(game.session.aim(DEVICE).is_none());
    let shot = game.session.next_event();
    assert!(matches!(shot, Some(SessionEvent::Shot { .. })), "{shot:?}");

    game.play_until(|session| session.desktop() == Desktop::Connected);
    game.play_until(|session| !session.devices().is_empty());
}

#[test]
fn a_hub_without_a_call_that_the_session_needs_is_too_old() {
    let hub = Hub::default();
    hub.state().too_old = true;
    let mut game = Game::start(hub);
    game.play_until(|session| session.desktop() == Desktop::TooOld);
    // The user updates it.
    game.hub.state().too_old = false;
    game.play_until(|session| session.desktop() == Desktop::Connected);
}

#[test]
fn a_game_that_stalls_loses_only_old_aims() {
    let mut game = Game::connected(Hub::default());
    let sent = HISTORY as u32 + 10;
    for timestamp in 1..=sent {
        game.hub.aim(timestamp);
        if timestamp % 1000 == 0 {
            game.hub.impact(timestamp);
        }
    }
    let inbox = Arc::clone(&game.session.inbox);
    wait_until(|| {
        let inbox = lock(&inbox);
        inbox.dropped_aims == 10 && inbox.events.len() == 2
    });

    game.session.update();
    assert_eq!(game.session.dropped_aims(), 10);
    let aims: Vec<_> = game
        .session
        .new_aims(DEVICE)
        .map(|aim| aim.timestamp)
        .collect();
    assert!(aims.into_iter().eq(11..=sent));
    assert!(game.session.next_event().is_some());
    assert!(game.session.next_event().is_some());
    assert!(game.session.next_event().is_none());

    game.session.update();
    assert_eq!(game.session.new_aims(DEVICE).len(), 0);
    let latest = game.session.aim(DEVICE).map(|aim| aim.timestamp);
    assert_eq!(latest, Some(sent), "it is still aimed there");
    std::thread::sleep(NEAREST_AIM);
    game.session.update();
    assert!(
        game.session.aim(DEVICE).is_none(),
        "the hub sent nothing since"
    );
}

#[test]
fn a_shot_has_the_aim_from_when_the_trigger_broke() {
    let hub = Hub::default();
    hub.state().shot_lookback_ms = 20;
    let mut game = Game::connected(hub);
    game.hub.impact(50_000);
    let shot = game.next_event();
    assert!(
        matches!(shot, SessionEvent::Shot { aim: None, .. }),
        "{shot:?}"
    );

    for timestamp in (10_000..=50_000).step_by(10_000) {
        game.hub.aim(timestamp);
    }
    // The lookback can arrive after the first shots.
    wait_until(|| {
        game.hub.impact(50_000);
        let SessionEvent::Shot {
            device: DEVICE,
            aim: Some(aim),
        } = game.next_event()
        else {
            panic!("a shot with an aim");
        };
        aim.timestamp == 30_000
    });
}

#[test]
fn every_change_of_a_zero_ends_with_one_event() {
    let mut game = Game::connected(Hub::default());
    let failed = |event| {
        matches!(
            event,
            SessionEvent::Zeroed {
                device: DEVICE,
                worked: false
            }
        )
    };
    game.session.zero(DEVICE, 0.5, 0.5);
    assert!(failed(game.next_event()), "it has no aim");

    game.hub.aim(1000);
    game.play_until(|session| session.aim(DEVICE).is_some());
    game.session.zero(DEVICE, 0.5, 0.5);
    game.session.reset_zero(DEVICE);
    game.session.save_zero(DEVICE);
    assert!(failed(game.next_event()), "this hub has no call for it");
    assert!(failed(game.next_event()), "this hub has no call for it");
    let saved = game.next_event();
    let worked = matches!(
        saved,
        SessionEvent::ZeroSaved {
            device: DEVICE,
            worked: true
        }
    );
    assert!(worked, "{saved:?}");

    game.session.save_zero([9; 6]);
    let gone = game.next_event();
    let failed = matches!(
        gone,
        SessionEvent::ZeroSaved {
            device: [9, ..],
            worked: false
        }
    );
    assert!(failed, "{gone:?}");
    assert_eq!(game.hub.state().saved, 1);
}

#[test]
fn a_request_without_a_connection_does_not_happen_later() {
    let hub = Hub::default();
    hub.state().too_old = true;
    let mut game = Game::start(hub);
    game.play_until(|session| session.desktop() == Desktop::TooOld);
    game.session.save_zero(DEVICE);
    game.hub.state().too_old = false;
    let event = game.next_event();
    let failed = matches!(event, SessionEvent::ZeroSaved { worked: false, .. });
    assert!(failed, "{event:?}");
    assert_eq!(game.session.desktop(), Desktop::Connected);
    assert_eq!(game.hub.state().saved, 0);
}

/// [`crate::client::RpcError::reason`] tells these apart by what tonic puts in the status.
#[test]
fn a_hub_that_quits_is_not_one_that_answers_with_an_error() {
    let (hub, address) = serve(Hub::default());
    let program = tokio::runtime::Runtime::new().unwrap();
    program.block_on(async {
        let client = connect(&address).await.unwrap();
        let mut events = client.subscribe_events().await.unwrap();
        let answer = client.get_device_list().await.unwrap_err();
        assert_eq!(answer.reason(), Some(FailureReason::HubTooOld));

        hub.shutdown_background();
        let cut_off = events.next().await.unwrap().unwrap_err();
        assert_eq!(
            cut_off.reason(),
            Some(FailureReason::HubNotRunning),
            "{cut_off:?}"
        );
        let unanswered = client.get_device_list().await.unwrap_err();
        assert_eq!(
            unanswered.reason(),
            Some(FailureReason::HubNotRunning),
            "{unanswered:?}"
        );
    });
}

#[test]
fn dropping_a_session_ends_its_connection() {
    let game = Game::connected(Hub::default());
    drop(game.session);
    wait_until(|| {
        let state = game.hub.state();
        state
            .events
            .as_ref()
            .is_some_and(UnboundedSender::is_closed)
    });
}

#[test]
fn dropping_a_session_does_not_wait_for_a_connection() {
    let session = Session::start(std::future::pending::<Result<Client, ClientError>>).unwrap();
    let start = Instant::now();
    drop(session);
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_shot_needs_an_aim_from_about_the_same_time() {
    for (aimed, fired, near) in [
        (100_000, 100_000, true),
        (100_000, 600_000, true),
        (600_000, 100_000, true),
        (100_000, 600_001, false),
        (u32::MAX - 9_999, 10_000, true),
        (10_000, u32::MAX - 9_999, true),
    ] {
        assert_eq!(is_near(aimed, fired), near, "{aimed} {fired}");
    }
}

#[test]
fn a_shot_is_scored_at_the_trigger_break() {
    for (latest, impact, lookback_ms, want) in [
        (Some(90_000), 100_000, 20, 80_000),
        (Some(90_000), ACCESSORY_TIMESTAMP, 20, 70_000),
        (Some(5), 1_000, 2, u32::MAX - 999),
        (None, 100_000, 0, 100_000),
    ] {
        assert_eq!(
            shot_timestamp(latest, impact, lookback_ms),
            want,
            "{latest:?} {impact}"
        );
    }
}
