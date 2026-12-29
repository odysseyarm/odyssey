use std::task::{Context, Poll, Waker};

use firmware_image::Component;
use odyssey_protocol::ota::{self, Code, Image, Request};

use super::{Action, Receiver, Slots, Staged};

const APP: &[u8] = b"test-appOTA5";

struct Flash {
    app: [u8; 256],
    netcore: [u8; 256],
    bootloader: [u8; 256],
    capacity: u32,
    fail_write: bool,
    fail_read: bool,
    fail_valid: bool,
    fail_commit: bool,
    committed: Option<Staged>,
    writes: std::vec::Vec<(Image, u32, std::vec::Vec<u8>)>,
    headers: std::vec::Vec<[u8; firmware_image::DFU_HEADER_LEN]>,
    headers_at_commit: Option<usize>,
}
impl Flash {
    fn new() -> Self {
        Self {
            app: [0xff; 256],
            netcore: [0xff; 256],
            bootloader: [0xff; 256],
            capacity: 256,
            fail_write: false,
            fail_read: false,
            fail_valid: false,
            fail_commit: false,
            writes: std::vec::Vec::new(),
            committed: None,
            headers: std::vec::Vec::new(),
            headers_at_commit: None,
        }
    }
    fn region(&mut self, image: Image) -> &mut [u8; 256] {
        match image {
            Image::Application => &mut self.app,
            Image::NetCore => &mut self.netcore,
            Image::Bootloader => &mut self.bootloader,
        }
    }
}
impl Slots for Flash {
    fn capacity(&self, _: Image) -> u32 {
        self.capacity
    }
    async fn write(&mut self, image: Image, offset: u32, data: &[u8]) -> Result<(), Code> {
        assert_eq!(data.as_ptr() as usize % 4, 0);
        if self.fail_write {
            return Err(Code::Flash);
        }
        self.writes.push((image, offset, data.to_vec()));
        let start = offset as usize;
        self.region(image)[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }
    async fn read(&mut self, image: Image, offset: u32, data: &mut [u8]) -> Result<(), Code> {
        if self.fail_read {
            return Err(Code::Flash);
        }
        let start = offset as usize;
        data.copy_from_slice(&self.region(image)[start..start + data.len()]);
        Ok(())
    }
    async fn valid(&mut self, _: Image, _: u32) -> Result<(), Code> {
        if self.fail_valid {
            Err(Code::Image)
        } else {
            Ok(())
        }
    }
    fn component(&self, image: Image) -> Component {
        match image {
            Image::Application => Component::Lite1App,
            Image::NetCore => Component::Lite1NetCore,
            Image::Bootloader => Component::Lite1SecureBootloader,
        }
    }
    async fn write_header(
        &mut self,
        _: Image,
        header: &[u8; firmware_image::DFU_HEADER_LEN],
    ) -> Result<(), Code> {
        self.headers.push(*header);
        Ok(())
    }
    async fn commit(&mut self, staged: Staged) -> Result<(), Code> {
        if self.fail_commit {
            return Err(Code::Flash);
        }
        self.headers_at_commit = Some(self.headers.len());
        self.committed = Some(staged);
        Ok(())
    }
}
fn run<F: core::future::Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("test future must be ready"),
    }
}
fn request(
    receiver: &mut Receiver,
    flash: &mut Flash,
    request: Request<'_>,
) -> Result<Action, Code> {
    let mut frame = [0; ota::MAX_FRAME];
    let used = request.encode(&mut frame).expect("request fits frame");
    run(receiver.handle(flash, &frame[..used]))
}
#[test]
fn receipts_cover_partial_words_and_execute_guards_commit() {
    use ota::nrf_dfu;
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    request(
        &mut receiver,
        &mut flash,
        Request::Begin {
            image: Image::Application,
            size: APP.len() as u32,
            crc32: ota::crc32(APP),
        },
    )
    .unwrap();
    assert_eq!(
        receiver.nrf_dfu_control(&nrf_dfu::set_prn(2)),
        nrf_dfu::response(2, 1)
    );
    for (offset, object) in [(0, &APP[..8]), (8, &APP[8..])] {
        assert_eq!(
            receiver.nrf_dfu_control(&nrf_dfu::select()),
            nrf_dfu::selected(offset as u32, ota::crc32(&APP[..offset]))
        );
        assert_eq!(
            receiver.nrf_dfu_control(&nrf_dfu::create(object.len() as u32)),
            nrf_dfu::response(1, 1)
        );
        assert_eq!(run(receiver.nrf_dfu_packet(&mut flash, &object[..1])), None);
        assert_eq!(
            run(receiver.nrf_dfu_packet(&mut flash, &object[1..3])),
            Some(nrf_dfu::checksum(
                (offset + 3) as u32,
                ota::crc32(&APP[..offset + 3])
            ))
        );
        assert_eq!(run(receiver.nrf_dfu_packet(&mut flash, &object[3..])), None);
        let end = offset + object.len();
        assert_eq!(
            receiver.nrf_dfu_control(&nrf_dfu::CHECKSUM),
            nrf_dfu::checksum(end as u32, ota::crc32(&APP[..end]))
        );
        assert_eq!(
            request(&mut receiver, &mut flash, Request::Commit),
            Err(Code::Busy)
        );
        assert_eq!(
            receiver.nrf_dfu_control(&nrf_dfu::EXECUTE),
            nrf_dfu::response(4, 1)
        );
    }
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Ok(Action::Reset)
    );
    assert_eq!(&flash.app[..APP.len()], APP);
}

