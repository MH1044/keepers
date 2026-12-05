//! Model downloads and verification (`docs/modules/03-faces-and-eyes.md`, "Downloads and
//! verification"). This is the only file of the models module that writes: the part file, the
//! rename into place and the verification record, all inside the models folder.
//!
//! Nothing here runs without a command: the caller hands in the HTTP client, and tests hand in a
//! fake or a localhost server.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::ModelError;
use super::registry::{Group, ModelEntry, Registry, Task};
use crate::env::CancelToken;
use crate::progress::{Progress, ProgressEvent};

/// The progress stage of a download.
const STAGE: &str = "download";
/// A progress event is sent each time another MiB has been written.
const MIB: u64 = 1 << 20;
/// A body that breaks off mid-way is asked for again this many more times.
const BROKEN_BODY_RETRIES: u32 = 3;
/// The verification record beside each model file.
const RECORD: &str = "verified.json";

/// The answer to a GET: its status and its body.
pub struct HttpResponse {
    /// The HTTP status code.
    pub status: u16,
    /// The body, read as it arrives.
    pub body: Box<dyn Read + Send>,
}

/// Why a GET got no answer.
#[derive(Debug)]
pub enum HttpError {
    /// Refused, unreachable, the name did not resolve, or a timeout: there is no connection.
    Offline,
    /// Anything else, TLS failures included.
    Io(io::Error),
}

/// The only way the core reaches the network for models.
pub trait HttpGet: Send + Sync {
    /// GET `url`; when `offset > 0` the request carries `Range: bytes={offset}-`.
    fn get(&self, url: &str, offset: u64) -> Result<HttpResponse, HttpError>;
}

/// The real client: `ureq` over rustls with the `ring` provider, trusting the operating system's
/// root certificates. Redirects are followed (the registry's URLs redirect to content servers)
/// and keep the `Range` header; an HTTP error status is an answer, not an error.
pub struct UreqHttp {
    agent: ureq::Agent,
}

impl UreqHttp {
    /// A client with the operating system's root certificates. Certificates the system store
    /// cannot give are skipped; with none at all every https request fails as an `Io` error.
    pub fn new() -> UreqHttp {
        use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
        let roots: Vec<Certificate<'static>> = rustls_native_certs::load_native_certs()
            .certs
            .iter()
            .map(|der| Certificate::from_der(der.as_ref()).to_owned())
            .collect();
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(RootCerts::new_with_certs(&roots))
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .build();
        UreqHttp {
            agent: config.new_agent(),
        }
    }
}

impl Default for UreqHttp {
    fn default() -> Self {
        UreqHttp::new()
    }
}

/// The error kinds that mean "no connection".
fn is_offline(kind: io::ErrorKind) -> bool {
    use io::ErrorKind as K;
    matches!(
        kind,
        K::ConnectionRefused
            | K::ConnectionReset
            | K::ConnectionAborted
            | K::NotConnected
            | K::TimedOut
            | K::HostUnreachable
            | K::NetworkUnreachable
            | K::NetworkDown
            | K::AddrNotAvailable
    )
}

/// Sorts a `ureq` error into "no connection" and everything else.
fn classify(err: ureq::Error) -> HttpError {
    match err {
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Timeout(_) => {
            HttpError::Offline
        }
        ureq::Error::Io(e) if is_offline(e.kind()) => HttpError::Offline,
        ureq::Error::Io(e) => HttpError::Io(e),
        other => HttpError::Io(io::Error::other(other.to_string())),
    }
}

impl HttpGet for UreqHttp {
    fn get(&self, url: &str, offset: u64) -> Result<HttpResponse, HttpError> {
        let mut request = self.agent.get(url);
        if offset > 0 {
            request = request.header("Range", format!("bytes={offset}-"));
        }
        let response = request.call().map_err(classify)?;
        let status = response.status().as_u16();
        let body = response.into_body().into_reader();
        Ok(HttpResponse {
            status,
            body: Box::new(body),
        })
    }
}

