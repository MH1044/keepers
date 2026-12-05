//! Preview extraction: the per-format parsers' candidates are checked (they start `FF D8`, have a
//! SOF marker and fit inside the file) and ranked by SOF pixel count; and the preview of a frame
//! is decoded, oriented and resized into the working image.

use std::fmt;
use std::io;

use image::RgbImage;
use image::imageops::{self, FilterType};

use super::source::{Fail, PResult, SliceSource, Source};
use super::{Exif, FileErrorCode, Format, Orientation, ParsedFile, PreviewCandidate};
use super::{bmff, exif, jpeg, raf, tiff};

/// A preview location a container declares, before it is checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawCandidate {
    pub offset: u64,
    pub length: u64,
    pub source: &'static str,
}

/// What a container parser found, before the candidates are checked.
#[derive(Clone, Debug, Default)]
pub(crate) struct RawParse {
    pub exif: Exif,
    pub candidates: Vec<RawCandidate>,
    /// RW2 and RAF: the EXIF is in the APP1 of this candidate's JPEG.
    pub exif_in_candidate: Option<usize>,
    /// RW2: IFD0 Make and Model, used when that JPEG has none.
    pub fallback_make_model: (Option<String>, Option<String>),
}

/// Whether the first bytes match the signature of the extension's format.
pub(crate) fn signature_matches(format: Format, src: &dyn Source) -> io::Result<bool> {
    let want = (src.len().min(16)) as usize;
    let head = match src.read(0, want) {
        Ok(h) => h,
        Err(super::source::ReadErr::Io(e)) => return Err(e),
        Err(super::source::ReadErr::Eof) => return Ok(false),
    };
    let starts = |sig: &[u8]| head.starts_with(sig);
    Ok(match format {
        Format::Jpeg => starts(&[0xFF, 0xD8]),
        Format::Cr2 | Format::Nef | Format::Arw | Format::Dng => {
            starts(b"II*\0") || starts(b"MM\0*")
        }
        Format::Orf => starts(b"IIRO") || starts(b"MMOR"),
        Format::Rw2 => starts(b"IIU\0"),
        Format::Cr3 => head.len() >= 12 && &head[4..8] == b"ftyp" && &head[8..12] == b"crx ",
        Format::Raf => starts(b"FUJIFILMCCD-RAW "),
    })
}

/// How one candidate fared.
enum Check {
    Valid(PreviewCandidate, Option<(u64, u64)>),
    PastEnd,
    Invalid,
}

fn check(src: &dyn Source, c: &RawCandidate) -> io::Result<Check> {
    let size = src.len();
    if !super::source::fits(c.offset, c.length, size) {
        return Ok(Check::PastEnd);
    }
    let end = c.offset + c.length;
    Ok(match jpeg::walk(src, c.offset, end)? {
        jpeg::Walk::Sof {
            width,
            height,
            exif,
        } => Check::Valid(
            PreviewCandidate {
                offset: c.offset,
                length: c.length,
                width,
                height,
                source: c.source.to_string(),
            },
            exif,
        ),
        // A JPEG cut off by the end of the file runs past the end; one cut off by its own
        // declared length is simply not a valid preview.
        jpeg::Walk::RanOut if end == size => Check::PastEnd,
        _ => Check::Invalid,
    })
}

/// The parser `scan` uses, over any byte source.
pub(crate) fn parse_source(format: Format, src: &dyn Source) -> PResult<ParsedFile> {
    if !signature_matches(format, src).map_err(Fail::Io)? {
        return Err(FileErrorCode::UnsupportedFormat.into());
    }
    let raw = match format {
        Format::Jpeg => return parse_jpeg_file(src),
        Format::Cr2 | Format::Nef | Format::Arw | Format::Dng => tiff::parse_tiff_raw(format, src)?,
        Format::Orf => tiff::parse_orf(src)?,
        Format::Rw2 => tiff::parse_rw2(src)?,
        Format::Cr3 => bmff::parse_cr3(src)?,
        Format::Raf => raf::parse_raf(src)?,
    };
    let mut valid = Vec::new();
    let mut past_end = 0usize;
    let mut exif = raw.exif;
    for (i, candidate) in raw.candidates.iter().enumerate() {
        match check(src, candidate).map_err(Fail::Io)? {
            Check::Valid(found, app1) => {
                if raw.exif_in_candidate == Some(i) {
                    exif = exif::lenient_from_app1(src, app1).map_err(Fail::Io)?;
                }
                valid.push(found);
            }
            Check::PastEnd => past_end += 1,
            Check::Invalid => {}
        }
    }
    if raw.exif_in_candidate.is_some() {
        let (make, model) = raw.fallback_make_model;
        exif.make = exif.make.or(make);
        exif.model = exif.model.or(model);
    }
    if valid.is_empty() {
        let all_past_end = past_end > 0 && past_end == raw.candidates.len();
        return Err(if all_past_end {
            FileErrorCode::TruncatedFile
        } else {
            FileErrorCode::NoPreview
        }
        .into());
    }
    // Stable: equal pixel counts keep the container's order.
    valid.sort_by_key(|c| std::cmp::Reverse(c.pixels()));
    Ok(ParsedFile {
        exif,
        previews: valid,
    })
}

