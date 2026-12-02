//! The `exif/` set: eight JPEGs with known Make, Model, LensModel, times, sub-seconds, offsets,
//! exposure, orientation 1, 3, 6 and 8 (plus one without the tag and one with an out-of-range
//! value), one frame with a GPS IFD and serial numbers that must never be output, and one frame
//! with no date.
//!
//! Every stored image is a flat background with a red marker over its top-left quarter
//! (width / 4 × height / 4), so a thumbnail shows where orientation moved that corner: EXIF 2.32
//! Orientation 3 puts the stored top-left at the bottom right, 6 at the top right and 8 at the
//! bottom left. Every expected value is written out by hand below from the tags as written and
//! the value rules of the module 01 specification.

use std::fs;
use std::io;
use std::path::Path;

use image::{Rgb, RgbImage};

use crate::containers::{self, Jpeg};
use crate::exif_writer::{Exif, Gps};
use crate::tiff_writer::Order;
use crate::truth::{self, Expected, FileTruth, FrameTruth, Toml};

pub const MARKER_RGB: [u8; 3] = [230, 20, 20];
pub const MARKER_DIVISOR: u32 = 4;
const QUALITY: u8 = 90;

pub const PLANTED_FILE: &str = "IMG_0005.jpg";
pub const BODY_SERIAL: &str = "ZQX-BODY-90210";
pub const LENS_SERIAL: &str = "ZQX-LENS-4471";
/// 12° 34' 56.789" N, 98° 7' 6.543" E: 12.582441… and 98.118484… in decimal degrees.
const GPS: Gps = Gps {
    latitude_ref: "N",
    latitude: [(12, 1), (34, 1), (56_789, 1_000)],
    longitude_ref: "E",
    longitude: [(98, 1), (7, 1), (6_543, 1_000)],
};

struct Spec {
    file: &'static str,
    width: u32,
    height: u32,
    background: [u8; 3],
    order: Order,
    /// An IFD1 thumbnail inside the APP1 segment, whose SOF is not the frame's size.
    thumbnail: bool,
    exif: Exif,
    expected: Expected,
}

fn s(text: &str) -> Option<String> {
    Some(text.to_string())
}

