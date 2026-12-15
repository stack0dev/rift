use std::hash::{Hash, Hasher};

use crate::diag::Diag;
use crate::span::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kw {
    Module,
    Import,
    Type,
    Function,
    Law,
    Fn,
    Extern,
    Record,
    Union,
    Nominal,
    Effects,
    Requires,
    Ensures,
    Example,
    ReplacedBy,
    Const,
    Var,
    If,
    Else,
    Match,
    While,
    For,
    In,
    Break,
    Continue,
    Return,
    Spawn,
    Select,
    True,
    False,
}

impl Kw {
    fn from_str(s: &str) -> Option<Kw> {
        Some(match s {
            "module" => Kw::Module,
            "import" => Kw::Import,
            "type" => Kw::Type,
            "function" => Kw::Function,
            "law" => Kw::Law,
            "fn" => Kw::Fn,
            "extern" => Kw::Extern,
            "record" => Kw::Record,
            "union" => Kw::Union,
            "nominal" => Kw::Nominal,
            "effects" => Kw::Effects,
            "requires" => Kw::Requires,
            "ensures" => Kw::Ensures,
            "example" => Kw::Example,
            "replaced_by" => Kw::ReplacedBy,
            "const" => Kw::Const,
            "var" => Kw::Var,
            "if" => Kw::If,
            "else" => Kw::Else,
            "match" => Kw::Match,
            "while" => Kw::While,
            "for" => Kw::For,
            "in" => Kw::In,
            "break" => Kw::Break,
            "continue" => Kw::Continue,
            "return" => Kw::Return,
            "spawn" => Kw::Spawn,
            "select" => Kw::Select,
            "true" => Kw::True,
            "false" => Kw::False,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tok {
    Ident,
    Int,
    Float,
    Text,
    /// `f"hi {name}"`: formatted text with `{expr}` interpolation.
    FText,
    /// `b'%'`: one byte.
    Byte,
    /// `b"\r\n"`: a `Bytes`.
    Bytes,
    Kw(Kw),
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Lt,
    Gt,
    Le,
    Ge,
    EqEq,
    Ne,
    Eq,
    Comma,
    Colon,
    Semi,
    Dot,
    Arrow,
    FatArrow,
    Plus,
    PlusEq,
    Minus,
    MinusEq,
    Star,
    StarEq,
    Slash,
    Percent,
    AndAnd,
    OrOr,
    Bang,
    /// `?`: the value of an `Ok` or `Some`, or return the `Err` or `None`.
    Question,
    /// `|`: between the alternatives of a pattern, and bitwise or in an expression.
    Pipe,
    /// `&`: bitwise and.
    Amp,
    /// `^`: bitwise exclusive or.
    Caret,
    /// `~`: every bit flipped.
    Tilde,
    Eof,
}

#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    /// True when a newline separates this token from the previous one.
    /// A newline ends an expression, so `f\n(x)` is two statements.
    pub nl_before: bool,
}

/// Lexes one chunk. The token list always ends with `Tok::Eof`.
pub fn lex(text: &str) -> (Vec<Token>, Vec<Diag>) {
    let mut toks = Vec::with_capacity(text.len() / 4 + 1);
    let diags = lex_inner(text, &mut toks, None);
    (toks, diags)
}

/// Lexes one chunk into a caller-supplied buffer, clearing it first to reuse its allocation.
pub fn lex_into(text: &str, toks: &mut Vec<Token>) -> Vec<Diag> {
    toks.clear();
    let needed = text.len() / 4 + 1;
    if toks.capacity() < needed {
        toks.reserve(needed - toks.len());
    }
    lex_inner(text, toks, None)
}

/// Lexes one chunk and also returns the span of every `//` comment.
pub fn lex_with_comments(text: &str) -> (Vec<Token>, Vec<Span>, Vec<Diag>) {
    let mut toks = Vec::with_capacity(text.len() / 4 + 1);
    let mut comments = Vec::new();
    let diags = lex_inner(text, &mut toks, Some(&mut comments));
    (toks, comments, diags)
}

fn lex_inner(text: &str, toks: &mut Vec<Token>, mut comments: Option<&mut Vec<Span>>) -> Vec<Diag> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut diags = Vec::new();
    let mut i = 0;
    let mut nl = true;
    while i < len {
        let b = bytes[i];
        match b {
            b'\n' => {
                nl = true;
                i += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' => {
                i += 1;
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let start = i;
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                if let Some(c) = comments.as_deref_mut() {
                    c.push(Span::new(start, i));
                }
                continue;
            }
            _ => {}
        }
        let start = i;
        let tok = if b == b'b' && matches!(bytes.get(i + 1), Some(b'\'' | b'"')) {
            // `b'%'` and `b"\r\n"`: a byte and a `Bytes`. The parser reads the escapes.
            let quote = bytes[i + 1];
            i += 2;
            let mut closed = false;
            while i < len {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'\n' => break,
                    c if c == quote => {
                        i += 1;
                        closed = true;
                        break;
                    }
                    _ => i += 1,
                }
            }
            i = i.min(len);
            if !closed {
                let msg = if quote == b'"' {
                    "unterminated bytes literal; close it with `\"` on the same line"
                } else {
                    "unterminated byte literal; close it with `'` on the same line"
                };
                diags.push(Diag::error("SYN002", msg, Span::new(start, i)));
            }
            if quote == b'"' { Tok::Bytes } else { Tok::Byte }
        } else if b == b'f' && bytes.get(i + 1) == Some(&b'"') {
            // `f"hi {name}"`: formatted text literal. Track nested `{...}`, inner
            // strings/bytes, and nested `f"..."` literals so the closing `"` matches.
            #[derive(Clone, Copy)]
            enum FMode {
                FStr,
                Brace,
                Str(u8),
            }
            i += 2;
            let mut stack = vec![FMode::FStr];
            let mut closed = false;
            while i < len {
                let Some(&mode) = stack.last() else {
                    break;
                };
                let c = bytes[i];
                if c == b'\n' {
                    break;
                }
                match mode {
                    FMode::FStr => match c {
                        b'\\' => {
                            if bytes.get(i + 1) == Some(&b'\n') {
                                break;
                            }
                            i += 2;
                        }
                        b'"' => {
                            i += 1;
                            stack.pop();
                            if stack.is_empty() {
                                closed = true;
                                break;
                            }
                        }
                        b'{' if bytes.get(i + 1) == Some(&b'{') => i += 2,
                        b'}' if bytes.get(i + 1) == Some(&b'}') => i += 2,
                        b'{' => {
                            stack.push(FMode::Brace);
                            i += 1;
                        }
                        _ => i += 1,
                    },
                    FMode::Brace => match c {
                        b'"' => {
                            stack.push(FMode::Str(b'"'));
                            i += 1;
                        }
                        b'b' if matches!(bytes.get(i + 1), Some(b'"' | b'\''))
                            && (i == start + 2
                                || !(bytes[i - 1].is_ascii_alphanumeric()
                                    || bytes[i - 1] == b'_')) =>
                        {
                            stack.push(FMode::Str(bytes[i + 1]));
                            i += 2;
                        }
                        b'f' if bytes.get(i + 1) == Some(&b'"')
                            && (i == start + 2
                                || !(bytes[i - 1].is_ascii_alphanumeric()
                                    || bytes[i - 1] == b'_')) =>
                        {
                            stack.push(FMode::FStr);
                            i += 2;
                        }
                        b'{' => {
                            stack.push(FMode::Brace);
                            i += 1;
                        }
                        b'}' => {
                            stack.pop();
                            i += 1;
                        }
                        _ => i += 1,
                    },
                    FMode::Str(q) => match c {
                        b'\\' => {
                            if bytes.get(i + 1) == Some(&b'\n') {
                                break;
                            }
                            i += 2;
                        }
                        x if x == q => {
                            stack.pop();
                            i += 1;
                        }
                        _ => i += 1,
                    },
                }
            }
            i = i.min(len);
            if !closed {
                diags.push(Diag::error(
                    "SYN002",
                    "unterminated formatted text literal; close it with `\"` on the same line",
                    Span::new(start, i),
                ));
            }
            Tok::FText
        } else if b.is_ascii_alphabetic() || b == b'_' {
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            Kw::from_str(&text[start..i]).map_or(Tok::Ident, Tok::Kw)
        } else if b.is_ascii_digit() {
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                i += 1;
                while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                Tok::Float
            } else {
                Tok::Int
            }
        } else if b == b'"' {
            i += 1;
            let mut closed = false;
            while i < len {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'"' => {
                        i += 1;
                        closed = true;
                        break;
                    }
                    b'\n' => break,
                    _ => i += 1,
                }
            }
            i = i.min(len);
            if !closed {
                diags.push(Diag::error(
                    "SYN002",
                    "unterminated text literal; close it with `\"` on the same line",
                    Span::new(start, i),
                ));
            }
            Tok::Text
        } else {
            let next_is = |c: u8| bytes.get(i + 1) == Some(&c);
            let (tok, n) = match b {
                b'{' => (Tok::LBrace, 1),
                b'}' => (Tok::RBrace, 1),
                b'(' => (Tok::LParen, 1),
                b')' => (Tok::RParen, 1),
                b'[' => (Tok::LBracket, 1),
                b']' => (Tok::RBracket, 1),
                b',' => (Tok::Comma, 1),
                b':' => (Tok::Colon, 1),
                b';' => (Tok::Semi, 1),
                b'.' => (Tok::Dot, 1),
                b'+' if next_is(b'=') => (Tok::PlusEq, 2),
                b'+' => (Tok::Plus, 1),
                b'*' if next_is(b'=') => (Tok::StarEq, 2),
                b'*' => (Tok::Star, 1),
                b'/' => (Tok::Slash, 1),
                b'%' => (Tok::Percent, 1),
                b'-' if next_is(b'>') => (Tok::Arrow, 2),
                b'-' if next_is(b'=') => (Tok::MinusEq, 2),
                b'-' => (Tok::Minus, 1),
                b'=' if next_is(b'>') => (Tok::FatArrow, 2),
                b'=' if next_is(b'=') => (Tok::EqEq, 2),
                b'=' => (Tok::Eq, 1),
                b'!' if next_is(b'=') => (Tok::Ne, 2),
                b'!' => (Tok::Bang, 1),
                b'<' if next_is(b'=') => (Tok::Le, 2),
                b'<' => (Tok::Lt, 1),
                b'>' if next_is(b'=') => (Tok::Ge, 2),
                b'>' => (Tok::Gt, 1),
                b'&' if next_is(b'&') => (Tok::AndAnd, 2),
                b'&' => (Tok::Amp, 1),
                b'^' => (Tok::Caret, 1),
                b'~' => (Tok::Tilde, 1),
                b'|' if next_is(b'|') => (Tok::OrOr, 2),
                b'|' => (Tok::Pipe, 1),
                b'?' => (Tok::Question, 1),
                _ => {
                    let ch = text[i..].chars().next().expect("i is inside text");
                    let n = ch.len_utf8();
                    diags.push(Diag::error(
                        "SYN003",
                        format!("unexpected character `{ch}`"),
                        Span::new(i, i + n),
                    ));
                    i += n;
                    continue;
                }
            };
            i += n;
            tok
        };
        toks.push(Token {
            tok,
            span: Span::new(start, i),
            nl_before: nl,
        });
        nl = false;
    }
    toks.push(Token {
        tok: Tok::Eof,
        span: Span::new(len, len),
        nl_before: true,
    });
    diags
}

