//! The Device Settings panel of a device row: impact settings, sensor register tuning, and the
//! transport mode selector.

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
mod transport_mode_panel;

pub(crate) use exposure_rows::{exposure_rows, group_preset};
pub(crate) use settings_panel::SensorSettings;
pub(crate) use transport_mode_panel::TransportModePanel;
