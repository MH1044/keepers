//! The `export/` set (module 07): nine frames whose sidecars, merges and embedded-only formats
//! are known by construction.
//!
//! Every frame is a distinct scene at 768 × 512: the base scene drawn [`bursts::MARGIN`] px larger
//! in each direction, a window of it shifted by 0 to 4 px, plus seeded noise of at most ±3
//! levels, as [`bursts::distinct_frames`] builds them, but from the set's own stream
//! `set_seed(seed, "export")`. Capture times are 60 s apart from 11:00:00.000 in file order, so a
//! frame's index is its file number minus one.
//!
//! - `IMG_0001.CR3` + `IMG_0001.JPG`: a RAW + JPEG pair (the CR3 is the primary).
//! - `IMG_0002.CR3` with `IMG_0002.xmp` as Lightroom Classic writes it: a `crs:` develop block,
//!   `dc:subject` keywords, an XML comment and `xmp:Rating="3"` as an attribute.
//! - `IMG_0003.CR3` with `IMG_0003.xmp` holding `<xmp:Rating>2</xmp:Rating>` as an element.
//! - `IMG_0004.CR3` with `IMG_0004.xmp` that has no `xmp` namespace at all (only `crs:`
//!   attributes).
//! - `IMG_0005.CR3` with `IMG_0005.CR3.xmp`, darktable's naming, whose Description is
//!   self-closing with `xmp:Rating="1"` and `darktable:` attributes.
//! - `IMG_0006.CR3` with `IMG_0006.xmp` holding `xmp:Rating="2"` and `xmp:Label="Blue"`.
//! - `IMG_0007.CR3` with `IMG_0007.xmp` whose `<x:xmpmeta` has no closing tag (not well-formed).
//! - `IMG_0008.DNG` and `IMG_0009.JPG`: formats Lightroom Classic reads only from inside the file.
//!
//! Each CR3 holds the frame as its full-size JPEG (768 × 512, the largest preview) with a
//! 320 × 213 PRVW and a 160 × 120 THMB cut from its top-left corner; the DNG holds it as its
//! SubIFD preview with a 160 × 120 IFD0 thumbnail; the pair's JPEG and the lone JPEG are the frame
//! itself with EXIF. The planted sidecars are UTF-8 without a BOM, LF line endings, a final
//! newline, written byte for byte from the constants below.

use std::fs;
use std::io;
use std::path::Path;

use image::RgbImage;
use sha2::{Digest, Sha256};

use crate::bursts;
use crate::containers::{self, Built, Jpeg, PREVIEW_QUALITY};
use crate::exif_writer::Exif;
use crate::scene::{self, Rng};
use crate::tiff_writer::Order;
use crate::truth::{self, Candidate, Expected, FileTruth, FrameTruth, Toml};
use crate::{JPEG_QUALITY, encode_jpeg};

/// The set's folder name and the name its random stream is derived from.
pub const SET: &str = "export";

/// Frame width (the largest preview of every frame).
pub const WIDTH: u32 = 768;
/// Frame height.
pub const HEIGHT: u32 = 512;
/// Number of frames.
pub const FRAMES: usize = 9;

pub const MAKE: &str = "Keepers Fixtures";
pub const MODEL: &str = "Generator 1";
pub const OFFSET: &str = "+01:00";

/// The capture date as `DateTimeOriginal` writes it.
const EXIF_DATE: &str = "2026:06:13";
/// The capture date as the scan prints it.
const ISO_DATE: &str = "2026-06-13";
/// The first frame is taken at 11:00:00.000 local time.
const START_S: u32 = 11 * 3_600;
/// Seconds between two frames.
pub const STEP_S: u32 = 60;

/// The PRVW and THMB cut from each frame's top-left corner.
const PRVW: (u32, u32) = (320, 213);
const THMB: (u32, u32) = (160, 120);

/// A frame's files: its primary and, for the pair, its companion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `.CR3` with a `.JPG` companion.
    Cr3Pair,
    /// `.CR3` alone.
    Cr3,
    /// `.DNG` alone.
    Dng,
    /// `.JPG` alone.
    Jpeg,
}

/// The kind of each frame, by index.
pub const KINDS: [Kind; FRAMES] = [
    Kind::Cr3Pair,
    Kind::Cr3,
    Kind::Cr3,
    Kind::Cr3,
    Kind::Cr3,
    Kind::Cr3,
    Kind::Cr3,
    Kind::Dng,
    Kind::Jpeg,
];

