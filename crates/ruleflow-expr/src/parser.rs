//! AST and recursive-descent parser for the RuleFlow expression language.
//!
//! Grammar precedence, lowest to highest:
//! `or` < `and` < equality(`= !=`) < comparison(`< <= > >=`, `in`)
//! < additive(`+ -`) < multiplicative(`* / %`) < unary(`- not`)
//! < postfix(`.field`, `[index]`, calls) < primary.

use rust_decimal::Decimal;

use crate::lexer::{lex, Tok};

/// Expression AST. Interpreted directly — there is no codegen and no host-code
/// execution, so evaluation is total and side-effect free.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Null,
    Bool(bool),
    Number(Decimal),
    Str(String),
    /// Top-level variable reference.
    Ident(String),
    /// Array literal, e.g. `[1, 2, 3]`.
    Array(Vec<Expr>),
    /// `base.field`
    Field(Box<Expr>, String),
    /// `base[index]`
    Index(Box<Expr>, Box<Expr>),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    In,
}

/// A parse/lex failure with an optional source character position.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("parse error{}: {message}", .pos.map(|p| format!(" at {p}")).unwrap_or_default())]
pub struct ParseError {
    pub message: String,
    pub pos: Option<usize>,
}

impl ParseError {
    pub fn at(pos: usize, message: impl Into<String>) -> Self {
        ParseError {
            message: message.into(),
            pos: Some(pos),
        }
    }
    pub fn msg(message: impl Into<String>) -> Self {
        ParseError {
            message: message.into(),
            pos: None,
        }
    }
}

/// Parse a complete expression, requiring all input to be consumed.
pub fn parse(src: &str) -> Result<Expr, ParseError> {
    let toks = lex(src)?;
    let mut p = Parser { toks, i: 0 };
    let expr = p.parse_or()?;
    p.expect(Tok::Eof)?;
    Ok(expr)
}

struct Parser {
    toks: Vec<Tok>,
    i: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.i]
    }

    fn bump(&mut self) -> Tok {
        let t = self.toks[self.i].clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == t {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, t: Tok) -> Result<(), ParseError> {
        if self.peek() == &t {
            self.bump();
            Ok(())
        } else {
            Err(ParseError::msg(format!(
                "expected {t:?}, found {:?}",
                self.peek()
            )))
        }
    }

    fn parse_or(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_and()?;
        while self.eat(&Tok::Or) {
            let right = self.parse_and()?;
            left = Expr::Binary(BinaryOp::Or, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_equality()?;
        while self.eat(&Tok::And) {
            let right = self.parse_equality()?;
            left = Expr::Binary(BinaryOp::And, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_comparison()?;
        loop {
            let op = match self.peek() {
                Tok::Eq => BinaryOp::Eq,
                Tok::Ne => BinaryOp::Ne,
                _ => break,
            };
            self.bump();
            let right = self.parse_comparison()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                Tok::Lt => BinaryOp::Lt,
                Tok::Le => BinaryOp::Le,
                Tok::Gt => BinaryOp::Gt,
                Tok::Ge => BinaryOp::Ge,
                Tok::In => BinaryOp::In,
                _ => break,
            };
            self.bump();
            let right = self.parse_additive()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinaryOp::Add,
                Tok::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.parse_multiplicative()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Tok::Star => BinaryOp::Mul,
                Tok::Slash => BinaryOp::Div,
                Tok::Percent => BinaryOp::Rem,
                _ => break,
            };
            self.bump();
            let right = self.parse_unary()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        match self.peek() {
            Tok::Minus => {
                self.bump();
                let e = self.parse_unary()?;
                Ok(Expr::Unary(UnaryOp::Neg, Box::new(e)))
            }
            Tok::Not => {
                self.bump();
                let e = self.parse_unary()?;
                Ok(Expr::Unary(UnaryOp::Not, Box::new(e)))
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.parse_primary()?;
        loop {
            match self.peek() {
                Tok::Dot => {
                    self.bump();
                    match self.bump() {
                        Tok::Ident(name) => e = Expr::Field(Box::new(e), name),
                        other => {
                            return Err(ParseError::msg(format!(
                                "expected field name after `.`, found {other:?}"
                            )))
                        }
                    }
                }
                Tok::LBracket => {
                    self.bump();
                    let idx = self.parse_or()?;
                    self.expect(Tok::RBracket)?;
                    e = Expr::Index(Box::new(e), Box::new(idx));
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        match self.bump() {
            Tok::Num(d) => Ok(Expr::Number(d)),
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::True => Ok(Expr::Bool(true)),
            Tok::False => Ok(Expr::Bool(false)),
            Tok::Null => Ok(Expr::Null),
            Tok::LParen => {
                let e = self.parse_or()?;
                self.expect(Tok::RParen)?;
                Ok(e)
            }
            Tok::LBracket => {
                let items = self.parse_arg_list(Tok::RBracket)?;
                Ok(Expr::Array(items))
            }
            Tok::Ident(name) => {
                if self.eat(&Tok::LParen) {
                    let args = self.parse_arg_list(Tok::RParen)?;
                    Ok(Expr::Call(name, args))
                } else {
                    Ok(Expr::Ident(name))
                }
            }
            other => Err(ParseError::msg(format!(
                "unexpected token {other:?} in expression"
            ))),
        }
    }

    /// Parse a comma-separated list up to and including `close`.
    /// Assumes the opening delimiter has already been consumed.
    fn parse_arg_list(&mut self, close: Tok) -> Result<Vec<Expr>, ParseError> {
        let mut args = Vec::new();
        if self.eat(&close) {
            return Ok(args);
        }
        loop {
            args.push(self.parse_or()?);
            if self.eat(&Tok::Comma) {
                continue;
            }
            self.expect(close)?;
            break;
        }
        Ok(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::dec;

    #[test]
    fn precedence_multiplication_over_addition() {
        let e = parse("1 + 2 * 3").unwrap();
        assert_eq!(
            e,
            Expr::Binary(
                BinaryOp::Add,
                Box::new(Expr::Number(dec!(1))),
                Box::new(Expr::Binary(
                    BinaryOp::Mul,
                    Box::new(Expr::Number(dec!(2))),
                    Box::new(Expr::Number(dec!(3))),
                )),
            )
        );
    }

    #[test]
    fn parses_paths_and_calls() {
        assert!(parse("applicant.age").is_ok());
        assert!(parse("scores[0]").is_ok());
        assert!(parse("min(a, b, 3)").is_ok());
        assert!(parse("x in [1, 2, 3]").is_ok());
        assert!(parse("if(a > b, 1, 0)").is_ok());
    }

    #[test]
    fn rejects_trailing_garbage() {
        assert!(parse("1 + ").is_err());
        assert!(parse("1 2").is_err());
        assert!(parse("(1 + 2").is_err());
    }
}
