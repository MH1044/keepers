//! Ingest: walk a folder, fingerprint files, pair RAW and JPEG into frames, match the shoot,
//! read EXIF and the largest embedded preview, and write thumbnails
//! (`docs/modules/01-ingest-and-previews.md`).

mod bmff;
pub(crate) mod exif;
pub(crate) mod identity;
mod jpeg;
mod preview;
mod raf;
mod scan;
mod source;
pub(crate) mod thumbs;
mod tiff;

use std::fmt;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use crate::cache::{CACHE_USER_VERSION, CacheError, ShootCache};
pub use identity::{FileId, FrameId, ShootId, file_id};
pub use preview::{PreviewError, fitted_size, parse_bytes, read_preview_bytes, working_image};
pub(crate) use preview::{WORKING_EDGE, decode_oriented};
pub use scan::scan;

use crate::paths::DataDir;

/// A supported file type, chosen by extension (case-insensitive).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// `.jpg`, `.jpeg`
    Jpeg,
    /// Canon `.cr2`
    Cr2,
    /// Canon `.cr3`
    Cr3,
    /// Nikon `.nef`
    Nef,
    /// Sony `.arw`
    Arw,
    /// Fujifilm `.raf`
    Raf,
    /// Olympus / OM System `.orf`
    Orf,
    /// Panasonic `.rw2`
    Rw2,
    /// Adobe `.dng`
    Dng,
}

impl Format {
    /// Every supported format.
    pub const ALL: [Format; 9] = [
        Format::Jpeg,
        Format::Cr2,
        Format::Cr3,
        Format::Nef,
        Format::Arw,
        Format::Raf,
        Format::Orf,
        Format::Rw2,
        Format::Dng,
    ];

    /// The format for a file extension (without the dot), compared case-insensitively.
    pub fn from_extension(ext: &str) -> Option<Format> {
        match ext.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Some(Format::Jpeg),
            "cr2" => Some(Format::Cr2),
            "cr3" => Some(Format::Cr3),
            "nef" => Some(Format::Nef),
            "arw" => Some(Format::Arw),
            "raf" => Some(Format::Raf),
            "orf" => Some(Format::Orf),
            "rw2" => Some(Format::Rw2),
            "dng" => Some(Format::Dng),
            _ => None,
        }
    }

    /// The lowercase name used in JSON, the cache and `preview.source`.
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Jpeg => "jpeg",
            Format::Cr2 => "cr2",
            Format::Cr3 => "cr3",
            Format::Nef => "nef",
            Format::Arw => "arw",
            Format::Raf => "raf",
            Format::Orf => "orf",
            Format::Rw2 => "rw2",
            Format::Dng => "dng",
        }
    }

    /// Whether this is a RAW format (everything but JPEG).
    pub fn is_raw(self) -> bool {
        self != Format::Jpeg
    }
}

/// A file's role in its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// The RAW of a pair, or a file on its own.
    Primary,
    /// The JPEG of a RAW + JPEG pair.
    Companion,
}

impl Role {
    /// The lowercase name used in JSON and the cache.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Primary => "primary",
            Role::Companion => "companion",
        }
    }
}

/// Whether the folder matched a shoot Keepers already knew.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Matched {
    /// A shoot seen for the first time.
    New,
    /// A shoot already in the index.
    Existing,
}

/// One file of a frame. `path` is relative to the scanned folder, with `/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    /// Relative path with `/` separators.
    pub path: String,
    /// Its format.
    pub format: Format,
    /// Its role in the frame.
    pub role: Role,
}

/// The chosen preview: its size after orientation and where it came from (`cr3:prvw`, ...).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewInfo {
    /// Width after orientation.
    pub width: u32,
    /// Height after orientation.
    pub height: u32,
    /// `<format>:<location>`.
    pub source: String,
}

