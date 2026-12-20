//! The TLS certificate and key the remote server presents.
//!
//! They come from the files named by `ODYSSEY_REMOTE_CERT` and `ODYSSEY_REMOTE_KEY`, or else from
//! a self-signed certificate for the listening address, generated once and kept in a `remote`
//! folder beside the log folder.

use std::fs;
use std::io::{self, Write as _};
use std::net::Ipv4Addr;
use std::path::Path;

pub(super) fn load(ip: Ipv4Addr) -> Result<(Vec<u8>, Vec<u8>), String> {
    match (
        std::env::var_os("ODYSSEY_REMOTE_CERT"),
        std::env::var_os("ODYSSEY_REMOTE_KEY"),
    ) {
        (Some(cert), Some(key)) => Ok((
            fs::read(cert).map_err(|e| format!("Cannot read certificate: {e}"))?,
            fs::read(key).map_err(|e| format!("Cannot read key: {e}"))?,
        )),
        (None, None) => {
            let root = crate::paths::log_dir()
                .ok_or("No local application directory")?
                .with_file_name("remote");
            let pem =
                generate(&root, ip).map_err(|e| format!("Cannot load remote identity: {e}"))?;
            Ok((pem.clone(), pem))
        }
        _ => Err("Set both ODYSSEY_REMOTE_CERT and ODYSSEY_REMOTE_KEY, or neither.".into()),
    }
}

fn generate(root: &Path, ip: Ipv4Addr) -> io::Result<Vec<u8>> {
    let path = root.join(format!("{ip}.pem"));
    match fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        result => return result,
    }
    fs::create_dir_all(root)?;
    let identity =
        rcgen::generate_simple_self_signed(vec![ip.to_string()]).map_err(io::Error::other)?;
    let pem = format!(
        "{}{}",
        identity.cert.pem(),
        identity.signing_key.serialize_pem()
    )
    .into_bytes();
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600)
    };
    options
        .create_new(true)
        .write(true)
        .open(path)?
        .write_all(&pem)?;
    Ok(pem)
}
