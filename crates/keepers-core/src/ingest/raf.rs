//! Fujifilm RAF: a big-endian header starting `FUJIFILMCCD-RAW `, with the embedded JPEG's
//! offset as a u32 at byte 84 and its length at byte 88. The EXIF is inside that JPEG.

use super::FileErrorCode;
use super::preview::{RawCandidate, RawParse};
use super::source::{PResult, Source, truncated};

/// The header must reach past the JPEG length field.
const HEADER_LEN: u64 = 92;

pub(crate) fn parse_raf(src: &dyn Source) -> PResult<RawParse> {
    if src.len() < HEADER_LEN {
        return Err(FileErrorCode::TruncatedFile.into());
    }
    let offset = src.be32(84).map_err(truncated)?;
    let length = src.be32(88).map_err(truncated)?;
    Ok(RawParse {
        candidates: vec![RawCandidate {
            offset: u64::from(offset),
            length: u64::from(length),
            source: "raf:jpeg",
        }],
        exif_in_candidate: Some(0),
        ..RawParse::default()
    })
}

#[cfg(test)]
mod tests {
    use crate::ingest::jpeg::tests::fake_jpeg;
    use crate::ingest::{FileErrorCode, Format, parse_bytes};

    fn raf(jpeg: &[u8], declared_len: u32) -> Vec<u8> {
        let mut v = b"FUJIFILMCCD-RAW 0201FF383501".to_vec();
        v.resize(100, 0);
        v[84..88].copy_from_slice(&100u32.to_be_bytes());
        v[88..92].copy_from_slice(&declared_len.to_be_bytes());
        v.extend_from_slice(jpeg);
        v
    }

    #[test]
    fn finds_the_embedded_jpeg() {
        let jpeg = fake_jpeg(1536, 1024, None);
        let file = raf(&jpeg, jpeg.len() as u32);
        let parsed = parse_bytes(Format::Raf, &file).unwrap();
        assert_eq!(parsed.previews[0].offset, 100);
        assert_eq!(parsed.previews[0].source, "raf:jpeg");
        assert_eq!(parsed.previews[0].width, 1536);
    }

    #[test]
    fn a_short_header_or_a_jpeg_past_the_end_is_truncated() {
        let jpeg = fake_jpeg(1536, 1024, None);
        let file = raf(&jpeg, jpeg.len() as u32 + 10);
        assert_eq!(
            parse_bytes(Format::Raf, &file),
            Err(FileErrorCode::TruncatedFile)
        );
        assert_eq!(
            parse_bytes(Format::Raf, &file[..50]),
            Err(FileErrorCode::TruncatedFile)
        );
        assert_eq!(
            parse_bytes(Format::Raf, b"FUJIFILM"),
            Err(FileErrorCode::UnsupportedFormat)
        );
    }
}
