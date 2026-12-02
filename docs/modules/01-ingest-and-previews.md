# 01: Ingest and previews

## Goal

A user (through `keepers scan`, and later the app) points Keepers at a folder or card and gets every
supported frame listed with its EXIF, a stable identity and a 256 px thumbnail taken from the preview
embedded in the file, in seconds, without the originals ever being opened for writing. Module 02 gets
a function that turns any frame into a 1024 px working image.

## Depends on

00.

## Scope

1. Recursive scan (depth ≤ 16) with a case-insensitive extension allow-list: `jpg jpeg cr2 cr3 nef
   arw raf orf rw2 dng`. Skips names starting with `.`, `@eaDir`, `$RECYCLE.BIN`, `System Volume
   Information`; never follows symbolic links.
2. `file_id`, frame pairing (same directory and case-insensitive stem; RAW primary, JPEG companion)
   and `frame_id` exactly as `docs/ARCHITECTURE.md` §4. A byte-identical second file (same `file_id`)
   is skipped with `duplicate_file`. Two RAWs with one stem are separate frames and the JPEG stays alone.
3. Shoot matching (ADR-0006) against `index.sqlite`, the journal's `shoot` line for a new shoot and a
   `frames_added` line for frames new to a known shoot; `index.sqlite` rebuilt from journals when missing.
4. EXIF: Make 0x010F, Model 0x0110, Orientation 0x0112, DateTimeOriginal 0x9003, SubSecTimeOriginal
   0x9291, OffsetTimeOriginal 0x9011, ExposureTime 0x829A, FNumber 0x829D, PhotographicSensitivity
   0x8827, FocalLength 0x920A, LensModel 0xA434. The GPS IFD (0x8825) and serial-number tags (0xA431,
   0xA435) are never followed or decoded.
5. Preview extraction per format (table below): every JPEG candidate is checked (starts `FF D8`, has a
   SOF marker, fits inside the file) and the largest by SOF pixel count is chosen; invalid candidates
   fall back to the next.
6. Orientation 1 to 8 applied to thumbnails and to the working image; reported sizes are oriented.
7. Thumbnails: 256 px long edge, JPEG quality 80, written to `thumbs/<frame_id>.jpg` through `tmp/` and
   a rename, so a cancelled run never leaves half a file.
8. `working_image(frame) -> RgbImage`: preview decoded, oriented, resized to 1024 px long edge with the
   `image` crate's `Triangle` filter (never upscaled). Not stored.
9. The cache tables `meta`, `files`, `frames`, `file_errors` (ARCHITECTURE §4); a `user_version`
   mismatch deletes and rebuilds the cache.
10. Incremental rescan: a file whose size and mtime are unchanged is not read again.
11. Per-file errors never stop the run (messages below). Folder errors stop it.
12. `keepers scan <dir> --json [--data-dir D] [--progress jsonl] [--strict]` printing `keepers.scan/1`.
13. Progress as JSON Lines on stderr: `{"event":"stage","stage":"scan","total":N}`,
    `{"event":"progress","stage":"scan","done":n,"total":N}`, `{"event":"done","stage":"scan"}`.
14. Cancellation through `CancelToken`; the CLI maps Ctrl-C to it and exits 5 with code `cancelled`.
15. `originals_untouched.rs`, `source_rules.rs` and the log-content test (`docs/TESTING.md` §7).
16. Fixture generator sets `exif/`, `containers/`, `pairs/`; `tests/fixtures/raw-samples.toml`,
    `scripts/fetch-raw-samples.sh` and the `raw-samples` CI job.

Preview locations (verify each against format documentation at this module; record sources):

