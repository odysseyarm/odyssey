//! Log macros that go to `defmt` or `log`, whichever feature is on.

macro_rules! log_macros {
    ($d:tt $($level:ident)*) => {
        $(
            macro_rules! $level {
                ($d($d arg:expr),* $d(,)?) => {{
                    #[cfg(feature = "defmt")]
                    ::defmt::$level!($d($d arg),*);
                    #[cfg(all(feature = "log", not(feature = "defmt")))]
                    ::log::$level!($d($d arg),*);
                    #[cfg(not(any(feature = "defmt", feature = "log")))]
                    let _ = ($d(&$d arg),*);
                }};
            }
        )*
    };
}

log_macros!($ trace info warn error);

/// Logs a value that has no `defmt` format of its own.
#[cfg(feature = "defmt")]
pub(crate) use defmt::Debug2Format;

#[cfg(not(feature = "defmt"))]
#[expect(non_snake_case, reason = "named after the type in defmt")]
pub(crate) fn Debug2Format<T: core::fmt::Debug>(value: &T) -> &T {
    value
}
