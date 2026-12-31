use super::scalar::Literal;
use crate::{FonDump, FonError, FonValue};


pub(super) enum Edit {
    Delete,
    Update {
        field: String,
        operator: Option<char>,
        literal: Literal,
    },
}


impl Edit {
    pub(super) fn apply(self, dump: &mut FonDump, ids: &[u64]) -> Result<usize, FonError> {
        let Self::Update { field, operator, literal } = self else {
            return Ok(dump.remove_many(ids));
        };

        // Stage only the changed field. A type error, overflow or division by zero
        // in the last record must not leave the earlier records partially updated.
        let mut changes: Vec<FonValue> = Vec::with_capacity(ids.len());
        for &id in ids {
            let value: &FonValue = dump.get(id).and_then(|row| row.get(&field)).ok_or_else(|| {
                FonError::InvalidArgument(format!("Record {id} has no field '{field}'"))
            })?;
            let next: FonValue = literal.replacement(value, operator).ok_or_else(|| {
                FonError::InvalidArgument(format!("Invalid or out-of-range update of '{field}' on record {id}"))
            })?;
            changes.push(next);
        }
        for (&id, value) in ids.iter().zip(changes) {
            dump.bump_tree_gen(id);
            let target: &mut FonValue = dump.get_mut(id)
                .and_then(|row| row.get_mut(&field))
                .expect("validated field under exclusive dump borrow");
            *target = value;
        }
        Ok(ids.len())
    }
}
