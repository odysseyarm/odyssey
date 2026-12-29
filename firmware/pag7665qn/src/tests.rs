use core::cell::Cell;
use core::task::{Context, Poll, Waker};

use super::*;

struct ReadyDelay {
    polls: usize,
}

impl DelayNs for ReadyDelay {
    async fn delay_ns(&mut self, _: u32) {
        self.polls += 1;
    }
}

struct Sensor {
    active: u8,
    refuse_image: bool,
    refuse_object: bool,
    refuse_lock: bool,
    fail_image_read: bool,
    locked: bool,
    frame_ready: bool,
    object_count: u8,
    second_report_poll: usize,
    status_polls: usize,
    object_reads: usize,
    exposure: u8,
}

impl Interface for Sensor {
    type Error = ();

    async fn write(&mut self, address: u8, data: &[u8]) -> Result<(), ()> {
        match address {
            regs::OP_MODE_HOST => {
                if !(data[0] == Mode::Image as u8 && self.refuse_image)
                    && !(data[0] == Mode::Object as u8 && self.refuse_object)
                {
                    self.active = data[0];
                }
            }
            regs::REPORT_BUF_SEL => self.locked = data[0] != 0 && !self.refuse_lock,
            regs::INTO_STATUS => self.frame_ready = data[0] & 2 != 0,
            regs::SENSOR_EXPO => self.exposure = data[0],
            _ => {}
        }
        Ok(())
    }

    async fn read(&mut self, address: u8, data: &mut [u8]) -> Result<(), ()> {
        match address {
            regs::OP_MODE_ACTIVE => data[0] = self.active,
            regs::REPORT_BUF_SEL => data[0] = u8::from(self.locked),
            regs::INTO_STATUS if self.object_count != 0 => {
                self.status_polls += 1;
                data[0] = if self.status_polls == 1 || self.status_polls >= self.second_report_poll
                {
                    2
                } else {
                    0
                };
            }
            regs::INTO_STATUS => data[0] = if self.frame_ready { 2 } else { 0 },
            regs::RPT_SRAM_DATA if self.fail_image_read => return Err(()),
            regs::OBJ_COUNT => {
                data[0] = if self.object_reads == 0 {
                    self.object_count
                } else {
                    0
                };
            }
            regs::OBJ_DATA_START => {
                self.object_reads += 1;
                data.fill(self.object_reads as u8);
            }
            _ => data.fill(0),
        }
        Ok(())
    }
}

fn sensor(active: Mode) -> Pag7665Qn<Sensor, ReadyDelay, Mode> {
    Pag7665Qn {
        bus: Sensor {
            active: active as u8,
            refuse_image: false,
            refuse_object: false,
            refuse_lock: false,
            fail_image_read: false,
            locked: false,
            frame_ready: true,
            object_count: 0,
            second_report_poll: 2,
            status_polls: 0,
            object_reads: 0,
            exposure: 0,
        },
        timer: ReadyDelay { polls: 0 },
        mode: active,
        bank: 0,
    }
}

fn ready<F: Future>(future: F) -> F::Output {
    let mut future = core::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("mock sensor unexpectedly suspended"),
    }
}

/// A sensor that reports power-on ready at some time after its CPU was enabled.
struct StartingSensor<'a> {
    now_ms: &'a Cell<u32>,
    enabled_at_ms: Option<u32>,
    start_ms: u32,
}

impl Interface for StartingSensor<'_> {
    type Error = ();

    async fn write(&mut self, address: u8, _: &[u8]) -> Result<(), ()> {
        if address == regs::CPU_RESET_ENL {
            self.enabled_at_ms = Some(self.now_ms.get());
        }
        Ok(())
    }

    async fn read(&mut self, address: u8, data: &mut [u8]) -> Result<(), ()> {
        match address {
            regs::PART_ID_LO => data.copy_from_slice(&[0x60, 0x76]),
            regs::INTO_STATUS => {
                let ready = self
                    .enabled_at_ms
                    .is_some_and(|start| self.now_ms.get() - start >= self.start_ms);
                data[0] = u8::from(ready);
            }
            _ => data.fill(0),
        }
        Ok(())
    }
}

struct Clock<'a>(&'a Cell<u32>);

impl DelayNs for Clock<'_> {
    async fn delay_ns(&mut self, ns: u32) {
        self.0.set(self.0.get() + ns / 1_000_000);
    }
}

#[test]
fn a_sensor_that_starts_slowly_is_waited_for() {
    // The time from the enabled CPU to the end of the wait, for each start time.
    for (start_ms, waited_ms) in [(100, Some(250)), (300, Some(300)), (501, None)] {
        let now_ms = Cell::new(0);
        let mut bus = StartingSensor {
            now_ms: &now_ms,
            enabled_at_ms: None,
            start_ms,
        };
        let result = ready(initialize(&mut bus, &mut Clock(&now_ms), Mode::Idle));
        let waited = now_ms.get() - bus.enabled_at_ms.unwrap();
        match waited_ms {
            Some(expected) => {
                result.unwrap();
                assert_eq!(waited, expected);
            }
            None => {
                assert!(matches!(result, Err(InitError::FailedBootLoader)));
                assert_eq!(waited, 500);
            }
        }
    }
}