| Format | Where the largest preview is |
|---|---|
| JPEG | the file itself |
| CR2 | IFD0 strip (StripOffsets 0x0111 / StripByteCounts 0x0117, old-style JPEG); IFD1 thumbnail |
| NEF | SubIFDs (0x014A) with JPEGInterchangeFormat 0x0201 / length 0x0202 |
| ARW | IFD0 JPEGInterchangeFormat; SubIFDs if present |
| ORF | TIFF variant with magic `IIRO`/`MMOR`; preview in the maker note's camera-settings IFD |
| RW2 | TIFF variant with magic `IIU\0`; JpgFromRaw tag 0x002E (a JPEG with its own EXIF) |
| DNG | IFD0 and SubIFDs with NewSubfileType 1, Compression 7 and PhotometricInterpretation 2 or 6 (never CFA or LinearRaw data) |
| CR3 | ISO-BMFF: `moov` → `uuid 85c0b687-820f-11e0-8111-f4ce462b6a48` (CMT1/CMT2 EXIF, THMB); `uuid eaf42b5e-1c98-4b88-b9fb-b7dc406e4d16` → PRVW; track 1 in `mdat` (full-size JPEG via `stco`/`co64` and `stsz`) |
| RAF | magic `FUJIFILMCCD-RAW `; big-endian u32 JPEG offset at byte 84 and length at 88; EXIF inside that JPEG |

## Files

- `crates/keepers-core/src/ingest/{mod.rs,scan.rs,identity.rs,tiff.rs,bmff.rs,raf.rs,jpeg.rs,exif.rs,preview.rs,thumbs.rs}`
- `crates/keepers-core/src/cache/{mod.rs,schema.sql,index.sql}`, `crates/keepers-core/src/journal/{event.rs,append.rs}` (the `shoot` and `frames_added` events only)
- `crates/keepers-core/src/progress.rs`, `crates/keepers-core/src/{paths.rs,logging.rs}`,
  `crates/keepers-core/src/env.rs` (the reader), `crates/keepers-cli/src/commands/scan.rs`
- `crates/keepers-core/tests/{01_ingest_and_previews.rs,originals_untouched.rs,source_rules.rs}`
- `crates/keepers-fixtures/src/{containers.rs,exif_sets.rs}`, `tests/fixtures/raw-samples.toml`, `scripts/fetch-raw-samples.sh`

## Interfaces

```rust
pub fn scan(root: &Path, opts: &ScanOptions, env: &Env, progress: &dyn Progress, cancel: &CancelToken)
    -> Result<ScanResult, ScanError>;
pub struct ScanOptions { pub data_dir: DataDir, pub threads: usize }
pub struct ScanResult { pub shoot_id: ShootId, pub matched: Matched /* New | Existing */,
    pub frames: Vec<FrameInfo>, pub errors: Vec<FileError>, pub cancelled: bool }
pub struct FileError { pub rel_path: String, pub code: FileErrorCode, pub message: String }
pub fn working_image(cache: &ShootCache, frame: &FrameId) -> Result<RgbImage, PreviewError>;
pub fn read_preview_bytes(cache: &ShootCache, frame: &FrameId) -> Result<(Vec<u8>, Orientation), PreviewError>;
pub enum ScanError { NotAFolder(PathBuf), NoSupportedFiles, Io(io::Error), JournalWrite(io::Error) }
```

Interfaces in detail (fixed at planning so the implementation and its tests agree):

