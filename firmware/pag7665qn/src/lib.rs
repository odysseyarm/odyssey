//! Async driver for the PixArt PAG7665QN object-tracking image sensor over SPI.
//!
//! [`Pag7665Qn`] tracks the sensor mode (idle, image or object) at the type level or at runtime,
//! reads detected objects or full 320×240 frames, and configures exposure, gain, area bounds,
//! circle detection and the region of interest.

#![no_std]

use core::convert::Infallible;

use bytemuck::bytes_of_mut;
use embedded_hal_async::delay::DelayNs;
use embedded_hal_async::digital;
use embedded_hal_async::spi::SpiDevice;

pub mod mode;
pub mod spi;
pub mod types;

use mode::{Mode, ModeT};
use spi::Pag7665QnSpi;
use types::{CircleParams, IntOStatus, Roi};

/// Polls, 1 ms apart, before a sensor-controlled mode or report-buffer handshake times out.
const HANDSHAKE_POLLS: usize = 100;

/// Polls, 10 ms apart, after the first 250 ms of the power-on time. The datasheet allows 300 ms, so
/// this gives a slow sensor 500 ms.
const POWER_ON_POLLS: usize = 25;

// PAG7665QN register addresses, bank 0x00 unless noted.
#[expect(
    dead_code,
    reason = "datasheet register map; not every register is driven yet"
)]
mod regs {
    // Identification
    pub(crate) const PART_ID_LO: u8 = 0x00;
    pub(crate) const PART_ID_HI: u8 = 0x01;

    // Status and control
    pub(crate) const INTO_STATUS: u8 = 0x04;
    pub(crate) const CPU_RESET_ENL: u8 = 0x0A;
    pub(crate) const REPORT_BUF_SEL: u8 = 0x0E;
    pub(crate) const RPT_SRAM_DATA: u8 = 0x0F;

    // Mode control
    pub(crate) const OP_MODE_HOST: u8 = 0x10;
    pub(crate) const SENSOR_SIZE_SEL: u8 = 0x12;
    pub(crate) const SENSOR_FRAME_RATE: u8 = 0x13;
    pub(crate) const OP_MODE_ACTIVE: u8 = 0x14;

    // Firmware version
    pub(crate) const FW_MAJOR_VERSION: u8 = 0x15;
    pub(crate) const FW_MINOR_VERSION: u8 = 0x7C;
    pub(crate) const FW_CUSTOMER_NUM: u8 = 0x7D;
    pub(crate) const FW_REVISION_NUM: u8 = 0x7E;

    // Circle detection parameters
    pub(crate) const CIRCLE_R_LB: u8 = 0x23;
    pub(crate) const CIRCLE_R_UB: u8 = 0x24;
    pub(crate) const CIRCLE_K_LB: u8 = 0x77;
    pub(crate) const CIRCLE_K_UB: u8 = 0x78;

    // Object output
    pub(crate) const OBJ_COUNT: u8 = 0x25;
    pub(crate) const OBJ_DATA_START: u8 = 0x26; // 8 bytes per object, 8 objects max per read

    // Manual power control
    pub(crate) const MANUAL_POWER_CTRL: u8 = 0x2F;
    pub(crate) const MANUAL_POWER_TRIG: u8 = 0x30;

    // Sensor settings. These addresses differ from the PAG7661QN.
    pub(crate) const SENSOR_EXPO: u8 = 0x67; // bit[7]=LED_Always_ON, bits[6:0]=time in 100 µs steps
    pub(crate) const SENSOR_GAIN: u8 = 0x68; // Analog gain
    pub(crate) const OBJ_LIGHT_THRD: u8 = 0x6D;
    pub(crate) const OBJ_AREA_LB_LO: u8 = 0x6E; // Area lower bound [7:0]
    pub(crate) const OBJ_AREA_LB_HI: u8 = 0x6F; // Area lower bound [15:8]
    pub(crate) const OBJ_AREA_UB_LO: u8 = 0x70; // Area upper bound [7:0]
    pub(crate) const OBJ_AREA_UB_HI: u8 = 0x71; // Area upper bound [15:8]

    // ROI (Region of Interest)
    pub(crate) const ROI_CTRL: u8 = 0x72; // bit[5]=X1[8], bit[4]=X0[8], bit[0]=ROI_EN
    pub(crate) const ROI_X0_LO: u8 = 0x73; // X0[7:0]
    pub(crate) const ROI_Y0: u8 = 0x74; // Y0[7:0]
    pub(crate) const ROI_X1_LO: u8 = 0x75; // X1[7:0]
    pub(crate) const ROI_Y1: u8 = 0x76; // Y1[7:0]

