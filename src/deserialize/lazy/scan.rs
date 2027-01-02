use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Seek};
use std::sync::Arc;

use memchr::memchr2;
use xxhash_rust::xxh3::Xxh3;

use super::{failed, FieldInfo, LazyFile, Record, BLOCK};
use crate::types::validate_key;
use crate::{DeserializeOptions, FonError};


const INLINE: usize = 64 * 1024;


struct Input<R> {
    reader: R,
    hash: Xxh3,
}


impl<R: Read> Read for Input<R> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let n: usize = self.reader.read(bytes)?;
        self.hash.update(&bytes[..n]);
        Ok(n)
    }
}


#[derive(Default)]
struct Token {
    quoted: bool,
    escaped: bool,
    closing: Vec<u8>,
}


impl Token {
    // Only a top-level comma ends a value. Newlines always delimit records.
    fn consume(&mut self, bytes: &[u8]) -> Result<usize, FonError> {
        let mut i: usize = 0;
        while i < bytes.len() {
            if self.escaped {
                if matches!(bytes[i], b'\r' | b'\n') {
                    return Err(FonError::Parse("Unterminated escape".into()));
                }
                self.escaped = false;
                i += 1;
                continue;
            }
            if self.quoted {
                let delta: usize = memchr2(b'"', b'\\', &bytes[i..]).unwrap_or(bytes.len() - i);
                if memchr2(b'\r', b'\n', &bytes[i..i + delta]).is_some() {
                    return Err(FonError::Parse("Unterminated string".into()));
                }
                if i + delta == bytes.len() {
                    return Ok(bytes.len());
                }
                i += delta;
                self.escaped = bytes[i] == b'\\';
                self.quoted = self.escaped;
            } else {
                match bytes[i] {
                    b'\r' | b'\n' => break,
                    b',' if self.closing.is_empty() => break,
                    b'"' => self.quoted = true,
                    b'[' => self.closing.push(b']'),
                    b'{' => self.closing.push(b'}'),
                    b']' | b'}' => {
                        if self.closing.pop() != Some(bytes[i]) {
                            return Err(FonError::Parse("Unbalanced field delimiters".into()));
                        }
                    }
                    _ => {}
                }
                if self.closing.len() > 2 * crate::MAX_NESTING_DEPTH as usize + 2 {
                    return Err(FonError::Parse("Maximum nesting depth exceeded".into()));
                }
            }
            i += 1;
        }
        Ok(i)
    }
}


struct Scanner<R> {
    input: BufReader<Input<R>>,
    offset: u64,
    keys: HashSet<Arc<str>>,
    scratch: Vec<u8>,
}


impl<R: Read> Scanner<R> {
    fn peek(&mut self) -> Result<Option<u8>, FonError> {
        Ok(self.input.fill_buf().map_err(failed)?.first().copied())
    }


    fn next(&mut self) -> Result<u8, FonError> {
        let byte: u8 = self.peek()?.ok_or_else(|| FonError::Parse("Incomplete field".into()))?;
        self.advance(1);
        Ok(byte)
    }


    fn advance(&mut self, count: usize) {
        self.input.consume(count);
        self.offset += count as u64;
    }


    fn key(&mut self) -> Result<Arc<str>, FonError> {
        self.scratch.clear();
        loop {
            let byte: u8 = self.next()?;
            match byte {
                b'=' => break,
                b'\r' | b'\n' => return Err(FonError::Parse("Incomplete field".into())),
                _ => self.scratch.push(byte),
            }
        }
        let name: &str = std::str::from_utf8(&self.scratch)
            .map_err(|_| FonError::Parse("Invalid UTF-8 key".into()))?;
        if let Some(existing) = self.keys.get(name) {
            return Ok(Arc::clone(existing));
        }
        validate_key(name).map_err(|e| FonError::Parse(e.to_string()))?;
        let key: Arc<str> = Arc::from(name);
        self.keys.insert(Arc::clone(&key));
        Ok(key)
    }


    fn field(&mut self, id: u64) -> Result<FieldInfo, FonError> {
        let key: Arc<str> = self.key()?;
        let kind: u8 = self.next()?;
        if !b"etiulgfdbsro".contains(&kind) || self.next()? != b':' {
            return Err(FonError::Parse("Invalid field header".into()));
        }
        let start: u64 = self.offset;
        let array: bool = self.peek()? == Some(b'[');
        let mut token: Token = Token::default();
        let mut hash: Xxh3 = Xxh3::new();
        self.scratch.clear();
        loop {
            let bytes: &[u8] = self.input.fill_buf().map_err(failed)?;
            if bytes.is_empty() {
                break;
            }
            let n: usize = token.consume(bytes)?;
            let stop: bool = n < bytes.len();
            hash.update(&bytes[..n]);
            if self.offset - start + n as u64 <= INLINE as u64 {
                self.scratch.extend_from_slice(&bytes[..n]);
            }
            self.advance(n);
            if stop {
                break;
            }
        }
        if token.quoted || !token.closing.is_empty() || self.offset == start {
            return Err(FonError::Parse(format!("Incomplete value for '{key}'")));
        }
        Ok(FieldInfo {
            id, key, kind, array, range: start..self.offset, digest: hash.digest(), dirty: false,
        })
    }
}


pub(super) fn open<R: Read + Seek>(
    mut reader: R,
    options: &DeserializeOptions,
    mut defer: impl FnMut(&FieldInfo) -> bool
) -> Result<LazyFile<R>, FonError> {
    reader.rewind().map_err(failed)?;
    let mut prefix: Vec<u8> = Vec::new();
    reader.by_ref().take(3).read_to_end(&mut prefix).map_err(failed)?;
    let mut hash: Xxh3 = Xxh3::new();
    if prefix == b"\xef\xbb\xbf" {
        hash.update(&prefix);
    } else {
        reader.rewind().map_err(failed)?;
        prefix.clear();
    }
    let mut scan: Scanner<R> = Scanner {
        input: BufReader::with_capacity(BLOCK, Input { reader, hash }),
        offset: prefix.len() as u64,
        keys: HashSet::new(),
        scratch: Vec::new(),
    };
    let mut rows: Vec<Record> = Vec::new();
    let mut eager: Vec<(usize, usize)> = Vec::new();
    while scan.peek()?.is_some() {
        let mut record: Record = Record::default();
        let id: usize = rows.len();
        if !matches!(scan.peek()?, Some(b'\r' | b'\n')) {
            loop {
                let field: FieldInfo = scan.field(id as u64).map_err(|e| super::super::at_line(e, id + 1))?;
                if record.fields.iter().any(|f| f.key == field.key) {
                    return Err(FonError::Parse(format!("line {}: duplicate key '{}'", id + 1, field.key)));
                }
                if !defer(&field) {
                    if field.size() <= INLINE as u64 {
                        record.values.add(Arc::clone(&field.key), field.decode(&scan.scratch, options)?);
                    } else {
                        eager.push((id, record.fields.len()));
                    }
                }
                record.fields.push(field);
                if scan.peek()? != Some(b',') {
                    break;
                }
                scan.advance(1);
            }
        }
        if scan.peek()? == Some(b'\r') {
            scan.advance(1);
        }
        if scan.peek()? == Some(b'\n') {
            scan.advance(1);
        }
        rows.push(record);
    }
    let input: Input<R> = scan.input.into_inner();
    let mut document: LazyFile<R> = LazyFile {
        reader: input.reader,
        length: scan.offset,
        digest: input.hash.digest(),
        rows,
        options: options.clone(),
        stamp: None,
    };
    document.read_fields(eager, 0)?;
    Ok(document)
}