```rust
// keepers_core::paths
pub struct DataDir { pub data: PathBuf, pub cache: PathBuf }
impl DataDir {
    pub fn under(root: impl Into<PathBuf>) -> DataDir;      // data = root, cache = root/cache
    pub fn index_path(&self) -> PathBuf;                    // data/index.sqlite
    pub fn journal_path(&self, shoot: &ShootId) -> PathBuf; // data/decisions/<shoot>.jsonl
    pub fn log_path(&self) -> PathBuf;                      // data/logs/keepers.log
    pub fn shoot_dir(&self, shoot: &ShootId) -> PathBuf;    // cache/shoots/<shoot>/
    pub fn cache_db_path(&self, shoot: &ShootId) -> PathBuf;// cache/shoots/<shoot>/cache.sqlite
    pub fn thumb_path(&self, shoot: &ShootId, frame: &FrameId) -> PathBuf; // .../thumbs/<frame>.jpg
    pub fn tmp_dir(&self, shoot: &ShootId) -> PathBuf;      // cache/shoots/<shoot>/tmp/
}
// The CLI resolves --data-dir, then KEEPERS_DATA_DIR, then the platform default of §4.

// keepers_core::env (added to module 00's Clock and CancelToken)
pub struct FileMeta { pub size: u64, pub mtime_ns: i64 }
pub enum EntryKind { File, Dir, Symlink, Other }
pub struct DirEntryInfo { pub name: OsString, pub kind: EntryKind }  // kind from symlink_metadata
pub trait OriginalReader: Send + Sync {          // opens originals read-only, never anything else
    fn metadata(&self, path: &Path) -> io::Result<FileMeta>;
    fn read_at(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>>; // short at EOF
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntryInfo>>; // any order; scan sorts
}
pub struct FsReader;                              // the real file system
pub struct Env { pub clock: Arc<dyn Clock>, pub reader: Arc<dyn OriginalReader> }
impl Env { pub fn system() -> Env; pub fn fixed(clock: Timestamp) -> Env; /* FsReader */ }

// keepers_core::progress
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ProgressEvent { Stage { stage: String, total: u64 },
    Progress { stage: String, done: u64, total: u64 }, Done { stage: String } }
pub trait Progress: Send + Sync { fn report(&self, event: &ProgressEvent); }
pub struct NoProgress;

// keepers_core::ingest (re-exported; all public types derive Serialize where they appear in JSON)
pub struct ShootId(pub String); pub struct FrameId(pub String); pub struct FileId(pub String); // 32 hex
pub fn file_id(size: u64, head_and_tail: &[u8]) -> FileId; // content = whole file ≤ 131,072 bytes,
                                                           // else first 65,536 ‖ last 65,536
pub enum Format { Jpeg, Cr2, Cr3, Nef, Arw, Raf, Orf, Rw2, Dng }   // serde lowercase
pub enum Role { Primary, Companion }                               // serde lowercase
pub enum Matched { New, Existing }                                 // serde lowercase
pub struct FileRef { pub path: String, pub format: Format, pub role: Role } // path relative, '/'
pub struct PreviewInfo { pub width: u32, pub height: u32, pub source: String } // oriented size
pub struct FrameInfo { pub index: u32, pub frame_id: FrameId, pub files: Vec<FileRef>,
    pub capture_time: Option<String>, pub capture_offset: Option<String>,
    pub capture_ms: Option<i64>, pub make: Option<String>, pub model: Option<String>,
    pub lens: Option<String>, pub focal_mm: Option<f64>, pub shutter_s: Option<f64>,
    pub aperture: Option<f64>, pub iso: Option<u32>, pub orientation: u8, pub preview: PreviewInfo }
pub enum FileErrorCode { UnsupportedFormat, TruncatedFile, CorruptContainer, NoPreview,
    Unreadable, DuplicateFile }                                    // serde snake_case
pub struct PreviewCandidate { pub offset: u64, pub length: u64, pub width: u32, pub height: u32,
    pub source: String }                                           // width, height as stored (SOF)
pub struct Exif { pub make, model, lens, date_time_original, sub_sec_time_original,
    offset_time_original: Option<String>, pub exposure_time, f_number, focal_length: Option<f64>,
    pub iso: Option<u32>, pub orientation: Option<u16> }
pub struct ParsedFile { pub exif: Exif, pub previews: Vec<PreviewCandidate> } // valid, largest first
pub fn parse_bytes(format: Format, bytes: &[u8]) -> Result<ParsedFile, FileErrorCode>;
pub struct ShootCache;   // ShootCache::open(data: &DataDir, shoot: &ShootId, env: &Env)
pub const CACHE_USER_VERSION: i32 = 1;

// keepers_core::logging
pub fn file_dispatch(data: &DataDir) -> io::Result<tracing::Dispatch>; // 3 × 1 MB rotation
```

- `parse_bytes` is the same parser `scan` uses, over an in-memory buffer; `scan` itself reads
  windows through `OriginalReader` (identity bytes, headers, IFDs, the chosen preview), never a
  whole RAW file. `scan` runs on one thread in this module; `threads` is honoured from 02.
- `capture_time` is the camera's local time `YYYY-MM-DDTHH:MM:SS`, followed by `.` and the
  sub-second digits right-padded or cut to three when SubSecTimeOriginal is present
  (`"340"` → `.340`, `"5"` → `.500`); `capture_offset` is OffsetTimeOriginal as written
  (`"+01:00"`); `capture_ms` reads the local time as UTC. Rationals become `f64` (1/250 → 0.004).