    // Error registers
    pub(crate) const FW_ERROR_TYPE: u8 = 0x7A;
    pub(crate) const FW_ERROR_CODE: u8 = 0x7B;

    // Bank select, reachable from every bank.
    pub(crate) const BANK_NO: u8 = 0x7F;

    // Bank 0x06 registers
    pub(crate) mod bank6 {
        pub(crate) const SW_RESET: u8 = 0x1F;
    }
}

/// PAG7665QN driver.
///
/// `M` tracks the sensor mode, either at the type level ([`mode::Idle`],
/// [`mode::Image`], [`mode::Object`]) or at runtime ([`Mode`]). The selected register bank is
/// cached so repeated accesses to the same bank skip the bank-select write.
#[derive(Debug)]
pub struct Pag7665Qn<I, D, M> {
    bus: I,
    timer: D,
    mode: M,
    bank: u8,
}

/// The PAG7665QN INT_O pin, returned next to the driver by [`Pag7665Qn::init_spi`].
#[derive(Debug)]
pub struct Pag7665QnInterrupt<O> {
    pub int_o: O,
}

impl<S: SpiDevice, D: DelayNs, M: ModeT> Pag7665Qn<Pag7665QnSpi<S>, D, M> {
    /// Checks the part ID, starts the sensor CPU in `initial_mode` and returns the driver with its
    /// INT_O pin.
    ///
    /// `spi` must be configured for SPI mode 3, MSB first, at most 20 MHz.
    ///
    /// # Errors
    ///
    /// [`InitError::FailedPartIdCheck`] if the part ID is not 0x7660 after one retry,
    /// [`InitError::FailedBootLoader`] if power-on ready is not set about 500 ms after the
    /// CPU is enabled.
    ///
    /// Initialization also returns an interface error if an SPI operation fails.
    pub async fn init_spi<O: digital::Wait>(
        spi: S,
        mut timer: D,
        int_o: O,
        initial_mode: M,
    ) -> Result<(Self, Pag7665QnInterrupt<O>), InitError<S::Error>> {
        defmt::trace!("Pag7665QnSpi::new");
        let mut bus = Pag7665QnSpi::new(spi);

        initialize(&mut bus, &mut timer, initial_mode.mode()).await?;

        Ok((
            Self {
                bus,
                timer,
                mode: initial_mode,
                bank: 0,
            },
            Pag7665QnInterrupt { int_o },
        ))
    }
}

async fn initialize<I: Interface, D: DelayNs>(
    bus: &mut I,
    timer: &mut D,
    initial_mode: Mode,
) -> Result<(), InitError<I::Error>> {
    timer.delay_ms(30).await;

    // The PAG7665QN reports part ID 0x7660.
    let mut part_id = [0; 2];
    bus.read(regs::PART_ID_LO, &mut part_id).await?;
    if part_id != [0x60, 0x76] {
        defmt::info!(
            "Part ID check failed, got 0x{=u8:X}{=u8:X}, retrying",
            part_id[1],
            part_id[0]
        );
        timer.delay_ms(30).await;
        bus.read(regs::PART_ID_LO, &mut part_id).await?;
        if part_id != [0x60, 0x76] {
            defmt::error!(
                "Part ID check failed, got 0x{=u8:X}{=u8:X}",
                part_id[1],
                part_id[0]
            );
            return Err(InitError::FailedPartIdCheck);
        }
    }

    // CPU_RESET_ENL=1 starts the sensor CPU in the mode written to OP_MODE_HOST.
    bus.write(regs::OP_MODE_HOST, &[initial_mode as u8]).await?;
    bus.write(regs::CPU_RESET_ENL, &[1]).await?;

    timer.delay_ms(250).await;
    let mut polls = 0;
    while bus.read_byte(regs::INTO_STATUS).await? & 1 != 1 {
        if polls == POWER_ON_POLLS {
            return Err(InitError::FailedBootLoader);
        }
        polls += 1;
        timer.delay_ms(10).await;
    }

    bus.write(regs::INTO_STATUS, &[0]).await?;

    let mut fw_ver = [0; 4];
    bus.read(regs::FW_MAJOR_VERSION, &mut fw_ver[..1]).await?;
    bus.read(regs::FW_MINOR_VERSION, &mut fw_ver[1..]).await?;
    defmt::info!(
        "PAG7665QN firmware version {=u8}.{=u8}.{=u8}.{=u8}",
        fw_ver[0],
        fw_ver[1],
        fw_ver[2],
        fw_ver[3]
    );

    Ok(())
}

