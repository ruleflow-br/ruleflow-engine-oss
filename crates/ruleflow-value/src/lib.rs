//! Runtime value type for the RuleFlow engine.
//!
//! `Value` is the single dynamic value used by the expression evaluator and the
//! decision engine. Numbers are backed by [`rust_decimal::Decimal`] — never
//! `f64` — so money and scoring arithmetic stays exact and deterministic, which
//! is load-bearing for RuleFlow's audit/replay guarantees.
//!
//! Determinism note: nothing in this crate reads the clock, performs IO or uses
//! randomness. Identical inputs always yield identical results, which is what
//! lets the same engine code run in the browser (WASM) and on the server with
//! matching outputs.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use rust_decimal::prelude::*;
use serde::de::Deserialize;
use serde::{Deserializer, Serialize, Serializer};

mod date;
pub use date::RuleFlowDate;

/// A dynamically-typed RuleFlow value.
///
/// `Object` uses a [`BTreeMap`] so iteration order is deterministic — important
/// for stable traces and snapshot tests.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(Decimal),
    String(String),
    Date(RuleFlowDate),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}

/// Errors produced by value-level arithmetic and comparison.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValueError {
    #[error("type error: cannot apply `{op}` to {lhs} and {rhs}")]
    Type {
        op: &'static str,
        lhs: &'static str,
        rhs: &'static str,
    },
    #[error("type error: cannot apply `{op}` to {operand}")]
    UnaryType {
        op: &'static str,
        operand: &'static str,
    },
    #[error("division by zero")]
    DivByZero,
}