/// FNV-1a. Stable across runs, which `std`'s randomly keyed hashers are not.
pub struct Fnv(u64);

impl Fnv {
    pub fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Default for Fnv {
    fn default() -> Fnv {
        Fnv::new()
    }
}

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// Hashes the meaning of a token sequence. Whitespace and comments do not change it,
/// except between two `<` or two `>`: `>>` is a shift and `> >` is not.
pub fn hash_tokens(text: &str, toks: &[Token]) -> u64 {
    let mut h = Fnv::new();
    let mut prev: Option<&Token> = None;
    for t in toks {
        t.tok.hash(&mut h);
        if matches!(
            t.tok,
            Tok::Ident | Tok::Int | Tok::Float | Tok::Text | Tok::FText | Tok::Byte | Tok::Bytes
        ) {
            h.write(&text.as_bytes()[t.span.start as usize..t.span.end as usize]);
        }
        if prev.is_some_and(|p| apart(p, t)) {
            h.write_u8(0xfe);
        }
        h.write_u8(0xff);
        prev = Some(t);
    }
    h.finish()
}

/// Whether `a` and `b` touch: no space or line break between them.
pub fn touching(a: &Token, b: &Token) -> bool {
    a.span.end == b.span.start
}

/// Whether `b` follows `a` as two `<` or two `>` with space between them, which `<<` and
/// `>>` are not.
pub fn apart(a: &Token, b: &Token) -> bool {
    a.tok == b.tok && matches!(a.tok, Tok::Lt | Tok::Gt) && !touching(a, b)
}
