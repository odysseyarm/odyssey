use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::*;
use crate::capture::files::tests::save;
use crate::capture::tests::{photo, screen};

struct Phone {
    authority: String,
    path: String,
}

impl Phone {
    /// Sends one request and returns the status code and the body.
    async fn send(&self, request: &str, headers: &str, body: &[u8]) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.authority).await.unwrap();
        let head = format!(
            "{request} HTTP/1.1\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        // The server may answer before it has read everything.
        let _ = stream.write_all(body).await;
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer).await;
        let answer = String::from_utf8_lossy(&answer).into_owned();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        if head.starts_with("HTTP/1.1 200") {
            // With `no-referrer`, some browsers send no usable origin with a photo.
            assert!(head.contains("referrer-policy: same-origin"), "{head}");
        }
        (head[9..12].parse().unwrap(), body.to_owned())
    }

    async fn get(&self, path: &str) -> (u16, String) {
        let host = format!("Host: {}\r\n", self.authority);
        self.send(&format!("GET {path}"), &host, b"").await
    }

    async fn post_photo(&self, place: &str, jpeg: &[u8]) -> (u16, String) {
        let headers = format!("Host: {0}\r\nOrigin: http://{0}\r\n", self.authority);
        let request = format!("POST {}/photo/{place}", self.path);
        self.send(&request, &headers, jpeg).await
    }
}

pub(crate) fn reach(ip: Ipv4Addr) -> Reach {
    Reach {
        addresses: watch::Sender::new(vec![ip]).subscribe(),
        drop_box: None,
        chosen: mpsc::channel(1).1,
    }
}

async fn start() -> (Phone, mpsc::Receiver<Event>) {
    let (events, mut received) = mpsc::channel(16);
    tokio::spawn(run(screen(), reach(Ipv4Addr::LOCALHOST), events));
    let Some(Event::Ready { local_urls, .. }) = received.recv().await else {
        panic!("the page is not ready");
    };
    let (authority, key) = local_urls[0]
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once('/'))
        .unwrap();
    let phone = Phone {
        authority: authority.to_owned(),
        path: format!("/{key}"),
    };
    (phone, received)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_sends_three_photos_and_the_computer_gets_a_calibration() {
    let (phone, mut events) = start().await;
    // The address that people type leads to the page's folder.
    assert_eq!(phone.get(&phone.path).await.0, 308);
    let (status, page) = phone.get(&format!("{}/", phone.path)).await;
    assert_eq!(status, 200);
    assert!(page.contains("Take three photos"));
    for (name, content) in SCRIPTS {
        let script = phone.get(&format!("{}/{name}", phone.path)).await;
        assert_eq!(script, (200, content.to_owned()));
    }
    assert!(matches!(events.recv().await, Some(Event::Opened)));

    for (place, side) in [("left", -35.0), ("middle", 0.0), ("right", 35.0)] {
        let (status, answer) = phone.post_photo(place, &photo(side)).await;
        assert_eq!(status, 200, "{answer}");
        assert!(matches!(events.recv().await, Some(Event::Photo(r)) if r.problem.is_none()));
    }
    let Some(Event::Solved(solved)) = events.recv().await else {
        panic!("no calibration");
    };
    solved.calibration().validate().unwrap();
    let (_, progress) = phone.get(&format!("{}/progress", phone.path)).await;
    let progress: serde_json::Value = serde_json::from_str(&progress).unwrap();
    assert_eq!(progress["result"]["problem"], serde_json::Value::Null);
    assert_eq!(progress["photos"][2]["lights"].as_array().unwrap().len(), 6);
}

/// Phones drop the connection when they go to sleep or the page is opened again.
#[tokio::test(flavor = "multi_thread")]
async fn a_photo_counts_even_if_the_phone_does_not_wait_for_the_answer() {
    let (phone, mut events) = start().await;
    for (place, side) in [("left", -35.0), ("middle", 0.0), ("right", 35.0)] {
        let jpeg = photo(side);
        let mut stream = TcpStream::connect(&phone.authority).await.unwrap();
        let head = format!(
            "POST {}/photo/{place} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\n\r\n",
            phone.path,
            phone.authority,
            jpeg.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&jpeg).await.unwrap();
        // Long enough to receive the photo, and too short to check it.
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(stream);
        let event = timeout(Duration::from_secs(20), events.recv()).await;
        assert!(
            matches!(event, Ok(Some(Event::Photo(report))) if report.problem.is_none()),
            "the computer didn't hear about the photo from the {place}"
        );
    }
    let event = timeout(Duration::from_secs(20), events.recv()).await;
    assert!(matches!(event, Ok(Some(Event::Solved(_)))));
}

