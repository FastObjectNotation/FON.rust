//! File queries use ordered index postings when available. Contiguous matches
//! share an I/O request. Only selected records and values outlive the batch.

use std::borrow::Cow;
use std::io::{Read, Seek};

use rayon::prelude::*;

use super::parser::Parser;
use super::{lookup, scalar, Comparison, Condition, Select};
use crate::deserialize::{at_line, parse_batch, parse_line, Fields, ReadMode};
use crate::pool;
use crate::{DeserializeOptions, FonCollection, FonError, FonValue, IndexedFile};


const BATCH_BYTES: u64 = 4 << 20;
const BATCH_ROWS: usize = 8192;


struct Plan<'a> {
    query: &'a Select,
    predicate: Fields,
    projection: Fields,
}


struct Match {
    id: u64,
    row: FonCollection,
    sort_key: Option<FonValue>,
}


impl<R: Read + Seek> IndexedFile<R> {
    /// Accepts CREATE INDEX ON field. The reader always remains read-only.
    pub fn execute(&mut self, text: &str) -> Result<(), FonError> {
        self.create_index(Parser::new(text).create_index()?)
    }


    /// Return owned projections with their original file IDs in query order.
    /// A projected path such as bounds.x becomes the literal key "bounds.x".
    pub fn select(&mut self, text: &str, max_threads: i32) -> Result<Vec<(u64, FonCollection)>, FonError> {
        self.run_select(&Select::parse(text)?, max_threads)
    }


    /// Apply a previously compiled SELECT without materializing the full dump.
    pub fn run_select(
        &mut self,
        query: &Select,
        max_threads: i32
    ) -> Result<Vec<(u64, FonCollection)>, FonError> {
        let limit: usize = query.filter.limit.unwrap_or(usize::MAX);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let plan: Plan<'_> = Plan::new(query);
        let candidates: Option<Cow<'_, [u64]>> = query.filter.condition.as_ref()
            .and_then(|test| test.candidates(&self.index.fields));
        let offsets: &[u64] = &self.index.offsets;
        let count: usize = candidates.as_ref().map_or(self.len(), |ids| ids.len());
        let index_at = |i: usize| candidates.as_ref().map_or(i, |ids| ids[i] as usize);
        let mut bytes: Vec<u8> = Vec::new();
        let mut results: Vec<Match> = Vec::new();
        let mut cursor: usize = 0;
        let stop_early: bool = query.filter.order.is_none() && query.filter.limit.is_some();
        let exact: bool = query.filter.condition.is_none() || (candidates.is_some() && matches!(
            query.filter.condition,
            Some(Condition::Test(_, Comparison::Equal, _) | Condition::In(_, _))
        ));
        let full_batch: bool = exact && query.columns.is_empty() && query.filter.order.is_none();

        while cursor < count {
            let first: usize = index_at(cursor);
            let start: u64 = offsets[first];
            let mut end: usize = first + 1;
            cursor += 1;
            while cursor < count && end - first < BATCH_ROWS && index_at(cursor) == end
                && offsets[end + 1] - start <= BATCH_BYTES {
                if stop_early && end - first >= limit - results.len() && exact {
                    break;
                }
                end += 1;
                cursor += 1;
            }

            Self::read_range(&mut self.reader, start..offsets[end], &mut bytes)?;
            let opts: &DeserializeOptions = &self.opts;
            // A whole contiguous canvas can use the regular parallel reader's
            // schema and key reuse. Keep the original file IDs and line errors.
            if full_batch && end - first >= 512 {
                let mut records: Vec<FonCollection> = Vec::with_capacity(end - first);
                pool::run(max_threads, || parse_batch(&bytes, opts, &mut records, first))?;
                results.extend(records.into_iter().enumerate().map(|(i, row)| Match {
                    id: (first + i) as u64,
                    row,
                    sort_key: None,
                }));
                if results.len() == limit {
                    break;
                }
                continue;
            }
            let evaluate = |id: usize| -> Result<Option<Match>, FonError> {
                let from: usize = (offsets[id] - start) as usize;
                let to: usize = (offsets[id + 1] - start) as usize;
                plan.evaluate(id as u64, &bytes[from..to], opts).map_err(|error| at_line(error, id + 1))
            };
            if stop_early || max_threads == 1 || end - first < 512 {
                for id in first..end {
                    if let Some(row) = evaluate(id)? {
                        results.push(row);
                        if stop_early && results.len() == limit {
                            break;
                        }
                    }
                }
                if stop_early && results.len() == limit {
                    break;
                }
            } else {
                let batch: Vec<Result<Option<Match>, FonError>> = pool::run(max_threads, || {
                    (first..end).into_par_iter().map(evaluate).collect()
                });
                for row in batch {
                    results.extend(row?);
                }
            }
        }

        if let Some(order) = &query.filter.order {
            results.sort_by(|a, b| {
                scalar::sort_values(a.sort_key.as_ref(), b.sort_key.as_ref(), order.descending)
            });
            results.truncate(limit);
        }
        Ok(results.into_iter().map(|item| (item.id, item.row)).collect())
    }
}


impl<'a> Plan<'a> {
    fn new(query: &'a Select) -> Self {
        let mut predicate: Fields = Fields::default();
        if let Some(condition) = &query.filter.condition {
            condition.fields(&mut predicate);
        }
        if let Some(order) = &query.filter.order {
            predicate.add(&order.path);
        }
        let mut projection: Fields = Fields::default();
        for path in query.columns.iter() {
            projection.add(path);
        }
        Self { query, predicate, projection }
    }


    fn evaluate(&self, id: u64, line: &[u8], opts: &DeserializeOptions) -> Result<Option<Match>, FonError> {
        let sort_key: Option<FonValue> = if self.predicate.is_empty() {
            None
        } else {
            let test: FonCollection = self.predicate.read(line, opts, ReadMode::Predicate)?;
            if !self.query.matches(&test) {
                return Ok(None);
            }
            self.query.filter.order.as_ref()
                .and_then(|order| lookup(&test, &order.path))
                .filter(|value| matches!(value, FonValue::String(_) | FonValue::Bool(_))
                    || scalar::Number::read(value).is_some())
                .cloned()
        };

        let row: FonCollection = if self.projection.is_empty() {
            parse_line(line, opts)?
        } else {
            self.project(line, opts)?
        };
        Ok(Some(Match { id, row, sort_key }))
    }


    fn project(&self, line: &[u8], opts: &DeserializeOptions) -> Result<FonCollection, FonError> {
        let mut selected: FonCollection = self.projection.read(line, opts, ReadMode::Projection)?;
        let columns: &[String] = &self.query.columns;
        let mut output: FonCollection = FonCollection::with_capacity(columns.len());
        for path in columns {
            if output.get(path).is_some() {
                continue;
            }
            let value: Option<FonValue> = if path.contains('.') || columns.iter().any(|other| {
                other.split_once('.').is_some_and(|(root, _)| root == path)
            }) {
                lookup(&selected, path).cloned()
            } else {
                selected.take_field(path)
            };
            if let Some(value) = value {
                output.add(path.as_str(), value);
            }
        }
        Ok(output)
    }
}


impl Condition {
    fn fields(&self, fields: &mut Fields) {
        match self {
            Self::Any(terms) | Self::All(terms) => {
                for term in terms {
                    term.fields(fields);
                }
            }
            Self::Test(path, ..) | Self::In(path, _) | Self::Exists(path) => fields.add(path),
        }
    }
}
