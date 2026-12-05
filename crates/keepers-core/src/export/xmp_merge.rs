//! Merging into an existing sidecar by splicing bytes (the module spec's "XMP merge rules").
//!
//! The sidecar is read once with `quick-xml`'s namespace-aware reader to find where each owned
//! property sits; the output is the input with only those byte ranges replaced and the absent
//! properties inserted. Everything else (foreign namespaces, comments, whitespace, attribute
//! order, quotes, line ends) is copied byte for byte. Matching is by namespace URI and local
//! name, whatever the prefix.
//!
//! Owned: `xmp:Rating` always; `xmp:Label` (Adobe targets) or `darktable:colorlabels`
//! (darktable) when the frame has a label. A sidecar that is not well-formed (not UTF-8, a read
//! error, a start tag left open, or no `rdf:RDF` with an `rdf:Description` in it) is
//! [`XmpError::Unreadable`] and is left untouched.

use std::fmt;
use std::ops::Range;

use quick_xml::events::Event;
use quick_xml::name::{Namespace, PrefixDeclaration, QName, ResolveResult};
use quick_xml::reader::NsReader;

use super::targets::{
    DARKTABLE_NS, RDF_NS, XMP_NS, adobe_label, darktable_label, label_from_adobe,
    label_from_darktable,
};
use super::{OwnedProps, Target};

/// The UTF-8 byte order mark, kept in front of the output when the input has it.
const BOM: &str = "\u{feff}";

/// A sidecar Keepers cannot read as XMP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XmpError {
    /// Not UTF-8, not well-formed XML, or without an `rdf:RDF` holding an `rdf:Description`.
    Unreadable,
}

impl fmt::Display for XmpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the sidecar is not valid XMP")
    }
}

impl std::error::Error for XmpError {}

/// The properties Keepers owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prop {
    Rating,
    Label,
    ColorLabels,
}

impl Prop {
    fn of(ns: &str, local: &str) -> Option<Prop> {
        match (ns, local) {
            (XMP_NS, "Rating") => Some(Prop::Rating),
            (XMP_NS, "Label") => Some(Prop::Label),
            (DARKTABLE_NS, "colorlabels") => Some(Prop::ColorLabels),
            _ => None,
        }
    }
}

/// A prefix for a namespace at an element: one already bound to it, or one to declare.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Prefix {
    /// Bound in scope; empty for the default namespace (element names only).
    Bound(String),
    /// Not bound: declare this one.
    Declare(String),
}

impl Prefix {
    fn name(&self) -> &str {
        match self {
            Prefix::Bound(p) | Prefix::Declare(p) => p,
        }
    }
}

/// `prefix:local`, or `local` for an empty prefix.
fn qualified(prefix: &str, local: &str) -> String {
    if prefix.is_empty() {
        local.to_string()
    } else {
        format!("{prefix}:{local}")
    }
}

/// An owned property written as an attribute.
#[derive(Debug)]
struct AttrHit {
    prop: Prop,
    /// The bytes between the quotes.
    value: Range<usize>,
}

/// An owned property written as an element.
#[derive(Debug)]
struct ElemHit {
    prop: Prop,
    /// Where its start tag begins (document order).
    at: usize,
    /// Its qualified name as written.
    qname: String,
    /// The `/>` of a self-closing element; `None` for a start tag.
    slash: Option<Range<usize>>,
    /// The bytes between its start and end tags (empty at the `/>` of a self-closing one).
    content: Range<usize>,
    /// Whether an element is nested inside it.
    has_children: bool,
    /// The spaces and tabs that start the line of its `<`.
    indent: String,
    /// The `rdf` prefix in scope at it.
    rdf: Prefix,
    /// The text of the first `rdf:li` inside it, for reading back a colour label.
    first_li: Option<String>,
}

/// The first `rdf:Description`, where absent properties are added.
#[derive(Debug)]
struct Description {
    qname: String,
    /// Right after its last attribute's closing quote, or after its name.
    attrs_end: usize,
    /// Right after its start tag's `>`; the position of `/>` for a self-closing one.
    tag_end: usize,
    /// The `/>` of a self-closing Description.
    slash: Option<Range<usize>>,
    indent: String,
    xmp: Prefix,
    darktable: Prefix,
    rdf: Prefix,
}

