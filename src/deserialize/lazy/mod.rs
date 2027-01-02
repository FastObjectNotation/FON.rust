//! Explicit field residency for an immutable, seekable FON source.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rayon::prelude::*;
use xxhash_rust::xxh3::{xxh3_64, Xxh3};

use super::{project, DeserializeOptions};
use crate::{pool, FonCollection, FonError, FonValue};

mod scan;


const BLOCK: usize = 1 << 20;


/// Original source metadata. The range covers the value token, including quotes or brackets.
#[derive(Debug)]
pub struct FieldInfo {
    pub id: u64,
    pub key: Arc<str>,
    pub kind: u8,
    pub array: bool,
    pub range: Range<u64>,
    pub dirty: bool,
    digest: u64,
}


impl FieldInfo {
    pub fn size(&self) -> u64 {
        self.range.end - self.range.start
    }


    fn decode(&self, bytes: &[u8], options: &DeserializeOptions) -> Result<FonValue, FonError> {
        project::decode(bytes, self.kind, options, 0).map_err(|e| {
            FonError::DataCorrupted(format!("line {}, field '{}': {e}", self.id + 1, self.key))
        })
    }
}


#[derive(Default)]
struct Record {
    fields: Vec<FieldInfo>,
    values: FonCollection,
}


#[derive(PartialEq)]
struct Stamp {
    path: PathBuf,
    length: u64,
    modified: Option<SystemTime>,
}


