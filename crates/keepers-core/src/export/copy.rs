//! Copies and moves that never lose a file: every copy is synced and its SHA-256 compared with
//! the source's before anything else happens; a move is a rename, and only where the rename would
//! cross volumes a copy, a check, then the delete of the source. A copy that does not match is
//! removed and the source stays.

use std::io;
use std::path::Path;

use super::fs::ExportFs;
use super::log::MoveMethod;

/// Why a copy or a move did not happen.
#[derive(Debug)]
pub(crate) enum TransferError {
    /// The copy's SHA-256 differs from the source's: the copy was removed, the source kept.
    Mismatch,
    /// The file system refused.
    Io(io::Error),
}

impl From<io::Error> for TransferError {
    fn from(e: io::Error) -> Self {
        TransferError::Io(e)
    }
}

/// Creates the folder that will hold `to`.
fn make_parent(fs: &dyn ExportFs, to: &Path) -> io::Result<()> {
    match to.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => fs.create_dir_all(dir),
        _ => Ok(()),
    }
}

/// Copies `from` (whose SHA-256 is `sha256`) to the new file `to` and checks the copy.
pub(crate) fn copy_verified(
    fs: &dyn ExportFs,
    from: &Path,
    to: &Path,
    sha256: &str,
) -> Result<(), TransferError> {
    make_parent(fs, to)?;
    fs.copy_new(from, to)?;
    if fs.sha256(to)? != sha256 {
        fs.remove(to)?;
        return Err(TransferError::Mismatch);
    }
    Ok(())
}

