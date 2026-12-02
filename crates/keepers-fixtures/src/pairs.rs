//! The `pairs/` set: RAW+JPEG pairing and duplicate handling.
//!
//! - `IMG_0001.dng` + `IMG_0001.jpg`: one frame, the DNG primary. Both hold a 1536 × 1024 JPEG,
//!   so the tie goes to the primary (`dng:subifd-strip`). The companion's EXIF (an earlier time, a
//!   lens) must not be used: a frame's EXIF comes from its primary.
//! - `IMG_0002.jpg`: a lone JPEG; `IMG_0002_copy.jpg`, a byte-identical copy whose path sorts
//!   after it, gives `duplicate_file` naming the original.
//! - `IMG_0003.CR2` + `img_0003.jpg`: one frame by case-insensitive stem; the companion's
//!   1536 × 1024 JPEG is larger than anything in the CR2, so it is the preview (`jpeg:file`).
//! - `IMG_0004.arw`, `IMG_0004.nef` and `IMG_0004.jpg`: two RAWs share a stem, so all three are
//!   frames of their own.
//! - `other/IMG_0001.jpg`: same stem as `IMG_0001.dng` in another folder, a frame of its own.

use std::fs;
use std::io;
use std::path::Path;

use crate::containers::{self, Built, Jpeg, PREVIEW_QUALITY};
use crate::exif_writer::Exif;
use crate::scene::{self, Rng};
use crate::tiff_writer::Order;
use crate::truth::{self, Candidate, ErrorTruth, Expected, FileTruth, FrameTruth, Toml};

fn exif(model: &str, time: Option<&str>) -> Exif {
    Exif {
        make: Some("Keepers Fixtures".to_string()),
        model: Some(model.to_string()),
        orientation: Some(1),
        date_time_original: time.map(|t| format!("2019:07:20 {t}")),
        ..Exif::default()
    }
}

