//! Diagnostics that Odyssey application firmware exposes as USB string descriptors.
//!
//! The host reads them with standard, device-recipient `GET_DESCRIPTOR` requests on endpoint
//! zero. The host does not claim an interface or open a tracker or dongle session. Older
//! firmware may stall these optional requests.
//!
//! Startup text starts with [`STARTUP_PREFIX`] and continues with a nonempty printable ASCII
//! status. Products choose and may reword their own milestones, so hosts display the text verbatim.
//! The one part a host may act on is [`STARTUP_READY`]. Nothing in the text proves that an image was
//! confirmed or that a firmware update succeeded. Bootloaders are outside this contract.

/// Index of the USB string descriptor that holds the running application's semantic version.
///
/// Since: Unreleased.
pub const VERSION_INDEX: u8 = 4;

/// Index of the USB string descriptor that holds the startup status.
///
/// Since: Unreleased.
pub const STARTUP_INDEX: u8 = 5;

/// Prefix that marks version 1 of the startup status text.
///
/// Since: Unreleased.
pub const STARTUP_PREFIX: &str = "odyssey-startup-v1:";

/// Follows the current milestone once the unit has started everything it needs to work.
///
/// Trackers and marker boards report it. The manufacturing page on the Odyssey website looks for
/// this exact text in the report from Desktop, so changing it makes working units fail that check.
///
/// Since: Unreleased.
pub const STARTUP_READY: &str = " [ready]";

/// Index of the USB string descriptor that holds the serial number from the product label, on
/// Lite1 and marker boards. The descriptor is optional.
///
/// The USB `iSerialNumber` remains the hardware identifier used for device discovery and pairing.
///
/// Since: Unreleased.
pub const PRODUCT_SERIAL_INDEX: u8 = 6;

/// Prefix of the product label descriptor. The label follows it as 1 to 64 printable ASCII bytes.
///
/// Since: Unreleased.
pub const PRODUCT_SERIAL_PREFIX: &str = "ODY-SN:";

/// Index of the USB string descriptor that holds the addresses of the crash that ended the previous
/// run, on ATS Lites. The descriptor is optional, and missing when there was no crash.
///
/// Since: Unreleased.
pub const CRASH_INDEX: u8 = 7;

/// Prefix that marks version 1 of the crash text. A nonempty printable ASCII text for Odyssey support
/// follows it, so hosts display it verbatim.
///
/// Since: Unreleased.
pub const CRASH_PREFIX: &str = "odyssey-crash-v1:";
