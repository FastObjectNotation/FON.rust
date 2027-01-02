use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use memchr::memchr2_iter;
use xxhash_rust::xxh3::Xxh3;

use super::project::index_fields;
use super::{at_line, parse_line, DeserializeOptions};
use crate::query::FieldIndexes;
use crate::{FonCollection, FonError, FonValue};


/// The byte ranges and optional scalar indexes for one immutable source.
/// The caller controls the lifetime of the index and its backing data.
#[derive(Debug)]
pub struct RecordIndex {
    digest: u64,
    pub(crate) offsets: Vec<u64>,
    pub(crate) fields: FieldIndexes,
}


/// Read-only access by record ID and query. The reader must remain unchanged.
/// No files are created. A borrowed reader is supported as well as an owned one.
#[derive(Debug)]
pub struct IndexedFile<R = File> {
    pub(crate) reader: R,
    pub(crate) index: RecordIndex,
    pub(crate) opts: DeserializeOptions,
}


impl RecordIndex {
    /// Check the original byte sequence, including BOM and line endings.
    pub fn verify(&self, reader: &mut (impl Read + Seek)) -> Result<(), FonError> {
        self.check_length(reader)?;
        reader.rewind().map_err(io_error)?;
        let mut hash: Xxh3 = Xxh3::new();
        let mut block: Vec<u8> = vec![0; 1 << 20];
        loop {
            let n: usize = match reader.read(&mut block) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_error(e)),
            };
            hash.update(&block[..n]);
        }
        if self.digest != hash.digest() {
            return Err(FonError::IndexInvalidated("source contents differ".into()));
        }
        Ok(())
    }


    fn check_length(&self, reader: &mut (impl Read + Seek)) -> Result<(), FonError> {
        let length: u64 = reader.seek(SeekFrom::End(0)).map_err(io_error)?;
        if self.offsets.last() != Some(&length) {
            return Err(FonError::IndexInvalidated("source length differs".into()));
        }
        Ok(())
    }


    pub fn len(&self) -> usize {
        self.offsets.len() - 1
    }


    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }


    /// Range including the line terminator, excluding the initial file BOM.
    pub fn byte_range(&self, id: u64) -> Option<Range<u64>> {
        let i: usize = usize::try_from(id).ok()?;
        Some(*self.offsets.get(i)?..*self.offsets.get(i.checked_add(1)?)?)
    }


    /// None means no index is available for this comparison. An empty slice
    /// means the column is indexed and no records matched.
    pub fn lookup(&self, name: &str, value: &FonValue) -> Option<&[u64]> {
        self.fields.lookup(name, value)
    }
}


impl IndexedFile<File> {
    /// Build just the offset directory. No values are decoded while opening.
    pub fn open(path: &Path, opts: &DeserializeOptions) -> Result<Self, FonError> {
        Self::open_with_indexes(path, &[], opts)
    }


    pub fn open_with_indexes(path: &Path, fields: &[&str], opts: &DeserializeOptions) -> Result<Self, FonError> {
        let file: File = File::open(path)
            .map_err(|e| FonError::Io(format!("Failed to open '{}': {e}", path.display())))?;
        Self::from_reader(file, fields, opts)
    }
}


impl<R: Read + Seek> IndexedFile<R> {
    /// Scan once from the beginning, collecting offsets and chosen top-level scalars.
    pub fn from_reader(mut reader: R, fields: &[&str], opts: &DeserializeOptions) -> Result<Self, FonError> {
        let index: RecordIndex = scan(&mut reader, fields, opts)?;
        Ok(Self {
            reader,
            index,
            opts: opts.clone(),
        })
    }


    /// Verify the byte content before reusing a caller-owned index.
    pub fn from_index(mut reader: R, index: RecordIndex, opts: &DeserializeOptions) -> Result<Self, FonError> {
        index.verify(&mut reader)?;
        Self::from_trusted_index(reader, index, opts)
    }


    /// Skip the content pass only if the caller already guarantees identical source bytes.
    pub fn from_trusted_index(mut reader: R, index: RecordIndex, opts: &DeserializeOptions) -> Result<Self, FonError> {
        index.check_length(&mut reader)?;
        Ok(Self {
            reader,
            index,
            opts: opts.clone(),
        })
    }


    pub fn index(&self) -> &RecordIndex {
        &self.index
    }


    pub fn into_parts(self) -> (R, RecordIndex) {
        (self.reader, self.index)
    }


