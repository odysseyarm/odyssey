/// Since: Odyssey Desktop 0.7.0.
pub const FIRMWARE_VERSION: [u32; 3] = odyssey_version::cargo_version!();
pub const FIRMWARE_VERSION_STRING: &str = odyssey_version::cargo_semver!();

/// Since: Odyssey Desktop 0.7.0.
pub fn device_id() -> [u8; 8] {
    let ficr = embassy_nrf::pac::FICR;
    let low = ficr.deviceid(0).read();
    let high = ficr.deviceid(1).read();
    let [a, b, c, d] = low.to_le_bytes();
    let [e, f, g, h] = high.to_le_bytes();
    [a, b, c, d, e, f, g, h]
}
