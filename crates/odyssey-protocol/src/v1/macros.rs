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
        #[cfg_attr(feature = "schema", derive(odyssey_protocol_macros::PostcardSchema))]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name {
            $($(#[$vmeta])* $var,)+
            /// A code a newer peer defines.
            Unknown(u16),
        }

        impl $name {
            /// Numeric wire code.
            #[must_use]
            pub const fn code(self) -> u16 {
                match self {
                    $(Self::$var => $code,)+
                    Self::Unknown(code) => code,
                }
            }

            /// Variant for a wire code; unlisted codes become `Unknown`.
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

/// Implements [`Message`](crate::v1::frame::Message) for a message enum. The count is checked
/// against the schema by `tests/schema_evolution.rs`.
///
/// `requests` names the variant whose tag is followed by a `u16` request id.
#[cfg(feature = "serde")]
macro_rules! message {
    ($name:ident, $variants:literal) => {
        impl $crate::v1::frame::Message for $name {
            const VARIANTS: u16 = $variants;
        }
    };
    ($name:ident, $variants:literal, requests = $tag:literal) => {
        impl $crate::v1::frame::Message for $name {
            const VARIANTS: u16 = $variants;

            fn request_id(message: &[u8]) -> Option<u16> {
                let ((tag, id), _) = postcard::take_from_bytes::<(u32, u16)>(message).ok()?;
                (tag == $tag && id != 0).then_some(id)
            }
        }
    };
}
