use std::net::Ipv4Addr;

use super::phones::tests::Page;
use super::*;
use crate::capture::tests::{SIZE_M, bent, photo, same_markers, screen, solve_three};
use crate::invite::{Invite, VERSION};
use crate::message::Message;
use crate::server::tests::reach;
use crate::{Pattern, Picture, Screen, Solved};

/// A phone on a real network connection.
struct Phone {
    page: Page,
    socket: UdpSocket,
}

impl Phone {
    async fn new(invite: &Invite) -> Self {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let own = socket.local_addr().unwrap();
        Self {
            page: Page::new(invite, own, Instant::now()),
            socket,
        }
    }

    /// Runs until `done` or for `time`, and returns whether it was done.
    async fn run(&mut self, time: Duration, done: impl Fn(&Page) -> bool) -> bool {
        let end = Instant::now() + time;
        let mut buffer = [0; MAX_PACKET_BYTES];
        while Instant::now() < end {
            let (packets, wake) = self.page.poll();
            for packet in packets {
                let _ = self
                    .socket
                    .send_to(&packet.contents, packet.destination)
                    .await;
            }
            let Some(wake) = wake else {
                return done(&self.page);
            };
            if done(&self.page) {
                return true;
            }
            let received = self.socket.recv_from(&mut buffer);
            let alive = match tokio::time::timeout_at(wake.min(end).into(), received).await {
                Ok(Ok((length, from))) => {
                    self.page.receive(Instant::now(), from, &buffer[..length])
                }
                Ok(Err(_)) => true,
                Err(_) => {
                    let input = str0m::Input::Timeout(Instant::now());
                    self.page.rtc.handle_input(input).is_ok()
                }
            };
            if !alive {
                return done(&self.page);
            }
        }
        false
    }

    async fn connect(&mut self) -> bool {
        self.run(Duration::from_secs(10), |page| page.open).await
    }

    async fn send(&mut self, binary: bool, bytes: &[u8]) {
        for _ in 0..1000 {
            if self.page.write(binary, bytes) {
                return;
            }
            self.run(Duration::from_millis(5), |_| false).await;
        }
        panic!("the link is stuck");
    }

    async fn answer(&mut self) -> String {
        let answered = |page: &Page| !page.answers.is_empty();
        assert!(self.run(Duration::from_secs(20), answered).await);
        self.page.answers.remove(0)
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
            .run(Duration::from_secs(5), |page| page.closed
                || !page.rtc.is_alive())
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
