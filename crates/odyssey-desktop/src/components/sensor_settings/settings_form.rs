//! The text behind the Device Settings form, and the jobs that load it from and write it to a
//! device through the hub.
//!
//! Writes parse every field first, and a save flashes the settings only after every register
//! write succeeded.

use odyssey_hub_common::device::Device;
use odyssey_hub_server::{HubDevice, HubService, ImpactSetting};
use odyssey_protocol::v1::ShotDetectionModes;
use odyssey_protocol::{Port, paj7025};

use super::field_issue::{FieldIssue, invalid_status};
use super::general_config::{GeneralValues, general_parse, write_general_config};
use super::op_status::{NoHub, OpStatus, hub_failure};
use super::pag_state::{
    PagState, PagValues, pag_apply_to_device, pag_load_defaults, pag_load_from_device, pag_parse,
};
use super::paj_state::{
    PajState, paj_apply_to_device, paj_load_defaults, paj_load_from_device, paj_parse,
};
use super::product_ids::SensorFamily;

/// Factory value the form is filled with for both general config fields.
const DEFAULT_GENERAL_VALUE: &str = "25";

/// What a load or write needs to know about the device being edited: the device
/// as it is now and whether its sensors can be tuned, which depends on the
/// events link being up.
#[derive(Clone, PartialEq)]
pub(super) struct LoadTarget {
    pub(super) device: Device,
    pub(super) can_tune_sensors: bool,
}

impl LoadTarget {
    /// The sensor family to edit, if register access is available at all.
    pub(super) fn tunable_sensors(&self) -> Option<SensorFamily> {
        SensorFamily::for_product(self.device.product_id).filter(|_| self.can_tune_sensors)
    }
}

/// A complete sensor snapshot, parsed before the first device write.
///
/// Reading the form between RPCs would mix later edits into an in-flight save, or apply
/// general or near-field settings before discovering an invalid wide-field value.
enum SensorValues {
    Paj {
        near_field: paj7025::Settings,
        wide_field: paj7025::Settings,
    },
    Pag(PagValues),
}

impl SensorValues {
    fn parse(
        sensors: Option<SensorFamily>,
        near_field: &PajState,
        wide_field: &PajState,
        pag: &PagState,
    ) -> Result<Option<Self>, Vec<FieldIssue>> {
        match sensors {
            None => Ok(None),
            Some(SensorFamily::Paj) => Ok(Some(Self::Paj {
                near_field: paj_parse(near_field)?,
                wide_field: paj_parse(wide_field)?,
            })),
            Some(SensorFamily::Pag) => Ok(Some(Self::Pag(pag_parse(pag)?))),
        }
    }
}

/// Everything behind the settings form, as the text the user sees and edits.
#[derive(Default)]
pub(super) struct SettingsForm {
    /// `None` until it was read.
    pub(super) shot_detection: Option<ShotDetectionModes>,
    pub(super) impact_threshold: String,
    pub(super) suppress_ms: String,
    pub(super) paj_near_field: PajState,
    pub(super) paj_wide_field: PajState,
    pub(super) pag: PagState,
    pub(super) status: OpStatus,
    pub(super) loading: bool,
    pub(super) hydrated: bool,
}
/// Keeps the first failure of a load. A later read succeeding does not make the
/// form trustworthy, and reporting "Loaded" over a failed read is how stale
/// values end up being flashed back onto the device.
fn record_failure(
    failure: &mut Option<OpStatus>,
    log_context: &str,
    action: &str,
    error: &eros::ErrorUnion,
) {
    tracing::error!("{log_context}: {error:#}");
    failure.get_or_insert(hub_failure(action, error));
}

fn write_failure(log_context: &str, action: &str, error: &eros::ErrorUnion) -> OpStatus {
    tracing::error!("{log_context}: {error:#}");
    hub_failure(action, error)
}

/// The device settings a load read, as form text. Empty where the read failed.
struct GeneralFields {
    shot_detection: Option<ShotDetectionModes>,
    impact_threshold: String,
    suppress_ms: String,
}

enum SensorFields {
    Paj {
        near_field: Box<PajState>,
        wide_field: Box<PajState>,
    },
    Pag(PagState),
}

