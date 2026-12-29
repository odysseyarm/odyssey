//! Log macros that go to `defmt`, or nowhere without the feature. A host has no `defmt` to link, so
//! the tests run without it.

macro_rules! log_macros {
    ($d:tt $($level:ident)*) => {
        $(
            macro_rules! $level {
                ($d($d arg:expr),* $d(,)?) => {{
                    #[cfg(feature = "defmt")]
                    ::defmt::$level!($d($d arg),*);
                    #[cfg(not(feature = "defmt"))]
                    let _ = ($d(&$d arg),*);
                }};
            }
        )*
    };
}

log_macros!($ info);
#[cfg(feature = "settings")]
log_macros!($ debug warn error);
