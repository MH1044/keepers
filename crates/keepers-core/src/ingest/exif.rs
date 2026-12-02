//! The eleven EXIF tags Keepers reads (EXIF 2.32, CIPA DC-008), decoded in-house over the TIFF
//! reader, and the frame-level values made from them. The GPS IFD (0x8825) and the serial-number
//! tags (0xA431, 0xA435) are never followed or decoded: only the tags listed here are looked up.

use std::io;

use super::Exif;
use super::source::{Fail, PResult, Source};
use super::tiff::{Ifd, Tiff};
use crate::env::Timestamp;

pub(crate) const MAKE: u16 = 0x010F;
pub(crate) const MODEL: u16 = 0x0110;
const ORIENTATION: u16 = 0x0112;
const EXIF_IFD: u16 = 0x8769;
const DATE_TIME_ORIGINAL: u16 = 0x9003;
const SUB_SEC_TIME_ORIGINAL: u16 = 0x9291;
const OFFSET_TIME_ORIGINAL: u16 = 0x9011;
const EXPOSURE_TIME: u16 = 0x829A;
const F_NUMBER: u16 = 0x829D;
const ISO: u16 = 0x8827;
const FOCAL_LENGTH: u16 = 0x920A;
const LENS_MODEL: u16 = 0xA434;

/// An IFD together with the TIFF structure its offsets are relative to.
#[derive(Clone, Copy)]
pub(crate) struct IfdRef<'a> {
    pub tiff: &'a Tiff,
    pub ifd: &'a Ifd,
}

/// Follows IFD0's Exif IFD pointer (0x8769), if there is one.
pub(crate) fn exif_ifd(
    src: &dyn Source,
    tiff: &Tiff,
    ifd0: &Ifd,
    visited: &mut Vec<u32>,
) -> PResult<Option<Ifd>> {
    let Some(entry) = ifd0.get(EXIF_IFD) else {
        return Ok(None);
    };
    match tiff.uint(src, entry)? {
        Some(0) | None => Ok(None),
        Some(off) => tiff.ifd(src, off, visited).map(Some),
    }
}

/// Reads the tags from IFD0 and the Exif IFD. Each tag is looked up first where EXIF puts it
/// (Make, Model and Orientation in IFD0, the rest in the Exif IFD), then in the other one.
pub(crate) fn from_ifds(
    src: &dyn Source,
    ifd0: Option<IfdRef<'_>>,
    exif: Option<IfdRef<'_>>,
) -> PResult<Exif> {
    let find = |tag: u16, in_ifd0: bool| {
        let order = if in_ifd0 { [ifd0, exif] } else { [exif, ifd0] };
        order
            .into_iter()
            .flatten()
            .find_map(|r| r.ifd.get(tag).map(|e| (r.tiff, e)))
    };
    let ascii = |tag: u16, in_ifd0: bool| -> PResult<Option<String>> {
        match find(tag, in_ifd0) {
            Some((t, e)) => t.ascii(src, e),
            None => Ok(None),
        }
    };
    let rational = |tag: u16| -> PResult<Option<f64>> {
        match find(tag, false) {
            Some((t, e)) => t.rational(src, e),
            None => Ok(None),
        }
    };
    let uint = |tag: u16, in_ifd0: bool| -> PResult<Option<u32>> {
        match find(tag, in_ifd0) {
            Some((t, e)) => t.uint(src, e),
            None => Ok(None),
        }
    };
    Ok(Exif {
        make: ascii(MAKE, true)?,
        model: ascii(MODEL, true)?,
        lens: ascii(LENS_MODEL, false)?,
        date_time_original: ascii(DATE_TIME_ORIGINAL, false)?,
        sub_sec_time_original: ascii(SUB_SEC_TIME_ORIGINAL, false)?,
        offset_time_original: ascii(OFFSET_TIME_ORIGINAL, false)?,
        exposure_time: rational(EXPOSURE_TIME)?,
        f_number: rational(F_NUMBER)?,
        focal_length: rational(FOCAL_LENGTH)?,
        iso: uint(ISO, false)?,
        orientation: uint(ORIENTATION, true)?.map(|v| u16::try_from(v).unwrap_or(0)),
    })
}

/// EXIF from a complete TIFF structure (header, IFD0, Exif IFD) in `[base, end)`.
pub(crate) fn from_tiff_block(src: &dyn Source, base: u64, end: u64) -> PResult<Exif> {
    let (tiff, _magic, first) = Tiff::header(src, base, end)?;
    let mut visited = Vec::new();
    let ifd0 = tiff.ifd(src, first, &mut visited)?;
    let exif = exif_ifd(src, &tiff, &ifd0, &mut visited)?;
    from_ifds(
        src,
        Some(IfdRef {
            tiff: &tiff,
            ifd: &ifd0,
        }),
        exif.as_ref().map(|ifd| IfdRef { tiff: &tiff, ifd }),
    )
}