/// A load that is ready to run off the UI thread.
pub(super) struct LoadJob {
    service: Option<HubService>,
    device: Device,
    sensors_only: bool,
    sensors: Option<SensorFamily>,
}

/// What a load found, to be applied to the form on the UI thread.
pub(super) struct LoadOutcome {
    general: Option<GeneralFields>,
    sensors: Option<Result<SensorFields, ()>>,
    sensors_family: Option<SensorFamily>,
    failure: Option<OpStatus>,
}

/// A write that is ready to run off the UI thread.
pub(super) struct WriteJob {
    service: Option<HubService>,
    device: Device,
    general: GeneralValues,
    sensors: Option<SensorValues>,
    persist: bool,
}

impl SettingsForm {
    fn parse_general(&self) -> Result<GeneralValues, Vec<FieldIssue>> {
        general_parse(
            self.shot_detection.as_ref(),
            &self.impact_threshold,
            &self.suppress_ms,
        )
    }

    /// The issues in the general fields, empty when they are all valid.
    pub(super) fn general_issues(&self) -> Vec<FieldIssue> {
        self.parse_general().err().unwrap_or_default()
    }

    /// Whether any field the device would receive is invalid.
    pub(super) fn has_invalid_input(&self, sensors: Option<SensorFamily>) -> bool {
        let sensor_issue_count = match sensors {
            None => 0,
            Some(SensorFamily::Paj) => {
                paj_parse(&self.paj_near_field)
                    .err()
                    .map_or(0, |issues| issues.len())
                    + paj_parse(&self.paj_wide_field)
                        .err()
                        .map_or(0, |issues| issues.len())
            }
            Some(SensorFamily::Pag) => pag_parse(&self.pag).err().map_or(0, |issues| issues.len()),
        };
        !self.general_issues().is_empty() || sensor_issue_count > 0
    }

    /// Fills the form with factory values. Nothing reaches the device.
    pub(super) fn restore_defaults(&mut self, sensors: Option<SensorFamily>) {
        if self.loading {
            return;
        }
        if let Some(modes) = &mut self.shot_detection
            && let Some(&default) = modes.available.first()
        {
            modes.selected = default;
        }
        self.impact_threshold = DEFAULT_GENERAL_VALUE.into();
        self.suppress_ms = DEFAULT_GENERAL_VALUE.into();
        match sensors {
            None => {}
            Some(SensorFamily::Paj) => {
                self.paj_near_field = paj_load_defaults(Port::Nf);
                self.paj_wide_field = paj_load_defaults(Port::Wf);
            }
            Some(SensorFamily::Pag) => self.pag = pag_load_defaults(),
        }
        self.hydrated = true;
        self.status = OpStatus::Done(
            "Defaults filled in. To use them, select Try without saving or Save tracker settings."
                .into(),
        );
    }

    /// Marks the form busy and describes what to read from the device.
    pub(super) fn start_load(
        &mut self,
        target: &LoadTarget,
        service: Option<HubService>,
        sensors_only: bool,
    ) -> LoadJob {
        self.loading = true;
        self.status = OpStatus::Busy("Reading current settings…".into());
        LoadJob {
            service,
            device: target.device.clone(),
            sensors_only,
            sensors: target.tunable_sensors(),
        }
    }

    /// Applies what a load found.
    pub(super) fn finish_load(&mut self, outcome: LoadOutcome) {
        if let Some(general) = outcome.general {
            self.shot_detection = general.shot_detection;
            self.impact_threshold = general.impact_threshold;
            self.suppress_ms = general.suppress_ms;
        }
        match outcome.sensors {
            Some(Ok(SensorFields::Paj {
                near_field,
                wide_field,
            })) => {
                self.paj_near_field = *near_field;
                self.paj_wide_field = *wide_field;
            }
            Some(Ok(SensorFields::Pag(state))) => {
                self.pag = state;
            }
            // A failed reload must not leave an apparently valid stale sensor
            // snapshot available for the next save.
            Some(Err(())) => match outcome.sensors_family {
                Some(SensorFamily::Paj) => {
                    self.paj_near_field = PajState::default();
                    self.paj_wide_field = PajState::default();
                }
                Some(SensorFamily::Pag) => {
                    self.pag = PagState::default();
                }
                None => {}
            },
            None => {}
        }
        self.hydrated = true;
        self.status = outcome
            .failure
            .unwrap_or(OpStatus::Done("Current settings loaded".into()));
        self.loading = false;
    }

