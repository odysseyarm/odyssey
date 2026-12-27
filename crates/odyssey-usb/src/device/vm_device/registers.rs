//! Typed accessors for the image sensors' registers, one line per register.
//!
//! Each `(bank, addresses)` pair is the sensor datasheet's register map. A
//! multi-byte value is stored little-endian across the listed addresses.
//!
//! Only the functions that take a type which can't hold a wrong setting are public. A register
//! that takes every value takes a plain number.

use odyssey_protocol::pag7665::{
    self, AREA_MAX_REGISTERS, AREA_MIN_REGISTERS, CircleRatio, EXPOSURE_REGISTER, Exposure,
    FRAME_RATE_REGISTER, FrameRate, GAIN_REGISTER, LIGHT_THRESHOLD_REGISTER,
};
use odyssey_protocol::{Port, paj7025};

use super::VmDevice;

macro_rules! read_register_spec {
    ($name:ident : $ty:ty = $bank:literal; $addresses:expr) => {
        /// # Errors
        /// Returns register transport or unexpected-reply errors.
        pub async fn $name(&self, port: Port) -> $crate::Result<$ty> {
            let mut bytes = <$ty>::to_le_bytes(0);
            for (byte, addr) in ::std::iter::zip(&mut bytes, $addresses) {
                *byte = self.read_register(port, $bank, addr).await?;
            }
            Ok(<$ty>::from_le_bytes(bytes))
        }
    };
}

macro_rules! write_register_spec {
    ($name:ident : $ty:ty = $bank:literal; $addresses:expr) => {
        async fn $name(&self, port: Port, value: $ty) -> $crate::Result<()> {
            let bytes = <$ty>::to_le_bytes(value);
            for (byte, addr) in ::std::iter::zip(bytes, $addresses) {
                self.write_register(port, $bank, addr, byte).await?;
            }
            Ok(())
        }
    };
}

impl VmDevice {
    // PAJ sensor registers
    read_register_spec!(product_id: u16 = 0x00; [0x02, 0x03]);
    read_register_spec!(resolution_x: u16 = 0x0c; [0x60, 0x61]);
    read_register_spec!(resolution_y: u16 = 0x0c; [0x62, 0x63]);
    write_register_spec!(write_resolution_x: u16 = 0x0c; [0x60, 0x61]);
    write_register_spec!(write_resolution_y: u16 = 0x0c; [0x62, 0x63]);
    read_register_spec!(gain_1: u8 = 0x01; [0x05]); // B_global
    read_register_spec!(gain_2: u8 = 0x01; [0x06]); // B_ggh
    write_register_spec!(write_gain_1: u8 = 0x0c; [0x0b]); // B_global
    write_register_spec!(write_gain_2: u8 = 0x0c; [0x0c]); // B_ggh
    read_register_spec!(exposure_time: u16 = 0x01; [0x0e, 0x0f]);
    write_register_spec!(write_exposure_time: u16 = 0x0c; [0x0f, 0x10]);
    read_register_spec!(brightness_threshold: u8 = 0x0c; [0x47]);
    write_register_spec!(write_brightness_threshold: u8 = 0x0c; [0x47]);
    read_register_spec!(noise_threshold: u8 = 0x00; [0x0f]);
    write_register_spec!(write_noise_threshold: u8 = 0x00; [0x0f]);
    read_register_spec!(area_threshold_max: u16 = 0x00; [0x0b, 0x0c]);
    write_register_spec!(write_area_threshold_max: u16 = 0x00; [0x0b, 0x0c]);
    read_register_spec!(area_threshold_min: u8 = 0x0c; [0x46]);
    write_register_spec!(write_area_threshold_min: u8 = 0x0c; [0x46]);
    read_register_spec!(operation_mode: u8 = 0x00; [0x12]);
    write_register_spec!(write_operation_mode: u8 = 0x00; [0x12]);
    read_register_spec!(max_object_cnt: u8 = 0x00; [0x19]);
    write_register_spec!(write_max_object_cnt: u8 = 0x00; [0x19]);
    read_register_spec!(frame_subtraction: u8 = 0x00; [0x28]);
    write_register_spec!(write_frame_subtraction: u8 = 0x00; [0x28]);
    read_register_spec!(frame_period: u32 = 0x0c; [0x07, 0x08, 0x09]);
    write_register_spec!(write_frame_period: u32 = 0x0c; [0x07, 0x08, 0x09]);
    write_register_spec!(write_bank1_sync_updated: u8 = 0x01; [0x01]);
    write_register_spec!(write_bank0_sync_updated: u8 = 0x00; [0x01]);

