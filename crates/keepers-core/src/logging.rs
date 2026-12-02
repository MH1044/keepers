//! The log file, `data/logs/keepers.log`, rotated at 1 MB to three files (`keepers.log`,
//! `keepers.log.1`, `keepers.log.2`). Events are written synchronously, each by opening the file,
//! appending one line and closing it, so the file is complete when the logging call returns and
//! no handle stays open. Log lines carry stage names, counts and error codes, never content.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;

use crate::paths::DataDir;

/// Rotate when the current file would grow past this size.
const MAX_BYTES: u64 = 1_000_000;
/// The current file plus this many older ones.
const KEEP_OLD: u32 = 2;

/// A dispatcher that writes `info` and above to `data/logs/keepers.log`.
pub fn file_dispatch(data: &DataDir) -> io::Result<tracing::Dispatch> {
    fs::create_dir_all(data.logs_dir())?;
    let path = data.log_path();
    // Fail now, not on the first event, when the file cannot be opened.
    drop(OpenOptions::new().create(true).append(true).open(&path)?);
    let writer = RotatingLog {
        path: Arc::new(path),
        lock: Arc::new(Mutex::new(())),
    };
    let subscriber = tracing_subscriber::fmt()
        .with_writer(writer)
        .with_timer(EnvTime)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    Ok(tracing::Dispatch::new(subscriber))
}

/// Stamps each line through the clock in `env.rs`, the only place the core reads the time.
struct EnvTime;

impl tracing_subscriber::fmt::time::FormatTime for EnvTime {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> std::fmt::Result {
        use crate::env::{Clock, SystemClock};
        write!(w, "{}", SystemClock.now_utc())
    }
}

#[derive(Clone)]
struct RotatingLog {
    path: Arc<PathBuf>,
    lock: Arc<Mutex<()>>,
}

impl<'a> MakeWriter<'a> for RotatingLog {
    type Writer = LogLine;

    fn make_writer(&'a self) -> LogLine {
        LogLine {
            log: self.clone(),
            buf: Vec::new(),
        }
    }
}

/// One formatted event, written to the file when flushed or dropped.
struct LogLine {
    log: RotatingLog,
    buf: Vec<u8>,
}

impl Write for LogLine {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let _guard = self.log.lock.lock().unwrap_or_else(|p| p.into_inner());
        append_rotating(&self.log.path, &self.buf)?;
        self.buf.clear();
        Ok(())
    }
}

impl Drop for LogLine {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

fn rotated(path: &Path, n: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    PathBuf::from(name)
}

fn append_rotating(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size > 0 && size + bytes.len() as u64 > MAX_BYTES {
        let _ = fs::remove_file(rotated(path, KEEP_OLD));
        for n in (1..KEEP_OLD).rev() {
            let from = rotated(path, n);
            if from.exists() {
                fs::rename(&from, rotated(path, n + 1))?;
            }
        }
        fs::rename(path, rotated(path, 1))?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_reach_the_file_before_the_call_returns() {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::under(dir.path());
        let dispatch = file_dispatch(&data).unwrap();
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!(stage = "scan", files = 3, "stage start");
            tracing::debug!("not at info");
        });
        let text = fs::read_to_string(data.log_path()).unwrap();
        assert!(text.contains("stage start"), "{text}");
        assert!(text.contains("files=3"), "{text}");
        assert!(!text.contains("not at info"));
    }

    #[test]
    fn rotates_at_one_megabyte_keeping_three_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keepers.log");
        let chunk = vec![b'x'; 400_000];
        for _ in 0..10 {
            append_rotating(&path, &chunk).unwrap();
        }
        assert!(fs::metadata(&path).unwrap().len() <= MAX_BYTES);
        assert!(rotated(&path, 1).exists());
        assert!(rotated(&path, 2).exists());
        assert!(!rotated(&path, 3).exists());
    }
}
