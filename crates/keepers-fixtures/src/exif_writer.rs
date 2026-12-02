//! A minimal EXIF writer: one APP1 segment holding a TIFF header, IFD0, the Exif IFD, optionally
//! the GPS IFD and IFD1 with a JPEG thumbnail, entries sorted by tag and values on word
//! boundaries. The RAW containers reuse its IFD0 and Exif IFD entries inside their own TIFF
//! structures.
//!
//! References: TIFF 6.0 (Adobe, 1992) §2 for the header, the IFD layout, the field types and the
//! rule that IFDs and values begin on a word boundary; EXIF 2.32 (CIPA DC-008-2019) §4.5.4 for
//! the APP1 marker segment and the `Exif\0\0` identifier, §4.6.3 for the Exif IFD pointer
//! (0x8769) and the GPS IFD pointer (0x8825), §4.6.5 and §4.6.6 for the tags (ExposureTime
//! 0x829A, FNumber 0x829D, PhotographicSensitivity 0x8827, DateTimeOriginal 0x9003,
//! OffsetTimeOriginal 0x9011, FocalLength 0x920A, SubSecTimeOriginal 0x9291, BodySerialNumber
//! 0xA431, LensModel 0xA434, LensSerialNumber 0xA435; GPSVersionID 0x0000 to GPSLongitude
//! 0x0004), and §4.5.8 for the IFD1 thumbnail (Compression 6, JPEGInterchangeFormat 0x0201,
//! JPEGInterchangeFormatLength 0x0202).

use crate::tiff_writer::{Entry, Order, TiffWriter};

const TAG_MAKE: u16 = 0x010F;
const TAG_MODEL: u16 = 0x0110;
const TAG_ORIENTATION: u16 = 0x0112;
const TAG_COMPRESSION: u16 = 0x0103;
const TAG_JPEG_INTERCHANGE_FORMAT: u16 = 0x0201;
const TAG_JPEG_INTERCHANGE_FORMAT_LENGTH: u16 = 0x0202;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_GPS_IFD: u16 = 0x8825;
const TAG_EXPOSURE_TIME: u16 = 0x829A;
const TAG_F_NUMBER: u16 = 0x829D;
const TAG_PHOTOGRAPHIC_SENSITIVITY: u16 = 0x8827;
const TAG_DATE_TIME_ORIGINAL: u16 = 0x9003;
const TAG_OFFSET_TIME_ORIGINAL: u16 = 0x9011;
const TAG_FOCAL_LENGTH: u16 = 0x920A;
const TAG_SUB_SEC_TIME_ORIGINAL: u16 = 0x9291;
const TAG_BODY_SERIAL_NUMBER: u16 = 0xA431;
const TAG_LENS_MODEL: u16 = 0xA434;
const TAG_LENS_SERIAL_NUMBER: u16 = 0xA435;
const TAG_GPS_VERSION_ID: u16 = 0x0000;
const TAG_GPS_LATITUDE_REF: u16 = 0x0001;
const TAG_GPS_LATITUDE: u16 = 0x0002;
const TAG_GPS_LONGITUDE_REF: u16 = 0x0003;
const TAG_GPS_LONGITUDE: u16 = 0x0004;

/// The fields the `basic` set carries (module 00).
pub struct ExifFields<'a> {
    pub make: &'a str,
    pub model: &'a str,
    pub orientation: u16,
    /// `YYYY:MM:DD HH:MM:SS`
    pub date_time_original: &'a str,
    pub sub_sec_time_original: &'a str,
    /// `+HH:MM` or `-HH:MM`
    pub offset_time_original: &'a str,
}

/// A GPS position as EXIF stores it: degrees, minutes and seconds as rationals.
#[derive(Clone, Debug)]
pub struct Gps {
    pub latitude_ref: &'static str,
    pub latitude: [(u32, u32); 3],
    pub longitude_ref: &'static str,
    pub longitude: [(u32, u32); 3],
}

