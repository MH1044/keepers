//! The `containers/` set: one synthetic file per RAW family, each with a 160 × 120 and a
//! 1536 × 1024 JPEG preview in the locations of the module 01 preview table, and `broken/`
//! copies that must give per-file errors. The builders are shared with the `pairs/` set.
//!
//! Only structures are synthetic: every JPEG is a real one from the `image` encoder, and the raw
//! data blocks are filler. References (documentation only):
//! - TIFF 6.0 (Adobe, 1992) for IFDs; TIFF/EP and DNG 1.7 (Adobe, 2023) for SubIFDs (0x014A),
//!   NewSubfileType (0x00FE), Compression 7 and PhotometricInterpretation (2 RGB, 6 YCbCr,
//!   32803 CFA, 34892 LinearRaw), DNGVersion (0xC612) and UniqueCameraModel (0xC614).
//! - EXIF 2.32 (CIPA DC-008-2019) for the Exif IFD, MakerNote (0x927C) and the IFD1 thumbnail.
//! - CR2: the 16-byte header (`II*\0`, IFD0 offset, `CR`, version 2.0, raw IFD offset) and the
//!   four IFDs (IFD0 old-style JPEG strip, IFD1 thumbnail, IFD2 small RGB, IFD3 raw) from
//!   L. Clévy's public description of the CR2 format.
//! - CR3: ISO/IEC 14496-12 for boxes (`u32 size ‖ fourcc`, size 1 with a `u64` size, full boxes,
//!   `stsz`, `stco`, `co64`) and the canon_cr3 README by L. Clévy for the Canon `uuid` boxes
//!   (85c0b687-820f-11e0-8111-f4ce462b6a48 with CNCV, CMT1, CMT2, THMB;
//!   eaf42b5e-1c98-4b88-b9fb-b7dc406e4d16 with PRVW) and the THMB and PRVW field offsets.
//! - NEF, ARW, ORF, RW2 and RAF: ExifTool's tag-name documentation (Nikon, Sony, Olympus
//!   CameraSettings 0x2020 with PreviewImageValid/Start/Length 0x0100 to 0x0102, PanasonicRaw
//!   JpgFromRaw 0x002E, FujiFilm RAF header) and the module 01 specification's container details.

use std::fs;
use std::io;
use std::path::Path;

use image::imageops;
use image::{Rgb, RgbImage};

use crate::exif_writer::{self, Exif};
use crate::scene::{self, Rng};
use crate::tiff_writer::{Entry, Order, TiffWriter};
use crate::truth::{self, Candidate, ErrorTruth, Expected, FileTruth, FrameTruth, Ignored, Toml};

pub const PREVIEW_QUALITY: u8 = 90;

const TAG_NEW_SUBFILE_TYPE: u16 = 0x00FE;
const TAG_IMAGE_WIDTH: u16 = 0x0100;
const TAG_IMAGE_LENGTH: u16 = 0x0101;
const TAG_BITS_PER_SAMPLE: u16 = 0x0102;
const TAG_COMPRESSION: u16 = 0x0103;
const TAG_PHOTOMETRIC: u16 = 0x0106;
const TAG_STRIP_OFFSETS: u16 = 0x0111;
const TAG_SAMPLES_PER_PIXEL: u16 = 0x0115;
const TAG_ROWS_PER_STRIP: u16 = 0x0116;
const TAG_STRIP_BYTE_COUNTS: u16 = 0x0117;
const TAG_SUB_IFDS: u16 = 0x014A;
const TAG_JPEG_INTERCHANGE_FORMAT: u16 = 0x0201;
const TAG_JPEG_INTERCHANGE_FORMAT_LENGTH: u16 = 0x0202;
const TAG_MAKER_NOTE: u16 = 0x927C;
const TAG_DNG_VERSION: u16 = 0xC612;
const TAG_UNIQUE_CAMERA_MODEL: u16 = 0xC614;

const PHOTOMETRIC_RGB: u16 = 2;
const PHOTOMETRIC_YCBCR: u16 = 6;
const PHOTOMETRIC_CFA: u16 = 32_803;
const PHOTOMETRIC_LINEAR_RAW: u16 = 34_892;

/// The Canon `uuid` box inside `moov` (CMT1, CMT2, THMB).
const CANON_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
/// The top-level `uuid` box holding PRVW.
const PREVIEW_UUID: [u8; 16] = [
    0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16,
];

/// An encoded JPEG and its size as its SOF records it.
#[derive(Clone)]
pub struct Jpeg {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Jpeg {
    pub fn len_u32(&self) -> u32 {
        u32::try_from(self.bytes.len()).expect("a fixture JPEG is small")
    }
}

pub fn encode(img: &RgbImage, quality: u8) -> Jpeg {
    let mut buffer = io::Cursor::new(Vec::new());
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, quality);
    encoder
        .encode_image(img)
        .expect("the image encoder writes to memory");
    Jpeg {
        bytes: buffer.into_inner(),
        width: img.width(),
        height: img.height(),
    }
}

/// The JPEG with an EXIF APP1 segment (and optionally an IFD1 thumbnail) after its SOI.
pub fn with_exif(jpeg: &Jpeg, exif: &Exif, order: Order, thumbnail: Option<&Jpeg>) -> Jpeg {
    Jpeg {
        bytes: exif_writer::insert_app1_with(
            &jpeg.bytes,
            exif,
            order,
            thumbnail.map(|t| t.bytes.as_slice()),
        ),
        width: jpeg.width,
        height: jpeg.height,
    }
}

/// A copy of `base` with one solid block whose place and colour depend on `index`, so every
/// file of a set carries different pixels.
pub fn stamped(base: &RgbImage, index: u32, rng: &mut Rng) -> RgbImage {
    let mut img = base.clone();
    let colour = Rgb([
        rng.below(256) as u8,
        rng.below(256) as u8,
        rng.below(256) as u8,
    ]);
    let (bw, bh) = (img.width() / 8, img.height() / 8);
    let x0 = (index % 8) * bw;
    let y0 = ((index / 8) % 8) * bh;
    for y in y0..y0 + bh {
        for x in x0..x0 + bw {
            img.put_pixel(x, y, colour);
        }
    }
    img
}

pub fn crop(base: &RgbImage, x: u32, y: u32, width: u32, height: u32) -> RgbImage {
    imageops::crop_imm(base, x, y, width, height).to_image()
}

