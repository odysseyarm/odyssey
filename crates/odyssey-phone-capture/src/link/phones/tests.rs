//! Runs the phones and the computer without a network, in simulated time.

use proptest::prelude::*;

use super::*;
use crate::Picture;

const COMPUTER: SocketAddrV4 = SocketAddrV4::new(std::net::Ipv4Addr::new(192, 168, 1, 2), 5000);
const KEY: [u8; 6] = [1, 2, 3, 4, 5, 6];
/// Longer than anything here takes, except for what never happens.
const LONG: Duration = Duration::from_secs(60);

/// The page from the website on a phone. It connects the way a browser does with the answer that
/// the page writes for the computer.
pub(in crate::link) struct Page {
    pub(in crate::link) rtc: Rtc,
    pub(in crate::link) own: SocketAddr,
    channel: ChannelId,
    pub(in crate::link) open: bool,
    pub(in crate::link) closed: bool,
    /// Nobody answers its pings.
    unanswered: bool,
    pub(in crate::link) answers: Vec<String>,
}

impl Page {
    pub(in crate::link) fn new(invite: &Invite, own: SocketAddr, now: Instant) -> Self {
        str0m_rust_crypto::default_provider().install_process_default();
        let mut rtc = RtcConfig::new().build(now);
        rtc.add_local_candidate(Candidate::host(own, "udp").unwrap());
        for address in &invite.addresses {
            let address = SocketAddr::V4(*address);
            rtc.add_remote_candidate(Candidate::host(address, "udp").unwrap());
        }
        let connection = invite.connection();
        let mut api = rtc.direct_api();
        api.set_ice_controlling(true);
        api.set_remote_ice_credentials(IceCreds {
            ufrag: connection.name,
            pass: connection.password,
        });
        api.set_remote_fingerprint(
            format!("sha-256 {}", connection.fingerprint)
                .parse()
                .unwrap(),
        );
        api.start_dtls(true).unwrap();
        api.start_sctp(true);
        let channel = api.create_data_channel(ChannelConfig {
            negotiated: Some(CHANNEL),
            label: "odyssey".to_owned(),
            ..Default::default()
        });
        Self {
            rtc,
            own,
            channel,
            open: false,
            closed: false,
            unanswered: false,
            answers: Vec::new(),
        }
    }

    /// What it has to send, and when it wants to be called again. `None` once it is gone.
    pub(in crate::link) fn poll(&mut self) -> (Vec<Transmit>, Option<Instant>) {
        let mut transmits = Vec::new();
        loop {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(at)) => return (transmits, Some(at)),
                Ok(Output::Transmit(packet)) => transmits.push(Transmit {
                    source: packet.source,
                    destination: packet.destination,
                    contents: packet.contents.into(),
                }),
                Ok(Output::Event(str0m::Event::ChannelOpen(..))) => self.open = true,
                Ok(Output::Event(str0m::Event::ChannelClose(_))) => self.closed = true,
                // Like a browser, it is connected again when somebody answers its pings later.
                Ok(Output::Event(str0m::Event::IceConnectionStateChange(state))) => {
                    self.unanswered = state == IceConnectionState::Disconnected;
                }
                Ok(Output::Event(str0m::Event::ChannelData(data))) => {
                    self.answers.push(String::from_utf8(data.data).unwrap());
                }
                Ok(Output::Event(_)) => {}
                Err(_) => return (transmits, None),
            }
        }
    }

    /// Whether it believes that the computer is there. If not, the page connects again.
    fn is_connected(&self) -> bool {
        self.open && !self.closed && !self.unanswered && self.rtc.is_alive()
    }

    /// Returns whether it is still there.
    pub(in crate::link) fn receive(
        &mut self,
        now: Instant,
        from: SocketAddr,
        packet: &[u8],
    ) -> bool {
        let Ok(received) = Receive::new(Protocol::Udp, from, self.own, packet) else {
            return true;
        };
        self.rtc.handle_input(Input::Receive(now, received)).is_ok()
    }

    /// Returns whether there was room for it.
    pub(in crate::link) fn write(&mut self, binary: bool, bytes: &[u8]) -> bool {
        let mut channel = self.rtc.channel(self.channel).unwrap();
        channel.write(binary, bytes).unwrap()
    }
}

/// Decides what becomes of a packet: when each copy of it arrives. None means it is lost.
type Network = Box<dyn FnMut(&[u8]) -> Vec<Duration>>;