/// Every tag the fixtures can write. `None` leaves the tag out. ASCII values are written as
/// given followed by one NUL, so trailing spaces or extra NULs can be planted on purpose.
#[derive(Clone, Debug, Default)]
pub struct Exif {
    pub make: Option<String>,
    pub model: Option<String>,
    pub orientation: Option<u16>,
    pub date_time_original: Option<String>,
    pub sub_sec_time_original: Option<String>,
    pub offset_time_original: Option<String>,
    pub exposure_time: Option<(u32, u32)>,
    pub f_number: Option<(u32, u32)>,
    pub iso: Option<u16>,
    pub focal_length: Option<(u32, u32)>,
    pub lens_model: Option<String>,
    pub body_serial_number: Option<String>,
    pub lens_serial_number: Option<String>,
    pub gps: Option<Gps>,
}

impl From<&ExifFields<'_>> for Exif {
    fn from(fields: &ExifFields<'_>) -> Self {
        Exif {
            make: Some(fields.make.to_string()),
            model: Some(fields.model.to_string()),
            orientation: Some(fields.orientation),
            date_time_original: Some(fields.date_time_original.to_string()),
            sub_sec_time_original: Some(fields.sub_sec_time_original.to_string()),
            offset_time_original: Some(fields.offset_time_original.to_string()),
            ..Exif::default()
        }
    }
}

impl Exif {
    /// The same tags without Make and Model (Panasonic's JpgFromRaw, whose Make and Model live
    /// in the RW2's own IFD0).
    pub fn without_make_and_model(&self) -> Exif {
        Exif {
            make: None,
            model: None,
            ..self.clone()
        }
    }
}

/// The IFD0 tags of `exif` (Make, Model, Orientation), without the IFD pointers.
pub fn ifd0_entries(exif: &Exif) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(make) = &exif.make {
        entries.push(Entry::ascii(TAG_MAKE, make));
    }
    if let Some(model) = &exif.model {
        entries.push(Entry::ascii(TAG_MODEL, model));
    }
    if let Some(orientation) = exif.orientation {
        entries.push(Entry::short(TAG_ORIENTATION, orientation));
    }
    entries
}

/// The Exif IFD tags of `exif`.
pub fn exif_ifd_entries(exif: &Exif) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some((n, d)) = exif.exposure_time {
        entries.push(Entry::rational(TAG_EXPOSURE_TIME, n, d));
    }
    if let Some((n, d)) = exif.f_number {
        entries.push(Entry::rational(TAG_F_NUMBER, n, d));
    }
    if let Some(iso) = exif.iso {
        entries.push(Entry::short(TAG_PHOTOGRAPHIC_SENSITIVITY, iso));
    }
    if let Some(text) = &exif.date_time_original {
        entries.push(Entry::ascii(TAG_DATE_TIME_ORIGINAL, text));
    }
    if let Some(text) = &exif.offset_time_original {
        entries.push(Entry::ascii(TAG_OFFSET_TIME_ORIGINAL, text));
    }
    if let Some((n, d)) = exif.focal_length {
        entries.push(Entry::rational(TAG_FOCAL_LENGTH, n, d));
    }
    if let Some(text) = &exif.sub_sec_time_original {
        entries.push(Entry::ascii(TAG_SUB_SEC_TIME_ORIGINAL, text));
    }
    if let Some(text) = &exif.body_serial_number {
        entries.push(Entry::ascii(TAG_BODY_SERIAL_NUMBER, text));
    }
    if let Some(text) = &exif.lens_model {
        entries.push(Entry::ascii(TAG_LENS_MODEL, text));
    }
    if let Some(text) = &exif.lens_serial_number {
        entries.push(Entry::ascii(TAG_LENS_SERIAL_NUMBER, text));
    }
    entries
}

fn gps_ifd_entries(gps: &Gps) -> Vec<Entry> {
    vec![
        Entry::byte(TAG_GPS_VERSION_ID, &[2, 3, 0, 0]),
        Entry::ascii(TAG_GPS_LATITUDE_REF, gps.latitude_ref),
        Entry::rationals(TAG_GPS_LATITUDE, &gps.latitude),
        Entry::ascii(TAG_GPS_LONGITUDE_REF, gps.longitude_ref),
        Entry::rationals(TAG_GPS_LONGITUDE, &gps.longitude),
    ]
}