    pub fn len(&self) -> usize {
        self.index.len()
    }


    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }


    /// Add a scalar index in memory. Prefer passing all fields to from_reader
    /// when opening, so only one scan is needed.
    pub fn create_index(&mut self, field: &str) -> Result<(), FonError> {
        if self.index.fields.names().any(|name| name == field) {
            return Ok(());
        }
        let additional: RecordIndex = scan(&mut self.reader, &[field], &self.opts)?;
        if additional.offsets != self.index.offsets || additional.digest != self.index.digest {
            return Err(FonError::InvalidArgument("Source changed during indexing".into()));
        }
        self.index.fields.extend(additional.fields);
        Ok(())
    }


    /// Out-of-range IDs return None. Errors in other records do not affect this read.
    pub fn get(&mut self, id: u64) -> Result<Option<FonCollection>, FonError> {
        let Some(range) = self.index.byte_range(id) else {
            return Ok(None);
        };
        let mut bytes: Vec<u8> = Vec::new();
        Self::read_range(&mut self.reader, range, &mut bytes)?;
        parse_line(&bytes, &self.opts).map(Some).map_err(|error| at_line(error, id as usize + 1))
    }


    pub(crate) fn read_range(reader: &mut R, range: Range<u64>, bytes: &mut Vec<u8>) -> Result<(), FonError> {
        let length: usize = usize::try_from(range.end - range.start)
            .map_err(|_| FonError::Io("Record exceeds the address space".into()))?;
        bytes.resize(length, 0);
        reader.seek(SeekFrom::Start(range.start)).map_err(io_error)?;
        reader.read_exact(bytes).map_err(io_error)
    }
}


fn io_error(error: io::Error) -> FonError {
    FonError::Io(format!("Failed to read indexed source: {error}"))
}


// Each offset is the start of a line. EOF is a sentinel, never an extra empty row.
// Record bytes crossing buffer boundaries are retained only for field indexing.
fn scan(
    reader: &mut (impl Read + Seek),
    names: &[&str],
    opts: &DeserializeOptions
) -> Result<RecordIndex, FonError> {
    let mut fields: FieldIndexes = FieldIndexes::new(names)?;
    reader.rewind().map_err(io_error)?;
    let mut prefix: Vec<u8> = Vec::with_capacity(3);
    reader.take(3).read_to_end(&mut prefix).map_err(io_error)?;
    let mut base: u64 = if prefix == b"\xef\xbb\xbf" {
        3
    } else {
        reader.rewind().map_err(io_error)?;
        0
    };
    let mut hash: Xxh3 = Xxh3::new();
    hash.update(&prefix[..base as usize]);
    let mut offsets: Vec<u64> = vec![base];
    let mut buffer: Vec<u8> = vec![0; 1 << 20];
    let mut previous_cr: bool = false;
    let mut tail: Vec<u8> = Vec::new();
    let mut indexed: bool = false;
    loop {
        let n: usize = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(error)),
        };
        hash.update(&buffer[..n]);
        let mut start: usize = 0;
        for i in memchr2_iter(b'\r', b'\n', &buffer[..n]) {
            let after_cr: bool = if i == 0 {
                previous_cr
            } else {
                buffer[i - 1] == b'\r'
            };
            let end: u64 = base + i as u64 + 1;
            if buffer[i] == b'\n' && after_cr {
                *offsets.last_mut().unwrap() = end;
            } else {
                if !names.is_empty() && !indexed {
                    let mut add = |line: &[u8]| -> Result<bool, FonError> {
                        index_fields(line, names, opts, |field, value| {
                            fields.insert((offsets.len() - 1) as u64, field, value);
                        }).map_err(|e| at_line(e, offsets.len()))
                    };
                    if tail.is_empty() {
                        add(&buffer[start..i])?;
                    } else {
                        tail.extend_from_slice(&buffer[start..i]);
                        add(&tail)?;
                        tail.clear();
                    }
                }
                indexed = false;
                offsets.push(end);
            }
            start = i + 1;
        }
        if !names.is_empty() && !indexed && start < n {
            // If all index keys precede a large asset, discard its continuation
            // as it arrives. A partial scalar must wait for the full token.
            if tail.is_empty() {
                let mut pending: Vec<(usize, FonValue)> = Vec::new();
                let complete: Result<bool, FonError> = index_fields(&buffer[start..n], names, opts, |i, value| {
                    pending.push((i, value));
                });
                if matches!(complete, Ok(true)) {
                    for (field, value) in pending {
                        fields.insert((offsets.len() - 1) as u64, field, value);
                    }
                    indexed = true;
                }
            }
            if !indexed {
                tail.extend_from_slice(&buffer[start..n]);
            }
        }
        previous_cr = buffer[n - 1] == b'\r';
        base += n as u64;
    }
    if offsets.last() != Some(&base) {
        if !names.is_empty() && !indexed {
            index_fields(&tail, names, opts, |field, value| {
                fields.insert((offsets.len() - 1) as u64, field, value);
            }).map_err(|e| at_line(e, offsets.len()))?;
        }
        offsets.push(base);
    }
    Ok(RecordIndex { offsets, fields, digest: hash.digest() })
}
