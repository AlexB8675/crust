//! The arithmetic of the language on known values. A program does the same when it runs.

use std::cmp::Ordering;

use crust_hir::BinaryOp;

use crate::constants::ConstValue;
use crate::types::{FloatType, IntType, Type};

/// Cuts a number to the size of a type, as a conversion does.
pub(crate) fn wrap(value: i128, ty: IntType) -> i128 {
    let unused = i128::BITS - ty.bits();
    match ty.signed() {
        true => value << unused >> unused,
        false => ((value as u128) << unused >> unused) as i128,
    }
}

pub(crate) fn fits(value: i128, ty: IntType) -> bool {
    (ty.min()..=ty.max()).contains(&value)
}

/// Calculates with whole numbers. Returns `None` if the result is too large. The right side isn't zero in a division,
/// and smaller than the number of bits in a shift.
pub(crate) fn whole(op: BinaryOp, left: i128, right: i128, ty: IntType) -> Option<i128> {
    let result = match op {
        BinaryOp::Add => left + right,
        BinaryOp::Sub => left - right,
        BinaryOp::Mul => left.checked_mul(right)?,
        BinaryOp::Div => left / right,
        // The smallest number and -1 is an error for `/`, and so it is for `%`.
        BinaryOp::Rem if !fits(left / right, ty) => return None,
        BinaryOp::Rem => left % right,
        BinaryOp::BitAnd => left & right,
        BinaryOp::BitOr => left | right,
        BinaryOp::BitXor => left ^ right,
        BinaryOp::Shl => wrap(left << right, ty),
        BinaryOp::Shr => left >> right,
        _ => unreachable!("a comparison"),
    };
    fits(result, ty).then_some(result)
}

/// Calculates with floats, and rounds as the type does. Returns `None` for an operator that floats don't have.
pub(crate) fn float(op: BinaryOp, left: f64, right: f64, ty: FloatType) -> Option<f64> {
    macro_rules! calculate {
        ($left:expr, $right:expr) => {
            match op {
                BinaryOp::Add => $left + $right,
                BinaryOp::Sub => $left - $right,
                BinaryOp::Mul => $left * $right,
                BinaryOp::Div => $left / $right,
                BinaryOp::Rem => $left % $right,
                _ => return None,
            }
        };
    }
    Some(match ty {
        FloatType::F32 => calculate!(left as f32, right as f32).into(),
        FloatType::F64 => calculate!(left, right),
    })
}

/// The result of `==`, `<` and the like. `ordering` is `None` if one of the values is no number.
pub(crate) fn compare(op: BinaryOp, ordering: Option<Ordering>) -> bool {
    match op {
        BinaryOp::Eq => ordering == Some(Ordering::Equal),
        BinaryOp::Ne => ordering != Some(Ordering::Equal),
        BinaryOp::Lt => ordering == Some(Ordering::Less),
        BinaryOp::Le => matches!(ordering, Some(Ordering::Less | Ordering::Equal)),
        BinaryOp::Gt => ordering == Some(Ordering::Greater),
        BinaryOp::Ge => matches!(ordering, Some(Ordering::Greater | Ordering::Equal)),
        _ => unreachable!("not a comparison"),
    }
}

/// Converts a simple value with `as`. Returns `None` for all other values.
pub(crate) fn convert(value: &ConstValue, to: Type) -> Option<ConstValue> {
    let number = match *value {
        ConstValue::Int(value) => value,
        ConstValue::Bool(value) => value.into(),
        ConstValue::Char(value) => value as i128,
        // An enum without fields.
        ConstValue::Aggregate { variant, .. } => variant.into(),
        ConstValue::Float(value) => {
            return Some(match to {
                // Too large numbers become the largest one of the type, and no number becomes 0.
                Type::Int(ty) => ConstValue::Int((value as i128).clamp(ty.min(), ty.max())),
                Type::Float(ty) => ConstValue::Float(round(value, ty)),
                _ => return None,
            });
        }
        _ => return None,
    };
    Some(match to {
        Type::Int(ty) => ConstValue::Int(wrap(number, ty)),
        Type::Float(FloatType::F32) => ConstValue::Float((number as f32).into()),
        Type::Float(FloatType::F64) => ConstValue::Float(number as f64),
        Type::Char => ConstValue::Char(u8::try_from(number).ok()?.into()),
        Type::Pointer { .. } => ConstValue::Int(number),
        _ => return None,
    })
}

fn round(value: f64, ty: FloatType) -> f64 {
    match ty {
        FloatType::F32 => (value as f32).into(),
        FloatType::F64 => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_cut_to_their_size() {
        for (value, ty, want) in [
            (300, IntType::U8, 44),
            (200, IntType::I8, -56),
            (-1, IntType::U64, u64::MAX.into()),
            (-1, IntType::I64, -1),
            (1 << 63, IntType::I64, i64::MIN.into()),
        ] {
            assert_eq!(wrap(value, ty), want);
        }
    }

    #[test]
    fn the_largest_numbers_do_not_overflow_here() {
        let most = u64::MAX.into();
        assert_eq!(whole(BinaryOp::Mul, most, most, IntType::U64), None);
        assert_eq!(whole(BinaryOp::Shl, most, 63, IntType::U64), Some(1 << 63));
        assert_eq!(whole(BinaryOp::Shl, i64::MIN.into(), 63, IntType::I64), Some(0));
        assert_eq!(whole(BinaryOp::Rem, i64::MIN.into(), -1, IntType::I64), None);
    }
}
