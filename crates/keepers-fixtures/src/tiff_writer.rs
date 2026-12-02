//! A small writer for TIFF structures: headers, IFD chains, sub-IFDs and the data they point to.
//! The EXIF writer and the synthetic RAW containers are built on it.
//!
//! References: TIFF 6.0 (Adobe, 1992) §2 "TIFF Structure": the 8-byte header (`II` or `MM`, 42,
//! the offset of IFD0); an IFD as a 2-byte entry count, 12-byte entries sorted by tag and the
//! 4-byte offset of the next IFD (0 for none); the field types BYTE 1, ASCII 2, SHORT 3, LONG 4,
//! RATIONAL 5 and UNDEFINED 7; values of four bytes or fewer left-justified in the entry; IFDs and
//! values beginning on a word boundary. Offsets are counted from the first byte of the buffer,
//! which is where the TIFF header (or a maker note's own header) starts.

use std::collections::BTreeMap;

/// The byte order of a TIFF structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// `MM`, Motorola
    Big,
    /// `II`, Intel
    Little,
}

impl Order {
    pub fn u16(self, value: u16) -> [u8; 2] {
        match self {
            Order::Big => value.to_be_bytes(),
            Order::Little => value.to_le_bytes(),
        }
    }

    pub fn u32(self, value: u32) -> [u8; 4] {
        match self {
            Order::Big => value.to_be_bytes(),
            Order::Little => value.to_le_bytes(),
        }
    }

    /// The byte-order mark that starts a TIFF header.
    pub fn mark(self) -> [u8; 2] {
        match self {
            Order::Big => *b"MM",
            Order::Little => *b"II",
        }
    }
}

const TYPE_BYTE: u16 = 1;
const TYPE_ASCII: u16 = 2;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;
const TYPE_RATIONAL: u16 = 5;
const TYPE_UNDEFINED: u16 = 7;

/// A field value.
#[derive(Clone, Debug)]
pub enum Value {
    Byte(Vec<u8>),
    /// The stored bytes, terminating NUL included.
    Ascii(Vec<u8>),
    Short(Vec<u16>),
    Long(Vec<u32>),
    Rational(Vec<(u32, u32)>),
    Undefined(Vec<u8>),
    /// LONG offsets of labelled positions (IFDs or data), filled in when the buffer is finished.
    Offsets(Vec<String>),
    /// UNDEFINED data stored elsewhere: the count is its length and the value its labelled offset
    /// (the MakerNote tag, Panasonic's JpgFromRaw).
    UndefinedAt(String, u32),
}

/// One IFD entry.
#[derive(Clone, Debug)]
pub struct Entry {
    pub tag: u16,
    pub value: Value,
}

impl Entry {
    /// ASCII text followed by the one NUL TIFF 6.0 requires. Text that already ends in NULs or
    /// spaces keeps them, so padded camera strings can be written as cameras write them.
    pub fn ascii(tag: u16, text: &str) -> Entry {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        Entry {
            tag,
            value: Value::Ascii(data),
        }
    }

    pub fn byte(tag: u16, values: &[u8]) -> Entry {
        Entry {
            tag,
            value: Value::Byte(values.to_vec()),
        }
    }

    pub fn short(tag: u16, value: u16) -> Entry {
        Entry {
            tag,
            value: Value::Short(vec![value]),
        }
    }

    pub fn shorts(tag: u16, values: &[u16]) -> Entry {
        Entry {
            tag,
            value: Value::Short(values.to_vec()),
        }
    }

    pub fn long(tag: u16, value: u32) -> Entry {
        Entry {
            tag,
            value: Value::Long(vec![value]),
        }
    }

    pub fn rational(tag: u16, numerator: u32, denominator: u32) -> Entry {
        Entry {
            tag,
            value: Value::Rational(vec![(numerator, denominator)]),
        }
    }

    pub fn rationals(tag: u16, values: &[(u32, u32)]) -> Entry {
        Entry {
            tag,
            value: Value::Rational(values.to_vec()),
        }
    }

    pub fn undefined(tag: u16, data: &[u8]) -> Entry {
        Entry {
            tag,
            value: Value::Undefined(data.to_vec()),
        }
    }

    /// A LONG holding the offset of a labelled IFD or data block.
    pub fn offset(tag: u16, label: &str) -> Entry {
        Entry {
            tag,
            value: Value::Offsets(vec![label.to_string()]),
        }
    }

    /// LONGs holding the offsets of several labelled IFDs (the SubIFDs tag).
    pub fn offsets(tag: u16, labels: &[&str]) -> Entry {
        Entry {
            tag,
            value: Value::Offsets(labels.iter().map(|l| (*l).to_string()).collect()),
        }
    }

