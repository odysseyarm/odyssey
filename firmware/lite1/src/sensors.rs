//! Object mode sensor traits implemented for the lite1 vision sensor and its interchangeable
//! IMUs.

use atslite_common::icm_fifo::{ACCEL_LSB_PER_G, GYRO_LSB_PER_DPS, IcmError, IcmFifo, IcmSample};
use atslite_common::settings::PagSettings;
use defmt::Format;
use embassy_nrf::gpio::Input;
use embassy_time::Delay;
use embedded_hal_bus::spi::ExclusiveDevice;
use odyssey_protocol::pag7665::Exposure;
use pag7665qn::mode::{self, ModeT};
use pag7665qn::spi::Pag7665QnSpi;
use pag7665qn::types::CircleParams;
use pag7665qn::{InitError, Interface, Pag7665Qn, regs};

use crate::object_mode::{ImuData, ImuInterrupt, ImuSensor, PagInterrupt, PagSensor};

/// The PAG7665QN's own SPIM bus.
pub type PagSpi = ExclusiveDevice<
    embassy_nrf::spim::Spim<'static, embassy_nrf::mode::Async>,
    embassy_nrf::gpio::Output<'static>,
    Delay,
>;

type PagDriver<M> = Pag7665Qn<Pag7665QnSpi<PagSpi>, Delay, M>;

/// Sensor failure, kept field-less so defmt can print it.
#[derive(Debug, Format)]
pub enum SensorError {
    Spi,
    /// The camera did not start.
    NoCamera,
    Icm(IcmError),
    Lsm(crate::lsm::LsmError),
}

/// Why the camera did not start.
#[derive(Clone, Copy, Debug, Format)]
pub enum CameraError {
    /// It did not answer with its part ID.
    NoPartId,
    /// It answered, but never reported that it is ready.
    NotReady,
    Spi,
    /// It refused the saved settings.
    Settings,
}

impl<E> From<InitError<E>> for CameraError {
    fn from(error: InitError<E>) -> Self {
        match error {
            InitError::FailedPartIdCheck => Self::NoPartId,
            InitError::FailedBootLoader => Self::NotReady,
            InitError::InterfaceError(_) => Self::Spi,
        }
    }
}

impl<I, O, M> From<pag7665qn::Error<I, O, M>> for CameraError {
    fn from(_: pag7665qn::Error<I, O, M>) -> Self {
        Self::Settings
    }
}

/// The PAG7665QN as an object_mode [`PagSensor`].
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct Pag7665QnSensor {
    /// `None` after a failed start. Every access then fails, and object mode serves USB, BLE and
    /// the IMU without the camera.
    driver: Option<PagDriver<mode::Mode>>,
    image_roi: Option<u8>,
}

impl Pag7665QnSensor {
    /// The place of a camera that did not start.
    pub const ABSENT: Self = Self {
        driver: None,
        image_roi: None,
    };

    /// Starts the camera with the saved `settings`. It must be out of reset.
    pub async fn start(
        spi: PagSpi,
        int_o: Input<'static, embassy_nrf::mode::Async>,
        settings: &PagSettings,
    ) -> Result<(Self, Pag7665QnInterrupt), CameraError> {
        let (mut driver, interrupt) = Pag7665Qn::init_spi(spi, Delay, int_o, mode::Idle).await?;
        driver.set_sensor_fps(settings.frame_rate).await?;
        driver.set_sensor_gain(settings.gain).await?;
        let exposure_us = Exposure::from_register(settings.exposure).micros();
        driver.set_sensor_exposure_us(exposure_us).await?;
        driver.set_area_lower_bound(settings.area_min).await?;
        driver.set_area_upper_bound(settings.area_max).await?;
        driver.set_light_threshold(settings.light_threshold).await?;
        driver
            .set_circle_params(CircleParams {
                r_lower_bound: settings.circle_r_min,
                r_upper_bound: settings.circle_r_max,
                k_lower_bound: settings.circle_k_min,
                k_upper_bound: settings.circle_k_max,
            })
            .await?;
        defmt::info!(
            "PAG7665QN settings applied: fps={}, gain={}, exposure={}us, area={}-{}, light_thrd={}",
            settings.frame_rate,
            settings.gain,
            exposure_us,
            settings.area_min,
            settings.area_max,
            settings.light_threshold
        );
        let sensor = Self {
            driver: Some(driver.as_dynamic_mode()),
            image_roi: None,
        };
        let interrupt = Pag7665QnInterrupt {
            int_o: Some(interrupt.int_o),
        };
        Ok((sensor, interrupt))
    }

