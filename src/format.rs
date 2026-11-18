//! The formatter. Rift has one layout, and every commit writes it.
//!
//! Formatting changes only spaces, indentation, and blank lines. Line breaks end
//! statements in Rift, so the formatter keeps every line break where it is. Each line is
//! indented two spaces per open bracket on the lines above it (one step per line, however
//! many brackets that line opens). Spaces inside a line follow fixed rules. Comments are
//! kept. Runs of blank lines become one blank line.
//!
//! The result is lexed again and compared with the input: the same tokens, the same line
//! breaks, the same comments. If anything differs, the input is returned unchanged, so a
//! bug in the formatter cannot change a program.

use crate::lexer::{Kw, Tok, Token, apart, lex_with_comments};
use crate::par::par_map;
use crate::parser::split_file;
use crate::span::Span;

/// Formats a whole file: the `module` and `import` lines, then each definition, with one
/// blank line between them. Returns the input unchanged if any part does not lex or the
/// result would split into definitions differently.
pub fn format_file(text: &str) -> String {
    format_file_on(text, 1)
}

/// `format_file` on up to `threads` threads; definitions are formatted in parallel.
pub fn format_file_on(text: &str, threads: usize) -> String {
    try_file(text, threads).unwrap_or_else(|| text.to_string())
}

/// Formats one definition and ends it with a newline, as the store keeps it. Returns
/// the input unchanged if it cannot be formatted safely.
pub fn format_def(text: &str) -> String {
    format_file(text)
}

fn try_file(text: &str, threads: usize) -> Option<String> {
    let split = split_file(text);
    let mut ranges = Vec::with_capacity(split.defs.len() + 1);
    ranges.push(split.preamble.clone());
    ranges.extend(split.defs.iter().cloned());
    let parts: Vec<String> = par_map(&ranges, threads, |_, r| try_chunk(&text[r.clone()]))
        .into_iter()
        .collect::<Option<_>>()?;
    let (preamble, defs) = parts.split_first().expect("the preamble is always there");
    let mut out = String::with_capacity(text.len());
    for p in std::iter::once(preamble).chain(defs) {
        if p.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(p);
    }
    if !out.is_empty() {
        out.push('\n');
    }
    // The result must split at the same places: the same preamble and the same
    // definitions, each exactly as formatted.
    let again = split_file(&out);
    let same = again.defs.len() == defs.len()
        && out[again.preamble.clone()].trim_end() == preamble.as_str()
        && again
            .defs
            .iter()
            .zip(defs)
            .all(|(r, d)| out[r.clone()].trim_end() == d.as_str());
    same.then_some(out)
}

/// Formats one definition, or a preamble, without its final newline. Returns `None` if
/// the text does not lex or formatting would change it beyond layout.
fn try_chunk(text: &str) -> Option<String> {
    let out = layout(text)?;
    same_program(text, &out).then_some(out)
}

/// Formats one definition or preamble without a final newline, or returns the input
/// unchanged if that cannot be done safely.
pub fn format_chunk(text: &str) -> String {
    try_chunk(text).unwrap_or_else(|| text.to_string())
}

enum Item {
    Tok(usize),
    Comment(Span),
}

