//! TIFF 6.0 structures (also TIFF-EP, EXIF 2.32 and DNG 1.7, which build on them) and the
//! TIFF-based RAW containers: CR2, NEF, ARW, DNG, ORF and RW2.

use super::exif::{self, IfdRef, MAKE, MODEL};
use super::preview::{RawCandidate, RawParse};
use super::source::{Fail, PResult, ReadErr, Source, fits};
use super::{Exif, FileErrorCode, Format};

/// A TIFF structure at `base`: offsets inside it are relative to `base`, and every read must
/// stay inside `[base, end)`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tiff {
    pub base: u64,
    pub end: u64,
    pub le: bool,
}

/// One 12-byte IFD entry.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub tag: u16,
    pub typ: u16,
    pub count: u32,
    pub raw: [u8; 4],
}

/// An image file directory.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ifd {
    pub entries: Vec<Entry>,
    pub next: u32,
}

impl Ifd {
    /// The first entry with this tag.
    pub fn get(&self, tag: u16) -> Option<&Entry> {
        self.entries.iter().find(|e| e.tag == tag)
    }
}

/// Bytes per value of a TIFF field type; `None` for types this reader does not know.
fn type_size(typ: u16) -> Option<u64> {
    match typ {
        1 | 2 | 6 | 7 => Some(1),
        3 | 8 => Some(2),
        4 | 9 | 11 | 13 => Some(4),
        5 | 10 | 12 | 16 | 17 | 18 => Some(8),
        _ => None,
    }
}

/// ASCII values longer than this are ignored rather than read.
const MAX_ASCII: u64 = 65_536;

impl Tiff {
    /// Reads the 8-byte header at `base`: byte order (`II` or `MM`), the 16-bit magic and the
    /// offset of the first IFD.
    pub fn header(src: &dyn Source, base: u64, end: u64) -> PResult<(Tiff, u16, u32)> {
        let probe = Tiff {
            base,
            end,
            le: true,
        };
        let b = probe.read(src, 0, 8)?;
        let le = match &b[..2] {
            b"II" => true,
            b"MM" => false,
            _ => return Err(FileErrorCode::CorruptContainer.into()),
        };
        let t = Tiff { base, end, le };
        Ok((t, t.u16v(&b[2..4]), t.u32v(&b[4..8])))
    }

    /// The error for a read outside this structure: past the end of the file is a truncation,
    /// anything else an inconsistency.
    fn outside(&self, src: &dyn Source) -> Fail {
        if self.end >= src.len() {
            FileErrorCode::TruncatedFile.into()
        } else {
            FileErrorCode::CorruptContainer.into()
        }
    }

    /// `len` bytes at offset `rel` (relative to `base`).
    pub fn read(&self, src: &dyn Source, rel: u64, len: usize) -> PResult<Vec<u8>> {
        let span = self.end.saturating_sub(self.base);
        if !fits(rel, len as u64, span) {
            return Err(self.outside(src));
        }
        src.read(self.base + rel, len).map_err(|e| match e {
            ReadErr::Eof => FileErrorCode::TruncatedFile.into(),
            ReadErr::Io(e) => Fail::Io(e),
        })
    }

    pub fn u16v(&self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        if self.le {
            u16::from_le_bytes(a)
        } else {
            u16::from_be_bytes(a)
        }
    }

