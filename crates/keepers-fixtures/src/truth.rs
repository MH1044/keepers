//! What each set records in its `truth.toml`, and the identities of `docs/ARCHITECTURE.md` §4
//! (ADR-0006) computed from their definitions, so golden files can name exact ids.
//!
//! Every expected value written here comes from how the file was built: the tags as written, the
//! value rules of the module 01 specification (trailing NULs and spaces dropped, rationals as
//! `f64`, orientation outside 1 to 8 read as 1, sub-seconds padded or cut to three digits), and
//! the sizes of the JPEGs placed in each container.

use sha2::{Digest, Sha256};

use crate::exif_writer::Exif;

const FILE_PREFIX: &[u8] = b"keepers-file-v1\n";
const SHOOT_PREFIX: &[u8] = b"keepers-shoot-v1\n";
const WHOLE_FILE_LIMIT: usize = 131_072;
const HEAD_OR_TAIL: usize = 65_536;

fn hex16(digest: &[u8]) -> String {
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// `file_id`: the first 16 bytes, as lowercase hex, of SHA-256 over `"keepers-file-v1\n"`, the
/// size as a little-endian u64 and the content (the whole file up to 131,072 bytes, otherwise
/// its first and last 65,536 bytes).
pub fn file_id(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(FILE_PREFIX);
    hasher.update((bytes.len() as u64).to_le_bytes());
    if bytes.len() <= WHOLE_FILE_LIMIT {
        hasher.update(bytes);
    } else {
        hasher.update(&bytes[..HEAD_OR_TAIL]);
        hasher.update(&bytes[bytes.len() - HEAD_OR_TAIL..]);
    }
    hex16(&hasher.finalize())
}

/// `shoot_id` of a new shoot: the first 16 bytes hex of SHA-256 over `"keepers-shoot-v1\n"` and
/// the sorted frame ids joined by `\n`.
pub fn shoot_id(frame_ids: &[String]) -> String {
    let mut sorted = frame_ids.to_vec();
    sorted.sort();
    let mut hasher = Sha256::new();
    hasher.update(SHOOT_PREFIX);
    hasher.update(sorted.join("\n").as_bytes());
    hex16(&hasher.finalize())
}

/// The size of the oriented preview after scaling its long edge to `target` with the short edge
/// `round(short × target / long)`, at least 1; a preview within the target keeps its size.
pub fn scaled(width: u32, height: u32, target: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= target {
        return (width, height);
    }
    let short = width.min(height);
    // round(short × target / long), halves up, in integers.
    let scaled_short = ((2 * u64::from(short) * u64::from(target) + u64::from(long))
        / (2 * u64::from(long)))
    .max(1) as u32;
    if width >= height {
        (target, scaled_short)
    } else {
        (scaled_short, target)
    }
}

/// The oriented size: orientations 5 to 8 swap width and height (EXIF 2.32, Orientation).
pub fn oriented(width: u32, height: u32, orientation: u8) -> (u32, u32) {
    if (5..=8).contains(&orientation) {
        (height, width)
    } else {
        (width, height)
    }
}

/// Milliseconds since the Unix epoch of a `YYYY-MM-DDTHH:MM:SS[.mmm]` local time read as UTC
/// (Howard Hinnant's `days_from_civil`).
pub fn capture_ms(capture_time: &str) -> i64 {
    let n = |from: usize, to: usize| -> i64 { capture_time[from..to].parse().expect("a digit") };
    let (year, month, day) = (n(0, 4), n(5, 7), n(8, 10));
    let (hour, minute, second) = (n(11, 13), n(14, 16), n(17, 19));
    let millis = if capture_time.len() > 19 {
        n(20, 23)
    } else {
        0
    };
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    ((days * 24 + hour) * 60 + minute) * 60_000 + second * 1_000 + millis
}

/// A JPEG preview candidate as the specification's preview table places it.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub source: String,
    pub offset: u64,
    pub length: u64,
    pub width: u32,
    pub height: u32,
}

/// JPEG-looking data that is never a candidate (raw data, an EXIF thumbnail inside an APP1).
#[derive(Clone, Debug)]
pub struct Ignored {
    pub note: String,
    pub offset: u64,
    pub length: u64,
}