/// Loses the packets that `loses` picks and delivers the others at once.
fn losing(mut loses: impl FnMut(&[u8]) -> bool + 'static) -> Network {
    Box::new(move |packet| {
        if loses(packet) {
            vec![]
        } else {
            vec![Duration::ZERO]
        }
    })
}

/// A computer and the phones around it.
struct Home {
    now: Instant,
    phones: Phones,
    pages: Vec<Page>,
    /// What the computer noticed.
    events: Vec<Event>,
    network: Network,
    /// Packets on their way, and when they arrive.
    on_the_way: Vec<(Instant, Transmit)>,
    /// How many phones said hello and went away.
    hellos: u16,
    invite: Invite,
}

impl Home {
    fn new() -> Self {
        let now = Instant::now();
        let mut phones = Phones::new(KEY).unwrap();
        phones.add_address(COMPUTER);
        let invite = Invite {
            size_m: [1.0, 0.5],
            aspect: 2.0,
            picture: Picture::Flat,
            whole_picture: true,
            drop_box: false,
            key: KEY,
            fingerprint: phones.fingerprint(now).unwrap(),
            addresses: vec![COMPUTER],
        };
        Self {
            now,
            phones,
            pages: Vec::new(),
            events: Vec::new(),
            network: losing(|_| false),
            on_the_way: Vec::new(),
            hellos: 0,
            invite,
        }
    }

    /// Opens the page of `invite` on another phone and returns its number.
    fn open(&mut self, invite: &Invite) -> usize {
        let number = self.pages.len();
        let own = SocketAddr::from(([192, 168, 1, 100], 6000 + u16::try_from(number).unwrap()));
        self.pages.push(Page::new(invite, own, self.now));
        number
    }

    /// The first packet of another phone with the page of `invite`, which then goes away.
    fn hello(&mut self, invite: &Invite) -> Transmit {
        let own = SocketAddr::from(([192, 168, 1, 101], 6000 + self.hellos));
        self.hellos += 1;
        let mut page = Page::new(invite, own, self.now);
        loop {
            let (packets, wake) = page.poll();
            if let Some(packet) = packets.into_iter().next() {
                return packet;
            }
            page.rtc
                .handle_input(Input::Timeout(wake.unwrap().max(self.now)))
                .unwrap();
        }
    }

    /// Hands `packets` to the network.
    fn send_off(&mut self, packets: Vec<Transmit>) {
        for packet in packets {
            for delay in (self.network)(&packet.contents) {
                let copy = Transmit {
                    contents: packet.contents.clone(),
                    ..packet
                };
                self.on_the_way.push((self.now + delay, copy));
            }
        }
    }

    /// Delivers packets until none is left for now, and returns when there is more to do.
    fn deliver(&mut self) -> Option<Instant> {
        loop {
            let mut wake = self.phones.poll_timeout();
            for number in 0..self.pages.len() {
                let (packets, at) = self.pages[number].poll();
                wake = [wake, at].into_iter().flatten().min();
                self.send_off(packets);
            }
            let packets: Vec<_> = std::iter::from_fn(|| self.phones.poll_transmit()).collect();
            let own = SocketAddr::V4(COMPUTER);
            assert!(packets.iter().all(|packet| packet.source == own));
            self.send_off(packets);
            while let Some(event) = self.phones.poll_event() {
                self.events.push(event);
            }
            assert!(self.phones.peers.len() <= MAX_PEERS);

            let due = |(at, _): &mut (Instant, Transmit)| *at <= self.now;
            let arrived: Vec<_> = self.on_the_way.extract_if(.., due).collect();
            if arrived.is_empty() {
                let next = self.on_the_way.iter().map(|(at, _)| *at).min();
                return [wake, next].into_iter().flatten().min();
            }
            for (_, packet) in arrived {
                if packet.destination == own {
                    self.phones
                        .handle_packet(self.now, packet.source, COMPUTER, &packet.contents);
                } else if let Some(page) = self
                    .pages
                    .iter_mut()
                    .find(|page| page.own == packet.destination)
                {
                    page.receive(self.now, packet.source, &packet.contents);
                }
            }
        }
    }

