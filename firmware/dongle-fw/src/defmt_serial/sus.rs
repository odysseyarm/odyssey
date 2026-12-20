//! Static storage for the futures of the logger tasks, so the panic handler can poll them by hand.
//!
//! `declare_static_future!` sizes the storage from the task function's future type.

pub(super) const fn fut_size<T, F, Fut>(_: F) -> usize
where
    F: Fn(T) -> Fut + Copy,
    Fut: Future + 'static,
{
    size_of::<Fut>()
}

pub(super) const fn fut_align<T, F, Fut>(_: F) -> usize
where
    F: Fn(T) -> Fut + Copy,
    Fut: Future + 'static,
{
    align_of::<Fut>()
}

macro_rules! declare_static_future {
    ($static_name:ident = $func:expr; $mod_name:ident) => {
        mod $mod_name {
            use core::cell::UnsafeCell;
            use core::future::Future;
            use core::mem::MaybeUninit;
            use core::pin::Pin;
            use core::sync::atomic::{AtomicBool, Ordering};

            use super::*;

            pub(super) struct StaticFuture {
                is_init: AtomicBool,
                fut: UnsafeCell<
                    MaybeUninit<(
                        [u8; $crate::defmt_serial::sus::fut_size($func)],
                        embassy_executor::_export::Align<
                            { $crate::defmt_serial::sus::fut_align($func) },
                        >,
                    )>,
                >,
            }

            impl StaticFuture {
                pub(super) const fn new() -> Self {
                    Self {
                        is_init: AtomicBool::new(false),
                        fut: UnsafeCell::new(MaybeUninit::uninit()),
                    }
                }
                /// Writes the future into static storage.
                ///
                /// # Safety
                ///
                /// The caller must call this once, with a future returned by the task function
                /// this declaration names. Only one poller may poll the future afterwards.
                pub(super) unsafe fn init<Fut>(&self, f: Fut) {
                    unsafe {
                        self.fut.get().cast::<Fut>().write(f);
                        self.is_init.store(true, Ordering::Release);
                    }
                }
                /// Returns the pinned static future, or `None` before [`Self::init`].
                ///
                /// # Safety
                ///
                /// The caller must not poll the returned future concurrently or move it.
                pub(super) unsafe fn get(
                    &self,
                ) -> Option<Pin<&'static mut impl Future<Output = !>>> {
                    if self.is_init.load(Ordering::Acquire) {
                        unsafe { Some(Pin::static_mut(self._get($func))) }
                    } else {
                        None
                    }
                }
                unsafe fn _get<'a, Args, F, Fut>(&self, _: F) -> &'a mut Fut
                where
                    F: embassy_executor::_export::TaskFn<Args, Fut = Fut>,
                    Fut: Future + 'static,
                {
                    unsafe { &mut *self.fut.get().cast() }
                }
            }

            unsafe impl Sync for StaticFuture {}
        }

        static $static_name: $mod_name::StaticFuture = $mod_name::StaticFuture::new();
    };
}