- `index` is 0-based. `files` lists the primary first. `errors` in `keepers.scan/1` are
  `[{"path","code","message"}]` sorted by path bytewise; frames are sorted by `index`.
- `preview.source` is `<format>:<location>`, one of `jpeg:file`, `cr2:ifd0-strip`, `cr2:ifd1-jpeg`,
  `nef:ifd0-jpeg`, `nef:subifd-jpeg`, `arw:ifd0-jpeg`, `arw:subifd-jpeg`, `orf:makernote-preview`,
  `rw2:jpgfromraw`, `dng:ifd0-strip`, `dng:subifd-strip`, `cr3:thmb`, `cr3:prvw`, `cr3:mdat-track1`,
  `raf:jpeg`.
- Journal lines are written with keys in the order of `docs/ARCHITECTURE.md` §4: `shoot`
  (`frames` sorted) at `seq` 0 for a new shoot, then one `frames_added` line per scan that finds new
  frames; `app` is `"keepers <version>"`; `ts` comes from `Env::clock`.
- `--strict` turns a run with per-file errors into exit 2. Ctrl-C cancels through the token and
  exits 5 with `{"schema":"keepers.error/1","code":"cancelled","message":"The scan was cancelled."}`.
- The scan logs stage start and end, counts and error codes at `info`; never a path, a file name
  or an EXIF value.
- `tests/fixtures/raw-samples.toml`: `schema = 1` and `[[sample]]` tables with `file` (under
  `tests/fixtures/raw/`), `url`, `sha256`, `licence`, `make`, `model`, `preview_width`,
  `preview_height` and `reference` (the ExifTool version the values came from).

Behaviour fixed at planning (both the code and its tests rely on these):

- **Walk.** Depth counts folders below the root: a file directly in the root is at depth 0, a file
  in `a/` at depth 1. Files at depth ≤ 16 are listed; deeper folders are not entered. Skipped
  entries, files and folders alike: names starting with `.`; `@eaDir`, `$RECYCLE.BIN` and
  `System Volume Information` compared case-insensitively; every symbolic link (`EntryKind::Symlink`).
  Supported files are listed in bytewise order of their relative path.
- **Pairing.** When exactly one RAW and exactly one JPEG share a folder and a case-insensitive stem
  they are one frame; otherwise each of those files is its own frame. A frame's EXIF comes from its
  primary. Its preview is the largest valid candidate over all of its files (by SOF pixel count;
  the primary wins a tie).
- **Duplicates.** Among files with the same `file_id`, the one whose relative path sorts first
  bytewise is kept; every later one gets `duplicate_file` with `{other}` = the kept file's path.
- **Values.** ASCII values lose trailing NULs and spaces; an empty result is `null`. A rational with
  a zero denominator is `null`. Orientation absent or outside 1 to 8 is 1. `capture_ms` is not
  printed in `keepers.scan/1`.
- **Where EXIF is read.** JPEG: its APP1 `Exif\0\0` segment. CR2, NEF, ARW, DNG, ORF: IFD0 and the
  Exif IFD (0x8769) of the file's own TIFF structure. RW2: the JpgFromRaw JPEG's APP1 (IFD0 Make and
  Model when that JPEG has none). CR3: CMT1 (IFD0) and CMT2 (Exif IFD), each a TIFF structure with
  its own header. RAF: the embedded JPEG's APP1.
- **Signatures.** JPEG `FF D8`; CR2, NEF, ARW, DNG `II*\0` or `MM\0*`; ORF `IIRO` or `MMOR`; RW2
  `IIU\0`; CR3 a first box `ftyp` with major brand `crx `; RAF `FUJIFILMCCD-RAW ` at byte 0. A file
  whose first bytes do not match its extension's signature is `unsupported_format`.