impl<I: Interface, D: DelayNs, M: ModeT> Pag7665Qn<I, D, M> {
    /// Returns the register interface for direct access.
    ///
    /// Writes through it bypass the cached mode and bank, so the driver's state can disagree with
    /// the device afterwards.
    pub fn bus_unchecked(&mut self) -> &mut I {
        &mut self.bus
    }

    /// Overwrites the cached bank without writing BANK_NO (0x7F).
    pub fn set_bank_unchecked(&mut self, bank: u8) {
        self.bank = bank
    }

    /// Changes the mode type without writing OP_MODE_HOST (0x10).
    pub fn set_mode_unchecked<N: ModeT>(self, mode: N) -> Pag7665Qn<I, D, N> {
        Pag7665Qn {
            bus: self.bus,
            timer: self.timer,
            mode,
            bank: self.bank,
        }
    }

    async fn read<EO, EM>(
        &mut self,
        address: u8,
        data: &mut [u8],
    ) -> Result<(), Error<I::Error, EO, EM>> {
        self.bus
            .read(address, data)
            .await
            .map_err(Error::InterfaceError)
    }

    async fn write<EO, EM>(
        &mut self,
        address: u8,
        data: &[u8],
    ) -> Result<(), Error<I::Error, EO, EM>> {
        self.bus
            .write(address, data)
            .await
            .map_err(Error::InterfaceError)
    }

    async fn read_byte<EO, EM>(&mut self, address: u8) -> Result<u8, Error<I::Error, EO, EM>> {
        self.bus
            .read_byte(address)
            .await
            .map_err(Error::InterfaceError)
    }

    /// Skips the BANK_NO write when the cached bank already matches.
    async fn _set_bank<EO, EM>(&mut self, bank: u8) -> Result<(), Error<I::Error, EO, EM>> {
        if self.bank == bank {
            return Ok(());
        }
        self.write(regs::BANK_NO, &[bank]).await?;
        self.bank = bank;
        Ok(())
    }

    /// Selects the register bank (BANK_NO, 0x7F). A no-op when the cached bank already matches.
    ///
    /// # Errors
    /// Returns an interface error if writing the selected bank fails.
    pub fn set_bank(
        &mut self,
        bank: u8,
    ) -> impl Future<Output = Result<(), Error<I::Error, Infallible, Infallible>>> + use<'_, I, D, M>
    {
        self._set_bank(bank)
    }

    pub fn mode(&self) -> Mode {
        self.mode.mode()
    }

    async fn write_mode_and_wait<EO, EM>(
        &mut self,
        mode: Mode,
    ) -> Result<(), Error<I::Error, EO, EM>> {
        // Object-ready and image-ready share one flag; do not inherit a previous mode's
        // report as the first frame of the new mode.
        self.set_int_o_status(IntOStatus::ZERO).await?;
        self.write(regs::OP_MODE_HOST, &[mode as u8]).await?;
        for _ in 0..HANDSHAKE_POLLS {
            if self.read_byte(regs::OP_MODE_ACTIVE).await? == mode as u8 {
                return Ok(());
            }
            self.timer.delay_ms(1).await;
        }
        Err(Error::Timeout)
    }

