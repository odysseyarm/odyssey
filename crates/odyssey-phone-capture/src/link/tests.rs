use std::net::Ipv4Addr;

use super::*;
use crate::capture::tests::{SIZE_M, bent, photo, same_markers, screen, solve_three};
use crate::invite::VERSION;
use crate::message::Message;
use crate::server::tests::reach;
use crate::{Pattern, Picture, Screen, Solved};

/// A phone with the page from the website.
struct Phone {
    rtc: Rtc,
    socket: UdpSocket,
    own: SocketAddr,
    channel: ChannelId,
    open: bool,
    closed: bool,
    answers: Vec<String>,
}

impl Phone {
    /// Connects the way a browser does with the answer that the page writes for the computer.
    async fn new(invite: &Invite) -> Self {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let own = socket.local_addr().unwrap();
        str0m_rust_crypto::default_provider().install_process_default();
        let mut rtc = RtcConfig::new().build(Instant::now());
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
            socket,
            own,
            channel,
            open: false,
            closed: false,
            answers: Vec::new(),
        }
    }

    /// Runs until `done` or for `time`, and returns whether it was done.
    async fn run(&mut self, time: Duration, done: impl Fn(&Self) -> bool) -> bool {
        let end = Instant::now() + time;
        let mut buffer = [0; MAX_PACKET_BYTES];
        while Instant::now() < end {
            let wake = loop {
                match self.rtc.poll_output() {
                    Ok(Output::Timeout(at)) => break at,
                    Ok(Output::Transmit(packet)) => {
                        let _ = self
                            .socket
                            .send_to(&packet.contents, packet.destination)
                            .await;
                    }
                    Ok(Output::Event(str0m::Event::ChannelOpen(..))) => self.open = true,
                    Ok(Output::Event(str0m::Event::ChannelClose(_))) => self.closed = true,
                    Ok(Output::Event(str0m::Event::ChannelData(data))) => {
                        self.answers.push(String::from_utf8(data.data).unwrap());
                    }
                    Ok(Output::Event(_)) => {}
                    Err(_) => return done(self),
                }
            };
            if done(self) {
                return true;
            }
            let wake = wake.min(end);
            let input = match tokio::time::timeout_at(
                wake.into(),
                self.socket.recv_from(&mut buffer),
            )
            .await
            {
                Ok(Ok((length, from))) => {
                    match Receive::new(Protocol::Udp, from, self.own, &buffer[..length]) {
                        Ok(received) => Input::Receive(Instant::now(), received),
                        Err(_) => continue,
                    }
                }
                Ok(Err(_)) => continue,
                Err(_) => Input::Timeout(Instant::now()),
            };
            if self.rtc.handle_input(input).is_err() {
                return done(self);
            }
        }
        false
    }

    async fn connect(&mut self) -> bool {
        self.run(Duration::from_secs(10), |phone| phone.open).await
    }

    async fn send(&mut self, binary: bool, bytes: &[u8]) {
        for _ in 0..1000 {
            let mut channel = self.rtc.channel(self.channel).unwrap();
            if channel.write(binary, bytes).unwrap() {
                return;
            }
            self.run(Duration::from_millis(5), |_| false).await;
        }
        panic!("the link is stuck");
    }

    async fn answer(&mut self) -> String {
        let answered = |phone: &Self| !phone.answers.is_empty();
        assert!(self.run(Duration::from_secs(20), answered).await);
        self.answers.remove(0)
    }
}

