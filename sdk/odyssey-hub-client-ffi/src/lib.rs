#![expect(
    unsafe_code,
    reason = "C ABI pointer handling requires unsafe operations"
)]
//! C and C++ bindings for the Odyssey hub client.
//!
//! # Ownership contract
//!
//! Unless a pointer is documented as nullable, it must be non-null, aligned, and
//! valid for the duration of the call. Free functions accept null and consume a
//! non-null handle exactly once. Do not free a handle while another call is
//! borrowing it. Otherwise, client calls may run concurrently.
//!
//! Asynchronous operations keep their own client state, so the client handle
//! may be freed after scheduling them. Callbacks run on runtime worker threads.
//!
//! Userdata must be thread-safe. The SDK calls its `release` function exactly
//! once, after the operation's last callback. `rt_free` cancels pending work, so
//! the last callback can be missing, but the release still comes. Callbacks and
//! releases that are already running may finish after `rt_free` returns if it is
//! called on a runtime worker thread.
//!
//! What a callback is lent, such as an error, an event, a list or a text, is valid
//! until the callback returns. An error is null when the operation worked.
//!
//! A client's connection runs on the runtime passed to `client_connect`. After
//! that runtime is freed, calls on the client fail with `ConnectFailure` until the
//! client connects again on a live runtime.
//!
//! Headers are generated with the `odyssey-hub-common` dependency parsed, so
//! shared device layouts come from their Rust definitions, not from copies.

/// The accessories that a user added in Odyssey Desktop.
///
/// Since: Unreleased.
pub mod accessory;
/// The client handle and the calls it makes to the hub.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
pub mod client;
/// The C-visible device layout.
pub mod device;
/// Events and screen information passed to callbacks.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
pub mod event;
/// Vector and matrix types used in events and calls.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
pub mod funny;
/// A connection for apps with a loop, such as games.
///
/// Since: Unreleased.
pub mod session;
mod text;
/// A history of one device's recent tracking events.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
pub mod tracking_history;

use std::io::Write as _;

/// A runtime that runs client calls and their callbacks.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
pub struct Handle {
    tokio_rt: tokio::runtime::Runtime,
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handle").finish_non_exhaustive()
    }
}

/// This library's version as `OHC_VERSION` has it: a byte each for major, minor and patch.
const VERSION: u32 = u32::from_be_bytes([
    0,
    number(env!("CARGO_PKG_VERSION_MAJOR")),
    number(env!("CARGO_PKG_VERSION_MINOR")),
    number(env!("CARGO_PKG_VERSION_PATCH")),
]);

const fn number(digits: &str) -> u8 {
    match u8::from_str_radix(digits, 10) {
        Ok(number) => number,
        Err(_) => panic!("a version number fits in a byte"),
    }
}

/// Why an app built with the header of version `header` can't use this library, if so. Structs and
/// functions only change with the minor version.
fn version_problem(header: u32) -> Option<String> {
    let [_, major, minor, patch] = header.to_be_bytes();
    (header >> 8 != VERSION >> 8).then(|| {
        format!(
            "Odyssey SDK: this app was built with the header of version {major}.{minor}.{patch}, \
             but the ohc library is version {}. Use the header and the library of the same \
             release, and rebuild the app.",
            env!("CARGO_PKG_VERSION"),
        )
    })
}

/// Whether an app built with the header of version `header` can use this library. If not, it prints
/// why, because the app can't get an error that it understands.
fn fits_header(header: u32) -> bool {
    let problem = version_problem(header);
    if let Some(problem) = &problem {
        let _ = writeln!(std::io::stderr(), "{problem}");
    }
    problem.is_none()
}

/// Creates a runtime. Pass `OHC_VERSION`.
///
/// Returns null if the worker threads cannot be started, or if the header that the app was built
/// with doesn't fit this library. In that case it also prints both versions to standard error.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub extern "C" fn rt_init(header_version: u32) -> *mut Handle {
    if !fits_header(header_version) {
        return std::ptr::null_mut();
    }
    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .ok();
    let Some(tokio_rt) = tokio_rt else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(Handle { tokio_rt }))
}

/// Frees a runtime created by `rt_init`, cancelling its pending work.
///
/// # Safety
///
/// `handle` must be null or an owned runtime from `rt_init` that no other call is
/// borrowing. A double free may occur if the function is called twice on the same
/// runtime. See the crate's ownership contract.
///
/// Since: FFI SDK 0.1.0 (earliest tagged release).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rt_free(handle: *mut Handle) {
    if !handle.is_null() {
        // SAFETY: The function requires an owned, unborrowed handle from `rt_init`.
        let handle = unsafe { Box::from_raw(handle) };
        if tokio::runtime::Handle::try_current().is_ok() {
            // Blocking Runtime::drop panics in async contexts, including a
            // callback on this runtime's own worker thread.
            handle.tokio_rt.shutdown_background();
        } else {
            // Preserve synchronous shutdown for ordinary foreign callers.
            drop(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_with_another_header_is_told_so() {
        assert_eq!(version_problem(VERSION), None);
        assert_eq!(version_problem(VERSION ^ 1), None, "another patch release");
        // Apps built with 0.1.3 and older pass nothing, so the number can be anything.
        for header in [0, u32::MAX, VERSION ^ 0x100, VERSION ^ 0x1_0000] {
            assert!(rt_init(header).is_null());
        }
        let problem = version_problem(0x0009_0800).expect("another version");
        assert!(problem.contains("version 9.8.0,"), "{problem}");
        assert!(problem.contains(env!("CARGO_PKG_VERSION")), "{problem}");
    }

    #[test]
    fn runtime_can_be_released_from_its_worker_thread() {
        let handle = Box::into_raw(Box::new(Handle {
            tokio_rt: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .expect("test runtime"),
        }));
        let owned = handle.expose_provenance();
        let (start, started) = tokio::sync::oneshot::channel();
        let (done, completed) = std::sync::mpsc::channel();
        // SAFETY: The test retains the owned runtime until this spawn returns.
        unsafe { &*handle }.tokio_rt.spawn(async move {
            if started.await.is_ok() {
                // SAFETY: The test gave up the handle when it sent the start.
                unsafe { rt_free(std::ptr::with_exposed_provenance_mut(owned)) };
                let _ = done.send(());
            }
        });
        // Do not release the handle until the synchronous spawn borrow ends.
        start.send(()).expect("start shutdown");
        completed
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("worker-thread shutdown completed");
    }
}