impl Stamp {
    fn read(path: &Path) -> Result<Self, FonError> {
        let metadata: fs::Metadata = fs::metadata(path).map_err(unavailable)?;
        Ok(Self {
            path: path.to_owned(),
            length: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}


fn failed(e: io::Error) -> FonError {
    FonError::ReadFailed(e.to_string())
}


fn unavailable(e: io::Error) -> FonError {
    FonError::SourceUnavailable(e.to_string())
}


fn write_error(e: io::Error) -> FonError {
    FonError::Write(e.to_string())
}


/// A field directory, resident values and an edit overlay. No index files are created.
pub struct LazyFile<R = File> {
    reader: R,
    length: u64,
    digest: u64,
    stamp: Option<Stamp>,
    rows: Vec<Record>,
    options: DeserializeOptions,
}


impl LazyFile<File> {
    pub fn open(
        path: &Path,
        options: &DeserializeOptions,
        defer: impl FnMut(&FieldInfo) -> bool
    ) -> Result<Self, FonError> {
        Self::open_with(path, options, defer, |file| file)
    }
}


impl<R: Read + Seek> LazyFile<R> {
    /// Wrap the file handle while keeping the original path for modification checks.
    pub fn open_with(
        path: &Path,
        options: &DeserializeOptions,
        defer: impl FnMut(&FieldInfo) -> bool,
        wrap: impl FnOnce(File) -> R
    ) -> Result<Self, FonError> {
        let path: PathBuf = std::path::absolute(path).map_err(unavailable)?;
        let stamp: Stamp = Stamp::read(&path)?;
        let file: File = File::open(&path).map_err(unavailable)?;
        let mut doc: Self = Self::from_reader(wrap(file), options, defer)?;
        doc.stamp = Some(stamp);
        doc.check_source()?;
        Ok(doc)
    }


    /// The predicate returns true for fields to leave on the source.
    pub fn from_reader(
        reader: R,
        options: &DeserializeOptions,
        defer: impl FnMut(&FieldInfo) -> bool
    ) -> Result<Self, FonError> {
        scan::open(reader, options, defer)
    }


    pub fn source(&self) -> &R {
        &self.reader
    }


    pub fn len(&self) -> usize {
        self.rows.len()
    }


    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }


    pub fn fields(&self, id: u64) -> Result<&[FieldInfo], FonError> {
        Ok(&self.record(id)?.fields)
    }


    /// A partial view. Use write_to, never this view, to save the document.
    pub fn loaded(&self, id: u64) -> Result<&FonCollection, FonError> {
        Ok(&self.record(id)?.values)
    }


    /// No I/O. A missing key and a deferred value are distinct errors.
    pub fn get(&self, id: u64, key: &str) -> Result<&FonValue, FonError> {
        let row: &Record = self.record(id)?;
        if let Some(value) = row.values.get(key) {
            return Ok(value);
        }
        self.position(id, key)?;
        Err(FonError::NotLoaded(key.into()))
    }


    pub fn load(&mut self, id: u64, key: &str) -> Result<&FonValue, FonError> {
        let pos: (usize, usize) = self.position(id, key)?;
        if self.rows[pos.0].values.get(key).is_none() {
            self.read_fields(vec![pos], 1)?;
        }
        self.get(id, key)
    }


    /// Read selected nonresident fields in source order and decode bounded batches in parallel.
    pub fn preload(&mut self, mut include: impl FnMut(&FieldInfo) -> bool, threads: i32) -> Result<usize, FonError> {
        let mut selected: Vec<(usize, usize)> = Vec::new();
        for (id, row) in self.rows.iter().enumerate() {
            for (field, info) in row.fields.iter().enumerate() {
                if row.values.get(&info.key).is_none() && include(info) {
                    selected.push((id, field));
                }
            }
        }
        self.read_fields(selected, threads)
    }


    pub fn unload(&mut self, id: u64, key: &str) -> Result<(), FonError> {
        let (row, index) = self.position(id, key)?;
        if self.rows[row].fields[index].dirty {
            return Err(FonError::InvalidArgument("Cannot unload an edited value".into()));
        }
        self.rows[row].values.remove_field(key);
        Ok(())
    }


    /// Replace an existing field without reading the old value.
    pub fn set(&mut self, id: u64, key: &str, value: FonValue) -> Result<(), FonError> {
        let (row, index) = self.position(id, key)?;
        let record: &mut Record = &mut self.rows[row];
        let field: &mut FieldInfo = &mut record.fields[index];
        if record.values.get(key).is_some() {
            record.values.set(key, value)?;
        } else {
            record.values.add(Arc::clone(&field.key), value);
        }
        field.dirty = true;
        Ok(())
    }


    /// Verify every original byte, including separators, without decoding any fields.
    pub fn verify(&mut self) -> Result<(), FonError> {
        self.stream(&mut io::sink(), false)
    }


    /// Discard the output if an error occurs. The caller owns and commits the destination.
    pub fn write_to(&mut self, output: &mut impl Write) -> Result<(), FonError> {
        self.stream(output, true)
    }


    /// Never truncate an open source or overwrite an existing destination.
    pub fn save_new(&mut self, path: &Path) -> Result<(), FonError> {
        self.check_source()?;
        let mut out: File = OpenOptions::new().write(true).create_new(true).open(path).map_err(write_error)?;
        let result = self.write_to(&mut out).and_then(|()| out.flush().map_err(write_error));
        if result.is_err() {
            drop(out);
            let _ = fs::remove_file(path);
        }
        result
    }


    fn record(&self, id: u64) -> Result<&Record, FonError> {
        usize::try_from(id).ok().and_then(|i| self.rows.get(i))
            .ok_or_else(|| FonError::InvalidArgument(format!("No record {id}")))
    }


    fn position(&self, id: u64, key: &str) -> Result<(usize, usize), FonError> {
        let i: usize = self.fields(id)?.iter().position(|f| f.key.as_ref() == key)
            .ok_or_else(|| FonError::InvalidArgument(format!("No field '{key}'")))?;
        Ok((id as usize, i))
    }


    fn check_source(&mut self) -> Result<(), FonError> {
        if let Some(stamp) = &self.stamp {
            if Stamp::read(&stamp.path)? != *stamp {
                return Err(FonError::SourceModified(stamp.path.display().to_string()));
            }
        }
        if self.reader.seek(SeekFrom::End(0)).map_err(failed)? != self.length {
            return Err(FonError::SourceModified("length changed".into()));
        }
        Ok(())
    }


    fn read_fields(&mut self, selected: Vec<(usize, usize)>, threads: i32) -> Result<usize, FonError> {
        if selected.is_empty() {
            return Ok(0);
        }
        self.check_source()?;
        let mut cursor: usize = 0;
        let mut bytes: Vec<u8> = Vec::new();
        while cursor < selected.len() {
            let first: usize = cursor;
            bytes.clear();
            while cursor < selected.len() && cursor - first < 4096 {
                let (row, index) = selected[cursor];
                let info: &FieldInfo = &self.rows[row].fields[index];
                if cursor > first && bytes.len() as u64 + info.size() > 8 * BLOCK as u64 {
                    break;
                }
                let n: usize = usize::try_from(info.size()).map_err(|_| {
                    FonError::ReadFailed("Field exceeds the address space".into())
                })?;
                let at: usize = bytes.len();
                bytes.try_reserve(n).map_err(|e| FonError::ReadFailed(e.to_string()))?;
                bytes.resize(at + n, 0);
                self.reader.seek(SeekFrom::Start(info.range.start)).map_err(failed)?;
                self.reader.read_exact(&mut bytes[at..]).map_err(failed)?;
                if xxh3_64(&bytes[at..]) != info.digest {
                    return Err(FonError::SourceModified(format!("record {row}, field '{}'", info.key)));
                }
                cursor += 1;
            }
            let mut rest: &[u8] = &bytes;
            let mut tasks: Vec<(&FieldInfo, &[u8])> = Vec::with_capacity(cursor - first);
            for &(i, j) in &selected[first..cursor] {
                let info: &FieldInfo = &self.rows[i].fields[j];
                let (token, remaining) = rest.split_at(info.size() as usize);
                tasks.push((info, token));
                rest = remaining;
            }
            let options: &DeserializeOptions = &self.options;
            let values: Vec<FonValue> = if threads == 1 || tasks.len() < 2 {
                tasks.iter().map(|(f, token)| f.decode(token, options)).collect::<Result<_, _>>()?
            } else {
                pool::run(threads, || {
                    tasks.par_iter().map(|(f, token)| f.decode(token, options)).collect::<Result<Vec<_>, _>>()
                })?
            };
            self.check_source()?;
            for (&(i, j), value) in selected[first..cursor].iter().zip(values) {
                let record: &mut Record = &mut self.rows[i];
                record.values.add(Arc::clone(&record.fields[j].key), value);
            }
        }
        Ok(selected.len())
    }


    fn stream(&mut self, output: &mut impl Write, edits: bool) -> Result<(), FonError> {
        self.check_source()?;
        self.reader.rewind().map_err(failed)?;
        let mut block: Vec<u8> = vec![0; BLOCK];
        let mut hash: Xxh3 = Xxh3::new();
        let mut offset: u64 = 0;
        let mut copy = |end: u64, emit: bool, writer: &mut dyn Write| -> Result<(), FonError> {
            while offset < end {
                let n: usize = (end - offset).min(BLOCK as u64) as usize;
                self.reader.read_exact(&mut block[..n]).map_err(failed)?;
                hash.update(&block[..n]);
                if emit {
                    writer.write_all(&block[..n]).map_err(write_error)?;
                }
                offset += n as u64;
            }
            Ok(())
        };
        if edits {
            for row in &self.rows {
                for field in row.fields.iter().filter(|f| f.dirty) {
                    copy(field.range.start - 2, true, output)?;
                    copy(field.range.end, false, output)?;
                    let value: &FonValue = row.values.get(&field.key)
                        .ok_or_else(|| FonError::NotLoaded(field.key.to_string()))?;
                    let mut token: String = String::new();
                    crate::serialize::serialize_value(&mut token, value);
                    output.write_all(&[value.type_char(), b':']).map_err(write_error)?;
                    output.write_all(token.as_bytes()).map_err(write_error)?;
                }
            }
        }
        copy(self.length, edits, output)?;
        self.check_source()?;
        if hash.digest() != self.digest {
            return Err(FonError::SourceModified("source checksum differs".into()));
        }
        Ok(())
    }
}