/// One file of a frame.
#[derive(Clone, Debug)]
pub struct FileTruth {
    pub path: String,
    pub format: &'static str,
    pub role: &'static str,
    pub file_id: String,
    pub size_bytes: u64,
    pub layout: String,
    /// Valid candidates in the specification's locations, largest first.
    pub candidates: Vec<Candidate>,
    pub ignored: Vec<Ignored>,
}

/// What `keepers.scan/1` reports for a frame (`None` is `null`).
#[derive(Clone, Debug, Default)]
pub struct Expected {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub capture_time: Option<String>,
    pub capture_offset: Option<String>,
    pub focal_mm: Option<f64>,
    pub shutter_s: Option<f64>,
    pub aperture: Option<f64>,
    pub iso: Option<u32>,
    pub orientation: u8,
}

impl Expected {
    /// The values `exif` produces when every string is already clean: the string tags as
    /// written, rationals divided out (a zero denominator is `null`), orientation 1 to 8 or 1.
    /// Times are set by the caller, which writes them out by hand.
    pub fn from_clean_tags(exif: &Exif) -> Expected {
        let ratio = |r: Option<(u32, u32)>| {
            r.and_then(|(n, d)| (d != 0).then(|| f64::from(n) / f64::from(d)))
        };
        Expected {
            make: exif.make.clone(),
            model: exif.model.clone(),
            lens: exif.lens_model.clone(),
            capture_time: None,
            capture_offset: exif.offset_time_original.clone(),
            focal_mm: ratio(exif.focal_length),
            shutter_s: ratio(exif.exposure_time),
            aperture: ratio(exif.f_number),
            iso: exif.iso.map(u32::from),
            orientation: match exif.orientation {
                Some(o @ 1..=8) => o as u8,
                _ => 1,
            },
        }
    }
}

/// One frame: its files (primary first) and what the scan reports for it.
#[derive(Clone, Debug)]
pub struct FrameTruth {
    pub files: Vec<FileTruth>,
    pub expected: Expected,
    /// The preview's size as stored and where it is.
    pub preview_stored: (u32, u32),
    pub preview_source: String,
    /// The tags written into the primary, recorded as `tag_*` keys.
    pub tags: Option<Exif>,
    /// Free-form facts about the frame (`key = value` lines, already TOML).
    pub notes: Vec<String>,
}

impl FrameTruth {
    pub fn frame_id(&self) -> &str {
        &self.files[0].file_id
    }

    fn sort_key(&self) -> (Option<i64>, &str) {
        (
            self.expected.capture_time.as_deref().map(capture_ms),
            &self.files[0].path,
        )
    }
}

/// Sorts frames into their index order: by capture time read as UTC, nulls last, then by the
/// primary's relative path bytewise (`docs/ARCHITECTURE.md` §4).
pub fn sort_frames(frames: &mut [FrameTruth]) {
    frames.sort_by(|a, b| {
        let (ta, pa) = a.sort_key();
        let (tb, pb) = b.sort_key();
        match (ta, tb) {
            (Some(x), Some(y)) => x.cmp(&y).then(pa.as_bytes().cmp(pb.as_bytes())),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => pa.as_bytes().cmp(pb.as_bytes()),
        }
    });
}

/// A per-file error the scan reports.
#[derive(Clone, Debug)]
pub struct ErrorTruth {
    pub path: String,
    pub code: &'static str,
    pub message: String,
    pub how: String,
}

/// A small TOML emitter for the truth files: strings escaped as TOML basic strings.
pub struct Toml {
    out: String,
}

pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c as u32 == 0x7F => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn float(value: f64) -> String {
    // `{:?}` prints the shortest text that reads back as the same f64, always with a point.
    let text = format!("{value:?}");
    assert!(
        value.is_finite(),
        "TOML floats in the truth files are finite"
    );
    text
}

impl Toml {
    pub fn new(comment: &str) -> Self {
        let mut out = String::new();
        for line in comment.lines() {
            out.push_str("# ");
            out.push_str(line);
            out.push('\n');
        }
        Toml { out }
    }

    pub fn comment(&mut self, text: &str) {
        for line in text.lines() {
            self.out.push_str("# ");
            self.out.push_str(line);
            self.out.push('\n');
        }
    }

    pub fn raw(&mut self, line: &str) {
        self.out.push_str(line);
        self.out.push('\n');
    }