    /// UNDEFINED data of `length` bytes stored at a labelled offset.
    pub fn undefined_at(tag: u16, label: &str, length: usize) -> Entry {
        Entry {
            tag,
            value: Value::UndefinedAt(
                label.to_string(),
                u32::try_from(length).expect("fits a TIFF count"),
            ),
        }
    }
}

/// The type, count and bytes of a value, with the places inside those bytes that receive an
/// offset once every label is placed.
struct Encoded {
    kind: u16,
    count: u32,
    data: Vec<u8>,
    fixups: Vec<(usize, String)>,
}

fn encode(value: &Value, order: Order) -> Encoded {
    let plain = |kind: u16, count: usize, data: Vec<u8>| Encoded {
        kind,
        count: u32::try_from(count).expect("fits a TIFF count"),
        data,
        fixups: Vec::new(),
    };
    match value {
        Value::Byte(bytes) => plain(TYPE_BYTE, bytes.len(), bytes.clone()),
        Value::Ascii(bytes) => plain(TYPE_ASCII, bytes.len(), bytes.clone()),
        Value::Undefined(bytes) => plain(TYPE_UNDEFINED, bytes.len(), bytes.clone()),
        Value::Short(values) => plain(
            TYPE_SHORT,
            values.len(),
            values.iter().flat_map(|v| order.u16(*v)).collect(),
        ),
        Value::Long(values) => plain(
            TYPE_LONG,
            values.len(),
            values.iter().flat_map(|v| order.u32(*v)).collect(),
        ),
        Value::Rational(values) => plain(
            TYPE_RATIONAL,
            values.len(),
            values
                .iter()
                .flat_map(|(n, d)| order.u32(*n).into_iter().chain(order.u32(*d)))
                .collect(),
        ),
        Value::Offsets(labels) => Encoded {
            kind: TYPE_LONG,
            count: u32::try_from(labels.len()).expect("fits a TIFF count"),
            data: vec![0; 4 * labels.len()],
            fixups: labels
                .iter()
                .enumerate()
                .map(|(i, l)| (4 * i, l.clone()))
                .collect(),
        },
        Value::UndefinedAt(label, length) => Encoded {
            kind: TYPE_UNDEFINED,
            count: *length,
            data: Vec::new(),
            fixups: vec![(0, label.clone())],
        },
    }
}

/// Builds one buffer of TIFF structures. Offsets to labels are written as placeholders and filled
/// in by [`TiffWriter::finish`], so an IFD can point at data written after it.
pub struct TiffWriter {
    order: Order,
    out: Vec<u8>,
    labels: BTreeMap<String, u32>,
    fixups: Vec<(usize, String)>,
}

impl TiffWriter {
    pub fn new(order: Order) -> Self {
        TiffWriter {
            order,
            out: Vec::new(),
            labels: BTreeMap::new(),
            fixups: Vec::new(),
        }
    }

    /// The standard header: byte-order mark, `magic` (42 for TIFF) and the offset of the IFD
    /// labelled `first_ifd`.
    pub fn header(&mut self, magic: u16, first_ifd: &str) {
        let mark = self.order.mark();
        let magic = self.order.u16(magic);
        self.raw(&mark);
        self.raw(&magic);
        self.pointer(first_ifd);
    }

