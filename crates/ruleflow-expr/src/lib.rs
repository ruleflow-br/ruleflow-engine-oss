//! RuleFlow expression language: lexer, parser, evaluator and decision-table
//! cell conditions.
//!
//! The language is a small, pure, total subset — no user-defined functions,
//! loops, recursion, IO, clock or randomness — so the same evaluation runs
//! identically in the browser (WASM) and on the server.

mod condition;
mod eval;
mod lexer;
mod parser;

pub use condition::{matches, parse_condition, CompareOp, Condition};
pub use eval::{eval, Env, EvalError};
pub use parser::{parse, BinaryOp, Expr, ParseError, UnaryOp};
