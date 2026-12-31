//! Double-buffered file input. Only complete records are handed to the parser.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use memchr::memrchr2;

use super::{deserialize_dump_from_bytes, parse_batch, strip_bom, DeserializeOptions};
use crate::pool;
use crate::{FonCollection, FonDump, FonError};


const WINDOW: usize = 8 << 20;


pub(super) fn read_dump(path: &Path, threads: i32, opts: &DeserializeOptions) -> Result<FonDump, FonError> {
    let report = |e: io::Error| FonError::Io(format!("Failed to read '{}': {e}", path.display()));
    let mut file: File = File::open(path).map_err(report)?;
    if file.metadata().is_ok_and(|info| info.len() <= WINDOW as u64) {
        let mut bytes: Vec<u8> = Vec::new();
        file.read_to_end(&mut bytes).map_err(report)?;
        return deserialize_dump_from_bytes(&bytes, threads, opts);
    }

    let mut current: Vec<u8> = Vec::with_capacity(WINDOW);
    let mut next: Vec<u8> = Vec::with_capacity(WINDOW);
    let mut end: usize = read_window(&mut file, &mut current).map_err(report)?;
    let mut records: Vec<FonCollection> = Vec::new();
    pool::run(threads, || -> Result<(), FonError> {
        while end > 0 {
            next.extend_from_slice(&current[end..]);
            let mut input: &[u8] = &current[..end];
            if records.is_empty() {
                input = strip_bom(input);
            }
            // Both operations share the caller's worker budget, even with one worker.
            let first_id: usize = records.len();
            let (parsed, read) = rayon::join(
                || parse_batch(input, opts, &mut records, first_id),
                || read_window(&mut file, &mut next)
            );
            parsed?;
            end = read.map_err(report)?;
            current.clear();
            if current.capacity() > WINDOW * 2 {
                current.shrink_to(WINDOW);
            }
            std::mem::swap(&mut current, &mut next);
        }
        Ok(())
    })?;
    Ok(FonDump::from_records(records))
}


// Append to the unfinished line carried from the previous window. A single record
// can be larger than any window. Search only the new bytes and a possible split CR.
fn read_window(file: &mut File, bytes: &mut Vec<u8>) -> io::Result<usize> {
    loop {
        let start: usize = bytes.len().saturating_sub(1);
        let read: usize = file.take(WINDOW as u64).read_to_end(bytes)?;
        if read < WINDOW {
            return Ok(bytes.len());
        }
        let limit: usize = bytes.len() - usize::from(bytes.last() == Some(&b'\r'));
        if let Some(pos) = memrchr2(b'\n', b'\r', &bytes[start..limit]) {
            return Ok(start + pos + 1);
        }
    }
}