    /// Parses the whole form into one snapshot, so later edits cannot reach
    /// an in-flight save. `persist` adds the flash step, so "Save" and "Try
    /// without saving" cannot drift apart in what they send to the device.
    /// `None` when the form is invalid, and the status then says so.
    pub(super) fn start_write(
        &mut self,
        target: &LoadTarget,
        service: Option<HubService>,
        persist: bool,
    ) -> Option<WriteJob> {
        self.loading = true;
        self.status = OpStatus::Busy(
            if persist {
                "Saving tracker settings…"
            } else {
                "Trying new settings…"
            }
            .into(),
        );
        let snapshot = self.parse_general().and_then(|general| {
            SensorValues::parse(
                target.tunable_sensors(),
                &self.paj_near_field,
                &self.paj_wide_field,
                &self.pag,
            )
            .map(|sensors| (general, sensors))
        });
        match snapshot {
            Ok((general, sensors)) => Some(WriteJob {
                service,
                device: target.device.clone(),
                general,
                sensors,
                persist,
            }),
            Err(issues) => {
                self.status = invalid_status(&issues);
                self.loading = false;
                None
            }
        }
    }

    pub(super) fn finish_write(&mut self, status: OpStatus) {
        self.status = status;
        self.loading = false;
    }
}

/// Reads every requested setting from the device.
pub(super) async fn read_from_device(job: LoadJob) -> LoadOutcome {
    let mut failure = None;
    let device = job.service.map(|service| service.device(job.device.uuid));
    let general = if job.sensors_only {
        None
    } else {
        Some(read_general(device.as_ref(), &mut failure).await)
    };
    let sensors = match job.sensors {
        None => None,
        Some(family) => Some(match read_sensors(device.as_ref(), family).await {
            Ok(fields) => Ok(fields),
            Err(error) => {
                record_failure(
                    &mut failure,
                    "reading sensor settings",
                    "read the camera settings",
                    &error,
                );
                Err(())
            }
        }),
    };
    LoadOutcome {
        general,
        sensors,
        sensors_family: job.sensors,
        failure,
    }
}

async fn read_general(device: Option<&HubDevice>, failure: &mut Option<OpStatus>) -> GeneralFields {
    let mut fields = GeneralFields {
        shot_detection: None,
        impact_threshold: String::new(),
        suppress_ms: String::new(),
    };
    let Some(device) = device else {
        record_failure(
            failure,
            "reading impact threshold",
            "read the impact threshold",
            &NoHub.into(),
        );
        return fields;
    };
    match device.shot_detection_modes().await {
        Ok(modes) => fields.shot_detection = Some(modes),
        Err(error) => record_failure(
            failure,
            "reading shot detection mode",
            "read the shot detection mode",
            &error.into(),
        ),
    }
    match device.impact_setting(ImpactSetting::Threshold).await {
        Ok(value) => fields.impact_threshold = value.to_string(),
        Err(error) => record_failure(
            failure,
            "reading impact threshold",
            "read the impact threshold",
            &error.into(),
        ),
    }
    match device.impact_setting(ImpactSetting::SuppressMs).await {
        Ok(value) => fields.suppress_ms = value.to_string(),
        Err(error) => record_failure(
            failure,
            "reading shot detection delay",
            "read the shot detection delay",
            &error.into(),
        ),
    }
    fields
}

async fn read_sensors(
    device: Option<&HubDevice>,
    sensors: SensorFamily,
) -> eros::Result<SensorFields> {
    let device = device.ok_or(NoHub)?;
    match sensors {
        SensorFamily::Paj => {
            let near_field = paj_load_from_device(device, Port::Nf).await;
            let wide_field = paj_load_from_device(device, Port::Wf).await;
            match (near_field, wide_field) {
                (Ok(near_field), Ok(wide_field)) => Ok(SensorFields::Paj {
                    near_field: Box::new(near_field),
                    wide_field: Box::new(wide_field),
                }),
                (Err(error), _) | (_, Err(error)) => Err(error),
            }
        }
        SensorFamily::Pag => Ok(SensorFields::Pag(pag_load_from_device(device).await?)),
    }
}

