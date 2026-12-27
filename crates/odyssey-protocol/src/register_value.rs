//! Numbers that a sensor register takes only from a range.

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
    };
}

pub(crate) use register_value;
