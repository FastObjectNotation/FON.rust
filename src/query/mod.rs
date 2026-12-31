//! Small, single-dump queries. Predicates borrow values, including nested fields.
//! A selection owns only its column names and the matching record IDs.

use std::cmp::Ordering;
use std::sync::Arc;

use crate::{FonCollection, FonDump, FonError, FonValue};

mod edit;
mod file;
mod index;
mod parser;
mod scalar;

pub(crate) use index::FieldIndexes;
use parser::Parser;
use scalar::Literal;


/// A compiled SELECT, reusable across dumps or individual records.
#[derive(Debug)]
pub struct Select {
    columns: Arc<[String]>,
    filter: Filter,
}


/// An ordered set of borrowed rows. Dropping it releases the borrow of the dump.
#[derive(Debug)]
pub struct Selection<'a> {
    dump: &'a FonDump,
    columns: Arc<[String]>,
    ids: Vec<u64>,
}


/// A projection of one matching record. Missing columns have no value.
#[derive(Debug)]
pub struct Row<'a> {
    pub id: u64,
    record: &'a FonCollection,
    columns: &'a [String],
}


#[derive(Debug)]
struct Filter {
    condition: Option<Condition>,
    order: Option<Order>,
    limit: Option<usize>,
}


#[derive(Debug)]
struct Order {
    path: String,
    descending: bool,
}


#[derive(Debug)]
enum Condition {
    Exists(String),
    In(String, Vec<Literal>),
    Test(String, Comparison, Literal),
    All(Vec<Condition>),
    Any(Vec<Condition>),
}


#[derive(Debug)]
enum Comparison {
    Equal,
    Different,
    Less,
    Greater,
    AtMost,
    AtLeast,
}


impl FonDump {
    /// Parse and run a SELECT. Use Select::parse to reuse the same predicate.
    pub fn select(&self, text: &str, max_threads: i32) -> Result<Selection<'_>, FonError> {
        Ok(Select::parse(text)?.run(self, max_threads))
    }


    /// Run one UPDATE or DELETE with a mandatory WHERE clause. Returns the
    /// matched count. Any evaluation error leaves the entire dump unchanged.
    pub fn execute(&mut self, text: &str, max_threads: i32) -> Result<usize, FonError> {
        let (edit, filter) = Parser::new(text).edit()?;
        let ids: Vec<u64> = filter.ids(self, max_threads);
        edit.apply(self, &ids)
    }
}


impl Select {
    pub fn parse(text: &str) -> Result<Self, FonError> {
        Parser::new(text).select()
    }


    /// Check only the WHERE condition, independent of the result limit.
    pub fn matches(&self, record: &FonCollection) -> bool {
        self.filter.matches(record)
    }


    pub fn run<'a>(&self, dump: &'a FonDump, max_threads: i32) -> Selection<'a> {
        Selection {
            dump,
            columns: Arc::clone(&self.columns),
            ids: self.filter.ids(dump, max_threads),
        }
    }
}


impl Selection<'_> {
    pub fn ids(&self) -> &[u64] {
        &self.ids
    }


    /// Release the dump borrow while retaining the matching IDs for later edits.
    pub fn into_ids(self) -> Vec<u64> {
        self.ids
    }


    pub fn rows(&self) -> impl ExactSizeIterator<Item = Row<'_>> {
        self.ids.iter().map(|&id| Row {
            id,
            record: self.dump.get(id).expect("a borrowed dump cannot change"),
            columns: &self.columns,
        })
    }
}


impl<'a> Row<'a> {
    pub fn get(&self, path: &str) -> Option<&'a FonValue> {
        if self.columns.is_empty() || self.columns.iter().any(|name| name == path) {
            return lookup(self.record, path);
        }
        None
    }


    /// Make an independent record with the same projection as an indexed read.
    /// Missing fields are omitted and repeated paths produce a single key.
    pub fn to_collection(&self) -> FonCollection {
        if self.columns.is_empty() {
            return self.record.clone();
        }
        let mut output: FonCollection = FonCollection::with_capacity(self.columns.len().min(self.record.len()));
        for (path, field) in self.fields() {
            if let Some(value) = field {
                if output.get(path).is_none() {
                    output.add(path, value.clone());
                }
            }
        }
        output
    }


    /// Fields follow the SELECT list, or the original field order for SELECT *.
    pub fn fields(&self) -> impl Iterator<Item = (&'a str, Option<&'a FonValue>)> {
        let record: &FonCollection = self.record;
        let projected = self.columns.iter().map(move |name| (name.as_str(), lookup(record, name)));
        let all: usize = if self.columns.is_empty() {
            record.len()
        } else {
            0
        };
        projected.chain(record.iter().take(all).map(|(key, value)| (key.as_ref(), Some(value))))
    }
}


impl Filter {
    fn matches(&self, record: &FonCollection) -> bool {
        self.condition.as_ref().is_none_or(|test| test.matches(record))
    }


    fn ids(&self, dump: &FonDump, threads: i32) -> Vec<u64> {
        let Some(order) = &self.order else {
            return dump.matching_ids(|record| self.matches(record), self.limit, threads);
        };
        if self.limit == Some(0) {
            return Vec::new();
        }
        let mut ids: Vec<u64> = dump.matching_ids(|record| self.matches(record), None, threads);
        ids.sort_by(|a, b| {
            let left: Option<&FonValue> = dump.get(*a).and_then(|row| lookup(row, &order.path));
            let right: Option<&FonValue> = dump.get(*b).and_then(|row| lookup(row, &order.path));
            scalar::sort_values(left, right, order.descending)
        });
        ids.truncate(self.limit.unwrap_or(usize::MAX));
        ids
    }
}


impl Condition {
    fn matches(&self, record: &FonCollection) -> bool {
        match self {
            Self::Exists(path) => lookup(record, path).is_some(),
            Self::In(path, values) => lookup(record, path).is_some_and(|field| {
                values.iter().any(|value| value.compare(field) == Some(Ordering::Equal))
            }),
            Self::All(terms) => terms.iter().all(|term| term.matches(record)),
            Self::Any(terms) => terms.iter().any(|term| term.matches(record)),
            Self::Test(path, op, literal) => {
                let Some(order) = lookup(record, path).and_then(|value| literal.compare(value)) else {
                    return false;
                };
                match op {
                    Comparison::Equal => order == Ordering::Equal,
                    Comparison::Different => order != Ordering::Equal,
                    Comparison::Less => order == Ordering::Less,
                    Comparison::Greater => order == Ordering::Greater,
                    Comparison::AtMost => order != Ordering::Greater,
                    Comparison::AtLeast => order != Ordering::Less,
                }
            }
        }
    }
}


fn lookup<'a>(record: &'a FonCollection, path: &str) -> Option<&'a FonValue> {
    let mut keys: std::str::Split<'_, char> = path.split('.');
    let mut value: &FonValue = record.get(keys.next()?)?;
    for key in keys {
        let FonValue::Object(child) = value else {
            return None;
        };
        value = child.get(key)?;
    }
    Some(value)
}