    pub fn str(&mut self, key: &str, value: &str) {
        self.raw(&format!("{key} = {}", quote(value)));
    }

    pub fn opt_str(&mut self, key: &str, value: Option<&str>) {
        if let Some(v) = value {
            self.str(key, v);
        }
    }

    pub fn int(&mut self, key: &str, value: i64) {
        self.raw(&format!("{key} = {value}"));
    }

    pub fn opt_float(&mut self, key: &str, value: Option<f64>) {
        if let Some(v) = value {
            self.raw(&format!("{key} = {}", float(v)));
        }
    }

    pub fn ints(&mut self, key: &str, values: &[i64]) {
        let items: Vec<String> = values.iter().map(i64::to_string).collect();
        self.raw(&format!("{key} = [{}]", items.join(", ")));
    }

    pub fn strs(&mut self, key: &str, values: &[&str]) {
        let items: Vec<String> = values.iter().map(|v| quote(v)).collect();
        self.raw(&format!("{key} = [{}]", items.join(", ")));
    }

    pub fn table(&mut self, header: &str) {
        self.out.push('\n');
        self.out.push_str(header);
        self.out.push('\n');
    }

    pub fn finish(self) -> String {
        self.out
    }

    fn rational(&mut self, key: &str, value: Option<(u32, u32)>) {
        if let Some((n, d)) = value {
            self.ints(key, &[i64::from(n), i64::from(d)]);
        }
    }

    /// The tags as written into a file, as `tag_*` keys; a missing key means the tag is absent.
    pub fn tags(&mut self, exif: &Exif) {
        self.opt_str("tag_make", exif.make.as_deref());
        self.opt_str("tag_model", exif.model.as_deref());
        if let Some(o) = exif.orientation {
            self.int("tag_orientation", i64::from(o));
        }
        self.opt_str("tag_date_time_original", exif.date_time_original.as_deref());
        self.opt_str(
            "tag_sub_sec_time_original",
            exif.sub_sec_time_original.as_deref(),
        );
        self.opt_str(
            "tag_offset_time_original",
            exif.offset_time_original.as_deref(),
        );
        self.rational("tag_exposure_time", exif.exposure_time);
        self.rational("tag_f_number", exif.f_number);
        if let Some(iso) = exif.iso {
            self.int("tag_iso", i64::from(iso));
        }
        self.rational("tag_focal_length", exif.focal_length);
        self.opt_str("tag_lens_model", exif.lens_model.as_deref());
        self.opt_str("tag_body_serial_number", exif.body_serial_number.as_deref());
        self.opt_str("tag_lens_serial_number", exif.lens_serial_number.as_deref());
        if exif.gps.is_some() {
            self.raw("tag_gps = true");
        }
    }

    /// One `[[frame]]` with its expected values, its `[[frame.file]]` entries and their
    /// candidates. `index` is the frame's position after [`sort_frames`].
    pub fn frame(&mut self, index: usize, frame: &FrameTruth) {
        let e = &frame.expected;
        self.table("[[frame]]");
        self.int("index", index as i64);
        self.str("frame_id", frame.frame_id());
        self.str("primary", &frame.files[0].path);
        self.opt_str("make", e.make.as_deref());
        self.opt_str("model", e.model.as_deref());
        self.opt_str("lens", e.lens.as_deref());
        self.opt_str("capture_time", e.capture_time.as_deref());
        self.opt_str("capture_offset", e.capture_offset.as_deref());
        self.opt_float("focal_mm", e.focal_mm);
        self.opt_float("shutter_s", e.shutter_s);
        self.opt_float("aperture", e.aperture);
        if let Some(iso) = e.iso {
            self.int("iso", i64::from(iso));
        }
        self.int("orientation", i64::from(e.orientation));
        let (sw, sh) = frame.preview_stored;
        let (pw, ph) = oriented(sw, sh, e.orientation);
        let (tw, th) = scaled(pw, ph, 256);
        let (ww, wh) = scaled(pw, ph, 1024);
        self.int("preview_stored_width", i64::from(sw));
        self.int("preview_stored_height", i64::from(sh));
        self.int("preview_width", i64::from(pw));
        self.int("preview_height", i64::from(ph));
        self.str("preview_source", &frame.preview_source);
        self.int("thumb_width", i64::from(tw));
        self.int("thumb_height", i64::from(th));
        self.int("working_width", i64::from(ww));
        self.int("working_height", i64::from(wh));
        for note in &frame.notes {
            self.raw(note);
        }
        if let Some(tags) = &frame.tags {
            self.tags(tags);
        }
        for file in &frame.files {
            self.table("[[frame.file]]");
            self.str("path", &file.path);
            self.str("format", file.format);
            self.str("role", file.role);
            self.str("file_id", &file.file_id);
            self.int("size_bytes", file.size_bytes as i64);
            self.str("layout", &file.layout);
            for c in &file.candidates {
                self.table("[[frame.file.candidate]]");
                self.str("source", &c.source);
                self.int("offset", c.offset as i64);
                self.int("length", c.length as i64);
                self.int("width", i64::from(c.width));
                self.int("height", i64::from(c.height));
            }
            for ignored in &file.ignored {
                self.table("[[frame.file.ignored]]");
                self.str("note", &ignored.note);
                self.int("offset", ignored.offset as i64);
                self.int("length", ignored.length as i64);
            }
        }
    }