/// A JPEG header with no image data: SOI, one SOF segment declaring `width` × `height` with three
/// components, EOI. It passes the candidate checks (starts `FF D8`, has a SOF, fits) but never
/// decodes, so choosing it would show.
pub fn header_only_jpeg(sof: u8, width: u16, height: u16) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8, 0xFF, sof, 0x00, 0x11, 0x08];
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&[0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

/// Filler standing in for raw sensor data; never starts with a JPEG SOI.
pub fn raw_filler(length: usize, rng: &mut Rng) -> Vec<u8> {
    let mut out: Vec<u8> = (0..length).map(|_| rng.below(256) as u8).collect();
    out[0] = 0x00;
    out
}

/// What a builder produced: the file and where its previews are.
pub struct Built {
    pub bytes: Vec<u8>,
    /// Valid candidates in the specification's locations, largest first.
    pub candidates: Vec<Candidate>,
    pub ignored: Vec<Ignored>,
    pub layout: String,
}

fn candidate(source: &str, offset: u32, jpeg: &Jpeg) -> Candidate {
    Candidate {
        source: source.to_string(),
        offset: u64::from(offset),
        length: jpeg.bytes.len() as u64,
        width: jpeg.width,
        height: jpeg.height,
    }
}

fn ignored(note: &str, offset: u32, length: usize) -> Ignored {
    Ignored {
        note: note.to_string(),
        offset: u64::from(offset),
        length: length as u64,
    }
}

/// Largest first by SOF pixel count, the order the parser reports.
fn largest_first(mut candidates: Vec<Candidate>) -> Vec<Candidate> {
    candidates.sort_by_key(|c| std::cmp::Reverse(u64::from(c.width) * u64::from(c.height)));
    candidates
}

/// CR2: little-endian TIFF with the CR2 header; IFD0's strip is the larger JPEG (old-style JPEG,
/// Compression 6), IFD1 holds the smaller through JPEGInterchangeFormat; IFD2 a small RGB strip;
/// IFD3 the raw data, here a lossless-JPEG (SOF3) header that is never a candidate.
pub fn cr2(exif: &Exif, strip: &Jpeg, thumb: &Jpeg, rng: &mut Rng) -> Built {
    let rgb = raw_filler(48 * 32 * 3, rng);
    let mut raw = header_only_jpeg(0xC3, 5184, 3456);
    raw.extend(raw_filler(2048, rng));
    let mut w = TiffWriter::new(Order::Little);
    w.header(42, "ifd0");
    w.raw(b"CR");
    w.raw(&[2, 0]);
    w.pointer("ifd3");
    exif_writer::write_ifd0(
        &mut w,
        exif,
        "ifd0",
        vec![
            Entry::long(TAG_IMAGE_WIDTH, strip.width),
            Entry::long(TAG_IMAGE_LENGTH, strip.height),
            Entry::shorts(TAG_BITS_PER_SAMPLE, &[8, 8, 8]),
            Entry::short(TAG_COMPRESSION, 6),
            Entry::offset(TAG_STRIP_OFFSETS, "strip"),
            Entry::long(TAG_STRIP_BYTE_COUNTS, strip.len_u32()),
        ],
        Vec::new(),
        Some("ifd1"),
    );
    w.ifd(
        "ifd1",
        vec![
            Entry::short(TAG_COMPRESSION, 6),
            Entry::offset(TAG_JPEG_INTERCHANGE_FORMAT, "thumb"),
            Entry::long(TAG_JPEG_INTERCHANGE_FORMAT_LENGTH, thumb.len_u32()),
        ],
        Some("ifd2"),
    );
    w.ifd(
        "ifd2",
        vec![
            Entry::long(TAG_IMAGE_WIDTH, 48),
            Entry::long(TAG_IMAGE_LENGTH, 32),
            Entry::shorts(TAG_BITS_PER_SAMPLE, &[8, 8, 8]),
            Entry::short(TAG_COMPRESSION, 1),
            Entry::short(TAG_PHOTOMETRIC, PHOTOMETRIC_RGB),
            Entry::offset(TAG_STRIP_OFFSETS, "rgb"),
            Entry::short(TAG_SAMPLES_PER_PIXEL, 3),
            Entry::long(TAG_ROWS_PER_STRIP, 32),
            Entry::long(TAG_STRIP_BYTE_COUNTS, rgb.len() as u32),
        ],
        Some("ifd3"),
    );
    w.ifd(
        "ifd3",
        vec![
            Entry::short(TAG_COMPRESSION, 6),
            Entry::offset(TAG_STRIP_OFFSETS, "raw"),
            Entry::long(TAG_STRIP_BYTE_COUNTS, raw.len() as u32),
        ],
        None,
    );
    w.blob("thumb", &thumb.bytes);
    w.blob("strip", &strip.bytes);
    w.blob("rgb", &rgb);
    w.blob("raw", &raw);
    let (bytes, at) = w.finish();
    Built {
        bytes,
        candidates: largest_first(vec![
            candidate("cr2:ifd0-strip", at["strip"], strip),
            candidate("cr2:ifd1-jpeg", at["thumb"], thumb),
        ]),
        ignored: vec![ignored(
            "IFD3 raw data: a lossless-JPEG (SOF3) header declaring 5184 x 3456",
            at["raw"],
            raw.len(),
        )],
        layout: "TIFF little-endian with the CR2 header (CR, 2.0, raw IFD offset); IFD0 strip \
                 (Compression 6) = larger preview; IFD1 JPEGInterchangeFormat = smaller; IFD2 \
                 RGB strip; IFD3 raw. Refs: TIFF 6.0, EXIF 2.32, L. Clevy's CR2 description."
            .to_string(),
    }
}

/// NEF: big-endian TIFF; IFD0 JPEGInterchangeFormat holds `ifd0_jpeg`; SubIFD 0 holds
/// `subifd_jpeg` the same way; SubIFD 1 is raw data (Nikon compression 34713, CFA).
pub fn nef(exif: &Exif, subifd_jpeg: &Jpeg, ifd0_jpeg: &Jpeg, rng: &mut Rng) -> Built {
    let raw = raw_filler(4096, rng);
    let mut w = TiffWriter::new(Order::Big);
    w.header(42, "ifd0");
    exif_writer::write_ifd0(
        &mut w,
        exif,
        "ifd0",
        vec![
            Entry::long(TAG_NEW_SUBFILE_TYPE, 1),
            Entry::long(TAG_IMAGE_WIDTH, ifd0_jpeg.width),
            Entry::long(TAG_IMAGE_LENGTH, ifd0_jpeg.height),
            Entry::short(TAG_COMPRESSION, 6),
            Entry::offsets(TAG_SUB_IFDS, &["sub0", "sub1"]),
            Entry::offset(TAG_JPEG_INTERCHANGE_FORMAT, "ifd0-jpeg"),
            Entry::long(TAG_JPEG_INTERCHANGE_FORMAT_LENGTH, ifd0_jpeg.len_u32()),
        ],
        Vec::new(),
        None,
    );
    w.ifd(
        "sub0",
        vec![
            Entry::long(TAG_NEW_SUBFILE_TYPE, 1),
            Entry::long(TAG_IMAGE_WIDTH, subifd_jpeg.width),
            Entry::long(TAG_IMAGE_LENGTH, subifd_jpeg.height),
            Entry::short(TAG_COMPRESSION, 6),
            Entry::offset(TAG_JPEG_INTERCHANGE_FORMAT, "subifd-jpeg"),
            Entry::long(TAG_JPEG_INTERCHANGE_FORMAT_LENGTH, subifd_jpeg.len_u32()),
        ],
        None,
    );
    w.ifd(
        "sub1",
        vec![
            Entry::long(TAG_NEW_SUBFILE_TYPE, 0),
            Entry::long(TAG_IMAGE_WIDTH, 4000),
            Entry::long(TAG_IMAGE_LENGTH, 3000),
            Entry::short(TAG_BITS_PER_SAMPLE, 14),
            Entry::short(TAG_COMPRESSION, 34_713),
            Entry::short(TAG_PHOTOMETRIC, PHOTOMETRIC_CFA),
            Entry::offset(TAG_STRIP_OFFSETS, "raw"),
            Entry::long(TAG_STRIP_BYTE_COUNTS, raw.len() as u32),
        ],
        None,
    );
    w.blob("ifd0-jpeg", &ifd0_jpeg.bytes);
    w.blob("subifd-jpeg", &subifd_jpeg.bytes);
    w.blob("raw", &raw);
    let (bytes, at) = w.finish();
    Built {
        bytes,
        candidates: largest_first(vec![
            candidate("nef:subifd-jpeg", at["subifd-jpeg"], subifd_jpeg),
            candidate("nef:ifd0-jpeg", at["ifd0-jpeg"], ifd0_jpeg),
        ]),
        ignored: Vec::new(),
        layout: "TIFF big-endian; IFD0 JPEGInterchangeFormat/Length; SubIFDs (0x014A) = [preview \
                 IFD with JPEGInterchangeFormat/Length, raw IFD (Compression 34713)]. Refs: TIFF \
                 6.0, TIFF/EP SubIFDs, ExifTool Nikon tag names."
            .to_string(),
    }
}

/// ARW: little-endian TIFF; IFD0 JPEGInterchangeFormat holds `ifd0_jpeg`; SubIFD 0 is raw data
/// (Sony compression 32767); SubIFD 1 holds `subifd_jpeg` through JPEGInterchangeFormat.
pub fn arw(exif: &Exif, ifd0_jpeg: &Jpeg, subifd_jpeg: &Jpeg, rng: &mut Rng) -> Built {
    let raw = raw_filler(4096, rng);
    let mut w = TiffWriter::new(Order::Little);
    w.header(42, "ifd0");
    exif_writer::write_ifd0(
        &mut w,
        exif,
        "ifd0",
        vec![
            Entry::long(TAG_NEW_SUBFILE_TYPE, 1),
            Entry::short(TAG_COMPRESSION, 6),
            Entry::offsets(TAG_SUB_IFDS, &["sub0", "sub1"]),
            Entry::offset(TAG_JPEG_INTERCHANGE_FORMAT, "ifd0-jpeg"),
            Entry::long(TAG_JPEG_INTERCHANGE_FORMAT_LENGTH, ifd0_jpeg.len_u32()),
        ],
        Vec::new(),
        None,
    );
    w.ifd(
        "sub0",
        vec![
            Entry::long(TAG_NEW_SUBFILE_TYPE, 0),
            Entry::long(TAG_IMAGE_WIDTH, 4000),
            Entry::long(TAG_IMAGE_LENGTH, 3000),
            Entry::short(TAG_COMPRESSION, 32_767),
            Entry::short(TAG_PHOTOMETRIC, PHOTOMETRIC_CFA),
            Entry::offset(TAG_STRIP_OFFSETS, "raw"),
            Entry::long(TAG_STRIP_BYTE_COUNTS, raw.len() as u32),
        ],
        None,
    );
    w.ifd(
        "sub1",
        vec![
            Entry::long(TAG_NEW_SUBFILE_TYPE, 1),
            Entry::short(TAG_COMPRESSION, 6),
            Entry::offset(TAG_JPEG_INTERCHANGE_FORMAT, "subifd-jpeg"),
            Entry::long(TAG_JPEG_INTERCHANGE_FORMAT_LENGTH, subifd_jpeg.len_u32()),
        ],
        None,
    );
    w.blob("subifd-jpeg", &subifd_jpeg.bytes);
    w.blob("ifd0-jpeg", &ifd0_jpeg.bytes);
    w.blob("raw", &raw);
    let (bytes, at) = w.finish();
    Built {
        bytes,
        candidates: largest_first(vec![
            candidate("arw:ifd0-jpeg", at["ifd0-jpeg"], ifd0_jpeg),
            candidate("arw:subifd-jpeg", at["subifd-jpeg"], subifd_jpeg),
        ]),
        ignored: Vec::new(),
        layout: "TIFF little-endian; IFD0 JPEGInterchangeFormat/Length; SubIFDs (0x014A) = [raw \
                 IFD (Compression 32767), IFD with JPEGInterchangeFormat/Length]. Refs: TIFF 6.0, \
                 TIFF/EP SubIFDs, ExifTool Sony tag names."
            .to_string(),
    }
}

/// ORF: TIFF with the `IIRO` magic; IFD0 → Exif IFD → MakerNote. The maker note starts
/// `OLYMPUS\0` `II` `03 00`, its IFD at maker-note offset 12, every offset relative to the maker
/// note's first byte; 0x2020 CameraSettings points at an IFD with PreviewImageValid 1 and
/// PreviewImageStart/Length (the larger JPEG). The smaller JPEG sits in the main maker-note IFD
/// as ThumbnailImage (0x0100), which is not a preview location of the specification.
pub fn orf(exif: &Exif, preview: &Jpeg, thumb: &Jpeg, rng: &mut Rng) -> (Built, u32) {
    let raw = raw_filler(4096, rng);
    let mut mn = TiffWriter::new(Order::Little);
    mn.raw(b"OLYMPUS\0II");
    mn.raw(&[0x03, 0x00]);
    mn.ifd(
        "main",
        vec![
            Entry::undefined(0x0000, b"0100"),
            Entry::undefined_at(0x0100, "mn-thumb", thumb.bytes.len()),
            Entry::offset(0x2020, "camera-settings"),
        ],
        None,
    );
    mn.ifd(
        "camera-settings",
        vec![
            Entry::undefined(0x0000, b"0100"),
            Entry::long(0x0100, 1),
            Entry::offset(0x0101, "mn-preview"),
            Entry::long(0x0102, preview.len_u32()),
        ],
        None,
    );
    mn.blob("mn-thumb", &thumb.bytes);
    mn.blob("mn-preview", &preview.bytes);
    let (maker_note, mn_at) = mn.finish();
    assert_eq!(mn_at["main"], 12, "the maker-note IFD starts at offset 12");

    let mut w = TiffWriter::new(Order::Little);
    w.raw(b"IIRO");
    w.pointer("ifd0");
    exif_writer::write_ifd0(
        &mut w,
        exif,
        "ifd0",
        vec![
            Entry::long(TAG_IMAGE_WIDTH, 4000),
            Entry::long(TAG_IMAGE_LENGTH, 3000),
            Entry::short(TAG_COMPRESSION, 1),
            Entry::offset(TAG_STRIP_OFFSETS, "raw"),
            Entry::long(TAG_STRIP_BYTE_COUNTS, raw.len() as u32),
        ],
        vec![Entry::undefined_at(
            TAG_MAKER_NOTE,
            "maker-note",
            maker_note.len(),
        )],
        None,
    );
    w.blob("maker-note", &maker_note);
    w.blob("raw", &raw);
    let (bytes, at) = w.finish();
    let maker_note_at = at["maker-note"];
    (
        Built {
            bytes,
            candidates: vec![candidate(
                "orf:makernote-preview",
                maker_note_at + mn_at["mn-preview"],
                preview,
            )],
            ignored: vec![ignored(
                "maker-note ThumbnailImage (0x0100 in the main maker-note IFD): not a preview \
                 location of the specification",
                maker_note_at + mn_at["mn-thumb"],
                thumb.bytes.len(),
            )],
            layout: "TIFF little-endian with magic IIRO; IFD0 -> Exif IFD -> MakerNote \
                     'OLYMPUS\\0' 'II' 03 00, IFD at 12, offsets relative to the maker note; \
                     0x2020 CameraSettings -> PreviewImageValid 1, PreviewImageStart, \
                     PreviewImageLength. Refs: TIFF 6.0, EXIF 2.32, ExifTool Olympus tag names."
                .to_string(),
        },
        maker_note_at,
    )
}

/// RW2: TIFF with the `IIU\0` magic; IFD0 holds Make, Model and JpgFromRaw (0x002E, UNDEFINED,
/// count = the JPEG's length, value = its offset). The JPEG carries its own EXIF (without Make
/// and Model) with the smaller JPEG as its IFD1 thumbnail, whose SOF must not be mistaken for the
/// JPEG's own.
pub fn rw2(exif: &Exif, preview: &Jpeg, thumb: &Jpeg, rng: &mut Rng) -> Built {
    let raw = raw_filler(4096, rng);
    let jpeg = with_exif(
        preview,
        &exif.without_make_and_model(),
        Order::Little,
        Some(thumb),
    );
    let mut w = TiffWriter::new(Order::Little);
    w.raw(b"IIU\0");
    w.pointer("ifd0");
    let mut entries = vec![
        Entry::undefined(0x0001, b"0310"),
        Entry::short(0x0002, 4000),
        Entry::short(0x0003, 3000),
        Entry::undefined_at(0x002E, "jpg-from-raw", jpeg.bytes.len()),
        Entry::offset(TAG_STRIP_OFFSETS, "raw"),
        Entry::long(TAG_STRIP_BYTE_COUNTS, raw.len() as u32),
    ];
    if let Some(make) = &exif.make {
        entries.push(Entry::ascii(0x010F, make));
    }
    if let Some(model) = &exif.model {
        entries.push(Entry::ascii(0x0110, model));
    }
    w.ifd("ifd0", entries, None);
    w.blob("jpg-from-raw", &jpeg.bytes);
    w.blob("raw", &raw);
    let (bytes, at) = w.finish();
    let thumb_in_app1 = find(&jpeg.bytes[4..], &thumb.bytes).expect("thumbnail inside") + 4;
    Built {
        bytes,
        candidates: vec![candidate("rw2:jpgfromraw", at["jpg-from-raw"], &jpeg)],
        ignored: vec![ignored(
            "the IFD1 thumbnail inside JpgFromRaw's APP1 segment (160 x 120)",
            at["jpg-from-raw"] + thumb_in_app1 as u32,
            thumb.bytes.len(),
        )],
        layout: "TIFF little-endian with magic IIU\\0; IFD0 Make, Model, JpgFromRaw 0x002E \
                 (UNDEFINED, count = length, value = offset); the JPEG's APP1 has no Make or \
                 Model and an IFD1 thumbnail. Refs: TIFF 6.0, EXIF 2.32, ExifTool PanasonicRaw \
                 tag names."
            .to_string(),
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// DNG: little-endian TIFF. IFD0 (NewSubfileType 1, Compression 7, YCbCr) holds the smaller JPEG
/// as one strip. SubIFDs: the CFA raw image (NewSubfileType 0, Photometric 32803), the larger
/// JPEG (NewSubfileType 1, Compression 7, RGB), a LinearRaw image (NewSubfileType 1, Photometric
/// 34892) and a full-resolution RGB image (NewSubfileType 0). The three decoys hold JPEG headers
/// declaring large sizes; none is ever a candidate.
pub fn dng(exif: &Exif, preview: &Jpeg, thumb: &Jpeg, rng: &mut Rng) -> Built {
    let cfa = {
        let mut d = header_only_jpeg(0xC3, 4000, 3000);
        d.extend(raw_filler(1024, rng));
        d
    };
    let linear = header_only_jpeg(0xC0, 3000, 2000);
    let full = header_only_jpeg(0xC0, 6000, 4000);
    let strip_ifd = |w: u32, h: u32, subfile: u32, photometric: u16, label: &str, len: usize| {
        vec![
            Entry::long(TAG_NEW_SUBFILE_TYPE, subfile),
            Entry::long(TAG_IMAGE_WIDTH, w),
            Entry::long(TAG_IMAGE_LENGTH, h),
            Entry::shorts(TAG_BITS_PER_SAMPLE, &[8, 8, 8]),
            Entry::short(TAG_COMPRESSION, 7),
            Entry::short(TAG_PHOTOMETRIC, photometric),
            Entry::offset(TAG_STRIP_OFFSETS, label),
            Entry::short(TAG_SAMPLES_PER_PIXEL, 3),
            Entry::long(TAG_ROWS_PER_STRIP, h),
            Entry::long(TAG_STRIP_BYTE_COUNTS, len as u32),
        ]
    };
    let mut w = TiffWriter::new(Order::Little);
    w.header(42, "ifd0");
    let mut ifd0 = strip_ifd(
        thumb.width,
        thumb.height,
        1,
        PHOTOMETRIC_YCBCR,
        "thumb",
        thumb.bytes.len(),
    );
    ifd0.push(Entry::offsets(
        TAG_SUB_IFDS,
        &["sub-cfa", "sub-preview", "sub-linear", "sub-full"],
    ));
    ifd0.push(Entry::byte(TAG_DNG_VERSION, &[1, 7, 0, 0]));
    if let Some(model) = &exif.model {
        ifd0.push(Entry::ascii(TAG_UNIQUE_CAMERA_MODEL, model));
    }
    exif_writer::write_ifd0(&mut w, exif, "ifd0", ifd0, Vec::new(), None);
    w.ifd(
        "sub-cfa",
        strip_ifd(4000, 3000, 0, PHOTOMETRIC_CFA, "cfa", cfa.len()),
        None,
    );
    w.ifd(
        "sub-preview",
        strip_ifd(
            preview.width,
            preview.height,
            1,
            PHOTOMETRIC_RGB,
            "preview",
            preview.bytes.len(),
        ),
        None,
    );
    w.ifd(
        "sub-linear",
        strip_ifd(
            3000,
            2000,
            1,
            PHOTOMETRIC_LINEAR_RAW,
            "linear",
            linear.len(),
        ),
        None,
    );
    w.ifd(
        "sub-full",
        strip_ifd(6000, 4000, 0, PHOTOMETRIC_RGB, "full", full.len()),
        None,
    );
    w.blob("thumb", &thumb.bytes);
    w.blob("preview", &preview.bytes);
    w.blob("cfa", &cfa);
    w.blob("linear", &linear);
    w.blob("full", &full);
    let (bytes, at) = w.finish();
    Built {
        bytes,
        candidates: largest_first(vec![
            candidate("dng:subifd-strip", at["preview"], preview),
            candidate("dng:ifd0-strip", at["thumb"], thumb),
        ]),
        ignored: vec![
            ignored(
                "SubIFD CFA raw (NewSubfileType 0, Compression 7, Photometric 32803): SOF3 \
                 header declaring 4000 x 3000",
                at["cfa"],
                cfa.len(),
            ),
            ignored(
                "SubIFD LinearRaw (NewSubfileType 1, Compression 7, Photometric 34892): SOF0 \
                 header declaring 3000 x 2000",
                at["linear"],
                linear.len(),
            ),
            ignored(
                "SubIFD full resolution (NewSubfileType 0, Compression 7, Photometric 2): SOF0 \
                 header declaring 6000 x 4000",
                at["full"],
                full.len(),
            ),
        ],
        layout: "TIFF little-endian, DNGVersion 1.7.0.0; IFD0 (NewSubfileType 1, Compression 7, \
                 Photometric 6) strip = smaller; SubIFDs = [CFA raw, preview (NewSubfileType 1, \
                 Compression 7, Photometric 2) strip = larger, LinearRaw, full resolution]. \
                 Refs: TIFF 6.0, DNG 1.7, EXIF 2.32."
            .to_string(),
    }
}

/// A DNG whose only JPEG is CFA data: IFD0 is the main raw image (NewSubfileType 0, Compression 7,
/// Photometric 32803) holding a real, decodable JPEG. It must give `no_preview`.
pub fn dng_cfa_only(exif: &Exif, jpeg: &Jpeg) -> Vec<u8> {
    let mut w = TiffWriter::new(Order::Little);
    w.header(42, "ifd0");
    exif_writer::write_ifd0(
        &mut w,
        exif,
        "ifd0",
        vec![
            Entry::long(TAG_NEW_SUBFILE_TYPE, 0),
            Entry::long(TAG_IMAGE_WIDTH, jpeg.width),
            Entry::long(TAG_IMAGE_LENGTH, jpeg.height),
            Entry::shorts(TAG_BITS_PER_SAMPLE, &[8, 8, 8]),
            Entry::short(TAG_COMPRESSION, 7),
            Entry::short(TAG_PHOTOMETRIC, PHOTOMETRIC_CFA),
            Entry::offset(TAG_STRIP_OFFSETS, "cfa"),
            Entry::short(TAG_SAMPLES_PER_PIXEL, 3),
            Entry::long(TAG_ROWS_PER_STRIP, jpeg.height),
            Entry::long(TAG_STRIP_BYTE_COUNTS, jpeg.len_u32()),
            Entry::byte(TAG_DNG_VERSION, &[1, 7, 0, 0]),
        ],
        Vec::new(),
        None,
    );
    w.blob("cfa", &jpeg.bytes);
    w.finish().0
}

fn bmff_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + payload.len()).expect("a box under 4 GB");
    let mut out = size.to_be_bytes().to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

fn full_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(payload);
    bmff_box(fourcc, &body)
}

/// One `trak` whose `stbl` gives one sample: `stsz` (sample size, or 0 and one entry) and `stco`
/// or `co64` with one chunk offset.
fn trak(track_id: u32, length: u32, size_in_entry: bool, offset: u64, wide: bool) -> Vec<u8> {
    let mut tkhd = vec![0u8; 80];
    tkhd[8..12].copy_from_slice(&track_id.to_be_bytes());
    let mut stsz = Vec::new();
    if size_in_entry {
        stsz.extend_from_slice(&0u32.to_be_bytes());
        stsz.extend_from_slice(&1u32.to_be_bytes());
        stsz.extend_from_slice(&length.to_be_bytes());
    } else {
        stsz.extend_from_slice(&length.to_be_bytes());
        stsz.extend_from_slice(&1u32.to_be_bytes());
    }
    let mut chunk = 1u32.to_be_bytes().to_vec();
    let offsets = if wide {
        chunk.extend_from_slice(&offset.to_be_bytes());
        full_box(b"co64", &chunk)
    } else {
        chunk.extend_from_slice(&u32::try_from(offset).expect("small").to_be_bytes());
        full_box(b"stco", &chunk)
    };
    let mut stsd = 1u32.to_be_bytes().to_vec();
    stsd.extend(bmff_box(b"CRAW", &[0u8; 8]));
    let mut stbl = full_box(b"stsd", &stsd);
    stbl.extend(full_box(b"stsz", &stsz));
    stbl.extend(offsets);
    let stbl_box = bmff_box(b"stbl", &stbl);
    let mut mdia = full_box(b"mdhd", &[0u8; 20]);
    mdia.extend(bmff_box(b"minf", &stbl_box));
    let mut body = full_box(b"tkhd", &tkhd);
    body.extend(bmff_box(b"mdia", &mdia));
    bmff_box(b"trak", &body)
}

/// CR3 as built, with the offset of the THMB JPEG data (where the truncated copy is cut).
pub struct Cr3 {
    pub built: Built,
    pub thmb_data_at: usize,
}

/// CR3: `ftyp` (major brand `crx `), `moov` holding the Canon `uuid` (CNCV, CMT1 = IFD0 as its own
/// TIFF, CMT2 = Exif IFD as its own TIFF, THMB) and two tracks, the top-level PRVW `uuid`, and
/// `mdat` written with size 1 and a 64-bit size. Track 1 (`stsz` sample size 0 with one entry,
/// `co64`) is the full-size JPEG in `mdat`; track 2 (`stsz` sample size, `stco`) is filler.
pub fn cr3(exif: &Exif, full: &Jpeg, prvw: &Jpeg, thmb: &Jpeg, rng: &mut Rng) -> Cr3 {
    let filler = raw_filler(2048, rng);
    let mut ftyp_body = b"crx ".to_vec();
    ftyp_body.extend_from_slice(&1u32.to_be_bytes());
    ftyp_body.extend_from_slice(b"crx isom");
    let ftyp = bmff_box(b"ftyp", &ftyp_body);

    let cncv = bmff_box(b"CNCV", b"CanonCR3_001/01.09.00/00.00.00");
    let cmt1 = bmff_box(b"CMT1", &exif_writer::tiff_ifd0_only(exif, Order::Little));
    let cmt2 = bmff_box(b"CMT2", &exif_writer::tiff_exif_only(exif, Order::Little));
    let mut thmb_body = vec![0u8, 0, 0, 0];
    thmb_body.extend_from_slice(&(thmb.width as u16).to_be_bytes());
    thmb_body.extend_from_slice(&(thmb.height as u16).to_be_bytes());
    thmb_body.extend_from_slice(&thmb.len_u32().to_be_bytes());
    thmb_body.extend_from_slice(&[0, 1, 0, 0]);
    thmb_body.extend_from_slice(&thmb.bytes);
    let thmb_box = bmff_box(b"THMB", &thmb_body);
    let mut canon_body = CANON_UUID.to_vec();
    canon_body.extend_from_slice(&cncv);
    canon_body.extend_from_slice(&cmt1);
    canon_body.extend_from_slice(&cmt2);
    canon_body.extend_from_slice(&thmb_box);
    let canon = bmff_box(b"uuid", &canon_body);

    let moov = |full_at: u64, filler_at: u64| {
        let mut body = canon.clone();
        body.extend(trak(1, full.len_u32(), true, full_at, true));
        body.extend(trak(2, filler.len() as u32, false, filler_at, false));
        bmff_box(b"moov", &body)
    };

    let mut prvw_body = vec![0u8, 0, 0, 0, 0, 1];
    prvw_body.extend_from_slice(&(prvw.width as u16).to_be_bytes());
    prvw_body.extend_from_slice(&(prvw.height as u16).to_be_bytes());
    prvw_body.extend_from_slice(&[0, 1]);
    prvw_body.extend_from_slice(&prvw.len_u32().to_be_bytes());
    prvw_body.extend_from_slice(&prvw.bytes);
    let mut preview_uuid_body = PREVIEW_UUID.to_vec();
    preview_uuid_body.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
    preview_uuid_body.extend(bmff_box(b"PRVW", &prvw_body));
    let preview_uuid = bmff_box(b"uuid", &preview_uuid_body);

    // Offsets do not change the size of `moov`, so measure it once with placeholders.
    let moov_len = moov(0, 0).len();
    let mdat_payload_at = (ftyp.len() + moov_len + preview_uuid.len() + 16) as u64;
    let full_at = mdat_payload_at;
    let filler_at = full_at + full.bytes.len() as u64;
    let moov = moov(full_at, filler_at);
    assert_eq!(moov.len(), moov_len);

    let mut out = ftyp.clone();
    out.extend_from_slice(&moov);
    out.extend_from_slice(&preview_uuid);
    let mdat_size = 16 + full.bytes.len() as u64 + filler.len() as u64;
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(b"mdat");
    out.extend_from_slice(&mdat_size.to_be_bytes());
    out.extend_from_slice(&full.bytes);
    out.extend_from_slice(&filler);

    // moov header 8, Canon uuid header 8 + 16, then CNCV, CMT1, CMT2 and the THMB box (data at 24).
    let thmb_data_at = ftyp.len() + 8 + 8 + 16 + cncv.len() + cmt1.len() + cmt2.len() + 24;
    let prvw_data_at = ftyp.len() + moov_len + 8 + 16 + 8 + 24;
    assert_eq!(&out[thmb_data_at..thmb_data_at + 2], &[0xFF, 0xD8]);
    assert_eq!(&out[prvw_data_at..prvw_data_at + 2], &[0xFF, 0xD8]);
    assert_eq!(&out[full_at as usize..full_at as usize + 2], &[0xFF, 0xD8]);
    Cr3 {
        built: Built {
            bytes: out,
            candidates: largest_first(vec![
                candidate("cr3:mdat-track1", full_at as u32, full),
                candidate("cr3:prvw", prvw_data_at as u32, prvw),
                candidate("cr3:thmb", thmb_data_at as u32, thmb),
            ]),
            ignored: Vec::new(),
            layout: "ISO-BMFF: ftyp 'crx '; moov = [uuid 85c0b687-820f-11e0-8111-f4ce462b6a48 = \
                     [CNCV, CMT1 (IFD0 TIFF), CMT2 (Exif IFD TIFF), THMB], trak 1 (stsz 0 + one \
                     entry, co64), trak 2 (stsz size, stco; filler)]; uuid \
                     eaf42b5e-1c98-4b88-b9fb-b7dc406e4d16 = [8 bytes, PRVW]; mdat (size 1, \
                     64-bit size) = [track 1 JPEG, filler]. Refs: ISO/IEC 14496-12, \
                     L. Clevy's canon_cr3 README."
                .to_string(),
        },
        thmb_data_at,
    }
}

/// RAF: `FUJIFILMCCD-RAW ` and the header fields, a big-endian u32 JPEG offset at byte 84 and
/// length at byte 88 (then the CFA header and CFA offsets and lengths), the JPEG at 148 with its
/// own EXIF and the smaller JPEG as its IFD1 thumbnail, then filler for the CFA data.
pub fn raf(exif: &Exif, preview: &Jpeg, thumb: &Jpeg, rng: &mut Rng) -> Built {
    let jpeg = with_exif(preview, exif, Order::Little, Some(thumb));
    let cfa_header = raw_filler(64, rng);
    let cfa = raw_filler(4096, rng);
    let jpeg_at: u32 = 148;
    let cfa_header_at = jpeg_at + jpeg.len_u32();
    let cfa_at = cfa_header_at + cfa_header.len() as u32;
    let mut out = b"FUJIFILMCCD-RAW ".to_vec();
    out.extend_from_slice(b"0201");
    out.extend_from_slice(b"FF383501");
    let mut model = [0u8; 32];
    let name = exif.model.as_deref().unwrap_or("").as_bytes();
    model[..name.len()].copy_from_slice(name);
    out.extend_from_slice(&model);
    out.extend_from_slice(b"0100");
    out.extend_from_slice(&[0u8; 20]);
    assert_eq!(out.len(), 84);
    for value in [
        jpeg_at,
        jpeg.len_u32(),
        cfa_header_at,
        cfa_header.len() as u32,
        cfa_at,
        cfa.len() as u32,
    ] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.resize(jpeg_at as usize, 0);
    out.extend_from_slice(&jpeg.bytes);
    out.extend_from_slice(&cfa_header);
    out.extend_from_slice(&cfa);
    let thumb_in_app1 = find(&jpeg.bytes[4..], &thumb.bytes).expect("thumbnail inside") + 4;
    Built {
        bytes: out,
        candidates: vec![candidate("raf:jpeg", jpeg_at, &jpeg)],
        ignored: vec![ignored(
            "the IFD1 thumbnail inside the JPEG's APP1 segment (160 x 120)",
            jpeg_at + thumb_in_app1 as u32,
            thumb.bytes.len(),
        )],
        layout: "RAF: 'FUJIFILMCCD-RAW ', '0201', camera id, 32-byte model, '0100'; big-endian \
                 u32 JPEG offset at 84 and length at 88, CFA header and CFA offsets and lengths \
                 at 92 to 107; JPEG at 148 with its own EXIF and an IFD1 thumbnail. Refs: \
                 ExifTool FujiFilm RAF documentation, the module 01 specification."
            .to_string(),
    }
}

/// CRC-32 as PNG uses it (ISO 3309, reflected polynomial 0xEDB88320).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A valid PNG (ISO/IEC 15948): signature, IHDR, one IDAT holding a zlib stream of stored
/// deflate blocks (RFC 1950, RFC 1951), IEND; CRC-32 over each chunk's type and data.
pub fn png(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut typed = kind.to_vec();
        typed.extend_from_slice(data);
        out.extend_from_slice(&typed);
        out.extend_from_slice(&crc32(&typed).to_be_bytes());
    }
    let mut raw = Vec::new();
    for row in rgb.chunks(width as usize * 3).take(height as usize) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(i + 1 == blocks.len()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Exposure time, f-number, ISO and focal length, as EXIF stores them.
type Settings = ((u32, u32), (u32, u32), u16, (u32, u32));

fn exif(
    model: &str,
    lens: Option<&str>,
    time: &str,
    sub_sec: Option<&str>,
    offset: Option<&str>,
    settings: Settings,
) -> Exif {
    let (exposure, f_number, iso, focal) = settings;
    Exif {
        make: Some("Keepers Fixtures".to_string()),
        model: Some(model.to_string()),
        orientation: Some(1),
        date_time_original: Some(format!("2019:06:01 {time}")),
        sub_sec_time_original: sub_sec.map(str::to_string),
        offset_time_original: offset.map(str::to_string),
        exposure_time: Some(exposure),
        f_number: Some(f_number),
        iso: Some(iso),
        focal_length: Some(focal),
        lens_model: lens.map(str::to_string),
        ..Exif::default()
    }
}

fn expected(exif: &Exif, capture_time: &str) -> Expected {
    Expected {
        capture_time: Some(capture_time.to_string()),
        ..Expected::from_clean_tags(exif)
    }
}

fn file_truth(path: &str, format: &'static str, role: &'static str, built: &Built) -> FileTruth {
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

fn frame_of(path: &str, format: &'static str, built: &Built, expected: Expected) -> FrameTruth {
    let best = &built.candidates[0];
    FrameTruth {
        files: vec![file_truth(path, format, "primary", built)],
        expected,
        preview_stored: (best.width, best.height),
        preview_source: best.source.clone(),
        tags: None,
        notes: Vec::new(),
    }
}

/// Writes the `containers/` set and its `truth.toml`; returns the number of files written.
pub fn write(dir: &Path, seed: u64) -> io::Result<usize> {
    fs::create_dir_all(dir.join("broken"))?;
    let mut rng = Rng::new(scene::set_seed(seed, "containers"));
    let base = scene::base_scene(1536, 1024, &mut rng);
    let mut big = Vec::new();
    for i in 0..8 {
        big.push(encode(&stamped(&base, i, &mut rng), PREVIEW_QUALITY));
    }
    let small: Vec<Jpeg> = (0..8)
        .map(|i| {
            encode(
                &crop(&base, 160 * i, 100 + 40 * i, 160, 120),
                PREVIEW_QUALITY,
            )
        })
        .collect();
    let prvw = encode(&crop(&base, 600, 400, 320, 214), PREVIEW_QUALITY);

    let mut frames = Vec::new();
    let mut written = 0;
    let mut put = |name: &str, bytes: &[u8]| -> io::Result<()> {
        fs::write(dir.join(name), bytes)?;
        written += 1;
        Ok(())
    };

    let e = exif(
        "Synthetic CR2",
        Some("Lens A 24-105mm"),
        "10:00:05",
        Some("25"),
        Some("+01:00"),
        ((1, 200), (40, 10), 400, (50, 1)),
    );
    let built = cr2(&e, &big[0], &small[0], &mut rng);
    put("IMG_2001.CR2", &built.bytes)?;
    frames.push(frame_of(
        "IMG_2001.CR2",
        "cr2",
        &built,
        expected(&e, "2019-06-01T10:00:05.250"),
    ));

    let e = exif(
        "Synthetic CR3",
        Some("Lens B 70-200mm"),
        "10:00:01",
        None,
        Some("+01:00"),
        ((1, 1600), (28, 10), 1600, (200, 1)),
    );
    let cr3_built = cr3(&e, &big[1], &prvw, &small[1], &mut rng);
    put("IMG_2002.CR3", &cr3_built.built.bytes)?;
    frames.push(frame_of(
        "IMG_2002.CR3",
        "cr3",
        &cr3_built.built,
        expected(&e, "2019-06-01T10:00:01"),
    ));

    let e = exif(
        "Synthetic NEF",
        Some("Lens C 35mm"),
        "10:00:07",
        Some("70"),
        None,
        ((1, 500), (18, 10), 100, (35, 1)),
    );
    let built = nef(&e, &big[2], &small[2], &mut rng);
    put("DSC_2003.NEF", &built.bytes)?;
    frames.push(frame_of(
        "DSC_2003.NEF",
        "nef",
        &built,
        expected(&e, "2019-06-01T10:00:07.700"),
    ));

    let e = exif(
        "Synthetic ARW",
        None,
        "10:00:03",
        None,
        Some("-05:00"),
        ((1, 80), (56, 10), 6400, (90, 1)),
    );
    let built = arw(&e, &big[3], &small[3], &mut rng);
    put("DSC02004.ARW", &built.bytes)?;
    frames.push(frame_of(
        "DSC02004.ARW",
        "arw",
        &built,
        expected(&e, "2019-06-01T10:00:03"),
    ));

    let e = exif(
        "Synthetic ORF",
        Some("Lens E 12-40mm"),
        "10:00:02",
        Some("5"),
        Some("+09:00"),
        ((1, 30), (28, 10), 200, (12, 1)),
    );
    let (built, _) = orf(&e, &big[4], &small[4], &mut rng);
    put("P2005.ORF", &built.bytes)?;
    frames.push(frame_of(
        "P2005.ORF",
        "orf",
        &built,
        expected(&e, "2019-06-01T10:00:02.500"),
    ));

    let e = exif(
        "Synthetic RW2",
        Some("Lens F 25mm"),
        "10:00:06",
        Some("123"),
        Some("+02:00"),
        ((1, 4000), (17, 10), 160, (25, 1)),
    );
    let built = rw2(&e, &big[5], &small[5], &mut rng);
    put("P2006.RW2", &built.bytes)?;
    let mut frame = frame_of(
        "P2006.RW2",
        "rw2",
        &built,
        expected(&e, "2019-06-01T10:00:06.123"),
    );
    frame.notes.push(
        "make_and_model_from = \"the RW2's IFD0 (the JpgFromRaw APP1 has none)\"".to_string(),
    );
    frames.push(frame);

    let e = exif(
        "Synthetic DNG",
        Some("Lens G 24-50mm"),
        "10:00:04",
        None,
        None,
        ((1, 125), (80, 10), 100, (245, 10)),
    );
    let built = dng(&e, &big[6], &small[6], &mut rng);
    put("IMG_2007.DNG", &built.bytes)?;
    frames.push(frame_of(
        "IMG_2007.DNG",
        "dng",
        &built,
        expected(&e, "2019-06-01T10:00:04"),
    ));

    let e = exif(
        "Synthetic RAF",
        Some("Lens H 56mm"),
        "10:00:08",
        Some("9"),
        Some("+00:00"),
        ((10, 25), (12, 10), 320, (56, 1)),
    );
    let built = raf(&e, &big[7], &small[7], &mut rng);
    put("DSCF2008.RAF", &built.bytes)?;
    frames.push(frame_of(
        "DSCF2008.RAF",
        "raf",
        &built,
        expected(&e, "2019-06-01T10:00:08.900"),
    ));

    // broken/
    let mut errors = Vec::new();
    let cut = cr3_built.thmb_data_at + small[1].bytes.len() / 2;
    put("broken/truncated.cr3", &cr3_built.built.bytes[..cut])?;
    errors.push(ErrorTruth {
        path: "broken/truncated.cr3".to_string(),
        code: "truncated_file",
        message: "broken/truncated.cr3: the file ends early (truncated); skipped.".to_string(),
        how: format!(
            "IMG_2002.CR3 cut at byte {cut}, halfway through the THMB JPEG: the moov, Canon uuid \
             and THMB boxes all declare sizes running past the end of the file"
        ),
    });

    let png_pixels: Vec<u8> = (0..32u32 * 24 * 3).map(|i| (i * 7 % 256) as u8).collect();
    put("broken/png-bytes.cr2", &png(32, 24, &png_pixels))?;
    errors.push(ErrorTruth {
        path: "broken/png-bytes.cr2".to_string(),
        code: "unsupported_format",
        message: "broken/png-bytes.cr2: this file's contents do not match its type; skipped."
            .to_string(),
        how: "a valid 32 x 24 PNG named .cr2: its first bytes are the PNG signature, not II*\\0 \
              or MM\\0*"
            .to_string(),
    });

    let e = exif(
        "Synthetic DNG",
        None,
        "10:00:09",
        None,
        None,
        ((1, 60), (40, 10), 200, (50, 1)),
    );
    let cfa_jpeg = encode(&crop(&base, 900, 600, 160, 120), PREVIEW_QUALITY);
    put("broken/cfa-only.dng", &dng_cfa_only(&e, &cfa_jpeg))?;
    errors.push(ErrorTruth {
        path: "broken/cfa-only.dng".to_string(),
        code: "no_preview",
        message: "broken/cfa-only.dng: no usable embedded preview was found; skipped.".to_string(),
        how: "IFD0 is the only image: NewSubfileType 0, Compression 7, Photometric 32803 (CFA), \
              holding a decodable 160 x 120 JPEG that is still never a candidate"
            .to_string(),
    });

    let mut bad = bmff_box(b"ftyp", b"crx \x00\x00\x00\x01crx isom");
    bad.extend_from_slice(&4u32.to_be_bytes());
    bad.extend_from_slice(b"moov");
    bad.extend_from_slice(&[0u8; 64]);
    put("broken/bad-box.cr3", &bad)?;
    errors.push(ErrorTruth {
        path: "broken/bad-box.cr3".to_string(),
        code: "corrupt_container",
        message: "broken/bad-box.cr3: the file structure is damaged; skipped.".to_string(),
        how: "a valid ftyp ('crx '), then a box declaring size 4, smaller than its own 8-byte \
              header, with 64 more bytes after it"
            .to_string(),
    });

    truth::sort_frames(&mut frames);
    let ids: Vec<String> = frames.iter().map(|f| f.frame_id().to_string()).collect();
    let mut toml = Toml::new(
        "Facts the containers set was built from. Expected results come from these, never from\n\
         running Keepers. Every candidate is listed with its absolute offset and its size as its\n\
         SOF records it, largest first; `ignored` lists JPEG-looking data that is never a\n\
         candidate. A missing key means null.",
    );
    toml.int("schema", 1);
    toml.str("set", "containers");
    toml.int("seed", seed as i64);
    toml.int("frame_count", frames.len() as i64);
    toml.str("shoot_id", &truth::shoot_id(&ids));
    toml.int("supported_files", 12);
    for (i, frame) in frames.iter().enumerate() {
        toml.frame(i, frame);
    }
    errors.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    for error in &errors {
        toml.error(error);
    }
    fs::write(dir.join("truth.toml"), toml.finish())?;
    Ok(written + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny(width: u32, height: u32, value: u8) -> Jpeg {
        encode(&RgbImage::from_pixel(width, height, Rgb([value; 3])), 80)
    }

    #[test]
    fn header_only_jpeg_declares_its_size_in_the_sof() {
        let jpeg = header_only_jpeg(0xC0, 6000, 4000);
        assert_eq!(&jpeg[..4], &[0xFF, 0xD8, 0xFF, 0xC0]);
        assert_eq!(u16::from_be_bytes([jpeg[4], jpeg[5]]), 17);
        assert_eq!(u16::from_be_bytes([jpeg[7], jpeg[8]]), 4000);
        assert_eq!(u16::from_be_bytes([jpeg[9], jpeg[10]]), 6000);
        assert_eq!(jpeg.len(), 2 + 2 + 17 + 2);
    }

    #[test]
    fn png_has_its_signature_chunks_and_crcs() {
        // The CRC-32 check value of "123456789" is 0xCBF43926 (ISO 3309, ITU-T V.42).
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let bytes = png(2, 1, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&bytes[8..16], b"\x00\x00\x00\x0dIHDR");
        let crc = u32::from_be_bytes(bytes[29..33].try_into().unwrap());
        assert_eq!(crc, crc32(&bytes[12..29]));
        // Every PNG ends with the same IEND chunk: length 0, "IEND", CRC AE 42 60 82.
        assert!(bytes.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]));
    }

    #[test]
    fn cr2_candidates_point_at_the_jpegs() {
        let mut rng = Rng::new(1);
        let (big, small) = (tiny(64, 48, 10), tiny(16, 12, 200));
        let built = cr2(&Exif::default(), &big, &small, &mut rng);
        assert_eq!(&built.bytes[..4], b"II*\0");
        assert_eq!(&built.bytes[8..12], b"CR\x02\x00");
        assert_eq!(
            u32::from_le_bytes(built.bytes[4..8].try_into().unwrap()),
            16
        );
        for c in &built.candidates {
            let at = c.offset as usize;
            assert_eq!(&built.bytes[at..at + c.length as usize][..2], &[0xFF, 0xD8]);
        }
        assert_eq!(built.candidates[0].source, "cr2:ifd0-strip");
        assert_eq!(built.candidates[0].length as usize, big.bytes.len());
    }

    #[test]
    fn cr3_boxes_nest_and_track_one_points_into_mdat() {
        let mut rng = Rng::new(2);
        let (full, prvw, thmb) = (tiny(64, 48, 1), tiny(32, 24, 2), tiny(16, 12, 3));
        let cr3 = cr3(&Exif::default(), &full, &prvw, &thmb, &mut rng);
        let bytes = &cr3.built.bytes;
        assert_eq!(&bytes[4..12], b"ftypcrx ");
        let moov_at = 24;
        assert_eq!(&bytes[moov_at + 4..moov_at + 8], b"moov");
        assert_eq!(&bytes[moov_at + 12..moov_at + 16], b"uuid");
        assert_eq!(&bytes[moov_at + 16..moov_at + 32], &CANON_UUID);
        let full_candidate = &cr3.built.candidates[0];
        assert_eq!(full_candidate.source, "cr3:mdat-track1");
        let at = full_candidate.offset as usize;
        assert_eq!(&bytes[at..at + full.bytes.len()], &full.bytes[..]);
        // mdat uses the 64-bit size form.
        assert_eq!(
            &bytes[at - 16..at - 8],
            &[0, 0, 0, 1, b'm', b'd', b'a', b't']
        );
        let thmb_at = cr3.thmb_data_at;
        assert_eq!(&bytes[thmb_at - 20..thmb_at - 16], b"THMB");
        assert_eq!(&bytes[thmb_at - 12..thmb_at - 8], &[0, 16, 0, 12]);
    }

    #[test]
    fn raf_header_points_at_the_jpeg() {
        let mut rng = Rng::new(3);
        let exif = Exif {
            model: Some("M".to_string()),
            ..Exif::default()
        };
        let built = raf(&exif, &tiny(64, 48, 9), &tiny(16, 12, 7), &mut rng);
        let b = &built.bytes;
        assert_eq!(&b[..16], b"FUJIFILMCCD-RAW ");
        let at = u32::from_be_bytes(b[84..88].try_into().unwrap()) as usize;
        let len = u32::from_be_bytes(b[88..92].try_into().unwrap()) as usize;
        assert_eq!(at, 148);
        assert_eq!(&b[at..at + 2], &[0xFF, 0xD8]);
        assert_eq!(&b[at + len - 2..at + len], &[0xFF, 0xD9]);
    }

    #[test]
    fn orf_preview_offset_is_relative_to_the_maker_note() {
        let mut rng = Rng::new(4);
        let preview = tiny(64, 48, 5);
        let (built, maker_note_at) = orf(&Exif::default(), &preview, &tiny(16, 12, 6), &mut rng);
        let b = &built.bytes;
        let mn = maker_note_at as usize;
        assert_eq!(&b[..4], b"IIRO");
        assert_eq!(&b[mn..mn + 12], b"OLYMPUS\0II\x03\x00");
        let at = built.candidates[0].offset as usize;
        assert_eq!(&b[at..at + preview.bytes.len()], &preview.bytes[..]);
    }
}