/// Writes IFD0 (the tags of `exif`, `extra` and the pointers), then the Exif IFD (its tags and
/// `extra_exif`) and the GPS IFD when there is one. `next` labels the IFD after IFD0.
pub fn write_ifd0(
    w: &mut TiffWriter,
    exif: &Exif,
    label: &str,
    extra: Vec<Entry>,
    extra_exif: Vec<Entry>,
    next: Option<&str>,
) {
    let exif_label = format!("{label}.exif");
    let gps_label = format!("{label}.gps");
    let mut exif_entries = exif_ifd_entries(exif);
    exif_entries.extend(extra_exif);
    let mut entries = ifd0_entries(exif);
    entries.extend(extra);
    if !exif_entries.is_empty() {
        entries.push(Entry::offset(TAG_EXIF_IFD, &exif_label));
    }
    if exif.gps.is_some() {
        entries.push(Entry::offset(TAG_GPS_IFD, &gps_label));
    }
    w.ifd(label, entries, next);
    if !exif_entries.is_empty() {
        w.ifd(&exif_label, exif_entries, None);
    }
    if let Some(gps) = &exif.gps {
        w.ifd(&gps_label, gps_ifd_entries(gps), None);
    }
}

/// A complete TIFF structure: header, IFD0 with its Exif and GPS IFDs and, when `thumbnail` is
/// given, IFD1 pointing at that JPEG.
pub fn tiff(exif: &Exif, order: Order, thumbnail: Option<&[u8]>) -> Vec<u8> {
    let mut w = TiffWriter::new(order);
    w.header(42, "ifd0");
    let next = thumbnail.map(|_| "ifd1");
    write_ifd0(&mut w, exif, "ifd0", Vec::new(), Vec::new(), next);
    if let Some(jpeg) = thumbnail {
        w.ifd(
            "ifd1",
            vec![
                Entry::short(TAG_COMPRESSION, 6),
                Entry::offset(TAG_JPEG_INTERCHANGE_FORMAT, "thumbnail"),
                Entry::long(
                    TAG_JPEG_INTERCHANGE_FORMAT_LENGTH,
                    u32::try_from(jpeg.len()).expect("a small thumbnail"),
                ),
            ],
            None,
        );
        w.blob("thumbnail", jpeg);
    }
    w.finish().0
}

/// A TIFF structure whose only IFD holds the IFD0 tags (Canon CR3 `CMT1`).
pub fn tiff_ifd0_only(exif: &Exif, order: Order) -> Vec<u8> {
    let mut w = TiffWriter::new(order);
    w.header(42, "ifd0");
    w.ifd("ifd0", ifd0_entries(exif), None);
    w.finish().0
}

/// A TIFF structure whose only IFD holds the Exif IFD tags (Canon CR3 `CMT2`).
pub fn tiff_exif_only(exif: &Exif, order: Order) -> Vec<u8> {
    let mut w = TiffWriter::new(order);
    w.header(42, "exif");
    w.ifd("exif", exif_ifd_entries(exif), None);
    w.finish().0
}

/// The whole APP1 segment: marker, length (which counts itself) and `Exif\0\0` plus the TIFF
/// structure.
pub fn app1_segment_with(exif: &Exif, order: Order, thumbnail: Option<&[u8]>) -> Vec<u8> {
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend(tiff(exif, order, thumbnail));
    let length = u16::try_from(payload.len() + 2).expect("an APP1 segment holds at most 64 KB");
    let mut out = vec![0xFF, 0xE1];
    out.extend_from_slice(&length.to_be_bytes());
    out.extend(payload);
    out
}

