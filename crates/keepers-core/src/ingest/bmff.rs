//! Canon CR3: an ISO base media file (ISO/IEC 14496-12). Boxes are `u32 size ‖ fourcc`
//! (size 1: a u64 size follows; size 0: to the end of the parent). The layout of Canon's boxes
//! follows the public description of CR3 (github.com/lclevy/canon_cr3, README).

use super::exif::{self, IfdRef};
use super::preview::{RawCandidate, RawParse};
use super::source::{PResult, Source, truncated};
use super::tiff::Tiff;
use super::{Exif, FileErrorCode};

/// `moov` → `uuid` holding CMT1 (IFD0), CMT2 (Exif IFD) and THMB.
const CANON_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
/// Top-level `uuid` holding the PRVW box.
const PREVIEW_UUID: [u8; 16] = [
    0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16,
];

#[derive(Clone, Copy, Debug)]
struct BoxHdr {
    typ: [u8; 4],
    start: u64,
    /// First byte after the header (size, type and any large size).
    body: u64,
    end: u64,
}

/// Reads the box header at `pos` inside a parent ending at `parent_end`. A box running past the
/// end of the file is `truncated_file`; one smaller than its header, or running past a parent
/// that ends before the file does, is `corrupt_container`.
fn read_box(src: &dyn Source, pos: u64, parent_end: u64) -> PResult<BoxHdr> {
    let at_eof = parent_end >= src.len();
    let past = || {
        if at_eof {
            FileErrorCode::TruncatedFile
        } else {
            FileErrorCode::CorruptContainer
        }
    };
    if parent_end.saturating_sub(pos) < 8 {
        return Err(past().into());
    }
    let size32 = src.be32(pos).map_err(truncated)?;
    let head = src.read(pos + 4, 4).map_err(truncated)?;
    let typ = [head[0], head[1], head[2], head[3]];
    let (size, header) = match size32 {
        1 => {
            if parent_end - pos < 16 {
                return Err(past().into());
            }
            (src.be64(pos + 8).map_err(truncated)?, 16)
        }
        0 => (parent_end - pos, 8),
        n => (u64::from(n), 8),
    };
    if size < header {
        return Err(FileErrorCode::CorruptContainer.into());
    }
    let end = pos
        .checked_add(size)
        .ok_or(FileErrorCode::CorruptContainer)?;
    if end > parent_end {
        return Err(past().into());
    }
    Ok(BoxHdr {
        typ,
        start: pos,
        body: pos + header,
        end,
    })
}

/// The boxes laid end to end in `[from, to)`.
fn children(src: &dyn Source, from: u64, to: u64) -> PResult<Vec<BoxHdr>> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos < to {
        let b = read_box(src, pos, to)?;
        pos = b.end;
        out.push(b);
    }
    Ok(out)
}

fn first<'a>(boxes: &'a [BoxHdr], typ: &[u8; 4]) -> Option<&'a BoxHdr> {
    boxes.iter().find(|b| &b.typ == typ)
}

/// A `uuid` box's 16-byte user type, if the box is one.
fn user_type(src: &dyn Source, b: &BoxHdr) -> PResult<Option<[u8; 16]>> {
    if &b.typ != b"uuid" {
        return Ok(None);
    }
    if b.end - b.body < 16 {
        return Err(FileErrorCode::CorruptContainer.into());
    }
    let id = src.read(b.body, 16).map_err(truncated)?;
    let mut out = [0u8; 16];
    out.copy_from_slice(&id);
    Ok(Some(out))
}

/// Reads `n` bytes at `off` inside box `b`; outside the box is `corrupt_container`.
fn inside(src: &dyn Source, b: &BoxHdr, off: u64, n: usize) -> PResult<Vec<u8>> {
    if !super::source::fits(off, n as u64, b.end - b.start) {
        return Err(FileErrorCode::CorruptContainer.into());
    }
    src.read(b.start + off, n).map_err(truncated)
}