#[tokio::test(flavor = "multi_thread")]
async fn turns_away_everything_but_its_own_page() {
    let (phone, events) = start().await;
    let own = format!("Host: {}\r\n", phone.authority);
    // Without the key.
    assert_eq!(phone.get("/").await.0, 404);
    assert_eq!(phone.get(&format!("/{}/", "0".repeat(12))).await.0, 404);
    // Under another name, as after DNS rebinding, or from another page.
    assert_eq!(phone.get(&format!("{}/other.js", phone.path)).await.0, 404);
    let page = format!("GET {}/", phone.path);
    assert_eq!(phone.send(&page, "Host: example.com\r\n", b"").await.0, 403);
    let photo = format!("POST {}/photo/left", phone.path);
    let other = format!("{own}Origin: https://example.com\r\n");
    assert_eq!(phone.send(&photo, &other, b"x").await.0, 403);
    // Not a place, or too big.
    assert_eq!(phone.post_photo("above", b"x").await.0, 400);
    let headers = format!("{own}Content-Type: image/jpeg\r\n");
    let big = vec![0; MAX_PHOTO_BYTES + 1];
    assert_eq!(phone.send(&photo, &headers, &big).await.0, 413);

    // It stops when the computer stops listening.
    drop(events);
    tokio::time::sleep(Duration::from_millis(200)).await;
    TcpStream::connect(&phone.authority).await.unwrap_err();
}

#[tokio::test]
async fn serves_only_private_networks() {
    let (events, mut received) = mpsc::channel(1);
    let public = Ipv4Addr::new(8, 8, 8, 8);
    tokio::spawn(run(screen(), reach(public), events));
    // The code still works without a network.
    let Some(Event::Ready { url, local_urls }) = received.recv().await else {
        panic!("the code is not ready");
    };
    assert_eq!(local_urls, Vec::<String>::new());
    let (page, invite) = url.split_once('#').unwrap();
    assert_eq!(page, crate::invite::PAGE_URL);
    assert_eq!(Invite::decode(invite).unwrap().addresses, []);
}

#[tokio::test]
async fn notices_a_network_that_the_computer_joins_or_leaves() {
    let addresses = watch::Sender::new(Vec::new());
    let (events, mut received) = mpsc::channel(4);
    let reach = Reach {
        addresses: addresses.subscribe(),
        drop_box: None,
        chosen: mpsc::channel(1).1,
    };
    tokio::spawn(run(screen(), reach, events));
    let mut next = async || {
        let Some(Event::Ready { url, local_urls }) = received.recv().await else {
            panic!("not ready");
        };
        let invite = Invite::decode(url.split_once('#').unwrap().1).unwrap();
        (invite, local_urls)
    };
    let (none, urls) = next().await;
    assert!(none.addresses.is_empty() && urls.is_empty());
    // A phone's hotspot, for example. A page that is open already can go on with its key.
    addresses.send_replace(vec![Ipv4Addr::LOCALHOST]);
    let (joined, urls) = next().await;
    assert_eq!(
        (joined.key, joined.fingerprint),
        (none.key, none.fingerprint)
    );
    assert_eq!((joined.addresses.len(), urls.len()), (1, 1));
    let address = joined.addresses[0];
    TcpStream::connect(address).await.unwrap();
    let other = Ipv4Addr::new(127, 0, 0, 2);
    addresses.send_replace(vec![other, Ipv4Addr::LOCALHOST]);
    let (both, _) = next().await;
    assert_eq!((both.addresses.len(), both.addresses[1]), (2, address));
    addresses.send_replace(vec![other]);
    let (left, _) = next().await;
    assert_eq!(left.addresses, both.addresses[..1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn takes_photos_that_were_copied_to_the_computer() {
    let (choose, chosen) = mpsc::channel(1);
    let (events, mut received) = mpsc::channel(16);
    let reach = Reach {
        chosen,
        // No connection is needed.
        addresses: watch::Sender::new(Vec::new()).subscribe(),
        drop_box: None,
    };
    tokio::spawn(run(screen(), reach, events));
    assert!(matches!(received.recv().await, Some(Event::Ready { .. })));

    let photos = [("a.jpg", 35.0), ("b.jpg", 0.0), ("c.jpg", -35.0)];
    let (_folder, paths) = save(&photos.map(|(name, side)| (name, photo(side))));
    let first = Chosen::Photos(paths[..1].to_vec());
    choose.send(first).await.unwrap();
    let Some(Event::Checked(first)) = received.recv().await else {
        panic!("the photo was not checked");
    };
    assert_eq!((first.photos.len(), first.unusable.len()), (1, 0));
    let others = Chosen::Photos(paths[1..].to_vec());
    choose.send(others).await.unwrap();
    let Some(Event::Checked(all)) = received.recv().await else {
        panic!("the photos were not checked");
    };
    assert_eq!(all.photos.len(), 3);
    let solved = all.solved.expect("the photos fit together");
    solved.calibration().validate().unwrap();

    let lights = all.lights.expect("there are lights to choose from");
    let markers = lights.chosen.try_into().expect("six markers");
    choose.send(Chosen::Markers(markers)).await.unwrap();
    let Some(Event::Checked(again)) = received.recv().await else {
        panic!("the markers were not taken");
    };
    assert!(again.solved.is_some());
    // Nobody needs it any more once the receiver is gone, even while the sender stays.
    drop(received);
    choose.closed().await;
}
