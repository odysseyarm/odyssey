//! DFU-mode side of the protocol, run by the bootloader.
use core::cell::Cell;

#[cfg(feature = "embassy-boot")]
use embassy_boot::{BlockingFirmwareUpdater, FirmwareUpdaterError};
use embassy_usb::control::{InResponse, OutResponse, Recipient, RequestType};
use embassy_usb::driver::Driver;
use embassy_usb::types::{InterfaceNumber, StringIndex};
use embassy_usb::{Builder, FunctionBuilder, Handler};
#[cfg(feature = "embassy-boot")]
use embedded_storage::nor_flash::{NorFlash, NorFlashErrorKind};
#[cfg(feature = "integrity")]
use firmware_image::{Component, DFU_HEADER_LEN, DfuVerifier};

use crate::Reset;
use crate::consts::{
    APPN_SPEC_SUBCLASS_DFU, DESC_DFU_FUNCTIONAL, DFU_PROTOCOL_DFU, DfuAttributes, Request, State,
    Status, USB_CLASS_APPN_SPEC,
};

/// Image a DFU download is written to, selected by the interface alternate setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DfuTarget {
    /// Application core bank A (direct XIP).
    AppBankA,
    /// Application core bank B (direct XIP).
    AppBankB,
    /// Network core (swap-based, forwarded via IPC).
    NetCore,
    /// Stage2 bootloader (swap-based self-update).
    Bootloader,
}

/// Writes downloaded firmware to its selected target.
pub trait FirmwareWriter {
    /// Smallest flash write the target accepts, in bytes.
    const WRITE_SIZE: usize;
    /// Failure converted to the DFU status the host sees.
    type Error: Into<Status>;

    /// Writes `data` at `offset` within the image for `target`.
    ///
    /// # Errors
    /// Returns the writer's error when the flash write fails or the range is invalid.
    fn write_for_target(
        &mut self,
        target: DfuTarget,
        offset: usize,
        data: &[u8],
    ) -> Result<(), Self::Error>;

    /// Image role the integrity header of a download for `target` must carry.
    ///
    /// `None` accepts a raw image: no header is expected, nothing is verified and
    /// [`Self::write_integrity_header`] is not called.
    #[cfg(feature = "integrity")]
    fn component_for_target(&self, target: DfuTarget) -> Option<Component>;

    /// Writes integrity metadata used by image verifiers.
    #[cfg(feature = "integrity")]
    fn write_integrity_header(
        &mut self,
        _target: DfuTarget,
        _header: &[u8; DFU_HEADER_LEN],
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Makes the completed image for `target` the one to boot or install.
    ///
    /// # Errors
    /// Returns the writer's error when the boot state cannot be updated.
    fn mark_updated_for_target(&mut self, target: DfuTarget) -> Result<(), Self::Error>;
}

#[cfg(feature = "embassy-boot")]
impl<DFU: NorFlash, STATE: NorFlash> FirmwareWriter for BlockingFirmwareUpdater<'_, DFU, STATE> {
    const WRITE_SIZE: usize = DFU::WRITE_SIZE;
    type Error = FirmwareUpdaterError;

    fn write_for_target(
        &mut self,
        _target: DfuTarget,
        offset: usize,
        data: &[u8],
    ) -> Result<(), Self::Error> {
        if offset == 0 {
            // The updater doesn't erase the sector it erased last. That is this one if the
            // download before was aborted in it.
            self.erase_dfu(0, DFU::ERASE_SIZE as u32)?;
        }
        self.write_firmware(offset, data)
    }

    #[cfg(feature = "integrity")]
    fn component_for_target(&self, _target: DfuTarget) -> Option<Component> {
        None
    }

    fn mark_updated_for_target(&mut self, _target: DfuTarget) -> Result<(), Self::Error> {
        self.mark_updated()
    }
}

impl From<()> for Status {
    fn from((): ()) -> Self {
        Status::ErrWrite
    }
}

#[repr(align(32))]
struct AlignedBuffer<const N: usize>([u8; N]);