    pub fn u32v(&self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        if self.le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        }
    }

    /// The IFD at `rel`. `visited` holds the IFDs already read in this structure; meeting one
    /// again is a loop, which is `corrupt_container`.
    pub fn ifd(&self, src: &dyn Source, rel: u32, visited: &mut Vec<u32>) -> PResult<Ifd> {
        if visited.contains(&rel) {
            return Err(FileErrorCode::CorruptContainer.into());
        }
        visited.push(rel);
        let rel = u64::from(rel);
        let count = u64::from(self.u16v(&self.read(src, rel, 2)?));
        let body = self.read(src, rel + 2, (count * 12) as usize)?;
        let next = self.u32v(&self.read(src, rel + 2 + count * 12, 4)?);
        let entries = body
            .as_chunks::<12>()
            .0
            .iter()
            .map(|c| Entry {
                tag: self.u16v(&c[0..2]),
                typ: self.u16v(&c[2..4]),
                count: self.u32v(&c[4..8]),
                raw: [c[8], c[9], c[10], c[11]],
            })
            .collect();
        Ok(Ifd { entries, next })
    }

    /// The offset an entry's value field holds (for out-of-line data, sub-IFDs and blobs).
    pub fn offset_of(&self, e: &Entry) -> u32 {
        self.u32v(&e.raw)
    }

    /// An entry's value bytes; `None` for an unknown type or a zero count.
    pub fn value(&self, src: &dyn Source, e: &Entry, max: u64) -> PResult<Option<Vec<u8>>> {
        let Some(size) = type_size(e.typ) else {
            return Ok(None);
        };
        let total = u64::from(e.count) * size;
        if total > u64::from(u32::MAX) {
            return Err(FileErrorCode::CorruptContainer.into());
        }
        if total == 0 || total > max {
            return Ok(None);
        }
        if total <= 4 {
            return Ok(Some(e.raw[..total as usize].to_vec()));
        }
        let off = u64::from(self.offset_of(e));
        self.read(src, off, total as usize).map(Some)
    }

    /// Every value of an integer entry (BYTE, SHORT, LONG or IFD); more than `max` values is
    /// `corrupt_container`.
    pub fn uints(&self, src: &dyn Source, e: &Entry, max: u32) -> PResult<Option<Vec<u32>>> {
        if !matches!(e.typ, 1 | 3 | 4 | 13) {
            return Ok(None);
        }
        if e.count > max {
            return Err(FileErrorCode::CorruptContainer.into());
        }
        let Some(bytes) = self.value(src, e, u64::MAX)? else {
            return Ok(None);
        };
        let values = match e.typ {
            1 => bytes.iter().map(|&b| u32::from(b)).collect(),
            3 => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u32::from(self.u16v(c)))
                .collect(),
            _ => bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| self.u32v(c))
                .collect(),
        };
        Ok(Some(values))
    }

    /// The first value of an integer entry.
    pub fn uint(&self, src: &dyn Source, e: &Entry) -> PResult<Option<u32>> {
        if !matches!(e.typ, 1 | 3 | 4 | 13) || e.count == 0 {
            return Ok(None);
        }
        let first = Entry {
            count: 1,
            ..e.clone()
        };
        // A single value always fits inline in the value field.
        Ok(self.uints(src, &first, 1)?.and_then(|v| v.first().copied()))
    }

    /// An ASCII value up to its first NUL, without trailing spaces; empty is `None`.
    pub fn ascii(&self, src: &dyn Source, e: &Entry) -> PResult<Option<String>> {
        if e.typ != 2 {
            return Ok(None);
        }
        let Some(bytes) = self.value(src, e, MAX_ASCII)? else {
            return Ok(None);
        };
        let cut = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[..cut]);
        let text = text.trim_end_matches([' ', '\0']);
        Ok((!text.is_empty()).then(|| text.to_string()))
    }

    /// The first value of a RATIONAL or SRATIONAL entry (integers are accepted too); a zero
    /// denominator is `None`.
    pub fn rational(&self, src: &dyn Source, e: &Entry) -> PResult<Option<f64>> {
        match e.typ {
            5 | 10 if e.count > 0 => {
                let first = Entry {
                    count: 1,
                    ..e.clone()
                };
                let Some(b) = self.value(src, &first, 8)? else {
                    return Ok(None);
                };
                let (num, den) = (self.u32v(&b[0..4]), self.u32v(&b[4..8]));
                if den == 0 {
                    return Ok(None);
                }
                Ok(Some(if e.typ == 5 {
                    f64::from(num) / f64::from(den)
                } else {
                    f64::from(num as i32) / f64::from(den as i32)
                }))
            }
            1 | 3 | 4 => Ok(self.uint(src, e)?.map(f64::from)),
            _ => Ok(None),
        }
    }
}