/// Inserts the APP1 segment immediately after the SOI marker, where EXIF 2.32 §4.5.4 puts it.
pub fn insert_app1_with(
    jpeg: &[u8],
    exif: &Exif,
    order: Order,
    thumbnail: Option<&[u8]>,
) -> Vec<u8> {
    assert!(jpeg.starts_with(&[0xFF, 0xD8]), "not a JPEG: no SOI marker");
    let mut out = vec![0xFF, 0xD8];
    out.extend(app1_segment_with(exif, order, thumbnail));
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// The TIFF structure of the `basic` set: big-endian header, IFD0 (Make, Model, Orientation,
/// Exif IFD pointer) and the Exif IFD (DateTimeOriginal, OffsetTimeOriginal, SubSecTimeOriginal).
#[cfg(test)]
pub fn tiff_bytes(fields: &ExifFields<'_>) -> Vec<u8> {
    tiff(&Exif::from(fields), Order::Big, None)
}

/// The APP1 payload: `Exif\0\0` followed by the TIFF structure (everything after the segment
/// length).
#[cfg(test)]
pub fn app1_payload(fields: &ExifFields<'_>) -> Vec<u8> {
    let mut out = b"Exif\0\0".to_vec();
    out.extend(tiff_bytes(fields));
    out
}

/// The whole APP1 segment of the `basic` set.
#[cfg(test)]
pub fn app1_segment(fields: &ExifFields<'_>) -> Vec<u8> {
    app1_segment_with(&Exif::from(fields), Order::Big, None)
}

/// Inserts the `basic` set's APP1 segment after the SOI marker.
pub fn insert_app1(jpeg: &[u8], fields: &ExifFields<'_>) -> Vec<u8> {
    insert_app1_with(jpeg, &Exif::from(fields), Order::Big, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ExifFields<'static> {
        ExifFields {
            make: "Keepers Fixtures",
            model: "Generator 1",
            orientation: 1,
            date_time_original: "2026:06:13 15:02:11",
            sub_sec_time_original: "340",
            offset_time_original: "+01:00",
        }
    }

    /// Worked out by hand from TIFF 6.0 and EXIF 2.32: big-endian header with IFD0 at 8; IFD0
    /// with four entries in tag order (Make at 62, Model at 80 after a pad byte, Orientation
    /// inline, the Exif IFD pointer to 92); the Exif IFD with three entries in tag order
    /// (DateTimeOriginal at 134, OffsetTimeOriginal at 154, SubSecTimeOriginal inline).
    const EXPECTED_PAYLOAD: [u8; 167] = [
        0x45, 0x78, 0x69, 0x66, 0x00, 0x00, // "Exif\0\0"
        0x4D, 0x4D, 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08, // TIFF header, IFD0 at 8
        0x00, 0x04, // IFD0: 4 entries
        0x01, 0x0F, 0x00, 0x02, 0x00, 0x00, 0x00, 0x11, 0x00, 0x00, 0x00, 0x3E, // Make
        0x01, 0x10, 0x00, 0x02, 0x00, 0x00, 0x00, 0x0C, 0x00, 0x00, 0x00, 0x50, // Model
        0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, // Orientation
        0x87, 0x69, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x5C, // Exif IFD
        0x00, 0x00, 0x00, 0x00, // no next IFD
        0x4B, 0x65, 0x65, 0x70, 0x65, 0x72, 0x73, 0x20, 0x46, 0x69, 0x78, 0x74, 0x75, 0x72, 0x65,
        0x73, 0x00, // "Keepers Fixtures\0" at 62
        0x00, // pad to a word boundary
        0x47, 0x65, 0x6E, 0x65, 0x72, 0x61, 0x74, 0x6F, 0x72, 0x20, 0x31,
        0x00, // "Generator 1\0" at 80
        0x00, 0x03, // Exif IFD at 92: 3 entries
        0x90, 0x03, 0x00, 0x02, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00,
        0x86, // DateTimeOriginal
        0x90, 0x11, 0x00, 0x02, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00,
        0x9A, // OffsetTimeOriginal
        0x92, 0x91, 0x00, 0x02, 0x00, 0x00, 0x00, 0x04, 0x33, 0x34, 0x30,
        0x00, // SubSecTimeOriginal
        0x00, 0x00, 0x00, 0x00, // no next IFD
        0x32, 0x30, 0x32, 0x36, 0x3A, 0x30, 0x36, 0x3A, 0x31, 0x33, 0x20, 0x31, 0x35, 0x3A, 0x30,
        0x32, 0x3A, 0x31, 0x31, 0x00, // "2026:06:13 15:02:11\0" at 134
        0x2B, 0x30, 0x31, 0x3A, 0x30, 0x30, 0x00, // "+01:00\0" at 154
    ];

    #[test]
    fn app1_payload_matches_the_bytes_worked_out_by_hand() {
        let payload = app1_payload(&sample());
        assert_eq!(payload.len(), EXPECTED_PAYLOAD.len());
        for (i, (got, want)) in payload.iter().zip(EXPECTED_PAYLOAD.iter()).enumerate() {
            assert_eq!(got, want, "byte {i} differs");
        }
    }

    #[test]
    fn segment_length_counts_itself_and_sits_after_soi() {
        let segment = app1_segment(&sample());
        assert_eq!(&segment[..2], &[0xFF, 0xE1]);
        assert_eq!(u16::from_be_bytes([segment[2], segment[3]]), 169);
        assert_eq!(segment.len(), 171);

        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x02, 0xFF, 0xD9];
        let with_exif = insert_app1(&jpeg, &sample());
        assert_eq!(&with_exif[..2], &[0xFF, 0xD8]);
        assert_eq!(&with_exif[2..173], &segment[..]);
        assert_eq!(&with_exif[173..], &jpeg[2..]);
    }

    #[test]
    fn entries_are_sorted_by_tag_whatever_the_input_order() {
        let mut w = TiffWriter::new(Order::Big);
        w.ifd(
            "ifd",
            vec![
                Entry::short(0x0112, 1),
                Entry::ascii(0x010F, "a"),
                Entry::long(0x8769, 8),
            ],
            None,
        );
        let (out, _) = w.finish();
        let tags: Vec<u16> = (0..3)
            .map(|i| u16::from_be_bytes([out[2 + 12 * i], out[3 + 12 * i]]))
            .collect();
        assert_eq!(tags, vec![0x010F, 0x0112, 0x8769]);
    }

    /// Worked out by hand: a little-endian GPS IFD holds the latitude as three rationals out of
    /// line, and IFD0 points at it with tag 0x8825.
    #[test]
    fn gps_ifd_is_pointed_at_from_ifd0() {
        let exif = Exif {
            make: Some("M".to_string()),
            gps: Some(Gps {
                latitude_ref: "N",
                latitude: [(12, 1), (34, 1), (56_789, 1_000)],
                longitude_ref: "E",
                longitude: [(98, 1), (7, 1), (6_543, 1_000)],
            }),
            ..Exif::default()
        };
        let bytes = tiff(&exif, Order::Little, None);
        // IFD0 at 8: Make (inline "M\0") and the GPS pointer; 8 + 2 + 24 + 4 = 38.
        assert_eq!(&bytes[10..12], &0x010F_u16.to_le_bytes());
        assert_eq!(&bytes[22..24], &0x8825_u16.to_le_bytes());
        assert_eq!(&bytes[30..34], &38_u32.to_le_bytes());
        // GPS IFD at 38: five entries; GPSLatitude (third) is RATIONAL × 3.
        assert_eq!(&bytes[38..40], &5_u16.to_le_bytes());
        let latitude = 40 + 2 * 12;
        assert_eq!(&bytes[latitude..latitude + 2], &0x0002_u16.to_le_bytes());
        assert_eq!(&bytes[latitude + 2..latitude + 4], &5_u16.to_le_bytes());
        assert_eq!(&bytes[latitude + 4..latitude + 8], &3_u32.to_le_bytes());
        let at = u32::from_le_bytes(bytes[latitude + 8..latitude + 12].try_into().unwrap());
        let at = at as usize;
        assert_eq!(&bytes[at + 16..at + 20], &56_789_u32.to_le_bytes());
        assert_eq!(&bytes[at + 20..at + 24], &1_000_u32.to_le_bytes());
    }

    #[test]
    fn thumbnail_sits_behind_ifd1() {
        let exif = Exif {
            orientation: Some(1),
            ..Exif::default()
        };
        let thumb = [0xFF, 0xD8, 0xFF, 0xD9];
        let bytes = tiff(&exif, Order::Big, Some(&thumb));
        // IFD0 at 8 with one entry: 8 + 2 + 12 = 22 is its next-IFD offset, IFD1 at 26.
        assert_eq!(&bytes[22..26], &26_u32.to_be_bytes());
        // IFD1: Compression, JPEGInterchangeFormat, JPEGInterchangeFormatLength; 26 + 2 + 36 +
        // 4 = 68 is where the thumbnail starts.
        assert_eq!(&bytes[28..30], &0x0103_u16.to_be_bytes());
        assert_eq!(&bytes[48..52], &68_u32.to_be_bytes());
        assert_eq!(&bytes[60..64], &4_u32.to_be_bytes());
        assert_eq!(&bytes[68..], &thumb);
    }
}
