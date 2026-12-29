//! What the computer and its phones say to each other.
//!
//! [`Phones`] has no sockets, tasks or clock. Whoever drives it hands in the packets and the time,
//! and then takes out what there is to do: [`poll_transmit`](Phones::poll_transmit) and
//! [`poll_event`](Phones::poll_event) until both are empty, and
//! [`poll_timeout`](Phones::poll_timeout) for when to call again at the latest.

use std::collections::{HashSet, VecDeque};
use std::net::{SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use str0m::channel::{ChannelConfig, ChannelId};
use str0m::config::{CryptoProvider, DtlsCert};
use str0m::ice::StunMessage;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, IceConnectionState, IceCreds, Input, Output, Rtc, RtcConfig};

use crate::invite::{IceLogin, Invite};
use crate::message::{MAX_LINE_BYTES, MAX_PHOTO_BYTES};

/// Both sides open this channel without asking, so its number is fixed.
pub(super) const CHANNEL: u16 = 0;
pub(super) const MAX_PEERS: usize = 8;
/// A phone that hasn't connected by then is dropped.
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// A packet to send from `source`, one of the computer's own addresses. The phones cope with
/// losing it.
pub(super) struct Transmit {
    pub(super) source: SocketAddr,
    pub(super) destination: SocketAddr,
    pub(super) contents: Vec<u8>,
}

pub(super) enum Event {
    /// A phone connected.
    Opened,
    /// A phone said something. [`Phones::answer`] takes `phone` for the answer.
    Said {
        phone: String,
        text: String,
        /// The photo that arrived ahead of it.
        photo: Vec<u8>,
    },
}

/// One phone, or one page on it.
struct Peer {
    rtc: Rtc,
    /// What the page calls itself in every connection attempt.
    name: String,
    since: Instant,
    /// When its connection wants to be looked after next.
    wake: Instant,
    channel: Option<ChannelId>,
    /// The photo that arrives ahead of the message it belongs to.
    photo: Vec<u8>,
}

/// The phones that scanned the QR code.
pub(super) struct Phones {
    crypto: CryptoProvider,
    certificate: DtlsCert,
    login: IceLogin,
    /// Where this computer can be reached.
    addresses: Vec<SocketAddrV4>,
    peers: Vec<Peer>,
    /// The names of connections that were there and ended. The page takes a new name for each.
    over: HashSet<String>,
    transmits: VecDeque<Transmit>,
    events: VecDeque<Event>,
}

impl Phones {
    pub(super) fn new(key: [u8; 6]) -> Result<Self, String> {
        let crypto = str0m_rust_crypto::default_provider();
        crypto.clone().install_process_default();
        let certificate = crypto
            .dtls_provider
            .generate_certificate()
            .ok_or("Couldn't create a key for the connection.")?;
        Ok(Self {
            crypto,
            certificate,
            login: Invite::login(key),
            addresses: Vec::new(),
            peers: Vec::new(),
            over: HashSet::new(),
            transmits: VecDeque::new(),
            events: VecDeque::new(),
        })
    }

    /// SHA-256 of the certificate this computer proves itself with.
    pub(super) fn fingerprint(&self, now: Instant) -> Result<[u8; 32], String> {
        let mut rtc = self.rtc(now);
        let fingerprint = rtc.direct_api().local_dtls_fingerprint().bytes.clone();
        fingerprint
            .try_into()
            .map_err(|_bytes| "The connection's key has an unknown kind of fingerprint.".into())
    }

    /// Phones that connect from now on can also reach this computer at `address`.
    pub(super) fn add_address(&mut self, address: SocketAddrV4) {
        self.addresses.push(address);
    }

