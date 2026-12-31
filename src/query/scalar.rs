use std::cmp::Ordering;

use crate::FonValue;


#[derive(Debug)]
pub(super) enum Literal {
    Number(Number),
    Text(String),
    Bool(bool),
}


#[derive(Clone, Copy, Debug)]
pub(super) enum Number {
    Int(i128),
    Float(f64),
}


impl Literal {
    pub(super) fn compare(&self, value: &FonValue) -> Option<Ordering> {
        match (value, self) {
            (FonValue::String(text), Self::Text(expected)) => Some(text.cmp(expected)),
            (FonValue::Bool(flag), Self::Bool(expected)) => Some(flag.cmp(expected)),
            (value, Self::Number(expected)) => Number::read(value)?.compare(*expected),
            _ => None,
        }
    }


    pub(super) fn replacement(&self, value: &FonValue, operator: Option<char>) -> Option<FonValue> {
        match (value, self, operator) {
            (FonValue::String(_), Self::Text(text), None) => Some(FonValue::String(text.clone())),
            (FonValue::Bool(_), Self::Bool(flag), None) => Some(FonValue::Bool(*flag)),
            (value, Self::Number(rhs), op) => {
                let left: Number = Number::read(value)?;
                let result: Number = match op {
                    Some(operator) => left.calculate(operator, *rhs)?,
                    None => *rhs,
                };
                result.into_kind(value)
            }
            _ => None,
        }
    }
}


impl Number {
    pub(super) fn read(value: &FonValue) -> Option<Self> {
        match value {
            FonValue::Byte(v) => Some(Self::Int(i128::from(*v))),
            FonValue::Short(v) => Some(Self::Int(i128::from(*v))),
            FonValue::Int(v) => Some(Self::Int(i128::from(*v))),
            FonValue::UInt(v) => Some(Self::Int(i128::from(*v))),
            FonValue::Long(v) => Some(Self::Int(i128::from(*v))),
            FonValue::ULong(v) => Some(Self::Int(i128::from(*v))),
            FonValue::Float(v) => Some(Self::Float(f64::from(*v))),
            FonValue::Double(v) => Some(Self::Float(*v)),
            _ => None,
        }
    }


    fn compare(self, rhs: Self) -> Option<Ordering> {
        match (self, rhs) {
            (Self::Int(a), Self::Int(b)) => Some(a.cmp(&b)),
            (Self::Float(a), Self::Float(b)) => a.partial_cmp(&b),
            (Self::Int(a), Self::Float(b)) => compare_mixed(a, b),
            (Self::Float(a), Self::Int(b)) => compare_mixed(b, a).map(Ordering::reverse),
        }
    }


    fn float(self) -> f64 {
        match self {
            Self::Int(value) => value as f64,
            Self::Float(value) => value,
        }
    }


    fn calculate(self, op: char, rhs: Self) -> Option<Self> {
        if let (Self::Int(a), Self::Int(b)) = (self, rhs) {
            return match op {
                '+' => a.checked_add(b),
                '-' => a.checked_sub(b),
                '*' => a.checked_mul(b),
                '/' => a.checked_div(b),
                _ => None,
            }.map(Self::Int);
        }
        let a: f64 = self.float();
        let b: f64 = rhs.float();
        let value: f64 = match op {
            '+' => a + b,
            '-' => a - b,
            '*' => a * b,
            '/' if b != 0.0 => a / b,
            _ => return None,
        };
        Some(Self::Float(value))
    }


    fn into_kind(self, kind: &FonValue) -> Option<FonValue> {
        match (kind, self) {
            (FonValue::Byte(_), Self::Int(v)) => Some(FonValue::Byte(v.try_into().ok()?)),
            (FonValue::Short(_), Self::Int(v)) => Some(FonValue::Short(v.try_into().ok()?)),
            (FonValue::Int(_), Self::Int(v)) => Some(FonValue::Int(v.try_into().ok()?)),
            (FonValue::UInt(_), Self::Int(v)) => Some(FonValue::UInt(v.try_into().ok()?)),
            (FonValue::Long(_), Self::Int(v)) => Some(FonValue::Long(v.try_into().ok()?)),
            (FonValue::ULong(_), Self::Int(v)) => Some(FonValue::ULong(v.try_into().ok()?)),
            (FonValue::Float(_), value) => {
                let result: f32 = value.float() as f32;
                result.is_finite().then_some(FonValue::Float(result))
            }
            (FonValue::Double(_), value) => {
                let result: f64 = value.float();
                result.is_finite().then_some(FonValue::Double(result))
            }
            _ => None,
        }
    }
}


// Casting the integer to f64 first would collapse adjacent IDs above 2^53.
// The integer is at most 64 bits, so even a saturating cast to i128 orders
// out-of-range floats correctly. Compare the fraction only on an exact tie.
fn compare_mixed(integer: i128, float: f64) -> Option<Ordering> {
    if float.is_nan() {
        return None;
    }
    let order: Ordering = integer.cmp(&(float as i128));
    if order == Ordering::Equal {
        return 0.0f64.partial_cmp(&float.fract());
    }
    Some(order)
}


// Keep a total order even when a column mixes scalar types. Missing, compound
// and NaN values form one group at the end in both directions.
pub(super) fn sort_values(left: Option<&FonValue>, right: Option<&FonValue>, descending: bool) -> Ordering {
    fn rank(value: Option<&FonValue>) -> u8 {
        match value {
            Some(FonValue::Bool(_)) => 1,
            Some(FonValue::String(_)) => 3,
            Some(v) if Number::read(v).is_some_and(|n| !n.float().is_nan()) => 2,
            _ => 4,
        }
    }

    let a: u8 = rank(left);
    let b: u8 = rank(right);
    if a == 4 || b == 4 {
        return a.cmp(&b);
    }
    let order: Ordering = match (left, right) {
        (Some(FonValue::String(x)), Some(FonValue::String(y))) => x.cmp(y),
        (Some(FonValue::Bool(x)), Some(FonValue::Bool(y))) => x.cmp(y),
        (Some(x), Some(y)) if a == 2 && b == 2 => {
            Number::read(x).unwrap().compare(Number::read(y).unwrap()).unwrap()
        }
        _ => a.cmp(&b),
    };
    if descending {
        return order.reverse();
    }
    order
}
