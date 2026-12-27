use core::cell::Cell;

/// One image session: the number the host gave it and the USB connection it runs on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ImageSession {
    pub(super) generation: u32,
    pub(super) usb_generation: u32,
}

/// Ownership of the sensor by an image session.
///
/// Packet publication and settings exclusion have different lifetimes: capture ends before
/// cleanup, while settings stay owned until all pending restoration has succeeded.
pub(super) struct ImageOwnership {
    capturing: Cell<Option<ImageSession>>,
    settings_busy: Cell<bool>,
}

impl ImageOwnership {
    pub(super) fn new() -> Self {
        Self {
            capturing: Cell::new(None),
            settings_busy: Cell::new(false),
        }
    }

    pub(super) fn request_is_current(request_generation: u32, usb_generation: u32) -> bool {
        request_generation == usb_generation
    }

    pub(super) fn accepts(&self, session: ImageSession) -> bool {
        self.capturing.get() == Some(session)
    }

    pub(super) fn begin(&self, session: ImageSession) {
        self.settings_busy.set(true);
        self.capturing.set(Some(session));
    }

    pub(super) fn finish_capture(&self) {
        self.capturing.set(None);
    }

    pub(super) fn finish_restore(&self, restored: bool) {
        self.settings_busy.set(!restored);
    }

    pub(super) fn settings_writable(&self) -> bool {
        !self.settings_busy.get()
    }
}

#[cfg(test)]
mod tests {
    use super::{ImageOwnership, ImageSession};

    fn session(generation: u32, usb_generation: u32) -> ImageSession {
        ImageSession {
            generation,
            usb_generation,
        }
    }

    #[test]
    fn settings_writes_stay_excluded_until_failed_cleanup_recovers() {
        let state = ImageOwnership::new();
        assert!(state.settings_writable());
        state.begin(session(7, 10));
        state.finish_capture();
        state.finish_restore(false);
        // Packet delivery stopped, but accepting writes here would let a retry overwrite
        // an acknowledged live register change with the saved pre-image settings.
        assert!(!state.accepts(session(7, 10)));
        assert!(!state.settings_writable());
        state.finish_restore(false);
        assert!(!state.settings_writable());
        state.finish_restore(true);
        assert!(state.settings_writable());
    }

    #[test]
    fn reconnect_invalidates_queued_start_and_owner_despite_same_wire_generation() {
        let state = ImageOwnership::new();
        let queued_usb_generation = 20;
        state.begin(session(1, queued_usb_generation));
        // A brief disconnect changes the retained epoch even when already configured again
        // by the time an in-flight SPI operation completes. A new host may reuse wire id 1.
        let reconnected_usb_generation = 21;
        assert!(!ImageOwnership::request_is_current(
            queued_usb_generation,
            reconnected_usb_generation,
        ));
        assert!(!state.accepts(session(1, reconnected_usb_generation)));
        state.finish_capture();
        state.finish_restore(true);
        state.begin(session(1, reconnected_usb_generation));
        assert!(state.accepts(session(1, reconnected_usb_generation)));
        assert!(!state.accepts(session(1, queued_usb_generation)));
    }

    #[test]
    fn a_session_is_not_accepted_with_its_numbers_swapped() {
        let state = ImageOwnership::new();
        state.begin(session(1, 2));
        assert!(state.accepts(session(1, 2)));
        assert!(!state.accepts(session(2, 1)));
    }
}