fn specs() -> Vec<Spec> {
    vec![
        Spec {
            file: "IMG_0001.jpg",
            width: 640,
            height: 480,
            background: [40, 90, 160],
            order: Order::Big,
            thumbnail: true,
            exif: Exif {
                make: s("Fixture Optics"),
                model: s("FX-10"),
                orientation: Some(1),
                date_time_original: s("2019:05:14 09:30:00"),
                sub_sec_time_original: s("340"),
                offset_time_original: s("+02:00"),
                exposure_time: Some((1, 250)),
                f_number: Some((28, 10)),
                iso: Some(200),
                focal_length: Some((50, 1)),
                lens_model: s("FX 50mm F1.8"),
                ..Exif::default()
            },
            expected: Expected {
                make: s("Fixture Optics"),
                model: s("FX-10"),
                lens: s("FX 50mm F1.8"),
                capture_time: s("2019-05-14T09:30:00.340"),
                capture_offset: s("+02:00"),
                focal_mm: Some(50.0),
                shutter_s: Some(0.004),
                aperture: Some(2.8),
                iso: Some(200),
                orientation: 1,
            },
        },
        Spec {
            file: "IMG_0002.jpg",
            width: 640,
            height: 480,
            background: [60, 140, 70],
            order: Order::Little,
            thumbnail: false,
            exif: Exif {
                make: s("Fixture Optics"),
                model: s("FX-10"),
                orientation: Some(3),
                date_time_original: s("2019:05:14 09:30:00"),
                sub_sec_time_original: s("05"),
                offset_time_original: s("+02:00"),
                exposure_time: Some((1, 8000)),
                f_number: Some((40, 10)),
                iso: Some(100),
                focal_length: Some((24, 1)),
                lens_model: s("FX 24-70mm F2.8"),
                ..Exif::default()
            },
            expected: Expected {
                make: s("Fixture Optics"),
                model: s("FX-10"),
                lens: s("FX 24-70mm F2.8"),
                capture_time: s("2019-05-14T09:30:00.050"),
                capture_offset: s("+02:00"),
                focal_mm: Some(24.0),
                shutter_s: Some(0.000125),
                aperture: Some(4.0),
                iso: Some(100),
                orientation: 3,
            },
        },
        Spec {
            file: "IMG_0003.jpg",
            width: 640,
            height: 480,
            background: [90, 60, 150],
            order: Order::Big,
            thumbnail: false,
            exif: Exif {
                make: s("Fixture Optics"),
                model: s("FX-20 Mark II"),
                orientation: Some(6),
                date_time_original: s("2019:05:14 09:30:00"),
                sub_sec_time_original: s("5"),
                offset_time_original: s("+02:00"),
                exposure_time: Some((1, 3)),
                f_number: Some((14, 10)),
                iso: Some(3200),
                focal_length: Some((85, 1)),
                lens_model: s("FX 85mm F1.4"),
                ..Exif::default()
            },
            expected: Expected {
                make: s("Fixture Optics"),
                model: s("FX-20 Mark II"),
                lens: s("FX 85mm F1.4"),
                capture_time: s("2019-05-14T09:30:00.500"),
                capture_offset: s("+02:00"),
                focal_mm: Some(85.0),
                shutter_s: Some(1.0 / 3.0),
                aperture: Some(1.4),
                iso: Some(3200),
                orientation: 6,
            },
        },
        Spec {
            file: "IMG_0004.jpg",
            width: 640,
            height: 480,
            background: [150, 120, 40],
            order: Order::Little,
            thumbnail: false,
            exif: Exif {
                make: s("Fixture Optics"),
                model: s("FX-20 Mark II"),
                orientation: Some(8),
                date_time_original: s("2019:05:14 09:30:01"),
                sub_sec_time_original: s("123456"),
                offset_time_original: s("+02:00"),
                exposure_time: Some((30, 1)),
                f_number: Some((160, 10)),
                iso: Some(64),
                // A zero denominator: null.
                focal_length: Some((0, 0)),
                // Only spaces: empty once trailing spaces go, so null.
                lens_model: s("    "),
                ..Exif::default()
            },
            expected: Expected {
                make: s("Fixture Optics"),
                model: s("FX-20 Mark II"),
                lens: None,
                capture_time: s("2019-05-14T09:30:01.123"),
                capture_offset: s("+02:00"),
                focal_mm: None,
                shutter_s: Some(30.0),
                aperture: Some(16.0),
                iso: Some(64),
                orientation: 8,
            },
        },
        Spec {
            file: PLANTED_FILE,
            width: 800,
            height: 600,
            background: [30, 110, 120],
            order: Order::Big,
            thumbnail: false,
            exif: Exif {
                make: s("Fixture Optics"),
                model: s("FX-30"),
                orientation: Some(1),
                date_time_original: s("2019:05:14 10:15:00"),
                sub_sec_time_original: None,
                offset_time_original: s("-07:00"),
                exposure_time: Some((1, 60)),
                f_number: Some((56, 10)),
                iso: Some(12_800),
                focal_length: Some((35, 1)),
                lens_model: s("FX 35mm F2"),
                body_serial_number: s(BODY_SERIAL),
                lens_serial_number: s(LENS_SERIAL),
                gps: Some(GPS),
            },
            expected: Expected {
                make: s("Fixture Optics"),
                model: s("FX-30"),
                lens: s("FX 35mm F2"),
                capture_time: s("2019-05-14T10:15:00"),
                capture_offset: s("-07:00"),
                focal_mm: Some(35.0),
                shutter_s: Some(1.0 / 60.0),
                aperture: Some(5.6),
                iso: Some(12_800),
                orientation: 1,
            },
        },
        Spec {
            file: "IMG_0006.jpg",
            width: 320,
            height: 240,
            background: [120, 40, 90],
            order: Order::Little,
            thumbnail: true,
            exif: Exif {
                make: s("Second Maker"),
                model: s("SM-1"),
                orientation: Some(1),
                date_time_original: s("2019:05:14 11:00:00"),
                offset_time_original: s("+09:00"),
                exposure_time: Some((1, 1000)),
                iso: Some(400),
                focal_length: Some((135, 1)),
                ..Exif::default()
            },
            expected: Expected {
                make: s("Second Maker"),
                model: s("SM-1"),
                lens: None,
                capture_time: s("2019-05-14T11:00:00"),
                capture_offset: s("+09:00"),
                focal_mm: Some(135.0),
                shutter_s: Some(0.001),
                aperture: None,
                iso: Some(400),
                orientation: 1,
            },
        },
        Spec {
            file: "IMG_0007.jpg",
            width: 200,
            height: 150,
            background: [100, 100, 100],
            order: Order::Big,
            thumbnail: false,
            exif: Exif {
                // Trailing spaces and extra NULs, as some cameras pad them.
                make: s("Fixture Optics  "),
                model: s("FX-10\0\0"),
                orientation: None,
                date_time_original: s("2019:05:14 09:29:59"),
                exposure_time: Some((1, 125)),
                f_number: Some((20, 10)),
                iso: Some(800),
                focal_length: Some((50, 1)),
                lens_model: s("FX 50mm F1.8   "),
                ..Exif::default()
            },
            expected: Expected {
                make: s("Fixture Optics"),
                model: s("FX-10"),
                lens: s("FX 50mm F1.8"),
                capture_time: s("2019-05-14T09:29:59"),
                capture_offset: None,
                focal_mm: Some(50.0),
                shutter_s: Some(0.008),
                aperture: Some(2.0),
                iso: Some(800),
                orientation: 1,
            },
        },
        Spec {
            file: "IMG_0008.jpg",
            width: 300,
            height: 200,
            background: [170, 80, 60],
            order: Order::Little,
            thumbnail: false,
            exif: Exif {
                make: s("Fixture Optics"),
                model: s("FX-10"),
                // Outside 1 to 8: read as 1.
                orientation: Some(9),
                iso: Some(100),
                ..Exif::default()
            },
            expected: Expected {
                make: s("Fixture Optics"),
                model: s("FX-10"),
                iso: Some(100),
                orientation: 1,
                ..Expected::default()
            },
        },
    ]
}

