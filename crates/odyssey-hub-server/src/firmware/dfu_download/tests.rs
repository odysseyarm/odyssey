use std::sync::Mutex;

use dfu_core::State;
use dfu_core::memory_layout::MemoryLayout;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailurePoint {
    LastDataWrite,
    LastDataStatus,
    EndWrite,
    EndStatus,
    DfuStatus,
    None,
}

struct Device {
    descriptor: FunctionalDescriptor,
    protocol: DfuProtocol<MemoryLayout>,
    failure: FailurePoint,
    error: TransferError,
    last_block: Mutex<Option<u16>>,
    expected_payload: Option<Vec<u8>>,
    payload_offset: Mutex<usize>,
    manifest_started: Mutex<bool>,
    reset_seen: AtomicBool,
    /// State an earlier download left the device in, until the host clears it.
    left_in: Mutex<Option<State>>,
}

impl Device {
    fn new(failure: FailurePoint, error: TransferError) -> Self {
        Self {
            descriptor: FunctionalDescriptor {
                can_download: true,
                can_upload: false,
                manifestation_tolerant: false,
                will_detach: true,
                detach_timeout: 0,
                transfer_size: 6,
                dfu_version: (1, 1),
            },
            protocol: DfuProtocol::Dfu,
            failure,
            error,
            last_block: Mutex::new(None),
            expected_payload: None,
            payload_offset: Mutex::new(0),
            manifest_started: Mutex::new(false),
            reset_seen: AtomicBool::new(false),
            left_in: Mutex::new(None),
        }
    }

    fn left_in(state: State) -> Self {
        Self {
            left_in: Mutex::new(Some(state)),
            ..Self::new(FailurePoint::None, TransferError::Fault)
        }
    }

    fn expecting(payload: Vec<u8>) -> Self {
        Self {
            expected_payload: Some(payload),
            ..Self::new(FailurePoint::None, TransferError::Fault)
        }
    }
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "dfu-core declares these methods `async fn`; the test device answers at once"
)]
impl DfuAsyncIo for &Device {
    type Read = usize;
    type Write = usize;
    type Reset = ();
    type Error = dfu_nusb::Error;
    type MemoryLayout = MemoryLayout;

    async fn read_control(
        &self,
        request_type: u8,
        request: u8,
        _: u16,
        buffer: &mut [u8],
    ) -> Result<usize, Self::Error> {
        let left_in = *self.left_in.lock().expect("test device lock");
        if request == DFU_GETSTATE {
            buffer[0] = u8::from(left_in.unwrap_or(State::DfuIdle));
            return Ok(1);
        }
        assert_eq!((request_type & 0x7f, request), (CLASS_INTERFACE_OUT, 3));
        if let Some(state) = left_in {
            buffer[..6].copy_from_slice(&[0, 0, 0, 0, u8::from(state), 0]);
            return Ok(6);
        }
        let block = *self.last_block.lock().expect("test device lock");
        if (block == Some(1) && self.failure == FailurePoint::LastDataStatus)
            || (block == Some(2) && self.failure == FailurePoint::EndStatus)
        {
            return Err(dfu_nusb::Error::Transfer(self.error));
        }
        let state = if let Some(expected) = &self.expected_payload {
            if block.is_none() {
                State::DfuIdle
            } else if *self.manifest_started.lock().expect("test device lock") {
                assert_eq!(
                    *self.payload_offset.lock().expect("test device lock"),
                    expected.len()
                );
                State::DfuManifest
            } else {
                State::DfuDnloadIdle
            }
        } else {
            match block {
                None => State::DfuIdle,
                Some(0 | 1) => State::DfuDnloadIdle,
                Some(2) if self.failure == FailurePoint::DfuStatus => State::DfuError,
                Some(2) => State::DfuManifest,
                _ => panic!("unexpected block {block:?}"),
            }
        };
        buffer[..6].copy_from_slice(&[0, 0, 0, 0, u8::from(state), 0]);
        Ok(6)
    }

    async fn write_control(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        buffer: &[u8],
    ) -> Result<usize, Self::Error> {
        assert_ne!(request, 0, "DETACH is invalid in DFU mode");
        if matches!(request, DFU_ABORT | DFU_CLRSTATUS) {
            let left_in = self.left_in.lock().expect("test device lock").take();
            assert_eq!(
                request == DFU_CLRSTATUS,
                left_in == Some(State::DfuError),
                "{left_in:?}"
            );
            return Ok(0);
        }
        assert_eq!((request_type, request), (CLASS_INTERFACE_OUT, DFU_DNLOAD));
        if let Some(expected) = &self.expected_payload {
            let mut offset = self.payload_offset.lock().expect("test device lock");
            let expected_block = if buffer.is_empty() {
                expected
                    .len()
                    .div_ceil(self.descriptor.transfer_size as usize)
            } else {
                *offset / self.descriptor.transfer_size as usize
            };
            let expected_block =
                u16::try_from(expected_block).expect("test payload fits DFU block numbering");
            assert_eq!(value, expected_block);
            if buffer.is_empty() {
                assert_eq!(*offset, expected.len());
                *self.manifest_started.lock().expect("test device lock") = true;
            } else {
                let end = offset
                    .checked_add(buffer.len())
                    .expect("test payload length");
                assert_eq!(expected.get(*offset..end), Some(buffer));
                *offset = end;
            }
            *self.last_block.lock().expect("test device lock") = Some(value);
            return Ok(buffer.len());
        }
        let expected = match value {
            0 => &[1, 2, 3, 4, 5, 6][..],
            1 => &[7][..],
            2 => &[],
            _ => panic!("unexpected block {value}"),
        };
        assert_eq!(buffer, expected);
        if (value == 1 && self.failure == FailurePoint::LastDataWrite)
            || (value == 2 && self.failure == FailurePoint::EndWrite)
        {
            return Err(dfu_nusb::Error::Transfer(self.error));
        }
        *self.last_block.lock().expect("test device lock") = Some(value);
        Ok(buffer.len())
    }

