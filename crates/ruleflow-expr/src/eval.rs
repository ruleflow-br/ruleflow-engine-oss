//! Evaluator for the RuleFlow expression language.
//!
//! Pure and total: no IO, clock or randomness; `and`/`or`/`if` short-circuit.
//! The fixed safe-function library is the only callable surface — there are no
//! user-defined functions, loops or recursion in v0.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use ruleflow_value::{RuleFlowDate, Value, ValueError};
use rust_decimal::prelude::*;

use crate::parser::{BinaryOp, Expr, UnaryOp};

/// Read-only variable environment for evaluation.
pub struct Env<'a> {
    vars: &'a BTreeMap<String, Value>,
}

impl<'a> Env<'a> {
    pub fn new(vars: &'a BTreeMap<String, Value>) -> Self {
        Env { vars }
    }

    fn lookup(&self, name: &str) -> Option<&Value> {
        self.vars.get(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvalError {
    #[error("unknown variable `{0}`")]
    UnknownVar(String),
    #[error("cannot read field `{field}` of {base}")]
    NoField { base: &'static str, field: String },
    #[error("cannot index into {0}")]
    NotIndexable(&'static str),
    #[error("index must be an integer, got {0}")]
    BadIndex(&'static str),
    #[error("expected a boolean, got {0}")]
    ExpectedBool(&'static str),
    #[error("unknown function `{0}`")]
    UnknownFunction(String),
    #[error("function `{func}` expects {expected}, got {got} argument(s)")]
    Arity {
        func: String,
        expected: String,
        got: usize,
    },
    #[error("function `{func}` argument {index}: expected {expected}, got {got}")]
    ArgType {
        func: String,
        index: usize,
        expected: &'static str,
        got: &'static str,
    },
    #[error(transparent)]
    Value(#[from] ValueError),
}

/// Evaluate `expr` against `env`.
pub fn eval(expr: &Expr, env: &Env) -> Result<Value, EvalError> {
    match expr {
        Expr::Null => Ok(Value::Null),
        Expr::Bool(b) => Ok(Value::Bool(*b)),
        Expr::Number(d) => Ok(Value::Number(*d)),
        Expr::Str(s) => Ok(Value::String(s.clone())),
        Expr::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(eval(it, env)?);
            }
            Ok(Value::Array(out))
        }
        Expr::Ident(name) => env
            .lookup(name)
            .cloned()
            .ok_or_else(|| EvalError::UnknownVar(name.clone())),
        Expr::Field(base, field) => {
            let b = eval(base, env)?;
            b.get_field(field)
                .cloned()
                .ok_or_else(|| EvalError::NoField {
                    base: b.type_name(),
                    field: field.clone(),
                })
        }
        Expr::Index(base, idx) => {
            let b = eval(base, env)?;
            let i = eval(idx, env)?;
            let n = i
                .as_decimal()
                .and_then(|d| d.to_usize())
                .ok_or(EvalError::BadIndex(i.type_name()))?;
            b.get_index(n)
                .cloned()
                .ok_or(EvalError::NotIndexable(b.type_name()))
        }
        Expr::Unary(op, e) => eval_unary(*op, e, env),
        Expr::Binary(op, l, r) => eval_binary(*op, l, r, env),
        Expr::Call(name, args) => eval_call(name, args, env),
    }
}

fn eval_unary(op: UnaryOp, e: &Expr, env: &Env) -> Result<Value, EvalError> {
    let v = eval(e, env)?;
    match op {
        UnaryOp::Neg => Ok(v.neg()?),
        UnaryOp::Not => Ok(Value::Bool(!as_bool(&v)?)),
    }
}

fn eval_binary(op: BinaryOp, l: &Expr, r: &Expr, env: &Env) -> Result<Value, EvalError> {
    // Short-circuit logical operators before evaluating the right side.
    match op {
        BinaryOp::And => {
            return if as_bool(&eval(l, env)?)? {
                Ok(Value::Bool(as_bool(&eval(r, env)?)?))
            } else {
                Ok(Value::Bool(false))
            };
        }
        BinaryOp::Or => {
            return if as_bool(&eval(l, env)?)? {
                Ok(Value::Bool(true))
            } else {
                Ok(Value::Bool(as_bool(&eval(r, env)?)?))
            };
        }
        _ => {}
    }

    let lv = eval(l, env)?;
    let rv = eval(r, env)?;
    match op {
        BinaryOp::Add => Ok(lv.add(&rv)?),
        BinaryOp::Sub => Ok(lv.sub(&rv)?),
        BinaryOp::Mul => Ok(lv.mul(&rv)?),
        BinaryOp::Div => Ok(lv.div(&rv)?),
        BinaryOp::Rem => Ok(lv.rem(&rv)?),
        BinaryOp::Eq => Ok(Value::Bool(lv.equals(&rv))),
        BinaryOp::Ne => Ok(Value::Bool(!lv.equals(&rv))),
        BinaryOp::Lt => Ok(Value::Bool(lv.compare(&rv)? == Ordering::Less)),
        BinaryOp::Le => Ok(Value::Bool(lv.compare(&rv)? != Ordering::Greater)),
        BinaryOp::Gt => Ok(Value::Bool(lv.compare(&rv)? == Ordering::Greater)),
        BinaryOp::Ge => Ok(Value::Bool(lv.compare(&rv)? != Ordering::Less)),
        BinaryOp::In => match &rv {
            Value::Array(items) => Ok(Value::Bool(items.iter().any(|it| it.equals(&lv)))),
            other => Err(EvalError::ArgType {
                func: "in".into(),
                index: 1,
                expected: "array",
                got: other.type_name(),
            }),
        },
        BinaryOp::And | BinaryOp::Or => unreachable!("handled above"),
    }
}

fn as_bool(v: &Value) -> Result<bool, EvalError> {
    v.as_bool().ok_or(EvalError::ExpectedBool(v.type_name()))
}

// --- safe function library -------------------------------------------------

fn eval_call(name: &str, args: &[Expr], env: &Env) -> Result<Value, EvalError> {
    // `if` is lazy: only the taken branch is evaluated.
    if name == "if" {
        if args.len() != 3 {
            return Err(arity(name, "3", args.len()));
        }
        let cond = as_bool(&eval(&args[0], env)?)?;
        return eval(if cond { &args[1] } else { &args[2] }, env);
    }

    let vals: Vec<Value> = args
        .iter()
        .map(|a| eval(a, env))
        .collect::<Result<_, _>>()?;
    match name {
        "min" => fold_numeric(name, &vals, |a, b| a.min(b)),
        "max" => fold_numeric(name, &vals, |a, b| a.max(b)),
        "abs" => {
            let d = num_arg(name, &vals, 0, 1)?;
            Ok(Value::Number(d.abs()))
        }
        "round" => round_like(name, &vals, |d| d.round()),
        "floor" => round_like(name, &vals, |d| d.floor()),
        "ceil" => round_like(name, &vals, |d| d.ceil()),
        "len" => {
            expect_arity(name, &vals, 1)?;
            let n = match &vals[0] {
                Value::String(s) => s.chars().count(),
                Value::Array(a) => a.len(),
                Value::Object(o) => o.len(),
                other => {
                    return Err(EvalError::ArgType {
                        func: name.into(),
                        index: 0,
                        expected: "string|array|object",
                        got: other.type_name(),
                    })
                }
            };
            Ok(Value::Number(Decimal::from(n)))
        }
        "contains" => {
            expect_arity(name, &vals, 2)?;
            let found = match &vals[0] {
                Value::String(s) => {
                    let needle = str_arg(name, &vals, 1)?;
                    s.contains(needle)
                }
                Value::Array(a) => a.iter().any(|it| it.equals(&vals[1])),
                other => {
                    return Err(EvalError::ArgType {
                        func: name.into(),
                        index: 0,
                        expected: "string|array",
                        got: other.type_name(),
                    })
                }
            };
            Ok(Value::Bool(found))
        }
        "startsWith" => {
            expect_arity(name, &vals, 2)?;
            let hay = str_arg(name, &vals, 0)?;
            let pre = str_arg(name, &vals, 1)?;
            Ok(Value::Bool(hay.starts_with(pre)))
        }
        "lower" => {
            let s = str_arg(name, &vals, 0)?;
            expect_arity(name, &vals, 1)?;
            Ok(Value::String(s.to_lowercase()))
        }
        "upper" => {
            let s = str_arg(name, &vals, 0)?;
            expect_arity(name, &vals, 1)?;
            Ok(Value::String(s.to_uppercase()))
        }
        "coalesce" => {
            for v in &vals {
                if !v.is_null() {
                    return Ok(v.clone());
                }
            }
            Ok(Value::Null)
        }
        "dateDiffDays" => {
            expect_arity(name, &vals, 2)?;
            let a = date_arg(name, &vals, 0)?;
            let b = date_arg(name, &vals, 1)?;
            Ok(Value::Number(Decimal::from(a.signed_days_since(b))))
        }
        "isBefore" => {
            expect_arity(name, &vals, 2)?;
            Ok(Value::Bool(
                date_arg(name, &vals, 0)? < date_arg(name, &vals, 1)?,
            ))
        }
        "isAfter" => {
            expect_arity(name, &vals, 2)?;
            Ok(Value::Bool(
                date_arg(name, &vals, 0)? > date_arg(name, &vals, 1)?,
            ))
        }
        _ => Err(EvalError::UnknownFunction(name.into())),
    }
}

fn arity(func: &str, expected: &str, got: usize) -> EvalError {
    EvalError::Arity {
        func: func.into(),
        expected: expected.into(),
        got,
    }
}

fn expect_arity(func: &str, vals: &[Value], n: usize) -> Result<(), EvalError> {
    if vals.len() == n {
        Ok(())
    } else {
        Err(arity(func, &n.to_string(), vals.len()))
    }
}

fn num_arg(
    func: &str,
    vals: &[Value],
    index: usize,
    expect_n: usize,
) -> Result<Decimal, EvalError> {
    expect_arity(func, vals, expect_n)?;
    vals[index].as_decimal().ok_or(EvalError::ArgType {
        func: func.into(),
        index,
        expected: "number",
        got: vals[index].type_name(),
    })
}

fn str_arg<'a>(func: &str, vals: &'a [Value], index: usize) -> Result<&'a str, EvalError> {
    vals[index].as_str().ok_or(EvalError::ArgType {
        func: func.into(),
        index,
        expected: "string",
        got: vals[index].type_name(),
    })
}

fn date_arg(func: &str, vals: &[Value], index: usize) -> Result<RuleFlowDate, EvalError> {
    match &vals[index] {
        Value::Date(d) => Ok(*d),
        other => Err(EvalError::ArgType {
            func: func.into(),
            index,
            expected: "date",
            got: other.type_name(),
        }),
    }
}

fn fold_numeric(
    func: &str,
    vals: &[Value],
    f: impl Fn(Decimal, Decimal) -> Decimal,
) -> Result<Value, EvalError> {
    if vals.is_empty() {
        return Err(arity(func, "at least 1", 0));
    }
    let mut acc = vals[0].as_decimal().ok_or(EvalError::ArgType {
        func: func.into(),
        index: 0,
        expected: "number",
        got: vals[0].type_name(),
    })?;
    for (i, v) in vals.iter().enumerate().skip(1) {
        let d = v.as_decimal().ok_or(EvalError::ArgType {
            func: func.into(),
            index: i,
            expected: "number",
            got: v.type_name(),
        })?;
        acc = f(acc, d);
    }
    Ok(Value::Number(acc))
}

fn round_like(
    func: &str,
    vals: &[Value],
    f: impl Fn(Decimal) -> Decimal,
) -> Result<Value, EvalError> {
    let d = num_arg(func, vals, 0, 1)?;
    Ok(Value::Number(f(d)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;
    use rust_decimal::dec;

    fn env_with(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn run(src: &str, vars: &BTreeMap<String, Value>) -> Result<Value, EvalError> {
        let e = parse(src).expect("parse");
        eval(&e, &Env::new(vars))
    }

    #[test]
    fn arithmetic_and_precedence() {
        let vars = env_with(&[("income", Value::Number(dec!(100000)))]);
        assert_eq!(
            run("income * 0.3", &vars).unwrap(),
            Value::Number(dec!(30000.0))
        );
        assert_eq!(run("1 + 2 * 3", &vars).unwrap(), Value::Number(dec!(7)));
    }

    #[test]
    fn boolean_short_circuit() {
        let vars = env_with(&[("a", Value::Bool(false))]);
        // Right side references an unknown var; `and` must short-circuit before it.
        assert_eq!(run("a and missing", &vars).unwrap(), Value::Bool(false));
    }

    #[test]
    fn if_is_lazy() {
        let vars = env_with(&[("ok", Value::Bool(true)), ("x", Value::Number(dec!(5)))]);
        // The false branch references an unknown var but must not be evaluated.
        assert_eq!(
            run("if(ok, x, missing)", &vars).unwrap(),
            Value::Number(dec!(5))
        );
    }

    #[test]
    fn comparisons_and_membership() {
        let vars = env_with(&[("tier", Value::from("GOLD"))]);
        assert_eq!(run("tier = \"GOLD\"", &vars).unwrap(), Value::Bool(true));
        assert_eq!(
            run("tier in [\"GOLD\", \"PLATINUM\"]", &vars).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(run("3 >= 2 and 2 > 1", &vars).unwrap(), Value::Bool(true));
    }

    #[test]
    fn safe_functions() {
        let vars = env_with(&[]);
        assert_eq!(run("min(3, 1, 2)", &vars).unwrap(), Value::Number(dec!(1)));
        assert_eq!(run("max(3, 1, 2)", &vars).unwrap(), Value::Number(dec!(3)));
        assert_eq!(run("round(2.6)", &vars).unwrap(), Value::Number(dec!(3)));
        assert_eq!(run("len(\"abc\")", &vars).unwrap(), Value::Number(dec!(3)));
        assert_eq!(run("upper(\"ab\")", &vars).unwrap(), Value::from("AB"));
        assert_eq!(
            run("coalesce(null, 5)", &vars).unwrap(),
            Value::Number(dec!(5))
        );
    }

    #[test]
    fn typed_date_functions_preserve_signed_day_differences() {
        let start = Value::from(RuleFlowDate::from_ymd_opt(2024, 2, 28).unwrap());
        let end = Value::from(RuleFlowDate::from_ymd_opt(2024, 3, 1).unwrap());
        let vars = env_with(&[("start", start), ("end", end)]);
        let evaluate = |src| run(src, &vars).unwrap();
        assert_eq!(evaluate("dateDiffDays(end, start)"), Value::from(2i64));
        assert_eq!(evaluate("dateDiffDays(start, end)"), Value::from(-2i64));
        assert_eq!(evaluate("dateDiffDays(start, start)"), Value::from(0i64));
        assert_eq!(evaluate("isBefore(start, end)"), Value::Bool(true));
        assert_eq!(evaluate("isAfter(end, start)"), Value::Bool(true));
        assert_eq!(evaluate("isBefore(start, start)"), Value::Bool(false));
        assert_eq!(evaluate("isAfter(start, start)"), Value::Bool(false));
    }

    #[test]
    fn date_functions_do_not_implicitly_coerce_json_strings() {
        let vars = env_with(&[("date", Value::from("2024-02-29"))]);
        assert!(matches!(
            run("dateDiffDays(date, date)", &vars),
            Err(EvalError::ArgType {
                expected: "date",
                ..
            })
        ));
    }

    #[test]
    fn errors_are_reported() {
        let vars = env_with(&[]);
        assert!(matches!(
            run("missing", &vars),
            Err(EvalError::UnknownVar(_))
        ));
        assert!(matches!(run("1 + \"x\"", &vars), Err(EvalError::Value(_))));
        assert!(matches!(
            run("nope(1)", &vars),
            Err(EvalError::UnknownFunction(_))
        ));
        assert!(matches!(
            run("1 and true", &vars),
            Err(EvalError::ExpectedBool(_))
        ));
    }
}