    pub fn raw(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    /// A 4-byte offset of `label`, filled in by `finish`.
    pub fn pointer(&mut self, label: &str) {
        self.fixups.push((self.out.len(), label.to_string()));
        self.out.extend_from_slice(&[0; 4]);
    }

    /// Pads to the next word boundary (TIFF 6.0 §2).
    pub fn align(&mut self) {
        if self.out.len() % 2 == 1 {
            self.out.push(0);
        }
    }

    fn place(&mut self, label: &str) {
        let at = u32::try_from(self.out.len()).expect("fits a TIFF offset");
        let previous = self.labels.insert(label.to_string(), at);
        assert!(previous.is_none(), "label {label} placed twice");
    }

    /// Writes one IFD with its entries sorted by tag, followed by the values that do not fit in
    /// an entry, each on a word boundary. `next` labels the following IFD in the chain.
    pub fn ifd(&mut self, label: &str, entries: Vec<Entry>, next: Option<&str>) {
        self.align();
        self.place(label);
        let mut entries = entries;
        entries.sort_by_key(|e| e.tag);
        for pair in entries.windows(2) {
            assert_ne!(pair[0].tag, pair[1].tag, "tag written twice in {label}");
        }
        let order = self.order;
        let mut next_value = self.out.len() + 2 + 12 * entries.len() + 4;
        let mut deferred: Vec<(usize, Encoded)> = Vec::new();

        let count = u16::try_from(entries.len()).expect("fits an IFD");
        self.out.extend_from_slice(&order.u16(count));
        for entry in &entries {
            let encoded = encode(&entry.value, order);
            self.out.extend_from_slice(&order.u16(entry.tag));
            self.out.extend_from_slice(&order.u16(encoded.kind));
            self.out.extend_from_slice(&order.u32(encoded.count));
            let value_at = self.out.len();
            if matches!(entry.value, Value::UndefinedAt(..)) {
                for (_, l) in &encoded.fixups {
                    self.fixups.push((value_at, l.clone()));
                }
                self.out.extend_from_slice(&[0; 4]);
            } else if encoded.data.len() <= 4 {
                let mut inline = [0u8; 4];
                inline[..encoded.data.len()].copy_from_slice(&encoded.data);
                self.out.extend_from_slice(&inline);
                for (p, l) in &encoded.fixups {
                    self.fixups.push((value_at + p, l.clone()));
                }
            } else {
                if next_value % 2 == 1 {
                    next_value += 1;
                }
                let offset = u32::try_from(next_value).expect("fits a TIFF offset");
                self.out.extend_from_slice(&order.u32(offset));
                let length = encoded.data.len();
                deferred.push((next_value, encoded));
                next_value += length;
            }
        }
        match next {
            Some(l) => self.pointer(l),
            None => self.out.extend_from_slice(&[0; 4]),
        }
        for (offset, encoded) in deferred {
            while self.out.len() < offset {
                self.out.push(0);
            }
            for (p, l) in encoded.fixups {
                self.fixups.push((offset + p, l));
            }
            self.out.extend_from_slice(&encoded.data);
        }
    }

    /// Writes a data block on a word boundary and labels its first byte.
    pub fn blob(&mut self, label: &str, data: &[u8]) {
        self.align();
        self.place(label);
        self.out.extend_from_slice(data);
    }

    /// Fills in every offset and returns the bytes with the position of every label.
    pub fn finish(mut self) -> (Vec<u8>, BTreeMap<String, u32>) {
        for (at, label) in &self.fixups {
            let offset = *self
                .labels
                .get(label)
                .unwrap_or_else(|| panic!("label {label} was never placed"));
            self.out[*at..*at + 4].copy_from_slice(&self.order.u32(offset));
        }
        (self.out, self.labels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn little_endian_ifd_with_a_forward_pointer() {
        let mut w = TiffWriter::new(Order::Little);
        w.header(42, "ifd0");
        w.ifd(
            "ifd0",
            vec![
                Entry::offset(0x0201, "data"),
                Entry::short(0x0103, 6),
                Entry::long(0x0202, 3),
            ],
            None,
        );
        w.blob("data", &[0xFF, 0xD8, 0xFF]);
        let (bytes, labels) = w.finish();
        // Header (8) + count (2) + 3 entries (36) + next (4) = 50: the data lands at 50.
        assert_eq!(&bytes[..8], &[b'I', b'I', 42, 0, 8, 0, 0, 0]);
        assert_eq!(labels["data"], 50);
        assert_eq!(&bytes[8..10], &[3, 0]);
        // Entries sorted by tag: 0x0103 first.
        assert_eq!(&bytes[10..12], &[0x03, 0x01]);
        // JPEGInterchangeFormat (0x0201) points at 50.
        assert_eq!(&bytes[22..24], &[0x01, 0x02]);
        assert_eq!(&bytes[30..34], &[50, 0, 0, 0]);
        assert_eq!(&bytes[50..], &[0xFF, 0xD8, 0xFF]);
    }

    #[test]
    fn several_offsets_go_out_of_line_and_are_filled_in() {
        let mut w = TiffWriter::new(Order::Big);
        w.header(42, "ifd0");
        w.ifd("ifd0", vec![Entry::offsets(0x014A, &["a", "b"])], None);
        w.ifd("a", vec![Entry::short(0x00FE, 1)], None);
        w.ifd("b", vec![Entry::short(0x00FE, 0)], None);
        let (bytes, labels) = w.finish();
        // IFD0: 8 + 2 + 12 + 4 = 26, then the 8-byte array of offsets at 26.
        assert_eq!(&bytes[18..22], &[0, 0, 0, 26]);
        assert_eq!(labels["a"], 34);
        assert_eq!(&bytes[26..30], &[0, 0, 0, 34]);
        assert_eq!(&bytes[30..34], &labels["b"].to_be_bytes());
    }

    #[test]
    #[should_panic(expected = "never placed")]
    fn an_unplaced_label_is_a_bug() {
        let mut w = TiffWriter::new(Order::Big);
        w.header(42, "missing");
        let _ = w.finish();
    }
}
