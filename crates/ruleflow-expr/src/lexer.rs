//! Tokenizer for the RuleFlow expression language.

use rust_decimal::Decimal;
use std::str::FromStr;

use crate::parser::ParseError;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Num(Decimal),
    Str(String),
    Ident(String),
    True,
    False,
    Null,
    And,
    Or,
    Not,
    In,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Dot,
    Eof,
}

/// Tokenize `src` into a flat token vector terminated by [`Tok::Eof`].
pub fn lex(src: &str) -> Result<Vec<Tok>, ParseError> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => push(&mut out, Tok::LParen, &mut i),
            ')' => push(&mut out, Tok::RParen, &mut i),
            '[' => push(&mut out, Tok::LBracket, &mut i),
            ']' => push(&mut out, Tok::RBracket, &mut i),
            ',' => push(&mut out, Tok::Comma, &mut i),
            '.' => push(&mut out, Tok::Dot, &mut i),
            '+' => push(&mut out, Tok::Plus, &mut i),
            '-' => push(&mut out, Tok::Minus, &mut i),
            '*' => push(&mut out, Tok::Star, &mut i),
            '/' => push(&mut out, Tok::Slash, &mut i),
            '%' => push(&mut out, Tok::Percent, &mut i),
            '=' => push(&mut out, Tok::Eq, &mut i),
            '!' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push(Tok::Ne);
                    i += 2;
                } else {
                    return Err(ParseError::at(i, "expected `=` after `!`"));
                }
            }
            '<' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push(Tok::Le);
                    i += 2;
                } else {
                    push(&mut out, Tok::Lt, &mut i);
                }
            }
            '>' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push(Tok::Ge);
                    i += 2;
                } else {
                    push(&mut out, Tok::Gt, &mut i);
                }
            }
            '"' => {
                let (s, next) = lex_string(&chars, i)?;
                out.push(Tok::Str(s));
                i = next;
            }
            c if c.is_ascii_digit() => {
                let (tok, next) = lex_number(&chars, i)?;
                out.push(tok);
                i = next;
            }
            c if is_ident_start(c) => {
                let (tok, next) = lex_ident(&chars, i);
                out.push(tok);
                i = next;
            }
            other => {
                return Err(ParseError::at(i, format!("unexpected character `{other}`")));
            }
        }
    }

    out.push(Tok::Eof);
    Ok(out)
}

fn push(out: &mut Vec<Tok>, tok: Tok, i: &mut usize) {
    out.push(tok);
    *i += 1;
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn lex_string(chars: &[char], start: usize) -> Result<(String, usize), ParseError> {
    let mut i = start + 1; // skip opening quote
    let mut s = String::new();
    while i < chars.len() {
        match chars[i] {
            '"' => return Ok((s, i + 1)),
            '\\' => {
                i += 1;
                match chars.get(i) {
                    Some('"') => s.push('"'),
                    Some('\\') => s.push('\\'),
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some(other) => {
                        return Err(ParseError::at(i, format!("invalid escape `\\{other}`")))
                    }
                    None => return Err(ParseError::at(i, "unterminated escape")),
                }
                i += 1;
            }
            c => {
                s.push(c);
                i += 1;
            }
        }
    }
    Err(ParseError::at(start, "unterminated string literal"))
}

fn lex_number(chars: &[char], start: usize) -> Result<(Tok, usize), ParseError> {
    let mut i = start;
    let mut seen_dot = false;
    let mut buf = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            buf.push(c);
            i += 1;
        } else if c == '.' && !seen_dot {
            // A lone trailing dot (e.g. range `..`) is not part of the number.
            if chars.get(i + 1) == Some(&'.') {
                break;
            }
            seen_dot = true;
            buf.push(c);
            i += 1;
        } else {
            break;
        }
    }
    let d = Decimal::from_str(&buf)
        .map_err(|_| ParseError::at(start, format!("invalid number `{buf}`")))?;
    Ok((Tok::Num(d), i))
}

fn lex_ident(chars: &[char], start: usize) -> (Tok, usize) {
    let mut i = start;
    let mut buf = String::new();
    while i < chars.len() && is_ident_continue(chars[i]) {
        buf.push(chars[i]);
        i += 1;
    }
    let tok = match buf.as_str() {
        "true" => Tok::True,
        "false" => Tok::False,
        "null" => Tok::Null,
        "and" => Tok::And,
        "or" => Tok::Or,
        "not" => Tok::Not,
        "in" => Tok::In,
        _ => Tok::Ident(buf),
    };
    (tok, i)
}