/// What a sidecar holds of Keepers' properties, with their byte positions.
#[derive(Debug)]
struct Scanned {
    attrs: Vec<AttrHit>,
    elems: Vec<ElemHit>,
    description: Description,
}

/// An element still open while scanning.
struct Open {
    /// Its index in `elems` when it is an owned property.
    owned: Option<usize>,
    is_rdf: bool,
    /// Collecting the text of the first `rdf:li` of the owned element with this index.
    li_of: Option<usize>,
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

/// A tag's attributes: each qualified name with the range of its value.
type TagAttributes<'a> = Vec<(&'a str, Range<usize>)>;

/// The attributes of a start or empty tag `raw` (from `<` to `>`): the end of its name and each
/// attribute's qualified name with the range of its value, both relative to `raw`. `None` when
/// the tag is not written as XML requires (the reader has usually refused it already).
fn tag_attributes(raw: &str) -> Option<(usize, TagAttributes<'_>)> {
    let b = raw.as_bytes();
    let mut i = 1;
    while i < b.len() && !is_space(b[i]) && b[i] != b'/' && b[i] != b'>' {
        i += 1;
    }
    let name_end = i;
    let mut out = Vec::new();
    loop {
        while i < b.len() && is_space(b[i]) {
            i += 1;
        }
        if i >= b.len() || b[i] == b'/' || b[i] == b'>' {
            break;
        }
        let key_start = i;
        while i < b.len() && !is_space(b[i]) && b[i] != b'=' {
            i += 1;
        }
        let key = &raw[key_start..i];
        while i < b.len() && is_space(b[i]) {
            i += 1;
        }
        if b.get(i) != Some(&b'=') {
            return None;
        }
        i += 1;
        while i < b.len() && is_space(b[i]) {
            i += 1;
        }
        let quote = *b.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        i += 1;
        let value_start = i;
        while i < b.len() && b[i] != quote {
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        out.push((key, value_start..i));
        i += 1;
    }
    Some((name_end, out))
}

/// The spaces and tabs at the start of the line that holds `pos`.
fn line_indent(text: &str, pos: usize) -> String {
    let line_start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    text[line_start..pos]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// The named prefixes in scope, innermost binding of each, with their namespaces; the default
/// namespace, if any.
fn bindings<R>(reader: &NsReader<R>) -> (Vec<(String, String)>, Option<String>) {
    let mut named = Vec::new();
    let mut default = None;
    for (prefix, Namespace(ns)) in reader.resolver().bindings() {
        match prefix {
            PrefixDeclaration::Named(p) => named.push((p.to_string(), ns.to_string())),
            PrefixDeclaration::Default => default = Some(ns.to_string()),
        }
    }
    (named, default)
}

/// The prefix to use for `ns` at the current element: `preferred` when it is bound to `ns`, else
/// another prefix bound to it (the innermost), else (for element names only) nothing when `ns`
/// is the default namespace; otherwise `preferred` to declare, or `preferred2`, `preferred3`, …
/// when `preferred` is bound to another namespace.
fn prefix_for(
    named: &[(String, String)],
    default: Option<&str>,
    ns: &str,
    preferred: &str,
    for_elements: bool,
) -> Prefix {
    let bound_to = |p: &str| named.iter().find(|(name, _)| name == p).map(|(_, n)| n);
    if bound_to(preferred).is_some_and(|n| n == ns) {
        return Prefix::Bound(preferred.to_string());
    }
    if let Some((p, _)) = named.iter().rev().find(|(_, n)| n == ns) {
        return Prefix::Bound(p.clone());
    }
    if for_elements && default == Some(ns) {
        return Prefix::Bound(String::new());
    }
    let mut candidate = preferred.to_string();
    let mut n = 2;
    while bound_to(&candidate).is_some() {
        candidate = format!("{preferred}{n}");
        n += 1;
    }
    Prefix::Declare(candidate)
}

fn resolved<'r>(result: ResolveResult<'r>) -> Option<&'r str> {
    match result {
        ResolveResult::Bound(Namespace(ns)) => Some(ns),
        _ => None,
    }
}

