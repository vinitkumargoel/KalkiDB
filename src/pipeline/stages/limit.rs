//! The numbers and names that $limit, $skip and $count take.
use crate::base::err::*;
use crate::types::bson::*;
use crate::language::args::shown_field;

/// The number a $limit or $skip takes.
pub(in crate::pipeline) fn amount(e: &El, name: &str, code: i32) -> Res<i64> {
    let why = match e.as_i64() {
        _ if !e.is_num() => "Expected a number in",
        Some(n) if n >= 0 => return Ok(n),
        Some(_) => "Expected a non-negative number in",
        None if e.t == DOUBLE && e.as_f64().is_nan() => "Expected an integer, but found NaN in",
        None if e.t == DOUBLE && e.as_f64().abs() < 9.2e18 => "Expected an integer",
        None => "Cannot represent as a 64-bit integer",
    };
    err(code, format!("invalid argument to {name} stage: {why}: {}", shown_field(e)))
}
pub(in crate::pipeline) fn count_name(e: &El) -> Res<String> {
    let Some(s) = e.as_str() else { return err(40156, "the count field must be a non-empty string") };
    if s.is_empty() {
        return err(40157, "the count field must be a non-empty string");
    }
    if s.starts_with('$') {
        return err(40158, "the count field cannot be a $-prefixed path");
    }
    if s.contains('\0') {
        return err(40159, "the count field cannot contain a null byte");
    }
    if s.contains('.') {
        return err(40160, "the count field cannot contain '.'");
    }
    if s == "_id" {
        return err(9039800, "the count field cannot be '_id'");
    }
    Ok(s.into())
}
