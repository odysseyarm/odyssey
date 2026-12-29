//! Runs the phones and the computer without a network, in simulated time.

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
                Ok(Output::Event(str0m::Event::ChannelData(data))) => {
                    self.answers.push(String::from_utf8(data.data).unwrap());
                }
                Ok(Output::Event(_)) => {}
                Err(_) => return (transmits, None),
            }
        }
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

type Loses = Box<dyn FnMut(&[u8]) -> bool>;

/// A computer and the phones around it.
struct Home {
    now: Instant,
    phones: Phones,
    pages: Vec<Page>,
    /// What the computer noticed.
    events: Vec<Event>,
    /// Which packets the network loses.
    loses: Loses,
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
            loses: Box::new(|_| false),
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

    /// Delivers packets until nobody has any, and returns when somebody wants to be called again.
    fn deliver(&mut self) -> Option<Instant> {
        loop {
            let mut quiet = true;
            let mut wake = None;
            for number in 0..self.pages.len() {
                let (packets, at) = self.pages[number].poll();
                wake = [wake, at].into_iter().flatten().min();
                for packet in packets {
                    quiet = false;
                    if !(self.loses)(&packet.contents) {
                        self.phones.handle_packet(
                            self.now,
                            packet.source,
                            COMPUTER,
                            &packet.contents,
                        );
                    }
                }
            }
            while let Some(packet) = self.phones.poll_transmit() {
                quiet = false;
                assert_eq!(packet.source, SocketAddr::V4(COMPUTER));
                let to = self.pages.iter().position(|p| p.own == packet.destination);
                if !(self.loses)(&packet.contents)
                    && let Some(to) = to
                {
                    self.pages[to].receive(self.now, packet.source, &packet.contents);
                }
            }
            while let Some(event) = self.phones.poll_event() {
                self.events.push(event);
            }
            if quiet {
                return [wake, self.phones.poll_timeout()]
                    .into_iter()
                    .flatten()
                    .min();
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
        home.loses = Box::new(move |_| {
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
    home.loses = Box::new(|packet| (20..64).contains(&packet[0]));
    let start = home.now;
    let stuck = home.open(&home.invite.clone());
    assert!(home.run(LONG, |home| home.phones.peers.len() == 2));
    let since = home.now;
    assert!(home.run(LONG, |home| home.phones.peers.len() == 1));
    assert_eq!(home.now - since, CONNECT_TIMEOUT, "{:?}", since - start);
    assert!(!home.pages[stuck].open);

    // The one that is connected stays.
    home.pages.truncate(stuck);
    home.loses = Box::new(|_| false);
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
    assert!(home.run(LONG, |home| {
        home.pages[page].closed || !home.pages[page].rtc.is_alive()
    }));
    // At once, so nothing has to stay open for it.
    assert_eq!(home.now, start);
}
