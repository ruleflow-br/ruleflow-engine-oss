//! Decision-table cell conditions.
//!
//! A cell is a compact predicate tested against a single input column value:
//! - `-`            — wildcard, always matches
//! - `>= 18`        — comparison against an expression
//! - `[18..65]`     — closed range; `(0..100]` mixes inclusive/exclusive bounds
//! - `in ["A","B"]` — set membership
//! - `"GOLD"` / `5` — equality against an expression (string literals are quoted)

use std::cmp::Ordering;

use ruleflow_value::Value;

use crate::eval::{eval, Env, EvalError};
use crate::parser::{parse, Expr, ParseError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// `-`
    Any,
    /// `<op> <expr>`
    Compare(CompareOp, Expr),
    /// `[lo..hi]` and variants
    Range {
        lo: Expr,
        lo_incl: bool,
        hi: Expr,
        hi_incl: bool,
    },
    /// `in [a, b, c]`
    In(Vec<Expr>),
    /// bare expression — equality against the column value
    Eq(Expr),
}

/// Parse a single decision-table cell into a [`Condition`].
pub fn parse_condition(cell: &str) -> Result<Condition, ParseError> {
    let s = cell.trim();
    if s == "-" || s.is_empty() {
        return Ok(Condition::Any);
    }

    // Range: starts with a bracket and contains `..`.
    if (s.starts_with('[') || s.starts_with('(')) && s.contains("..") {
        return parse_range(s);
    }

    // Membership: `in` followed by a word boundary (avoid matching `income`).
    if let Some(rest) = s.strip_prefix("in") {
        if rest.starts_with(char::is_whitespace) || rest.starts_with('[') {
            let expr = parse(rest.trim())?;
            return match expr {
                Expr::Array(items) => Ok(Condition::In(items)),
                _ => Err(ParseError::msg("`in` expects a list, e.g. `in [1, 2, 3]`")),
            };
        }
    }

    // Comparison operators (check two-char forms first).
    for (sym, op) in [
        ("<=", CompareOp::Le),
        (">=", CompareOp::Ge),
        ("!=", CompareOp::Ne),
        ("<", CompareOp::Lt),
        (">", CompareOp::Gt),
        ("=", CompareOp::Eq),
    ] {
        if let Some(rest) = s.strip_prefix(sym) {
            return Ok(Condition::Compare(op, parse(rest.trim())?));
        }
    }

    // Otherwise: equality against an expression.
    Ok(Condition::Eq(parse(s)?))
}

fn parse_range(s: &str) -> Result<Condition, ParseError> {
    let lo_incl = s.starts_with('[');
    let hi_incl = s.ends_with(']');
    if !(s.ends_with(']') || s.ends_with(')')) {
        return Err(ParseError::msg(format!("malformed range `{s}`")));
    }
    let inner = &s[1..s.len() - 1];
    let (lo_s, hi_s) = inner
        .split_once("..")
        .ok_or_else(|| ParseError::msg(format!("range `{s}` is missing `..`")))?;
    Ok(Condition::Range {
        lo: parse(lo_s.trim())?,
        lo_incl,
        hi: parse(hi_s.trim())?,
        hi_incl,
    })
}

/// Test a column `input` value against `cond`.
pub fn matches(cond: &Condition, input: &Value, env: &Env) -> Result<bool, EvalError> {
    match cond {
        Condition::Any => Ok(true),
        Condition::Eq(e) => Ok(input.equals(&eval(e, env)?)),
        Condition::In(items) => {
            for e in items {
                if input.equals(&eval(e, env)?) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Condition::Compare(op, e) => {
            let rhs = eval(e, env)?;
            let res = match op {
                CompareOp::Eq => input.equals(&rhs),
                CompareOp::Ne => !input.equals(&rhs),
                CompareOp::Lt => input.compare(&rhs)? == Ordering::Less,
                CompareOp::Le => input.compare(&rhs)? != Ordering::Greater,
                CompareOp::Gt => input.compare(&rhs)? == Ordering::Greater,
                CompareOp::Ge => input.compare(&rhs)? != Ordering::Less,
            };
            Ok(res)
        }
        Condition::Range {
            lo,
            lo_incl,
            hi,
            hi_incl,
        } => {
            let lov = eval(lo, env)?;
            let hiv = eval(hi, env)?;
            let lo_ok = match input.compare(&lov)? {
                Ordering::Less => false,
                Ordering::Equal => *lo_incl,
                Ordering::Greater => true,
            };
            let hi_ok = match input.compare(&hiv)? {
                Ordering::Greater => false,
                Ordering::Equal => *hi_incl,
                Ordering::Less => true,
            };
            Ok(lo_ok && hi_ok)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn empty_env() -> BTreeMap<String, Value> {
        BTreeMap::new()
    }

    fn check(cell: &str, input: Value) -> bool {
        let cond = parse_condition(cell).expect("parse cell");
        let vars = empty_env();
        matches(&cond, &input, &Env::new(&vars)).expect("match")
    }

    #[test]
    fn wildcard_matches_anything() {
        assert!(check("-", Value::from("x")));
        assert!(check("-", Value::from(99i64)));
    }

    #[test]
    fn comparisons() {
        assert!(check(">= 18", Value::from(18i64)));
        assert!(!check(">= 18", Value::from(17i64)));
        assert!(check("< 100", Value::from(50i64)));
        assert!(check("!= 0", Value::from(3i64)));
    }

    #[test]
    fn ranges_respect_inclusivity() {
        assert!(check("[18..65]", Value::from(18i64)));
        assert!(check("[18..65]", Value::from(65i64)));
        assert!(!check("(0..100]", Value::from(0i64)));
        assert!(check("(0..100]", Value::from(100i64)));
        assert!(!check("[1..10)", Value::from(10i64)));
    }

    #[test]
    fn membership_and_equality() {
        assert!(check("in [1, 2, 3]", Value::from(2i64)));
        assert!(!check("in [1, 2, 3]", Value::from(9i64)));
        assert!(check("\"GOLD\"", Value::from("GOLD")));
        assert!(!check("\"GOLD\"", Value::from("SILVER")));
    }

    #[test]
    fn in_prefix_does_not_swallow_identifiers() {
        // `income` must parse as an equality expression, not a membership test.
        let cond = parse_condition("income").unwrap();
        assert!(matches!(cond, Condition::Eq(_)));
    }
}