    fn driver(&mut self) -> Result<&mut PagDriver<mode::Mode>, SensorError> {
        self.driver.as_mut().ok_or(SensorError::NoCamera)
    }
}

impl PagSensor for Pag7665QnSensor {
    type Error = SensorError;

    async fn read_register(&mut self, bank: u8, address: u8) -> Result<u8, Self::Error> {
        self.driver()?
            .set_bank(bank)
            .await
            .map_err(|_| SensorError::Spi)?;
        self.driver()?
            .bus_unchecked()
            .read_byte(address)
            .await
            .map_err(|_| SensorError::Spi)
    }

    async fn write_register(&mut self, bank: u8, address: u8, data: u8) -> Result<(), Self::Error> {
        self.driver()?
            .set_bank(bank)
            .await
            .map_err(|_| SensorError::Spi)?;
        self.driver()?
            .bus_unchecked()
            .write(address, &[data])
            .await
            .map_err(|_| SensorError::Spi)
    }

    async fn get_objects(
        &mut self,
        objs: &mut [pag7665qn::types::Object; 16],
    ) -> Result<Option<u8>, Self::Error> {
        self.driver()?
            .switch_mode_mut(mode::Object.mode())
            .await
            .map_err(|_| SensorError::Spi)?;
        self.driver()?
            .try_get_objects::<core::convert::Infallible>(objs)
            .await
            .map_err(|_| SensorError::Spi)
    }

    async fn switch_to_idle(&mut self) -> Result<(), Self::Error> {
        self.driver()?
            .switch_mode_mut(mode::Mode::Idle)
            .await
            .map_err(|_| SensorError::Spi)
    }

    async fn switch_to_image(&mut self) -> Result<(), Self::Error> {
        self.switch_to_idle().await?;
        // ROI_CTRL bit 0 is the documented ROI enable. Clear it, remembering the original byte
        // so the next object snapshot can restore it. SENSOR_SIZE_SEL's mapping is
        // undocumented here, so it is left alone.
        let roi = match self.image_roi {
            Some(roi) => roi,
            None => {
                let roi = self.read_register(0, regs::ROI_CTRL).await?;
                self.image_roi = Some(roi);
                roi
            }
        };
        self.write_register(0, regs::ROI_CTRL, roi & !1).await?;
        self.driver()?
            .switch_mode_mut(mode::Mode::Image)
            .await
            .map_err(|_| SensorError::Spi)
    }

    async fn try_get_image(&mut self, image: &mut [u8; 320 * 240]) -> Result<bool, Self::Error> {
        self.driver()?
            .try_get_image::<core::convert::Infallible>(image)
            .await
            .map_err(|_| SensorError::Spi)
    }

    async fn restore_object(&mut self) -> Result<(), Self::Error> {
        let roi = async {
            if let Some(roi) = self.image_roi {
                self.switch_to_idle().await?;
                self.write_register(0, regs::ROI_CTRL, roi).await?;
                self.image_roi = None;
            }
            Ok::<(), SensorError>(())
        }
        .await;
        let object = self
            .driver()?
            .restore_object_mode()
            .await
            .map_err(|_| SensorError::Spi);
        roi?;
        object
    }
}

/// The PAG7665QN INT_O line as an object_mode [`PagInterrupt`]. Waits for it to go high.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct Pag7665QnInterrupt {
    /// `None` for a camera that did not start, whose interrupt never comes.
    int_o: Option<Input<'static, embassy_nrf::mode::Async>>,
}