    /// Takes a packet that arrived at `now`, `to` one of the computer's addresses.
    pub(super) fn handle_packet(
        &mut self,
        now: Instant,
        from: SocketAddr,
        to: SocketAddrV4,
        packet: &[u8],
    ) {
        let Ok(received) = Receive::new(Protocol::Udp, from, SocketAddr::V4(to), packet) else {
            return;
        };
        let input = Input::Receive(now, received);
        let known = match StunMessage::parse(packet) {
            Ok(message) if message.is_binding_request() => {
                let Some(name) = self.caller(&message) else {
                    return;
                };
                let known = self.peers.iter().position(|peer| peer.name == name);
                known.or_else(|| self.welcome(name, now))
            }
            _ => self.peers.iter().position(|peer| peer.rtc.accepts(&input)),
        };
        if let Some(peer) = known.and_then(|peer| self.peers.get_mut(peer)) {
            peer.input(input);
        }
        self.settle(now);
    }

    /// Does what is due at `now`.
    pub(super) fn handle_timeout(&mut self, now: Instant) {
        for peer in &mut self.peers {
            peer.input(Input::Timeout(now));
        }
        self.settle(now);
    }

    /// Answers what `phone` said. It may be gone by now.
    pub(super) fn answer(&mut self, now: Instant, phone: &str, line: &str) {
        let Some(peer) = self.peers.iter_mut().find(|peer| peer.name == phone) else {
            return;
        };
        let channel = peer.channel.and_then(|id| peer.rtc.channel(id));
        if let Some(mut channel) = channel
            && let Err(error) = channel.write(false, line.as_bytes())
        {
            tracing::warn!("couldn't answer a phone: {error}");
        }
        self.settle(now);
    }

    /// Tells the phones that nobody listens any more.
    pub(super) fn close(&mut self, now: Instant) {
        for peer in &mut self.peers {
            peer.leave();
        }
        self.settle(now);
    }

    /// The next packet to send.
    pub(super) fn poll_transmit(&mut self) -> Option<Transmit> {
        self.transmits.pop_front()
    }

    /// What happened next.
    pub(super) fn poll_event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// When to call [`handle_timeout`](Self::handle_timeout) if nothing arrives before.
    pub(super) fn poll_timeout(&self) -> Option<Instant> {
        self.peers.iter().map(Peer::next_wake).min()
    }

    /// Collects what the connections have to send and to tell, and drops the ones that ended.
    fn settle(&mut self, now: Instant) {
        for peer in &mut self.peers {
            peer.settle(&mut self.transmits, &mut self.events);
        }
        let ended =
            |peer: &mut Peer| !peer.rtc.is_alive() || peer.give_up().is_some_and(|at| at <= now);
        for peer in self.peers.extract_if(.., ended) {
            if peer.channel.is_some() {
                self.over.insert(peer.name);
            }
        }
    }

    fn rtc(&self, now: Instant) -> Rtc {
        let mut rtc = RtcConfig::new()
            .set_ice_lite(true)
            // The phone proves with the key that it saw the code, not with a certificate.
            .set_fingerprint_verification(false)
            .set_dtls_cert(self.certificate.clone())
            .build(now);
        for address in &self.addresses {
            if let Ok(candidate) = Candidate::host(SocketAddr::V4(*address), "udp") {
                rtc.add_local_candidate(candidate);
            }
        }
        let mut api = rtc.direct_api();
        api.set_local_ice_credentials(IceCreds {
            ufrag: self.login.name.clone(),
            pass: self.login.password.clone(),
        });
        api.set_ice_controlling(false);
        rtc
    }

