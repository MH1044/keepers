//! New sidecars, byte for byte as the module spec's templates: UTF-8 without a BOM, LF line
//! ends, a final newline and `x:xmptk="Keepers XMP 1"`. Only the values change between variants;
//! a frame without a label has no label line (and, for darktable, no `xmlns:darktable` line, no
//! `darktable:colorlabels` element and no end tag for the Description).

use super::targets::{DARKTABLE_NS, META_NS, RDF_NS, XMP_NS, adobe_label, darktable_label};
use super::{OwnedProps, Target};

/// A new sidecar carrying `props` for `target`.
pub fn new_sidecar(props: &OwnedProps, target: Target) -> Vec<u8> {
    let mut s = String::with_capacity(512);
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str(&format!(
        "<x:xmpmeta xmlns:x=\"{META_NS}\" x:xmptk=\"Keepers XMP 1\">\n"
    ));
    s.push_str(&format!("  <rdf:RDF xmlns:rdf=\"{RDF_NS}\">\n"));
    s.push_str("    <rdf:Description rdf:about=\"\"\n");
    s.push_str(&format!("        xmlns:xmp=\"{XMP_NS}\"\n"));
    match (target, props.label) {
        (Target::Lightroom | Target::CaptureOne, Some(label)) => {
            s.push_str(&format!("        xmp:Rating=\"{}\"\n", props.rating));
            s.push_str(&format!("        xmp:Label=\"{}\"/>\n", adobe_label(label)));
        }
        (Target::Darktable, Some(label)) => {
            s.push_str(&format!("        xmlns:darktable=\"{DARKTABLE_NS}\"\n"));
            s.push_str(&format!("        xmp:Rating=\"{}\">\n", props.rating));
            s.push_str("      <darktable:colorlabels>\n");
            s.push_str("        <rdf:Seq>\n");
            s.push_str(&format!(
                "          <rdf:li>{}</rdf:li>\n",
                darktable_label(label)
            ));
            s.push_str("        </rdf:Seq>\n");
            s.push_str("      </darktable:colorlabels>\n");
            s.push_str("    </rdf:Description>\n");
        }
        (_, None) => {
            s.push_str(&format!("        xmp:Rating=\"{}\"/>\n", props.rating));
        }
    }
    s.push_str("  </rdf:RDF>\n");
    s.push_str("</x:xmpmeta>\n");
    s.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Label;

    /// The Adobe template of the module spec: a pick with 0 stars and a green label.
    const ADOBE: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Keepers XMP 1\">
  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
    <rdf:Description rdf:about=\"\"
        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
        xmp:Rating=\"1\"
        xmp:Label=\"Green\"/>
  </rdf:RDF>
</x:xmpmeta>
";

    /// The darktable template of the module spec, the same frame.
    const DARKTABLE: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Keepers XMP 1\">
  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
    <rdf:Description rdf:about=\"\"
        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
        xmlns:darktable=\"http://darktable.sf.net/\"
        xmp:Rating=\"1\">
      <darktable:colorlabels>
        <rdf:Seq>
          <rdf:li>2</rdf:li>
        </rdf:Seq>
      </darktable:colorlabels>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
";

    const GREEN_PICK: OwnedProps = OwnedProps {
        rating: 1,
        label: Some(Label::Green),
    };

    #[test]
    fn the_templates_are_byte_exact() {
        assert_eq!(
            String::from_utf8(new_sidecar(&GREEN_PICK, Target::Lightroom)).unwrap(),
            ADOBE
        );
        assert_eq!(
            new_sidecar(&GREEN_PICK, Target::CaptureOne),
            ADOBE.as_bytes()
        );
        assert_eq!(
            String::from_utf8(new_sidecar(&GREEN_PICK, Target::Darktable)).unwrap(),
            DARKTABLE
        );
        for target in [Target::Lightroom, Target::Darktable] {
            let bytes = new_sidecar(&GREEN_PICK, target);
            assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]), "no BOM");
            assert!(!bytes.contains(&b'\r'), "LF only");
            assert!(bytes.ends_with(b"</x:xmpmeta>\n"), "a final newline");
        }
    }

    #[test]
    fn the_no_label_variants_drop_their_label_lines() {
        let reject = OwnedProps {
            rating: -1,
            label: None,
        };
        let adobe = ADOBE.replace(
            "        xmp:Rating=\"1\"\n        xmp:Label=\"Green\"/>\n",
            "        xmp:Rating=\"-1\"/>\n",
        );
        assert_eq!(
            String::from_utf8(new_sidecar(&reject, Target::Lightroom)).unwrap(),
            adobe
        );
        let darktable = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Keepers XMP 1\">
  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
    <rdf:Description rdf:about=\"\"
        xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
        xmp:Rating=\"-1\"/>
  </rdf:RDF>
</x:xmpmeta>
";
        assert_eq!(
            String::from_utf8(new_sidecar(&reject, Target::Darktable)).unwrap(),
            darktable
        );
    }

    #[test]
    fn only_the_values_change_between_variants() {
        let red_reject = OwnedProps {
            rating: 0,
            label: Some(Label::Red),
        };
        assert_eq!(
            String::from_utf8(new_sidecar(&red_reject, Target::Lightroom)).unwrap(),
            ADOBE
                .replace("Rating=\"1\"", "Rating=\"0\"")
                .replace("Green", "Red")
        );
        let purple_five = OwnedProps {
            rating: 5,
            label: Some(Label::Purple),
        };
        assert_eq!(
            String::from_utf8(new_sidecar(&purple_five, Target::Darktable)).unwrap(),
            DARKTABLE
                .replace("Rating=\"1\"", "Rating=\"5\"")
                .replace("<rdf:li>2<", "<rdf:li>4<")
        );
    }
}