/// `IMG_0002.xmp`: as Lightroom Classic writes a sidecar, with one-space indentation, no XML
/// declaration, a develop block in `crs:` attributes and elements, keywords in `dc:subject`, and
/// an XML comment. `xmp:Rating="3"` is an attribute of the Description.
pub const SIDECAR_LIGHTROOM: &str = concat!(
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core 7.0-c000 1.000000, 0000/00/00-00:00:00        \">\n",
    " <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "  <rdf:Description rdf:about=\"\"\n",
    "    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
    "    xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\"\n",
    "    xmlns:exif=\"http://ns.adobe.com/exif/1.0/\"\n",
    "    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n",
    "    xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"\n",
    "   xmp:CreatorTool=\"Lightroom Classic\"\n",
    "   xmp:ModifyDate=\"2026-06-13T12:30:00+01:00\"\n",
    "   xmp:Rating=\"3\"\n",
    "   tiff:Make=\"Keepers Fixtures\"\n",
    "   tiff:Model=\"Generator 1\"\n",
    "   exif:DateTimeOriginal=\"2026-06-13T11:01:00.000+01:00\"\n",
    "   crs:Version=\"17.0\"\n",
    "   crs:ProcessVersion=\"11.0\"\n",
    "   crs:WhiteBalance=\"As Shot\"\n",
    "   crs:Exposure2012=\"+0.35\"\n",
    "   crs:Contrast2012=\"+12\"\n",
    "   crs:Highlights2012=\"-40\"\n",
    "   crs:Shadows2012=\"+25\"\n",
    "   crs:HasSettings=\"True\">\n",
    "   <!-- Develop settings and keywords as Lightroom Classic writes them. -->\n",
    "   <dc:subject>\n",
    "    <rdf:Bag>\n",
    "     <rdf:li>wedding</rdf:li>\n",
    "     <rdf:li>ceremony</rdf:li>\n",
    "    </rdf:Bag>\n",
    "   </dc:subject>\n",
    "   <crs:ToneCurvePV2012>\n",
    "    <rdf:Seq>\n",
    "     <rdf:li>0, 0</rdf:li>\n",
    "     <rdf:li>255, 255</rdf:li>\n",
    "    </rdf:Seq>\n",
    "   </crs:ToneCurvePV2012>\n",
    "  </rdf:Description>\n",
    " </rdf:RDF>\n",
    "</x:xmpmeta>\n",
);

/// `IMG_0003.xmp`: the rating as an element with text content, `<xmp:Rating>2</xmp:Rating>`.
pub const SIDECAR_ELEMENT: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n",
    "  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "    <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n",
    "      <xmp:Rating>2</xmp:Rating>\n",
    "      <xmp:CreatorTool>Element Writer 1.0</xmp:CreatorTool>\n",
    "    </rdf:Description>\n",
    "  </rdf:RDF>\n",
    "</x:xmpmeta>\n",
);

/// `IMG_0004.xmp`: no `xmp` namespace anywhere, only `crs:` attributes on a Description that
/// is closed by its own end tag.
pub const SIDECAR_NO_XMP_NAMESPACE: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n",
    "  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "    <rdf:Description rdf:about=\"\"\n",
    "        xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"\n",
    "        crs:Version=\"17.0\"\n",
    "        crs:Exposure2012=\"-0.50\"\n",
    "        crs:Contrast2012=\"+10\">\n",
    "    </rdf:Description>\n",
    "  </rdf:RDF>\n",
    "</x:xmpmeta>\n",
);

/// `IMG_0005.CR3.xmp`: darktable's sidecar name; a self-closing Description with
/// `xmp:Rating="1"` and `darktable:` attributes, the `darktable` namespace declared on it.
pub const SIDECAR_DARKTABLE: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"XMP Core 4.4.0\">\n",
    " <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "  <rdf:Description rdf:about=\"\"\n",
    "    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
    "    xmlns:xmpMM=\"http://ns.adobe.com/xap/1.0/mm/\"\n",
    "    xmlns:darktable=\"http://darktable.sf.net/\"\n",
    "   xmp:Rating=\"1\"\n",
    "   xmpMM:DerivedFrom=\"IMG_0005.CR3\"\n",
    "   darktable:xmp_version=\"5\"\n",
    "   darktable:raw_params=\"0\"\n",
    "   darktable:auto_presets_applied=\"1\"\n",
    "   darktable:history_end=\"0\"/>\n",
    " </rdf:RDF>\n",
    "</x:xmpmeta>\n",
);