const NEW_SUBFILE_TYPE: u16 = 0x00FE;
const COMPRESSION: u16 = 0x0103;
const PHOTOMETRIC: u16 = 0x0106;
const STRIP_OFFSETS: u16 = 0x0111;
const STRIP_BYTE_COUNTS: u16 = 0x0117;
const SUB_IFDS: u16 = 0x014A;
const JPEG_IF: u16 = 0x0201;
const JPEG_IF_LENGTH: u16 = 0x0202;
const MAKER_NOTE: u16 = 0x927C;
const RW2_JPG_FROM_RAW: u16 = 0x002E;
const ORF_CAMERA_SETTINGS: u16 = 0x2020;
const ORF_PREVIEW_VALID: u16 = 0x0100;
const ORF_PREVIEW_START: u16 = 0x0101;
const ORF_PREVIEW_LENGTH: u16 = 0x0102;
/// More SubIFDs than this is not a camera file.
const MAX_SUB_IFDS: u32 = 64;

/// Two integer tags read as an absolute (offset, length); the offset is relative to `t.base`.
fn pair(
    src: &dyn Source,
    t: &Tiff,
    ifd: &Ifd,
    off_tag: u16,
    len_tag: u16,
) -> PResult<Option<(u64, u64)>> {
    let (Some(o), Some(l)) = (ifd.get(off_tag), ifd.get(len_tag)) else {
        return Ok(None);
    };
    Ok(match (t.uint(src, o)?, t.uint(src, l)?) {
        (Some(o), Some(l)) => Some((t.base + u64::from(o), u64::from(l))),
        _ => None,
    })
}

/// A single strip (StripOffsets and StripByteCounts with one value each).
fn one_strip(src: &dyn Source, t: &Tiff, ifd: &Ifd) -> PResult<Option<(u64, u64)>> {
    let single = |tag| ifd.get(tag).is_some_and(|e| e.count == 1);
    if !single(STRIP_OFFSETS) || !single(STRIP_BYTE_COUNTS) {
        return Ok(None);
    }
    pair(src, t, ifd, STRIP_OFFSETS, STRIP_BYTE_COUNTS)
}

/// The IFDs listed by IFD0's SubIFDs tag.
fn sub_ifds(src: &dyn Source, t: &Tiff, ifd0: &Ifd, visited: &mut Vec<u32>) -> PResult<Vec<Ifd>> {
    let Some(entry) = ifd0.get(SUB_IFDS) else {
        return Ok(Vec::new());
    };
    let offsets = t.uints(src, entry, MAX_SUB_IFDS)?.unwrap_or_default();
    let mut out = Vec::new();
    for off in offsets.into_iter().filter(|&o| o != 0) {
        out.push(t.ifd(src, off, visited)?);
    }
    Ok(out)
}

/// A DNG preview IFD: NewSubfileType 1, Compression 7 (JPEG), PhotometricInterpretation 2 (RGB)
/// or 6 (YCbCr), one strip. CFA (32803) and LinearRaw (34892) data never qualify.
fn dng_preview(src: &dyn Source, t: &Tiff, ifd: &Ifd) -> PResult<Option<(u64, u64)>> {
    let value = |tag| -> PResult<Option<u32>> {
        match ifd.get(tag) {
            Some(e) => t.uint(src, e),
            None => Ok(None),
        }
    };
    if value(NEW_SUBFILE_TYPE)? != Some(1)
        || value(COMPRESSION)? != Some(7)
        || !matches!(value(PHOTOMETRIC)?, Some(2 | 6))
    {
        return Ok(None);
    }
    one_strip(src, t, ifd)
}

fn candidate(found: Option<(u64, u64)>, source: &'static str, out: &mut Vec<RawCandidate>) {
    if let Some((offset, length)) = found {
        out.push(RawCandidate {
            offset,
            length,
            source,
        });
    }
}

