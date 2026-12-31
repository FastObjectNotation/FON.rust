use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use memchr::memchr2_iter;

use super::{at_line, parse_line, DeserializeOptions};
use crate::{FonCollection, FonError};


/// A read-only directory of record offsets. Opening scans the file once without
/// parsing any values. The file must remain unchanged while the index is in use.
/// Each get reads and validates one record and returns an independent owned value.
#[derive(Debug)]
pub struct IndexedFile {
    file: File,
    offsets: Vec<u64>,
    opts: DeserializeOptions,
}


impl IndexedFile {
    pub fn open(path: &Path, opts: &DeserializeOptions) -> Result<Self, FonError> {
        let report = |e: io::Error| FonError::Io(format!("Failed to index '{}': {e}", path.display()));
        let mut file: File = File::open(path).map_err(report)?;
        let offsets: Vec<u64> = scan(&mut file).map_err(report)?;
        Ok(Self {
            file,
            offsets,
            opts: opts.clone(),
        })
    }


    pub fn len(&self) -> usize {
        self.offsets.len() - 1
    }


    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }


    /// Out-of-range IDs return None. Errors in other records do not affect this read.
    pub fn get(&mut self, id: u64) -> Result<Option<FonCollection>, FonError> {
        let Some(index) = usize::try_from(id).ok().filter(|i| *i < self.len()) else {
            return Ok(None);
        };
        let start: u64 = self.offsets[index];
        let length: usize = usize::try_from(self.offsets[index + 1] - start)
            .map_err(|_| FonError::Io(format!("Record {id} exceeds the address space")))?;
        let mut bytes: Vec<u8> = vec![0; length];
        self.file.seek(SeekFrom::Start(start))
            .and_then(|_| self.file.read_exact(&mut bytes))
            .map_err(|e| FonError::Io(format!("Failed to read record {id}: {e}")))?;
        parse_line(&bytes, &self.opts).map(Some).map_err(|error| at_line(error, index + 1))
    }
}


// Each offset is the start of a line. EOF is a sentinel, never an extra empty row.
fn scan(file: &mut File) -> io::Result<Vec<u64>> {
    let mut prefix: Vec<u8> = Vec::with_capacity(3);
    file.take(3).read_to_end(&mut prefix)?;
    let mut base: u64 = if prefix == b"\xef\xbb\xbf" {
        3
    } else {
        file.rewind()?;
        0
    };
    let mut offsets: Vec<u64> = vec![base];
    let mut buffer: Vec<u8> = vec![0; 1 << 20];
    let mut previous_cr: bool = false;
    loop {
        let n: usize = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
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
                offsets.push(end);
            }
        }
        previous_cr = buffer[n - 1] == b'\r';
        base += n as u64;
    }
    if offsets.last() != Some(&base) {
        offsets.push(base);
    }
    Ok(offsets)
}
