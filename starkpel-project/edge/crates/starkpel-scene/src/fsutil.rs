//! Opening the files of a bundle without following symbolic links or special files.
//!
//! Every entry below the bundle root must be a plain directory (`blobs`) or a regular file.
//! The check is `symlink_metadata` before opening plus, on Unix, a comparison of device and
//! inode between that check and the opened file, so that an entry swapped for a link between
//! the two is noticed. The bundle root itself may be reached through a link: it is
//! canonicalised first.

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::error::{BundleError, BundleFile, UnsafeFileReason};

/// A regular file of the bundle, opened, with its size as seen on the open handle.
pub(crate) struct PlainFile {
    pub(crate) file: File,
    pub(crate) len: u64,
}

/// Canonical form of the bundle root; it must be a directory.
pub(crate) fn canonical_root(dir: &Path) -> Result<PathBuf, BundleError> {
    let root =
        fs::canonicalize(dir).map_err(|e| BundleError::BundleDirectory { kind: e.kind() })?;
    let meta = fs::metadata(&root).map_err(|e| BundleError::BundleDirectory { kind: e.kind() })?;
    if !meta.is_dir() {
        return Err(BundleError::BundleDirectory {
            kind: io::ErrorKind::NotADirectory,
        });
    }
    Ok(root)
}

fn classify_link(root: &Path, path: &Path) -> UnsafeFileReason {
    match fs::canonicalize(path) {
        Ok(target) if target.starts_with(root) => UnsafeFileReason::SymlinkInsideBundle,
        Ok(_) => UnsafeFileReason::SymlinkOutsideBundle,
        Err(_) => UnsafeFileReason::DanglingSymlink,
    }
}

/// `symlink_metadata` of an entry: `None` when it does not exist.
fn entry_metadata(path: &Path, file: &BundleFile) -> Result<Option<Metadata>, BundleError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(BundleError::Io {
            file: file.clone(),
            kind: e.kind(),
        }),
    }
}

#[cfg(unix)]
fn same_entry(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_entry(a: &Metadata, b: &Metadata) -> bool {
    a.len() == b.len() && a.file_type() == b.file_type()
}

/// Checks that `root/blobs` is a plain directory. `Ok(false)` when it does not exist.
pub(crate) fn check_blobs_dir(root: &Path) -> Result<bool, BundleError> {
    let path = root.join("blobs");
    let file = BundleFile::BlobsDirectory;
    let Some(meta) = entry_metadata(&path, &file)? else {
        return Ok(false);
    };
    if meta.file_type().is_symlink() {
        return Err(BundleError::UnsafeFile {
            file,
            reason: classify_link(root, &path),
        });
    }
    if !meta.is_dir() {
        return Err(BundleError::UnsafeFile {
            file,
            reason: UnsafeFileReason::NotRegularFile,
        });
    }
    Ok(true)
}

/// Opens `root/relative` (a path of plain components) as a regular file of the bundle.
/// `Ok(None)` when it does not exist.
pub(crate) fn open_plain(
    root: &Path,
    relative: &str,
    file: BundleFile,
) -> Result<Option<PlainFile>, BundleError> {
    let path = root.join(relative);
    let Some(before) = entry_metadata(&path, &file)? else {
        return Ok(None);
    };
    if before.file_type().is_symlink() {
        return Err(BundleError::UnsafeFile {
            reason: classify_link(root, &path),
            file,
        });
    }
    if !before.is_file() {
        return Err(BundleError::UnsafeFile {
            file,
            reason: UnsafeFileReason::NotRegularFile,
        });
    }
    let handle = match File::open(&path) {
        Ok(handle) => handle,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(BundleError::Io {
                file,
                kind: e.kind(),
            })
        }
    };
    let after = handle.metadata().map_err(|e| BundleError::Io {
        file: file.clone(),
        kind: e.kind(),
    })?;
    if !after.is_file() || !same_entry(&before, &after) {
        return Err(BundleError::UnsafeFile {
            file,
            reason: UnsafeFileReason::ChangedWhileOpening,
        });
    }
    Ok(Some(PlainFile {
        len: after.len(),
        file: handle,
    }))
}

/// Reads exactly `len` bytes and checks that nothing follows. `Ok(None)` when the file is
/// shorter or longer than `len` (it changed after its size was checked).
pub(crate) fn read_exact_len(file: &mut File, len: u64) -> io::Result<Option<Vec<u8>>> {
    let Ok(capacity) = usize::try_from(len) else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
    // `take(len + 1)` reads one byte more than expected, to notice a file that grew.
    let read = file.take(len.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok((read as u64 == len).then_some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_exact_len_notices_short_and_long_files() {
        let dir = std::env::temp_dir().join(format!(
            "starkpel-scene-fsutil-{}-{}",
            std::process::id(),
            line!()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f.bin");
        fs::write(&path, [1u8, 2, 3, 4]).unwrap();
        let mut f = File::open(&path).unwrap();
        assert_eq!(read_exact_len(&mut f, 4).unwrap(), Some(vec![1, 2, 3, 4]));
        let mut f = File::open(&path).unwrap();
        assert_eq!(read_exact_len(&mut f, 3).unwrap(), None);
        let mut f = File::open(&path).unwrap();
        assert_eq!(read_exact_len(&mut f, 5).unwrap(), None);
        let mut f = File::open(&path).unwrap();
        assert_eq!(read_exact_len(&mut f, 0).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
