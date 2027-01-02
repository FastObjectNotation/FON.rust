//! Selective reads validate requested values with the same parser as a full
//! record. Other fields only need structural boundaries.

use std::sync::Arc;

use memchr::memchr;

use super::record::{parse_primitive, parse_value};
use super::scalar::{after_separator, string_end};
use super::scan::{find_closing_brace, find_closing_bracket, token_end};
use super::{strip_line_end, DeserializeOptions, KeyInterner};
use crate::{FonCollection, FonError, FonValue};


#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ReadMode {
    Predicate,
    Projection,
}


/// One tree of requested keys per query. Share keys between output records.
#[derive(Default)]
pub(crate) struct Fields {
    keys: Vec<Field>,
}


struct Field {
    name: Arc<str>,
    whole: bool,
    children: Fields,
}


impl Fields {
    pub(crate) fn add(&mut self, path: &str) {
        let mut current: &mut Self = self;
        let mut parts: std::iter::Peekable<std::str::Split<'_, char>> = path.split('.').peekable();
        while let Some(key) = parts.next() {
            let index: usize = current.keys.iter().position(|f| f.name.as_ref() == key).unwrap_or_else(|| {
                current.keys.push(Field {
                    name: Arc::from(key),
                    whole: false,
                    children: Fields::default(),
                });
                current.keys.len() - 1
            });
            let field: &mut Field = &mut current.keys[index];
            if parts.peek().is_none() {
                field.whole = true;
            }
            current = &mut field.children;
        }
    }


    pub(crate) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }


    pub(crate) fn read(
        &self,
        line: &[u8],
        opts: &DeserializeOptions,
        mode: ReadMode
    ) -> Result<FonCollection, FonError> {
        self.read_body(strip_line_end(line), opts, mode, 0)
    }


    fn read_body(
        &self,
        line: &[u8],
        opts: &DeserializeOptions,
        mode: ReadMode,
        depth: i32
    ) -> Result<FonCollection, FonError> {
        if depth > opts.depth_limit() && depth > 0 {
            return Err(FonError::Parse("Maximum nesting depth exceeded".into()));
        }
        let mut result: FonCollection = FonCollection::with_capacity(self.keys.len().min(16));
        scan_fields(line, |key, kind, token| {
            let Some(field) = self.keys.iter().find(|field| field.name.as_bytes() == key) else {
                return Ok(false);
            };
            let whole: bool = mode == ReadMode::Projection && field.whole;
            let value: FonValue = if whole {
                decode(token, kind, opts, depth)?
            } else if kind == b'o' && token.starts_with(b"{") && !field.children.is_empty() {
                let body: &[u8] = &token[1..token.len() - 1];
                FonValue::Object(Box::new(field.children.read_body(body, opts, mode, depth + 1)?))
            } else if !field.whole {
                return Ok(false);
            } else if compound(kind, token) {
                // A non-comparable presence marker for EXISTS, private to the predicate.
                FonValue::ByteArray(Vec::new())
            } else {
                decode(token, kind, opts, depth)?
            };
            result.add(Arc::clone(&field.name), value);
            Ok(result.len() == self.keys.len())
        })?;
        Ok(result)
    }
}


// Index construction needs neither a temporary row nor allocated field names.
pub(super) fn index_fields(
    line: &[u8],
    fields: &[&str],
    opts: &DeserializeOptions,
    mut emit: impl FnMut(usize, FonValue)
) -> Result<bool, FonError> {
    let mut matched: usize = 0;
    scan_fields(line, |key, kind, token| {
        if let Some(i) = fields.iter().position(|field| field.as_bytes() == key) {
            if !compound(kind, token) {
                emit(i, decode(token, kind, opts, 0)?);
            }
            matched += 1;
        }
        Ok(matched == fields.len())
    })
}


fn compound(kind: u8, token: &[u8]) -> bool {
    matches!(kind, b'o' | b'r') || token.starts_with(b"[")
}


pub(super) fn decode(token: &[u8], kind: u8, opts: &DeserializeOptions, depth: i32) -> Result<FonValue, FonError> {
    // parse_value assumes UTF-8. Only the exact validated slice is passed in.
    std::str::from_utf8(token).map_err(|_| FonError::Parse("Invalid UTF-8 in input".into()))?;
    if kind != b's' && !compound(kind, token) {
        return parse_primitive(token, kind);
    }
    let (value, used) = parse_value(token, kind, depth, opts, &mut KeyInterner::new())?;
    if used != token.len() {
        return Err(FonError::Parse("Invalid field value".into()));
    }
    Ok(value)
}


// True only if all requested fields ended before a separator. In that case
// even an incomplete line has enough information to index its prefix safely.
fn scan_fields(
    line: &[u8],
    mut visit: impl FnMut(&[u8], u8, &[u8]) -> Result<bool, FonError>
) -> Result<bool, FonError> {
    let mut pos: usize = 0;
    while pos < line.len() {
        let header: &[u8] = &line[pos..];
        let end: usize = memchr(b'=', header).ok_or_else(|| FonError::Parse("Expected field".into()))?;
        if header.get(end + 2) != Some(&b':') {
            return Err(FonError::Parse("Expected type:value".into()));
        }
        let data: &[u8] = &header[end + 3..];
        let size: usize = match data.first() {
            Some(b'"') => string_end(data)?.0 + 1,
            Some(b'{') => find_closing_brace(data)? + 1,
            Some(b'[') => find_closing_bracket(data)? + 1,
            _ => token_end(data),
        };
        if visit(&header[..end], header[end + 1], &data[..size])? && data.get(size) == Some(&b',') {
            return Ok(true);
        }
        pos += end + 3 + size;
        if pos < line.len() {
            pos = after_separator(line, pos)?;
        }
    }
    Ok(false)
}