/// Reads `text` (without a BOM) and finds every owned property and the first Description.
fn scan(text: &str) -> Result<Scanned, XmpError> {
    let unreadable = |_| XmpError::Unreadable;
    let mut reader = NsReader::from_str(text);
    {
        let config = reader.config_mut();
        config.check_end_names = true;
        config.check_comments = true;
        config.allow_unmatched_ends = false;
        config.expand_empty_elements = false;
        config.trim_text(false);
    }
    let mut attrs = Vec::new();
    let mut elems: Vec<ElemHit> = Vec::new();
    let mut description: Option<Description> = None;
    let mut stack: Vec<Open> = Vec::new();
    let mut open_rdf = 0usize;
    let mut description_in_rdf = false;
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(unreadable)?;
        let end = reader.buffer_position() as usize;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(event, Event::Empty(_));
                for attribute in e.attributes() {
                    attribute.map_err(|_| XmpError::Unreadable)?;
                }
                let raw = text.get(start..end).ok_or(XmpError::Unreadable)?;
                let (name_end, tag_attrs) = tag_attributes(raw).ok_or(XmpError::Unreadable)?;
                let (element_ns, local) = reader.resolver().resolve_element(e.name());
                let element_ns = resolved(element_ns).unwrap_or("");
                let local = local.into_inner();
                for (key, value) in &tag_attrs {
                    let (ns, attr_local) = reader.resolver().resolve_attribute(QName(key));
                    if let Some(prop) =
                        resolved(ns).and_then(|ns| Prop::of(ns, attr_local.into_inner()))
                    {
                        attrs.push(AttrHit {
                            prop,
                            value: start + value.start..start + value.end,
                        });
                    }
                }
                // Every owned element still open now has a child element.
                for open in &stack {
                    if let Some(i) = open.owned {
                        elems[i].has_children = true;
                    }
                }
                let slash = empty.then(|| end - 2..end);
                let is_rdf = element_ns == RDF_NS && local == "RDF";
                let is_description = element_ns == RDF_NS && local == "Description";
                if is_description && open_rdf > 0 {
                    description_in_rdf = true;
                }
                let (named, default) = if is_description || element_ns == DARKTABLE_NS {
                    bindings(&reader)
                } else {
                    (Vec::new(), None)
                };
                if is_description && description.is_none() {
                    let attrs_end = tag_attrs.last().map_or(name_end, |(_, v)| v.end + 1);
                    description = Some(Description {
                        qname: raw[1..name_end].to_string(),
                        attrs_end: start + attrs_end,
                        tag_end: if empty { end - 2 } else { end },
                        slash: slash.clone(),
                        indent: line_indent(text, start),
                        xmp: prefix_for(&named, default.as_deref(), XMP_NS, "xmp", false),
                        darktable: prefix_for(
                            &named,
                            default.as_deref(),
                            DARKTABLE_NS,
                            "darktable",
                            false,
                        ),
                        rdf: prefix_for(&named, default.as_deref(), RDF_NS, "rdf", true),
                    });
                }
                let owned = Prop::of(element_ns, local).map(|prop| {
                    elems.push(ElemHit {
                        prop,
                        at: start,
                        qname: raw[1..name_end].to_string(),
                        content: if empty { end - 2..end - 2 } else { end..end },
                        slash,
                        has_children: false,
                        indent: line_indent(text, start),
                        rdf: prefix_for(&named, default.as_deref(), RDF_NS, "rdf", true),
                        first_li: None,
                    });
                    elems.len() - 1
                });
                // The first `rdf:li` inside an open colour label element: its text is read back.
                let li_of = (element_ns == RDF_NS && local == "li")
                    .then(|| {
                        stack.iter().rev().find_map(|o| {
                            o.owned.filter(|&i| {
                                elems[i].prop == Prop::ColorLabels && elems[i].first_li.is_none()
                            })
                        })
                    })
                    .flatten();
                if let (Some(i), true) = (li_of, empty) {
                    elems[i].first_li = Some(String::new());
                }
                if !empty {
                    if is_rdf {
                        open_rdf += 1;
                    }
                    stack.push(Open {
                        owned,
                        is_rdf,
                        li_of: li_of.inspect(|&i| elems[i].first_li = Some(String::new())),
                    });
                }
            }
            Event::End(_) => {
                let open = stack.pop().ok_or(XmpError::Unreadable)?;
                if open.is_rdf {
                    open_rdf -= 1;
                }
                if let Some(i) = open.owned {
                    elems[i].content.end = start;
                }
            }
            Event::Text(_) | Event::GeneralRef(_) | Event::CData(_) => {
                if let Some(i) = stack.last().and_then(|o| o.li_of) {
                    let raw = text.get(start..end).ok_or(XmpError::Unreadable)?;
                    if let Some(li) = elems[i].first_li.as_mut() {
                        li.push_str(raw);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() || !description_in_rdf {
        return Err(XmpError::Unreadable);
    }
    Ok(Scanned {
        attrs,
        elems,
        description: description.ok_or(XmpError::Unreadable)?,
    })
}

/// Splits off a UTF-8 byte order mark; `Unreadable` for bytes that are not UTF-8.
fn decode(bytes: &[u8]) -> Result<(&str, &str), XmpError> {
    let text = std::str::from_utf8(bytes).map_err(|_| XmpError::Unreadable)?;
    Ok(match text.strip_prefix(BOM) {
        Some(rest) => (BOM, rest),
        None => ("", text),
    })
}

/// Whether `bytes` is a sidecar Keepers can merge into.
pub(crate) fn is_readable(bytes: &[u8]) -> bool {
    decode(bytes).and_then(|(_, text)| scan(text)).is_ok()
}

/// One replacement: `range` of the input becomes `text` (an insertion when the range is empty).
struct Edit {
    range: Range<usize>,
    text: String,
}

/// The `rdf:Seq` block of a colour label, indented under an element whose line starts with
/// `indent`: `\n{e}  <rdf:Seq>\n{e}    <rdf:li>N</rdf:li>\n{e}  </rdf:Seq>\n{e}`.
fn seq_block(indent: &str, rdf: &Prefix, n: u8) -> String {
    let seq = qualified(rdf.name(), "Seq");
    let li = qualified(rdf.name(), "li");
    let declare = match rdf {
        Prefix::Declare(p) => format!(" xmlns:{p}=\"{RDF_NS}\""),
        Prefix::Bound(_) => String::new(),
    };
    format!(
        "\n{indent}  <{seq}{declare}>\n{indent}    <{li}>{n}</{li}>\n{indent}  </{seq}>\n{indent}"
    )
}

/// Merges `props` into an existing sidecar for `target` by the module spec's five rules; every
/// byte that is not an owned value, or an addition, is copied unchanged.
pub fn merge_sidecar(
    existing: &[u8],
    props: &OwnedProps,
    target: Target,
) -> Result<Vec<u8>, XmpError> {
    let (bom, text) = decode(existing)?;
    let scanned = scan(text)?;
    let darktable = target == Target::Darktable;
    let label = props.label;
    let owns = |prop: Prop| match prop {
        Prop::Rating => true,
        Prop::Label => !darktable && label.is_some(),
        Prop::ColorLabels => darktable && label.is_some(),
    };
    let rating = props.rating.to_string();
    let value_of = |prop: Prop| -> String {
        match (prop, label) {
            (Prop::Rating, _) => rating.clone(),
            (Prop::Label, Some(l)) => adobe_label(l).to_string(),
            (Prop::ColorLabels, Some(l)) => darktable_label(l).to_string(),
            _ => String::new(),
        }
    };

    let mut edits: Vec<Edit> = Vec::new();
    // Rule 3: every occurrence as an attribute has only the bytes between its quotes replaced.
    for hit in scanned.attrs.iter().filter(|h| owns(h.prop)) {
        edits.push(Edit {
            range: hit.value.clone(),
            text: value_of(hit.prop),
        });
    }
    // Rule 3: as an element, only its text changes; a colour label's content becomes the
    // `rdf:Seq` block. A self-closing one becomes a start tag, that content and an end tag.
    for hit in scanned.elems.iter().filter(|h| owns(h.prop)) {
        let content = match hit.prop {
            Prop::ColorLabels => match label {
                Some(l) => seq_block(&hit.indent, &hit.rdf, darktable_label(l)),
                None => continue,
            },
            // A simple property with element children is not one Keepers can read: left alone.
            _ if hit.has_children => continue,
            prop => value_of(prop),
        };
        match &hit.slash {
            Some(slash) => edits.push(Edit {
                range: slash.clone(),
                text: format!(">{content}</{}>", hit.qname),
            }),
            None => edits.push(Edit {
                range: hit.content.clone(),
                text: content,
            }),
        }
    }

    // Rules 4 and 5: absent properties are added to the first Description.
    let present = |prop: Prop| {
        scanned.attrs.iter().any(|h| h.prop == prop) || scanned.elems.iter().any(|h| h.prop == prop)
    };
    let d = &scanned.description;
    let add_rating = !present(Prop::Rating);
    let add_label = !darktable && label.is_some() && !present(Prop::Label);
    let add_colorlabels = darktable && label.is_some() && !present(Prop::ColorLabels);
    let mut added = String::new();
    if let (true, Prefix::Declare(p)) = (add_rating || add_label, &d.xmp) {
        added.push_str(&format!(" xmlns:{p}=\"{XMP_NS}\""));
    }
    if let (true, Prefix::Declare(p)) = (add_colorlabels, &d.darktable) {
        added.push_str(&format!(" xmlns:{p}=\"{DARKTABLE_NS}\""));
    }
    if add_rating {
        added.push_str(&format!(
            " {}=\"{rating}\"",
            qualified(d.xmp.name(), "Rating")
        ));
    }
    if add_label {
        added.push_str(&format!(
            " {}=\"{}\"",
            qualified(d.xmp.name(), "Label"),
            value_of(Prop::Label)
        ));
    }
    if !added.is_empty() {
        edits.push(Edit {
            range: d.attrs_end..d.attrs_end,
            text: added,
        });
    }
    if let (true, Some(l)) = (add_colorlabels, label) {
        let e = &d.indent;
        let element = qualified(d.darktable.name(), "colorlabels");
        let block = format!(
            "{e}  <{element}>{}</{element}>",
            seq_block(&format!("{e}  "), &d.rdf, darktable_label(l))
        );
        match &d.slash {
            Some(slash) => edits.push(Edit {
                range: slash.clone(),
                text: format!(">\n{block}\n{e}</{}>", d.qname),
            }),
            None => edits.push(Edit {
                range: d.tag_end..d.tag_end,
                text: format!("\n{block}"),
            }),
        }
    }

    // Apply in order; an edit inside one already applied (an owned property nested in a colour
    // label whose content is replaced) is dropped.
    edits.sort_by_key(|e| (e.range.start, e.range.end));
    let mut out = String::with_capacity(existing.len() + 256);
    out.push_str(bom);
    let mut copied = 0usize;
    for edit in &edits {
        if edit.range.start < copied {
            continue;
        }
        out.push_str(&text[copied..edit.range.start]);
        out.push_str(&edit.text);
        copied = edit.range.end;
    }
    out.push_str(&text[copied..]);
    Ok(out.into_bytes())
}

/// Rating and label read back from a sidecar (owned properties only), for round trips and tests:
/// the first `xmp:Rating` in document order (0 when there is none or it is not a number), and
/// the first `xmp:Label` (Adobe targets) or the first colour label of `darktable:colorlabels`.
pub fn read_owned(bytes: &[u8], target: Target) -> Result<OwnedProps, XmpError> {
    let (_, text) = decode(bytes)?;
    let scanned = scan(text)?;
    // Every occurrence of a property as (position, text), in document order.
    let values = |prop: Prop| -> Vec<(usize, String)> {
        let mut found: Vec<(usize, String)> = scanned
            .attrs
            .iter()
            .filter(|h| h.prop == prop)
            .map(|h| (h.value.start, text[h.value.clone()].to_string()))
            .collect();
        found.extend(
            scanned
                .elems
                .iter()
                .filter(|h| h.prop == prop && (prop == Prop::ColorLabels || !h.has_children))
                .map(|h| {
                    let value = match prop {
                        Prop::ColorLabels => h.first_li.clone().unwrap_or_default(),
                        _ => text[h.content.clone()].to_string(),
                    };
                    (h.at, value)
                }),
        );
        found.sort_by_key(|(at, _)| *at);
        found
    };
    let rating = values(Prop::Rating)
        .first()
        .and_then(|(_, v)| v.trim().parse::<i8>().ok())
        .unwrap_or(0);
    let label = match target {
        Target::Darktable => values(Prop::ColorLabels)
            .first()
            .and_then(|(_, v)| v.trim().parse::<u8>().ok())
            .and_then(label_from_darktable),
        Target::Lightroom | Target::CaptureOne => values(Prop::Label)
            .first()
            .and_then(|(_, v)| label_from_adobe(v)),
    };
    Ok(OwnedProps { rating, label })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::new_sidecar;
    use crate::journal::Label;

    fn merge(input: &str, rating: i8, label: Option<Label>, target: Target) -> String {
        String::from_utf8(
            merge_sidecar(input.as_bytes(), &OwnedProps { rating, label }, target).unwrap(),
        )
        .unwrap()
    }

    /// A sidecar as Lightroom Classic writes one: a develop block, keywords, a comment and the
    /// rating as an attribute.
    const LIGHTROOM: &str =
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core 7.0-c000\">
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
  <!-- written by hand for a test -->
  <rdf:Description rdf:about=\"\"
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
    xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"
    xmp:Rating='3'
    crs:Exposure2012=\"+0.35\"
    crs:WhiteBalance=\"As Shot\">
   <dc:subject>
    <rdf:Bag>
     <rdf:li>wedding</rdf:li>
    </rdf:Bag>
   </dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
";

    #[test]
    fn rule_3_an_attribute_has_only_its_value_replaced() {
        let out = merge(LIGHTROOM, 4, None, Target::Lightroom);
        assert_eq!(out, LIGHTROOM.replace("xmp:Rating='3'", "xmp:Rating='4'"));
        // The same with a label: the absent label is added after the last attribute.
        let out = merge(LIGHTROOM, 4, Some(Label::Green), Target::Lightroom);
        assert_eq!(
            out,
            LIGHTROOM
                .replace("xmp:Rating='3'", "xmp:Rating='4'")
                .replace(
                    "crs:WhiteBalance=\"As Shot\">",
                    "crs:WhiteBalance=\"As Shot\" xmp:Label=\"Green\">"
                )
        );
    }

    #[test]
    fn rule_3_matches_by_namespace_whatever_the_prefix() {
        let input = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><r:RDF xmlns:r=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><r:Description r:about=\"\" xmlns:basic=\"http://ns.adobe.com/xap/1.0/\" basic:Rating=\"2\" basic:Label=\"Red\" other:Rating=\"9\" xmlns:other=\"urn:other\"/></r:RDF></x:xmpmeta>";
        let out = merge(input, 5, Some(Label::Blue), Target::CaptureOne);
        assert_eq!(
            out,
            input
                .replace("basic:Rating=\"2\"", "basic:Rating=\"5\"")
                .replace("basic:Label=\"Red\"", "basic:Label=\"Blue\"")
        );
    }

    #[test]
    fn rule_3_an_element_has_only_its_text_replaced() {
        let input = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">
  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
    <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">
      <xmp:Rating>2</xmp:Rating>
      <xmp:Label>Yellow</xmp:Label>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
";
        let out = merge(input, 3, None, Target::Lightroom);
        assert_eq!(
            out,
            input.replace(">2<", ">3<"),
            "the label is not owned without one"
        );
        let out = merge(input, 3, Some(Label::Purple), Target::Lightroom);
        assert_eq!(
            out,
            input.replace(">2<", ">3<").replace(">Yellow<", ">Purple<")
        );
        // A self-closing element becomes a start tag, the value and an end tag.
        let empty = input.replace("<xmp:Rating>2</xmp:Rating>", "<xmp:Rating />");
        let out = merge(&empty, 1, None, Target::Lightroom);
        assert_eq!(out, input.replace(">2<", " >1<"));
    }

    #[test]
    fn rule_3_a_colour_label_element_gets_the_seq_block() {
        let input = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">
  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
    <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
        xmlns:darktable=\"http://darktable.sf.net/\" xmp:Rating=\"1\">
\t <darktable:colorlabels><rdf:Seq><rdf:li>0</rdf:li><rdf:li>3</rdf:li></rdf:Seq></darktable:colorlabels>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
";
        let out = merge(input, 2, Some(Label::Green), Target::Darktable);
        let block = "<darktable:colorlabels>\n\t   <rdf:Seq>\n\t     <rdf:li>2</rdf:li>\n\t   </rdf:Seq>\n\t </darktable:colorlabels>";
        assert_eq!(
            out,
            input
                .replace("xmp:Rating=\"1\"", "xmp:Rating=\"2\"")
                .replace(
                    "<darktable:colorlabels><rdf:Seq><rdf:li>0</rdf:li><rdf:li>3</rdf:li></rdf:Seq></darktable:colorlabels>",
                    block
                )
        );
        assert_eq!(
            read_owned(out.as_bytes(), Target::Darktable).unwrap(),
            OwnedProps {
                rating: 2,
                label: Some(Label::Green)
            }
        );
        // A self-closing one becomes the start tag, that content and the end tag.
        let empty = input.replace(
            "<darktable:colorlabels><rdf:Seq><rdf:li>0</rdf:li><rdf:li>3</rdf:li></rdf:Seq></darktable:colorlabels>",
            "<darktable:colorlabels/>",
        );
        let out = merge(&empty, 1, Some(Label::Green), Target::Darktable);
        assert_eq!(
            out,
            empty.replace("<darktable:colorlabels/>", block),
            "only the element changes"
        );
    }

    #[test]
    fn rule_4_an_absent_rating_is_added_with_its_declaration() {
        // No xmp namespace at all, only crs attributes.
        let input = "<?xml version=\"1.0\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">
  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
    <rdf:Description rdf:about=\"\"
        xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"
        crs:Version=\"15.0\"
        crs:Sharpness=\"40\" >
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
";
        let out = merge(input, 1, Some(Label::Red), Target::Lightroom);
        assert_eq!(
            out,
            input.replace(
                "crs:Sharpness=\"40\" >",
                "crs:Sharpness=\"40\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"1\" xmp:Label=\"Red\" >"
            )
        );
        // `xmp` bound to another namespace: `xmp2` is declared.
        let taken = input.replace("xmlns:crs=", "xmlns:xmp=\"urn:not-xmp\" xmlns:crs=");
        let out = merge(&taken, 0, None, Target::Lightroom);
        assert_eq!(
            out,
            taken.replace(
                "crs:Sharpness=\"40\" >",
                "crs:Sharpness=\"40\" xmlns:xmp2=\"http://ns.adobe.com/xap/1.0/\" xmp2:Rating=\"0\" >"
            )
        );
        // A prefix already bound to the namespace (on an ancestor) is used, without a declaration.
        let bound = input.replace(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">",
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" xmlns:b=\"http://ns.adobe.com/xap/1.0/\">",
        );
        let out = merge(&bound, 5, None, Target::Lightroom);
        assert_eq!(
            out,
            bound.replace(
                "crs:Sharpness=\"40\" >",
                "crs:Sharpness=\"40\" b:Rating=\"5\" >"
            )
        );
    }

    #[test]
    fn rule_4_a_description_without_attributes_gets_them_after_its_name() {
        let input = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:RDF><rdf:Description/></rdf:RDF></x:xmpmeta>";
        let out = merge(input, -1, None, Target::Darktable);
        assert_eq!(
            out,
            input.replace(
                "<rdf:Description/>",
                "<rdf:Description xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"-1\"/>"
            )
        );
    }

    #[test]
    fn rule_5_an_absent_colour_label_opens_a_self_closing_description() {
        let input = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"XMP Core 4.4.0-Exiv2\">
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
  <rdf:Description rdf:about=\"\"
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
    xmlns:darktable=\"http://darktable.sf.net/\"
    xmp:Rating=\"1\"
    darktable:xmp_version=\"5\"
    darktable:raw_params=\"0\" />
 </rdf:RDF>
</x:xmpmeta>
";
        let out = merge(input, 2, Some(Label::Green), Target::Darktable);
        let expected = input
            .replace("xmp:Rating=\"1\"", "xmp:Rating=\"2\"")
            .replace(
                "darktable:raw_params=\"0\" />",
                "darktable:raw_params=\"0\" >
    <darktable:colorlabels>
      <rdf:Seq>
        <rdf:li>2</rdf:li>
      </rdf:Seq>
    </darktable:colorlabels>
  </rdf:Description>",
            );
        assert_eq!(out, expected);
        // An open Description gets the block as its first child; the namespace is declared.
        let open = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">
  <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
    <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"3\">
      <xmp:Other>x</xmp:Other>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>
";
        let out = merge(open, 3, Some(Label::Red), Target::Darktable);
        assert_eq!(
            out,
            open.replace(
                "xmp:Rating=\"3\">\n",
                "xmp:Rating=\"3\" xmlns:darktable=\"http://darktable.sf.net/\">
      <darktable:colorlabels>
        <rdf:Seq>
          <rdf:li>0</rdf:li>
        </rdf:Seq>
      </darktable:colorlabels>
"
            )
        );
    }

    #[test]
    fn a_sidecar_that_is_not_well_formed_is_unreadable() {
        for bad in [
            "",
            "not xml at all",
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description/></rdf:RDF>",
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"></y:xmpmeta>",
            "<a xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:RDF/></a>",
            "<a xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description/><rdf:RDF></rdf:RDF></a>",
            "<a xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:RDF><rdf:Description a=\"1\" a=\"2\"/></rdf:RDF></a>",
            "<a xmlns:rdf=\"urn:not-rdf\"><rdf:RDF><rdf:Description/></rdf:RDF></a>",
        ] {
            let props = OwnedProps {
                rating: 1,
                label: None,
            };
            assert_eq!(
                merge_sidecar(bad.as_bytes(), &props, Target::Lightroom),
                Err(XmpError::Unreadable),
                "{bad:?}"
            );
            assert!(!is_readable(bad.as_bytes()));
        }
        let not_utf8 = [0x3C, 0x61, 0xFF, 0x3E];
        assert!(!is_readable(&not_utf8));
    }

    #[test]
    fn a_byte_order_mark_and_crlf_lines_are_kept() {
        let input = "\u{feff}<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\r\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\r\n  <rdf:Description xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"2\"/>\r\n </rdf:RDF>\r\n</x:xmpmeta>\r\n";
        let out = merge(input, 4, None, Target::Lightroom);
        assert_eq!(out, input.replace("\"2\"", "\"4\""));
    }

    #[test]
    fn merging_twice_gives_the_same_bytes_and_new_sidecars_merge_to_themselves() {
        for target in [Target::Lightroom, Target::CaptureOne, Target::Darktable] {
            for label in [None, Some(Label::Green), Some(Label::Purple)] {
                let props = OwnedProps { rating: 3, label };
                let fresh = new_sidecar(&props, target);
                assert_eq!(merge_sidecar(&fresh, &props, target).unwrap(), fresh);
                let other = OwnedProps {
                    rating: -1,
                    label: Some(Label::Red),
                };
                let once = merge_sidecar(&fresh, &other, target).unwrap();
                assert_eq!(merge_sidecar(&once, &other, target).unwrap(), once);
                assert_eq!(read_owned(&once, target).unwrap(), other);
            }
        }
    }

    #[test]
    fn read_owned_reads_the_first_values() {
        let props = |rating, label| OwnedProps { rating, label };
        let input = LIGHTROOM.replace("xmp:Rating='3'", "xmp:Rating='3' xmp:Label=\"blue\"");
        assert_eq!(
            read_owned(input.as_bytes(), Target::Lightroom).unwrap(),
            props(3, Some(Label::Blue))
        );
        assert_eq!(
            read_owned(input.as_bytes(), Target::Darktable).unwrap(),
            props(3, None),
            "darktable reads only its colour labels"
        );
        let none = "<a xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:RDF><rdf:Description/></rdf:RDF></a>";
        assert_eq!(
            read_owned(none.as_bytes(), Target::Lightroom).unwrap(),
            props(0, None)
        );
        assert_eq!(
            read_owned(b"<broken", Target::Lightroom),
            Err(XmpError::Unreadable)
        );
    }

    #[test]
    fn tag_attributes_find_values_whatever_the_quotes_and_spacing() {
        let (name_end, attrs) = tag_attributes("<a:b  x=\"1\"\n\ty = 'two'  z=\"a>b\"/>").unwrap();
        assert_eq!(name_end, 4);
        let raw = "<a:b  x=\"1\"\n\ty = 'two'  z=\"a>b\"/>";
        let got: Vec<(&str, &str)> = attrs.iter().map(|(k, v)| (*k, &raw[v.clone()])).collect();
        assert_eq!(got, [("x", "1"), ("y", "two"), ("z", "a>b")]);
        assert_eq!(tag_attributes("<a>").unwrap(), (2, Vec::new()));
        assert!(tag_attributes("<a x=1>").is_none());
        assert_eq!(line_indent("a\n \t <b>", 5), " \t ");
        assert_eq!(line_indent("  <a> <b>", 6), "  ");
    }
}
