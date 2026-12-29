//! The direct, encrypted link from the page on the website to this computer.
//!
//! A page from a secure address can't load anything from a computer on the home network, but it
//! can open a WebRTC data channel to one. The two sides normally swap their addresses and
//! certificates through a server first. Here the QR code brings the computer's part to the phone
//! and nothing has to go back:
//!
//! - The computer never looks for the phone. It answers the address that packets come from.
//! - The phone knows the computer by the fingerprint of its certificate in the QR code.
//! - The computer knows the phone by the key in the QR code, which every connection attempt has
//!   to prove it knows.

use std::io;
use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::channel::{ChannelConfig, ChannelId};
use str0m::config::{CryptoProvider, DtlsCert};
use str0m::ice::StunMessage;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, IceConnectionState, IceCreds, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::invite::{IceLogin, Invite};
use crate::message::{MAX_LINE_BYTES, MAX_PHOTO_BYTES, receive};
use crate::server::is_near;
use crate::{Event, Target};

/// Both sides open this channel without asking, so its number is fixed.
const CHANNEL: u16 = 0;
const MAX_PEERS: usize = 8;
/// A phone that hasn't connected by then is dropped.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How often to look after connections while nothing arrives.
const IDLE: Duration = Duration::from_millis(500);
/// Longer than any packet on a home network.
const MAX_PACKET_BYTES: usize = 2048;
const WAITING_PACKETS: usize = 1024;

struct Packet {
    at: Instant,
    from: SocketAddr,
    to: SocketAddrV4,
    bytes: Vec<u8>,
}

/// One phone, or one page on it.
struct Peer {
    rtc: Rtc,
    /// What the page calls itself in every connection attempt.
    name: String,
    since: Instant,
    channel: Option<ChannelId>,
    /// The photo that arrives ahead of the message it belongs to.
    photo: Vec<u8>,
}

/// What a peer said.
struct Line {
    text: String,
    photo: Vec<u8>,
}

/// Takes phones that scanned the QR code.
pub(crate) struct Link {
    crypto: CryptoProvider,
    certificate: DtlsCert,
    login: IceLogin,
    fingerprint: [u8; 32],
    sockets: Vec<(SocketAddrV4, Arc<UdpSocket>)>,
    peers: Vec<Peer>,
}

impl Link {
    pub(crate) fn new(key: [u8; 6]) -> Result<Self, String> {
        let crypto = str0m_rust_crypto::default_provider();
        crypto.clone().install_process_default();
        let certificate = crypto
            .dtls_provider
            .generate_certificate()
            .ok_or("Couldn't create a key for the connection.")?;
        let mut link = Self {
            crypto,
            certificate,
            login: Invite::login(key),
            fingerprint: [0; 32],
            sockets: Vec::new(),
            peers: Vec::new(),
        };
        let mut rtc = link.rtc(Instant::now());
        let fingerprint = rtc.direct_api().local_dtls_fingerprint().bytes.clone();
        link.fingerprint = fingerprint
            .try_into()
            .map_err(|_bytes| "The connection's key has an unknown kind of fingerprint.")?;
        Ok(link)
    }

    /// SHA-256 of the certificate this computer proves itself with.
    pub(crate) fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Answers phones on `sockets` until the receiver of `events` is dropped.
    pub(crate) async fn run(
        mut self,
        target: Target,
        mut sockets: mpsc::UnboundedReceiver<(SocketAddrV4, UdpSocket)>,
        events: mpsc::Sender<Event>,
    ) {
        let (packets, mut arrived) = mpsc::channel(WAITING_PACKETS);
        let mut readers = JoinSet::new();
        loop {
            let (lines, wake) = self.advance(&events).await;
            for (peer, line) in lines {
                let received =
                    tokio::task::spawn_blocking(move || receive(target, &line.text, &line.photo));
                let Ok((event, answer)) = received.await else {
                    continue;
                };
                if let Some(event) = event {
                    let _ = events.send(event).await;
                }
                if let Some(answer) = answer {
                    self.answer(&peer, &answer.to_line());
                }
            }
            tokio::select! {
                () = events.closed() => break,
                Some((address, socket)) = sockets.recv() => {
                    let socket = Arc::new(socket);
                    readers.spawn(read(address, Arc::clone(&socket), packets.clone()));
                    self.sockets.push((address, socket));
                }
                () = tokio::time::sleep_until(wake.into()) => {
                    let now = Instant::now();
                    for peer in &mut self.peers {
                        peer.input(Input::Timeout(now));
                    }
                }
                // One at a time: a connection has little room for packets it hasn't handled.
                Some(packet) = arrived.recv() => self.take(&packet),
            }
        }
        // Tells the phones that nobody listens any more.
        for peer in &mut self.peers {
            let _ = peer.rtc.close();
        }
        self.advance(&events).await;
    }