fn be32(b: &[u8]) -> u64 {
    u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

pub(crate) fn parse_cr3(src: &dyn Source) -> PResult<RawParse> {
    let top = children(src, 0, src.len())?;
    let mut candidates = Vec::new();
    let mut exif = Exif::default();
    if let Some(moov) = first(&top, b"moov") {
        let kids = children(src, moov.body, moov.end)?;
        for b in &kids {
            if user_type(src, b)? == Some(CANON_UUID) {
                let canon = children(src, b.body + 16, b.end)?;
                exif = canon_exif(src, &canon)?;
                if let Some(thmb) = first(&canon, b"THMB") {
                    // Version at 8, flags 9 to 11, width 12, height 14, JPEG length 16, data 24.
                    let len = be32(&inside(src, thmb, 16, 4)?);
                    candidates.push(RawCandidate {
                        offset: thmb.start + 24,
                        length: len,
                        source: "cr3:thmb",
                    });
                }
                break;
            }
        }
        if let Some(trak) = first(&kids, b"trak")
            && let Some(found) = track_jpeg(src, trak)?
        {
            candidates.push(found);
        }
    }
    for b in &top {
        if user_type(src, b)? == Some(PREVIEW_UUID) {
            // After the UUID come 8 further bytes, then the PRVW box: width 14, height 16,
            // JPEG length 20, data 24.
            let at = b.body + 16 + 8;
            if at < b.end {
                let prvw = read_box(src, at, b.end)?;
                if &prvw.typ == b"PRVW" {
                    let len = be32(&inside(src, &prvw, 20, 4)?);
                    candidates.push(RawCandidate {
                        offset: prvw.start + 24,
                        length: len,
                        source: "cr3:prvw",
                    });
                }
            }
            break;
        }
    }
    Ok(RawParse {
        exif,
        candidates,
        ..RawParse::default()
    })
}

/// CMT1 is a TIFF structure whose first IFD is IFD0; CMT2 one whose first IFD is the Exif IFD.
fn canon_exif(src: &dyn Source, canon: &[BoxHdr]) -> PResult<Exif> {
    let block = |b: &BoxHdr| -> PResult<(Tiff, super::tiff::Ifd)> {
        let (t, _magic, off) = Tiff::header(src, b.body, b.end)?;
        let ifd = t.ifd(src, off, &mut Vec::new())?;
        Ok((t, ifd))
    };
    let cmt1 = first(canon, b"CMT1").map(&block).transpose()?;
    let cmt2 = first(canon, b"CMT2").map(&block).transpose()?;
    exif::from_ifds(
        src,
        cmt1.as_ref().map(|(tiff, ifd)| IfdRef { tiff, ifd }),
        cmt2.as_ref().map(|(tiff, ifd)| IfdRef { tiff, ifd }),
    )
}

/// Track 1: `trak/mdia/minf/stbl`, where `stsz` gives the JPEG's length (its sample size, or its
/// first entry when that is 0) and `co64` (or `stco`) its first entry the absolute offset.
fn track_jpeg(src: &dyn Source, trak: &BoxHdr) -> PResult<Option<RawCandidate>> {
    let mut parent = *trak;
    for name in [b"mdia", b"minf", b"stbl"] {
        let kids = children(src, parent.body, parent.end)?;
        match first(&kids, name) {
            Some(b) => parent = *b,
            None => return Ok(None),
        }
    }
    let stbl = children(src, parent.body, parent.end)?;
    let Some(stsz) = first(&stbl, b"stsz") else {
        return Ok(None);
    };
    let base = stsz.body - stsz.start;
    let fields = inside(src, stsz, base, 12)?;
    let (sample_size, count) = (be32(&fields[4..8]), be32(&fields[8..12]));
    let length = if sample_size != 0 {
        sample_size
    } else if count > 0 {
        be32(&inside(src, stsz, base + 12, 4)?)
    } else {
        return Ok(None);
    };
    let offset = if let Some(co64) = first(&stbl, b"co64") {
        let base = co64.body - co64.start;
        let f = inside(src, co64, base, 8)?;
        if be32(&f[4..8]) == 0 {
            return Ok(None);
        }
        let e = inside(src, co64, base + 8, 8)?;
        u64::from_be_bytes([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7]])
    } else if let Some(stco) = first(&stbl, b"stco") {
        let base = stco.body - stco.start;
        let f = inside(src, stco, base, 12)?;
        if be32(&f[4..8]) == 0 {
            return Ok(None);
        }
        be32(&f[8..12])
    } else {
        return Ok(None);
    };
    Ok(Some(RawCandidate {
        offset,
        length,
        source: "cr3:mdat-track1",
    }))
}

#[cfg(test)]
mod tests {
    use super::{CANON_UUID, PREVIEW_UUID};
    use crate::ingest::jpeg::tests::fake_jpeg;
    use crate::ingest::tiff::tests::{put, put_ifd};
    use crate::ingest::{FileErrorCode, Format, parse_bytes};

    fn bx(typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(typ);
        v.extend_from_slice(body);
        v
    }

    fn tiff_block(entries: &[(u16, u16, u32, u32)], data_at: usize, data: &[u8]) -> Vec<u8> {
        let mut v = b"II*\0\x08\0\0\0".to_vec();
        put_ifd(&mut v, 8, entries, 0);
        put(&mut v, data_at, data);
        v
    }

