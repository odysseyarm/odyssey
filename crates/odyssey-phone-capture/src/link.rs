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
//!
//! [`phones`] has the rules, without any I/O. This module has the sockets and the clock.

mod phones;

use std::future::pending;
use std::io;
use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use self::phones::Phones;
use crate::message::receive;
use crate::server::is_near;
use crate::{Event, Target};

/// Longer than any packet on a home network.
const MAX_PACKET_BYTES: usize = 2048;
const WAITING_PACKETS: usize = 1024;

struct Packet {
    at: Instant,
    from: SocketAddr,
    to: SocketAddrV4,
    bytes: Vec<u8>,
}

/// Takes phones that scanned the QR code.
pub(crate) struct Link {
    phones: Phones,
    fingerprint: [u8; 32],
    target: Target,
    sockets: Vec<(SocketAddrV4, Arc<UdpSocket>)>,
    events: mpsc::Sender<Event>,
}

impl Link {
    pub(crate) fn new(
        key: [u8; 6],
        target: Target,
        events: mpsc::Sender<Event>,
    ) -> Result<Self, String> {
        let phones = Phones::new(key)?;
        Ok(Self {
            fingerprint: phones.fingerprint(Instant::now())?,
            phones,
            target,
            sockets: Vec::new(),
            events,
        })
    }

    /// SHA-256 of the certificate this computer proves itself with.
    pub(crate) fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Answers phones on `sockets` until the receiver of the events is dropped.
    pub(crate) async fn run(
        mut self,
        mut sockets: mpsc::UnboundedReceiver<(SocketAddrV4, UdpSocket)>,
    ) {
        let (packets, mut arrived) = mpsc::channel(WAITING_PACKETS);
        let mut readers = JoinSet::new();
        loop {
            self.settle().await;
            let wake = self.phones.poll_timeout();
            let timeout = async {
                match wake {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => pending().await,
                }
            };
            tokio::select! {
                () = self.events.closed() => break,
                Some((address, socket)) = sockets.recv() => {
                    let socket = Arc::new(socket);
                    readers.spawn(read(address, Arc::clone(&socket), packets.clone()));
                    self.sockets.push((address, socket));
                    self.phones.add_address(address);
                }
                () = timeout => self.phones.handle_timeout(Instant::now()),
                // One at a time: a connection has little room for packets it hasn't handled.
                Some(Packet { at, from, to, bytes }) = arrived.recv() => {
                    self.phones.handle_packet(at, from, to, &bytes);
                }
            }
        }
        self.phones.close(Instant::now());
        self.transmit().await;
    }

    /// Does everything the phones wait for.
    async fn settle(&mut self) {
        loop {
            self.transmit().await;
            match self.phones.poll_event() {
                Some(phones::Event::Opened) => {
                    let _ = self.events.send(Event::Opened).await;
                }
                Some(phones::Event::Said { phone, text, photo }) => {
                    self.receive(&phone, text, photo).await;
                }
                None => return,
            }
        }
    }

    async fn transmit(&mut self) {
        while let Some(packet) = self.phones.poll_transmit() {
            let from =
                |(address, _): &&(SocketAddrV4, _)| SocketAddr::V4(*address) == packet.source;
            if let Some((_, socket)) = self.sockets.iter().find(from) {
                // A lost packet is sent again.
                let _ = socket.send_to(&packet.contents, packet.destination).await;
            }
        }
    }

    async fn receive(&mut self, phone: &str, text: String, photo: Vec<u8>) {
        let target = self.target;
        let received = tokio::task::spawn_blocking(move || receive(target, &text, &photo));
        let Ok((event, answer)) = received.await else {
            return;
        };
        if let Some(event) = event {
            let _ = self.events.send(event).await;
        }
        if let Some(answer) = answer {
            self.phones.answer(Instant::now(), phone, &answer.to_line());
        }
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
