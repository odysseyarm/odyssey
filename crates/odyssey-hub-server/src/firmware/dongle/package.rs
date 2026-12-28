//! Reads a Nordic DFU package: a ZIP with `manifest.json`, the init packet and the image,
//! each member checked against a size limit.

use std::io::{Cursor, Read as _};

use serde::Deserialize;

use super::DongleUpdateError;
use super::nordic::Package;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    manifest: Contents,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contents {
    application: Files,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Files {
    bin_file: String,
    dat_file: String,
}

pub(super) fn parse(bytes: &[u8], maximum: u32) -> Result<Package, DongleUpdateError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let manifest = member(&mut archive, "manifest.json", 16 * 1024)?;
    let manifest: Manifest = serde_json::from_slice(&manifest)?;
    let files = manifest.manifest.application;
    if files.bin_file == files.dat_file
        || files.bin_file == "manifest.json"
        || files.dat_file == "manifest.json"
    {
        return Err(DongleUpdateError::InvalidPackage(
            "overlapping package members",
        ));
    }
    let init = member(&mut archive, &files.dat_file, 4096)?;
    let image = member(&mut archive, &files.bin_file, u64::from(maximum))?;
    Ok(Package { init, image })
}

fn member(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    name: &str,
    maximum: u64,
) -> Result<Vec<u8>, DongleUpdateError> {
    let count = archive
        .file_names_raw()
        .filter(|entry| *entry == name.as_bytes())
        .count();
    if count != 1 {
        return Err(DongleUpdateError::InvalidPackage(
            "missing or duplicated package member",
        ));
    }
    let file = archive.by_name(name)?;
    let size = file.size();
    if size == 0 || size > maximum {
        return Err(DongleUpdateError::InvalidPackage(
            "empty or oversized package member",
        ));
    }
    let mut data = Vec::with_capacity(size as usize);
    file.take(size + 1).read_to_end(&mut data)?;
    if data.len() as u64 != size {
        return Err(DongleUpdateError::InvalidPackage(
            "package member length mismatch",
        ));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn archive(manifest: &[u8], image: &[u8]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in [
            ("manifest.json", manifest),
            ("app.dat", b"signed init"),
            ("app.bin", image),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    const APPLICATION: &[u8] =
        br#"{"manifest":{"application":{"bin_file":"app.bin","dat_file":"app.dat"}}}"#;
    const BOOTLOADER: &[u8] =
        br#"{"manifest":{"bootloader":{"bin_file":"app.bin","dat_file":"app.dat"}}}"#;

    #[test]
    fn package_type_and_image_size_must_match() {
        let package = archive(APPLICATION, b"image");
        let parsed = parse(&package, 5).unwrap();
        assert_eq!(parsed.image, b"image");
        assert_eq!(parsed.init, b"signed init");
        assert!(matches!(
            parse(&archive(BOOTLOADER, b"image"), 5),
            Err(DongleUpdateError::Json(_))
        ));
        assert!(matches!(
            parse(&package, 4),
            Err(DongleUpdateError::InvalidPackage(_))
        ));
        assert!(matches!(
            parse(&archive(APPLICATION, b""), 5),
            Err(DongleUpdateError::InvalidPackage(_))
        ));
    }
}