/// A JPEG file is its own preview; its EXIF is its APP1 `Exif\0\0` segment.
fn parse_jpeg_file(src: &dyn Source) -> PResult<ParsedFile> {
    let size = src.len();
    match jpeg::walk(src, 0, size).map_err(Fail::Io)? {
        jpeg::Walk::Sof {
            width,
            height,
            exif,
        } => Ok(ParsedFile {
            exif: exif::lenient_from_app1(src, exif).map_err(Fail::Io)?,
            previews: vec![PreviewCandidate {
                offset: 0,
                length: size,
                width,
                height,
                source: "jpeg:file".to_string(),
            }],
        }),
        jpeg::Walk::RanOut => Err(FileErrorCode::TruncatedFile.into()),
        jpeg::Walk::NoSof => Err(FileErrorCode::NoPreview.into()),
        jpeg::Walk::Broken => Err(FileErrorCode::CorruptContainer.into()),
    }
}

/// Parses a whole file held in memory: its EXIF and its valid previews, largest first. This is
/// the parser `scan` runs over windows of the file; it never panics and never reads outside
/// `bytes`.
pub fn parse_bytes(format: Format, bytes: &[u8]) -> Result<ParsedFile, FileErrorCode> {
    match parse_source(format, &SliceSource(bytes)) {
        Ok(parsed) => Ok(parsed),
        Err(Fail::Code(code)) => Err(code),
        Err(Fail::Io(_)) => Err(FileErrorCode::Unreadable),
    }
}

/// The long edge of the working image module 02 analyses.
pub(crate) const WORKING_EDGE: u32 = 1024;

/// Width and height after fitting the long edge to `target`: the short edge becomes
/// `round(short × target / long)`, at least 1. An image already within `target` keeps its size.
/// The working image (module 02) and the face detector's inputs (module 03) are sized by it.
pub fn fitted_size(width: u32, height: u32, target: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= target || long == 0 {
        return (width, height);
    }
    let short = u64::from(width.min(height));
    let scaled = ((short * u64::from(target) * 2 + u64::from(long)) / (2 * u64::from(long))).max(1);
    let scaled = scaled as u32;
    if width >= height {
        (target, scaled)
    } else {
        (scaled, target)
    }
}

/// Applies an EXIF orientation (1 to 8) so the image appears upright.
pub(crate) fn orient(img: RgbImage, orientation: u8) -> RgbImage {
    match orientation {
        2 => imageops::flip_horizontal(&img),
        3 => imageops::rotate180(&img),
        4 => imageops::flip_vertical(&img),
        // Transpose: rotate 90° clockwise, then mirror.
        5 => imageops::flip_horizontal(&imageops::rotate90(&img)),
        6 => imageops::rotate90(&img),
        // Transverse: rotate 90° clockwise, then flip vertically.
        7 => imageops::flip_vertical(&imageops::rotate90(&img)),
        8 => imageops::rotate270(&img),
        _ => img,
    }
}

/// Resizes so the long edge is at most `target`, with the `Triangle` filter; never upscales.
pub(crate) fn fit_long_edge(img: RgbImage, target: u32) -> RgbImage {
    let (w, h) = fitted_size(img.width(), img.height(), target);
    if (w, h) == img.dimensions() {
        img
    } else {
        imageops::resize(&img, w, h, FilterType::Triangle)
    }
}

/// Decodes a JPEG preview and orients it. `None` when it does not decode.
pub(crate) fn decode_oriented(jpeg_bytes: &[u8], orientation: u8) -> Option<RgbImage> {
    let decoded = image::load_from_memory_with_format(jpeg_bytes, image::ImageFormat::Jpeg).ok()?;
    Some(orient(decoded.to_rgb8(), orientation))
}

/// Why a frame's preview could not be produced.
#[derive(Debug)]
pub enum PreviewError {
    /// The frame is not in this shoot's cache.
    NotFound,
    /// The cache could not be read.
    Cache(super::CacheError),
    /// The original could not be read.
    Unreadable(io::Error),
    /// The original is shorter than when it was scanned.
    Truncated,
    /// The preview bytes do not decode as a JPEG.
    Decode,
}

impl fmt::Display for PreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreviewError::NotFound => f.write_str("the frame is not in this shoot's cache"),
            PreviewError::Cache(e) => write!(f, "the shoot's cache could not be read: {e}"),
            PreviewError::Unreadable(e) => write!(f, "the original could not be read: {e}"),
            PreviewError::Truncated => {
                f.write_str("the original is shorter than when it was scanned")
            }
            PreviewError::Decode => f.write_str("the embedded preview does not decode"),
        }
    }
}