/// One frame as `keepers.scan/1` prints it (`capture_ms` is kept but not printed).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameInfo {
    /// Position in the sort by capture time (nulls last), then primary path.
    pub index: u32,
    /// The primary's `file_id`.
    pub frame_id: FrameId,
    /// The frame's files, primary first.
    pub files: Vec<FileRef>,
    /// Camera local time `YYYY-MM-DDTHH:MM:SS[.mmm]`.
    pub capture_time: Option<String>,
    /// OffsetTimeOriginal as written, for example `+01:00`.
    pub capture_offset: Option<String>,
    /// The local capture time read as UTC, in milliseconds; used for gaps and ordering only.
    #[serde(skip_serializing, default)]
    pub capture_ms: Option<i64>,
    /// EXIF Make.
    pub make: Option<String>,
    /// EXIF Model.
    pub model: Option<String>,
    /// EXIF LensModel.
    pub lens: Option<String>,
    /// Focal length in millimetres.
    pub focal_mm: Option<f64>,
    /// Exposure time in seconds.
    pub shutter_s: Option<f64>,
    /// F-number.
    pub aperture: Option<f64>,
    /// ISO (PhotographicSensitivity).
    pub iso: Option<u32>,
    /// EXIF orientation 1 to 8 (1 when absent or out of range).
    pub orientation: u8,
    /// The chosen preview.
    pub preview: PreviewInfo,
}

/// Why a file was skipped. Serialised in snake_case (`truncated_file`, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileErrorCode {
    /// The first bytes do not match the extension's signature.
    UnsupportedFormat,
    /// The file ends inside a structure its own headers declare.
    TruncatedFile,
    /// A structure inside the file is inconsistent.
    CorruptContainer,
    /// The structure is sound but no usable preview remains.
    NoPreview,
    /// The operating system refused to read the file.
    Unreadable,
    /// Byte-identical to a file listed earlier.
    DuplicateFile,
}

impl FileErrorCode {
    /// The snake_case code used in JSON, the cache and logs.
    pub fn as_str(self) -> &'static str {
        match self {
            FileErrorCode::UnsupportedFormat => "unsupported_format",
            FileErrorCode::TruncatedFile => "truncated_file",
            FileErrorCode::CorruptContainer => "corrupt_container",
            FileErrorCode::NoPreview => "no_preview",
            FileErrorCode::Unreadable => "unreadable",
            FileErrorCode::DuplicateFile => "duplicate_file",
        }
    }

    /// The code for its snake_case name.
    pub(crate) fn parse(name: &str) -> Option<FileErrorCode> {
        [
            FileErrorCode::UnsupportedFormat,
            FileErrorCode::TruncatedFile,
            FileErrorCode::CorruptContainer,
            FileErrorCode::NoPreview,
            FileErrorCode::Unreadable,
            FileErrorCode::DuplicateFile,
        ]
        .into_iter()
        .find(|c| c.as_str() == name)
    }
}

/// A file that was skipped, with the message the spec spells out. Printed as
/// `{"path","code","message"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileError {
    /// Path relative to the scanned folder, with `/`.
    #[serde(rename = "path")]
    pub rel_path: String,
    /// Why it was skipped.
    pub code: FileErrorCode,
    /// One sentence for a person.
    pub message: String,
}

impl FileError {
    /// A per-file error whose message needs only the file's name.
    pub(crate) fn new(rel_path: &str, code: FileErrorCode) -> FileError {
        let message = match code {
            FileErrorCode::UnsupportedFormat => {
                format!("{rel_path}: this file's contents do not match its type; skipped.")
            }
            FileErrorCode::TruncatedFile => {
                format!("{rel_path}: the file ends early (truncated); skipped.")
            }
            FileErrorCode::CorruptContainer => {
                format!("{rel_path}: the file structure is damaged; skipped.")
            }
            FileErrorCode::NoPreview => {
                format!("{rel_path}: no usable embedded preview was found; skipped.")
            }
            FileErrorCode::Unreadable => format!("{rel_path}: could not be read; skipped."),
            FileErrorCode::DuplicateFile => {
                format!("{rel_path}: identical to another file; skipped.")
            }
        };
        FileError {
            rel_path: rel_path.to_string(),
            code,
            message,
        }
    }

