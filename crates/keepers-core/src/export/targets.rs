//! What each editor reads (ADR-0005; the sources are in the module spec's Design notes): the
//! sidecar's name, whether JPEG and DNG frames get one, and how a colour label is written.
//!
//! | Target | Sidecar | JPEG and DNG | Label |
//! |---|---|---|---|
//! | `lightroom` | `<stem>.xmp` beside the primary, one per frame | not written (`embedded_only`) | `xmp:Label` by name |
//! | `captureone` | `<stem>.xmp` beside the primary, one per frame | written | `xmp:Label` by name |
//! | `darktable` | `<name>.<ext>.xmp` beside every file of the frame | written | `darktable:colorlabels` 0 to 4 |

use std::path::Path;

use super::Target;
use crate::ingest::Format;
use crate::journal::Label;

/// `xmp`: the XMP basic namespace, which holds `Rating` and `Label`.
pub(crate) const XMP_NS: &str = "http://ns.adobe.com/xap/1.0/";
/// `darktable`, as darktable itself writes it.
pub(crate) const DARKTABLE_NS: &str = "http://darktable.sf.net/";
/// `rdf`.
pub(crate) const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
/// `x`, the XMP packet wrapper.
pub(crate) const META_NS: &str = "adobe:ns:meta/";

impl Target {
    /// Whether frames whose primary has this format get no sidecar: Lightroom Classic reads
    /// JPEG metadata only from inside the file, and a DNG's sidecar only when it is newer than
    /// the file, which is too fragile to rely on.
    pub(crate) fn embedded_only(self, primary: Format) -> bool {
        self == Target::Lightroom && matches!(primary, Format::Jpeg | Format::Dng)
    }

    /// The sidecar names of a frame whose files have these names (primary first): `<stem>.xmp`
    /// of the primary for the Adobe targets, `<name>.xmp` of every file for darktable.
    pub(crate) fn sidecar_names(self, file_names: &[String]) -> Vec<String> {
        match self {
            Target::Lightroom | Target::CaptureOne => file_names
                .first()
                .map(|primary| vec![format!("{}.xmp", stem(primary))])
                .unwrap_or_default(),
            Target::Darktable => file_names.iter().map(|n| format!("{n}.xmp")).collect(),
        }
    }
}

/// A file name without its last extension (`IMG_0001.CR3` → `IMG_0001`).
pub(crate) fn stem(name: &str) -> &str {
    match Path::new(name).file_stem().and_then(|s| s.to_str()) {
        Some(s) if !s.is_empty() => s,
        _ => name,
    }
}

/// The label as Lightroom Classic and Capture One match it, by its English name.
pub(crate) fn adobe_label(label: Label) -> &'static str {
    match label {
        Label::Red => "Red",
        Label::Yellow => "Yellow",
        Label::Green => "Green",
        Label::Blue => "Blue",
        Label::Purple => "Purple",
    }
}

/// The label of an `xmp:Label` value, compared case-insensitively; `None` for any other name.
pub(crate) fn label_from_adobe(text: &str) -> Option<Label> {
    let text = text.trim();
    [
        Label::Red,
        Label::Yellow,
        Label::Green,
        Label::Blue,
        Label::Purple,
    ]
    .into_iter()
    .find(|&l| adobe_label(l).eq_ignore_ascii_case(text))
}

/// darktable's colour label number: red 0, yellow 1, green 2, blue 3, purple 4.
pub(crate) fn darktable_label(label: Label) -> u8 {
    match label {
        Label::Red => 0,
        Label::Yellow => 1,
        Label::Green => 2,
        Label::Blue => 3,
        Label::Purple => 4,
    }
}

/// The label of a darktable colour label number.
pub(crate) fn label_from_darktable(n: u8) -> Option<Label> {
    match n {
        0 => Some(Label::Red),
        1 => Some(Label::Yellow),
        2 => Some(Label::Green),
        3 => Some(Label::Blue),
        4 => Some(Label::Purple),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn sidecar_names_follow_the_table() {
        let pair = names(&["IMG_0001.CR3", "IMG_0001.JPG"]);
        assert_eq!(Target::Lightroom.sidecar_names(&pair), ["IMG_0001.xmp"]);
        assert_eq!(Target::CaptureOne.sidecar_names(&pair), ["IMG_0001.xmp"]);
        assert_eq!(
            Target::Darktable.sidecar_names(&pair),
            ["IMG_0001.CR3.xmp", "IMG_0001.JPG.xmp"]
        );
        assert_eq!(
            Target::Lightroom.sidecar_names(&names(&["IMG_0001 (2).CR3"])),
            ["IMG_0001 (2).xmp"]
        );
        assert_eq!(
            Target::Lightroom.sidecar_names(&names(&["a.b.nef"])),
            ["a.b.xmp"]
        );
        assert!(Target::Lightroom.sidecar_names(&[]).is_empty());
    }

    #[test]
    fn only_lightroom_skips_jpeg_and_dng() {
        for format in Format::ALL {
            let skipped = matches!(format, Format::Jpeg | Format::Dng);
            assert_eq!(
                Target::Lightroom.embedded_only(format),
                skipped,
                "{format:?}"
            );
            assert!(!Target::CaptureOne.embedded_only(format));
            assert!(!Target::Darktable.embedded_only(format));
        }
    }

    #[test]
    fn labels_map_both_ways() {
        let all = [
            Label::Red,
            Label::Yellow,
            Label::Green,
            Label::Blue,
            Label::Purple,
        ];
        for (n, label) in all.into_iter().enumerate() {
            assert_eq!(darktable_label(label), n as u8);
            assert_eq!(label_from_darktable(n as u8), Some(label));
            assert_eq!(label_from_adobe(adobe_label(label)), Some(label));
        }
        assert_eq!(adobe_label(Label::Green), "Green");
        assert_eq!(label_from_adobe(" purple "), Some(Label::Purple));
        assert_eq!(label_from_adobe("Orange"), None);
        assert_eq!(label_from_darktable(5), None);
    }
}