/// DFU-mode state machine and USB control handler; [`usb_dfu`] registers it.
#[expect(
    missing_debug_implementations,
    reason = "contains a generic firmware writer and reset implementation"
)]
pub struct Control<'d, WRITER: FirmwareWriter, RST: Reset, const BLOCK_SIZE: usize> {
    writer: WRITER,
    attrs: DfuAttributes,
    state: State,
    status: Status,
    offset: usize,
    wire_block: u16,
    written_offset: usize,
    target_changed_during_download: bool,
    pending: usize,
    buf: AlignedBuffer<BLOCK_SIZE>,
    reset: RST,
    /// Alternate setting the host selected last. The USB stack selects 0 again after a bus reset.
    alternate: u8,
    active_bank_is_a: bool,
    single_bank_capacity: Option<usize>,
    app_string: Option<StringIndex>,
    net_string: Option<StringIndex>,
    bootloader_string: Option<StringIndex>,
    app_label: &'static str,
    bootloader_label: &'static str,
    firmware_version: Option<&'static str>,
    firmware_version_string: Option<(StringIndex, &'static str)>,
    diagnostics: [Option<(u8, &'d str)>; 2],
    download_started_flag: Option<&'d Cell<bool>>,
    interface: Option<InterfaceNumber>,
    #[cfg(feature = "integrity")]
    verifier: Option<DfuVerifier>,
    #[cfg(feature = "integrity")]
    header: [u8; DFU_HEADER_LEN],
    #[cfg(feature = "integrity")]
    component_override: Option<Component>,
}

impl<'d, WRITER: FirmwareWriter, RST: Reset, const BLOCK_SIZE: usize>
    Control<'d, WRITER, RST, BLOCK_SIZE>
{
    /// The default download target is the app bank that is not running, per `active_bank_is_a`.
    pub fn new(writer: WRITER, attrs: DfuAttributes, reset: RST, active_bank_is_a: bool) -> Self {
        Self {
            writer,
            attrs,
            state: State::DfuIdle,
            status: Status::Ok,
            offset: 0,
            wire_block: 0,
            written_offset: 0,
            target_changed_during_download: false,
            pending: 0,
            buf: AlignedBuffer([0; BLOCK_SIZE]),
            reset,
            alternate: 0,
            active_bank_is_a,
            single_bank_capacity: None,
            app_string: None,
            net_string: None,
            bootloader_string: None,
            app_label: "APP",
            bootloader_label: "BOOTLOADER",
            firmware_version: None,
            firmware_version_string: None,
            diagnostics: [None; 2],
            download_started_flag: None,
            interface: None,
            #[cfg(feature = "integrity")]
            verifier: None,
            #[cfg(feature = "integrity")]
            header: [0; DFU_HEADER_LEN],
            #[cfg(feature = "integrity")]
            component_override: None,
        }
    }

    /// Exposes one writable application at alternate setting 0.
    ///
    /// The capacity excludes any metadata and is enforced against the padded writes.
    ///
    /// # Panics
    ///
    /// Panics if the USB block size is zero or not flash-write aligned.
    pub fn new_single_bank(
        writer: WRITER,
        attrs: DfuAttributes,
        reset: RST,
        capacity: usize,
        #[cfg(feature = "integrity")] component: Component,
    ) -> Self {
        assert!(BLOCK_SIZE != 0 && BLOCK_SIZE.is_multiple_of(WRITER::WRITE_SIZE));
        let mut control = Self::new(writer, attrs, reset, false);
        control.single_bank_capacity = Some(capacity);
        #[cfg(feature = "integrity")]
        {
            control.component_override = Some(component);
        }
        control
    }

    /// Sets the string descriptors for alt settings 0 (labelled `app_label`), 1 (NET) and 2 (bootloader).
    /// [`usb_dfu`] calls this.
    pub fn set_interface_strings(
        &mut self,
        app_string: StringIndex,
        net_string: StringIndex,
        bootloader_string: StringIndex,
        app_label: &'static str,
    ) {
        self.app_string = Some(app_string);
        self.net_string = Some(net_string);
        self.bootloader_string = Some(bootloader_string);
        self.app_label = app_label;
    }

    /// Overrides the alt 2 string with one carrying this bootloader's version,
    /// e.g. `concat!("BOOTLOADER ", env!("CARGO_PKG_VERSION"))`.
    ///
    /// The host reads this to decide whether the installed bootloader predates
    /// the one in the firmware manifest. A bootloader that keeps the default
    /// label reports no version, and the host treats it as older than
    /// anything: bootloaders built without this call report the same label.
    pub fn set_bootloader_label(&mut self, label: &'static str) {
        self.bootloader_label = label;
    }

    /// Exposes full software `SemVer` through a USB string descriptor.
    pub fn set_firmware_version(&mut self, version: &'static str) {
        self.firmware_version = Some(version);
    }

    /// Serves two extra string descriptors at fixed indices. [`usb_dfu`] allocates them after the
    /// interface strings and panics if the builder hands out different indices, since hosts
    /// read them by number.
    pub fn set_diagnostic_strings(&mut self, strings: [(u8, &'d str); 2]) {
        self.diagnostics = strings.map(Some);
    }

    /// Registers a flag that is set on any addressed DNLOAD request when `CAN_DOWNLOAD` is
    /// enabled.
    ///
    /// The flag is set before the request's contents are validated or written, including for
    /// empty or rejected downloads. This handler never clears it, including on Abort, USB reset,
    /// errors or alt changes. Register it before serving requests. Registration leaves the flag's
    /// current value unchanged.
    pub fn set_download_started_flag(&mut self, flag: &'d Cell<bool>) {
        self.download_started_flag = Some(flag);
    }

    /// Image a download is for.
    fn target(&self) -> DfuTarget {
        match self.alternate {
            1 => DfuTarget::NetCore,
            2 => DfuTarget::Bootloader,
            // The app bank that is not running.
            _ if self.active_bank_is_a => DfuTarget::AppBankB,
            _ => DfuTarget::AppBankA,
        }
    }

    /// Forgets the download. The next one is for the alternate setting that is selected, as USB
    /// keeps it selected too.
    fn reset_state(&mut self) {
        self.state = State::DfuIdle;
        self.status = Status::Ok;
        self.offset = 0;
        self.wire_block = 0;
        self.written_offset = 0;
        self.pending = 0;
        self.target_changed_during_download = false;
        self.verifier_reset();
    }

    fn verifier_reset(&mut self) {
        #[cfg(feature = "integrity")]
        {
            self.verifier = None;
            self.header = [0; DFU_HEADER_LEN];
        }
    }

    fn write_aligned(&mut self, len: usize) -> Result<(), Status> {
        let end = self
            .written_offset
            .checked_add(len)
            .ok_or(Status::ErrAddress)?;
        if self
            .single_bank_capacity
            .is_some_and(|capacity| end > capacity)
        {
            return Err(Status::ErrAddress);
        }
        self.writer
            .write_for_target(self.target(), self.written_offset, &self.buf.0[..len])
            .map_err(Into::into)?;
        self.written_offset = end;
        Ok(())
    }

    fn write_download(&mut self, mut data: &[u8]) -> Result<(), Status> {
        let chunk_capacity = BLOCK_SIZE - BLOCK_SIZE % WRITER::WRITE_SIZE;
        if chunk_capacity == 0 {
            return Err(Status::ErrAddress);
        }
        while !data.is_empty() {
            let take = data.len().min(BLOCK_SIZE - self.pending);
            if take == 0 {
                return Err(Status::ErrAddress);
            }
            self.buf.0[self.pending..self.pending + take].copy_from_slice(&data[..take]);
            self.pending += take;
            data = &data[take..];
            let writable = self.pending.min(chunk_capacity);
            let writable = writable - writable % WRITER::WRITE_SIZE;
            if writable != 0 {
                self.write_aligned(writable)?;
                self.pending -= writable;
                self.buf.0.copy_within(writable..writable + self.pending, 0);
            }
        }
        Ok(())
    }

    fn flush_pending(&mut self) -> Result<(), Status> {
        if self.pending == 0 {
            return Ok(());
        }
        let padded = self
            .pending
            .checked_add(WRITER::WRITE_SIZE - 1)
            .ok_or(Status::ErrAddress)?
            / WRITER::WRITE_SIZE
            * WRITER::WRITE_SIZE;
        if padded > BLOCK_SIZE {
            return Err(Status::ErrAddress);
        }
        self.buf.0[self.pending..padded].fill(0xff);
        self.write_aligned(padded)?;
        self.pending = 0;
        Ok(())
    }

    #[cfg(feature = "integrity")]
    fn expected_component(&self) -> Option<Component> {
        self.component_override
            .or_else(|| self.writer.component_for_target(self.target()))
    }

    fn finish_download(&mut self) -> Result<(), Status> {
        if self.offset == 0 {
            return Err(Status::ErrNotDone);
        }
        #[cfg(feature = "integrity")]
        let raw = self.expected_component().is_none();
        #[cfg(feature = "integrity")]
        if !raw {
            self.verifier
                .take()
                .ok_or(Status::ErrVerify)?
                .finish()
                .map_err(|_| Status::ErrVerify)?;
        }
        self.flush_pending()?;
        #[cfg(feature = "integrity")]
        if !raw {
            self.writer
                .write_integrity_header(self.target(), &self.header)
                .map_err(Into::into)?;
        }
        self.writer
            .mark_updated_for_target(self.target())
            .map_err(Into::into)
    }

    fn addressed_to_us(&self, req: &embassy_usb::control::Request) -> bool {
        (req.request_type, req.recipient) == (RequestType::Class, Recipient::Interface)
            && self
                .interface
                .is_some_and(|iface| req.index == u16::from(u8::from(iface)))
    }
}

#[cfg(feature = "embassy-boot")]
impl From<FirmwareUpdaterError> for Status {
    fn from(e: FirmwareUpdaterError) -> Self {
        match e {
            FirmwareUpdaterError::Flash(e) => match e {
                NorFlashErrorKind::NotAligned => Status::ErrWrite,
                NorFlashErrorKind::OutOfBounds => Status::ErrAddress,
                _ => Status::ErrUnknown,
            },
            FirmwareUpdaterError::BadState => Status::ErrUnknown,
            _ => Status::ErrVerify,
        }
    }
}

impl<WRITER: FirmwareWriter, RST: Reset, const BLOCK_SIZE: usize> Handler
    for Control<'_, WRITER, RST, BLOCK_SIZE>
{
    fn set_alternate_setting(&mut self, interface: InterfaceNumber, alternate: u8) {
        if self.interface != Some(interface) {
            return;
        }
        if self.state != State::DfuIdle {
            // Refuses the next block, which would go to another image than the ones before it.
            self.target_changed_during_download = true;
        }
        if self.single_bank_capacity.is_some() && alternate != 0 {
            return;
        }
        self.alternate = alternate;
        info!("Alt setting {} selected: {:?}", alternate, self.target());
    }

    fn get_string(&mut self, index: StringIndex, _lang_id: u16) -> Option<&str> {
        if let Some(version) = firmware_version_string(index, self.firmware_version_string) {
            return Some(version);
        }
        for (expected, text) in self.diagnostics.iter().flatten() {
            if *expected == u8::from(index) {
                return Some(*text);
            }
        }
        if let Some(app_idx) = self.app_string
            && index == app_idx
        {
            return Some(self.app_label);
        }

        if let Some(net_idx) = self.net_string
            && index == net_idx
        {
            return Some("NET");
        }

        if let Some(bootloader_idx) = self.bootloader_string
            && index == bootloader_idx
        {
            return Some(self.bootloader_label);
        }

        None
    }

    fn control_out(
        &mut self,
        req: embassy_usb::control::Request,
        data: &[u8],
    ) -> Option<OutResponse> {
        if !self.addressed_to_us(&req) {
            debug!("Unknown out request: {:?}", req);
            return None;
        }
        match Request::try_from(req.request) {
            Ok(Request::Abort) => {
                info!("Abort requested");
                self.reset_state();
                Some(OutResponse::Accepted)
            }
            Ok(Request::Dnload) if self.attrs.contains(DfuAttributes::CAN_DOWNLOAD) => {
                if let Some(flag) = self.download_started_flag {
                    flag.set(true);
                }
                if data.len() > BLOCK_SIZE || data.len() != req.length as usize {
                    self.status = Status::ErrAddress;
                    self.state = State::Error;
                    self.verifier_reset();
                    return Some(OutResponse::Rejected);
                }
                let starting = self.state == State::DfuIdle;
                if (starting && req.value != 0)
                    || (!starting
                        && (self.state != State::Download
                            || req.value != self.wire_block
                            || self.target_changed_during_download))
                {
                    self.status = Status::ErrAddress;
                    self.state = State::Error;
                    self.verifier_reset();
                    return Some(OutResponse::Rejected);
                }
                if starting {
                    self.offset = 0;
                    self.wire_block = 0;
                    self.state = State::Download;
                }

                if data.is_empty() {
                    match self.finish_download() {
                        Ok(()) => {
                            self.reset_state();
                            self.status = Status::Ok;
                            self.state = State::ManifestSync;
                        }
                        Err(status) => {
                            self.verifier_reset();
                            self.state = State::Error;
                            self.status = status;
                        }
                    }
                } else {
                    #[cfg(feature = "integrity")]
                    let component = self.expected_component();
                    #[cfg(feature = "integrity")]
                    let payload = if let (Some(component), true) = (component, self.wire_block == 0)
                    {
                        if data.len() < DFU_HEADER_LEN {
                            self.status = Status::ErrVerify;
                            self.state = State::Error;
                            return Some(OutResponse::Rejected);
                        }
                        self.header.copy_from_slice(&data[..DFU_HEADER_LEN]);
                        match DfuVerifier::new(component, &self.header) {
                            Ok(verifier)
                                if self.single_bank_capacity.is_none_or(|capacity| {
                                    usize::try_from(verifier.image_size())
                                        .is_ok_and(|size| size <= capacity)
                                }) =>
                            {
                                self.verifier = Some(verifier);
                            }
                            Ok(_) => {
                                self.status = Status::ErrAddress;
                                self.state = State::Error;
                                return Some(OutResponse::Rejected);
                            }
                            Err(_) => {
                                self.status = Status::ErrVerify;
                                self.state = State::Error;
                                return Some(OutResponse::Rejected);
                            }
                        }
                        &data[DFU_HEADER_LEN..]
                    } else {
                        data
                    };
                    #[cfg(not(feature = "integrity"))]
                    let payload = data;
                    let Some(next_offset) = self.offset.checked_add(payload.len()) else {
                        self.verifier_reset();
                        self.status = Status::ErrAddress;
                        self.state = State::Error;
                        return Some(OutResponse::Rejected);
                    };
                    if self
                        .single_bank_capacity
                        .is_some_and(|capacity| next_offset > capacity)
                    {
                        self.verifier_reset();
                        self.status = Status::ErrAddress;
                        self.state = State::Error;
                        return Some(OutResponse::Rejected);
                    }
                    #[cfg(feature = "integrity")]
                    if component.is_some() {
                        let Some(verifier) = self.verifier.as_mut() else {
                            self.status = Status::ErrVerify;
                            self.state = State::Error;
                            return Some(OutResponse::Rejected);
                        };
                        let expected = usize::try_from(verifier.image_size()).unwrap_or(usize::MAX);
                        if next_offset > expected || verifier.update(payload).is_err() {
                            self.verifier_reset();
                            self.status = Status::ErrVerify;
                            self.state = State::Error;
                            return Some(OutResponse::Rejected);
                        }
                    }
                    match self.write_download(payload) {
                        Ok(()) => {
                            self.offset = next_offset;
                            let Some(next_block) = self.wire_block.checked_add(1) else {
                                self.verifier_reset();
                                self.status = Status::ErrAddress;
                                self.state = State::Error;
                                return Some(OutResponse::Rejected);
                            };
                            self.wire_block = next_block;
                            self.status = Status::Ok;
                            self.state = State::DlSync;
                        }
                        Err(status) => {
                            self.verifier_reset();
                            self.state = State::Error;
                            self.status = status;
                        }
                    }
                }
                Some(OutResponse::Accepted)
            }
            Ok(Request::Detach) if self.state == State::ManifestWaitReset => None,
            Ok(Request::Detach) => {
                self.state = State::Error;
                self.status = Status::ErrStalledPkt;
                Some(OutResponse::Rejected)
            }
            Ok(Request::ClrStatus) => {
                info!("Clear status requested");
                self.reset_state();
                Some(OutResponse::Accepted)
            }
            _ => None,
        }
    }

    fn control_in<'a>(
        &'a mut self,
        req: embassy_usb::control::Request,
        buf: &'a mut [u8],
    ) -> Option<InResponse<'a>> {
        if !self.addressed_to_us(&req) {
            debug!("Unknown in request: {:?}", req);
            return None;
        }
        match Request::try_from(req.request) {
            Ok(Request::GetStatus) => {
                let Some(buf) = buf.get_mut(..6) else {
                    return Some(InResponse::Rejected);
                };
                // DFU 1.1 table A.2.7: GETSTATUS in dfuMANIFEST-SYNC reports dfuMANIFEST;
                // the device then waits for reset because it is not manifestation tolerant.
                let reported = match self.state {
                    State::DlSync => {
                        self.state = State::Download;
                        State::Download
                    }
                    State::ManifestSync => {
                        self.state = State::ManifestWaitReset;
                        if self.attrs.contains(DfuAttributes::WILL_DETACH) {
                            self.reset.sys_reset();
                        }
                        State::Manifest
                    }
                    state => state,
                };

                // bStatus, bwPollTimeout = 0x000032 (50 ms, fixed), bState, iString = 0 (no vendor
                // error string).
                buf.copy_from_slice(&[self.status as u8, 0x32, 0x00, 0x00, reported as u8, 0x00]);
                Some(InResponse::Accepted(buf))
            }
            Ok(Request::GetState) => {
                let Some(buf) = buf.get_mut(..1) else {
                    return Some(InResponse::Rejected);
                };
                buf[0] = self.state as u8;
                Some(InResponse::Accepted(buf))
            }
            Ok(Request::Upload) if self.attrs.contains(DfuAttributes::CAN_UPLOAD) => {
                // Upload is not supported, although `FirmwareUpdater` could read the active
                // partition.
                Some(InResponse::Rejected)
            }
            _ => None,
        }
    }

    fn reset(&mut self) {
        if matches!(self.state, State::ManifestSync | State::ManifestWaitReset) {
            self.reset.sys_reset();
        } else {
            self.reset_state();
        }
    }
}

/// Adds the DFU-mode interface to `builder` and registers `handler` for it.
///
/// Manifestation reports `Manifest`. With `WILL_DETACH`, the handler requests the reset while
/// returning that response.
///
/// `func_modifier` can add function-level descriptors such as MSOS headers, for when DFU is part of
/// a composite USB device.
pub fn usb_dfu<'d, D: Driver<'d>, WRITER: FirmwareWriter, RST: Reset, const BLOCK_SIZE: usize>(
    builder: &mut Builder<'d, D>,
    handler: &'d mut Control<'d, WRITER, RST, BLOCK_SIZE>,
    func_modifier: impl Fn(&mut FunctionBuilder<'_, 'd, D>),
) {
    // Allocated before `builder.function()`, whose `FunctionBuilder` borrows `builder` mutably
    // until dropped.
    if let Some(version) = handler.firmware_version {
        handler.firmware_version_string = Some((builder.string(), version));
    }
    let inactive_str_idx = builder.string();
    let extra_strings = if handler.single_bank_capacity.is_some() {
        None
    } else {
        Some((builder.string(), builder.string()))
    };

    for (expected, _) in handler.diagnostics.iter().flatten() {
        let index = builder.string();
        assert_eq!(u8::from(index), *expected, "diagnostic string index moved");
    }

    let mut func = builder.function(
        USB_CLASS_APPN_SPEC,
        APPN_SPEC_SUBCLASS_DFU,
        DFU_PROTOCOL_DFU,
    );

    // Function-level descriptors such as MSOS headers, for when DFU is part of a composite USB
    // device.
    func_modifier(&mut func);

    // Alt 0: inactive app bank (APP_B when A is active, APP_A when B is active).
    // Alt 1: NET
    // Alt 2: BOOTLOADER
    if let Some((net_str_idx, bootloader_str_idx)) = extra_strings {
        let inactive_app_label = if handler.active_bank_is_a {
            "APP_B"
        } else {
            "APP_A"
        };
        handler.set_interface_strings(
            inactive_str_idx,
            net_str_idx,
            bootloader_str_idx,
            inactive_app_label,
        );
    } else {
        handler.app_string = Some(inactive_str_idx);
        handler.app_label = "APP";
    }
    let mut iface = func.interface();
    handler.interface = Some(iface.interface_number());

    // alt=0: Inactive application bank (download goes here)
    let mut alt = iface.alt_setting(
        USB_CLASS_APPN_SPEC,
        APPN_SPEC_SUBCLASS_DFU,
        DFU_PROTOCOL_DFU,
        Some(inactive_str_idx),
    );
    alt.descriptor(
        DESC_DFU_FUNCTIONAL,
        &[
            handler.attrs.bits(),
            0xc4,
            0x09, // wDetachTimeOut 0x09c4 = 2500 ms
            (BLOCK_SIZE & 0xff) as u8,
            ((BLOCK_SIZE & 0xff00) >> 8) as u8,
            0x10,
            0x01, // DFU 1.1
        ],
    );

    if let Some((net_str_idx, bootloader_str_idx)) = extra_strings {
        // alt=1: Network Core
        let mut alt = iface.alt_setting(
            USB_CLASS_APPN_SPEC,
            APPN_SPEC_SUBCLASS_DFU,
            DFU_PROTOCOL_DFU,
            Some(net_str_idx),
        );
        alt.descriptor(
            DESC_DFU_FUNCTIONAL,
            &[
                handler.attrs.bits(),
                0xc4,
                0x09,
                (BLOCK_SIZE & 0xff) as u8,
                ((BLOCK_SIZE & 0xff00) >> 8) as u8,
                0x10,
                0x01, // DFU 1.1
            ],
        );

        // alt=2: Bootloader (swap-based self-update)
        let mut alt = iface.alt_setting(
            USB_CLASS_APPN_SPEC,
            APPN_SPEC_SUBCLASS_DFU,
            DFU_PROTOCOL_DFU,
            Some(bootloader_str_idx),
        );
        alt.descriptor(
            DESC_DFU_FUNCTIONAL,
            &[
                handler.attrs.bits(),
                0xc4,
                0x09,
                (BLOCK_SIZE & 0xff) as u8,
                ((BLOCK_SIZE & 0xff00) >> 8) as u8,
                0x10,
                0x01, // DFU 1.1
            ],
        );
    }

    // The descriptor builders borrow `builder`; dropping them ends those borrows.
    #[expect(clippy::drop_non_drop, reason = "ends the builder borrows")]
    drop(iface);
    drop(func);
    builder.handler(handler);
}

fn firmware_version_string(
    index: StringIndex,
    version: Option<(StringIndex, &'static str)>,
) -> Option<&'static str> {
    match version {
        Some((version_index, version)) if index == version_index => Some(version),
        _ => None,
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    struct Sink;

    impl FirmwareWriter for Sink {
        const WRITE_SIZE: usize = 1;
        type Error = ();

        fn write_for_target(&mut self, _: DfuTarget, _: usize, _: &[u8]) -> Result<(), ()> {
            Ok(())
        }

        fn mark_updated_for_target(&mut self, _: DfuTarget) -> Result<(), ()> {
            Ok(())
        }

        #[cfg(feature = "integrity")]
        fn component_for_target(&self, _: DfuTarget) -> Option<Component> {
            None
        }
    }

    /// Keeps the target of the last write.
    struct Recorder<'a>(&'a Cell<Option<DfuTarget>>);

    impl FirmwareWriter for Recorder<'_> {
        const WRITE_SIZE: usize = 1;
        type Error = ();

        fn write_for_target(&mut self, target: DfuTarget, _: usize, _: &[u8]) -> Result<(), ()> {
            self.0.set(Some(target));
            Ok(())
        }

        fn mark_updated_for_target(&mut self, _: DfuTarget) -> Result<(), ()> {
            Ok(())
        }

        #[cfg(feature = "integrity")]
        fn component_for_target(&self, _: DfuTarget) -> Option<Component> {
            None
        }
    }

    fn send<W: FirmwareWriter, R: Reset>(
        control: &mut Control<'_, W, R, 4>,
        request: u8,
        value: u16,
        data: &[u8],
    ) {
        let mut req = embassy_usb::control::Request::parse(&[0x21, request, 0, 0, 0, 0, 0, 0]);
        req.value = value;
        req.length = data.len() as u16;
        let _response = control.control_out(req, data);
    }

    struct NoReset;

    impl Reset for NoReset {
        fn sys_reset(&self) {
            panic!("Unexpected system reset");
        }
    }

    struct ResetCounter<'a>(&'a Cell<usize>);

    impl Reset for ResetCounter<'_> {
        fn sys_reset(&self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn detach_stalls_without_reset_from_each_dfu_phase() {
        for state in [
            State::DfuIdle,
            State::Download,
            State::ManifestSync,
            State::Error,
        ] {
            let resets = Cell::new(0);
            let mut control = Control::<_, _, 4>::new(
                Sink,
                DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
                ResetCounter(&resets),
                true,
            );
            control.interface = Some(InterfaceNumber(0));
            control.state = state;
            let req = embassy_usb::control::Request::parse(&[
                0x21,
                Request::Detach as u8,
                0,
                0,
                0,
                0,
                0,
                0,
            ]);

            assert!(matches!(
                control.control_out(req, &[]),
                Some(OutResponse::Rejected)
            ));
            assert!(control.state == State::Error);
            assert_eq!(control.status, Status::ErrStalledPkt);
            assert_eq!(resets.get(), 0);
        }
    }

    #[test]
    fn manifestation_status_returns_while_deferred_reset_is_requested() {
        let resets = Cell::new(0);
        let mut control = Control::<_, _, 4>::new(
            Sink,
            DfuAttributes::CAN_DOWNLOAD | DfuAttributes::WILL_DETACH,
            ResetCounter(&resets),
            true,
        );
        control.interface = Some(InterfaceNumber(0));
        control.state = State::ManifestSync;
        let req = embassy_usb::control::Request::parse(&[
            0xa1,
            Request::GetStatus as u8,
            0,
            0,
            0,
            0,
            6,
            0,
        ]);
        let mut buf = [0; 6];

        let Some(InResponse::Accepted(response)) = control.control_in(req, &mut buf) else {
            panic!("GETSTATUS was not accepted");
        };
        assert_eq!(response[4], State::Manifest as u8);
        assert_eq!(resets.get(), 1);
        let detach =
            embassy_usb::control::Request::parse(&[0x21, Request::Detach as u8, 0, 0, 0, 0, 0, 0]);
        assert!(control.control_out(detach, &[]).is_none());
        assert!(control.state == State::ManifestWaitReset);
        assert_eq!(resets.get(), 1);
    }

    #[test]
    fn download_attempt_stays_recorded_after_errors_abort_reset_and_alt_changes() {
        for (value, length, data) in [
            (0, 1, &[1][..]),
            (0, 2, &[1][..]),
            (1, 0, &[][..]),
            (0, 0, &[][..]),
        ] {
            let flag = Cell::new(false);
            let mut control =
                Control::<_, _, 4>::new(Sink, DfuAttributes::CAN_DOWNLOAD, NoReset, true);
            control.interface = Some(InterfaceNumber(0));
            control.set_download_started_flag(&flag);
            let mut req = embassy_usb::control::Request::parse(&[
                0x21,
                Request::Dnload as u8,
                0,
                0,
                0,
                0,
                0,
                0,
            ]);
            req.value = value;
            req.length = length;

            req.index = 1;
            assert!(control.control_out(req, data).is_none());
            assert!(!flag.get());
            req.index = 0;
            control.attrs = DfuAttributes::empty();
            assert!(control.control_out(req, data).is_none());
            assert!(!flag.get());
            control.attrs = DfuAttributes::CAN_DOWNLOAD;

            let _response = control.control_out(req, data);
            assert!(flag.get());
            req.request = Request::Abort as u8;
            req.length = 0;
            assert!(matches!(
                control.control_out(req, &[]),
                Some(OutResponse::Accepted)
            ));
            assert!(flag.get());
            control.reset();
            assert!(flag.get());
            control.set_alternate_setting(InterfaceNumber(0), 1);
            assert!(flag.get());
        }
    }

    #[test]
    fn a_download_after_abort_or_clear_status_goes_to_the_selected_setting() {
        for (alternate, target) in [
            (0, DfuTarget::AppBankB),
            (1, DfuTarget::NetCore),
            (2, DfuTarget::Bootloader),
        ] {
            for request in [Request::Abort, Request::ClrStatus] {
                let written = Cell::new(None);
                let mut control = Control::<_, _, 4>::new(
                    Recorder(&written),
                    DfuAttributes::CAN_DOWNLOAD,
                    NoReset,
                    true,
                );
                control.interface = Some(InterfaceNumber(0));
                control.set_alternate_setting(InterfaceNumber(0), alternate);
                send(&mut control, request as u8, 0, &[]);
                send(&mut control, Request::Dnload as u8, 0, &[1]);
                assert_eq!(written.get(), Some(target));

                // A setting selected in the middle of a download counts after it.
                control.state = State::Download;
                control.set_alternate_setting(InterfaceNumber(0), 1);
                send(&mut control, Request::Dnload as u8, 1, &[1]);
                assert!(control.state == State::Error);
                assert_eq!(written.get(), Some(target));
                send(&mut control, request as u8, 0, &[]);
                send(&mut control, Request::Dnload as u8, 0, &[1]);
                assert_eq!(written.get(), Some(DfuTarget::NetCore));
            }
        }
    }

    #[test]
    fn firmware_version_descriptor_matches_only_registered_index() {
        let version_index = StringIndex(4);
        let descriptor = Some((version_index, "1.2.3-nightly.20260619.gabcdef"));
        assert_eq!(
            firmware_version_string(version_index, descriptor),
            Some("1.2.3-nightly.20260619.gabcdef")
        );
        assert_eq!(firmware_version_string(StringIndex(5), descriptor), None);
    }
}

#[cfg(all(test, feature = "embassy-boot"))]
#[path = "dfu/single_bank_tests.rs"]
mod single_bank_tests;