fn layout(text: &str) -> Option<String> {
    let (toks, comments, diags) = lex_with_comments(text);
    if !diags.is_empty() {
        return None;
    }
    let toks = &toks[..toks.len() - 1];
    // Tokens and comments in source order.
    let mut items = Vec::with_capacity(toks.len() + comments.len());
    let (mut ti, mut ci) = (0, 0);
    while ti < toks.len() || ci < comments.len() {
        let tok_first = match (toks.get(ti), comments.get(ci)) {
            (Some(t), Some(c)) => t.span.start < c.start,
            (Some(_), None) => true,
            _ => false,
        };
        if tok_first {
            items.push(Item::Tok(ti));
            ti += 1;
        } else {
            items.push(Item::Comment(comments[ci]));
            ci += 1;
        }
    }
    let span_of = |it: &Item| match it {
        Item::Tok(i) => toks[*i].span,
        Item::Comment(s) => *s,
    };
    let generic = generic_angles(text, toks);

    let mut out = String::with_capacity(text.len());
    // The indent of the line on which each open bracket was opened, and whether the
    // bracket is the `{` of a `select`.
    let mut open: Vec<(usize, bool)> = Vec::new();
    // The first token of the line being written, when the last token written is it.
    let mut line_first: Option<usize> = None;
    let mut prev_end = 0usize;
    let mut prev_tok: Option<usize> = None;
    let mut first = true;
    let mut line_indent = 0usize;
    for it in &items {
        let span = span_of(it);
        let gap = &text[prev_end..span.start as usize];
        let newlines = gap.bytes().filter(|&b| b == b'\n').count();
        if first || newlines > 0 {
            if !first {
                out.push('\n');
                if newlines > 1 {
                    out.push('\n');
                }
            }
            let indent = match it {
                Item::Tok(i) if is_closer(toks[*i].tok) => open.last().map_or(0, |o| o.0),
                _ => open.last().map_or(0, |o| o.0 + 1),
            };
            for _ in 0..indent {
                out.push_str("  ");
            }
            prev_tok = None;
            first = false;
            line_indent = indent;
        } else {
            match it {
                Item::Comment(_) => out.push(' '),
                Item::Tok(i) => {
                    // `after (limit) => ...`: the time arm of a `select`, whose time
                    // starts with a bracket. `after` is no call there (`P::select`).
                    let after_arm = line_first.is_some_and(|f| {
                        toks[f].tok == Tok::Ident
                            && &text[toks[f].span.start as usize..toks[f].span.end as usize]
                                == "after"
                            && open.last().is_some_and(|o| o.1)
                    });
                    if let Some(p) = prev_tok
                        && (after_arm || space_between(toks, &generic, p, *i))
                    {
                        out.push(' ');
                    }
                }
            }
        }
        match it {
            Item::Comment(s) => out.push_str(text[s.start as usize..s.end as usize].trim_end()),
            Item::Tok(i) => {
                let t = &toks[*i];
                out.push_str(&text[t.span.start as usize..t.span.end as usize]);
                if is_opener(t.tok) {
                    let of_select = t.tok == Tok::LBrace
                        && prev_tok.is_some_and(|p| toks[p].tok == Tok::Kw(Kw::Select));
                    open.push((line_indent, of_select));
                } else if is_closer(t.tok) {
                    open.pop();
                }
                line_first = match prev_tok {
                    None => Some(*i),
                    Some(_) => None,
                };
                prev_tok = Some(*i);
            }
        }
        prev_end = span.end as usize;
    }
    Some(out)
}

fn is_opener(t: Tok) -> bool {
    matches!(t, Tok::LBrace | Tok::LParen | Tok::LBracket)
}

fn is_closer(t: Tok) -> bool {
    matches!(t, Tok::RBrace | Tok::RParen | Tok::RBracket)
}