/// A flat background with the red marker over the stored top-left quarter.
pub fn marked(width: u32, height: u32, background: [u8; 3]) -> RgbImage {
    let mut img = RgbImage::from_pixel(width, height, Rgb(background));
    for y in 0..height / MARKER_DIVISOR {
        for x in 0..width / MARKER_DIVISOR {
            img.put_pixel(x, y, Rgb(MARKER_RGB));
        }
    }
    img
}

fn build(spec: &Spec) -> Jpeg {
    let plain = containers::encode(&marked(spec.width, spec.height, spec.background), QUALITY);
    let thumbnail = spec
        .thumbnail
        .then(|| containers::encode(&RgbImage::from_pixel(160, 120, Rgb([20, 200, 20])), 80));
    containers::with_exif(&plain, &spec.exif, spec.order, thumbnail.as_ref())
}

/// Writes the `exif/` set and its `truth.toml`; returns the number of files written.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let mut frames = Vec::new();
    for spec in specs() {
        let jpeg = build(&spec);
        fs::write(dir.join(spec.file), &jpeg.bytes)?;
        let mut notes = vec![
            format!(
                "background_rgb = [{}, {}, {}]",
                spec.background[0], spec.background[1], spec.background[2]
            ),
            format!(
                "byte_order = \"{}\"",
                if spec.order == Order::Big { "MM" } else { "II" }
            ),
        ];
        if spec.thumbnail {
            notes.push("exif_thumbnail = [160, 120]".to_string());
        }
        frames.push(FrameTruth {
            files: vec![FileTruth {
                path: spec.file.to_string(),
                format: "jpeg",
                role: "primary",
                file_id: truth::file_id(&jpeg.bytes),
                size_bytes: jpeg.bytes.len() as u64,
                layout: "JPEG (T.81) with an APP1 Exif segment right after SOI (EXIF 2.32 \
                         §4.5.4); the frame header SOF comes after the APP1 segment"
                    .to_string(),
                candidates: vec![truth::Candidate {
                    source: "jpeg:file".to_string(),
                    offset: 0,
                    length: jpeg.bytes.len() as u64,
                    width: spec.width,
                    height: spec.height,
                }],
                ignored: Vec::new(),
            }],
            expected: spec.expected.clone(),
            preview_stored: (spec.width, spec.height),
            preview_source: "jpeg:file".to_string(),
            tags: Some(spec.exif.clone()),
            notes,
        });
    }
    truth::sort_frames(&mut frames);
    let ids: Vec<String> = frames.iter().map(|f| f.frame_id().to_string()).collect();

    let mut toml = Toml::new(
        "Facts the exif set was built from. Expected results come from these, never from\n\
         running Keepers. `tag_*` keys are the tags as written (a missing key: not written);\n\
         the other keys are what keepers.scan/1 reports (a missing key: null).",
    );
    toml.int("schema", 1);
    toml.str("set", "exif");
    toml.int("seed", seed as i64);
    toml.int("frame_count", frames.len() as i64);
    toml.str("shoot_id", &truth::shoot_id(&ids));
    toml.int("supported_files", frames.len() as i64);
    toml.comment(
        "Every stored image carries this marker over its top-left width/4 x height/4 corner.",
    );
    toml.ints(
        "marker_rgb",
        &MARKER_RGB.iter().map(|&c| i64::from(c)).collect::<Vec<_>>(),
    );
    toml.int("marker_divisor", i64::from(MARKER_DIVISOR));
    toml.comment(
        "Planted on one frame and never output: the GPS IFD (0x8825) and the serial numbers\n\
         (0xA431, 0xA435). forbidden_text lists the serials and the position as decimal\n\
         degrees and as seconds; forbidden_keys are key fragments no output may contain.",
    );
    toml.str("planted_file", PLANTED_FILE);
    toml.str("planted_body_serial_number", BODY_SERIAL);
    toml.str("planted_lens_serial_number", LENS_SERIAL);
    toml.str("planted_gps_latitude", "12/1 34/1 56789/1000 N");
    toml.str("planted_gps_longitude", "98/1 7/1 6543/1000 E");
    toml.strs(
        "forbidden_text",
        &["ZQX", "12.5824", "56.789", "98.1184", "6.543"],
    );
    toml.strs(
        "forbidden_keys",
        &["gps", "latitude", "longitude", "serial"],
    );
    for (i, frame) in frames.iter().enumerate() {
        toml.frame(i, frame);
    }
    fs::write(dir.join("truth.toml"), toml.finish())?;
    Ok(frames.len() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The index order worked out by hand from the times written above: local time read as UTC,
    /// nulls last. IMG_0006 (11:00 at +09:00, 02:00 UTC) would come first if the offset were
    /// applied; IMG_0002 (.050) comes before IMG_0001 (.340) in the same second.
    #[test]
    fn index_order_matches_the_hand_worked_order() {
        let mut frames: Vec<FrameTruth> = specs()
            .into_iter()
            .map(|spec| FrameTruth {
                files: vec![FileTruth {
                    path: spec.file.to_string(),
                    format: "jpeg",
                    role: "primary",
                    file_id: String::new(),
                    size_bytes: 0,
                    layout: String::new(),
                    candidates: Vec::new(),
                    ignored: Vec::new(),
                }],
                expected: spec.expected,
                preview_stored: (spec.width, spec.height),
                preview_source: String::new(),
                tags: None,
                notes: Vec::new(),
            })
            .collect();
        truth::sort_frames(&mut frames);
        let order: Vec<&str> = frames.iter().map(|f| f.files[0].path.as_str()).collect();
        assert_eq!(
            order,
            vec![
                "IMG_0007.jpg",
                "IMG_0002.jpg",
                "IMG_0001.jpg",
                "IMG_0003.jpg",
                "IMG_0004.jpg",
                "IMG_0005.jpg",
                "IMG_0006.jpg",
                "IMG_0008.jpg",
            ]
        );
    }

    #[test]
    fn expected_values_follow_the_tags() {
        for spec in specs() {
            let e = &spec.expected;
            let from_tags = Expected::from_clean_tags(&spec.exif);
            // Rationals divided out, zero denominators null.
            assert_eq!(e.shutter_s, from_tags.shutter_s, "{}", spec.file);
            assert_eq!(e.aperture, from_tags.aperture, "{}", spec.file);
            assert_eq!(e.focal_mm, from_tags.focal_mm, "{}", spec.file);
            assert_eq!(e.orientation, from_tags.orientation, "{}", spec.file);
            assert_eq!(e.iso, from_tags.iso, "{}", spec.file);
        }
    }

    #[test]
    fn marker_covers_the_top_left_quarter() {
        let img = marked(640, 480, [1, 2, 3]);
        assert_eq!(img.get_pixel(0, 0).0, MARKER_RGB);
        assert_eq!(img.get_pixel(159, 119).0, MARKER_RGB);
        assert_eq!(img.get_pixel(160, 119).0, [1, 2, 3]);
        assert_eq!(img.get_pixel(159, 120).0, [1, 2, 3]);
    }
}