/// What `keepers models list` shows of one row. Serialised as
/// `{"id","task","group","size_bytes","installed","verified","licence"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelStatus {
    /// The row's id.
    pub id: String,
    /// What the model does.
    pub task: Task,
    /// Which download it belongs to.
    pub group: Group,
    /// The download size.
    pub size_bytes: u64,
    /// The file exists.
    pub installed: bool,
    /// The file was hashed equal to the registry and has not changed since.
    pub verified: bool,
    /// SPDX licence of the weights.
    pub licence: String,
}

/// The verification record `<models>/<id>/verified.json`: the file as last hashed and found
/// equal to the registry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    sha256: String,
    size_bytes: u64,
    mtime_ns: i64,
}

/// `<models>/<id>/<file>`.
pub(crate) fn model_path(dir: &Path, entry: &ModelEntry) -> PathBuf {
    dir.join(&entry.id).join(&entry.file)
}

fn part_path(dir: &Path, entry: &ModelEntry) -> PathBuf {
    dir.join(&entry.id).join(format!("{}.part", entry.file))
}

fn record_path(dir: &Path, entry: &ModelEntry) -> PathBuf {
    dir.join(&entry.id).join(RECORD)
}

/// A file's modification time in nanoseconds since the Unix epoch (negative before it).
fn mtime_ns(meta: &fs::Metadata) -> Option<i64> {
    let modified = meta.modified().ok()?;
    Some(match modified.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_nanos()).unwrap_or(i64::MAX),
    })
}