    /// Switches the sensor to `new_mode`, through idle when needed, and returns the driver typed
    /// for that mode.
    ///
    /// # Errors
    ///
    /// Returns an interface error on SPI failure or [`Error::Timeout`] if the sensor does not
    /// acknowledge the mode.
    pub async fn switch_mode<N: ModeT>(
        mut self,
        new_mode: N,
    ) -> Result<Pag7665Qn<I, D, N>, Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        let current_mode = self.read_byte(regs::OP_MODE_ACTIVE).await?;
        if current_mode != new_mode.mode() as u8 {
            if current_mode != Mode::Idle as u8 && new_mode.mode() != Mode::Idle {
                self.write_mode_and_wait(Mode::Idle).await?;
            }
            self.write_mode_and_wait(new_mode.mode()).await?;
        }
        Ok(Pag7665Qn {
            mode: new_mode,
            bus: self.bus,
            timer: self.timer,
            bank: self.bank,
        })
    }

    pub fn as_dynamic_mode(self) -> Pag7665Qn<I, D, Mode> {
        Pag7665Qn {
            mode: self.mode.mode(),
            bus: self.bus,
            timer: self.timer,
            bank: self.bank,
        }
    }

    async fn int_o_status<EO, EM>(&mut self) -> Result<IntOStatus, Error<I::Error, EO, EM>> {
        self._set_bank(0x00).await?;
        self.bus.int_o_status().await.map_err(Error::InterfaceError)
    }

    async fn set_int_o_status<EO, EM>(
        &mut self,
        value: IntOStatus,
    ) -> Result<(), Error<I::Error, EO, EM>> {
        self._set_bank(0x00).await?;
        self.bus
            .set_int_o_status(value)
            .await
            .map_err(Error::InterfaceError)
    }

    /// Reads SENSOR_FRAME_RATE (0x13).
    ///
    /// # Errors
    /// Returns an interface error if register access fails.
    pub async fn sensor_fps(&mut self) -> Result<u8, Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        let mut value = [0];
        self.read(regs::SENSOR_FRAME_RATE, &mut value).await?;
        Ok(value[0])
    }

    /// Returns `(led_always_on, exposure_us)` from SENSOR_EXPO (0x67): bit 7 is the
    /// LED-always-on flag, bits 6:0 the exposure time in 100 µs steps.
    ///
    /// # Errors
    /// Returns an interface error if register access fails.
    pub async fn sensor_exposure_us(
        &mut self,
    ) -> Result<(bool, u16), Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        let value = self.read_byte(regs::SENSOR_EXPO).await?;
        let led_always_on = value & (1 << 7) != 0;
        let exposure_us = u16::from(value & !(1 << 7)) * 100;
        Ok((led_always_on, exposure_us))
    }

    /// Reads the analog gain (SENSOR_GAIN, 0x68).
    ///
    /// # Errors
    /// Returns an interface error if register access fails.
    pub async fn sensor_gain(&mut self) -> Result<u8, Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        self.read_byte(regs::SENSOR_GAIN).await
    }

    /// Reads the object area lower bound (0x6E-0x6F, little-endian).
    ///
    /// # Errors
    /// Returns an interface error if register access fails.
    pub async fn area_lower_bound(
        &mut self,
    ) -> Result<u16, Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        let mut value = 0u16;
        self.read(regs::OBJ_AREA_LB_LO, bytes_of_mut(&mut value))
            .await?;
        Ok(value)
    }

    /// Reads the object area upper bound (0x70-0x71, little-endian).
    ///
    /// # Errors
    /// Returns an interface error if register access fails.
    pub async fn area_upper_bound(
        &mut self,
    ) -> Result<u16, Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        let mut value = 0u16;
        self.read(regs::OBJ_AREA_UB_LO, bytes_of_mut(&mut value))
            .await?;
        Ok(value)
    }

    /// Reads OBJ_LIGHT_THRD (0x6D).
    ///
    /// # Errors
    /// Returns an interface error if register access fails.
    pub async fn light_threshold(&mut self) -> Result<u8, Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        self.read_byte(regs::OBJ_LIGHT_THRD).await
    }

    /// Reads the circle detection ratio bounds (0x23, 0x24, 0x77, 0x78).
    ///
    /// # Errors
    /// Returns an interface error if register access fails.
    pub async fn circle_params(
        &mut self,
    ) -> Result<CircleParams, Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        let r_lb = self.read_byte(regs::CIRCLE_R_LB).await?;
        let r_ub = self.read_byte(regs::CIRCLE_R_UB).await?;
        let k_lb = self.read_byte(regs::CIRCLE_K_LB).await?;
        let k_ub = self.read_byte(regs::CIRCLE_K_UB).await?;
        Ok(CircleParams {
            r_lower_bound: r_lb,
            r_upper_bound: r_ub,
            k_lower_bound: k_lb,
            k_upper_bound: k_ub,
        })
    }

    /// Reads the ROI registers (0x72-0x76) and reassembles the 9-bit X coordinates.
    ///
    /// # Errors
    /// Returns an interface error if register access fails.
    pub async fn roi(&mut self) -> Result<Roi, Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        let ctrl = self.read_byte(regs::ROI_CTRL).await?;
        let x0_lo = self.read_byte(regs::ROI_X0_LO).await?;
        let y0 = self.read_byte(regs::ROI_Y0).await?;
        let x1_lo = self.read_byte(regs::ROI_X1_LO).await?;
        let y1 = self.read_byte(regs::ROI_Y1).await?;

        let enabled = ctrl & 1 != 0;
        let x0 = u16::from(x0_lo) | (u16::from((ctrl >> 4) & 1) << 8);
        let x1 = u16::from(x1_lo) | (u16::from((ctrl >> 5) & 1) << 8);

        Ok(Roi {
            enabled,
            x0,
            y0,
            x1,
            y1,
        })
    }

    /// Writes 0xFF to SW_RESET in bank 0x06 and waits 1 ms. All registers are cleared.
    ///
    /// # Errors
    /// Returns an interface error if the reset write fails.
    pub async fn software_reset(&mut self) -> Result<(), Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x06).await?;
        self.write(regs::bank6::SW_RESET, &[0xFF]).await?;
        self.timer.delay_ms(1).await;
        self.bank = 0; // The reset leaves the device in bank 0x00.
        Ok(())
    }
}

