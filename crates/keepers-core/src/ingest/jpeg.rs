//! JPEG segment walking (ITU-T T.81 Annex B, JFIF 1.02): finds the frame header (SOF) and the
//! `Exif\0\0` APP1 segment without decoding any image data.

use std::io;

use super::source::{ReadErr, Source};

/// What walking a JPEG's marker segments found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Walk {
    /// A SOF marker, with the stored size and, if one came before it, the EXIF TIFF data
    /// (absolute offset and length, after the `Exif\0\0` signature).
    Sof {
        width: u32,
        height: u32,
        exif: Option<(u64, u64)>,
    },
    /// The data ended (at `end`) before a SOF marker.
    RanOut,
    /// An SOS or EOI marker came before any SOF.
    NoSof,
    /// Not a JPEG (no `FF D8`), or the marker structure is broken.
    Broken,
}

/// Whether `marker` is a start-of-frame marker (SOF0 to SOF15 except DHT, JPG and DAC).
fn is_sof(marker: u8) -> bool {
    (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
}

/// Reads one byte inside `[.., end)`; past `end` the walk has run out.
fn byte(src: &dyn Source, pos: u64, end: u64) -> Result<Option<u8>, io::Error> {
    if pos >= end {
        return Ok(None);
    }
    match src.u8_at(pos) {
        Ok(b) => Ok(Some(b)),
        Err(ReadErr::Eof) => Ok(None),
        Err(ReadErr::Io(e)) => Err(e),
    }
}

/// Walks the marker segments of the JPEG in `[start, end)` up to its first SOF marker.
pub(crate) fn walk(src: &dyn Source, start: u64, end: u64) -> Result<Walk, io::Error> {
    let end = end.min(src.len());
    match (byte(src, start, end)?, byte(src, start + 1, end)?) {
        (Some(0xFF), Some(0xD8)) => {}
        (None, _) | (Some(0xFF), None) => return Ok(Walk::RanOut),
        _ => return Ok(Walk::Broken),
    }
    let mut exif = None;
    let mut pos = start + 2;
    loop {
        let Some(lead) = byte(src, pos, end)? else {
            return Ok(Walk::RanOut);
        };
        if lead != 0xFF {
            return Ok(Walk::Broken);
        }
        // Any number of 0xFF fill bytes may precede a marker.
        let mut marker_pos = pos + 1;
        let marker = loop {
            match byte(src, marker_pos, end)? {
                None => return Ok(Walk::RanOut),
                Some(0xFF) => marker_pos += 1,
                Some(m) => break m,
            }
        };
        match marker {
            0x00 | 0xD8 => return Ok(Walk::Broken),
            0x01 | 0xD0..=0xD7 => {
                pos = marker_pos + 1;
                continue;
            }
            0xD9 | 0xDA => return Ok(Walk::NoSof),
            _ => {}
        }
        let (Some(hi), Some(lo)) = (
            byte(src, marker_pos + 1, end)?,
            byte(src, marker_pos + 2, end)?,
        ) else {
            return Ok(Walk::RanOut);
        };
        let seg_len = u64::from(u16::from_be_bytes([hi, lo]));
        if seg_len < 2 {
            return Ok(Walk::Broken);
        }
        let body = marker_pos + 3;
        if is_sof(marker) {
            // P (1 byte), Y (2), X (2).
            let mut field = [0u8; 5];
            for (i, slot) in field.iter_mut().enumerate() {
                match byte(src, body + i as u64, end)? {
                    Some(b) => *slot = b,
                    None => return Ok(Walk::RanOut),
                }
            }
            if seg_len < 8 {
                return Ok(Walk::Broken);
            }
            let height = u32::from(u16::from_be_bytes([field[1], field[2]]));
            let width = u32::from(u16::from_be_bytes([field[3], field[4]]));
            if width == 0 || height == 0 {
                return Ok(Walk::Broken);
            }
            return Ok(Walk::Sof {
                width,
                height,
                exif,
            });
        }
        let seg_end = marker_pos + 1 + seg_len;
        if marker == 0xE1
            && exif.is_none()
            && seg_len >= 8
            && seg_end <= end
            && let Ok(sig) = src.read(body, 6)
            && sig == b"Exif\0\0"
        {
            exif = Some((body + 6, seg_len - 8));
        }
        pos = seg_end;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ingest::source::SliceSource;

    /// A minimal marker structure: SOI, optional APP1 payload, SOF0 with the given size, SOS.
    pub(crate) fn fake_jpeg(width: u16, height: u16, app1: Option<&[u8]>) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        if let Some(payload) = app1 {
            v.extend_from_slice(&[0xFF, 0xE1]);
            v.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
            v.extend_from_slice(payload);
        }
        v.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        v.extend_from_slice(&height.to_be_bytes());
        v.extend_from_slice(&width.to_be_bytes());
        v.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        v.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0xFF, 0xD9]);
        v
    }

    #[test]
    fn finds_the_sof_and_the_exif_segment() {
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(b"II*\0\x08\0\0\0");
        let bytes = fake_jpeg(1536, 1024, Some(&payload));
        let src = SliceSource(&bytes);
        match walk(&src, 0, bytes.len() as u64).unwrap() {
            Walk::Sof {
                width,
                height,
                exif,
            } => {
                assert_eq!((width, height), (1536, 1024));
                assert_eq!(exif, Some((12, 8)));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn classifies_broken_and_short_data() {
        let bytes = fake_jpeg(160, 120, None);
        let src = SliceSource(&bytes);
        assert_eq!(walk(&src, 0, 6).unwrap(), Walk::RanOut);
        assert_eq!(walk(&src, 1, bytes.len() as u64).unwrap(), Walk::Broken);
        let no_sof = [0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02];
        assert_eq!(walk(&SliceSource(&no_sof), 0, 6).unwrap(), Walk::NoSof);
        let png = b"\x89PNG\r\n\x1a\n";
        assert_eq!(walk(&SliceSource(png), 0, 8).unwrap(), Walk::Broken);
        assert_eq!(walk(&SliceSource(&[]), 0, 0).unwrap(), Walk::RanOut);
    }
}