impl std::error::Error for PreviewError {}

/// The bytes of a frame's chosen preview (a complete JPEG) and the orientation to show it with.
pub fn read_preview_bytes(
    cache: &super::ShootCache,
    frame: &super::FrameId,
) -> Result<(Vec<u8>, Orientation), PreviewError> {
    let location = cache
        .preview_location(frame)
        .map_err(PreviewError::Cache)?
        .ok_or(PreviewError::NotFound)?;
    let length = usize::try_from(location.length).map_err(|_| PreviewError::Truncated)?;
    let bytes = cache
        .env()
        .reader
        .read_at(&location.path, location.offset, length)
        .map_err(PreviewError::Unreadable)?;
    if bytes.len() != length {
        return Err(PreviewError::Truncated);
    }
    Ok((
        bytes,
        Orientation::from_exif(Some(u16::from(location.orientation))),
    ))
}

/// The image module 02 analyses: the frame's preview decoded, oriented and resized to a 1024 px
/// long edge with the `Triangle` filter (never upscaled). It is not stored.
pub fn working_image(
    cache: &super::ShootCache,
    frame: &super::FrameId,
) -> Result<RgbImage, PreviewError> {
    let (bytes, orientation) = read_preview_bytes(cache, frame)?;
    let img = decode_oriented(&bytes, orientation.0).ok_or(PreviewError::Decode)?;
    Ok(fit_long_edge(img, WORKING_EDGE))
}

/// Feeds every single-byte mutation (three values per position) and every prefix of `bytes` to
/// the parser of each format; none may panic (tests only).
#[cfg(test)]
pub(crate) fn assert_mutations_never_panic(bytes: &[u8]) {
    for format in Format::ALL {
        for cut in 0..bytes.len().min(512) {
            let _ = parse_bytes(format, &bytes[..cut]);
        }
    }
    let mut copy = bytes.to_vec();
    for pos in 0..bytes.len() {
        for value in [0x00, 0xFF, bytes[pos].wrapping_add(1)] {
            copy[pos] = value;
            for format in Format::ALL {
                let _ = parse_bytes(format, &copy);
            }
        }
        copy[pos] = bytes[pos];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn fitted_sizes_round_the_short_edge() {
        assert_eq!(fitted_size(1536, 1024, 1024), (1024, 683));
        assert_eq!(fitted_size(1024, 1536, 1024), (683, 1024));
        assert_eq!(fitted_size(640, 480, 1024), (640, 480));
        assert_eq!(fitted_size(1536, 1024, 256), (256, 171));
        assert_eq!(fitted_size(10_000, 1, 256), (256, 1));
        assert_eq!(fitted_size(256, 100, 256), (256, 100));
    }

    #[test]
    fn orientation_moves_the_top_left_pixel() {
        // A 3 x 2 image with a marked top-left pixel.
        let mut img = RgbImage::new(3, 2);
        img.put_pixel(0, 0, Rgb([255, 0, 0]));
        let red = Rgb([255, 0, 0]);
        let expect = [
            (1, (3, 2), (0, 0)),
            (2, (3, 2), (2, 0)),
            (3, (3, 2), (2, 1)),
            (4, (3, 2), (0, 1)),
            (5, (2, 3), (0, 0)),
            (6, (2, 3), (1, 0)),
            (7, (2, 3), (1, 2)),
            (8, (2, 3), (0, 2)),
        ];
        for (o, dims, at) in expect {
            let out = orient(img.clone(), o);
            assert_eq!(out.dimensions(), dims, "orientation {o}");
            assert_eq!(*out.get_pixel(at.0, at.1), red, "orientation {o}");
        }
    }

    #[test]
    fn parse_bytes_reads_a_jpeg_file() {
        let bytes = jpeg::tests::fake_jpeg(640, 480, None);
        let parsed = parse_bytes(Format::Jpeg, &bytes).unwrap();
        assert_eq!(parsed.previews.len(), 1);
        assert_eq!(parsed.previews[0].source, "jpeg:file");
        assert_eq!(
            (parsed.previews[0].width, parsed.previews[0].height),
            (640, 480)
        );
        assert_eq!(parsed.exif, Exif::default());
        assert_eq!(
            parse_bytes(Format::Cr2, &bytes),
            Err(FileErrorCode::UnsupportedFormat)
        );
        assert_eq!(
            parse_bytes(Format::Jpeg, &bytes[..8]),
            Err(FileErrorCode::TruncatedFile)
        );
        assert_eq!(
            parse_bytes(Format::Jpeg, &[]),
            Err(FileErrorCode::UnsupportedFormat)
        );
    }
}
