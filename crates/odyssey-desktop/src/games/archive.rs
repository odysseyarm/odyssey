//! Reads a game's zip file: its `odyssey-game.json` and its files.
//!
//! The zip file is untrusted. Every path must stay inside the folder it is unpacked into, on
//! Windows as well, and the size limits apply to the bytes written, not to the sizes the archive
//! declares.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use semver::Version;
use serde::Deserialize;
use zip::ZipArchive;

use super::failure::{Failure, Reason};

pub(super) const MANIFEST: &str = "odyssey-game.json";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_ID_BYTES: usize = 64;

#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub bytes: u64,
    pub files: usize,
}

/// Unpacking limits, far above any game, that stop a hostile archive from filling the disk.
pub(super) const LIMITS: Limits = Limits {
    bytes: 8 * 1024 * 1024 * 1024,
    files: 50_000,
};

/// The contents of a game's `odyssey-game.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Manifest {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub platform: String,
    /// Path of the program, relative to the game's folder.
    pub program: PathBuf,
}

/// The build key of this computer, such as `linux-x86_64`.
pub(super) fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Checks that `id` matches `[a-z0-9-]+`, because ids name folders.
pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A `/` separated relative path that cannot leave the folder it is joined to.
fn relative_path(name: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in name.split('/') {
        // Windows drops trailing dots and spaces, so `.. ` would climb and `a.` would alias `a`.
        // A colon is a drive letter or an alternate data stream there.
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part.contains(['\\', ':'])
            || part.chars().any(char::is_control)
        {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

fn invalid(detail: impl std::fmt::Display) -> Failure {
    Failure::new(Reason::Invalid, detail)
}

/// Sorts an unpacking error into the archive's fault (bad data) or the disk's.
fn unpack_error(error: io::Error) -> Failure {
    match error.kind() {
        io::ErrorKind::InvalidData
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::AlreadyExists => invalid(error),
        _ => Failure::new(Reason::Disk, error),
    }
}

pub(super) fn parse_manifest(bytes: &[u8]) -> Result<Manifest, Failure> {
    #[derive(Deserialize)]
    struct Raw {
        schema: u32,
        id: String,
        name: String,
        version: String,
        platform: String,
        program: String,
    }
    let raw: Raw = serde_json::from_slice(bytes).map_err(invalid)?;
    if raw.schema != 1 {
        return Err(invalid(format!("unknown schema {}", raw.schema)));
    }
    if !valid_id(&raw.id) || raw.name.trim().is_empty() {
        return Err(invalid("the game's id or name is not usable"));
    }
    Ok(Manifest {
        version: Version::parse(&raw.version).map_err(invalid)?,
        program: relative_path(&raw.program)
            .ok_or_else(|| invalid(format!("unsafe program path {:?}", raw.program)))?,
        id: raw.id,
        name: raw.name,
        platform: raw.platform,
    })
}

/// Reads a manifest from `source`, refusing one that is implausibly large.
pub(super) fn read_capped_manifest(source: impl Read) -> Result<Manifest, Failure> {
    let mut bytes = Vec::new();
    source
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(invalid)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(invalid(format!("{MANIFEST} is too large")));
    }
    parse_manifest(&bytes)
}

/// The number of records in the central directory that starts at `start`.
fn central_records(file: &File, start: u64) -> io::Result<usize> {
    const HEADER_BYTES: usize = 46;
    // Offsets of the name, extra field and comment lengths that follow each header.
    const LENGTHS: [usize; 3] = [28, 30, 32];
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(start))?;
    let mut header = [0; HEADER_BYTES];
    let mut records = 0;
    while reader.read_exact(&mut header).is_ok() && header.starts_with(b"PK\x01\x02") {
        let skip = LENGTHS
            .iter()
            .map(|&at| i64::from(u16::from_le_bytes([header[at], header[at + 1]])))
            .sum();
        reader.seek_relative(skip)?;
        records += 1;
    }
    Ok(records)
}

fn open(file: &File) -> Result<ZipArchive<BufReader<&File>>, Failure> {
    let zip = ZipArchive::new(BufReader::new(file)).map_err(invalid)?;
    // The zip crate keeps one entry for each name, so a repeated name only shows in the count.
    if central_records(file, zip.central_directory_start()).map_err(invalid)? != zip.len() {
        return Err(invalid("the archive lists a path twice"));
    }
    Ok(zip)
}

/// The manifest at the root of the zip file, without unpacking anything.
pub(super) fn manifest(file: &File) -> Result<Manifest, Failure> {
    let mut zip = open(file)?;
    let entry = zip.by_name(MANIFEST).map_err(invalid)?;
    read_capped_manifest(entry)
}

/// Writes the zip file's contents into `dest`, which must be empty. Only the executable bit of
/// each file's permissions is kept.
pub(super) fn unpack(file: &File, dest: &Path, limits: Limits) -> Result<(), Failure> {
    let mut zip = open(file)?;
    if zip.len() > limits.files {
        return Err(invalid(format!("more than {} files", limits.files)));
    }
    let mut seen = HashSet::new();
    let mut remaining = limits.bytes;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(invalid)?;
        // Archives made on Windows can store `\` separators.
        let name = entry.name().map_err(invalid)?.replace('\\', "/");
        if entry.is_symlink() {
            return Err(invalid(format!("{name} is a symbolic link")));
        }
        let folder = name.strip_suffix('/');
        let relative = relative_path(folder.unwrap_or(&name))
            .ok_or_else(|| invalid(format!("unsafe path {name:?}")))?;
        let target = dest.join(&relative);
        if !seen.insert(relative) {
            return Err(invalid(format!("{name} appears twice")));
        }
        if folder.is_some() {
            std::fs::create_dir_all(&target).map_err(unpack_error)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(unpack_error)?;
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            let executable = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0);
            options.mode(if executable { 0o777 } else { 0o666 })
        };
        let mut output = options.open(&target).map_err(unpack_error)?;
        let written =
            io::copy(&mut (&mut entry).take(remaining + 1), &mut output).map_err(unpack_error)?;
        remaining = remaining
            .checked_sub(written)
            .ok_or_else(|| invalid(format!("more than {} bytes unpacked", limits.bytes)))?;
    }
    Ok(())
}