    fn rtc(&self, now: Instant) -> Rtc {
        let mut rtc = RtcConfig::new()
            .set_ice_lite(true)
            // The phone proves with the key that it saw the code, not with a certificate.
            .set_fingerprint_verification(false)
            .set_dtls_cert(self.certificate.clone())
            .build(now);
        for (address, _) in &self.sockets {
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

    /// Sends what is ready and returns what phones said, and when to look again at the latest.
    async fn advance(&mut self, events: &mpsc::Sender<Event>) -> (Vec<(String, Line)>, Instant) {
        let mut wake = Instant::now() + IDLE;
        let mut lines = Vec::new();
        for peer in &mut self.peers {
            loop {
                match peer.rtc.poll_output() {
                    Ok(Output::Timeout(at)) => {
                        wake = wake.min(at);
                        break;
                    }
                    Ok(Output::Transmit(packet)) => {
                        let own = |(address, _): &&(SocketAddrV4, _)| {
                            SocketAddr::V4(*address) == packet.source
                        };
                        if let Some((_, socket)) = self.sockets.iter().find(own) {
                            // A lost packet is sent again.
                            let _ = socket.send_to(&packet.contents, packet.destination).await;
                        }
                    }
                    Ok(Output::Event(event)) => {
                        if matches!(event, str0m::Event::ChannelOpen(..)) {
                            let _ = events.send(Event::Opened).await;
                        }
                        let line = peer.event(event);
                        lines.extend(line.map(|line| (peer.name.clone(), line)));
                    }
                    Err(error) => {
                        tracing::warn!("lost a phone: {error}");
                        peer.rtc.disconnect();
                        break;
                    }
                }
            }
        }
        self.peers.retain(|peer| {
            peer.rtc.is_alive()
                && (peer.channel.is_some() || peer.since.elapsed() < CONNECT_TIMEOUT)
        });
        (lines, wake)
    }

    fn take(&mut self, packet: &Packet) {
        let to = SocketAddr::V4(packet.to);
        let Ok(received) = Receive::new(Protocol::Udp, packet.from, to, &packet.bytes) else {
            return;
        };
        let input = Input::Receive(packet.at, received);
        let known = match StunMessage::parse(&packet.bytes) {
            Ok(message) if message.is_binding_request() => {
                let Some(name) = self.caller(&message) else {
                    return;
                };
                let known = self.peers.iter().position(|peer| peer.name == name);
                known.or_else(|| self.welcome(name, packet.at))
            }
            _ => self.peers.iter().position(|peer| peer.rtc.accepts(&input)),
        };
        if let Some(peer) = known.and_then(|peer| self.peers.get_mut(peer)) {
            peer.input(input);
        }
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

    /// Makes room for a phone that says hello for the first time.
    fn welcome(&mut self, name: &str, now: Instant) -> Option<usize> {
        if self.peers.len() == MAX_PEERS {
            let waiting = self.peers.iter().position(|peer| peer.channel.is_none());
            self.peers.remove(waiting.unwrap_or(0));
        }
        let rtc = self
            .connect(name, now)
            .inspect_err(|error| tracing::warn!("couldn't answer a phone: {error}"))
            .ok()?;
        self.peers.push(Peer {
            rtc,
            name: name.to_owned(),
            since: now,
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

    fn answer(&mut self, peer: &str, line: &str) {
        let Some(peer) = self.peers.iter_mut().find(|p| p.name == peer) else {
            return;
        };
        let channel = peer.channel.and_then(|id| peer.rtc.channel(id));
        if let Some(mut channel) = channel
            && let Err(error) = channel.write(false, line.as_bytes())
        {
            tracing::warn!("couldn't answer a phone: {error}");
        }
    }
}

impl Peer {
    fn input(&mut self, input: Input<'_>) {
        if let Err(error) = self.rtc.handle_input(input) {
            tracing::warn!("lost a phone: {error}");
            self.rtc.disconnect();
        }
    }

    fn event(&mut self, event: str0m::Event) -> Option<Line> {
        match event {
            str0m::Event::ChannelOpen(id, _) => self.channel = Some(id),
            str0m::Event::ChannelClose(_)
            | str0m::Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                self.rtc.disconnect();
            }
            str0m::Event::ChannelData(data) if data.binary => {
                if self.photo.len() + data.data.len() > MAX_PHOTO_BYTES {
                    tracing::warn!("a phone sent too much");
                    self.rtc.disconnect();
                } else {
                    self.photo.extend(&data.data);
                }
            }
            str0m::Event::ChannelData(data) if data.data.len() <= MAX_LINE_BYTES => {
                self.channel = Some(data.id);
                return Some(Line {
                    text: String::from_utf8_lossy(&data.data).into_owned(),
                    photo: std::mem::take(&mut self.photo),
                });
            }
            _ => {}
        }
        None
    }
}

async fn read(to: SocketAddrV4, socket: Arc<UdpSocket>, packets: mpsc::Sender<Packet>) {
    let mut buffer = [0; MAX_PACKET_BYTES];
    loop {
        match socket.recv_from(&mut buffer).await {
            Ok((length, from)) if is_near(from) => {
                let packet = Packet {
                    at: Instant::now(),
                    from,
                    to,
                    bytes: buffer[..length].to_vec(),
                };
                if packets.send(packet).await.is_err() {
                    return;
                }
            }
            Ok(_) => {}
            // Windows reports here that a phone is gone, or that a packet was too long.
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
            Err(error) => {
                tracing::debug!("couldn't read from {to}: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests;