/// `IMG_0006.xmp`: a rating of 2 and the Blue label, as attributes of a self-closing
/// Description.
pub const SIDECAR_LABELLED: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Photo Tool 2.1\">\n",
    "  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "    <rdf:Description rdf:about=\"\"\n",
    "        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
    "        xmp:Rating=\"2\"\n",
    "        xmp:Label=\"Blue\"/>\n",
    "  </rdf:RDF>\n",
    "</x:xmpmeta>\n",
);

/// `IMG_0007.xmp`: `<x:xmpmeta` is never closed, so the file is not well-formed.
pub const SIDECAR_BROKEN: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n",
    "  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "    <rdf:Description rdf:about=\"\"\n",
    "        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n",
    "        xmp:Rating=\"4\"/>\n",
    "  </rdf:RDF>\n",
);

/// One planted sidecar: its file name, the frame it belongs to, what it is and its bytes.
#[derive(Clone, Copy, Debug)]
pub struct Planted {
    pub file: &'static str,
    pub frame: u32,
    pub form: &'static str,
    pub well_formed: bool,
    /// The `xmp:Rating` it carries, if any.
    pub rating: Option<i8>,
    /// The `xmp:Label` it carries, if any.
    pub label: Option<&'static str>,
    pub text: &'static str,
}

/// Every planted sidecar, in file name order.
pub const PLANTED: [Planted; 6] = [
    Planted {
        file: "IMG_0002.xmp",
        frame: 1,
        form: "Lightroom Classic style: crs develop block, dc:subject keywords, an XML comment, xmp:Rating=\"3\" as an attribute",
        well_formed: true,
        rating: Some(3),
        label: None,
        text: SIDECAR_LIGHTROOM,
    },
    Planted {
        file: "IMG_0003.xmp",
        frame: 2,
        form: "xmp:Rating 2 as an element with text content",
        well_formed: true,
        rating: Some(2),
        label: None,
        text: SIDECAR_ELEMENT,
    },
    Planted {
        file: "IMG_0004.xmp",
        frame: 3,
        form: "no xmp namespace at all, only crs: attributes",
        well_formed: true,
        rating: None,
        label: None,
        text: SIDECAR_NO_XMP_NAMESPACE,
    },
    Planted {
        file: "IMG_0005.CR3.xmp",
        frame: 4,
        form: "darktable style: self-closing Description with xmp:Rating=\"1\" and darktable: attributes",
        well_formed: true,
        rating: Some(1),
        label: None,
        text: SIDECAR_DARKTABLE,
    },
    Planted {
        file: "IMG_0006.xmp",
        frame: 5,
        form: "xmp:Rating=\"2\" and xmp:Label=\"Blue\" as attributes",
        well_formed: true,
        rating: Some(2),
        label: Some("Blue"),
        text: SIDECAR_LABELLED,
    },
    Planted {
        file: "IMG_0007.xmp",
        frame: 6,
        form: "x:xmpmeta without its closing tag: not well-formed",
        well_formed: false,
        rating: Some(4),
        label: None,
        text: SIDECAR_BROKEN,
    },
];

/// The primary's file name of the frame at `index` (0-based).
pub fn primary_name(index: usize) -> String {
    let ext = match KINDS[index] {
        Kind::Cr3Pair | Kind::Cr3 => "CR3",
        Kind::Dng => "DNG",
        Kind::Jpeg => "JPG",
    };
    format!("IMG_{:04}.{ext}", index + 1)
}

/// Hours, minutes and seconds of the frame at `index`.
fn clock(index: usize) -> (u32, u32, u32) {
    let t = START_S + STEP_S * index as u32;
    (t / 3_600, t / 60 % 60, t % 60)
}

/// `DateTimeOriginal` of the frame at `index`, `2026:06:13 HH:MM:SS`.
pub fn date_time_original(index: usize) -> String {
    let (h, m, s) = clock(index);
    format!("{EXIF_DATE} {h:02}:{m:02}:{s:02}")
}

/// The capture time the scan reports for the frame at `index`, `2026-06-13THH:MM:SS.000`.
pub fn capture_time(index: usize) -> String {
    let (h, m, s) = clock(index);
    format!("{ISO_DATE}T{h:02}:{m:02}:{s:02}.000")
}