/// Moves `from` (whose SHA-256 is `sha256`) to `to`: a rename, or across volumes a checked copy
/// followed by the delete of `from`.
pub(crate) fn move_verified(
    fs: &dyn ExportFs,
    from: &Path,
    to: &Path,
    sha256: &str,
) -> Result<MoveMethod, TransferError> {
    make_parent(fs, to)?;
    match fs.rename(from, to) {
        Ok(()) => Ok(MoveMethod::Rename),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_verified(fs, from, to, sha256)?;
            if let Err(e) = fs.remove(from) {
                match fs.meta(from) {
                    // The original is gone all the same (another program removed it, or a
                    // share reported an error for a delete that worked): the verified copy is
                    // now the only one, so the move counts as done and is logged.
                    Ok(None) => return Ok(MoveMethod::CopyDelete),
                    // The original is still there, unchanged: the move did not happen, so the
                    // copy goes too. Left in place it would be in no log, and undo could never
                    // remove it.
                    Ok(Some(meta))
                        if meta.is_file && fs.sha256(from).is_ok_and(|h| h == sha256) =>
                    {
                        let _ = fs.remove(to);
                    }
                    // Anything else: keep both rather than risk the only good copy.
                    _ => {}
                }
                return Err(TransferError::Io(e));
            }
            Ok(MoveMethod::CopyDelete)
        }
        Err(e) => Err(TransferError::Io(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{FsMeta, RealFs};
    use std::path::PathBuf;

    /// The real file system, except that renames cross volumes and, when asked, every copy has
    /// one byte changed.
    struct OtherVolume {
        corrupt: bool,
        /// Deleting this file fails, as a file held open by another program does on Windows.
        locked: Option<PathBuf>,
        /// The failed delete of `locked` removed the file all the same (a share that reports an
        /// error for a retried delete that worked).
        deleted_anyway: bool,
    }

    impl ExportFs for OtherVolume {
        fn meta(&self, path: &Path) -> io::Result<Option<FsMeta>> {
            RealFs.meta(path)
        }
        fn list(&self, dir: &Path) -> io::Result<Vec<String>> {
            RealFs.list(dir)
        }
        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            RealFs.read(path)
        }
        fn sha256(&self, path: &Path) -> io::Result<String> {
            RealFs.sha256(path)
        }
        fn available_space(&self, dir: &Path) -> io::Result<u64> {
            RealFs.available_space(dir)
        }
        fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
            RealFs.create_dir_all(dir)
        }
        fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
            RealFs.write_new(path, bytes)
        }
        fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
            RealFs.replace(path, bytes)
        }
        fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()> {
            let mut bytes = RealFs.read(from)?;
            if self.corrupt {
                bytes[0] ^= 0xFF;
            }
            RealFs.write_new(to, &bytes)
        }
        fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::CrossesDevices))
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            if self.locked.as_deref() == Some(path) {
                if self.deleted_anyway {
                    RealFs.remove(path)?;
                    return Err(io::Error::from(io::ErrorKind::NotFound));
                }
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            RealFs.remove(path)
        }
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("IMG_0001.CR3");
        RealFs.write_new(&from, b"raw bytes").unwrap();
        let to = dir.path().join("out").join("IMG_0001.CR3");
        let sha = RealFs.sha256(&from).unwrap();
        (dir, from, to, sha)
    }

    #[test]
    fn a_move_on_one_volume_is_a_rename() {
        let (_dir, from, to, sha) = setup();
        let method = move_verified(&RealFs, &from, &to, &sha).unwrap();
        assert_eq!(method, MoveMethod::Rename);
        assert!(RealFs.meta(&from).unwrap().is_none());
        assert_eq!(RealFs.sha256(&to).unwrap(), sha);
    }

    #[test]
    fn a_move_across_volumes_copies_checks_and_deletes() {
        let (_dir, from, to, sha) = setup();
        let fs = OtherVolume {
            corrupt: false,
            locked: None,
            deleted_anyway: false,
        };
        assert_eq!(
            move_verified(&fs, &from, &to, &sha).unwrap(),
            MoveMethod::CopyDelete
        );
        assert!(RealFs.meta(&from).unwrap().is_none());
        assert_eq!(RealFs.sha256(&to).unwrap(), sha);
    }

    #[test]
    fn a_bad_copy_is_removed_and_the_original_kept() {
        let (_dir, from, to, sha) = setup();
        let fs = OtherVolume {
            corrupt: true,
            locked: None,
            deleted_anyway: false,
        };
        assert!(matches!(
            move_verified(&fs, &from, &to, &sha),
            Err(TransferError::Mismatch)
        ));
        assert_eq!(RealFs.sha256(&from).unwrap(), sha, "the original stays");
        assert!(RealFs.meta(&to).unwrap().is_none(), "the bad copy is gone");
        assert!(matches!(
            copy_verified(&fs, &from, &to, &sha),
            Err(TransferError::Mismatch)
        ));
        assert!(RealFs.meta(&to).unwrap().is_none());
        copy_verified(&RealFs, &from, &to, &sha).unwrap();
        assert!(matches!(
            copy_verified(&RealFs, &from, &to, &sha),
            Err(TransferError::Io(_))
        ));
    }

    #[test]
    fn a_move_whose_original_cannot_be_deleted_keeps_the_original_and_removes_the_copy() {
        let (_dir, from, to, sha) = setup();
        let fs = OtherVolume {
            corrupt: false,
            locked: Some(from.clone()),
            deleted_anyway: false,
        };
        assert!(matches!(
            move_verified(&fs, &from, &to, &sha),
            Err(TransferError::Io(_))
        ));
        assert_eq!(RealFs.sha256(&from).unwrap(), sha, "the original stays");
        assert!(
            RealFs.meta(&to).unwrap().is_none(),
            "the copy is removed, so nothing is left that no log records"
        );
    }

    #[test]
    fn a_move_whose_original_is_gone_after_a_failed_delete_keeps_the_copy() {
        let (_dir, from, to, sha) = setup();
        let fs = OtherVolume {
            corrupt: false,
            locked: Some(from.clone()),
            deleted_anyway: true,
        };
        assert_eq!(
            move_verified(&fs, &from, &to, &sha).unwrap(),
            MoveMethod::CopyDelete,
            "with the original gone the move is done, so it is logged and undo can bring it back"
        );
        assert!(RealFs.meta(&from).unwrap().is_none());
        assert_eq!(RealFs.sha256(&to).unwrap(), sha, "the only copy stays");
    }
}