    /// What the page that sent this connection attempt calls itself. `None` if it doesn't know the
    /// key, such as a page that is still open from an earlier code.
    fn caller<'a>(&self, attempt: &StunMessage<'a>) -> Option<&'a str> {
        let hmac = |key: &[u8], parts: &[&[u8]]| {
            let provider = self.crypto.sha1_hmac_provider;
            provider.sha1_hmac(key, parts)
        };
        if !attempt.verify(self.login.password.as_bytes(), hmac) {
            return None;
        }
        // The user name is `computer:phone` (RFC 8445, 7.2.2).
        let (_, phone) = attempt.username()?.split_once(':')?;
        Some(phone)
    }

    /// Makes room for a phone that says hello for the first time. `None` if that connection has
    /// ended: with an answer to its pings, the phone would believe that it goes on.
    fn welcome(&mut self, name: &str, now: Instant) -> Option<usize> {
        if self.over.contains(name) {
            return None;
        }
        if self.peers.len() == MAX_PEERS {
            let waiting = self.peers.iter().position(|peer| peer.channel.is_none());
            self.peers[waiting.unwrap_or(0)].leave();
            self.settle(now);
        }
        let rtc = self
            .connect(name, now)
            .inspect_err(|error| tracing::warn!("couldn't answer a phone: {error}"))
            .ok()?;
        self.peers.push(Peer {
            rtc,
            name: name.to_owned(),
            since: now,
            wake: now,
            channel: None,
            photo: Vec::new(),
        });
        Some(self.peers.len() - 1)
    }

    fn connect(&self, name: &str, now: Instant) -> Result<Rtc, str0m::RtcError> {
        let mut rtc = self.rtc(now);
        let mut api = rtc.direct_api();
        // This side never starts a connection attempt, so it never needs the phone's password.
        api.set_remote_ice_credentials(IceCreds {
            ufrag: name.to_owned(),
            pass: "not known to this side".to_owned(),
        });
        // Required, though nothing compares it.
        let any = api.local_dtls_fingerprint().clone();
        api.set_remote_fingerprint(any);
        api.start_dtls(false)?;
        api.start_sctp(false);
        api.create_data_channel(ChannelConfig {
            negotiated: Some(CHANNEL),
            label: "odyssey".to_owned(),
            ..Default::default()
        });
        Ok(rtc)
    }
}

impl Peer {
    /// Ends the connection and tells the phone, which connects again if it still needs to.
    fn leave(&mut self) {
        if self.rtc.close().is_err() {
            self.rtc.disconnect();
        }
    }

    /// When to drop it, unless it connects before.
    fn give_up(&self) -> Option<Instant> {
        self.channel.is_none().then(|| self.since + CONNECT_TIMEOUT)
    }

    fn next_wake(&self) -> Instant {
        self.give_up()
            .map_or(self.wake, |give_up| give_up.min(self.wake))
    }

    fn settle(&mut self, transmits: &mut VecDeque<Transmit>, events: &mut VecDeque<Event>) {
        loop {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(at)) => {
                    self.wake = at;
                    return;
                }
                Ok(Output::Transmit(packet)) => transmits.push_back(Transmit {
                    source: packet.source,
                    destination: packet.destination,
                    contents: packet.contents.into(),
                }),
                Ok(Output::Event(event)) => events.extend(self.event(event)),
                Err(error) => {
                    tracing::warn!("lost a phone: {error}");
                    self.rtc.disconnect();
                    return;
                }
            }
        }
    }

    fn input(&mut self, input: Input<'_>) {
        if let Err(error) = self.rtc.handle_input(input) {
            tracing::warn!("lost a phone: {error}");
            self.rtc.disconnect();
        }
    }

    fn event(&mut self, event: str0m::Event) -> Option<Event> {
        match event {
            str0m::Event::ChannelOpen(id, _) => {
                self.channel = Some(id);
                return Some(Event::Opened);
            }
            str0m::Event::ChannelClose(_)
            | str0m::Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                self.leave();
            }
            str0m::Event::ChannelData(data) if data.binary => {
                if self.photo.len() + data.data.len() > MAX_PHOTO_BYTES {
                    tracing::warn!("a phone sent too much");
                    self.leave();
                } else {
                    self.photo.extend(&data.data);
                }
            }
            str0m::Event::ChannelData(data) if data.data.len() <= MAX_LINE_BYTES => {
                self.channel = Some(data.id);
                return Some(Event::Said {
                    phone: self.name.clone(),
                    text: String::from_utf8_lossy(&data.data).into_owned(),
                    photo: std::mem::take(&mut self.photo),
                });
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
pub(super) mod tests;