impl<I: Interface, D: DelayNs, M: mode::IsIdle> Pag7665Qn<I, D, M> {
    /// Writes SENSOR_FRAME_RATE (0x13). The sensor must be idle.
    ///
    /// # Errors
    ///
    /// Returns a mode error if the runtime mode is not idle, or an interface error if register
    /// access fails.
    pub async fn set_sensor_fps(
        &mut self,
        value: u8,
    ) -> Result<(), Error<I::Error, Infallible, M::Error>> {
        self.mode.is_idle().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        self.write(regs::SENSOR_FRAME_RATE, &[value]).await?;
        Ok(())
    }

    /// Writes the exposure time to SENSOR_EXPO (0x67), with LED_Always_ON set. The sensor must be
    /// idle.
    ///
    /// Without LED_Always_ON the sensor subtracts frames from each other. Lights that are always on
    /// cancel out, and only show while the sensor moves.
    ///
    /// # Panics
    ///
    /// Panics if `exposure_us` is not a multiple of 100 or exceeds 12,700 µs.
    ///
    /// # Errors
    ///
    /// Returns a mode error if the runtime mode is not idle, or an interface error if register
    /// access fails.
    pub async fn set_sensor_exposure_us(
        &mut self,
        exposure_us: u16,
    ) -> Result<(), Error<I::Error, Infallible, M::Error>> {
        assert!(exposure_us % 100 == 0);
        assert!(exposure_us <= 12700);
        let value = (exposure_us / 100) as u8 | (1 << 7);
        self.mode.is_idle().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        self.write(regs::SENSOR_EXPO, &[value]).await?;
        Ok(())
    }

    /// Writes the analog gain (SENSOR_GAIN, 0x68). The sensor must be idle.
    ///
    /// # Errors
    ///
    /// Returns a mode error if the runtime mode is not idle, or an interface error if register
    /// access fails.
    pub async fn set_sensor_gain(
        &mut self,
        x: u8,
    ) -> Result<(), Error<I::Error, Infallible, M::Error>> {
        self.mode.is_idle().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        self.write(regs::SENSOR_GAIN, &[x]).await?;
        Ok(())
    }

    /// Writes the object area lower bound (0x6E-0x6F, little-endian). The sensor must be idle.
    ///
    /// # Errors
    ///
    /// Returns a mode error if the runtime mode is not idle, or an interface error if register
    /// access fails.
    pub async fn set_area_lower_bound(
        &mut self,
        x: u16,
    ) -> Result<(), Error<I::Error, Infallible, M::Error>> {
        self.mode.is_idle().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        self.write(regs::OBJ_AREA_LB_LO, &x.to_le_bytes()).await?;
        Ok(())
    }

    /// Writes the object area upper bound (0x70-0x71, little-endian). The sensor must be idle.
    ///
    /// # Errors
    ///
    /// Returns a mode error if the runtime mode is not idle, or an interface error if register
    /// access fails.
    pub async fn set_area_upper_bound(
        &mut self,
        x: u16,
    ) -> Result<(), Error<I::Error, Infallible, M::Error>> {
        self.mode.is_idle().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        self.write(regs::OBJ_AREA_UB_LO, &x.to_le_bytes()).await?;
        Ok(())
    }

    /// Writes OBJ_LIGHT_THRD (0x6D). The sensor must be idle.
    ///
    /// # Errors
    ///
    /// Returns a mode error if the runtime mode is not idle, or an interface error if register
    /// access fails.
    pub async fn set_light_threshold(
        &mut self,
        x: u8,
    ) -> Result<(), Error<I::Error, Infallible, M::Error>> {
        self.mode.is_idle().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        self.write(regs::OBJ_LIGHT_THRD, &[x]).await?;
        Ok(())
    }

