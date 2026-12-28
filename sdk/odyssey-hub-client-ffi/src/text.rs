use std::ffi::{CString, c_char};

/// Keeps the texts that a callback is lent. A C string ends at its first NUL, so there can be none
/// inside.
#[derive(Default)]
pub(crate) struct Texts(Vec<CString>);

impl Texts {
    /// The pointer is valid until `self` is dropped.
    pub(crate) fn lend(&mut self, text: String) -> *const c_char {
        let text = c_string(text);
        let lent = text.as_ptr();
        self.0.push(text);
        lent
    }
}

pub(crate) fn c_string(mut text: String) -> CString {
    text.retain(|character| character != '\0');
    CString::new(text).unwrap_or_default()
}