    /// `unreadable`, with the operating system's explanation.
    pub(crate) fn unreadable(rel_path: &str, reason: &str) -> FileError {
        FileError {
            rel_path: rel_path.to_string(),
            code: FileErrorCode::Unreadable,
            message: format!("{rel_path}: could not be read ({reason}); skipped."),
        }
    }

    /// `duplicate_file`, naming the file that was kept.
    pub(crate) fn duplicate(rel_path: &str, other: &str) -> FileError {
        FileError {
            rel_path: rel_path.to_string(),
            code: FileErrorCode::DuplicateFile,
            message: format!("{rel_path}: identical to {other}; skipped."),
        }
    }
}

/// An embedded JPEG that passed the checks: it starts `FF D8`, has a SOF marker and fits inside
/// the file. `width` and `height` are as stored (from the SOF), before orientation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewCandidate {
    /// Absolute byte offset in the file.
    pub offset: u64,
    /// Length in bytes.
    pub length: u64,
    /// SOF width.
    pub width: u32,
    /// SOF height.
    pub height: u32,
    /// `<format>:<location>`.
    pub source: String,
}

impl PreviewCandidate {
    /// The SOF pixel count, by which candidates are ranked.
    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// The EXIF values Keepers reads, as written (ASCII trimmed of trailing NULs and spaces, an empty
/// string as `None`, rationals as `f64`, a zero denominator as `None`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Exif {
    /// Make 0x010F.
    pub make: Option<String>,
    /// Model 0x0110.
    pub model: Option<String>,
    /// LensModel 0xA434.
    pub lens: Option<String>,
    /// DateTimeOriginal 0x9003.
    pub date_time_original: Option<String>,
    /// SubSecTimeOriginal 0x9291.
    pub sub_sec_time_original: Option<String>,
    /// OffsetTimeOriginal 0x9011.
    pub offset_time_original: Option<String>,
    /// ExposureTime 0x829A, seconds.
    pub exposure_time: Option<f64>,
    /// FNumber 0x829D.
    pub f_number: Option<f64>,
    /// FocalLength 0x920A, millimetres.
    pub focal_length: Option<f64>,
    /// PhotographicSensitivity 0x8827.
    pub iso: Option<u32>,
    /// Orientation 0x0112, as stored.
    pub orientation: Option<u16>,
}

/// What [`parse_bytes`] finds in one file: its EXIF and its valid previews, largest first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ParsedFile {
    /// The file's EXIF.
    pub exif: Exif,
    /// Valid preview candidates, largest SOF pixel count first.
    pub previews: Vec<PreviewCandidate>,
}

/// An EXIF orientation, 1 to 8.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Orientation(pub u8);

impl Orientation {
    /// Orientation 1 to 8; anything else (or nothing) is 1.
    pub fn from_exif(value: Option<u16>) -> Orientation {
        match value {
            Some(v @ 1..=8) => Orientation(v as u8),
            _ => Orientation(1),
        }
    }

    /// Whether width and height swap (orientations 5 to 8).
    pub fn swaps_axes(self) -> bool {
        self.0 >= 5
    }
}

impl PartialEq<u8> for Orientation {
    fn eq(&self, other: &u8) -> bool {
        self.0 == *other
    }
}

impl From<Orientation> for u8 {
    fn from(value: Orientation) -> u8 {
        value.0
    }
}

/// How to scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanOptions {
    /// Where the journal, the index and the caches live.
    pub data_dir: DataDir,
    /// Worker threads (0: one per core). The scan runs on one thread; scoring takes its own
    /// `ScoreOptions::threads` (module 02).
    pub threads: usize,
}

/// What a scan found.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScanResult {
    /// The matched or new shoot (empty when a cancelled run stopped before matching it).
    pub shoot_id: ShootId,
    /// Whether the shoot was already known.
    pub matched: Matched,
    /// Every frame, sorted by `index`.
    pub frames: Vec<FrameInfo>,
    /// Every skipped file, sorted by path bytewise.
    pub errors: Vec<FileError>,
    /// Whether the run was cancelled before it finished.
    pub cancelled: bool,
}