    /// Writes the circle detection ratio bounds. The sensor must be idle.
    ///
    /// # Errors
    ///
    /// Returns a mode error if the runtime mode is not idle, or an interface error if register
    /// access fails.
    pub async fn set_circle_params(
        &mut self,
        params: CircleParams,
    ) -> Result<(), Error<I::Error, Infallible, M::Error>> {
        self.mode.is_idle().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        self.write(regs::CIRCLE_R_LB, &[params.r_lower_bound])
            .await?;
        self.write(regs::CIRCLE_R_UB, &[params.r_upper_bound])
            .await?;
        self.write(regs::CIRCLE_K_LB, &[params.k_lower_bound])
            .await?;
        self.write(regs::CIRCLE_K_UB, &[params.k_upper_bound])
            .await?;
        Ok(())
    }

    /// Writes the ROI registers (0x72-0x76). Bit 8 of each X coordinate goes into ROI_CTRL. The
    /// sensor must be idle.
    ///
    /// # Errors
    ///
    /// Returns a mode error if the runtime mode is not idle, or an interface error if register
    /// access fails.
    pub async fn set_roi(&mut self, roi: Roi) -> Result<(), Error<I::Error, Infallible, M::Error>> {
        self.mode.is_idle().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;

        let ctrl = (roi.enabled as u8)
            | (((roi.x0 >> 8) as u8 & 1) << 4)
            | (((roi.x1 >> 8) as u8 & 1) << 5);

        self.write(regs::ROI_CTRL, &[ctrl]).await?;
        self.write(regs::ROI_X0_LO, &[(roi.x0 & 0xFF) as u8])
            .await?;
        self.write(regs::ROI_Y0, &[roi.y0]).await?;
        self.write(regs::ROI_X1_LO, &[(roi.x1 & 0xFF) as u8])
            .await?;
        self.write(regs::ROI_Y1, &[roi.y1]).await?;
        Ok(())
    }
}

impl<I: Interface, D: DelayNs, M: mode::IsImage> Pag7665Qn<I, D, M> {
    /// Waits on INT_O until a frame is ready, then reads the 320×240 image into `image`.
    ///
    /// # Errors
    ///
    /// Returns an interface, INT_O wait, or mode error.
    pub async fn wait_for_image<O: digital::Wait>(
        &mut self,
        interrupt: &mut Pag7665QnInterrupt<O>,
        image: &mut [u8; 320 * 240],
    ) -> Result<(), Error<I::Error, O::Error, M::Error>> {
        self.mode.is_image().map_err(Error::ModeError)?;
        loop {
            interrupt.wait().await.map_err(Error::IntOError)?;
            if self.try_get_image(image).await? {
                return Ok(());
            }
        }
    }

    /// Reads a ready 320×240 frame without waiting for INT_O.
    ///
    /// The report-buffer lock handshake is bounded. Unlock and status cleanup are attempted
    /// even if locking or the image read fails. Callers can poll this with their own deadline
    /// without cancelling an in-progress SPI transaction.
    ///
    /// The image is always read as 320×240. The encoding of SENSOR_SIZE_SEL is not documented,
    /// so other selector values have no verified size. SPI reads transfer exactly the requested
    /// byte count or return an interface error, and the interface reports no frame length to
    /// check a different size against. Do not reinterpret a shorter image as 320×240.
    ///
    /// # Errors
    ///
    /// Returns an interface error, mode error, or [`Error::Timeout`] if report-buffer locking
    /// times out.
    pub async fn try_get_image<EO>(
        &mut self,
        image: &mut [u8; 320 * 240],
    ) -> Result<bool, Error<I::Error, EO, M::Error>> {
        self.mode.is_image().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        if !self.int_o_status().await?.frame_ready() {
            return Ok(false);
        }
        let result: Result<bool, Error<I::Error, EO, M::Error>> = async {
            self.write(regs::REPORT_BUF_SEL, &[1]).await?;
            for _ in 0..HANDSHAKE_POLLS {
                if self.read_byte(regs::REPORT_BUF_SEL).await? != 0 {
                    self.read(regs::RPT_SRAM_DATA, image).await?;
                    return Ok(true);
                }
                self.timer.delay_ms(1).await;
            }
            Err(Error::Timeout)
        }
        .await;
        let unlock: Result<(), Error<I::Error, EO, M::Error>> =
            self.write(regs::REPORT_BUF_SEL, &[0]).await;
        let clear: Result<(), Error<I::Error, EO, M::Error>> =
            self.set_int_o_status(IntOStatus::ZERO).await;
        let ready = result?;
        unlock?;
        clear?;
        Ok(ready)
    }
}

