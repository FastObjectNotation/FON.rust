use super::scalar::Literal;
use crate::{FonCollection, FonDump, FonError, FonValue};


pub(super) enum Edit {
    Delete,
    Update(Vec<Assignment>),
}


pub(super) struct Assignment {
    pub field: String,
    pub operator: Option<char>,
    pub literal: Literal,
}


impl Edit {
    pub(super) fn apply(self, dump: &mut FonDump, ids: &[u64]) -> Result<usize, FonError> {
        let Self::Update(assignments) = self else {
            return Ok(dump.remove_many(ids));
        };

        // Stage only the changed fields. A type error, overflow or division by zero
        // in the last record must not leave the earlier records partially updated.
        let mut changes: Vec<FonValue> = Vec::new();
        for &id in ids {
            let row: &FonCollection = dump.get(id).expect("matched record");
            for Assignment { field, operator, literal } in &assignments {
                let value: &FonValue = row.get(field).ok_or_else(|| {
                    FonError::InvalidArgument(format!("Record {id} has no field '{field}'"))
                })?;
                let next: FonValue = literal.replacement(value, *operator).ok_or_else(|| {
                    FonError::InvalidArgument(format!("Invalid or out-of-range update of '{field}' on record {id}"))
                })?;
                changes.push(next);
            }
        }
        let mut changes: std::vec::IntoIter<FonValue> = changes.into_iter();
        for &id in ids {
            dump.bump_tree_gen(id);
            let row: &mut FonCollection = dump.get_mut(id).expect("matched record");
            for assignment in &assignments {
                let target: &mut FonValue = row.get_mut(&assignment.field).expect("validated field");
                *target = changes.next().expect("one value per assignment");
            }
        }
        Ok(ids.len())
    }
}
