//! Random access to a file's bytes. The same parsers run over an in-memory buffer
//! ([`SliceSource`], used by `parse_bytes`) and over windows read through the injected
//! [`OriginalReader`] ([`ReaderSource`], used by the scan), so the scan never reads a whole RAW.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use super::FileErrorCode;
use crate::env::OriginalReader;

/// Why a read could not be served.
#[derive(Debug)]
pub(crate) enum ReadErr {
    /// The range lies (partly) beyond the end of the file.
    Eof,
    /// The operating system refused the read.
    Io(io::Error),
}

/// Why a file could not be parsed.
#[derive(Debug)]
pub(crate) enum Fail {
    /// A per-file error class.
    Code(FileErrorCode),
    /// An I/O error (becomes `unreadable`).
    Io(io::Error),
}

impl From<FileErrorCode> for Fail {
    fn from(code: FileErrorCode) -> Fail {
        Fail::Code(code)
    }
}

pub(crate) type PResult<T> = Result<T, Fail>;

/// Maps a failed read inside a structure the file declares: past the end is `truncated_file`.
pub(crate) fn truncated(err: ReadErr) -> Fail {
    match err {
        ReadErr::Eof => Fail::Code(FileErrorCode::TruncatedFile),
        ReadErr::Io(e) => Fail::Io(e),
    }
}

/// Random access to the bytes of one file.
pub(crate) trait Source {
    /// The file's length in bytes.
    fn len(&self) -> u64;
    /// Exactly `len` bytes from `offset`, or [`ReadErr::Eof`] when the range does not fit.
    fn read(&self, offset: u64, len: usize) -> Result<Vec<u8>, ReadErr>;

    /// One byte.
    fn u8_at(&self, offset: u64) -> Result<u8, ReadErr> {
        Ok(self.read(offset, 1)?[0])
    }

    /// A big-endian `u32`.
    fn be32(&self, offset: u64) -> Result<u32, ReadErr> {
        let b = self.read(offset, 4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// A big-endian `u64`.
    fn be64(&self, offset: u64) -> Result<u64, ReadErr> {
        let b = self.read(offset, 8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(&b);
        Ok(u64::from_be_bytes(a))
    }
}

/// Whether `[offset, offset + len)` lies inside `[0, size)`.
pub(crate) fn fits(offset: u64, len: u64, size: u64) -> bool {
    offset.checked_add(len).is_some_and(|end| end <= size)
}

/// A whole file in memory.
pub(crate) struct SliceSource<'a>(pub &'a [u8]);

impl Source for SliceSource<'_> {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }

    fn read(&self, offset: u64, len: usize) -> Result<Vec<u8>, ReadErr> {
        if !fits(offset, len as u64, self.len()) {
            return Err(ReadErr::Eof);
        }
        let start = offset as usize;
        Ok(self.0[start..start + len].to_vec())
    }
}

/// Reads of up to this many bytes are served from cached, aligned blocks of this size.
const BLOCK: u64 = 65_536;

/// A file read in windows through an [`OriginalReader`]. Small reads (headers, IFDs, segment
/// markers) share aligned 64 KiB blocks; large reads (a preview) go straight to the reader.
pub(crate) struct ReaderSource<'a> {
    reader: &'a dyn OriginalReader,
    path: &'a Path,
    size: u64,
    blocks: RefCell<BTreeMap<u64, Vec<u8>>>,
}

impl<'a> ReaderSource<'a> {
    /// A source over `path`, whose size the caller took from the reader's metadata.
    pub(crate) fn new(reader: &'a dyn OriginalReader, path: &'a Path, size: u64) -> Self {
        ReaderSource {
            reader,
            path,
            size,
            blocks: RefCell::new(BTreeMap::new()),
        }
    }

    fn read_exact(&self, offset: u64, len: usize) -> Result<Vec<u8>, ReadErr> {
        let bytes = self
            .reader
            .read_at(self.path, offset, len)
            .map_err(ReadErr::Io)?;
        if bytes.len() < len {
            // The file is shorter than its metadata said: it changed while it was read.
            return Err(ReadErr::Eof);
        }
        Ok(bytes)
    }
}

impl Source for ReaderSource<'_> {
    fn len(&self) -> u64 {
        self.size
    }

    fn read(&self, offset: u64, len: usize) -> Result<Vec<u8>, ReadErr> {
        if !fits(offset, len as u64, self.size) {
            return Err(ReadErr::Eof);
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        if len as u64 > BLOCK {
            return self.read_exact(offset, len);
        }
        let end = offset + len as u64;
        let mut out = Vec::with_capacity(len);
        let mut block = offset / BLOCK;
        while block * BLOCK < end {
            let start = block * BLOCK;
            let mut blocks = self.blocks.borrow_mut();
            let data = match blocks.entry(block) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let want = BLOCK.min(self.size - start) as usize;
                    e.insert(self.read_exact(start, want)?)
                }
            };
            let from = offset.max(start) - start;
            let to = end.min(start + data.len() as u64) - start;
            out.extend_from_slice(&data[from as usize..to as usize]);
            block += 1;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{DirEntryInfo, FileMeta};
    use std::sync::Mutex;

    struct MemReader {
        bytes: Vec<u8>,
        calls: Mutex<Vec<(u64, usize)>>,
    }

    impl OriginalReader for MemReader {
        fn metadata(&self, _: &Path) -> io::Result<FileMeta> {
            Ok(FileMeta {
                size: self.bytes.len() as u64,
                mtime_ns: 0,
            })
        }
        fn read_at(&self, _: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            self.calls.lock().unwrap().push((offset, len));
            let start = (offset as usize).min(self.bytes.len());
            let end = start.saturating_add(len).min(self.bytes.len());
            Ok(self.bytes[start..end].to_vec())
        }
        fn read_dir(&self, _: &Path) -> io::Result<Vec<DirEntryInfo>> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn slice_source_refuses_ranges_past_the_end() {
        let s = SliceSource(&[1, 2, 3, 4]);
        assert_eq!(s.read(1, 2).unwrap(), vec![2, 3]);
        assert!(matches!(s.read(3, 2), Err(ReadErr::Eof)));
        assert!(matches!(s.read(u64::MAX, 2), Err(ReadErr::Eof)));
        assert_eq!(s.be32(0).unwrap(), 0x0102_0304);
    }

    #[test]
    fn reader_source_matches_the_slice_and_caches_blocks() {
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let reader = MemReader {
            bytes: bytes.clone(),
            calls: Mutex::new(Vec::new()),
        };
        let path = Path::new("x");
        let src = ReaderSource::new(&reader, path, bytes.len() as u64);
        let slice = SliceSource(&bytes);
        for (offset, len) in [(0, 10), (65_530, 20), (131_000, 1_000), (199_990, 10)] {
            assert_eq!(
                src.read(offset, len).unwrap(),
                slice.read(offset, len).unwrap()
            );
        }
        assert_eq!(
            src.read(10, 100_000).unwrap(),
            slice.read(10, 100_000).unwrap()
        );
        assert!(matches!(src.read(199_995, 10), Err(ReadErr::Eof)));
        let calls = reader.calls.lock().unwrap().clone();
        // Blocks 0, 1, 2 and 3 once each, plus the one large read.
        assert_eq!(calls.len(), 5, "{calls:?}");
        src.read(5, 5).unwrap();
        assert_eq!(reader.calls.lock().unwrap().len(), 5);
    }
}