impl<I: Interface, D: DelayNs, M: mode::IsObject> Pag7665Qn<I, D, M> {
    /// Waits on INT_O until a frame of object data is ready, fills `obj` and returns the number
    /// of objects detected.
    ///
    /// # Errors
    ///
    /// Returns an interface error, INT_O wait error, or mode error. Also returns
    /// [`Error::Timeout`] if the object report handshake times out.
    pub async fn wait_for_objects<O: digital::Wait>(
        &mut self,
        interrupt: &mut Pag7665QnInterrupt<O>,
        obj: &mut [types::Object; 16],
    ) -> Result<u8, Error<I::Error, O::Error, M::Error>> {
        loop {
            interrupt.wait().await.map_err(Error::IntOError)?;
            let Some(n) = self.try_get_objects(obj).await? else {
                continue;
            };
            return Ok(n);
        }
    }

    /// Reads a frame of object data if one is ready.
    ///
    /// Returns the number of objects detected, or `Ok(None)` if no object data was ready. Use
    /// [`Pag7665QnInterrupt::wait`] to wait until a frame is ready.
    ///
    /// In object mode the sensor raises frame-ready only for a frame with at least one
    /// qualifying object (firmware datasheet V0.75, section 4.6.4). A frame without objects
    /// produces no report, so a returned count is expected to be at least one.
    ///
    /// # Errors
    ///
    /// Returns an interface error, mode error, [`Error::InvalidObjectCount`] for counts above 16,
    /// or [`Error::Timeout`] if the report handshake times out.
    pub async fn try_get_objects<EO>(
        &mut self,
        obj: &mut [types::Object; 16],
    ) -> Result<Option<u8>, Error<I::Error, EO, M::Error>> {
        self.mode.is_object().map_err(Error::ModeError)?;
        self._set_bank(0x00).await?;
        let obj_bytes = bytes_of_mut(obj);

        let mut frame_complete = false;
        let mut second_report_pending = false;
        let mut frame_count = 0;
        let mut polls = 0;
        loop {
            let status = self.int_o_status().await?;
            if status.frame_ready() {
                let report_count = self.read_byte(regs::OBJ_COUNT).await?;
                if report_count > 16 {
                    self.set_int_o_status(IntOStatus::ZERO).await?;
                    return Err(Error::InvalidObjectCount(report_count));
                }

                // At most 8 objects are read per report; above 8, the rest arrive in a second
                // report.
                if report_count > 8 {
                    frame_count = report_count;
                    self.read(regs::OBJ_DATA_START, &mut obj_bytes[..8 * 8])
                        .await?;
                    second_report_pending = true;
                } else if report_count > 0 {
                    frame_count = report_count;
                    self.read(
                        regs::OBJ_DATA_START,
                        &mut obj_bytes[..report_count as usize * 8],
                    )
                    .await?;
                    frame_complete = true;
                } else if second_report_pending {
                    // The second report of a frame carries a zero count.
                    self.read(
                        regs::OBJ_DATA_START,
                        &mut obj_bytes[8 * 8..frame_count as usize * 8],
                    )
                    .await?;
                    frame_complete = true;
                } else {
                    // Not expected: a zero count belongs to the second report of a frame.
                    frame_complete = true;
                }
            } else if !second_report_pending {
                self.set_int_o_status(IntOStatus::ZERO).await?;
                return Ok(None);
            }
            polls += 1;
            if polls == HANDSHAKE_POLLS && !frame_complete {
                self.set_int_o_status(IntOStatus::ZERO).await?;
                return Err(Error::Timeout);
            }
            self.set_int_o_status(IntOStatus::ZERO).await?;
            if second_report_pending && !frame_complete {
                self.timer.delay_ms(1).await;
            }
            if frame_complete {
                break;
            }
        }
        Ok(Some(frame_count))
    }
}

