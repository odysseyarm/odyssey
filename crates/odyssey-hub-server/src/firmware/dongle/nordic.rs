//! Nordic's serial DFU protocol, which a dongle's factory bootloader speaks. Setup uses it
//! to install Odyssey's update stage.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use thiserror::Error;

// Wire protocol: https://docs.nordicsemi.com/bundle/sdk_nrf5_v17.1.0/page/lib_dfu_transport_serial.html
const CREATE: u8 = 0x01;
const SET_PRN: u8 = 0x02;
const CRC: u8 = 0x03;
const EXECUTE: u8 = 0x04;
const SELECT: u8 = 0x06;
const MTU: u8 = 0x07;
const WRITE: u8 = 0x08;
const PING: u8 = 0x09;
const FIRMWARE_VERSION: u8 = 0x0b;
const RESPONSE: u8 = 0x60;
const COMMAND: u8 = 1;
const DATA: u8 = 2;
const END: u8 = 0xc0;
const ESC: u8 = 0xdb;
const INVALID_OBJECT: u8 = 0x05;
const ESC_END: u8 = 0xdc;
const ESC_ESC: u8 = 0xdd;
const FRAME_LIMIT: usize = 4096;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Package {
    pub(super) init: Vec<u8>,
    pub(super) image: Vec<u8>,
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("Cannot open dongle bootloader serial port: {0}")]
    Serial(#[from] serialport::Error),
    #[error("Dongle DFU I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error(
        "Dongle rejected DFU operation 0x{operation:02x}: result 0x{code:02x}, extended {extended:?}"
    )]
    Rejected {
        operation: u8,
        code: u8,
        extended: Option<u8>,
    },
    #[error("Invalid dongle DFU response: {0}")]
    Protocol(&'static str),
    #[error(
        "Dongle DFU checksum or byte offset does not match; reconnect in bootloader mode and retry"
    )]
    Checksum,
}

#[derive(Clone, Copy)]
pub(super) struct Query {
    pub(super) bootloader_start: u32,
    pub(super) application_origin: u32,
    pub(super) application_version: u32,
    pub(super) installed_size: u32,
}

pub(super) fn open(port: &str) -> Result<Link<Box<dyn serialport::SerialPort>>, Error> {
    let mut serial = serialport::new(port, 115_200)
        .timeout(Duration::from_millis(200))
        .open()?;
    serial.write_data_terminal_ready(true)?;
    Link::connect(serial)
}

pub(super) struct Link<I> {
    io: I,
    frame: [u8; FRAME_LIMIT],
    chunk_size: usize,
    frame_limit: usize,
}

impl<I: Read + Write> Link<I> {
    fn connect(io: I) -> Result<Self, Error> {
        let mut link = Self {
            io,
            frame: [0; FRAME_LIMIT],
            chunk_size: 0,
            frame_limit: FRAME_LIMIT,
        };
        let ping = link.command(PING, &[1], 1)?;
        if ping[0] != 1 {
            return Err(Error::Protocol("ping identity mismatch"));
        }
        link.command(SET_PRN, &[0, 0], 0)?;
        let mtu = link.command(MTU, &[], 2)?;
        let mtu = usize::from(u16::from_le_bytes([mtu[0], mtu[1]]));
        if !(4..=FRAME_LIMIT).contains(&mtu) {
            return Err(Error::Protocol("invalid MTU"));
        }
        link.frame_limit = mtu;
        link.chunk_size = ((mtu - 1) / 2)
            .checked_sub(1)
            .filter(|&size| size > 0)
            .ok_or(Error::Protocol("MTU too small"))?;
        Ok(link)
    }

    pub(super) fn query(&mut self) -> Result<Query, Error> {
        let [boot_kind, _, _, _, _, a0, a1, a2, a3, ..] =
            self.command(FIRMWARE_VERSION, &[0], 13)?;
        let [app_kind, v0, v1, v2, v3, p0, p1, p2, p3, s0, s1, s2, s3] =
            self.command(FIRMWARE_VERSION, &[1], 13)?;
        if boot_kind != 2 || !matches!(app_kind, 1 | 0xff) {
            return Err(Error::Protocol(
                "unsupported bootloader or application type",
            ));
        }
        let empty = app_kind == 0xff;
        Ok(Query {
            bootloader_start: u32::from_le_bytes([a0, a1, a2, a3]),
            application_origin: if empty {
                super::layout::STAGE_ORIGIN
            } else {
                u32::from_le_bytes([p0, p1, p2, p3])
            },
            application_version: if empty {
                0
            } else {
                u32::from_le_bytes([v0, v1, v2, v3])
            },
            installed_size: if empty {
                0
            } else {
                u32::from_le_bytes([s0, s1, s2, s3])
            },
        })
    }

    pub(super) fn flash(
        &mut self,
        package: &Package,
        progress: impl FnMut(usize, usize),
    ) -> Result<(), Error> {
        self.flash_init(package)?;
        self.flash_data(package, progress)
    }

    /// Writes the first package whose signed init packet this bootloader accepts.
    ///
    /// Nordic validates the init packet before it creates a data object, so a rejected
    /// vendor key cannot erase or write application flash.
    pub(super) fn flash_first_accepted(
        &mut self,
        packages: &[Package],
        mut progress: impl FnMut(usize, usize),
    ) -> Result<usize, Error> {
        let mut rejected = None;
        for (index, package) in packages.iter().enumerate() {
            match self.flash_init(package) {
                Ok(()) => {
                    self.flash_data(package, &mut progress)?;
                    return Ok(index);
                }
                Err(
                    error @ Error::Rejected {
                        operation: EXECUTE,
                        code: INVALID_OBJECT,
                        ..
                    },
                ) => rejected = Some(error),
                Err(error) => return Err(error),
            }
        }
        Err(rejected.unwrap_or(Error::Protocol("no signed package")))
    }