fn exif_of(index: usize) -> Exif {
    Exif {
        make: Some(MAKE.to_string()),
        model: Some(MODEL.to_string()),
        orientation: Some(1),
        date_time_original: Some(date_time_original(index)),
        sub_sec_time_original: Some("000".to_string()),
        offset_time_original: Some(OFFSET.to_string()),
        ..Exif::default()
    }
}

/// The nine frames in memory, each a distinct scene drawn from the set's stream (then that
/// stream goes on to the containers' filler).
pub fn frame_images(rng: &mut Rng) -> Vec<RgbImage> {
    (0..FRAMES)
        .map(|_| {
            let scene = bursts::draw_scene(WIDTH, HEIGHT, rng);
            let shift = bursts::draw_shift(rng);
            bursts::shifted_copy(&scene, WIDTH, HEIGHT, shift, rng)
        })
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn jpeg_truth(path: &str, jpeg: &Jpeg, role: &'static str) -> FileTruth {
    FileTruth {
        path: path.to_string(),
        format: "jpeg",
        role,
        file_id: truth::file_id(&jpeg.bytes),
        size_bytes: jpeg.bytes.len() as u64,
        layout: "JPEG (T.81) with an EXIF APP1 segment, the file itself is the preview".to_string(),
        candidates: vec![Candidate {
            source: "jpeg:file".to_string(),
            offset: 0,
            length: jpeg.bytes.len() as u64,
            width: jpeg.width,
            height: jpeg.height,
        }],
        ignored: Vec::new(),
    }
}

fn raw_truth(path: &str, format: &'static str, role: &'static str, built: &Built) -> FileTruth {
    FileTruth {
        path: path.to_string(),
        format,
        role,
        file_id: truth::file_id(&built.bytes),
        size_bytes: built.bytes.len() as u64,
        layout: built.layout.clone(),
        candidates: built.candidates.clone(),
        ignored: built.ignored.clone(),
    }
}

/// Writes the nine frames, the six planted sidecars and `truth.toml`; returns the number of
/// files written.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir)?;
    let mut rng = Rng::new(scene::set_seed(seed, SET));
    let images = frame_images(&mut rng);
    let mut written = 0;
    let mut put = |name: &str, bytes: &[u8]| -> io::Result<()> {
        fs::write(dir.join(name), bytes)?;
        written += 1;
        Ok(())
    };

    let mut frames = Vec::new();
    for (index, img) in images.iter().enumerate() {
        let exif = exif_of(index);
        let primary = primary_name(index);
        let full = containers::encode(img, PREVIEW_QUALITY);
        let prvw = containers::encode(
            &containers::crop(img, 0, 0, PRVW.0, PRVW.1),
            PREVIEW_QUALITY,
        );
        let thmb = containers::encode(
            &containers::crop(img, 0, 0, THMB.0, THMB.1),
            PREVIEW_QUALITY,
        );
        let mut files = Vec::new();
        let (preview_source, notes) = match KINDS[index] {
            Kind::Cr3Pair | Kind::Cr3 => {
                let cr3 = containers::cr3(&exif, &full, &prvw, &thmb, &mut rng).built;
                put(&primary, &cr3.bytes)?;
                files.push(raw_truth(&primary, "cr3", "primary", &cr3));
                let mut notes = Vec::new();
                if KINDS[index] == Kind::Cr3Pair {
                    let companion_name = format!("IMG_{:04}.JPG", index + 1);
                    let jpeg = Jpeg {
                        bytes: encode_jpeg(img)?,
                        width: WIDTH,
                        height: HEIGHT,
                    };
                    let companion = containers::with_exif(&jpeg, &exif, Order::Little, None);
                    put(&companion_name, &companion.bytes)?;
                    files.push(jpeg_truth(&companion_name, &companion, "companion"));
                    notes.push(
                        "preview_rule = \"tie at 768 x 512 between the CR3 and its companion: \
                         the primary wins\""
                            .to_string(),
                    );
                }
                ("cr3:mdat-track1", notes)
            }
            Kind::Dng => {
                let dng = containers::dng(&exif, &full, &thmb, &mut rng);
                put(&primary, &dng.bytes)?;
                files.push(raw_truth(&primary, "dng", "primary", &dng));
                ("dng:subifd-strip", Vec::new())
            }
            Kind::Jpeg => {
                let jpeg = Jpeg {
                    bytes: encode_jpeg(img)?,
                    width: WIDTH,
                    height: HEIGHT,
                };
                let lone = containers::with_exif(&jpeg, &exif, Order::Little, None);
                put(&primary, &lone.bytes)?;
                files.push(jpeg_truth(&primary, &lone, "primary"));
                ("jpeg:file", Vec::new())
            }
        };
        frames.push(FrameTruth {
            files,
            expected: Expected {
                capture_time: Some(capture_time(index)),
                ..Expected::from_clean_tags(&exif)
            },
            preview_stored: (WIDTH, HEIGHT),
            preview_source: preview_source.to_string(),
            tags: Some(exif),
            notes,
        });
    }
    for planted in &PLANTED {
        put(planted.file, planted.text.as_bytes())?;
    }

    let ids: Vec<String> = frames.iter().map(|f| f.frame_id().to_string()).collect();
    let mut toml = Toml::new(
        "Facts the export set was built from. Expected results come from these, never from\n\
         running Keepers. Nine distinct scenes at 768 x 512 drawn from the stream\n\
         set_seed(seed, \"export\"), one per frame, capture times 60 s apart from 11:00:00.000\n\
         in file order, so a frame's index is its file number minus one. Files of a frame are\n\
         listed primary first. Each [[sidecar]] is a planted sidecar, written byte for byte\n\
         (UTF-8, no BOM, LF line endings, a final newline) from the constants of\n\
         crates/keepers-fixtures/src/export_set.rs; size_bytes and sha256 are of its bytes.",
    );
    toml.int("schema", 1);
    toml.str("set", SET);
    toml.int("seed", seed as i64);
    toml.int("width", i64::from(WIDTH));
    toml.int("height", i64::from(HEIGHT));
    toml.int("jpeg_quality", i64::from(JPEG_QUALITY));
    toml.int("preview_quality", i64::from(PREVIEW_QUALITY));
    toml.int("frame_count", frames.len() as i64);
    toml.str("shoot_id", &truth::shoot_id(&ids));
    toml.strs(
        "frame_ids",
        &ids.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    toml.int("supported_files", (written - PLANTED.len()) as i64);
    for (i, frame) in frames.iter().enumerate() {
        toml.frame(i, frame);
    }
    for planted in &PLANTED {
        toml.table("[[sidecar]]");
        toml.str("file", planted.file);
        toml.int("frame", i64::from(planted.frame));
        toml.str("form", planted.form);
        toml.raw(&format!("well_formed = {}", planted.well_formed));
        if let Some(rating) = planted.rating {
            toml.int("rating", i64::from(rating));
        }
        toml.opt_str("label", planted.label);
        toml.int("size_bytes", planted.text.len() as i64);
        toml.str("sha256", &sha256_hex(planted.text.as_bytes()));
    }
    fs::write(dir.join("truth.toml"), toml.finish())?;
    Ok(written + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_distinct_scenes_of_the_set_size() {
        let mut rng = Rng::new(scene::set_seed(1, SET));
        let images = frame_images(&mut rng);
        assert_eq!(images.len(), FRAMES);
        for img in &images {
            assert_eq!((img.width(), img.height()), (WIDTH, HEIGHT));
        }
        for i in 0..FRAMES {
            for j in i + 1..FRAMES {
                // Distinct draws of the base scene differ over most of the frame.
                let differing = images[i]
                    .pixels()
                    .zip(images[j].pixels())
                    .filter(|(a, b)| a.0.iter().zip(b.0.iter()).any(|(x, y)| x.abs_diff(*y) > 16))
                    .count();
                assert!(
                    differing > (WIDTH * HEIGHT / 4) as usize,
                    "frames {i} and {j} differ in only {differing} pixels"
                );
            }
        }
    }

    #[test]
    fn capture_times_are_60_s_apart_in_file_order() {
        assert_eq!(date_time_original(0), "2026:06:13 11:00:00");
        assert_eq!(date_time_original(1), "2026:06:13 11:01:00");
        assert_eq!(date_time_original(8), "2026:06:13 11:08:00");
        assert_eq!(capture_time(8), "2026-06-13T11:08:00.000");
        assert_eq!(primary_name(0), "IMG_0001.CR3");
        assert_eq!(primary_name(7), "IMG_0008.DNG");
        assert_eq!(primary_name(8), "IMG_0009.JPG");
    }

    #[test]
    fn planted_sidecars_are_utf8_lf_without_bom_and_end_with_a_newline() {
        for planted in &PLANTED {
            let text = planted.text;
            assert!(!text.starts_with('\u{FEFF}'), "{}", planted.file);
            assert!(!text.contains('\r'), "{}", planted.file);
            assert!(text.ends_with('\n'), "{}", planted.file);
            assert!(text.is_ascii(), "{}", planted.file);
        }
    }

    #[test]
    fn planted_sidecars_have_the_forms_their_names_say() {
        let count = |text: &str, needle: &str| text.matches(needle).count();
        // Lightroom Classic style: the rating once, as an attribute, among crs:, dc: and a comment.
        let lr = SIDECAR_LIGHTROOM;
        assert_eq!(count(lr, "xmp:Rating=\"3\""), 1);
        assert_eq!(count(lr, "Rating"), 1);
        assert_eq!(count(lr, "Label"), 0);
        assert!(lr.contains("<!--") && lr.contains("-->"));
        assert!(lr.contains("<dc:subject>") && lr.contains("crs:Exposure2012="));
        assert!(!lr.starts_with("<?xml"));
        // The element form.
        assert_eq!(count(SIDECAR_ELEMENT, "<xmp:Rating>2</xmp:Rating>"), 1);
        assert_eq!(count(SIDECAR_ELEMENT, "Rating"), 2);
        // No xmp namespace, no prefix xmp.
        assert!(!SIDECAR_NO_XMP_NAMESPACE.contains("http://ns.adobe.com/xap/1.0/"));
        assert!(!SIDECAR_NO_XMP_NAMESPACE.contains("xmp:"));
        assert!(SIDECAR_NO_XMP_NAMESPACE.contains("crs:Contrast2012=\"+10\">\n"));
        // darktable: a self-closing Description, rating 1, the namespace declared.
        let dt = SIDECAR_DARKTABLE;
        assert!(dt.contains("darktable:history_end=\"0\"/>\n"));
        assert!(dt.contains("xmlns:darktable=\"http://darktable.sf.net/\""));
        assert_eq!(count(dt, "xmp:Rating=\"1\""), 1);
        assert_eq!(count(dt, "</rdf:Description>"), 0);
        assert_eq!(count(dt, "colorlabels"), 0);
        // Rating 2 and Blue.
        assert_eq!(count(SIDECAR_LABELLED, "xmp:Rating=\"2\""), 1);
        assert_eq!(count(SIDECAR_LABELLED, "xmp:Label=\"Blue\""), 1);
        // The broken one opens x:xmpmeta and never closes it; every other sidecar closes it.
        assert!(SIDECAR_BROKEN.contains("<x:xmpmeta"));
        assert!(!SIDECAR_BROKEN.contains("</x:xmpmeta>"));
        for planted in PLANTED.iter().filter(|p| p.well_formed) {
            assert!(planted.text.ends_with("</x:xmpmeta>\n"), "{}", planted.file);
            assert_eq!(count(planted.text, "<x:xmpmeta"), 1, "{}", planted.file);
        }
    }

    #[test]
    fn writes_every_file_and_records_each_sidecar_hash() {
        let tmp = std::env::temp_dir().join(format!("keepers-export-set-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let written = write(&tmp, 1).unwrap();
        // Ten frame files (the pair has two), six sidecars, truth.toml.
        assert_eq!(written, 17);
        let mut names: Vec<String> = fs::read_dir(&tmp)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "IMG_0001.CR3",
                "IMG_0001.JPG",
                "IMG_0002.CR3",
                "IMG_0002.xmp",
                "IMG_0003.CR3",
                "IMG_0003.xmp",
                "IMG_0004.CR3",
                "IMG_0004.xmp",
                "IMG_0005.CR3",
                "IMG_0005.CR3.xmp",
                "IMG_0006.CR3",
                "IMG_0006.xmp",
                "IMG_0007.CR3",
                "IMG_0007.xmp",
                "IMG_0008.DNG",
                "IMG_0009.JPG",
                "truth.toml",
            ]
        );
        let truth = fs::read_to_string(tmp.join("truth.toml")).unwrap();
        for planted in &PLANTED {
            let bytes = fs::read(tmp.join(planted.file)).unwrap();
            assert_eq!(bytes, planted.text.as_bytes(), "{}", planted.file);
            // SHA-256 of "abc" is FIPS 180-4 example B.1, so the helper is the standard one.
            assert!(truth.contains(&format!("sha256 = \"{}\"", sha256_hex(&bytes))));
        }
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