/// Writes a snapshot to the device. Both outcomes are a status for
/// the user, and the error side is the early-exit path.
pub(super) async fn write_to_device(job: WriteJob) -> OpStatus {
    try_write(job).await.unwrap_or_else(|failed| failed)
}

async fn try_write(job: WriteJob) -> Result<OpStatus, OpStatus> {
    let not_connected = |log_context, action| write_failure(log_context, action, &NoHub.into());
    let device = job
        .service
        .ok_or_else(|| not_connected("writing general config", "change the general settings"))?
        .device(job.device.uuid);
    // The hub rejects group-controlled registers before any other PAG or general setting changes.
    write_sensors(&device, job.sensors).await?;

    write_general_config(&device, job.general)
        .await
        .map_err(|error| {
            write_failure(
                "writing general config",
                "change the general settings",
                &error,
            )
        })?;

    // Flash last: it persists whatever the device currently holds, so it
    // must only run once every write above has succeeded.
    if !job.persist {
        return Ok(OpStatus::Done(
            "Trying new settings. To go back to the saved settings, turn the tracker off and back on.".into(),
        ));
    }
    device.flash_settings().await.map_err(|error| {
        write_failure(
            "flashing settings",
            "save the tracker settings",
            &error.into(),
        )
    })?;
    Ok(OpStatus::Done("Tracker settings saved".into()))
}

async fn write_sensors(device: &HubDevice, sensors: Option<SensorValues>) -> Result<(), OpStatus> {
    let sensor_failure = |error: eros::ErrorUnion| {
        write_failure(
            "writing sensor settings",
            "change the camera settings",
            &error,
        )
    };
    match sensors {
        None => {}
        Some(SensorValues::Paj {
            near_field,
            wide_field,
        }) => {
            for (port, values) in [(Port::Nf, near_field), (Port::Wf, wide_field)] {
                paj_apply_to_device(device, port, &values)
                    .await
                    .map_err(sensor_failure)?;
            }
        }
        Some(SensorValues::Pag(values)) => {
            pag_apply_to_device(device, &values)
                .await
                .map_err(sensor_failure)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::ShotDetectionMode;

    use super::super::field_issue::test_support::issues;
    use super::super::paj_state::PAJ_EXPOSURE;
    use super::*;

    #[test]
    fn the_defaults_choose_the_trackers_default_shot_detection_mode() {
        let both = [ShotDetectionMode::Threshold, ShotDetectionMode::Smart];
        for (before, after) in [
            (
                Some(ShotDetectionModes::from_saved(Some(1), both)),
                Some(ShotDetectionModes::from_saved(None, both)),
            ),
            (None, None),
        ] {
            let mut form = SettingsForm {
                shot_detection: before,
                ..SettingsForm::default()
            };
            form.restore_defaults(None);
            assert_eq!(form.shot_detection, after);
        }
    }

    #[test]
    fn invalid_wide_field_rejects_the_complete_sensor_snapshot() {
        let near_field = paj_load_defaults(Port::Nf);
        let mut wide_field = paj_load_defaults(Port::Wf);
        wide_field.exposure_time = "65536".into();
        let found = issues(SensorValues::parse(
            Some(SensorFamily::Paj),
            &near_field,
            &wide_field,
            &PagState::default(),
        ));
        assert_eq!(
            found.iter().map(|issue| issue.field).collect::<Vec<_>>(),
            [PAJ_EXPOSURE]
        );
    }

    #[test]
    fn only_active_sensor_family_is_parsed() {
        assert!(matches!(
            SensorValues::parse(
                None,
                &PajState::default(),
                &PajState::default(),
                &PagState::default()
            ),
            Ok(None)
        ));
        let pag = pag_load_defaults();
        assert!(matches!(
            SensorValues::parse(
                Some(SensorFamily::Pag),
                &PajState::default(),
                &PajState::default(),
                &pag,
            ),
            Ok(Some(SensorValues::Pag(_)))
        ));
        let mut invalid_pag = pag;
        invalid_pag.fps = "0".into();
        assert!(
            SensorValues::parse(
                Some(SensorFamily::Pag),
                &PajState::default(),
                &PajState::default(),
                &invalid_pag,
            )
            .is_err()
        );
    }
}