/// IFD0, its Exif IFD (0x8769) and the EXIF they hold.
fn ifd0_and_exif(
    src: &dyn Source,
    t: &Tiff,
    first: u32,
    visited: &mut Vec<u32>,
) -> PResult<(Ifd, Option<Ifd>, Exif)> {
    let ifd0 = t.ifd(src, first, visited)?;
    let exif_ifd = exif::exif_ifd(src, t, &ifd0, visited)?;
    let exif = exif::from_ifds(
        src,
        Some(IfdRef {
            tiff: t,
            ifd: &ifd0,
        }),
        exif_ifd.as_ref().map(|ifd| IfdRef { tiff: t, ifd }),
    )?;
    Ok((ifd0, exif_ifd, exif))
}

/// CR2, NEF, ARW and DNG.
pub(crate) fn parse_tiff_raw(format: Format, src: &dyn Source) -> PResult<RawParse> {
    let (t, _magic, first) = Tiff::header(src, 0, src.len())?;
    let mut visited = Vec::new();
    let (ifd0, _, exif) = ifd0_and_exif(src, &t, first, &mut visited)?;
    let mut found = Vec::new();
    match format {
        Format::Cr2 => {
            candidate(one_strip(src, &t, &ifd0)?, "cr2:ifd0-strip", &mut found);
            if ifd0.next != 0 {
                let ifd1 = t.ifd(src, ifd0.next, &mut visited)?;
                let jpeg = pair(src, &t, &ifd1, JPEG_IF, JPEG_IF_LENGTH)?;
                candidate(jpeg, "cr2:ifd1-jpeg", &mut found);
            }
        }
        Format::Nef | Format::Arw => {
            let (top, sub) = if format == Format::Nef {
                ("nef:ifd0-jpeg", "nef:subifd-jpeg")
            } else {
                ("arw:ifd0-jpeg", "arw:subifd-jpeg")
            };
            candidate(
                pair(src, &t, &ifd0, JPEG_IF, JPEG_IF_LENGTH)?,
                top,
                &mut found,
            );
            for ifd in sub_ifds(src, &t, &ifd0, &mut visited)? {
                candidate(
                    pair(src, &t, &ifd, JPEG_IF, JPEG_IF_LENGTH)?,
                    sub,
                    &mut found,
                );
            }
        }
        _ => {
            candidate(dng_preview(src, &t, &ifd0)?, "dng:ifd0-strip", &mut found);
            for ifd in sub_ifds(src, &t, &ifd0, &mut visited)? {
                candidate(dng_preview(src, &t, &ifd)?, "dng:subifd-strip", &mut found);
            }
        }
    }
    Ok(RawParse {
        exif,
        candidates: found,
        ..RawParse::default()
    })
}

/// RW2: a TIFF variant (`IIU\0`) whose IFD0 holds JpgFromRaw 0x002E, type UNDEFINED, its count
/// the JPEG's length and its value the JPEG's offset. The EXIF is in that JPEG.
pub(crate) fn parse_rw2(src: &dyn Source) -> PResult<RawParse> {
    let (t, _magic, first) = Tiff::header(src, 0, src.len())?;
    let mut visited = Vec::new();
    let ifd0 = t.ifd(src, first, &mut visited)?;
    let mut candidates = Vec::new();
    if let Some(e) = ifd0.get(RW2_JPG_FROM_RAW).filter(|e| e.count > 4) {
        candidates.push(RawCandidate {
            offset: u64::from(t.offset_of(e)),
            length: u64::from(e.count),
            source: "rw2:jpgfromraw",
        });
    }
    let ascii = |tag| -> PResult<Option<String>> {
        match ifd0.get(tag) {
            Some(e) => t.ascii(src, e),
            None => Ok(None),
        }
    };
    let fallback_make_model = (ascii(MAKE)?, ascii(MODEL)?);
    let exif_in_candidate = (!candidates.is_empty()).then_some(0);
    Ok(RawParse {
        exif: Exif::default(),
        candidates,
        exif_in_candidate,
        fallback_make_model,
    })
}