async fn start(screen: Screen) -> (Invite, mpsc::Receiver<Event>) {
    let (events, mut received) = mpsc::channel(16);
    tokio::spawn(crate::run(screen, reach(Ipv4Addr::LOCALHOST), events));
    let Some(Event::Ready { url, .. }) = received.recv().await else {
        panic!("not ready");
    };
    let (_, invite) = url.split_once('#').unwrap();
    (Invite::decode(invite).unwrap(), received)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_calibration_reaches_the_computer_over_the_link() {
    let (jpeg, solved) = (photo(0.0), solve_three());
    let (invite, mut events) = start(screen()).await;
    let mut phone = Phone::new(&invite).await;
    assert!(phone.connect().await);
    assert!(matches!(events.recv().await, Some(Event::Opened)));

    let (_, report) = solved.photo.as_ref().unwrap();
    let report = report.clone();
    phone
        .send(false, Message::Photo { report }.to_line().as_bytes())
        .await;
    for piece in jpeg.chunks(16 * 1024) {
        phone.send(true, piece).await;
    }
    phone
        .send(
            false,
            Message::solved(&solved).unwrap().to_line().as_bytes(),
        )
        .await;
    let answer = phone.answer().await;
    assert_eq!(answer, format!(r#"{{"v":{VERSION},"type":"received"}}"#));
    assert!(
        matches!(events.recv().await, Some(Event::Photo(r)) if r.place == crate::Place::Middle)
    );
    let Some(Event::Solved(received)) = events.recv().await else {
        panic!("no calibration");
    };
    assert_eq!(received.size_m, SIZE_M);
    assert!(same_markers(&received, &solved));

    // A page that was opened again connects next to the first one.
    let mut again = Phone::new(&invite).await;
    assert!(again.connect().await);
    again.send(false, b"nonsense").await;
    assert!(again.answer().await.contains("invalid"));

    // The phone hears that the computer stops listening.
    drop(events);
    assert!(
        again
            .run(Duration::from_secs(5), |phone| phone.closed
                || !phone.rtc.is_alive())
            .await
    );
}

/// The shape makes the message larger than any packet, and than the pieces of a photo.
#[tokio::test(flavor = "multi_thread")]
async fn a_projected_pictures_shape_reaches_the_computer_over_the_link() {
    let solved = Solved {
        surface: Some(bent()),
        ..solve_three()
    };
    let (invite, mut events) = start(Screen {
        pattern: Pattern::with_code(screen().pattern.aspect(), Picture::Projected),
        ..screen()
    })
    .await;
    let mut phone = Phone::new(&invite).await;
    assert!(phone.connect().await);
    for piece in photo(0.0).chunks(16 * 1024) {
        phone.send(true, piece).await;
    }
    let line = Message::solved(&solved).unwrap().to_line();
    assert!(line.len() > 16 * 1024, "{} bytes", line.len());
    phone.send(false, line.as_bytes()).await;
    assert!(phone.answer().await.contains("received"));
    assert!(matches!(events.recv().await, Some(Event::Opened)));
    let Some(Event::Solved(received)) = events.recv().await else {
        panic!("no calibration");
    };
    assert_eq!(received.surface, solved.surface);
}

#[tokio::test(flavor = "multi_thread")]
async fn connects_only_phones_that_saw_the_code_and_only_to_this_computer() {
    let (invite, _events) = start(screen()).await;
    let mut wrong_key = invite.clone();
    wrong_key.key[0] ^= 1;
    let mut other_computer = invite.clone();
    other_computer.fingerprint[0] ^= 1;
    for wrong in [wrong_key, other_computer] {
        let mut phone = Phone::new(&wrong).await;
        assert!(!phone.run(Duration::from_secs(3), |phone| phone.open).await);
    }
    // More attempts than there is room for don't keep a phone out.
    for _ in 0..2 * MAX_PEERS {
        let mut phone = Phone::new(&invite).await;
        phone.run(Duration::from_millis(1), |_| false).await;
    }
    assert!(Phone::new(&invite).await.connect().await);
}

#[test]
fn reads_who_sends_a_connection_attempt() {
    let mut packet = vec![0, 1, 0, 20, 0x21, 0x12, 0xA4, 0x42];
    packet.extend([0; 12]);
    // Another attribute of three bytes comes first, with one more to fill it up.
    packet.extend([0x80, 0x22, 0, 3, b'x', b'y', b'z', 0]);
    packet.extend([0, 6, 0, 6]);
    packet.extend(b"pc:tel\0\0");
    assert_eq!(stun_sender(&packet), Some("tel"));
    for length in 0..packet.len() - 2 {
        assert_eq!(stun_sender(&packet[..length]), None);
    }
    packet[1] = 0x11;
    assert_eq!(stun_sender(&packet), None);
}