    /// Lets time pass until `done`, for `time` at most, and returns whether it was done.
    fn run(&mut self, time: Duration, done: impl Fn(&Self) -> bool) -> bool {
        let end = self.now + time;
        loop {
            let wake = self.deliver();
            if done(self) {
                return true;
            }
            if self.now == end {
                return false;
            }
            // Somebody may want to be called again right away.
            let next = self.now + Duration::from_millis(1);
            self.now = wake.map_or(end, |wake| wake.max(next)).min(end);
            for page in &mut self.pages {
                let _ = page.rtc.handle_input(Input::Timeout(self.now));
            }
            if self.phones.poll_timeout().is_some_and(|at| at <= self.now) {
                self.phones.handle_timeout(self.now);
            }
        }
    }

    fn connect(&mut self, page: usize) -> bool {
        self.run(LONG, |home| home.pages[page].open)
    }

    fn send(&mut self, page: usize, binary: bool, bytes: &[u8]) {
        for _ in 0..10_000 {
            if self.pages[page].write(binary, bytes) {
                return;
            }
            self.run(Duration::from_millis(5), |_| false);
        }
        panic!("the link is stuck");
    }

    /// The next thing a phone said.
    fn said(&mut self) -> (String, String, Vec<u8>) {
        let said = |event: &Event| matches!(event, Event::Said { .. });
        assert!(self.run(LONG, |home| home.events.iter().any(said)));
        let at = self.events.iter().position(said).unwrap();
        match self.events.remove(at) {
            Event::Said { phone, text, photo } => (phone, text, photo),
            Event::Opened => unreachable!(),
        }
    }
}

#[test]
fn a_photo_arrives_with_its_message_and_gets_an_answer() {
    for lose_one_in in [None, Some(20), Some(6)] {
        let mut home = Home::new();
        let mut sent = 0_usize;
        home.network = losing(move |_| {
            sent += 1;
            lose_one_in.is_some_and(|n| sent.is_multiple_of(n))
        });
        let page = home.open(&home.invite.clone());
        assert!(home.connect(page), "losing {lose_one_in:?}");
        let photo: Vec<u8> = (0..100_000_u32).map(|i| (i % 251) as u8).collect();
        for piece in photo.chunks(16 * 1024) {
            home.send(page, true, piece);
        }
        home.send(page, false, b"look");
        home.send(page, false, b"and");

        let (phone, text, received) = home.said();
        assert_eq!(text, "look");
        assert!(received == photo, "losing {lose_one_in:?}");
        // The photo belongs to one message only.
        let (_, text, received) = home.said();
        assert_eq!((text.as_str(), received.len()), ("and", 0));

        home.phones.answer(home.now, &phone, "thanks");
        assert!(home.run(LONG, |home| home.pages[page].answers == ["thanks"]));
        assert!(matches!(home.events[..], [Event::Opened]));
    }
}

#[test]
fn a_page_without_the_right_key_gets_no_answer_at_all() {
    let mut home = Home::new();
    let mut invite = home.invite.clone();
    invite.key[0] ^= 1;
    let hello = home.hello(&invite);
    home.phones
        .handle_packet(home.now, hello.source, COMPUTER, &hello.contents);
    assert!(home.phones.poll_transmit().is_none());
    assert!(home.phones.poll_timeout().is_none());
    let page = home.open(&invite);
    assert!(!home.connect(page));
}

#[test]
fn a_page_connects_only_to_the_computer_from_the_code() {
    let mut home = Home::new();
    let mut invite = home.invite.clone();
    invite.fingerprint[0] ^= 1;
    let page = home.open(&invite);
    assert!(!home.connect(page));
}

#[test]
fn a_phone_that_never_finishes_connecting_is_dropped() {
    let mut home = Home::new();
    let connected = home.open(&home.invite.clone());
    assert!(home.connect(connected));

    // The second one's connection attempts arrive, and nothing of the encryption (RFC 7983).
    home.network = losing(|packet| (20..64).contains(&packet[0]));
    let start = home.now;
    let stuck = home.open(&home.invite.clone());
    assert!(home.run(LONG, |home| home.phones.peers.len() == 2));
    let since = home.now;
    assert!(home.run(LONG, |home| home.phones.peers.len() == 1));
    assert_eq!(home.now - since, CONNECT_TIMEOUT, "{:?}", since - start);
    assert!(!home.pages[stuck].open);

    // The one that is connected stays.
    home.pages.truncate(stuck);
    home.network = losing(|_| false);
    home.send(connected, false, b"still here");
    assert_eq!(home.said().1, "still here");
}