/// EXIF from a JPEG's APP1 segment. A damaged EXIF block inside an otherwise sound JPEG is
/// ignored (the photo is still listed without those values); only an I/O error is returned.
pub(crate) fn lenient_from_app1(src: &dyn Source, app1: Option<(u64, u64)>) -> io::Result<Exif> {
    let Some((base, len)) = app1 else {
        return Ok(Exif::default());
    };
    match from_tiff_block(src, base, base.saturating_add(len)) {
        Ok(exif) => Ok(exif),
        Err(Fail::Io(e)) => Err(e),
        Err(Fail::Code(_)) => Ok(Exif::default()),
    }
}

/// The frame-level values `keepers.scan/1` prints and the cache stores.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FrameExif {
    pub capture_time: Option<String>,
    pub capture_offset: Option<String>,
    pub capture_ms: Option<i64>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub focal_mm: Option<f64>,
    pub shutter_s: Option<f64>,
    pub aperture: Option<f64>,
    pub iso: Option<u32>,
    pub orientation: u8,
}

impl FrameExif {
    pub fn from_exif(exif: &Exif) -> FrameExif {
        let (capture_time, capture_ms) = capture(
            exif.date_time_original.as_deref(),
            exif.sub_sec_time_original.as_deref(),
        );
        FrameExif {
            capture_time,
            capture_offset: exif.offset_time_original.clone(),
            capture_ms,
            make: exif.make.clone(),
            model: exif.model.clone(),
            lens: exif.lens.clone(),
            focal_mm: exif.focal_length,
            shutter_s: exif.exposure_time,
            aperture: exif.f_number,
            iso: exif.iso,
            orientation: super::Orientation::from_exif(exif.orientation).0,
        }
    }
}

/// `YYYY:MM:DD HH:MM:SS` (+ sub-seconds) as `YYYY-MM-DDTHH:MM:SS[.mmm]` and, reading that local
/// time as UTC, milliseconds since the epoch. A malformed or impossible date gives `None` for
/// both; sub-seconds that are not all digits are left out.
pub(crate) fn capture(date: Option<&str>, sub_sec: Option<&str>) -> (Option<String>, Option<i64>) {
    let Some(d) = date else {
        return (None, None);
    };
    let b = d.as_bytes();
    let shape_ok = b.len() == 19
        && b.iter().enumerate().all(|(i, &c)| match i {
            4 | 7 | 13 | 16 => c == b':',
            10 => c == b' ',
            _ => c.is_ascii_digit(),
        });
    if !shape_ok {
        return (None, None);
    }
    let num = |from: usize, to: usize| d[from..to].parse::<u32>().unwrap_or(u32::MAX);
    let millis_digits = sub_sec
        .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
        .map(|s| {
            let mut digits: String = s.chars().take(3).collect();
            while digits.len() < 3 {
                digits.push('0');
            }
            digits
        });
    let millis = millis_digits.as_deref().map_or(0, num_of);
    let Some(instant) = Timestamp::from_civil(
        i64::from(num(0, 4)),
        num(5, 7),
        num(8, 10),
        num(11, 13),
        num(14, 16),
        num(17, 19),
        millis,
    ) else {
        return (None, None);
    };
    let mut text = format!("{}-{}-{}T{}", &d[0..4], &d[5..7], &d[8..10], &d[11..19]);
    if let Some(m) = millis_digits {
        text.push('.');
        text.push_str(&m);
    }
    (Some(text), Some(instant.unix_ms()))
}

fn num_of(digits: &str) -> u32 {
    digits.parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_time_pads_or_cuts_sub_seconds_to_three_digits() {
        assert_eq!(
            capture(Some("2026:06:13 15:02:11"), Some("340"))
                .0
                .as_deref(),
            Some("2026-06-13T15:02:11.340")
        );
        assert_eq!(
            capture(Some("2026:06:13 15:02:11"), Some("5")).0.as_deref(),
            Some("2026-06-13T15:02:11.500")
        );
        assert_eq!(
            capture(Some("2026:06:13 15:02:11"), Some("12345"))
                .0
                .as_deref(),
            Some("2026-06-13T15:02:11.123")
        );
        let (text, ms) = capture(Some("2026:06:13 15:02:11"), None);
        assert_eq!(text.as_deref(), Some("2026-06-13T15:02:11"));
        let expected: Timestamp = "2026-06-13T15:02:11Z".parse().unwrap();
        assert_eq!(ms, Some(expected.unix_ms()));
        let (_, ms) = capture(Some("2026:06:13 15:02:11"), Some("34"));
        assert_eq!(ms, Some(expected.unix_ms() + 340));
    }

    #[test]
    fn malformed_dates_are_null() {
        for bad in [
            "",
            "    :  :     :  :  ",
            "0000:00:00 00:00:00",
            "2026-06-13 15:02:11",
        ] {
            assert_eq!(capture(Some(bad), None), (None, None), "{bad:?}");
        }
        assert_eq!(
            capture(Some("2026:06:13 15:02:11"), Some("ab"))
                .0
                .as_deref(),
            Some("2026-06-13T15:02:11")
        );
    }
}
