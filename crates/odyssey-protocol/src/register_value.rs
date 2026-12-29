//! Numbers that a sensor register takes only from a range.

use core::fmt::Display;
use core::ops::RangeInclusive;

/// A setting that is one number and can't hold a wrong one.
///
/// The limits come with the type, so a form that reads one can check it and say which numbers it
/// takes.
///
/// Since: Unreleased.
pub trait NumericSetting: Sized {
    /// The type of the number.
    ///
    /// Since: Unreleased.
    type Number: Copy + Display;

    /// The numbers that this can be.
    ///
    /// Since: Unreleased.
    const RANGE: RangeInclusive<Self::Number>;

    /// Set if only multiples of this are taken.
    ///
    /// Since: Unreleased.
    const STEP: Option<Self::Number> = None;

    /// Returns `None` for a number that this can't be.
    ///
    /// Since: Unreleased.
    fn from_number(number: Self::Number) -> Option<Self>;
}

/// Defines a number that can't be outside of its range, so nothing that gets one has to check it.
macro_rules! register_value {
    ($(#[$doc:meta])* $name:ident($number:ty) = $range:expr) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $name($number);

        impl $name {
            /// The numbers that this can be.
            ///
            /// Since: Unreleased.
            pub const RANGE: core::ops::RangeInclusive<$number> = $range;

            /// The largest one.
            ///
            /// Since: Unreleased.
            pub const MAX: Self = Self(*Self::RANGE.end());

            /// Returns `None` for a number outside of [`RANGE`](Self::RANGE).
            ///
            /// Since: Unreleased.
            #[must_use]
            pub const fn new(number: $number) -> Option<Self> {
                if *Self::RANGE.start() <= number && number <= *Self::RANGE.end() {
                    Some(Self(number))
                } else {
                    None
                }
            }

            /// Returns the number that the register holds.
            ///
            /// Since: Unreleased.
            #[must_use]
            pub const fn get(self) -> $number {
                self.0
            }
        }

        impl $crate::NumericSetting for $name {
            type Number = $number;

            const RANGE: core::ops::RangeInclusive<$number> = Self::RANGE;

            fn from_number(number: $number) -> Option<Self> {
                Self::new(number)
            }
        }
    };
}

pub(crate) use register_value;