/// Marks the `<` and `>` tokens that enclose type arguments, as in `List<I64>` or
/// `first<T>(xs)`. Every other `<` and `>` is a comparison. One pass: a `<` after a name
/// opens a candidate list; a token that cannot appear in type arguments ends every open
/// candidate.
fn generic_angles(text: &str, toks: &[Token]) -> Vec<bool> {
    let mut out = vec![false; toks.len()];
    let word = |i: usize| &text[toks[i].span.start as usize..toks[i].span.end as usize];
    // An open candidate: the index of `<`, the enclosing candidate's `<`, whether a
    // function type started inside it, and the brackets that function type has open.
    struct Open {
        at: usize,
        parent: Option<usize>,
        fn_type: bool,
        depth: u32,
    }
    let mut open: Vec<Open> = Vec::new();
    // Matched pairs with their enclosing pair, by the index of `<`.
    let mut pairs: Vec<(usize, usize, Option<usize>)> = Vec::new();
    for i in 0..toks.len() {
        let in_fn_type = open.last().is_some_and(|o| o.fn_type);
        match toks[i].tok {
            Tok::Lt if i > 0 && toks[i - 1].tok == Tok::Ident => {
                let parent = open.last().map(|o| o.at);
                open.push(Open {
                    at: i,
                    parent,
                    fn_type: false,
                    depth: 0,
                });
            }
            Tok::Gt => {
                if let Some(o) = open.pop() {
                    pairs.push((o.at, i, o.parent));
                }
            }
            Tok::Ident | Tok::Comma | Tok::Dot => {}
            // `List<fn(I64) -> Bool effects { io }>`: a function type's tokens.
            Tok::Kw(Kw::Fn) if !open.is_empty() => {
                open.last_mut().expect("not empty").fn_type = true;
            }
            Tok::Arrow | Tok::Kw(Kw::Effects) if in_fn_type => {}
            Tok::LParen | Tok::LBrace if in_fn_type => {
                open.last_mut().expect("in a function type").depth += 1;
            }
            Tok::RParen | Tok::RBrace if in_fn_type && open.last().is_some_and(|o| o.depth > 0) => {
                open.last_mut().expect("in a function type").depth -= 1;
            }
            _ => open.clear(),
        }
    }
    // Outer pairs first, so an inner pair knows whether it sits in type arguments.
    pairs.sort_unstable_by_key(|p| p.0);
    let mut generic_open: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for (o, c, parent) in pairs {
        let after = toks.get(c + 1);
        let type_name = word(o - 1).starts_with(|ch: char| ch.is_ascii_uppercase());
        let call_or_record =
            after.is_some_and(|t| matches!(t.tok, Tok::LParen | Tok::LBrace) && !t.nl_before);
        let inside = parent.is_some_and(|p| generic_open.contains(&p));
        if type_name || call_or_record || inside {
            generic_open.insert(o);
            out[o] = true;
            out[c] = true;
        }
    }
    out
}

/// Whether `-` or `!` at `i` is a prefix operator.
fn is_prefix(toks: &[Token], generic: &[bool], i: usize) -> bool {
    match toks[i].tok {
        Tok::Bang | Tok::Tilde => true,
        Tok::Minus => {
            if i == 0 || toks[i].nl_before {
                return true;
            }
            let p = toks[i - 1].tok;
            !(matches!(
                p,
                Tok::Ident
                    | Tok::Int
                    | Tok::Float
                    | Tok::Text
                    | Tok::Byte
                    | Tok::Bytes
                    | Tok::RParen
                    | Tok::RBracket
                    | Tok::RBrace
                    | Tok::Question
                    | Tok::Kw(Kw::True)
                    | Tok::Kw(Kw::False)
            ) || (p == Tok::Gt && generic[i - 1]))
        }
        _ => false,
    }
}

fn space_between(toks: &[Token], generic: &[bool], p: usize, n: usize) -> bool {
    let (a, b) = (toks[p].tok, toks[n].tok);
    if generic[p] && a == Tok::Lt {
        return false;
    }
    if generic[n] && matches!(b, Tok::Lt | Tok::Gt) {
        return false;
    }
    if is_prefix(toks, generic, p) {
        return false;
    }
    // `a << b` and `a >> b`: two `<` or two `>` that touch stay together, and two apart
    // stay apart.
    if a == b && matches!(a, Tok::Lt | Tok::Gt) && !generic[p] && !generic[n] {
        return apart(&toks[p], &toks[n]);
    }
    // `Item { ..item, ... }` and `effects { io, ..f }`
    if matches!(a, Tok::LBrace | Tok::Comma) && b == Tok::Dot {
        return true;
    }
    match b {
        Tok::Comma
        | Tok::Semi
        | Tok::Colon
        | Tok::Dot
        | Tok::RParen
        | Tok::RBracket
        | Tok::Question => {
            return false;
        }
        Tok::RBrace => return a != Tok::LBrace,
        _ => {}
    }
    match a {
        Tok::LParen | Tok::LBracket | Tok::Dot => return false,
        Tok::LBrace => return true,
        _ => {}
    }
    // `fn(` writes like a call: `fn(x: I64) -> I64`.
    let callable = matches!(
        a,
        Tok::Ident | Tok::RParen | Tok::RBracket | Tok::Question | Tok::Kw(Kw::Fn)
    ) || (a == Tok::Gt && generic[p]);
    match b {
        Tok::LParen | Tok::LBracket => !callable,
        _ => true,
    }
}