#[test]
fn every_exposure_leaves_frame_subtraction_off() {
    let mut driver = sensor(Mode::Idle);
    for (time, register) in [(0, 0x80), (4_000, 0x80 | 40), (12_700, 0xff)] {
        ready(driver.set_sensor_exposure_us(time)).unwrap();
        assert_eq!(driver.bus.exposure, register, "{time} us");
    }
}

#[test]
fn failed_image_transition_restores_object_from_actual_idle() {
    let mut driver = sensor(Mode::Object);
    driver.bus.refuse_image = true;
    assert!(matches!(
        ready(driver.switch_mode_mut(Mode::Image)),
        Err(Error::Timeout)
    ));
    assert_eq!(driver.timer.polls, HANDSHAKE_POLLS);
    assert_eq!(driver.bus.active, Mode::Idle as u8);
    ready(driver.restore_object_mode()).unwrap();
    assert_eq!(driver.bus.active, Mode::Object as u8);
    assert!(!driver.bus.locked);
}

#[test]
fn restoration_does_not_trust_stale_object_cache() {
    let mut driver = sensor(Mode::Object);
    driver.bus.active = Mode::Image as u8;
    driver.bus.locked = true;
    ready(driver.restore_object_mode()).unwrap();
    assert_eq!(driver.bus.active, Mode::Object as u8);
    assert!(!driver.bus.locked);
    assert!(!driver.bus.frame_ready);
}

#[test]
fn failed_image_read_releases_report_buffer() {
    let mut driver = sensor(Mode::Image);
    driver.bus.fail_image_read = true;
    let mut image = [0; 320 * 240];
    assert!(matches!(
        ready(driver.try_get_image::<Infallible>(&mut image)),
        Err(Error::InterfaceError(()))
    ));
    assert!(!driver.bus.locked);
    assert!(!driver.bus.frame_ready);
}

#[test]
fn report_lock_failure_is_bounded_and_clears_ready() {
    let mut driver = sensor(Mode::Image);
    driver.bus.refuse_lock = true;
    let mut image = [0; 320 * 240];
    assert!(matches!(
        ready(driver.try_get_image::<Infallible>(&mut image)),
        Err(Error::Timeout)
    ));
    assert_eq!(driver.timer.polls, HANDSHAKE_POLLS);
    assert!(!driver.bus.locked);
    assert!(!driver.bus.frame_ready);
}

#[test]
fn object_reports_read_only_detected_slots() {
    for count in [1_u8, 8, 9, 16] {
        let mut driver = sensor(Mode::Object);
        driver.bus.object_count = count;
        let mut objects = [types::Object::DEFAULT; 16];
        let bytes = bytes_of_mut(&mut objects);
        bytes.fill(0xaa);
        assert_eq!(
            ready(driver.try_get_objects::<Infallible>(&mut objects)).unwrap(),
            Some(count)
        );
        let bytes = bytemuck::bytes_of(&objects);
        let first_end = usize::from(count.min(8)) * 8;
        let end = usize::from(count) * 8;
        assert!(bytes[..first_end].iter().all(|&byte| byte == 1), "{count}");
        assert!(
            bytes[first_end..end].iter().all(|&byte| byte == 2),
            "{count}"
        );
        assert!(bytes[end..].iter().all(|&byte| byte == 0xaa), "{count}");
    }
}

#[test]
fn final_handshake_poll_accepts_second_object_report() {
    let mut driver = sensor(Mode::Object);
    driver.bus.object_count = 16;
    driver.bus.second_report_poll = HANDSHAKE_POLLS;
    let mut objects = [types::Object::DEFAULT; 16];
    assert_eq!(
        ready(driver.try_get_objects::<Infallible>(&mut objects)).unwrap(),
        Some(16)
    );
    assert_eq!(objects[0].avg(), 1);
    assert_eq!(objects[8].avg(), 2);
    assert_eq!(driver.bus.status_polls, HANDSHAKE_POLLS);
}

#[test]
fn missing_second_object_report_times_out() {
    let mut driver = sensor(Mode::Object);
    driver.bus.object_count = 16;
    driver.bus.second_report_poll = HANDSHAKE_POLLS + 1;
    let mut objects = [types::Object::DEFAULT; 16];
    assert!(matches!(
        ready(driver.try_get_objects::<Infallible>(&mut objects)),
        Err(Error::Timeout)
    ));
    assert_eq!(driver.bus.status_polls, HANDSHAKE_POLLS);
    assert!(!driver.bus.frame_ready);
}
