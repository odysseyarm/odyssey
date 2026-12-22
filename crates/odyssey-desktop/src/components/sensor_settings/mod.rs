//! The settings of a device row: shot detection, sensor register tuning, and the transport mode
//! selector. The Screens page reads an ATS Lite1's exposure and gain through it.

mod exposure_rows;
mod field_issue;
mod gain_table;
mod general_config;
mod number_field;
mod op_status;
mod pag_sensor_panel;
mod pag_state;
mod paj_sensor_panel;
mod paj_state;
mod product_ids;
mod registers;
mod settings_form;
mod settings_panel;
mod tracker_exposure;
mod transport_mode_panel;

pub(crate) use exposure_rows::{exposure_preset, exposure_rows};
pub(crate) use settings_panel::{OpenScreens, SensorSettings};
pub(crate) use tracker_exposure::{
    ExposureGain, TrackerExposure, exposure_mode, has_tracker_exposure, mode_name, override_badge,
    read_live_exposure, read_tracker_exposure,
};
pub(crate) use transport_mode_panel::TransportModePanel;
