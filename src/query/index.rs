//! Equality indexes for immutable sources. Each posting list is in file order.
//! Simple equality and IN postings are exact. Compound predicates are rechecked.

use std::borrow::Cow;
use std::collections::HashMap;

use super::scalar::{Literal, Number};
use super::{Comparison, Condition};
use crate::{FonError, FonValue};


#[derive(Debug, Default)]
pub(crate) struct FieldIndexes {
    columns: Vec<(String, HashMap<Key, Vec<u64>>)>,
}


#[derive(Debug, Hash, Eq, PartialEq)]
enum Key {
    Text(String),
    Int(i128),
    Float(u64),
    Bool(bool),
}


impl Key {
    // Match the query engine's mixed numeric equality, including both signed
    // zeros and exact integers above the f64 precision boundary.
    fn number(value: Number) -> Option<Self> {
        match value {
            Number::Int(v) => Some(Self::Int(v)),
            Number::Float(v) if v.is_nan() => None,
            Number::Float(v) if v.trunc() == v && v >= i64::MIN as f64 && v < 18446744073709551616.0 => {
                Some(Self::Int(v as i128))
            }
            Number::Float(v) => Some(Self::Float(v.to_bits())),
        }
    }


    fn from_value(value: &FonValue) -> Option<Self> {
        match value {
            FonValue::String(text) => Some(Self::Text(text.clone())),
            FonValue::Bool(flag) => Some(Self::Bool(*flag)),
            value => Self::number(Number::read(value)?),
        }
    }


    fn from_literal(value: &Literal) -> Option<Self> {
        match value {
            Literal::Text(text) => Some(Self::Text(text.clone())),
            Literal::Bool(flag) => Some(Self::Bool(*flag)),
            Literal::Number(number) => Self::number(*number),
        }
    }
}


impl FieldIndexes {
    pub(crate) fn new(fields: &[&str]) -> Result<Self, FonError> {
        let mut indexes: Self = Self::default();
        for &field in fields {
            if field.is_empty() || field.contains('.') {
                return Err(FonError::InvalidArgument("Indexes require top-level fields".into()));
            }
            crate::types::validate_key(field)?;
            if indexes.names().any(|name| name == field) {
                return Err(FonError::InvalidArgument(format!("Duplicate index '{field}'")));
            }
            indexes.columns.push((field.to_owned(), HashMap::new()));
        }
        Ok(indexes)
    }


    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.columns.iter().map(|(name, _)| name.as_str())
    }


    pub(crate) fn extend(&mut self, other: Self) {
        self.columns.extend(other.columns);
    }


    pub(crate) fn insert(&mut self, id: u64, field: usize, value: FonValue) {
        let key: Option<Key> = match value {
            FonValue::String(text) => Some(Key::Text(text)),
            _ => Key::from_value(&value),
        };
        if let Some(key) = key {
            self.columns[field].1.entry(key).or_default().push(id);
        }
    }


    pub(crate) fn lookup(&self, name: &str, value: &FonValue) -> Option<&[u64]> {
        self.find(name, Key::from_value(value)?)
    }


    fn find(&self, name: &str, key: Key) -> Option<&[u64]> {
        let (_, values): &(String, HashMap<Key, Vec<u64>>) = self.columns.iter().find(|(key, _)| key == name)?;
        Some(values.get(&key).map_or(&[], Vec::as_slice))
    }
}


impl Condition {
    pub(super) fn candidates<'a>(&self, indexes: &'a FieldIndexes) -> Option<Cow<'a, [u64]>> {
        match self {
            Self::Test(name, Comparison::Equal, literal) => {
                indexes.find(name, Key::from_literal(literal)?).map(Cow::Borrowed)
            }
            Self::In(name, values) => {
                let mut ids: Vec<u64> = Vec::new();
                for value in values {
                    ids.extend_from_slice(indexes.find(name, Key::from_literal(value)?)?);
                }
                ids.sort_unstable();
                ids.dedup();
                Some(Cow::Owned(ids))
            }
            Self::All(terms) => terms.iter()
                .filter_map(|term| term.candidates(indexes))
                .min_by_key(|ids| ids.len()),
            Self::Any(terms) => {
                // A single unindexed branch can match any row, so fall back to a scan.
                let mut ids: Vec<u64> = Vec::new();
                for term in terms {
                    ids.extend_from_slice(&term.candidates(indexes)?);
                }
                ids.sort_unstable();
                ids.dedup();
                Some(Cow::Owned(ids))
            }
            _ => None,
        }
    }
}
