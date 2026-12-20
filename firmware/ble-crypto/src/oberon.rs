//! BLE crypto drivers on Nordic's Oberon library, which nRF5340 apps already link for image
//! hashing. The app banks use them in place of the RustCrypto AES and P-256 code.

use embassy_crypto::Error;
use embassy_crypto::driver::{Aes128Cmac, Aes128Ecb, InOutBuf, P256Ecdh, P256Point, P256Scalar};
use nrfxlib_sys::{
    ocrypto_aes_ecb_decrypt, ocrypto_aes_ecb_encrypt, ocrypto_ecdh_p256_common_secret,
    ocrypto_ecdh_p256_public_key,
};

use crate::cmac::Cmac;
struct Driver;

fn encrypt_in_place(key: &[u8; 16], blocks: &mut [u8]) {
    // SAFETY: Oberon allows ciphertext and plaintext to alias; both span `blocks.len()` bytes.
    unsafe {
        ocrypto_aes_ecb_encrypt(
            blocks.as_mut_ptr(),
            blocks.as_ptr(),
            blocks.len(),
            key.as_ptr(),
            16,
        );
    }
}

impl Aes128Ecb for Driver {
    type Context = [u8; 16];

    fn init(key: &[u8; 16]) -> Self::Context {
        *key
    }

    fn encrypt_blocks(ctx: &Self::Context, blocks: InOutBuf<'_, '_, u8>) {
        encrypt_in_place(ctx, blocks.into_out_with_copied_in());
    }

    fn decrypt_blocks(ctx: &Self::Context, blocks: InOutBuf<'_, '_, u8>) {
        let blocks = blocks.into_out_with_copied_in();
        // SAFETY: as in `encrypt_in_place`.
        unsafe {
            ocrypto_aes_ecb_decrypt(
                blocks.as_mut_ptr(),
                blocks.as_ptr(),
                blocks.len(),
                ctx.as_ptr(),
                16,
            );
        }
    }
}

embassy_crypto::aes128_ecb_impl!(Driver);

fn encrypt_block(key: &[u8; 16], block: &mut [u8; 16]) {
    encrypt_in_place(key, block);
}

impl Aes128Cmac for Driver {
    type Context = Cmac;

    fn init(key: &[u8; 16]) -> Self::Context {
        Cmac::new(encrypt_block, *key)
    }

    fn update(ctx: &mut Self::Context, data: &[u8]) {
        ctx.update(data);
    }

    fn finalize(ctx: Self::Context, out: &mut [u8; 16]) {
        *out = ctx.finalize();
    }

    fn reset(ctx: &mut Self::Context) {
        ctx.reset();
    }
}

embassy_crypto::aes128_cmac_impl!(Driver);

impl P256Ecdh for Driver {
    fn public_key(k: &P256Scalar) -> Result<P256Point, Error> {
        let mut pk = [0u8; 64];
        // SAFETY: fixed-size buffers matching the C prototype.
        if unsafe { ocrypto_ecdh_p256_public_key(pk.as_mut_ptr(), k.0.as_ptr()) } != 0 {
            return Err(Error::InvalidKey);
        }
        let (x, y) = pk.split_at(32);
        Ok(P256Point {
            x: x.try_into().expect("32 bytes"),
            y: y.try_into().expect("32 bytes"),
        })
    }

    fn shared_secret(k: &P256Scalar, peer: &P256Point) -> Result<[u8; 32], Error> {
        let mut pk = [0u8; 64];
        pk[..32].copy_from_slice(&peer.x);
        pk[32..].copy_from_slice(&peer.y);
        let mut secret = [0u8; 32];
        // SAFETY: fixed-size buffers matching the C prototype. Oberon rejects an invalid scalar
        // or a peer point off the curve with -1.
        if unsafe {
            ocrypto_ecdh_p256_common_secret(secret.as_mut_ptr(), k.0.as_ptr(), pk.as_ptr())
        } != 0
        {
            return Err(Error::InvalidKey);
        }
        Ok(secret)
    }
}

embassy_crypto::p256_ecdh_impl!(Driver);