    pub fn error(&mut self, error: &ErrorTruth) {
        self.table("[[error]]");
        self.str("path", &error.path);
        self.str("code", error.code);
        self.str("message", &error.message);
        self.str("how", &error.how);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_id_reads_the_whole_file_up_to_the_limit_then_head_and_tail() {
        // Built from the definition by hand: prefix, u64le(size), content.
        let small = vec![7u8; 100];
        let mut hasher = Sha256::new();
        hasher.update(b"keepers-file-v1\n");
        hasher.update(100u64.to_le_bytes());
        hasher.update(&small);
        assert_eq!(file_id(&small), hex16(&hasher.finalize()));

        let big: Vec<u8> = (0..131_073u32).map(|i| (i % 251) as u8).collect();
        let mut hasher = Sha256::new();
        hasher.update(b"keepers-file-v1\n");
        hasher.update(131_073u64.to_le_bytes());
        hasher.update(&big[..65_536]);
        hasher.update(&big[65_537..]);
        assert_eq!(file_id(&big), hex16(&hasher.finalize()));
        // The byte in the middle is not part of the identity.
        let mut changed = big.clone();
        changed[65_536] ^= 0xFF;
        assert_eq!(file_id(&changed), file_id(&big));
        assert_eq!(file_id(&big).len(), 32);
    }

    #[test]
    fn shoot_id_sorts_and_joins_without_a_trailing_newline() {
        let ids = vec!["bb".to_string(), "aa".to_string()];
        let mut hasher = Sha256::new();
        hasher.update(b"keepers-shoot-v1\naa\nbb");
        assert_eq!(shoot_id(&ids), hex16(&hasher.finalize()));
    }

    #[test]
    fn scaling_follows_the_rounding_rule() {
        assert_eq!(scaled(1536, 1024, 256), (256, 171));
        assert_eq!(scaled(1536, 1024, 1024), (1024, 683));
        assert_eq!(scaled(640, 480, 1024), (640, 480));
        assert_eq!(scaled(480, 640, 256), (192, 256));
        assert_eq!(scaled(300, 200, 256), (256, 171));
        assert_eq!(scaled(200, 150, 256), (200, 150));
        assert_eq!(scaled(256, 10, 256), (256, 10));
        assert_eq!(scaled(5000, 1, 256), (256, 1));
        assert_eq!(oriented(640, 480, 6), (480, 640));
        assert_eq!(oriented(640, 480, 3), (640, 480));
    }

    #[test]
    fn capture_ms_reads_local_time_as_utc() {
        // 2026-01-01T00:00:00Z is 20,454 days after the epoch.
        assert_eq!(capture_ms("2026-01-01T00:00:00"), 20_454 * 86_400_000);
        assert_eq!(
            capture_ms("2026-01-01T00:00:01.250"),
            20_454 * 86_400_000 + 1_250
        );
        assert_eq!(capture_ms("1970-01-01T00:00:00"), 0);
    }

    #[test]
    fn toml_strings_escape_quotes_and_control_characters() {
        assert_eq!(quote("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote("FX\u{0}"), "\"FX\\u0000\"");
        assert_eq!(float(0.004), "0.004");
        assert_eq!(float(50.0), "50.0");
    }
}
