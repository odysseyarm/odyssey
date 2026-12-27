//! The settings of a device row: shot detection, sensor register tuning, and the transport mode
//! selector. The Screens page reads an ATS Lite1's exposure and gain through it.

mod brightness;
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

pub(crate) use brightness::stepped;
pub(crate) use exposure_rows::{exposure_rows, parse_exposure_gain};
pub(crate) use settings_panel::SensorSettings;
pub(crate) use tracker_exposure::{override_badge, override_label, read_live_exposure};
pub(crate) use transport_mode_panel::TransportModePanel;