    async fn usb_reset(self) -> Result<(), Self::Error> {
        assert!(
            !self.descriptor.will_detach,
            "self-detaching device must not receive USB reset"
        );
        assert!(
            *self.manifest_started.lock().expect("test device lock")
                || *self.last_block.lock().expect("test device lock") == Some(2)
        );
        self.reset_seen.store(true, Ordering::Relaxed);
        Ok(())
    }

    async fn sleep(&self, _: Duration) {}

    fn protocol(&self) -> &DfuProtocol<Self::MemoryLayout> {
        &self.protocol
    }

    fn functional_descriptor(&self) -> &FunctionalDescriptor {
        &self.descriptor
    }
}

#[tokio::test]
async fn reset_errors_are_accepted_only_after_acknowledged_download_end() {
    for error in [
        TransferError::Cancelled,
        TransferError::Stall,
        TransferError::Fault,
        TransferError::Disconnected,
    ] {
        for failure in [
            FailurePoint::LastDataWrite,
            FailurePoint::LastDataStatus,
            FailurePoint::EndWrite,
            FailurePoint::EndStatus,
        ] {
            let result = download(
                ReadyDfu(&Device::new(failure, error)),
                Cursor::new([1, 2, 3, 4, 5, 6, 7]),
                7,
            )
            .await;
            if failure == FailurePoint::EndStatus {
                assert!(result.is_ok(), "{failure:?}: {error:?}");
            } else {
                assert!(
                    matches!(result, Err(dfu_nusb::Error::Transfer(got)) if got == error),
                    "{failure:?}: {error:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn manifestation_preserves_protocol_errors_and_unexpected_disconnects() {
    for (will_detach, tolerant) in [(false, false), (true, true)] {
        let mut device = Device::new(FailurePoint::EndStatus, TransferError::Fault);
        device.descriptor.will_detach = will_detach;
        device.descriptor.manifestation_tolerant = tolerant;
        assert!(matches!(
            download(ReadyDfu(&device), Cursor::new([1, 2, 3, 4, 5, 6, 7]), 7).await,
            Err(dfu_nusb::Error::Transfer(TransferError::Fault))
        ));
    }
    let device = Device::new(FailurePoint::DfuStatus, TransferError::Fault);
    assert!(matches!(
        download(ReadyDfu(&device), Cursor::new([1, 2, 3, 4, 5, 6, 7]), 7).await,
        Err(dfu_nusb::Error::Dfu(_))
    ));
    let device = Device::new(FailurePoint::EndStatus, TransferError::Unknown(42));
    assert!(matches!(
        download(ReadyDfu(&device), Cursor::new([1, 2, 3, 4, 5, 6, 7]), 7).await,
        Err(dfu_nusb::Error::Transfer(TransferError::Unknown(42)))
    ));
}

#[tokio::test]
async fn normal_manifestation_completes_without_transfer_error() {
    let device = Device::new(FailurePoint::None, TransferError::Fault);
    download(ReadyDfu(&device), Cursor::new([1, 2, 3, 4, 5, 6, 7]), 7)
        .await
        .expect("normal manifestation");
    assert_eq!(
        *device.last_block.lock().expect("test device lock"),
        Some(2)
    );
}

#[tokio::test]
async fn an_interrupted_download_can_be_started_again() {
    for state in [State::DfuDnloadIdle, State::DfuDnloadSync, State::DfuError] {
        let device = Device::left_in(state);
        assert!(
            clear_unfinished_download(&&device)
                .await
                .expect("clears the state")
        );
        download(ReadyDfu(&device), Cursor::new([1, 2, 3, 4, 5, 6, 7]), 7)
            .await
            .unwrap_or_else(|error| panic!("{state:?}: {error}"));
    }
    let idle = Device::new(FailurePoint::None, TransferError::Fault);
    assert!(
        !clear_unfinished_download(&&idle)
            .await
            .expect("reads the state")
    );
}

#[tokio::test]
async fn host_reset_follows_complete_manifestation_without_detach() {
    let mut device = Device::new(FailurePoint::None, TransferError::Fault);
    device.descriptor.will_detach = false;
    download(ReadyDfu(&device), Cursor::new([1, 2, 3, 4, 5, 6, 7]), 7)
        .await
        .expect("host-reset DFU download");
    assert!(device.reset_seen.load(Ordering::Relaxed));
}

#[tokio::test]
async fn an_image_arrives_whole_with_the_header_the_bootloader_expects() {
    let image = b"image bytes cross several DFU blocks";
    let header = dfu_header(
        Component::Lite1App,
        image.len() as u32,
        &Sha256::digest(image).into(),
    );
    for (component, header) in [(Some(Component::Lite1App), &header[..]), (None, &[])] {
        let expected = [header, image].concat();
        let device = Device::expecting(expected.clone());
        let mut progress = Vec::new();
        download_image(ReadyDfu(&device), component, image, |written, total| {
            progress.push((written, total));
        })
        .await
        .expect("DFU payload transfer");

        assert_eq!(
            *device.payload_offset.lock().expect("test device lock"),
            expected.len()
        );
        assert!(
            *device.manifest_started.lock().expect("test device lock"),
            "complete image and header must precede manifestation"
        );
        assert!(progress.is_sorted(), "{progress:?}");
        assert_eq!(progress.last(), Some(&(image.len(), image.len())));
    }
}