#[test]
fn a_phone_that_goes_away_is_forgotten() {
    let mut home = Home::new();
    let hello = home.hello(&home.invite.clone());
    home.phones
        .handle_packet(home.now, hello.source, COMPUTER, &hello.contents);
    assert_eq!(home.phones.peers.len(), 1);
    assert!(home.run(CONNECT_TIMEOUT, |home| home.phones.peers.is_empty()));

    let page = home.open(&home.invite.clone());
    assert!(home.connect(page));
    home.pages.clear();
    assert!(home.run(LONG, |home| home.phones.peers.is_empty()));
    // Nothing is left to do then.
    assert!(home.phones.poll_timeout().is_none());
}

#[test]
fn many_attempts_keep_out_neither_the_next_phone_nor_the_connected_one() {
    let mut home = Home::new();
    let first = home.open(&home.invite.clone());
    assert!(home.connect(first));
    for _ in 0..2 * MAX_PEERS {
        let hello = home.hello(&home.invite.clone());
        home.phones
            .handle_packet(home.now, hello.source, COMPUTER, &hello.contents);
        assert!(home.phones.peers.len() <= MAX_PEERS);
    }
    let next = home.open(&home.invite.clone());
    assert!(home.connect(next));
    home.send(first, false, b"still here");
    assert_eq!(home.said().1, "still here");
}

#[test]
fn phones_hear_that_the_computer_stops_listening() {
    let mut home = Home::new();
    let page = home.open(&home.invite.clone());
    assert!(home.connect(page));
    home.phones.close(home.now);
    let start = home.now;
    assert!(home.run(LONG, |home| !home.pages[page].is_connected()));
    // At once, so nothing has to stay open for it.
    assert_eq!(home.now, start);
}

#[test]
fn a_phone_that_is_dropped_hears_it_and_can_come_back() {
    let mut home = Home::new();
    let page = home.open(&home.invite.clone());
    assert!(home.connect(page));
    let start = home.now;
    home.phones.peers[0].leave();
    home.phones.handle_timeout(start);
    assert!(home.run(LONG, |home| !home.pages[page].is_connected()));
    assert_eq!(home.now, start);

    let again = home.open(&home.invite.clone());
    assert!(home.connect(again));
    home.send(again, false, b"here again");
    assert_eq!(home.said().1, "here again");
}

#[test]
fn a_phone_that_was_out_of_reach_notices_that_it_was_dropped() {
    let mut home = Home::new();
    let page = home.open(&home.invite.clone());
    assert!(home.connect(page));
    // The goodbye is lost too.
    home.network = losing(|_| true);
    assert!(home.run(LONG, |home| home.phones.peers.is_empty()));
    home.network = losing(|_| false);
    // With an answer to its pings, it would believe that the connection goes on.
    home.run(LONG, |_| false);
    assert!(!home.pages[page].is_connected());
    assert!(home.phones.peers.is_empty());
}

#[test]
fn the_ninth_phone_replaces_the_first_one_which_hears_it() {
    let mut home = Home::new();
    for _ in 0..=MAX_PEERS {
        let page = home.open(&home.invite.clone());
        assert!(home.connect(page));
    }
    assert!(home.run(LONG, |home| !home.pages[0].is_connected()));
    assert!(home.pages[1..].iter().all(Page::is_connected));
}

/// Anything that can happen between a computer and the phones around it.
#[derive(Clone, Debug)]
enum Happening {
    /// Another phone opens the page.
    Open,
    /// A phone sends a photo of this many bytes, and then a message.
    Say(usize, usize),
    /// A phone is gone without a word.
    Leave(usize),
    /// Something else sends a packet to the computer.
    Stray(Vec<u8>),
    Wait(u64),
    /// Nothing gets through for this many milliseconds.
    Gap(u64),
}

fn happening() -> impl Strategy<Value = Happening> {
    prop_oneof![
        2 => Just(Happening::Open),
        5 => (0..MAX_PEERS, 0..16_000_usize)
            .prop_map(|(phone, size)| Happening::Say(phone, size)),
        1 => (0..MAX_PEERS).prop_map(Happening::Leave),
        1 => prop::collection::vec(any::<u8>(), 0..200).prop_map(Happening::Stray),
        3 => (0..3000_u64).prop_map(Happening::Wait),
        1 => (0..30_000_u64).prop_map(Happening::Gap),
    ]
}

