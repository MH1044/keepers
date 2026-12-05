//! Every file operation export performs. This is the only file of `export/` that touches the file
//! system: the photographer's files, the sidecars and the backups go through [`ExportFs`], which
//! tests replace to fake free space or a bad copy; the export logs in Keepers' data folder go
//! through the few functions at the end, which always use the real file system.
//!
//! Nothing here overwrites a file it was not asked to replace: new files are created with
//! `create_new`, a rename refuses an existing target, and a replacement is written beside the
//! file first and renamed over it once synced.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

/// Size, kind and modification time of a path, taken without following links.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FsMeta {
    /// A regular file (not a folder, a link or a device).
    pub is_file: bool,
    /// Length in bytes.
    pub size: u64,
    /// Modification time in nanoseconds since the Unix epoch (negative before it).
    pub mtime_ns: i64,
}

/// Everything export does to files, injected so tests can fake free space or a bad copy.
pub trait ExportFs: Send + Sync {
    /// `None` when nothing is at `path`; links are not followed.
    fn meta(&self, path: &Path) -> io::Result<Option<FsMeta>>;
    /// The names of the entries of a folder, in any order; a missing folder is empty.
    fn list(&self, dir: &Path) -> io::Result<Vec<String>>;
    /// The whole file.
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// SHA-256 of the file as lowercase hex, read in pieces.
    fn sha256(&self, path: &Path) -> io::Result<String>;
    /// Free bytes for this user on the volume of `dir`, or of its nearest existing ancestor.
    fn available_space(&self, dir: &Path) -> io::Result<u64>;
    fn create_dir_all(&self, dir: &Path) -> io::Result<()>;
    /// Writes a new file and syncs it; fails when something is already at `path`.
    fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    /// Writes a temporary file beside `path`, syncs it and renames it over `path`.
    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    /// Copies `from` to a new file `to` and syncs it; fails when something is already at `to`.
    fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Renames `from` to `to`; fails when something is already at `to`, and with
    /// [`io::ErrorKind::CrossesDevices`] when the two are on different volumes.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Removes a file.
    fn remove(&self, path: &Path) -> io::Result<()>;
}

/// The real file system: `std::fs`, with free space from `statvfs` (Unix) or
/// `GetDiskFreeSpaceExW` (Windows).
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFs;

fn mtime_ns(meta: &fs::Metadata) -> i64 {
    match meta.modified() {
        Ok(time) => match time.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
            Err(before) => -i64::try_from(before.duration().as_nanos()).unwrap_or(i64::MAX),
        },
        Err(_) => 0,
    }
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn already_exists(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{} already exists", path.display()),
    )
}

/// Lowercase hex of a SHA-256 digest.
pub(crate) fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of bytes in memory, as lowercase hex.
pub(crate) fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Writes `bytes` to a file that must not exist yet and syncs it; the file is removed again when
/// the write fails part way.
fn write_created(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    if written.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    written
}

impl ExportFs for RealFs {
    fn meta(&self, path: &Path) -> io::Result<Option<FsMeta>> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(Some(FsMeta {
                is_file: meta.file_type().is_file(),
                size: meta.len(),
                mtime_ns: mtime_ns(&meta),
            })),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<String>> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut names = Vec::new();
        for entry in entries {
            names.push(entry?.file_name().to_string_lossy().into_owned());
        }
        Ok(names)
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
    }

    fn sha256(&self, path: &Path) -> io::Result<String> {
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex(&hasher.finalize()))
    }

    fn available_space(&self, dir: &Path) -> io::Result<u64> {
        let mut at = dir;
        while !at.exists() {
            match at.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => at = parent,
                _ => break,
            }
        }
        free_space(at)
    }

    fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)
    }

    fn write_new(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        write_created(path, bytes)
    }

    fn replace(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A temporary name nobody else uses, beside the file so the rename stays on its volume.
        let mut n = 0u32;
        let temp = loop {
            let candidate: PathBuf = dir.join(format!(".{name}.keepers-{n}.tmp"));
            if !exists(&candidate)? {
                break candidate;
            }
            n += 1;
        };
        write_created(&temp, bytes)?;
        fs::rename(&temp, path).inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
    }

    fn copy_new(&self, from: &Path, to: &Path) -> io::Result<()> {
        let mut source = File::open(from)?;
        let mut target = OpenOptions::new().write(true).create_new(true).open(to)?;
        let copied = io::copy(&mut source, &mut target).and_then(|_| target.sync_all());
        if copied.is_err() {
            drop(target);
            let _ = fs::remove_file(to);
        }
        copied
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        // `fs::rename` replaces an existing target on every platform; a move never may.
        if exists(to)? {
            return Err(already_exists(to));
        }
        fs::rename(from, to)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
}