fn jpeg_file(path: &str, jpeg: &Jpeg, role: &'static str) -> FileTruth {
    FileTruth {
        path: path.to_string(),
        format: "jpeg",
        role,
        file_id: truth::file_id(&jpeg.bytes),
        size_bytes: jpeg.bytes.len() as u64,
        layout: "JPEG (T.81), the file itself is the preview".to_string(),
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

fn raw_file(path: &str, format: &'static str, role: &'static str, built: &Built) -> FileTruth {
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

fn expected(exif: Option<&Exif>, capture_time: Option<&str>) -> Expected {
    let mut e = exif.map(Expected::from_clean_tags).unwrap_or(Expected {
        orientation: 1,
        ..Expected::default()
    });
    e.capture_time = capture_time.map(str::to_string);
    e
}

/// Writes the `pairs/` set and its `truth.toml`; returns the number of files written.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir.join("other"))?;
    let mut rng = Rng::new(scene::set_seed(seed, "pairs"));
    let base = scene::base_scene(1536, 1024, &mut rng);
    let full = |i: u32, rng: &mut Rng| {
        containers::encode(&containers::stamped(&base, i, rng), PREVIEW_QUALITY)
    };
    let part = |x: u32, y: u32, w: u32, h: u32| {
        containers::encode(&containers::crop(&base, x, y, w, h), PREVIEW_QUALITY)
    };
    let mut written = 0;
    let mut put = |name: &str, bytes: &[u8]| -> io::Result<()> {
        fs::write(dir.join(name), bytes)?;
        written += 1;
        Ok(())
    };
    let mut frames = Vec::new();

    // IMG_0001: DNG + JPEG, a tie at 1536 x 1024 won by the primary.
    let dng_exif = Exif {
        iso: Some(100),
        ..exif("Synthetic DNG", Some("14:00:00"))
    };
    let dng = containers::dng(
        &dng_exif,
        &full(0, &mut rng),
        &part(0, 0, 160, 120),
        &mut rng,
    );
    put("IMG_0001.dng", &dng.bytes)?;
    let companion_exif = Exif {
        lens_model: Some("Companion Lens 35mm".to_string()),
        iso: Some(800),
        ..exif("Synthetic DNG", Some("12:00:00"))
    };
    let companion = containers::with_exif(&full(1, &mut rng), &companion_exif, Order::Little, None);
    put("IMG_0001.jpg", &companion.bytes)?;
    frames.push(FrameTruth {
        files: vec![
            raw_file("IMG_0001.dng", "dng", "primary", &dng),
            jpeg_file("IMG_0001.jpg", &companion, "companion"),
        ],
        expected: expected(Some(&dng_exif), Some("2019-07-20T14:00:00")),
        preview_stored: (1536, 1024),
        preview_source: "dng:subifd-strip".to_string(),
        tags: Some(dng_exif.clone()),
        notes: vec![
            "preview_rule = \"tie at 1536 x 1024 between the DNG and its companion: the \
             primary wins\""
                .to_string(),
            "companion_tag_date_time_original = \"2019:07:20 12:00:00\"".to_string(),
            "companion_tag_lens_model = \"Companion Lens 35mm\"".to_string(),
        ],
    });

    // IMG_0002: a lone JPEG and its byte-identical copy.
    let lone_exif = exif("Synthetic JPEG", Some("14:00:10"));
    let lone = containers::with_exif(&part(256, 200, 1024, 683), &lone_exif, Order::Big, None);
    put("IMG_0002.jpg", &lone.bytes)?;
    put("IMG_0002_copy.jpg", &lone.bytes)?;
    frames.push(FrameTruth {
        files: vec![jpeg_file("IMG_0002.jpg", &lone, "primary")],
        expected: expected(Some(&lone_exif), Some("2019-07-20T14:00:10")),
        preview_stored: (1024, 683),
        preview_source: "jpeg:file".to_string(),
        tags: Some(lone_exif.clone()),
        notes: Vec::new(),
    });

    // IMG_0003: CR2 + JPEG matched case-insensitively; the companion holds the largest JPEG.
    let cr2_exif = exif("Synthetic CR2", Some("13:00:00"));
    let cr2 = containers::cr2(
        &cr2_exif,
        &part(400, 300, 320, 213),
        &part(800, 600, 160, 120),
        &mut rng,
    );
    put("IMG_0003.CR2", &cr2.bytes)?;
    let cr2_companion = full(2, &mut rng);
    put("img_0003.jpg", &cr2_companion.bytes)?;
    frames.push(FrameTruth {
        files: vec![
            raw_file("IMG_0003.CR2", "cr2", "primary", &cr2),
            jpeg_file("img_0003.jpg", &cr2_companion, "companion"),
        ],
        expected: expected(Some(&cr2_exif), Some("2019-07-20T13:00:00")),
        preview_stored: (1536, 1024),
        preview_source: "jpeg:file".to_string(),
        tags: Some(cr2_exif.clone()),
        notes: vec![
            "preview_rule = \"the companion's 1536 x 1024 JPEG is larger than the CR2's \
             320 x 213 and 160 x 120\""
                .to_string(),
        ],
    });

    // IMG_0004: two RAWs and a JPEG with one stem, three frames.
    let arw_exif = exif("Synthetic ARW", None);
    let arw = containers::arw(
        &arw_exif,
        &part(100, 500, 320, 213),
        &part(1200, 100, 160, 120),
        &mut rng,
    );
    put("IMG_0004.arw", &arw.bytes)?;
    frames.push(FrameTruth {
        files: vec![raw_file("IMG_0004.arw", "arw", "primary", &arw)],
        expected: expected(Some(&arw_exif), None),
        preview_stored: (320, 213),
        preview_source: "arw:ifd0-jpeg".to_string(),
        tags: Some(arw_exif.clone()),
        notes: Vec::new(),
    });
    let nef_exif = exif("Synthetic NEF", None);
    let nef = containers::nef(
        &nef_exif,
        &part(700, 700, 320, 213),
        &part(1300, 800, 160, 120),
        &mut rng,
    );
    put("IMG_0004.nef", &nef.bytes)?;
    frames.push(FrameTruth {
        files: vec![raw_file("IMG_0004.nef", "nef", "primary", &nef)],
        expected: expected(Some(&nef_exif), None),
        preview_stored: (320, 213),
        preview_source: "nef:subifd-jpeg".to_string(),
        tags: Some(nef_exif.clone()),
        notes: Vec::new(),
    });
    let shared_stem_jpeg = part(500, 100, 640, 427);
    put("IMG_0004.jpg", &shared_stem_jpeg.bytes)?;
    frames.push(FrameTruth {
        files: vec![jpeg_file("IMG_0004.jpg", &shared_stem_jpeg, "primary")],
        expected: expected(None, None),
        preview_stored: (640, 427),
        preview_source: "jpeg:file".to_string(),
        tags: None,
        notes: vec!["no_exif = true".to_string()],
    });

    // other/IMG_0001.jpg: the same stem as IMG_0001.dng, in another folder.
    let other_exif = exif("Synthetic JPEG", Some("14:00:05"));
    let other = containers::with_exif(&part(10, 10, 800, 533), &other_exif, Order::Little, None);
    put("other/IMG_0001.jpg", &other.bytes)?;
    frames.push(FrameTruth {
        files: vec![jpeg_file("other/IMG_0001.jpg", &other, "primary")],
        expected: expected(Some(&other_exif), Some("2019-07-20T14:00:05")),
        preview_stored: (800, 533),
        preview_source: "jpeg:file".to_string(),
        tags: Some(other_exif.clone()),
        notes: Vec::new(),
    });

    for frame in &frames {
        let best = frame
            .files
            .iter()
            .flat_map(|f| f.candidates.iter())
            .map(|c| (c.width, c.height))
            .max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
            .expect("every frame has a candidate");
        assert_eq!(best, frame.preview_stored, "{}", frame.files[0].path);
    }

    truth::sort_frames(&mut frames);
    let ids: Vec<String> = frames.iter().map(|f| f.frame_id().to_string()).collect();
    let mut toml = Toml::new(
        "Facts the pairs set was built from. Expected results come from these, never from\n\
         running Keepers. Files of a frame are listed primary first. A missing key means null.",
    );
    toml.int("schema", 1);
    toml.str("set", "pairs");
    toml.int("seed", seed as i64);
    toml.int("frame_count", frames.len() as i64);
    toml.str("shoot_id", &truth::shoot_id(&ids));
    toml.int("supported_files", written as i64);
    for (i, frame) in frames.iter().enumerate() {
        toml.frame(i, frame);
    }
    toml.error(&ErrorTruth {
        path: "IMG_0002_copy.jpg".to_string(),
        code: "duplicate_file",
        message: "IMG_0002_copy.jpg: identical to IMG_0002.jpg; skipped.".to_string(),
        how: "a byte-identical copy of IMG_0002.jpg (same file_id); its path sorts after the \
              original's, so the original is kept"
            .to_string(),
    });
    fs::write(dir.join("truth.toml"), toml.finish())?;
    Ok(written + 1)
}