/// What becomes of the packets, one after the other and then from the start again.
fn network() -> impl Strategy<Value = Vec<Vec<Duration>>> {
    let delay = || (0..80_u64).prop_map(Duration::from_millis);
    let fate = prop_oneof![
        12 => Just(vec![Duration::ZERO]),
        2 => delay().prop_map(|delay| vec![delay]),
        1 => (delay(), delay()).prop_map(|(first, second)| vec![first, second]),
        1 => Just(vec![]),
    ];
    prop::collection::vec(fate, 1..80)
}

/// What one phone said, with the photo that belongs to each message.
#[derive(Default)]
struct Spoken {
    messages: Vec<(String, Vec<u8>)>,
    /// A photo whose message didn't fit into the link any more.
    photo: Vec<u8>,
}

/// Whatever the network does, messages arrive once and in order, and a phone whose messages don't
/// arrive notices that it lost the computer.
fn check(happenings: Vec<Happening>, fates: Vec<Vec<Duration>>) {
    let mut home = Home::new();
    let invite = home.invite.clone();
    let mut fates = fates.into_iter().cycle();
    home.network = Box::new(move |_| fates.next().unwrap());
    let mut spoken: Vec<Spoken> = Vec::new();
    for happening in happenings {
        let connected = |home: &Home, phone: usize| {
            let phones: Vec<_> = (0..home.pages.len())
                .filter(|&page| home.pages[page].is_connected())
                .collect();
            (!phones.is_empty()).then(|| phones[phone % phones.len()])
        };
        match happening {
            Happening::Open if home.pages.len() < MAX_PEERS => {
                let page = home.open(&invite);
                spoken.push(Spoken::default());
                home.run(Duration::from_secs(5), |home| home.pages[page].open);
            }
            Happening::Open => {}
            Happening::Say(phone, size) => {
                let Some(page) = connected(&home, phone) else {
                    continue;
                };
                let said = &mut spoken[page];
                let number = said.messages.len();
                let photo = vec![u8::try_from(number).unwrap(); size];
                // Like the page, it sends no pieces of an empty photo. (After an empty message,
                // str0m 0.26 gets nothing across any more. Browsers send a byte for it.)
                if !photo.is_empty() && home.pages[page].write(true, &photo) {
                    said.photo.extend(photo);
                }
                let text = format!("{page} says {number}");
                if home.pages[page].write(false, text.as_bytes()) {
                    said.messages.push((text, std::mem::take(&mut said.photo)));
                }
            }
            Happening::Leave(phone) => {
                if let Some(page) = connected(&home, phone) {
                    // Nobody is at this address any more.
                    home.pages[page].own = SocketAddr::from(([192, 168, 1, 99], 1));
                    home.pages[page].rtc.disconnect();
                }
            }
            Happening::Stray(packet) => {
                let from = SocketAddr::from(([192, 168, 1, 50], 7000));
                home.phones.handle_packet(home.now, from, COMPUTER, &packet);
            }
            Happening::Wait(time) => {
                home.run(Duration::from_millis(time), |_| false);
            }
            Happening::Gap(time) => {
                let network = std::mem::replace(&mut home.network, losing(|_| true));
                home.run(Duration::from_millis(time), |_| false);
                home.network = network;
            }
        }
    }
    home.network = losing(|_| false);
    home.run(LONG, |_| false);

    for (page, spoken) in spoken.into_iter().enumerate() {
        let prefix = format!("{page} says ");
        let heard: Vec<_> = home
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Said { text, photo, .. } if text.starts_with(&prefix) => {
                    Some((text.clone(), photo.clone()))
                }
                Event::Said { .. } | Event::Opened => None,
            })
            .collect();
        assert!(spoken.messages.starts_with(&heard), "phone {page}");
        if home.pages[page].is_connected() {
            assert_eq!(heard.len(), spoken.messages.len(), "phone {page}");
        }
    }
    home.pages.clear();
    home.run(LONG, |home| home.phones.peers.is_empty());
    assert!(home.phones.poll_timeout().is_none(), "nobody is forgotten");
}

proptest! {
    // Each case is a handful of encrypted connections.
    #![proptest_config(ProptestConfig {
        cases: ProptestConfig::default().cases / 8,
        ..ProptestConfig::default()
    })]

    #[test]
    fn whatever_the_network_does_messages_arrive_or_the_phone_notices(
        happenings in prop::collection::vec(happening(), 1..20),
        fates in network(),
    ) {
        check(happenings, fates);
    }
}
