//! AES-128-CMAC (NIST SP 800-38B, RFC 4493) over a caller-supplied block cipher, for backends
//! that provide AES but no CMAC.

/// Encrypts one 16-byte block in place with the key.
pub(crate) type EncryptBlock = fn(&[u8; 16], &mut [u8; 16]);

#[derive(Clone)]
pub struct Cmac {
    encrypt: EncryptBlock,
    key: [u8; 16],
    state: [u8; 16],
    pending: [u8; 16],
    pending_len: usize,
}

impl Drop for Cmac {
    fn drop(&mut self) {
        self.key = [0; 16];
        self.state = [0; 16];
        self.pending = [0; 16];
    }
}

fn double(block: [u8; 16]) -> [u8; 16] {
    let value = u128::from_be_bytes(block);
    let carry = if value >> 127 == 1 { 0x87 } else { 0 };
    ((value << 1) ^ carry).to_be_bytes()
}

impl Cmac {
    pub(crate) fn new(encrypt: EncryptBlock, key: [u8; 16]) -> Self {
        Self {
            encrypt,
            key,
            state: [0; 16],
            pending: [0; 16],
            pending_len: 0,
        }
    }

    fn absorb(&mut self) {
        for (s, p) in self.state.iter_mut().zip(self.pending) {
            *s ^= p;
        }
        (self.encrypt)(&self.key, &mut self.state);
        self.pending_len = 0;
    }

    pub(crate) fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            // The last block is held back so `finalize` can apply the subkey to it.
            if self.pending_len == 16 {
                self.absorb();
            }
            let take = (16 - self.pending_len).min(data.len());
            self.pending[self.pending_len..self.pending_len + take].copy_from_slice(&data[..take]);
            self.pending_len += take;
            data = &data[take..];
        }
    }

    pub(crate) fn finalize(mut self) -> [u8; 16] {
        let mut l = [0u8; 16];
        (self.encrypt)(&self.key, &mut l);
        let k1 = double(l);
        let subkey = if self.pending_len == 16 {
            k1
        } else {
            self.pending[self.pending_len] = 0x80;
            self.pending[self.pending_len + 1..].fill(0);
            double(k1)
        };
        for (p, k) in self.pending.iter_mut().zip(subkey) {
            *p ^= k;
        }
        self.absorb();
        self.state
    }

    pub(crate) fn reset(&mut self) {
        self.state = [0; 16];
        self.pending_len = 0;
    }
}

#[cfg(test)]
mod tests {
    use aes::cipher::{BlockCipherEncrypt, KeyInit};

    use super::Cmac;

    fn aes(key: &[u8; 16], block: &mut [u8; 16]) {
        aes::Aes128::new(key.into()).encrypt_block(block.into());
    }

    const KEY: [u8; 16] = 0x2b7e151628aed2a6abf7158809cf4f3c_u128.to_be_bytes();
    const MESSAGE: [u8; 64] = {
        let mut m = [0u8; 64];
        let words = [
            0x6bc1bee22e409f96e93d7e117393172a_u128,
            0xae2d8a571e03ac9c9eb76fac45af8e51,
            0x30c81c46a35ce411e5fbc1191a0a52ef,
            0xf69f2445df4f9b17ad2b417be66c3710,
        ];
        let mut w = 0;
        while w < 4 {
            let bytes = words[w].to_be_bytes();
            let mut i = 0;
            while i < 16 {
                m[w * 16 + i] = bytes[i];
                i += 1;
            }
            w += 1;
        }
        m
    };

    /// RFC 4493 §4 examples 1-4: lengths 0, 16, 40 and 64.
    const VECTORS: [(usize, u128); 4] = [
        (0, 0xbb1d6929e95937287fa37d129b756746),
        (16, 0x070a16b46b4d4144f79bdd9dd04a287c),
        (40, 0xdfa66747de9ae63030ca32611497c827),
        (64, 0x51f0bebf7e3b9d92fc49741779363cfe),
    ];

    #[test]
    fn rfc4493_tags_in_one_update() {
        for (len, tag) in VECTORS {
            let mut cmac = Cmac::new(aes, KEY);
            cmac.update(&MESSAGE[..len]);
            assert_eq!(cmac.finalize(), tag.to_be_bytes(), "length {len}");
        }
    }

    #[test]
    fn rfc4493_tags_with_fragmented_updates_and_reset() {
        for (len, tag) in VECTORS {
            let mut cmac = Cmac::new(aes, KEY);
            cmac.update(b"discarded by reset");
            cmac.reset();
            for chunk in MESSAGE[..len].chunks(7) {
                cmac.update(chunk);
            }
            assert_eq!(cmac.finalize(), tag.to_be_bytes(), "length {len}");
        }
    }
}