/// A problem that stops the whole scan. Per-file problems are [`FileError`] values instead.
#[derive(Debug)]
pub enum ScanError {
    /// The path is not a folder (or does not exist).
    NotAFolder(PathBuf),
    /// The folder holds no file with a supported extension.
    NoSupportedFiles,
    /// The folder could not be listed, or Keepers' own data could not be read or written.
    Io(io::Error),
    /// The decision journal could not be written.
    JournalWrite(io::Error),
}

/// The message for [`ScanError::NoSupportedFiles`].
pub const NO_SUPPORTED_FILES_MESSAGE: &str =
    "No supported photos in this folder (JPEG, CR2, CR3, NEF, ARW, RAF, ORF, RW2, DNG).";

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::NotAFolder(path) => write!(f, "Not a folder: {}", path.display()),
            ScanError::NoSupportedFiles => f.write_str(NO_SUPPORTED_FILES_MESSAGE),
            ScanError::Io(e) => write!(f, "{e}"),
            ScanError::JournalWrite(e) => {
                write!(f, "the decision journal could not be written: {e}")
            }
        }
    }
}

impl std::error::Error for ScanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ScanError::Io(e) | ScanError::JournalWrite(e) => Some(e),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_match_case_insensitively() {
        assert_eq!(Format::from_extension("JPG"), Some(Format::Jpeg));
        assert_eq!(Format::from_extension("Jpeg"), Some(Format::Jpeg));
        assert_eq!(Format::from_extension("cR3"), Some(Format::Cr3));
        assert_eq!(Format::from_extension("png"), None);
        for format in Format::ALL {
            assert_eq!(Format::from_extension(format.as_str()), Some(format));
            let json = serde_json::to_string(&format).unwrap();
            assert_eq!(json, format!("\"{}\"", format.as_str()));
        }
    }

    #[test]
    fn messages_follow_the_table() {
        let cases = [
            (
                FileError::new("a/b.cr2", FileErrorCode::UnsupportedFormat),
                "a/b.cr2: this file's contents do not match its type; skipped.",
            ),
            (
                FileError::new("x.cr3", FileErrorCode::TruncatedFile),
                "x.cr3: the file ends early (truncated); skipped.",
            ),
            (
                FileError::new("x.nef", FileErrorCode::CorruptContainer),
                "x.nef: the file structure is damaged; skipped.",
            ),
            (
                FileError::new("x.dng", FileErrorCode::NoPreview),
                "x.dng: no usable embedded preview was found; skipped.",
            ),
            (
                FileError::unreadable("x.jpg", "Access is denied. (os error 5)"),
                "x.jpg: could not be read (Access is denied. (os error 5)); skipped.",
            ),
            (
                FileError::duplicate("copy/x.jpg", "x.jpg"),
                "copy/x.jpg: identical to x.jpg; skipped.",
            ),
        ];
        for (error, message) in cases {
            assert_eq!(error.message, message);
        }
        let json = serde_json::to_value(FileError::new("a.jpg", FileErrorCode::NoPreview)).unwrap();
        assert_eq!(json["path"], "a.jpg");
        assert_eq!(json["code"], "no_preview");
    }

    #[test]
    fn orientation_outside_one_to_eight_is_one() {
        assert_eq!(Orientation::from_exif(None), 1);
        assert_eq!(Orientation::from_exif(Some(0)), 1);
        assert_eq!(Orientation::from_exif(Some(9)), 1);
        assert_eq!(Orientation::from_exif(Some(6)), 6);
        assert!(Orientation(6).swaps_axes());
        assert!(!Orientation(3).swaps_axes());
    }

    #[test]
    fn scan_errors_have_the_spec_messages() {
        assert_eq!(
            ScanError::NoSupportedFiles.to_string(),
            "No supported photos in this folder (JPEG, CR2, CR3, NEF, ARW, RAF, ORF, RW2, DNG)."
        );
        assert_eq!(
            ScanError::NotAFolder(PathBuf::from("x")).to_string(),
            "Not a folder: x"
        );
    }
}