    fn flash_init(&mut self, package: &Package) -> Result<(), Error> {
        let maximum = self.select(COMMAND)?;
        if package.init.is_empty() || package.init.len() > maximum || package.image.is_empty() {
            return Err(Error::Protocol(
                "empty image or invalid signed init packet size",
            ));
        }
        self.create(COMMAND, package.init.len())?;
        let mut crc = crc32fast::Hasher::new();
        self.stream(&package.init, 0, &mut crc)?;
        self.command(EXECUTE, &[], 0)?;
        Ok(())
    }

    fn flash_data(
        &mut self,
        package: &Package,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<(), Error> {
        let maximum = self.select(DATA)?;
        let mut crc = crc32fast::Hasher::new();
        let total = package.image.len();
        progress(0, total);
        for (index, object) in package.image.chunks(maximum).enumerate() {
            let offset = index * maximum;
            self.create(DATA, object.len())?;
            self.stream(object, offset, &mut crc)?;
            // A final disconnect is not success: require the execute acknowledgement.
            self.command(EXECUTE, &[], 0)?;
            progress(offset + object.len(), total);
        }
        Ok(())
    }

    fn send(&mut self, operation: u8, payload: &[u8]) -> Result<(), Error> {
        let mut size = 0;
        for byte in std::iter::once(operation).chain(payload.iter().copied()) {
            let escaped = match byte {
                END => Some(ESC_END),
                ESC => Some(ESC_ESC),
                _ => None,
            };
            if size + 3 > self.frame_limit {
                return Err(Error::Protocol("outgoing frame exceeds MTU"));
            }
            if let Some(escaped) = escaped {
                self.frame[size] = ESC;
                self.frame[size + 1] = escaped;
                size += 2;
            } else {
                self.frame[size] = byte;
                size += 1;
            }
        }
        self.frame[size] = END;
        self.io.write_all(&self.frame[..=size])?;
        Ok(())
    }

    fn command(
        &mut self,
        operation: u8,
        payload: &[u8],
        expected: usize,
    ) -> Result<[u8; 13], Error> {
        self.send(operation, payload)?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        let mut response = [0_u8; 16];
        let mut size = 0;
        let mut escaped = false;
        loop {
            if Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "dongle DFU response timed out",
                )
                .into());
            }
            let mut byte = [0];
            match self.io.read_exact(&mut byte) {
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                result => result?,
            }
            let byte = byte[0];
            if byte == END && !escaped {
                if size == 0 {
                    continue;
                }
                break;
            }
            let decoded = if escaped {
                escaped = false;
                match byte {
                    ESC_END => END,
                    ESC_ESC => ESC,
                    _ => return Err(Error::Protocol("invalid SLIP escape")),
                }
            } else if byte == ESC {
                escaped = true;
                continue;
            } else {
                byte
            };
            if size == response.len() {
                return Err(Error::Protocol("response frame too long"));
            }
            response[size] = decoded;
            size += 1;
        }
        if size < 3 || response[0] != RESPONSE || response[1] != operation {
            return Err(Error::Protocol("unexpected response opcode"));
        }
        let code = response[2];
        if code != 1 {
            if (code == 0x0b && size != 4) || (code != 0x0b && size != 3) {
                return Err(Error::Protocol("invalid rejection length"));
            }
            if operation == FIRMWARE_VERSION && code == 2 {
                return Err(Error::Protocol(
                    "bootloader cannot report flash layout; update stopped before erase",
                ));
            }
            return Err(Error::Rejected {
                operation,
                code,
                extended: (code == 0x0b).then_some(response[3]),
            });
        }
        if size != expected + 3 || expected > 13 {
            return Err(Error::Protocol("unexpected response length"));
        }
        let mut payload = [0; 13];
        payload[..expected].copy_from_slice(&response[3..size]);
        Ok(payload)
    }

    fn select(&mut self, kind: u8) -> Result<usize, Error> {
        let response = self.command(SELECT, &[kind], 12)?;
        let maximum =
            u32::from_le_bytes([response[0], response[1], response[2], response[3]]) as usize;
        if maximum == 0 || maximum > 1024 * 1024 {
            return Err(Error::Protocol("invalid maximum object size"));
        }
        if kind == DATA && response[4..12] != [0; 8] {
            return Err(Error::Protocol(
                "new signed init did not reset firmware offset",
            ));
        }
        Ok(maximum)
    }

    fn create(&mut self, kind: u8, size: usize) -> Result<(), Error> {
        let mut request = [kind, 0, 0, 0, 0];
        let size =
            u32::try_from(size).map_err(|_overflow| Error::Protocol("object size overflow"))?;
        request[1..].copy_from_slice(&size.to_le_bytes());
        self.command(CREATE, &request, 0)?;
        Ok(())
    }

    fn stream(
        &mut self,
        bytes: &[u8],
        offset: usize,
        crc: &mut crc32fast::Hasher,
    ) -> Result<(), Error> {
        for chunk in bytes.chunks(self.chunk_size) {
            self.send(WRITE, chunk)?;
            crc.update(chunk);
        }
        let response = self.command(CRC, &[], 8)?;
        let actual_offset =
            u32::from_le_bytes([response[0], response[1], response[2], response[3]]) as usize;
        let actual_crc = u32::from_le_bytes([response[4], response[5], response[6], response[7]]);
        if actual_offset != offset + bytes.len() || actual_crc != crc.clone().finalize() {
            return Err(Error::Checksum);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