impl Value {
    /// Human-readable type tag, used in error messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Date(_) => "date",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn as_decimal(&self) -> Option<Decimal> {
        match self {
            Value::Number(d) => Some(*d),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// Field access for `Object` values.
    pub fn get_field(&self, name: &str) -> Option<&Value> {
        match self {
            Value::Object(m) => m.get(name),
            _ => None,
        }
    }

    /// Index access for `Array` values.
    pub fn get_index(&self, idx: usize) -> Option<&Value> {
        match self {
            Value::Array(a) => a.get(idx),
            _ => None,
        }
    }

    // --- arithmetic -------------------------------------------------------

    pub fn add(&self, other: &Value) -> Result<Value, ValueError> {
        match (self, other) {
            (Value::Number(a), Value::Number(b)) => Ok(Value::Number(a + b)),
            // `+` doubles as string concatenation.
            (Value::String(a), Value::String(b)) => Ok(Value::String(format!("{a}{b}"))),
            (l, r) => Err(Value::bin_err("+", l, r)),
        }
    }

    pub fn sub(&self, other: &Value) -> Result<Value, ValueError> {
        Self::num_op("-", self, other, |a, b| a - b)
    }

    pub fn mul(&self, other: &Value) -> Result<Value, ValueError> {
        Self::num_op("*", self, other, |a, b| a * b)
    }

    pub fn div(&self, other: &Value) -> Result<Value, ValueError> {
        match (self, other) {
            (Value::Number(a), Value::Number(b)) => {
                if b.is_zero() {
                    Err(ValueError::DivByZero)
                } else {
                    Ok(Value::Number(a / b))
                }
            }
            (l, r) => Err(Value::bin_err("/", l, r)),
        }
    }

    pub fn rem(&self, other: &Value) -> Result<Value, ValueError> {
        match (self, other) {
            (Value::Number(a), Value::Number(b)) => {
                if b.is_zero() {
                    Err(ValueError::DivByZero)
                } else {
                    Ok(Value::Number(a % b))
                }
            }
            (l, r) => Err(Value::bin_err("%", l, r)),
        }
    }

    pub fn neg(&self) -> Result<Value, ValueError> {
        match self {
            Value::Number(a) => Ok(Value::Number(-a)),
            other => Err(ValueError::UnaryType {
                op: "-",
                operand: other.type_name(),
            }),
        }
    }

    // --- comparison -------------------------------------------------------

    /// Type-aware equality used by the `=` / `!=` operators. Differing types are
    /// simply not equal (no implicit coercion).
    pub fn equals(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Date(a), Value::Date(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.equals(y))
            }
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, v)| b.get(k).map(|bv| v.equals(bv)).unwrap_or(false))
            }
            _ => false,
        }
    }

    /// Ordering for `< <= > >=`. Only defined for like, ordered types.
    pub fn compare(&self, other: &Value) -> Result<Ordering, ValueError> {
        match (self, other) {
            (Value::Number(a), Value::Number(b)) => Ok(a.cmp(b)),
            (Value::String(a), Value::String(b)) => Ok(a.cmp(b)),
            (Value::Date(a), Value::Date(b)) => Ok(a.cmp(b)),
            (l, r) => Err(Value::bin_err("compare", l, r)),
        }
    }

    fn num_op(
        op: &'static str,
        a: &Value,
        b: &Value,
        f: impl Fn(Decimal, Decimal) -> Decimal,
    ) -> Result<Value, ValueError> {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => Ok(Value::Number(f(*x, *y))),
            (l, r) => Err(Value::bin_err(op, l, r)),
        }
    }

    fn bin_err(op: &'static str, l: &Value, r: &Value) -> ValueError {
        ValueError::Type {
            op,
            lhs: l.type_name(),
            rhs: r.type_name(),
        }
    }

    // --- JSON interop -----------------------------------------------------

    /// Build a `Value` from a `serde_json::Value`.
    ///
    /// JSON numbers become `Decimal`. Integers convert exactly; fractional
    /// literals are routed through their shortest round-trip string form (so
    /// `0.3` ingests as exactly `0.3`). Dates are not a JSON type — date
    /// strings stay `String` until coerced against a schema by a higher layer.
    pub fn from_json(j: serde_json::Value) -> Value {
        match j {
            serde_json::Value::Null => Value::Null,
            serde_json::Value::Bool(b) => Value::Bool(b),
            serde_json::Value::Number(n) => Value::Number(json_number_to_decimal(&n)),
            serde_json::Value::String(s) => Value::String(s),
            serde_json::Value::Array(a) => {
                Value::Array(a.into_iter().map(Value::from_json).collect())
            }
            serde_json::Value::Object(o) => Value::Object(
                o.into_iter()
                    .map(|(k, v)| (k, Value::from_json(v)))
                    .collect(),
            ),
        }
    }

    /// Convert to a `serde_json::Value`.
    ///
    /// Integer decimals serialize as JSON integers; fractional decimals fall
    /// back to `f64` for the JSON wire form (a known v0 limitation — internal
    /// arithmetic remains exact, only the JSON rendering of fractional numbers
    /// is float-bounded). Dates render as ISO `YYYY-MM-DD` strings.
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => serde_json::Value::Bool(*b),
            Value::Number(d) => decimal_to_json_number(*d),
            Value::String(s) => serde_json::Value::String(s.clone()),
            Value::Date(d) => serde_json::Value::String(d.to_string()),
            Value::Array(a) => serde_json::Value::Array(a.iter().map(Value::to_json).collect()),
            Value::Object(o) => {
                serde_json::Value::Object(o.iter().map(|(k, v)| (k.clone(), v.to_json())).collect())
            }
        }
    }
}

fn json_number_to_decimal(n: &serde_json::Number) -> Decimal {
    if let Some(i) = n.as_i64() {
        return Decimal::from(i);
    }
    if let Some(u) = n.as_u64() {
        return Decimal::from(u);
    }
    // Fractional: prefer the shortest round-trip string, fall back to f64.
    Decimal::from_str(&n.to_string())
        .ok()
        .or_else(|| n.as_f64().and_then(Decimal::from_f64_retain))
        .unwrap_or_default()
}

fn decimal_to_json_number(d: Decimal) -> serde_json::Value {
    let normalized = d.normalize();
    if normalized.scale() == 0 {
        if let Some(i) = normalized.to_i64() {
            return serde_json::Value::Number(i.into());
        }
        if let Some(u) = normalized.to_u64() {
            return serde_json::Value::Number(u.into());
        }
    }
    match d.to_f64().and_then(serde_json::Number::from_f64) {
        Some(n) => serde_json::Value::Number(n),
        None => serde_json::Value::Null,
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let json = serde_json::Value::deserialize(deserializer)?;
        Ok(Value::from_json(json))
    }
}