impl<I: Interface, D: DelayNs> Pag7665Qn<I, D, Mode> {
    /// Switches the sensor mode and updates this driver's mode.
    ///
    /// # Errors
    ///
    /// Returns an interface error or [`Error::Timeout`] if the sensor does not acknowledge the
    /// mode.
    pub async fn switch_mode_mut(
        &mut self,
        new_mode: Mode,
    ) -> Result<(), Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        // Read the hardware mode, not just the cache: a previous transition may have failed
        // after the idle command was accepted.
        let current_mode = self.read_byte(regs::OP_MODE_ACTIVE).await?;
        if current_mode != new_mode as u8 {
            if current_mode != Mode::Idle as u8 && new_mode != Mode::Idle {
                self.write_mode_and_wait(Mode::Idle).await?;
                self.mode = Mode::Idle;
            }
            self.write_mode_and_wait(new_mode).await?;
        }
        self.mode = new_mode;
        Ok(())
    }

    /// Releases a possibly locked image report and returns to object mode.
    ///
    /// Cleanup ignores the cached mode on purpose, so a cancelled or failed image transition
    /// cannot turn restoration into a no-op. Mode restoration is attempted even when
    /// releasing the report buffer fails.
    ///
    /// # Errors
    ///
    /// Returns an interface error or [`Error::Timeout`] if the sensor does not acknowledge object
    /// mode.
    pub async fn restore_object_mode(
        &mut self,
    ) -> Result<(), Error<I::Error, Infallible, Infallible>> {
        self._set_bank(0x00).await?;
        let unlock: Result<(), Error<I::Error, Infallible, Infallible>> =
            self.write(regs::REPORT_BUF_SEL, &[0]).await;
        let clear = self.set_int_o_status(IntOStatus::ZERO).await;
        let restore = self.switch_mode_mut(Mode::Object).await;
        restore?;
        unlock?;
        clear
    }
}

impl<O: digital::Wait> Pag7665QnInterrupt<O> {
    /// Waits for INT_O to go high.
    ///
    /// # Errors
    ///
    /// Returns the pin wait error.
    pub async fn wait(&mut self) -> Result<(), O::Error> {
        self.int_o.wait_for_high().await
    }
}

#[expect(
    async_fn_in_trait,
    reason = "the driver interface is asynchronous and has one concrete hardware implementation"
)]
pub trait Interface {
    type Error;
    /// Writes `data` to the register.
    ///
    /// # Errors
    /// Returns the interface error if the register write fails.
    async fn write(&mut self, address: u8, data: &[u8]) -> Result<(), Self::Error>;
    /// Reads register bytes into `data`.
    ///
    /// # Errors
    /// Returns the interface error if the register read fails.
    async fn read(&mut self, address: u8, data: &mut [u8]) -> Result<(), Self::Error>;

    /// Reads one byte from a register.
    ///
    /// # Errors
    /// Returns the interface error if the register read fails.
    async fn read_byte(&mut self, address: u8) -> Result<u8, Self::Error> {
        let mut value = [0];
        self.read(address, &mut value).await?;
        Ok(value[0])
    }

    /// Reads INTO_Status (0x04) and logs its error bit. The caller must have selected bank 0x00.
    ///
    /// # Errors
    /// Returns the interface error if the status read fails.
    async fn int_o_status(&mut self) -> Result<IntOStatus, Self::Error> {
        let value = self.read_byte(regs::INTO_STATUS).await?;
        let status = IntOStatus::new_with_raw_value(value);
        if status.error() {
            defmt::error!("INTO_Error");
        }
        Ok(status)
    }

    /// Writes INTO_Status (0x04). The caller must have selected bank 0x00.
    ///
    /// # Errors
    /// Returns the interface error if the status write fails.
    async fn set_int_o_status(&mut self, value: IntOStatus) -> Result<(), Self::Error> {
        self.write(regs::INTO_STATUS, &[value.raw_value()]).await?;
        Ok(())
    }
}

#[derive(Debug)]
pub enum InitError<E> {
    FailedPartIdCheck,
    FailedBootLoader,
    InterfaceError(E),
}

impl<E> From<E> for InitError<E> {
    fn from(t: E) -> Self {
        InitError::InterfaceError(t)
    }
}

#[derive(Debug)]
pub enum Error<I, O, M> {
    InterfaceError(I),
    IntOError(O),
    ModeError(M),
    /// The sensor reported more objects than its 16-object output buffer can hold.
    InvalidObjectCount(u8),
    /// The sensor did not acknowledge a mode or report handshake within about 100 ms.
    Timeout,
}

#[cfg(test)]
mod tests {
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
                    data[0] =
                        if self.status_polls == 1 || self.status_polls >= self.second_report_poll {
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
}
