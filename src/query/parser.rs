//! Recursive descent over a single statement. AND binds more tightly than OR.
//! Runs of AND/OR are flat, so only explicit parentheses cost stack depth.

use super::edit::{Assignment, Edit};
use super::scalar::{Literal, Number};
use super::{Comparison, Condition, Filter, Order, Select};
use crate::deserialize::parse_quoted;
use crate::FonError;


const MAX_DEPTH: usize = 32;


pub(super) struct Parser<'a> {
    rest: &'a str,
    length: usize,
}


impl<'a> Parser<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self {
            rest: text,
            length: text.len(),
        }
    }


    pub(super) fn select(mut self) -> Result<Select, FonError> {
        self.require("SELECT")?;
        let mut columns: Vec<String> = Vec::new();
        if !self.take("*") {
            loop {
                columns.push(self.path()?);
                if !self.take(",") {
                    break;
                }
            }
        }
        if self.keyword("FROM") {
            self.require("dump")?;
        }
        Ok(Select {
            columns: columns.into(),
            filter: self.filter(false)?,
        })
    }


    pub(super) fn create_index(mut self) -> Result<&'a str, FonError> {
        self.require("CREATE")?;
        self.require("INDEX")?;
        self.require("ON")?;
        let field: &str = self.identifier()?;
        self.finish()?;
        Ok(field)
    }


    pub(super) fn edit(mut self) -> Result<(Edit, Filter), FonError> {
        let edit: Edit = if self.keyword("UPDATE") {
            self.keyword("dump");
            self.require("SET")?;
            let mut assignments: Vec<Assignment> = Vec::new();
            loop {
                let assignment: Assignment = self.update()?;
                if assignments.iter().any(|other| other.field == assignment.field) {
                    return Err(self.error("a distinct update target"));
                }
                assignments.push(assignment);
                if !self.take(",") {
                    break;
                }
            }
            Edit::Update(assignments)
        } else {
            self.require("DELETE")?;
            if self.keyword("FROM") {
                self.require("dump")?;
            }
            Edit::Delete
        };
        Ok((edit, self.filter(true)?))
    }


    fn update(&mut self) -> Result<Assignment, FonError> {
        let field: String = self.identifier()?.to_owned();
        if !self.take("=") {
            return Err(self.error("'='"));
        }
        let start: &str = self.rest;
        let mut operator: Option<char> = None;
        if self.identifier().ok() == Some(field.as_str()) {
            self.trim();
            operator = self.rest.chars().next().filter(|c| matches!(c, '+' | '-' | '*' | '/'));
        }
        if operator.is_some() {
            self.rest = &self.rest[1..];
        } else {
            self.rest = start;
        }
        let literal: Literal = self.literal()?;
        if operator.is_some() && !matches!(literal, Literal::Number(_)) {
            return Err(self.error("a numeric operand"));
        }
        Ok(Assignment { field, operator, literal })
    }


    fn filter(&mut self, required: bool) -> Result<Filter, FonError> {
        let condition: Option<Condition> = if self.keyword("WHERE") {
            Some(self.or(0)?)
        } else if required {
            return Err(self.error("WHERE"));
        } else {
            None
        };
        let order: Option<Order> = if !required && self.keyword("ORDER") {
            self.require("BY")?;
            let path: String = self.path()?;
            let descending: bool = self.keyword("DESC");
            if !descending {
                self.keyword("ASC");
            }
            Some(Order { path, descending })
        } else {
            None
        };
        let limit: Option<usize> = if self.keyword("LIMIT") {
            self.trim();
            let digits: &str = self.digits();
            Some(digits.parse().map_err(|_| self.error("a nonnegative LIMIT"))?)
        } else {
            None
        };
        self.finish()?;
        Ok(Filter { condition, order, limit })
    }


    fn finish(&mut self) -> Result<(), FonError> {
        self.take(";");
        self.trim();
        if !self.rest.is_empty() {
            return Err(self.error("end of statement"));
        }
        Ok(())
    }


    fn or(&mut self, depth: usize) -> Result<Condition, FonError> {
        let first: Condition = self.and(depth)?;
        if !self.keyword("OR") {
            return Ok(first);
        }
        let mut terms: Vec<Condition> = vec![first, self.and(depth)?];
        while self.keyword("OR") {
            terms.push(self.and(depth)?);
        }
        Ok(Condition::Any(terms))
    }


    fn and(&mut self, depth: usize) -> Result<Condition, FonError> {
        let first: Condition = self.term(depth)?;
        if !self.keyword("AND") {
            return Ok(first);
        }
        let mut terms: Vec<Condition> = vec![first, self.term(depth)?];
        while self.keyword("AND") {
            terms.push(self.term(depth)?);
        }
        Ok(Condition::All(terms))
    }


    fn term(&mut self, depth: usize) -> Result<Condition, FonError> {
        if self.take("(") {
            if depth >= MAX_DEPTH {
                return Err(FonError::InvalidArgument("Query nesting exceeds 32 levels".into()));
            }
            let condition: Condition = self.or(depth + 1)?;
            if !self.take(")") {
                return Err(self.error("')'"));
            }
            return Ok(condition);
        }
        let path: String = self.path()?;
        if path.eq_ignore_ascii_case("EXISTS") && self.take("(") {
            let field: String = self.path()?;
            if !self.take(")") {
                return Err(self.error("')'"));
            }
            return Ok(Condition::Exists(field));
        }
        if self.keyword("IN") {
            if !self.take("(") {
                return Err(self.error("'('"));
            }
            let mut values: Vec<Literal> = vec![self.literal()?];
            while self.take(",") {
                values.push(self.literal()?);
            }
            if !self.take(")") {
                return Err(self.error("')'"));
            }
            return Ok(Condition::In(path, values));
        }
        if self.keyword("BETWEEN") {
            let low: Literal = self.literal()?;
            self.require("AND")?;
            let high: Literal = self.literal()?;
            return Ok(Condition::All(vec![
                Condition::Test(path.clone(), Comparison::AtLeast, low),
                Condition::Test(path, Comparison::AtMost, high),
            ]));
        }
        let op: Comparison = if self.take("=") {
            Comparison::Equal
        } else if self.take("<>") || self.take("!=") {
            Comparison::Different
        } else if self.take("<=") {
            Comparison::AtMost
        } else if self.take(">=") {
            Comparison::AtLeast
        } else if self.take("<") {
            Comparison::Less
        } else if self.take(">") {
            Comparison::Greater
        } else {
            return Err(self.error("a comparison operator"));
        };
        Ok(Condition::Test(path, op, self.literal()?))
    }


    fn literal(&mut self) -> Result<Literal, FonError> {
        if self.keyword("true") {
            return Ok(Literal::Bool(true));
        }
        if self.keyword("false") {
            return Ok(Literal::Bool(false));
        }
        if self.rest.starts_with('"') {
            let (value, used) = parse_quoted(self.rest).map_err(|_| self.error("a FON string"))?;
            self.rest = &self.rest[used..];
            return Ok(Literal::Text(value));
        }
        if self.take("'") {
            let mut value: String = String::new();
            loop {
                let (part, rest) = self.rest.split_once('\'').ok_or_else(|| self.error("closing quote"))?;
                value.push_str(part);
                if let Some(after) = rest.strip_prefix('\'') {
                    value.push('\'');
                    self.rest = after;
                } else {
                    self.rest = rest;
                    return Ok(Literal::Text(value));
                }
            }
        }
        self.number().map(Literal::Number)
    }


    fn number(&mut self) -> Result<Number, FonError> {
        let start: &str = self.rest;
        self.sign();
        if self.digits().is_empty() {
            return Err(self.error("a scalar literal"));
        }
        let fraction: bool = self.rest.starts_with('.');
        if fraction {
            self.rest = &self.rest[1..];
            if self.digits().is_empty() {
                return Err(self.error("fractional digits"));
            }
        }
        let exponent: bool = self.rest.starts_with(['e', 'E']);
        if exponent {
            self.rest = &self.rest[1..];
            self.sign();
            if self.digits().is_empty() {
                return Err(self.error("exponent digits"));
            }
        }
        let token: &str = &start[..start.len() - self.rest.len()];
        if fraction || exponent {
            return token.parse::<f64>().ok().filter(|v| v.is_finite())
                .map(Number::Float).ok_or_else(|| self.error("a finite number"));
        }
        token.parse::<i128>().ok()
            .filter(|v| (i128::from(i64::MIN)..=i128::from(u64::MAX)).contains(v))
            .map(Number::Int).ok_or_else(|| self.error("a signed or unsigned 64-bit integer"))
    }


    fn sign(&mut self) {
        if self.rest.starts_with(['-', '+']) {
            self.rest = &self.rest[1..];
        }
    }


    fn digits(&mut self) -> &'a str {
        let start: &str = self.rest;
        self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
        &start[..start.len() - self.rest.len()]
    }


    fn path(&mut self) -> Result<String, FonError> {
        let mut name: String = self.identifier()?.to_owned();
        let mut depth: i32 = 0;
        while self.take(".") {
            depth += 1;
            if depth > crate::MAX_NESTING_DEPTH {
                return Err(self.error("a shorter field path"));
            }
            name.push('.');
            name.push_str(self.identifier()?);
        }
        Ok(name)
    }


    fn identifier(&mut self) -> Result<&'a str, FonError> {
        self.trim();
        let start: &str = self.rest;
        if !start.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return Err(self.error("a field name"));
        }
        self.rest = start.trim_start_matches(identifier_char);
        Ok(&start[..start.len() - self.rest.len()])
    }


    fn require(&mut self, word: &str) -> Result<(), FonError> {
        if !self.keyword(word) {
            return Err(self.error(word));
        }
        Ok(())
    }


    fn keyword(&mut self, word: &str) -> bool {
        self.trim();
        let Some((head, tail)) = self.rest.split_at_checked(word.len()) else {
            return false;
        };
        if !head.eq_ignore_ascii_case(word) || tail.starts_with(identifier_char) {
            return false;
        }
        self.rest = tail;
        true
    }


    fn take(&mut self, symbol: &str) -> bool {
        self.trim();
        if let Some(rest) = self.rest.strip_prefix(symbol) {
            self.rest = rest;
            return true;
        }
        false
    }


    fn trim(&mut self) {
        self.rest = self.rest.trim_start();
    }


    fn error(&self, expected: &str) -> FonError {
        let offset: usize = self.length - self.rest.len();
        FonError::InvalidArgument(format!("Query byte {offset}: expected {expected}"))
    }
}


fn identifier_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}