#[test]
fn packet_overrun_cannot_be_executed_or_committed() {
    use ota::nrf_dfu;
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    request(
        &mut receiver,
        &mut flash,
        Request::Begin {
            image: Image::Application,
            size: APP.len() as u32,
            crc32: ota::crc32(APP),
        },
    )
    .unwrap();
    receiver.nrf_dfu_control(&nrf_dfu::set_prn(2));
    receiver.nrf_dfu_control(&nrf_dfu::create(8));
    assert_eq!(run(receiver.nrf_dfu_packet(&mut flash, APP)), None);
    assert_eq!(receiver.status(1, 1).error, Code::Size);
    assert_eq!(
        run(receiver.nrf_dfu_packet(&mut flash, APP)),
        Some(nrf_dfu::response(nrf_dfu::CHECKSUM[0], 10))
    );
    assert_ne!(
        receiver.nrf_dfu_control(&nrf_dfu::EXECUTE)[2],
        nrf_dfu::SUCCESS
    );
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::State)
    );
    assert!(flash.writes.is_empty());
}

fn transfer(
    receiver: &mut Receiver,
    flash: &mut Flash,
    image: Image,
    bytes: &[u8],
) -> Result<Action, Code> {
    request(
        receiver,
        flash,
        Request::Begin {
            image,
            size: bytes.len() as u32,
            crc32: ota::crc32(bytes),
        },
    )?;
    request(
        receiver,
        flash,
        Request::Data {
            offset: 0,
            data: bytes,
        },
    )
}

#[test]
fn begin_checks_aligned_capacity_and_size_overflow() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    let begin = |size| Request::Begin {
        image: Image::Application,
        size,
        crc32: 0,
    };
    flash.capacity = 15;
    assert_eq!(
        request(&mut receiver, &mut flash, begin(9)),
        Err(Code::Size)
    );
    flash.capacity = 16;
    assert_eq!(
        request(&mut receiver, &mut flash, begin(9)),
        Ok(Action::Continue)
    );
    receiver.abort();
    assert_eq!(
        request(&mut receiver, &mut flash, begin(u32::MAX)),
        Err(Code::Size)
    );
    assert_eq!(flash.writes.len(), 0);
}
#[test]
fn stages_both_images_then_commits_once() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    let netcore = [1, 2, 3, 4, 5, 6, 7, 8];
    assert_eq!(
        transfer(&mut receiver, &mut flash, Image::NetCore, &netcore),
        Ok(Action::Continue)
    );
    assert_eq!(
        transfer(&mut receiver, &mut flash, Image::Application, APP),
        Ok(Action::Continue)
    );
    assert_eq!(receiver.status(1, 3).staged, 3);
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Ok(Action::Reset)
    );
    assert_eq!(
        flash.committed,
        Some(Staged {
            app: Some(12),
            netcore: Some(8),
            bootloader: None
        })
    );
    assert_eq!(&flash.app[12..16], b"HOST");
}

#[test]
fn checksum_flash_and_vector_faults_discard_every_staged_image() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    let bytes = [1, 2, 3, 4, 5, 6, 7, 8];
    transfer(&mut receiver, &mut flash, Image::NetCore, &bytes).unwrap();
    request(
        &mut receiver,
        &mut flash,
        Request::Begin {
            image: Image::Application,
            size: 8,
            crc32: 0,
        },
    )
    .unwrap();
    assert_eq!(
        request(
            &mut receiver,
            &mut flash,
            Request::Data {
                offset: 0,
                data: &bytes
            }
        ),
        Err(Code::Checksum)
    );
    assert_eq!(receiver.status(1, 3).staged, 0);
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::State)
    );
    flash.fail_write = true;
    assert_eq!(
        transfer(&mut receiver, &mut flash, Image::Application, &bytes),
        Err(Code::Flash)
    );
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::State)
    );
    flash.fail_write = false;
    flash.fail_valid = true;
    assert_eq!(
        transfer(&mut receiver, &mut flash, Image::Application, APP),
        Err(Code::Image)
    );
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::State)
    );
    assert_eq!(flash.committed, None);
}