    /// Writes all settings of a PAJ sensor, and has the sensor use them.
    ///
    /// # Errors
    /// Returns register transport errors. The sensor can have some of the settings then.
    pub async fn set_paj_settings(
        &self,
        port: Port,
        settings: &paj7025::Settings,
    ) -> crate::Result<()> {
        let (gain_1, gain_2) = settings.gain.registers();
        tokio::try_join!(
            self.write_resolution_x(port, settings.resolution_x.get()),
            self.write_resolution_y(port, settings.resolution_y.get()),
            self.write_gain_1(port, gain_1),
            self.write_gain_2(port, gain_2),
            self.write_exposure_time(port, settings.timing.exposure()),
            self.write_brightness_threshold(port, settings.brightness_threshold),
            self.write_noise_threshold(port, settings.noise_threshold),
            self.write_area_threshold_max(port, settings.areas.largest().get()),
            self.write_area_threshold_min(port, settings.areas.smallest()),
            self.write_operation_mode(port, settings.operation_mode.register()),
            self.write_max_object_cnt(port, settings.object_count.get()),
            self.write_frame_subtraction(port, settings.frame_subtraction.into()),
            self.write_frame_period(port, settings.timing.period().get()),
        )?;
        tokio::try_join!(
            self.write_bank1_sync_updated(port, 1),
            self.write_bank0_sync_updated(port, 1),
        )?;
        Ok(())
    }

    // PAG7665QN registers
    read_register_spec!(pag_chip_id: u16 = 0x00; [0x00, 0x01]);
    read_register_spec!(pag_fps: u8 = 0x00; [FRAME_RATE_REGISTER]);
    write_register_spec!(write_pag_fps: u8 = 0x00; [FRAME_RATE_REGISTER]);
    read_register_spec!(pag7665_exposure: u8 = 0x00; [EXPOSURE_REGISTER]);
    write_register_spec!(write_pag7665_exposure: u8 = 0x00; [EXPOSURE_REGISTER]);
    read_register_spec!(pag7665_gain: u8 = 0x00; [GAIN_REGISTER]);
    write_register_spec!(write_pag7665_gain: u8 = 0x00; [GAIN_REGISTER]);
    read_register_spec!(pag7665_area_lower: u16 = 0x00; AREA_MIN_REGISTERS);
    write_register_spec!(write_pag7665_area_lower: u16 = 0x00; AREA_MIN_REGISTERS);
    read_register_spec!(pag7665_area_upper: u16 = 0x00; AREA_MAX_REGISTERS);
    write_register_spec!(write_pag7665_area_upper: u16 = 0x00; AREA_MAX_REGISTERS);
    read_register_spec!(pag7665_light_threshold: u8 = 0x00; [LIGHT_THRESHOLD_REGISTER]);
    write_register_spec!(write_pag7665_light_threshold: u8 = 0x00; [LIGHT_THRESHOLD_REGISTER]);

    // PAG7665QN circle detection: R ratio bounds, then K ratio bounds.
    read_register_spec!(pag_circle_r_min: u8 = 0x00; [0x23]);
    write_register_spec!(write_pag_circle_r_min: u8 = 0x00; [0x23]);
    read_register_spec!(pag_circle_r_max: u8 = 0x00; [0x24]);
    write_register_spec!(write_pag_circle_r_max: u8 = 0x00; [0x24]);
    read_register_spec!(pag_circle_k_min: u8 = 0x00; [0x77]);
    write_register_spec!(write_pag_circle_k_min: u8 = 0x00; [0x77]);
    read_register_spec!(pag_circle_k_max: u8 = 0x00; [0x78]);
    write_register_spec!(write_pag_circle_k_max: u8 = 0x00; [0x78]);

    /// Writes the settings that a PAG7665QN tracks with.
    ///
    /// # Errors
    /// Returns register transport errors. The sensor can have some of the settings then.
    pub async fn set_pag7665_tracking(
        &self,
        port: Port,
        frame_rate: FrameRate,
        exposure: Exposure,
        gain: pag7665::Gain,
        light_threshold: u8,
        areas: pag7665::ObjectAreas,
    ) -> crate::Result<()> {
        tokio::try_join!(
            self.write_pag_fps(port, frame_rate.get()),
            self.write_pag7665_gain(port, gain.get()),
            self.write_pag7665_exposure(port, exposure.register()),
            self.write_pag7665_area_lower(port, areas.smallest()),
            self.write_pag7665_area_upper(port, areas.largest().get()),
            self.write_pag7665_light_threshold(port, light_threshold),
        )?;
        Ok(())
    }

    /// Writes the bounds of the R and K ratios that a PAG7665QN tells circles by.
    ///
    /// # Errors
    /// Returns register transport errors. The sensor can have some of the bounds then.
    pub async fn set_pag7665_circles(
        &self,
        port: Port,
        r: CircleRatio,
        k: CircleRatio,
    ) -> crate::Result<()> {
        tokio::try_join!(
            self.write_pag_circle_r_min(port, r.min()),
            self.write_pag_circle_r_max(port, r.max()),
            self.write_pag_circle_k_min(port, k.min()),
            self.write_pag_circle_k_max(port, k.max()),
        )?;
        Ok(())
    }
}