/// ORF: a TIFF variant (`IIRO` / `MMOR`). IFD0 → Exif IFD → MakerNote, which starts
/// `OLYMPUS\0`, a byte order and the version `03 00`; its IFD starts 12 bytes in and its offsets
/// are relative to the maker note's first byte. CameraSettings (0x2020) points to an IFD with
/// PreviewImageStart (0x0101) and PreviewImageLength (0x0102); PreviewImageValid (0x0100), when
/// present, must be 1.
pub(crate) fn parse_orf(src: &dyn Source) -> PResult<RawParse> {
    let (t, _magic, first) = Tiff::header(src, 0, src.len())?;
    let mut visited = Vec::new();
    let (_, exif_ifd, exif) = ifd0_and_exif(src, &t, first, &mut visited)?;
    let mut found = Vec::new();
    if let Some(note) = exif_ifd.as_ref().and_then(|ifd| ifd.get(MAKER_NOTE))
        && note.count >= 12
    {
        let start = t.base + u64::from(t.offset_of(note));
        candidate(
            orf_preview(src, start)?,
            "orf:makernote-preview",
            &mut found,
        );
    }
    Ok(RawParse {
        exif,
        candidates: found,
        ..RawParse::default()
    })
}

fn orf_preview(src: &dyn Source, note: u64) -> PResult<Option<(u64, u64)>> {
    let file = Tiff {
        base: 0,
        end: src.len(),
        le: true,
    };
    let head = file.read(src, note, 12)?;
    if &head[..8] != b"OLYMPUS\0" || !matches!(&head[10..12], [3, 0] | [0, 3]) {
        return Ok(None);
    }
    let le = match &head[8..10] {
        b"II" => true,
        b"MM" => false,
        _ => return Ok(None),
    };
    let mn = Tiff {
        base: note,
        end: src.len(),
        le,
    };
    let mut visited = Vec::new();
    let main = mn.ifd(src, 12, &mut visited)?;
    let Some(settings) = main.get(ORF_CAMERA_SETTINGS) else {
        return Ok(None);
    };
    let settings = mn.ifd(src, mn.offset_of(settings), &mut visited)?;
    if let Some(valid) = settings.get(ORF_PREVIEW_VALID)
        && mn.uint(src, valid)? != Some(1)
    {
        return Ok(None);
    }
    pair(src, &mn, &settings, ORF_PREVIEW_START, ORF_PREVIEW_LENGTH)
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::ingest::jpeg::tests::fake_jpeg;
    use crate::ingest::{FileErrorCode, Format, parse_bytes};

    /// Writes a little-endian IFD at `at`: entries are (tag, type, count, value-or-offset).
    pub(crate) fn put_ifd(
        buf: &mut Vec<u8>,
        at: usize,
        entries: &[(u16, u16, u32, u32)],
        next: u32,
    ) {
        let end = at + 2 + entries.len() * 12 + 4;
        if buf.len() < end {
            buf.resize(end, 0);
        }
        buf[at..at + 2].copy_from_slice(&(entries.len() as u16).to_le_bytes());
        for (k, &(tag, typ, count, value)) in entries.iter().enumerate() {
            let p = at + 2 + k * 12;
            buf[p..p + 2].copy_from_slice(&tag.to_le_bytes());
            buf[p + 2..p + 4].copy_from_slice(&typ.to_le_bytes());
            buf[p + 4..p + 8].copy_from_slice(&count.to_le_bytes());
            buf[p + 8..p + 12].copy_from_slice(&value.to_le_bytes());
        }
        buf[end - 4..end].copy_from_slice(&next.to_le_bytes());
    }

    pub(crate) fn put(buf: &mut Vec<u8>, at: usize, bytes: &[u8]) {
        if buf.len() < at + bytes.len() {
            buf.resize(at + bytes.len(), 0);
        }
        buf[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn header(magic: &[u8; 4]) -> Vec<u8> {
        let mut v = magic.to_vec();
        v.extend_from_slice(&8u32.to_le_bytes());
        v
    }

    /// A CR2-shaped file: IFD0 strip = 1536 x 1024 JPEG, IFD1 = 160 x 120 JPEG, EXIF.
    fn cr2() -> Vec<u8> {
        let big = fake_jpeg(1536, 1024, None);
        let small = fake_jpeg(160, 120, None);
        let mut v = header(b"II*\0");
        put_ifd(
            &mut v,
            8,
            &[
                (0x010F, 2, 8, 200),
                (0x0111, 4, 1, 1000),
                (0x0117, 4, 1, big.len() as u32),
                (0x8769, 4, 1, 300),
            ],
            400,
        );
        put(&mut v, 200, b"Canon  \0");
        put_ifd(&mut v, 300, &[(0x829A, 5, 1, 360), (0x8827, 3, 1, 400)], 0);
        put(&mut v, 360, &[1, 0, 0, 0, 250, 0, 0, 0]);
        let small_at = 1000 + big.len() as u32;
        put_ifd(
            &mut v,
            400,
            &[(0x0201, 4, 1, small_at), (0x0202, 4, 1, small.len() as u32)],
            0,
        );
        put(&mut v, 1000, &big);
        put(&mut v, small_at as usize, &small);
        v
    }

    #[test]
    fn cr2_prefers_the_ifd0_strip_and_reads_exif() {
        let parsed = parse_bytes(Format::Cr2, &cr2()).unwrap();
        let sources: Vec<&str> = parsed.previews.iter().map(|p| p.source.as_str()).collect();
        assert_eq!(sources, ["cr2:ifd0-strip", "cr2:ifd1-jpeg"]);
        assert_eq!(
            (parsed.previews[0].width, parsed.previews[0].height),
            (1536, 1024)
        );
        assert_eq!(parsed.exif.make.as_deref(), Some("Canon"));
        assert_eq!(parsed.exif.exposure_time, Some(0.004));
        assert_eq!(parsed.exif.iso, Some(400));
    }

    #[test]
    fn loops_truncation_and_bad_previews_are_classified() {
        // IFD0's next-IFD pointer (after its four entries) points back at IFD0.
        let mut looped = cr2();
        put(&mut looped, 8 + 2 + 4 * 12, &8u32.to_le_bytes());
        assert_eq!(
            parse_bytes(Format::Cr2, &looped),
            Err(FileErrorCode::CorruptContainer)
        );
        let file = cr2();
        assert_eq!(
            parse_bytes(Format::Cr2, &file[..30]),
            Err(FileErrorCode::TruncatedFile)
        );
        // Cut inside both previews: every candidate runs past the end.
        assert_eq!(
            parse_bytes(Format::Cr2, &file[..1010]),
            Err(FileErrorCode::TruncatedFile)
        );
        // Neither location starts FF D8: the structure is sound but no preview remains.
        let mut no_jpeg = file.clone();
        let small_at = 1000 + fake_jpeg(1536, 1024, None).len();
        put(&mut no_jpeg, 1000, &[0u8; 2]);
        put(&mut no_jpeg, small_at, &[0u8; 2]);
        assert_eq!(
            parse_bytes(Format::Cr2, &no_jpeg),
            Err(FileErrorCode::NoPreview)
        );
    }

    /// A DNG with an uncompressed thumbnail in IFD0, a JPEG preview SubIFD and a CFA SubIFD.
    fn dng(with_preview: bool) -> Vec<u8> {
        let jpeg = fake_jpeg(1536, 1024, None);
        let mut v = header(b"II*\0");
        put_ifd(
            &mut v,
            8,
            &[(0x00FE, 4, 1, 1), (0x0103, 3, 1, 1), (0x014A, 4, 2, 100)],
            0,
        );
        put(&mut v, 100, &200u32.to_le_bytes());
        put(&mut v, 104, &300u32.to_le_bytes());
        let photometric = if with_preview { 6 } else { 32803 };
        let subtype = u32::from(with_preview);
        let preview = [
            (0x00FE, 4, 1, subtype),
            (0x0103, 3, 1, 7),
            (0x0106, 3, 1, photometric),
            (0x0111, 4, 1, 1000),
            (0x0117, 4, 1, jpeg.len() as u32),
        ];
        put_ifd(&mut v, 200, &preview, 0);
        put_ifd(&mut v, 300, &[(0x00FE, 4, 1, 0), (0x0106, 3, 1, 32803)], 0);
        put(&mut v, 1000, &jpeg);
        v
    }

    #[test]
    fn dng_takes_only_jpeg_preview_ifds() {
        let parsed = parse_bytes(Format::Dng, &dng(true)).unwrap();
        assert_eq!(parsed.previews.len(), 1);
        assert_eq!(parsed.previews[0].source, "dng:subifd-strip");
        assert_eq!(
            parse_bytes(Format::Dng, &dng(false)),
            Err(FileErrorCode::NoPreview)
        );
    }

    #[test]
    fn nef_and_arw_read_ifd0_and_subifd_jpegs() {
        let big = fake_jpeg(1536, 1024, None);
        let small = fake_jpeg(160, 120, None);
        let mut v = header(b"II*\0");
        put_ifd(
            &mut v,
            8,
            &[
                (0x014A, 4, 1, 200),
                (0x0201, 4, 1, 3000),
                (0x0202, 4, 1, small.len() as u32),
            ],
            0,
        );
        put_ifd(
            &mut v,
            200,
            &[(0x0201, 4, 1, 1000), (0x0202, 4, 1, big.len() as u32)],
            0,
        );
        put(&mut v, 1000, &big);
        put(&mut v, 3000, &small);
        let nef = parse_bytes(Format::Nef, &v).unwrap();
        assert_eq!(nef.previews[0].source, "nef:subifd-jpeg");
        assert_eq!(nef.previews[1].source, "nef:ifd0-jpeg");
        let arw = parse_bytes(Format::Arw, &v).unwrap();
        assert_eq!(arw.previews[0].source, "arw:subifd-jpeg");
    }

    #[test]
    fn orf_reads_the_maker_note_preview() {
        let jpeg = fake_jpeg(1536, 1024, None);
        let mut v = header(b"IIRO");
        put_ifd(&mut v, 8, &[(0x8769, 4, 1, 100)], 0);
        put_ifd(&mut v, 100, &[(0x927C, 7, 4000, 200)], 0);
        // Maker note at 200: header, IFD at +12, CameraSettings IFD at +100 (relative).
        put(&mut v, 200, b"OLYMPUS\0II\x03\x00");
        let mut note = Vec::new();
        put_ifd(&mut note, 12, &[(0x2020, 13, 1, 100)], 0);
        put_ifd(
            &mut note,
            100,
            &[
                (0x0100, 4, 1, 1),
                (0x0101, 4, 1, 800),
                (0x0102, 4, 1, jpeg.len() as u32),
            ],
            0,
        );
        put(&mut v, 212, &note[12..]);
        put(&mut v, 1000, &jpeg);
        let parsed = parse_bytes(Format::Orf, &v).unwrap();
        assert_eq!(parsed.previews[0].source, "orf:makernote-preview");
        assert_eq!(parsed.previews[0].offset, 1000);
    }

    #[test]
    fn mutated_tiff_files_never_panic() {
        crate::ingest::preview::assert_mutations_never_panic(&cr2());
        crate::ingest::preview::assert_mutations_never_panic(&dng(true));
    }

    #[test]
    fn rw2_reads_jpg_from_raw_and_falls_back_to_ifd0_make() {
        let jpeg = fake_jpeg(1536, 1024, None);
        let mut v = header(b"IIU\0");
        put_ifd(
            &mut v,
            8,
            &[(0x002E, 7, jpeg.len() as u32, 1000), (0x010F, 2, 10, 200)],
            0,
        );
        put(&mut v, 200, b"Panasonic\0");
        put(&mut v, 1000, &jpeg);
        let parsed = parse_bytes(Format::Rw2, &v).unwrap();
        assert_eq!(parsed.previews[0].source, "rw2:jpgfromraw");
        assert_eq!(parsed.exif.make.as_deref(), Some("Panasonic"));
    }
}