impl Pag7665QnInterrupt {
    /// The interrupt of [`Pag7665QnSensor::ABSENT`].
    pub const ABSENT: Self = Self { int_o: None };
}

impl PagInterrupt for Pag7665QnInterrupt {
    async fn wait(&mut self) {
        match &mut self.int_o {
            Some(int_o) => int_o.wait_for_high().await,
            None => core::future::pending().await,
        }
    }
}

/// Boot-selected IMU; each adapter reports board-frame SI measurements.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub enum Imu {
    Icm(IcmFifo<crate::imu::ImuSpi>),
    Lsm(crate::lsm::Lsm6dsv320xSensor),
}

impl ImuSensor for Imu {
    type Error = SensorError;

    async fn read_data(&mut self) -> Result<ImuData, Self::Error> {
        match self {
            Self::Icm(fifo) => fifo.next().await.map(icm_data).map_err(SensorError::Icm),
            Self::Lsm(sensor) => sensor.read_data().await.map_err(SensorError::Lsm),
        }
    }

    fn has_pending_data(&self) -> bool {
        match self {
            Self::Icm(fifo) => fifo.has_pending(),
            Self::Lsm(sensor) => sensor.has_pending_data(),
        }
    }

    fn latency_us(&self) -> u32 {
        match self {
            Self::Icm(_) => 0,
            Self::Lsm(sensor) => sensor.latency_us(),
        }
    }
}

/// Maps the ICM's axes to the board's and its scales to SI units.
fn icm_data(sample: IcmSample) -> ImuData {
    let accel = sample
        .accel
        .map(|raw| raw as f32 / ACCEL_LSB_PER_G * 9.806_65);
    let gyro = sample
        .gyro
        .map(|raw| (raw as f32 / GYRO_LSB_PER_DPS).to_radians());
    ImuData {
        accel: [accel[1], accel[0], -accel[2]],
        gyro: [gyro[1], gyro[0], -gyro[2]],
        timestamp_micros: sample.timestamp_micros,
    }
}

/// Active-low data-ready line of the selected IMU.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct SensorInterrupt {
    pub int1: Input<'static, embassy_nrf::mode::Async>,
}

impl ImuInterrupt for SensorInterrupt {
    async fn wait(&mut self) {
        self.int1.wait_for_low().await;
    }
}

/// The IMU slot of object mode. [`Self::Absent`] after a failed IMU init: it never yields a
/// sample, so object mode serves USB, BLE and the PAG without motion reports.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub enum ImuSlot {
    Present(Imu),
    Absent,
}

impl ImuSensor for ImuSlot {
    type Error = SensorError;

    async fn read_data(&mut self) -> Result<ImuData, Self::Error> {
        match self {
            Self::Present(imu) => imu.read_data().await,
            Self::Absent => core::future::pending().await,
        }
    }

    fn has_pending_data(&self) -> bool {
        matches!(self, Self::Present(imu) if imu.has_pending_data())
    }

    fn latency_us(&self) -> u32 {
        match self {
            Self::Present(imu) => imu.latency_us(),
            Self::Absent => 0,
        }
    }
}

/// Data-ready line paired with [`ImuSlot`]; [`Self::Absent`] never fires.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub enum ImuIrq {
    Present(SensorInterrupt),
    Absent,
}

impl ImuInterrupt for ImuIrq {
    async fn wait(&mut self) {
        match self {
            Self::Present(interrupt) => interrupt.wait().await,
            Self::Absent => core::future::pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icm_maps_signed_motion_to_board_si_units() {
        let sample = icm_data(IcmSample {
            accel: [0, 32_768, 65_536],
            gyro: [65_536, 0, 0],
            timestamp_micros: 123,
        });
        assert!((sample.accel[0] - 9.806_65).abs() < 0.000_01);
        assert_eq!(sample.accel[1], 0.0);
        assert!((sample.accel[2] + 2.0 * 9.806_65).abs() < 0.000_01);
        assert!((sample.gyro[1] - 250.0_f32.to_radians()).abs() < 0.000_01);
        assert_eq!(sample.timestamp_micros, 123);
    }
}