// --- ergonomic constructors -----------------------------------------------

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}
impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::String(s.to_string())
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::String(s)
    }
}
impl From<Decimal> for Value {
    fn from(d: Decimal) -> Self {
        Value::Number(d)
    }
}
impl From<i64> for Value {
    fn from(i: i64) -> Self {
        Value::Number(Decimal::from(i))
    }
}
impl From<RuleFlowDate> for Value {
    fn from(d: RuleFlowDate) -> Self {
        Value::Date(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn decimal_arithmetic_is_exact() {
        let a = Value::Number(dec!(0.1));
        let b = Value::Number(dec!(0.2));
        assert_eq!(a.add(&b).unwrap(), Value::Number(dec!(0.3)));
    }

    #[test]
    fn division_by_zero_errors() {
        let a = Value::from(1i64);
        let z = Value::from(0i64);
        assert_eq!(a.div(&z), Err(ValueError::DivByZero));
    }

    #[test]
    fn string_concat_via_plus() {
        let a = Value::from("foo");
        let b = Value::from("bar");
        assert_eq!(a.add(&b).unwrap(), Value::from("foobar"));
    }

    #[test]
    fn type_mismatch_errors() {
        let a = Value::from(1i64);
        let b = Value::from("x");
        assert!(matches!(a.add(&b), Err(ValueError::Type { .. })));
    }

    #[test]
    fn equality_is_type_aware() {
        assert!(Value::from(1i64).equals(&Value::Number(dec!(1.0))));
        assert!(!Value::from(1i64).equals(&Value::from("1")));
        assert!(Value::Null.equals(&Value::Null));
    }

    #[test]
    fn comparison_orders_like_types() {
        assert_eq!(
            Value::from(1i64).compare(&Value::from(2i64)).unwrap(),
            Ordering::Less
        );
        assert!(Value::from(1i64).compare(&Value::from("x")).is_err());
    }

    #[test]
    fn json_round_trip_preserves_decimals() {
        let j: serde_json::Value = serde_json::json!({"a": 0.3, "b": 5, "c": "x", "d": true});
        let v = Value::from_json(j);
        if let Value::Object(m) = &v {
            assert_eq!(m.get("a"), Some(&Value::Number(dec!(0.3))));
            assert_eq!(m.get("b"), Some(&Value::Number(dec!(5))));
        } else {
            panic!("expected object");
        }
    }

    #[test]
    fn path_navigation() {
        let v = Value::from_json(serde_json::json!({"applicant": {"age": 30}}));
        let inner = v.get_field("applicant").unwrap().get_field("age").unwrap();
        assert_eq!(inner, &Value::from(30i64));
    }

    #[test]
    fn date_constructor_and_pattern_matching_use_engine_type() {
        let date = RuleFlowDate::from_ymd_opt(2024, 2, 29).unwrap();
        let value = Value::Date(date);
        assert_eq!(value, Value::from(date));
        let Value::Date(matched) = value else {
            panic!("expected a date");
        };
        let engine_date: RuleFlowDate = matched;
        assert_eq!(engine_date, date);
    }

    #[test]
    fn date_values_preserve_legacy_json_contract() {
        let leap = RuleFlowDate::from_ymd_opt(2024, 2, 29).unwrap();
        let next = RuleFlowDate::from_ymd_opt(2024, 3, 1).unwrap();
        let value = Value::from(leap);
        assert_eq!(value.type_name(), "date");
        assert!(value.equals(&Value::Date(leap)));
        assert_eq!(value.compare(&Value::from(next)).unwrap(), Ordering::Less);
        assert_eq!(value.to_json(), serde_json::json!("2024-02-29"));
        // JSON has no date type; preserve the existing non-coercing wire format.
        assert_eq!(Value::from_json(value.to_json()), Value::from("2024-02-29"));
        assert_ne!(value, Value::from("2024-02-29"));
    }

    #[test]
    fn date_values_preserve_expanded_iso_years() {
        let cases = [
            (0, "0000-01-02"),
            (-1, "-0001-01-02"),
            (10000, "+10000-01-02"),
        ];
        for (year, expected) in cases {
            let date = RuleFlowDate::from_ymd_opt(year, 1, 2).unwrap();
            assert_eq!(Value::from(date).to_json(), serde_json::json!(expected));
        }
    }

    #[test]
    fn serde_round_trip() {
        let v = Value::from_json(serde_json::json!({"x": [1, 2, 3], "y": "z"}));
        let s = serde_json::to_string(&v).unwrap();
        let back: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v, back);
    }
}