- **Container details** (big-endian unless the TIFF byte order says otherwise):
  - CR2: the IFD0 strip is one strip (StripOffsets/StripByteCounts); IFD1 uses
    JPEGInterchangeFormat 0x0201 / JPEGInterchangeFormatLength 0x0202. NEF and ARW: the same two
    tags in IFD0 and in each IFD listed by SubIFDs (0x014A).
  - DNG: IFD0 and each SubIFD whose NewSubfileType (0x00FE) is 1, Compression (0x0103) is 7 and
    PhotometricInterpretation (0x0106) is 2 or 6, stored as one strip. Any other IFD (CFA 32803,
    LinearRaw 34892, full-resolution data) is never a candidate.
  - ORF: IFD0 → Exif IFD → MakerNote (0x927C). The maker note starts `OLYMPUS\0` followed by a byte
    order (`II` or `MM`) and the version `03 00`; its IFD starts at maker-note offset 12, and every
    offset inside it is relative to the maker note's first byte. Tag 0x2020 (CameraSettings) holds
    the offset of an IFD with PreviewImageStart 0x0101 and PreviewImageLength 0x0102 (also relative
    to the maker note's first byte); PreviewImageValid 0x0100, when present, must be 1.
  - RW2: JpgFromRaw 0x002E in IFD0, type UNDEFINED, its count the JPEG's length and its value the
    JPEG's offset.
  - CR3: boxes are `u32 size ‖ fourcc` (size 1: a `u64` size follows; size 0: to the end of the
    parent). `moov` → `uuid` 85c0b687-820f-11e0-8111-f4ce462b6a48 holds `CMT1`, `CMT2` and `THMB`
    as child boxes after the 16-byte UUID. THMB: version byte at box offset 8, flags 9 to 11, width
    u16 at 12, height u16 at 14, JPEG length u32 at 16, JPEG data at 24. A top-level `uuid`
    eaf42b5e-1c98-4b88-b9fb-b7dc406e4d16 holds, after the UUID and 8 further bytes, a `PRVW` box:
    width u16 at box offset 14, height u16 at 16, JPEG length u32 at 20, JPEG data at 24. Track 1
    is the first `trak` in `moov`: `mdia/minf/stbl`, where `stsz` (its sample size, or its first
    entry when that is 0) gives the length and `co64` (or `stco`) its first entry the absolute
    offset of the full-size JPEG in `mdat`.
  - RAF: header at least 92 bytes; u32 JPEG offset at byte 84 and u32 length at byte 88.
- **Error classes.** `truncated_file`: the file ends inside a structure its own headers declare (an
  ISO-BMFF box, a TIFF IFD and its entries, the RAF header or its JPEG, a JPEG file that ends before
  its SOF), or every preview candidate was refused for running past the end of the file.
  `corrupt_container`: a structure inside the file is inconsistent (an IFD loop, a box smaller than
  its header, a count that cannot fit). `no_preview`: the structure is sound but no valid candidate
  remains. A preview that does not decode when the thumbnail is made is `no_preview`.
- **Progress.** `total` is the number of supported files the walk listed (skipped names excluded);
  each file processed adds one to `done`, so a complete run ends with `done == total` followed by
  the `done` event. A cancelled run stops reporting and sends no `done` event.
- **Incremental rescan.** The scan finds a previous cache for the folder through `index.sqlite`
  (`root_path`). A file whose size and `mtime_ns` equal its `files` row, and whose frame's thumbnail
  exists, gets no `read_at` call at all.
- **Thumbnails and working image.** The long edge becomes 256 (thumbnail) or 1024 (working image),
  the short edge `round(short × target / long)`, at least 1, both with the `Triangle` filter; a
  preview already within the target keeps its size.
- **CLI.** `--strict` still prints the scan document, then exits 2. Folder errors print the error
  document (`not_a_folder`, `no_supported_files`) with `{path}` as given on the command line, exit 1.
  Without `--json` the scan prints one summary line. A cancelled scan writes no journal line when it
  stops before the shoot is matched.
- **Logs.** `file_dispatch` writes each event to `keepers.log` before the call returns (no
  background thread), so a test can read the file straight after a scan.

Messages (`{name}` is the path relative to the shoot root, with `/`):

| Code | Message |
|---|---|
| `unsupported_format` | "{name}: this file's contents do not match its type; skipped." |
| `truncated_file` | "{name}: the file ends early (truncated); skipped." |
| `corrupt_container` | "{name}: the file structure is damaged; skipped." |
| `no_preview` | "{name}: no usable embedded preview was found; skipped." |
| `unreadable` | "{name}: could not be read ({os error}); skipped." |
| `duplicate_file` | "{name}: identical to {other}; skipped." |
| `not_a_folder` | "Not a folder: {path}" (exit 1) |
| `no_supported_files` | "No supported photos in this folder (JPEG, CR2, CR3, NEF, ARW, RAF, ORF, RW2, DNG)." (exit 1) |

`keepers.scan/1` frame: `{"index","frame_id","files":[{"path","format","role"}],"capture_time",
"capture_offset","make","model","lens","focal_mm","shutter_s","aperture","iso","orientation",
"preview":{"width","height","source"}}` (absent EXIF values are `null`); top level `{"schema",
"shoot_id","matched","frame_count","frames","errors"}`.

## Out of scope

- Any score or face work (02, 03); full RAW decoding (never in v1); HEIF; writing anything into the
  source folder (07); UI (06).
- Real-sample entries: `raw-samples.toml`, its fetch script, the CI job and acceptance test 18 exist,
  but the sample list stays empty until each entry's make, model and preview size are recorded from
  one ExifTool run, which needs ExifTool on the machine that records them.

## Design notes

- Parsers take `&[u8]` windows read through one `OriginalReader` that opens files read-only; every
  offset and length is checked before use, so random bytes return an error, never a panic.
- `capture_ms` treats the camera's local time as UTC; it is used only for gaps and ordering.

Decided during implementation:

- **Tag decoding is in-house; `kamadak-exif` is not used.** The TIFF reader the containers need
  already decodes the eleven tags, it reads through the same bounded windows (kamadak-exif wants
  the whole EXIF block in memory), and it looks up only the listed tags, so the GPS IFD and the
  serial numbers are never followed or decoded (kamadak-exif parses the GPS IFD as it goes).
- **One parser, two sources.** Every parser reads through a small random-access source:
  `parse_bytes` gives it the buffer, `scan` a reader-backed one that serves small reads from
  aligned 64 KiB blocks and large reads (the preview) directly. A read past the end of the file is
  an error value, so the 2,000-case mutation test can never index out of bounds.
- **Sources for the preview locations** (ExifTool's published Tag Names documentation pages, never
  its source). CR2: the EXIF page (0x0111/0x0117 are PreviewImageStart/Length in IFD0 of CR2;
  0x0201/0x0202 the thumbnail in IFD1) and TIFF 6.0.
  NEF and ARW: the same page (0x0201/0x0202 are JpgFromRaw in NEF SubIFDs and PreviewImage in
  IFD0 of ARW). DNG: DNG 1.7 (NewSubfileType 1 is a reduced-resolution preview; Compression 7 is
  JPEG). ORF: the Olympus Tag Names page (0x2020 CameraSettings is a sub-directory holding
  PreviewImageValid/Start/Length at 0x0100 to 0x0102); the new-style `OLYMPUS\0II\x03\0` header
  and maker-note-relative offsets are as fixed at planning, which those pages do not contradict.
  RW2: the PanasonicRaw Tag Names page (0x002E JpgFromRaw, undefined, an embedded JPEG with full
  EXIF). CR3: the canon_cr3 README (THMB width/height/length at 12/14/16 and data at 24; PRVW
  width/height/length at 14/16/20 and data at 24; CMT1 IFD0 and CMT2 Exif IFD in the moov
  `85c0b687…` uuid; track 1 the 6000 × 4000 JPEG through `stsz` and `co64`) and ISO/IEC
  14496-12 for boxes. RAF: the libopenraw RAF format page and the FujiFilm Tag Names page
  (big-endian header, JPEG offset at 84 and length at 88; EXIF inside the embedded JPEG). The
  README gives no JPEG data offset for THMB version 1; 24 is used for both versions, as planned.
- **Error classes in practice.** Structures the container itself declares (the TIFF IFD chain,
  SubIFDs, the Exif IFD and the ORF maker note of a RAW; every ISO-BMFF box; CMT1 and CMT2) are
  strict: an IFD visited twice is `corrupt_container`, a structure past the end of the file
  `truncated_file`. A damaged EXIF block inside a JPEG's APP1 (a JPEG file, RW2's JpgFromRaw,
  RAF's JPEG) is ignored instead and the photo is listed without those values, since the image
  itself is sound. Out-of-line values are only checked for the tags that are read: a RAW cut off
  inside its raw image data but with intact headers and preview is still listed. ASCII values end
  at their first NUL (EXIF terminates strings with one), then lose trailing spaces.
- **Pairing after failures.** Pairing is computed over the files that are usable: when one file of
  a RAW + JPEG pair fails (or its chosen preview does not decode), it is reported and the other
  becomes a frame on its own. A JPEG with no SOF before SOS is `no_preview`; one whose marker
  structure is broken, `corrupt_container`.
- **Order of work, and cancellation.** The scan fingerprints every file, pairs and parses them
  (making thumbnails in memory), and only then matches the shoot, because a frame that turns out
  unusable must not be part of the shoot's identity. A cancellation before that point writes
  nothing (no journal line, no index row, no cache, no thumbnail) and returns an empty
  `shoot_id`. After matching come the journal line, the index, the thumbnails (each through
  `tmp/` and a rename; a cancellation here stops the remaining ones) and the cache rows.
- **Incremental rescan.** A file whose size and `mtime_ns` equal its row keeps its `file_id`
  without a read; a touched file is fingerprinted again, and if its content is unchanged its
  frame is reused whole when the frame has the same files and roles and its thumbnail exists.
  For a frame whose make-up changed, what the previous rows already say (the primary's EXIF, the
  winning preview) is reused and only the missing facts are read. Skipped files are remembered
  too, so that Scope 10 holds for every file: `file_errors` carries three more columns than §4
  lists, `size_bytes`, `mtime_ns` and `file_id` (all nullable). An unchanged skipped file gives
  the same error without a read; a duplicate is decided again from its stored `file_id`, since
  the file it copied may have changed; an `unreadable` file is always tried again.
- **Shoot matching.** Among stored shoots with at least one frame in common and
  `|F∩S| ≥ 0.9 × min(|F|,|S|)`, the largest overlap wins (ties as §4). A folder in which no file
  is usable gets the id of the empty set and writes nothing. When the computed new id is already
  in the index, the shoot counts as existing. `index.sqlite` has its own `user_version` (1) and
  is rebuilt from the journals when missing, unreadable or of another version; shoots rebuilt
  that way show their id as display name until their folder is scanned again. The folder last
  scanned owns its `root_path`. The schema, the rebuild and the version stamp are one
  transaction, so a rebuild that fails or is interrupted leaves no index that passes for
  complete; a journal that cannot be read stops the scan with an i/o error instead of matching
  the folder against an incomplete index.
- **Cache writes.** `frames` rows are updated in place and removed only when their frame left the
  folder, so later modules' per-frame rows survive a rescan; `files` and `file_errors` are
  replaced. A cache with another `user_version`, or a file that is not a database, is deleted
  with its thumbnails and created afresh. No connection is kept open between calls; `ShootCache`
  holds paths only.
- **Walk.** A folder that cannot be listed below the root stops the scan with `ScanError::Io`
  (folder errors stop the run); a root that cannot be listed is `not_a_folder` unless the system
  refused access, which is `Io`. Names that are not valid Unicode are listed under their lossy
  form; two names that collapse to the same text keep the first.
- **CLI.** `ScanError::Io` prints `{"code":"io"}` and `ScanError::JournalWrite` prints
  `{"code":"journal_write_failed"}` (the code the app uses for the same failure); both exit 1,
  like the other folder errors, because neither is a bug (exit 10) and both need the user to act
  on the folder or the data folder. When no data folder can be found (no `--data-dir`, no
  `KEEPERS_DATA_DIR` and no platform variable) the CLI prints `no_data_dir`, exit 1. On Windows
  the data and cache roots are both `%LOCALAPPDATA%\keepers`, as §4 derives them; the cache lives
  in its `shoots/` folder. The summary line without `--json` is
  `N frames in new|existing shoot <id>; M files skipped.` (`1 frame`, `1 file` in the singular).
  Logging to `logs/keepers.log` is best effort: a data folder that cannot hold a log does not stop
  a scan.
- **Logs.** Each event opens the log file, appends one line and closes it, so the file is
  complete when the call returns and no handle stays open; the timestamp on each line comes from
  the system clock in `env.rs` (the only place the core reads the time), and stage durations from
  the injected clock.

## Acceptance tests

Golden cases in `tests/cases/01-ingest-and-previews/`; code tests in
`crates/keepers-core/tests/01_ingest_and_previews.rs`. Expected values come from each fixture's
`truth.toml` (by construction), the TIFF/EXIF/ISO-BMFF specifications, and for real samples the
recorded ExifTool values in `raw-samples.toml`.

1. Case `exif`: `keepers scan gen/exif --json` lists 8 frames with Make, Model, LensModel, times,
   sub-seconds, offsets, shutter, aperture, ISO and focal length equal to `truth.toml`; the frame with
   no date has `capture_time: null` and sorts last.
2. The `exif/` frame carrying GPS and BodySerialNumber tags produces no key or value containing its
   planted latitude or serial string anywhere in the output (searched as text).
3. Orientation 6 and 8 frames report width and height swapped relative to the stored pixels; the
   thumbnail of orientation 3 has its planted top-left marker at the bottom right.
4. Case `containers`: each synthetic family file yields one frame whose preview is 1536 × 1024 (not the
   160 × 120 one), with `preview.source` naming the location in the table.
5. `containers/broken/`: a truncated CR3 gives `truncated_file`, a `.cr2` holding PNG bytes gives
   `unsupported_format`, a DNG whose only JPEG is CFA data gives `no_preview`; the other frames are still
   listed and the exit code is 0 (2 with `--strict`); each message matches the table.
6. Case `pairs`: `IMG_0001.dng` + `IMG_0001.jpg` are one frame, primary the DNG, companion the JPEG; the
   byte-identical copy gives `duplicate_file` naming the original.
7. `file_id` of a 100-byte file and of a 300,000-byte file equal SHA-256 values computed by hand in the
   test from the definition (prefix, size, first and last 65,536 bytes).
8. Renaming the fixture folder and scanning again gives the same `shoot_id` and `matched: "existing"`;
   adding 10% new frames keeps the id and appends one `frames_added` line; a disjoint folder gets a new id.
9. Deleting `index.sqlite` and scanning a known folder again matches the same shoot (rebuilt from the journal).
10. Incremental rescan: the second scan of an unchanged folder reads no preview bytes (instrumented
    reader counter is 0); touching one file's mtime re-reads that file only.
11. Property test (proptest, 2,000 cases, fixed seed): random byte strings and single-byte mutations of
    each `containers/` file, fed to every parser, never panic and never read outside the buffer.
12. Cancelling after the progress callback reports 5 of 40 returns `cancelled: true` within 1 s, leaves no
    file in `tmp/`, and every thumbnail present decodes.
13. JSON Lines progress: stderr lines parse as JSON; the last `progress` event has `done == total`.
14. Folder errors: a file path gives `not_a_folder`; an empty folder gives `no_supported_files`; exit 1.
15. `originals_untouched.rs`: SHA-256 and mtime of every fixture file are unchanged after `scan`.
16. `source_rules.rs`: write-capable file APIs appear only in the allowed modules; the test fails on a
    planted `File::create` in `ingest/` (checked against a temporary copy of the source, not committed).
17. Log content: the renamed-private-folder run leaves a log without the planted folder or file names.
18. Real samples (skipped with the message in `docs/TESTING.md` §4 when absent): for each entry in
    `raw-samples.toml` the make, model and preview size equal the recorded values.
19. `working_image` of the 1536 × 1024 `basic/` base scene is 1024 × 683; of a 640 × 480 JPEG it is
    640 × 480 (never upscaled).
20. A cache written with `user_version = 0` is deleted and rebuilt on open, and the scan result is unchanged.
21. Walk rules (temp tree built in the test): files under `.hidden/`, `@eaDir/` and at depth 17 are not
    listed; a symbolic link to another fixture folder is not followed (skipped on Windows runners
    without symlink rights, with a message); `IMG_0001.JPG` and `img_0002.Jpeg` are both found.

## Status

Done (2026-12-02)