fn read_record(dir: &Path, entry: &ModelEntry) -> Option<Record> {
    let text = fs::read_to_string(record_path(dir, entry)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether the record vouches for the file as it is now: the registry's checksum and size, and
/// the file's current size and modification time.
fn record_matches(dir: &Path, entry: &ModelEntry, meta: &fs::Metadata) -> bool {
    read_record(dir, entry).is_some_and(|r| {
        r.sha256 == entry.sha256
            && r.size_bytes == entry.size_bytes
            && meta.len() == r.size_bytes
            && mtime_ns(meta) == Some(r.mtime_ns)
    })
}

/// Writes the record of the model file as it is now, through a temporary file so a reader
/// never sees half a record.
fn write_record(dir: &Path, entry: &ModelEntry) -> io::Result<()> {
    let meta = fs::metadata(model_path(dir, entry))?;
    let record = Record {
        sha256: entry.sha256.clone(),
        size_bytes: meta.len(),
        mtime_ns: mtime_ns(&meta).unwrap_or(0),
    };
    let text = serde_json::to_string(&record).expect("a verification record serialises");
    let path = record_path(dir, entry);
    let tmp = dir.join(&entry.id).join(format!("{RECORD}.part"));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, &path)
}

/// Removes a record that no longer vouches for anything; a missing one is fine.
fn remove_record(dir: &Path, entry: &ModelEntry) -> io::Result<()> {
    match fs::remove_file(record_path(dir, entry)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn remove_part(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// SHA-256 of a file, lowercase hex.
fn sha256_file(path: &Path) -> io::Result<String> {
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
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Installed and verified state of every registry row. Never hashes.
pub fn status(registry: &Registry, dir: &Path) -> Vec<ModelStatus> {
    registry
        .models
        .iter()
        .map(|entry| {
            let meta = fs::metadata(model_path(dir, entry))
                .ok()
                .filter(fs::Metadata::is_file);
            ModelStatus {
                id: entry.id.clone(),
                task: entry.task,
                group: entry.group,
                size_bytes: entry.size_bytes,
                installed: meta.is_some(),
                verified: meta.is_some_and(|m| record_matches(dir, entry, &m)),
                licence: entry.licence.clone(),
            }
        })
        .collect()
}

/// Whether a row's file is installed and verified (as [`status`] says).
pub(crate) fn is_verified(entry: &ModelEntry, dir: &Path) -> bool {
    fs::metadata(model_path(dir, entry))
        .ok()
        .filter(fs::Metadata::is_file)
        .is_some_and(|m| record_matches(dir, entry, &m))
}

/// Re-hashes a row's file. Equal: a fresh verification record is written. Different (or another
/// size): `Damaged`, and any old record is removed so the file no longer counts as verified. A
/// missing file is an `Io` error.
pub fn verify(entry: &ModelEntry, dir: &Path) -> Result<(), ModelError> {
    let path = model_path(dir, entry);
    let meta = fs::metadata(&path)?;
    let equal = meta.len() == entry.size_bytes && sha256_file(&path)? == entry.sha256;
    if !equal {
        remove_record(dir, entry)?;
        return Err(ModelError::Damaged {
            id: entry.id.clone(),
        });
    }
    // The record only saves a hash next time; a folder that cannot hold it (read-only) still
    // holds a good model.
    if write_record(dir, entry).is_err() {
        tracing::info!(
            stage = STAGE,
            code = "io",
            "verification record not written"
        );
    }
    Ok(())
}

/// Hashes a row's file only when its record does not vouch for it (it changed, or it was never
/// verified): what loading a model does.
pub(crate) fn ensure_verified(entry: &ModelEntry, dir: &Path) -> Result<(), ModelError> {
    if is_verified(entry, dir) {
        Ok(())
    } else {
        verify(entry, dir)
    }
}

/// How one response body ended.
enum BodyEnd {
    /// The body ended; the part file holds what arrived.
    Ended,
    /// More bytes arrived than the registry's size; reading stopped.
    TooLong,
    /// The token was cancelled between two reads.
    Cancelled,
    /// Reading the body failed (the connection broke off).
    Broken(io::Error),
}

/// Where a download stands: the part file's length and the `done` of the last progress event.
struct Tally {
    written: u64,
    reported: Option<u64>,
}

/// Copies a body into the part file, sending a progress event each time another MiB is written.
/// Write errors are returned as errors; read errors end the body.
fn copy_body(
    body: &mut dyn Read,
    file: &mut File,
    tally: &mut Tally,
    entry: &ModelEntry,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> io::Result<BodyEnd> {
    let mut buf = vec![0u8; 1 << 16];
    loop {
        if cancel.is_cancelled() {
            return Ok(BodyEnd::Cancelled);
        }
        let n = match body.read(&mut buf) {
            Ok(0) => return Ok(BodyEnd::Ended),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Ok(BodyEnd::Broken(e)),
        };
        // Never write past the registry's size: such bytes could not match its checksum.
        let room = entry.size_bytes.saturating_sub(tally.written);
        let take = n.min(usize::try_from(room).unwrap_or(usize::MAX));
        file.write_all(&buf[..take])?;
        let before = tally.written;
        tally.written += take as u64;
        if tally.written / MIB > before / MIB {
            progress.report(&ProgressEvent::Progress {
                stage: STAGE.into(),
                done: tally.written,
                total: entry.size_bytes,
            });
            tally.reported = Some(tally.written);
        }
        if take < n {
            return Ok(BodyEnd::TooLong);
        }
    }
}

/// Downloads a row's file into `<dir>/<id>/<file>` (`dir` is the models folder) and returns its
/// path. The bytes go to `<file>.part` first, resumed with a `Range` request when a part file
/// exists; a complete part file is hashed, renamed into place (replacing an older file) and
/// recorded as verified. A mismatch deletes the part file.
///
/// Status 206 appends, 200 starts the part file again, 416 deletes it and starts once more from
/// zero, and anything else is `Http` (the part file is kept). A body that breaks off is asked for
/// again from the part file's length up to three more times. A cancelled token leaves the part
/// file for a later resume. Progress: one `download` event per MiB written and one at the end,
/// `done` and `total` in bytes.
pub fn download(
    entry: &ModelEntry,
    dir: &Path,
    http: &dyn HttpGet,
    progress: &dyn Progress,
    cancel: &CancelToken,
) -> Result<PathBuf, ModelError> {
    let folder = dir.join(&entry.id);
    fs::create_dir_all(&folder)?;
    let part = part_path(dir, entry);
    let target = model_path(dir, entry);
    let mut broken_left = BROKEN_BODY_RETRIES;
    // A 416, or a body longer than the registry's size, starts once more from zero.
    let mut restart_left = 1u32;
    let mut reported = None;
    loop {
        if cancel.is_cancelled() {
            return Err(ModelError::Cancelled);
        }
        let mut have = match fs::metadata(&part) {
            Ok(meta) => meta.len(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e.into()),
        };
        if have > entry.size_bytes {
            remove_part(&part)?;
            have = 0;
        }
        if have == entry.size_bytes {
            break;
        }
        let response = http.get(&entry.url, have).map_err(|e| match e {
            HttpError::Offline => ModelError::Offline,
            HttpError::Io(e) => ModelError::Io(e),
        })?;
        let append = match response.status {
            206 if have > 0 => true,
            // A 206 to a request without `Range` starts at byte 0, like a 200.
            200 | 206 => false,
            416 if restart_left > 0 => {
                restart_left -= 1;
                remove_part(&part)?;
                continue;
            }
            code => {
                return Err(ModelError::Http {
                    id: entry.id.clone(),
                    code,
                });
            }
        };
        let mut file = if append {
            OpenOptions::new().append(true).open(&part)?
        } else {
            File::create(&part)?
        };
        let mut tally = Tally {
            written: if append { have } else { 0 },
            reported,
        };
        let mut body = response.body;
        let end = copy_body(&mut *body, &mut file, &mut tally, entry, progress, cancel)?;
        file.flush()?;
        drop(file);
        let written = tally.written;
        reported = tally.reported;
        match end {
            BodyEnd::Cancelled => return Err(ModelError::Cancelled),
            BodyEnd::TooLong if restart_left > 0 => {
                restart_left -= 1;
                remove_part(&part)?;
            }
            BodyEnd::TooLong => {
                remove_part(&part)?;
                return Err(ModelError::ChecksumMismatch {
                    id: entry.id.clone(),
                });
            }
            BodyEnd::Ended if written >= entry.size_bytes => {}
            // A body that ended short is a broken one too: ask again from where it stopped.
            BodyEnd::Ended | BodyEnd::Broken(_) if broken_left > 0 => broken_left -= 1,
            BodyEnd::Broken(e) => return Err(ModelError::Io(e)),
            BodyEnd::Ended => {
                return Err(ModelError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the download ended early",
                )));
            }
        }
    }
    if sha256_file(&part)? != entry.sha256 {
        remove_part(&part)?;
        return Err(ModelError::ChecksumMismatch {
            id: entry.id.clone(),
        });
    }
    fs::rename(&part, &target)?;
    if write_record(dir, entry).is_err() {
        tracing::info!(
            stage = STAGE,
            code = "io",
            "verification record not written"
        );
    }
    // The closing event, unless the last MiB event already said the same.
    if reported != Some(entry.size_bytes) {
        progress.report(&ProgressEvent::Progress {
            stage: STAGE.into(),
            done: entry.size_bytes,
            total: entry.size_bytes,
        });
    }
    Ok(target)
}

/// Downloads every row named in `ids` that is not verified, in registry order (an id the
/// registry does not have is skipped; callers check ids first). An installed file is hashed
/// first, so a file put there by hand is recorded rather than fetched again; a damaged one is
/// replaced. `before_fetch` is called with each row just before its bytes are asked for, so its
/// size can be shown first. Stops at the first failure.
pub fn download_ids(
    registry: &Registry,
    dir: &Path,
    ids: &[&str],
    http: &dyn HttpGet,
    progress: &dyn Progress,
    cancel: &CancelToken,
    before_fetch: &dyn Fn(&ModelEntry),
) -> Result<(), ModelError> {
    let state = status(registry, dir);
    for entry in registry
        .models
        .iter()
        .filter(|e| ids.contains(&e.id.as_str()))
    {
        let Some(now) = state.iter().find(|s| s.id == entry.id) else {
            continue;
        };
        if now.verified {
            continue;
        }
        if now.installed {
            match verify(entry, dir) {
                Ok(()) => continue,
                Err(ModelError::Damaged { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        before_fetch(entry);
        download(entry, dir, http, progress, cancel)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ModelInput, Registry};
    use std::sync::Mutex;

    fn sha_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn entry_for(bytes: &[u8]) -> ModelEntry {
        ModelEntry {
            id: "tiny".into(),
            task: Task::FaceDetection,
            file: "tiny.onnx".into(),
            url: "http://127.0.0.1:9/tiny.onnx".into(),
            sha256: sha_hex(bytes),
            size_bytes: bytes.len() as u64,
            licence: "MIT".into(),
            source: "test".into(),
            group: Group::Faces,
            input: ModelInput::default(),
        }
    }

    /// A body that gives `bytes`, then fails as a dropped connection when `breaks`.
    struct Body {
        bytes: Vec<u8>,
        at: usize,
        breaks: bool,
    }

    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.at == self.bytes.len() {
                return if self.breaks {
                    Err(io::Error::from(io::ErrorKind::ConnectionReset))
                } else {
                    Ok(0)
                };
            }
            let n = buf.len().min(self.bytes.len() - self.at).min(1000);
            buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    /// What the fake server does with each request, in order; the last one repeats.
    #[derive(Clone)]
    enum Answer {
        /// Honours `Range` with 206, else 200; the body stops after `cut` bytes when given.
        Serve { cut: Option<usize> },
        /// 200 with the whole file whatever was asked.
        IgnoreRange,
        /// A status with an empty body.
        Status(u16),
        /// No connection.
        Offline,
    }

    struct Fake {
        file: Vec<u8>,
        answers: Vec<Answer>,
        offsets: Mutex<Vec<u64>>,
    }

    impl Fake {
        fn new(file: &[u8], answers: &[Answer]) -> Fake {
            Fake {
                file: file.to_vec(),
                answers: answers.to_vec(),
                offsets: Mutex::new(Vec::new()),
            }
        }

        fn offsets(&self) -> Vec<u64> {
            self.offsets.lock().unwrap().clone()
        }
    }

    impl HttpGet for Fake {
        fn get(&self, _url: &str, offset: u64) -> Result<HttpResponse, HttpError> {
            let mut offsets = self.offsets.lock().unwrap();
            offsets.push(offset);
            let k = (offsets.len() - 1).min(self.answers.len() - 1);
            let body = |bytes: &[u8], breaks: bool| -> Box<dyn Read + Send> {
                Box::new(Body {
                    bytes: bytes.to_vec(),
                    at: 0,
                    breaks,
                })
            };
            match self.answers[k].clone() {
                Answer::Serve { cut } => {
                    let from = offset as usize;
                    let rest = &self.file[from.min(self.file.len())..];
                    let (sent, breaks) = match cut {
                        Some(c) if c < rest.len() => (&rest[..c], true),
                        _ => (rest, false),
                    };
                    let status = if offset > 0 { 206 } else { 200 };
                    Ok(HttpResponse {
                        status,
                        body: body(sent, breaks),
                    })
                }
                Answer::IgnoreRange => Ok(HttpResponse {
                    status: 200,
                    body: body(&self.file, false),
                }),
                Answer::Status(status) => Ok(HttpResponse {
                    status,
                    body: body(&[], false),
                }),
                Answer::Offline => Err(HttpError::Offline),
            }
        }
    }

    fn bytes(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn run(fake: &Fake, entry: &ModelEntry, dir: &Path) -> Result<PathBuf, ModelError> {
        download(
            entry,
            dir,
            fake,
            &crate::progress::NoProgress,
            &CancelToken::new(),
        )
    }

    #[test]
    fn the_right_bytes_install_verify_and_leave_a_record() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(5000);
        let entry = entry_for(&file);
        let fake = Fake::new(&file, &[Answer::Serve { cut: None }]);
        let seen = Mutex::new(Vec::new());
        let record = |e: &ProgressEvent| seen.lock().unwrap().push(e.clone());
        let path = download(&entry, dir.path(), &fake, &record, &CancelToken::new()).unwrap();
        assert_eq!(path, dir.path().join("tiny").join("tiny.onnx"));
        assert_eq!(fs::read(&path).unwrap(), file);
        assert!(!part_path(dir.path(), &entry).exists());
        let written: Record = serde_json::from_str(
            &fs::read_to_string(dir.path().join("tiny").join("verified.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(written.sha256, entry.sha256);
        assert_eq!(written.size_bytes, 5000);
        assert!(is_verified(&entry, dir.path()));
        assert_eq!(
            seen.into_inner().unwrap(),
            [ProgressEvent::Progress {
                stage: "download".into(),
                done: 5000,
                total: 5000
            }]
        );
        assert_eq!(fake.offsets(), [0]);
    }

    #[test]
    fn wrong_bytes_are_a_checksum_mismatch_and_leave_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(3000);
        let mut entry = entry_for(&file);
        entry.sha256 = sha_hex(b"something else");
        let fake = Fake::new(&file, &[Answer::Serve { cut: None }]);
        let err = run(&fake, &entry, dir.path()).unwrap_err();
        assert!(matches!(err, ModelError::ChecksumMismatch { ref id } if id == "tiny"));
        assert_eq!(
            err.to_string(),
            "The download of tiny did not match its checksum and was deleted. Try again."
        );
        assert!(!part_path(dir.path(), &entry).exists());
        assert!(!model_path(dir.path(), &entry).exists());
    }

    #[test]
    fn a_body_broken_at_half_resumes_from_the_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(4000);
        let entry = entry_for(&file);
        let fake = Fake::new(
            &file,
            &[
                Answer::Serve { cut: Some(2000) },
                Answer::Serve { cut: None },
            ],
        );
        run(&fake, &entry, dir.path()).unwrap();
        assert_eq!(fake.offsets(), [0, 2000]);
        assert_eq!(fs::read(model_path(dir.path(), &entry)).unwrap(), file);
    }

    #[test]
    fn a_body_that_keeps_breaking_gives_up_after_three_retries() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(4000);
        let entry = entry_for(&file);
        let fake = Fake::new(&file, &[Answer::Serve { cut: Some(100) }]);
        let err = run(&fake, &entry, dir.path()).unwrap_err();
        assert!(matches!(err, ModelError::Io(_)), "{err}");
        assert_eq!(fake.offsets(), [0, 100, 200, 300]);
        assert_eq!(
            fs::metadata(part_path(dir.path(), &entry)).unwrap().len(),
            400
        );
    }

    #[test]
    fn offline_and_http_errors_have_their_messages_and_keep_the_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(1000);
        let entry = entry_for(&file);
        let err = run(&Fake::new(&file, &[Answer::Offline]), &entry, dir.path()).unwrap_err();
        assert!(matches!(err, ModelError::Offline));
        assert_eq!(err.to_string(), "Could not download models: no connection.");
        let fake = Fake::new(
            &file,
            &[Answer::Serve { cut: Some(300) }, Answer::Status(404)],
        );
        let err = run(&fake, &entry, dir.path()).unwrap_err();
        assert!(matches!(err, ModelError::Http { code: 404, .. }));
        assert_eq!(
            err.to_string(),
            "Could not download tiny: the server answered 404."
        );
        assert_eq!(
            fs::metadata(part_path(dir.path(), &entry)).unwrap().len(),
            300
        );
        // The next download resumes from the kept part file.
        let fake = Fake::new(&file, &[Answer::Serve { cut: None }]);
        run(&fake, &entry, dir.path()).unwrap();
        assert_eq!(fake.offsets(), [300]);
    }

    #[test]
    fn a_200_to_a_range_request_restarts_the_file_and_416_starts_once_more() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(3000);
        let entry = entry_for(&file);
        fs::create_dir_all(dir.path().join("tiny")).unwrap();
        fs::write(part_path(dir.path(), &entry), &file[..1000]).unwrap();
        let fake = Fake::new(&file, &[Answer::IgnoreRange]);
        run(&fake, &entry, dir.path()).unwrap();
        assert_eq!(fake.offsets(), [1000]);
        assert_eq!(fs::read(model_path(dir.path(), &entry)).unwrap(), file);

        fs::write(part_path(dir.path(), &entry), b"stale").unwrap();
        let fake = Fake::new(&file, &[Answer::Status(416), Answer::Serve { cut: None }]);
        run(&fake, &entry, dir.path()).unwrap();
        assert_eq!(fake.offsets(), [5, 0]);
        fs::write(part_path(dir.path(), &entry), b"stale").unwrap();
        let fake = Fake::new(&file, &[Answer::Status(416)]);
        let err = run(&fake, &entry, dir.path()).unwrap_err();
        assert!(matches!(err, ModelError::Http { code: 416, .. }));
    }

    #[test]
    fn a_body_longer_than_the_registry_size_never_installs() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(3000);
        let mut entry = entry_for(&file[..2000]);
        entry.size_bytes = 2000;
        let fake = Fake::new(&file, &[Answer::Serve { cut: None }]);
        let err = run(&fake, &entry, dir.path()).unwrap_err();
        assert!(matches!(err, ModelError::ChecksumMismatch { .. }), "{err}");
        assert_eq!(fake.offsets(), [0, 0]);
        assert!(!part_path(dir.path(), &entry).exists());
        // A part file already too long is deleted and the download starts from zero.
        let fine = entry_for(&file[..2000]);
        fs::write(part_path(dir.path(), &fine), &file).unwrap();
        let fake = Fake::new(&file[..2000], &[Answer::Serve { cut: None }]);
        run(&fake, &fine, dir.path()).unwrap();
        assert_eq!(fake.offsets(), [0]);
    }

    #[test]
    fn a_cancelled_token_keeps_the_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(1000);
        let entry = entry_for(&file);
        let token = CancelToken::new();
        token.cancel();
        let fake = Fake::new(&file, &[Answer::Serve { cut: None }]);
        let err = download(
            &entry,
            dir.path(),
            &fake,
            &crate::progress::NoProgress,
            &token,
        )
        .unwrap_err();
        assert!(matches!(err, ModelError::Cancelled));
        assert_eq!(err.to_string(), "The download was cancelled.");
        assert!(fake.offsets().is_empty());
    }

    #[test]
    fn progress_is_sent_per_mib_and_at_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(2 * MIB as usize + 512 * 1024);
        let entry = entry_for(&file);
        let fake = Fake::new(&file, &[Answer::Serve { cut: None }]);
        let seen = Mutex::new(Vec::new());
        let record = |e: &ProgressEvent| seen.lock().unwrap().push(e.clone());
        download(&entry, dir.path(), &fake, &record, &CancelToken::new()).unwrap();
        let done: Vec<u64> = seen
            .into_inner()
            .unwrap()
            .iter()
            .map(|e| match e {
                ProgressEvent::Progress { done, total, .. } => {
                    assert_eq!(*total, file.len() as u64);
                    *done
                }
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(done.len(), 3);
        assert!(done[0] >= MIB && done[0] < MIB + 1000);
        assert!(done[1] >= 2 * MIB && done[1] < 2 * MIB + 1000);
        assert_eq!(done[2], file.len() as u64);
    }

    #[test]
    fn verify_rehashes_and_status_never_does() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(2000);
        let entry = entry_for(&file);
        let registry = Registry {
            models: vec![entry.clone()],
            runtimes: Vec::new(),
        };
        let before = status(&registry, dir.path());
        assert_eq!((before[0].installed, before[0].verified), (false, false));
        assert!(matches!(verify(&entry, dir.path()), Err(ModelError::Io(_))));
        fs::create_dir_all(dir.path().join("tiny")).unwrap();
        fs::write(model_path(dir.path(), &entry), &file).unwrap();
        let copied = status(&registry, dir.path());
        assert_eq!((copied[0].installed, copied[0].verified), (true, false));
        verify(&entry, dir.path()).unwrap();
        assert!(status(&registry, dir.path())[0].verified);
        ensure_verified(&entry, dir.path()).unwrap();

        let mut flipped = file.clone();
        flipped[1000] ^= 0xFF;
        fs::write(model_path(dir.path(), &entry), &flipped).unwrap();
        let err = verify(&entry, dir.path()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Model tiny is damaged (checksum mismatch). Download it again in Settings > Models."
        );
        assert!(!dir.path().join("tiny").join("verified.json").exists());
        let after = status(&registry, dir.path());
        assert_eq!((after[0].installed, after[0].verified), (true, false));
        assert!(matches!(
            ensure_verified(&entry, dir.path()),
            Err(ModelError::Damaged { .. })
        ));
        let shorter = &file[..1999];
        fs::write(model_path(dir.path(), &entry), shorter).unwrap();
        assert!(matches!(
            verify(&entry, dir.path()),
            Err(ModelError::Damaged { .. })
        ));
    }

    #[test]
    fn a_record_for_another_size_or_time_does_not_vouch() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(100);
        let entry = entry_for(&file);
        fs::create_dir_all(dir.path().join("tiny")).unwrap();
        fs::write(model_path(dir.path(), &entry), &file).unwrap();
        verify(&entry, dir.path()).unwrap();
        let path = record_path(dir.path(), &entry);
        let mut r: Record = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        r.mtime_ns += 1;
        fs::write(&path, serde_json::to_string(&r).unwrap()).unwrap();
        assert!(!is_verified(&entry, dir.path()));
        fs::write(&path, b"not json").unwrap();
        assert!(!is_verified(&entry, dir.path()));
    }

    #[test]
    fn downloading_by_ids_fetches_the_named_rows_not_verified_in_registry_order() {
        let dir = tempfile::tempdir().unwrap();
        let file = bytes(3000);
        let named = |id: &str| ModelEntry {
            id: id.into(),
            ..entry_for(&file)
        };
        let registry = Registry {
            models: vec![named("a"), named("b"), named("c")],
            runtimes: Vec::new(),
        };
        // "a" was put there by hand: it is hashed and recorded, not fetched.
        fs::create_dir_all(dir.path().join("a")).unwrap();
        fs::write(model_path(dir.path(), &registry.models[0]), &file).unwrap();
        let fake = Fake::new(&file, &[Answer::Serve { cut: None }]);
        let fetched = Mutex::new(Vec::new());
        download_ids(
            &registry,
            dir.path(),
            &["b", "a", "unknown"],
            &fake,
            &crate::progress::NoProgress,
            &CancelToken::new(),
            &|e| fetched.lock().unwrap().push(e.id.clone()),
        )
        .unwrap();
        assert_eq!(fetched.into_inner().unwrap(), ["b"]);
        assert_eq!(fake.offsets(), [0]);
        let now = status(&registry, dir.path());
        assert!(now[0].verified && now[1].verified);
        assert!(!now[2].installed, "a row that was not named is left alone");
        // Everything named is verified now: nothing is fetched.
        download_ids(
            &registry,
            dir.path(),
            &["a", "b"],
            &Fake::new(&file, &[Answer::Offline]),
            &crate::progress::NoProgress,
            &CancelToken::new(),
            &|_| panic!("nothing to fetch"),
        )
        .unwrap();
        let offline = download_ids(
            &registry,
            dir.path(),
            &["c"],
            &Fake::new(&file, &[Answer::Offline]),
            &crate::progress::NoProgress,
            &CancelToken::new(),
            &|_| {},
        );
        assert!(matches!(offline, Err(ModelError::Offline)));
    }

    #[test]
    fn the_real_client_maps_refused_to_offline_and_sends_range() {
        // A port that was free a moment ago: nothing listens there.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let client = UreqHttp::new();
        let refused = client.get(&format!("http://127.0.0.1:{port}/x"), 0);
        assert!(matches!(refused, Err(HttpError::Offline)));

        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let handle = std::thread::spawn(move || {
            let request = server.recv().unwrap();
            let range = request
                .headers()
                .iter()
                .find(|h| h.field.equiv("Range"))
                .map(|h| h.value.to_string());
            let response = tiny_http::Response::from_data(b"cdef".to_vec()).with_status_code(206);
            request.respond(response).unwrap();
            range
        });
        let mut answer = client.get(&format!("http://{addr}/m.onnx"), 2).unwrap();
        assert_eq!(answer.status, 206);
        let mut body = Vec::new();
        answer.body.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"cdef");
        assert_eq!(handle.join().unwrap().as_deref(), Some("bytes=2-"));
    }
}