#[test]
fn truncation_order_and_overflow_never_activate() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    assert_eq!(
        run(receiver.handle(&mut flash, &[1, 0])),
        Err(Code::InvalidFrame)
    );
    assert_eq!(
        request(
            &mut receiver,
            &mut flash,
            Request::Data {
                offset: 0,
                data: &[0; 8]
            }
        ),
        Err(Code::State)
    );
    request(
        &mut receiver,
        &mut flash,
        Request::Begin {
            image: Image::Application,
            size: 8,
            crc32: ota::crc32(&[0; 8]),
        },
    )
    .unwrap();
    assert_eq!(
        request(
            &mut receiver,
            &mut flash,
            Request::Data {
                offset: 0,
                data: &[0; 9]
            }
        ),
        Err(Code::Size)
    );
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::Busy)
    );
    assert_eq!(flash.committed, None);
}

#[test]
fn abort_and_disconnect_clear_partial_and_staged_state() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    request(
        &mut receiver,
        &mut flash,
        Request::Begin {
            image: Image::Application,
            size: 8,
            crc32: 0,
        },
    )
    .unwrap();
    receiver.abort();
    assert_eq!(receiver.status(0, 3).receiving, None);
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::State)
    );
    transfer(&mut receiver, &mut flash, Image::Application, APP).unwrap();
    request(&mut receiver, &mut flash, Request::Abort).unwrap();
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::State)
    );
    assert_eq!(flash.committed, None);
}

#[test]
fn nonword_tail_gets_aligned_padding_but_checksum_uses_image_bytes() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    let bytes = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    transfer(&mut receiver, &mut flash, Image::NetCore, &bytes).unwrap();
    assert_eq!(
        flash.writes[0].2,
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 0xff, 0xff, 0xff]
    );
    assert_eq!(ota::crc32(&flash.netcore[..9]), ota::crc32(&bytes));
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Ok(Action::Reset)
    );
}

#[test]
fn rejects_applications_without_an_aligned_trial_word() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    for app in [b"old firmware".as_slice(), b"bad alignmentOTA5"] {
        assert_eq!(
            transfer(&mut receiver, &mut flash, Image::Application, app),
            Err(Code::Image)
        );
        assert_eq!(receiver.status(1, 3).staged, 0);
    }
}

#[test]
fn unreadable_trial_tag_prevents_activation() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    transfer(&mut receiver, &mut flash, Image::Application, APP).unwrap();
    flash.fail_read = true;
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::Flash)
    );
    assert!(flash.committed.is_none());
}

#[test]
fn commit_writes_header_from_component_size_and_readback_sha256_before_activation() {
    let mut bytes = [0x2a; 76];
    bytes[72..].copy_from_slice(b"OTA5");
    let mut hash = firmware_image::Sha256::new();
    hash.update(&bytes);
    let digest = hash.finalize();
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    transfer(&mut receiver, &mut flash, Image::Application, &bytes).unwrap();
    assert!(flash.headers.is_empty());
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Ok(Action::Reset)
    );
    assert_eq!(
        flash.headers,
        [firmware_image::dfu_header(Component::Lite1App, 76, &digest)]
    );
    assert_eq!(flash.headers_at_commit, Some(1));
}

#[test]
fn crc_failure_writes_no_header() {
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    request(
        &mut receiver,
        &mut flash,
        Request::Begin {
            image: Image::Application,
            size: 8,
            crc32: 0,
        },
    )
    .unwrap();
    assert_eq!(
        request(
            &mut receiver,
            &mut flash,
            Request::Data {
                offset: 0,
                data: &[7; 8]
            }
        ),
        Err(Code::Checksum)
    );
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Err(Code::State)
    );
    assert!(flash.headers.is_empty());
    assert_eq!(flash.committed, None);
}

#[test]
fn bootloader_stages_with_app_but_excludes_netcore() {
    let bytes = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut receiver = Receiver::new();
    let mut flash = Flash::new();
    transfer(&mut receiver, &mut flash, Image::Bootloader, &bytes).unwrap();
    transfer(&mut receiver, &mut flash, Image::Application, APP).unwrap();
    assert_eq!(receiver.status(1, 7).staged, 0b101);
    let begin = |image| Request::Begin {
        image,
        size: 8,
        crc32: 0,
    };
    assert_eq!(
        request(&mut receiver, &mut flash, begin(Image::NetCore)),
        Err(Code::Busy)
    );
    assert_eq!(
        request(&mut receiver, &mut flash, Request::Commit),
        Ok(Action::Reset)
    );
    assert_eq!(
        flash.committed,
        Some(Staged {
            app: Some(12),
            netcore: None,
            bootloader: Some(8)
        })
    );
    assert_eq!(flash.headers.len(), 2);

    let mut receiver = Receiver::new();
    transfer(&mut receiver, &mut flash, Image::NetCore, &bytes).unwrap();
    assert_eq!(
        request(&mut receiver, &mut flash, begin(Image::Bootloader)),
        Err(Code::Busy)
    );
}
