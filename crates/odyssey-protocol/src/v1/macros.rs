/// A `u16` code that encodes as a postcard varint and decodes any value, with an `Unknown` arm
/// for codes a newer peer defines.
macro_rules! code_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $($(#[$vmeta:meta])* $var:ident = $code:literal),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[cfg_attr(feature = "serde", serde(from = "u16", into = "u16"))]
        #[derive(odyssey_protocol_macros::PostcardSchema)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name {
            $($(#[$vmeta])* $var,)+
            /// A code a newer peer defines.
            Unknown(u16),
        }

        impl $name {
            /// Returns the numeric wire code.
            #[must_use]
            pub const fn code(self) -> u16 {
                match self {
                    $(Self::$var => $code,)+
                    Self::Unknown(code) => code,
                }
            }

            /// Returns the variant for a wire code. Unlisted codes become `Unknown`.
            #[must_use]
            pub const fn from_code(code: u16) -> Self {
                match code {
                    $($code => Self::$var,)+
                    code => Self::Unknown(code),
                }
            }
        }

        impl From<u16> for $name {
            fn from(code: u16) -> Self {
                Self::from_code(code)
            }
        }

        impl From<$name> for u16 {
            fn from(value: $name) -> Self {
                value.code()
            }
        }
    };
}