/// The same tokens, the same line breaks before each token, and the same comments.
fn same_program(before: &str, after: &str) -> bool {
    let (t1, c1, d1) = lex_with_comments(before);
    let (t2, c2, d2) = lex_with_comments(after);
    if !d1.is_empty() || !d2.is_empty() || t1.len() != t2.len() || c1.len() != c2.len() {
        return false;
    }
    let word = |text: &str, s: Span| text[s.start as usize..s.end as usize].to_string();
    let toks_same = t1.iter().zip(&t2).enumerate().all(|(i, (x, y))| {
        x.tok == y.tok
            && word(before, x.span) == word(after, y.span)
            && (i == 0 || x.nl_before == y.nl_before)
            && (i == 0 || apart(&t1[i - 1], x) == apart(&t2[i - 1], y))
    });
    let comments_same = c1
        .iter()
        .zip(&c2)
        .all(|(x, y)| word(before, *x).trim_end() == word(after, *y));
    toks_same && comments_same
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing_and_indent() {
        let src = "function  f( a:I64 ,b : List<I64> )->Result<I64,Text>\neffects {io}\n{\n      const x=-a+ b.len()*2\n  if x<3&&!done(x){return Ok( x )}\nmatch x {\n1=>  print(\"a  b\")  // note\n_ => {\n}\n}\n\n\n\n  return Err(\"no\")\n}";
        let want = "function f(a: I64, b: List<I64>) -> Result<I64, Text>\neffects { io }\n{\n  const x = -a + b.len() * 2\n  if x < 3 && !done(x) { return Ok(x) }\n  match x {\n    1 => print(\"a  b\") // note\n    _ => {\n    }\n  }\n\n  return Err(\"no\")\n}";
        assert_eq!(format_chunk(src), want);
        assert_eq!(format_chunk(want), want);
    }

    #[test]
    fn brackets_opened_on_one_line_indent_once() {
        let src = "function f() -> Item\n{\nreturn Ok(Item {\nid: 1\n})\n}";
        let want = "function f() -> Item\n{\n  return Ok(Item {\n    id: 1\n  })\n}";
        assert_eq!(format_chunk(src), want);
    }

    #[test]
    fn generic_calls_and_comparisons() {
        assert_eq!(
            format_chunk("function f<T>(x:T)->T\n{\nreturn first < I64 > (x)\n}"),
            "function f<T>(x: T) -> T\n{\n  return first<I64>(x)\n}"
        );
        assert_eq!(
            format_chunk("function f() -> Bool\n{\nreturn a<b && c>d\n}"),
            "function f() -> Bool\n{\n  return a < b && c > d\n}"
        );
    }

    #[test]
    fn a_file_gets_one_blank_line_between_definitions() {
        let src = "module m\nimport io\n\n\n\n/// Doc.\nfunction f() -> Unit\n{\n}\nfunction g() -> Unit\n{\n}\n\n\n";
        assert_eq!(
            format_file(src),
            "module m\nimport io\n\n/// Doc.\nfunction f() -> Unit\n{\n}\n\nfunction g() -> Unit\n{\n}\n"
        );
    }

    #[test]
    fn text_that_does_not_lex_is_kept() {
        let src = "function f() -> Unit\n{\n  x = \"open\n}";
        assert_eq!(format_chunk(src), src);
    }
}