    /// A CR3 with a 160 x 120 THMB, a 1536 x 1024 PRVW and a 640 x 480 track-1 JPEG.
    pub(super) fn cr3() -> Vec<u8> {
        let thumb = fake_jpeg(160, 120, None);
        let prvw_jpeg = fake_jpeg(1536, 1024, None);
        let full = fake_jpeg(640, 480, None);
        let cmt1 = tiff_block(&[(0x010F, 2, 6, 100)], 100, b"Canon\0");
        let cmt2 = tiff_block(&[(0x8827, 3, 1, 800)], 100, &[]);
        let mut thmb = vec![0u8; 16];
        thmb[4..6].copy_from_slice(&160u16.to_be_bytes());
        thmb[6..8].copy_from_slice(&120u16.to_be_bytes());
        thmb[8..12].copy_from_slice(&(thumb.len() as u32).to_be_bytes());
        thmb.extend_from_slice(&thumb);
        let mut canon = CANON_UUID.to_vec();
        canon.extend(bx(b"CMT1", &cmt1));
        canon.extend(bx(b"CMT2", &cmt2));
        canon.extend(bx(b"THMB", &thmb));
        let ftyp = bx(b"ftyp", b"crx \0\0\0\x01crx isom");
        let mut prvw = vec![0u8; 16];
        prvw[12..16].copy_from_slice(&(prvw_jpeg.len() as u32).to_be_bytes());
        prvw.extend_from_slice(&prvw_jpeg);
        let mut preview_uuid = PREVIEW_UUID.to_vec();
        preview_uuid.extend_from_slice(&[0u8; 8]);
        preview_uuid.extend(bx(b"PRVW", &prvw));
        let preview_box = bx(b"uuid", &preview_uuid);
        // The track tables need the absolute offset of mdat's data, so build moov twice.
        let build_moov = |offset: u64| {
            let mut stsz = vec![0u8; 4];
            stsz.extend_from_slice(&(full.len() as u32).to_be_bytes());
            stsz.extend_from_slice(&1u32.to_be_bytes());
            let mut co64 = vec![0u8; 4];
            co64.extend_from_slice(&1u32.to_be_bytes());
            co64.extend_from_slice(&offset.to_be_bytes());
            let mut stbl = bx(b"stsz", &stsz);
            stbl.extend(bx(b"co64", &co64));
            let trak = bx(b"trak", &bx(b"mdia", &bx(b"minf", &bx(b"stbl", &stbl))));
            let mut moov = bx(b"uuid", &canon);
            moov.extend(trak);
            bx(b"moov", &moov)
        };
        let moov_len = build_moov(0).len();
        let mdat_data_at = (ftyp.len() + moov_len + preview_box.len() + 8) as u64;
        let mut file = ftyp;
        file.extend(build_moov(mdat_data_at));
        file.extend(preview_box);
        file.extend(bx(b"mdat", &full));
        file
    }

    #[test]
    fn finds_all_three_previews_and_the_exif() {
        let parsed = parse_bytes(Format::Cr3, &cr3()).unwrap();
        let sources: Vec<&str> = parsed.previews.iter().map(|p| p.source.as_str()).collect();
        assert_eq!(sources, ["cr3:prvw", "cr3:mdat-track1", "cr3:thmb"]);
        assert_eq!(parsed.exif.make.as_deref(), Some("Canon"));
        assert_eq!(parsed.exif.iso, Some(800));
    }

    #[test]
    fn mutated_cr3_files_never_panic() {
        crate::ingest::preview::assert_mutations_never_panic(&cr3());
    }

    #[test]
    fn truncated_and_corrupt_boxes() {
        let file = cr3();
        let half = &file[..file.len() / 2];
        assert_eq!(
            parse_bytes(Format::Cr3, half),
            Err(FileErrorCode::TruncatedFile)
        );
        let mut small = file.clone();
        // A box size smaller than its header.
        let ftyp_len = u32::from_be_bytes([file[0], file[1], file[2], file[3]]) as usize;
        small[ftyp_len..ftyp_len + 4].copy_from_slice(&4u32.to_be_bytes());
        assert_eq!(
            parse_bytes(Format::Cr3, &small),
            Err(FileErrorCode::CorruptContainer)
        );
        assert_eq!(
            parse_bytes(Format::Cr3, b"\0\0\0\x10ftypisom"),
            Err(FileErrorCode::UnsupportedFormat)
        );
    }
}