/// Free bytes for this user on the volume holding `path`.
#[cfg(unix)]
fn free_space(path: &Path) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a path with a NUL byte"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c_path` is a NUL-terminated string that outlives the call, and `stats` points to
    // writable memory the size of a `statvfs`, which the call fills when it returns 0.
    let status = unsafe { libc::statvfs(c_path.as_ptr(), stats.as_mut_ptr()) };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `statvfs` returned 0, so it initialised every field.
    let stats = unsafe { stats.assume_init() };
    #[allow(clippy::unnecessary_cast)] // the field types differ between Unix systems
    Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

/// Free bytes for this user on the volume holding `path`.
#[cfg(windows)]
fn free_space(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call; `available` is a
    // writable u64; the two totals the call can also report are not asked for (null).
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(available)
}

/// Free bytes on another kind of system: unknown, so no export is refused for space.
#[cfg(not(any(unix, windows)))]
fn free_space(_path: &Path) -> io::Result<u64> {
    Ok(u64::MAX)
}

// The export logs, in Keepers' data folder.

/// Creates a log file with its first line, synced; fails when the file exists.
pub(crate) fn create_log(path: &Path, line: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    write_created(path, format!("{line}\n").as_bytes())
}

/// Appends one line to a log and syncs it; a line is started on a fresh line even when the file
/// ends in a torn one.
pub(crate) fn append_log(path: &Path, line: &str) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};

    let mut file = OpenOptions::new().read(true).append(true).open(path)?;
    let len = file.metadata()?.len();
    let mut ends_cleanly = true;
    if len > 0 {
        let mut last = [0u8; 1];
        file.seek(SeekFrom::Start(len - 1))?;
        file.read_exact(&mut last)?;
        ends_cleanly = last[0] == b'\n';
    }
    let mut text = String::with_capacity(line.len() + 2);
    if !ends_cleanly {
        text.push('\n');
    }
    text.push_str(line);
    text.push('\n');
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// A log's text; `NotFound` when it does not exist.
pub(crate) fn read_log_text(path: &Path) -> io::Result<String> {
    fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// The names of a folder's entries, sorted; a missing folder has none.
pub(crate) fn list_names(dir: &Path) -> io::Result<Vec<String>> {
    let mut names = RealFs.list(dir)?;
    names.sort();
    Ok(names)
}

/// Whether a file is at `path`.
pub(crate) fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_files_are_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let fs = RealFs;
        let a = dir.path().join("a.xmp");
        let b = dir.path().join("b.xmp");
        fs.write_new(&a, b"one").unwrap();
        assert_eq!(
            fs.write_new(&a, b"two").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs.read(&a).unwrap(), b"one");
        fs.copy_new(&a, &b).unwrap();
        assert_eq!(
            fs.copy_new(&a, &b).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs.rename(&a, &b).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs.read(&a).unwrap(),
            b"one",
            "the refused rename moved nothing"
        );
        fs.replace(&b, b"three").unwrap();
        assert_eq!(fs.read(&b).unwrap(), b"three");
        let mut names = fs.list(dir.path()).unwrap();
        names.sort();
        assert_eq!(names, ["a.xmp", "b.xmp"], "no temporary file is left");
        let c = dir.path().join("sub").join("c.xmp");
        fs.create_dir_all(c.parent().unwrap()).unwrap();
        fs.rename(&a, &c).unwrap();
        assert!(fs.meta(&a).unwrap().is_none());
        let meta = fs.meta(&c).unwrap().unwrap();
        assert!(meta.is_file);
        assert_eq!(meta.size, 3);
        assert!(!fs.meta(dir.path()).unwrap().unwrap().is_file);
        fs.remove(&c).unwrap();
        assert!(fs.meta(&c).unwrap().is_none());
        assert!(fs.list(&dir.path().join("missing")).unwrap().is_empty());
    }

    #[test]
    fn hashes_are_lowercase_hex_of_the_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x");
        RealFs.write_new(&path, b"abc").unwrap();
        let known = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(RealFs.sha256(&path).unwrap(), known);
        assert_eq!(sha256_bytes(b"abc"), known);
    }

    #[test]
    fn free_space_is_read_from_the_nearest_existing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("not").join("yet").join("there");
        let free = RealFs.available_space(&deep).unwrap();
        assert!(free > 0);
    }

    #[test]
    fn logs_are_created_once_and_appended_line_by_line() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("exports").join("s").join("x-0001.jsonl");
        create_log(&log, "{\"op\":\"export\"}").unwrap();
        assert!(create_log(&log, "again").is_err());
        append_log(&log, "{\"op\":\"copy\"}").unwrap();
        assert_eq!(
            read_log_text(&log).unwrap(),
            "{\"op\":\"export\"}\n{\"op\":\"copy\"}\n"
        );
        assert!(is_file(&log));
        assert_eq!(
            list_names(&dir.path().join("exports").join("s")).unwrap(),
            ["x-0001.jsonl"]
        );
    }
}
