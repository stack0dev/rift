//! Parsing works one definition at a time. `split_file` finds the definitions without
//! parsing: every top-level definition starts at column 0 with `type`, `function`, `law`,
//! or `extern`, and nothing else does. A syntax error stays inside its own definition.

pub(crate) mod script;

use std::ops::Range;

use crate::ast::*;
use crate::diag::{Diag, Edit, Repair};
use crate::lexer::{Kw, Tok, Token, hash_tokens, lex, lex_into};
use crate::span::Span;

pub struct FileSplit {
    pub preamble: Range<usize>,
    pub defs: Vec<Range<usize>>,
}

fn starts_def(line: &str) -> bool {
    ["type ", "function ", "law ", "extern "]
        .iter()
        .any(|k| line.starts_with(k))
}

/// Cuts a file into its preamble and one range per definition. `///` doc lines directly
/// above a definition belong to that definition.
pub fn split_file(text: &str) -> FileSplit {
    let mut starts = Vec::new();
    let mut doc_start: Option<usize> = None;
    let mut line_start = 0;
    while let Some(&first) = text.as_bytes().get(line_start) {
        // A standalone run blanks the definitions of the prelude that it does not need, so
        // most lines of that text are empty.
        if first == b'\n' {
            doc_start = None;
            line_start += 1;
            continue;
        }
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |i| line_start + i);
        let line = &text[line_start..line_end];
        if line.starts_with("///") {
            doc_start.get_or_insert(line_start);
        } else {
            if starts_def(line) {
                starts.push(doc_start.unwrap_or(line_start));
            }
            doc_start = None;
        }
        line_start = line_end + 1;
    }
    let preamble_end = starts.first().copied().unwrap_or(text.len());
    let defs = starts
        .iter()
        .enumerate()
        .map(|(i, &s)| s..starts.get(i + 1).copied().unwrap_or(text.len()))
        .collect();
    FileSplit {
        preamble: 0..preamble_end,
        defs,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Preamble {
    pub module: Option<Ident>,
    pub imports: Vec<Ident>,
    /// The `proved` line after the `module` line: every open site of the module
    /// (`crate::stops`) is a diagnostic.
    pub proved: Option<Span>,
    /// The `profile <app|system>` line after the `module` line. Defaults to `Profile::App`.
    pub profile: Profile,
    pub profile_span: Option<Span>,
    /// Each import statement, from `import` to the end of the module name, in the same
    /// order as `imports`.
    pub import_spans: Vec<Span>,
    /// Where a repair inserts a new `import` line: the end of the last `module` or `import` line.
    pub insert_at: u32,
}

/// Reusable per-thread buffers for parsing many definitions without churning the allocator.
#[derive(Default)]
pub struct ParserScratch {
    toks: Vec<Token>,
    heights: Vec<u16>,
    grouped: Vec<bool>,
}

pub fn parse_preamble(text: &str) -> (Preamble, Vec<Diag>) {
    let mut scratch = ParserScratch::default();
    parse_preamble_with(text, &mut scratch)
}

pub fn parse_preamble_with(text: &str, scratch: &mut ParserScratch) -> (Preamble, Vec<Diag>) {
    let diags = lex_into(text, &mut scratch.toks);
    if !diags.is_empty() {
        return (Preamble::default(), diags);
    }
    let toks = std::mem::take(&mut scratch.toks);
    let heights = std::mem::take(&mut scratch.heights);
    let grouped = std::mem::take(&mut scratch.grouped);
    let mut p = P::with_scratch(text, toks, heights, grouped);
    let mut pre = Preamble::default();
    let res = match p.preamble(&mut pre) {
        Ok(()) => (pre, Vec::new()),
        Err(d) => (pre, vec![d]),
    };
    scratch.toks = p.toks;
    scratch.heights = p.heights;
    scratch.grouped = p.grouped;
    res
}

pub struct ParsedDef {
    pub def: Option<Def>,
    /// The name and shape survive a syntax error later in the definition, so other
    /// definitions that use the name do not report it as unknown.
    pub name: Option<Ident>,
    pub shape: Option<Shape>,
    pub diags: Vec<Diag>,
}

pub fn parse_def(text: &str) -> ParsedDef {
    let mut scratch = ParserScratch::default();
    parse_def_with(text, &mut scratch)
}

pub fn parse_def_with(text: &str, scratch: &mut ParserScratch) -> ParsedDef {
    let lex_diags = lex_into(text, &mut scratch.toks);
    let toks = std::mem::take(&mut scratch.toks);
    let mut heights = std::mem::take(&mut scratch.heights);
    let mut grouped = std::mem::take(&mut scratch.grouped);
    heights.clear();
    grouped.clear();
    let mut p = P::with_scratch(text, toks, heights, grouped);
    let res = if !lex_diags.is_empty() {
        // Parse anyway to recover the name and shape, so callers do not report the
        // name as unknown. Report only the lexer errors: parse errors after a bad
        // character are usually caused by it.
        let _ = p.def();
        ParsedDef {
            def: None,
            name: p.name,
            shape: p.shape,
            diags: lex_diags,
        }
    } else {
        match p.def() {
            Ok(mut def) => {
                let split = p.body_start.unwrap_or(p.toks.len());
                def.iface_hash = hash_tokens(text, &p.toks[..split]);
                def.body_hash = if p.body_start.is_some() {
                    hash_tokens(text, &p.toks[split..])
                } else {
                    0
                };
                if let DefKind::Function(f) | DefKind::Law(f) = &mut def.kind {
                    f.exprs = std::mem::take(&mut p.exprs);
                }
                let name = p.name.or_else(|| Some(def.name.clone()));
                ParsedDef {
                    name,
                    shape: p.shape,
                    def: Some(def),
                    diags: Vec::new(),
                }
            }
            Err(d) => ParsedDef {
                def: None,
                name: p.name,
                shape: p.shape,
                diags: vec![d],
            },
        }
    };
    scratch.toks = p.toks;
    scratch.heights = p.heights;
    scratch.grouped = p.grouped;
    res
}

/// Where each time arm of a `select` starts in `text`, one definition: the offset of the
/// `after` of each `after MS => ...`, in written order. Empty when the text does not
/// parse. For the formatter, which writes a space after that word and after no other
/// name before a bracket.
pub fn time_arms(text: &str) -> Vec<u32> {
    let (toks, lex_diags) = lex(text);
    if !lex_diags.is_empty() {
        return Vec::new();
    }
    let mut p = P::new(text, toks);
    match p.def() {
        Ok(_) => p.time_arms,
        Err(_) => Vec::new(),
    }
}

type PResult<T> = Result<T, Diag>;

struct P<'a> {
    text: &'a str,
    toks: Vec<Token>,
    pos: usize,
    exprs: Vec<Expr>,
    name: Option<Ident>,
    shape: Option<Shape>,
    body_start: Option<usize>,
    /// How deeply the parser has recursed into blocks, expressions, and types.
    depth: usize,
    /// The height of each expression's tree, indexed like `exprs`.
    heights: Vec<u16>,
    /// Whether each expression was written in parentheses, indexed like `exprs`.
    grouped: Vec<bool>,
    /// Where each time arm of a `select` starts: the `after` of `after MS => ...`.
    time_arms: Vec<u32>,
}

/// Deeper nesting is rejected, so checking and running stay within stack limits.
/// The most parameters, arguments, fields, variants, or bindings in one list.
const MAX_ITEMS: usize = u16::MAX as usize;

const MAX_NESTING: usize = 200;
/// Taller expression trees are rejected, for the same reason. A long chain such as
/// `a + b + c + ...` parses in a loop but makes a tall tree.
const MAX_EXPR_HEIGHT: u16 = 500;

/// The binary operator of a token, and its precedence. Every bit operator binds tighter
/// than a comparison; the parenthesis rule (`P::bit_rule`) keeps them apart from each
/// other and from arithmetic.
fn binop(t: Tok) -> Option<(BinOp, u8)> {
    Some(match t {
        Tok::OrOr => (BinOp::Or, 1),
        Tok::AndAnd => (BinOp::And, 2),
        Tok::EqEq => (BinOp::Eq, 3),
        Tok::Ne => (BinOp::Ne, 3),
        Tok::Lt => (BinOp::Lt, 4),
        Tok::Le => (BinOp::Le, 4),
        Tok::Gt => (BinOp::Gt, 4),
        Tok::Ge => (BinOp::Ge, 4),
        Tok::Amp => (BinOp::BitAnd, 5),
        Tok::Pipe => (BinOp::BitOr, 5),
        Tok::Caret => (BinOp::BitXor, 5),
        Tok::Plus => (BinOp::Add, 6),
        Tok::Minus => (BinOp::Sub, 6),
        Tok::Star => (BinOp::Mul, 7),
        Tok::Slash => (BinOp::Div, 7),
        Tok::Percent => (BinOp::Rem, 7),
        _ => return None,
    })
}

/// The precedence of `<<` and `>>`, the bit operators' own.
const SHIFT_PREC: u8 = 5;

impl<'a> P<'a> {
    fn new(text: &'a str, toks: Vec<Token>) -> Self {
        Self::with_scratch(text, toks, Vec::new(), Vec::new())
    }

    fn with_scratch(
        text: &'a str,
        toks: Vec<Token>,
        heights: Vec<u16>,
        grouped: Vec<bool>,
    ) -> Self {
        P {
            text,
            toks,
            pos: 0,
            exprs: Vec::new(),
            name: None,
            shape: None,
            body_start: None,
            depth: 0,
            heights,
            grouped,
            time_arms: Vec::new(),
        }
    }

    fn tok(&self) -> Token {
        self.toks[self.pos]
    }

    fn peek(&self) -> Tok {
        self.toks[self.pos].tok
    }

    fn peek_at(&self, n: usize) -> Tok {
        self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }

    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos];
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn at(&self, t: Tok) -> bool {
        self.peek() == t
    }

    fn eat(&mut self, t: Tok) -> bool {
        let hit = self.at(t);
        if hit {
            self.bump();
        }
        hit
    }

    fn src(&self, t: Token) -> &'a str {
        &self.text[t.span.start as usize..t.span.end as usize]
    }

    fn unexpected(&self, expected: &str) -> Diag {
        let t = self.tok();
        let found = match t.tok {
            Tok::Eof => "the end of the definition".to_string(),
            _ => format!("`{}`", self.src(t)),
        };
        Diag::error(
            "SYN001",
            format!("expected {expected}, found {found}"),
            t.span,
        )
    }

    fn expect(&mut self, t: Tok, what: &str) -> PResult<Token> {
        if self.at(t) {
            Ok(self.bump())
        } else {
            Err(self.unexpected(what))
        }
    }

    fn ident(&mut self, what: &str) -> PResult<Ident> {
        if self.at(Tok::Ident) {
            let t = self.bump();
            Ok(Ident {
                text: self.src(t).into(),
                span: t.span,
            })
        } else {
            Err(self.unexpected(what))
        }
    }

    fn push(&mut self, kind: ExprKind, span: Span) -> PResult<ExprId> {
        let h = |e: &ExprId| self.heights[e.0 as usize];
        let tallest = match &kind {
            ExprKind::Field(e, _)
            | ExprKind::Unary(_, e)
            | ExprKind::Try(e)
            | ExprKind::Spawn(e) => h(e),
            ExprKind::Binary(_, l, r) => h(l).max(h(r)),
            ExprKind::Call { callee, args, .. } => args.iter().map(h).fold(h(callee), u16::max),
            ExprKind::Record { fields, base, .. } => fields
                .iter()
                .map(|(_, e)| h(e))
                .chain(base.iter().map(h))
                .max()
                .unwrap_or(0),
            ExprKind::If(c, a, b) => h(c).max(h(a)).max(h(b)),
            ExprKind::Match(s, arms) => arms.iter().map(|(_, e)| h(e)).fold(h(s), u16::max),
            ExprKind::Select(s) => (s.arms.iter())
                .map(|a| match a.on {
                    SelectOn::Call(e) | SelectOn::After(e) => h(&e).max(h(&a.body)),
                    SelectOn::Otherwise => h(&a.body),
                })
                .max()
                .unwrap_or(0),
            ExprKind::List(items) => items.iter().map(h).max().unwrap_or(0),
            ExprKind::Format(parts) => parts
                .iter()
                .filter_map(|p| match p {
                    FormatPart::Expr(e) => Some(h(e)),
                    FormatPart::Literal(_) => None,
                })
                .max()
                .unwrap_or(0),
            ExprKind::Index(b, i) => h(b).max(h(i)),
            // Leaves. A function value never reaches this arm: `lambda` supplies the
            // height of its body.
            _ => 0,
        };
        self.push_with_height(kind, span, tallest)
    }

    /// Adds an expression whose tallest child has height `tallest`.
    fn push_with_height(&mut self, kind: ExprKind, span: Span, tallest: u16) -> PResult<ExprId> {
        if tallest >= MAX_EXPR_HEIGHT {
            return Err(Diag::error(
                "SYN008",
                format!(
                    "this expression is nested more than {MAX_EXPR_HEIGHT} levels deep; split it with `const`"
                ),
                span,
            ));
        }
        let id = ExprId(self.exprs.len() as u32);
        self.exprs.push(Expr { kind, span });
        self.heights.push(tallest + 1);
        self.grouped.push(false);
        Ok(id)
    }

    /// Runs `f` one nesting level deeper, failing past `MAX_NESTING`.
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        if self.depth >= MAX_NESTING {
            return Err(Diag::error(
                "SYN008",
                format!("the code is nested more than {MAX_NESTING} levels deep"),
                self.tok().span,
            ));
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    /// Refuses a list with more than `MAX_ITEMS` entries before adding another one.
    /// Parameters, arguments, fields, variants, and bindings are counted in 16 bits.
    fn room_for(&self, len: usize) -> PResult<()> {
        if len >= MAX_ITEMS {
            return Err(Diag::error(
                "SYN008",
                format!("a list here can have at most {MAX_ITEMS} entries"),
                self.tok().span,
            ));
        }
        Ok(())
    }

    fn span_of(&self, id: ExprId) -> Span {
        self.exprs[id.0 as usize].span
    }

    /// Items in braces or parentheses are separated by `,` or by a newline.
    fn list_sep(&mut self, close: Tok, what: &str) -> PResult<()> {
        if self.eat(Tok::Comma) || self.at(close) || self.tok().nl_before {
            Ok(())
        } else {
            Err(self.unexpected(what))
        }
    }

    fn end(&self) -> PResult<()> {
        if self.at(Tok::Eof) {
            Ok(())
        } else {
            Err(self
                .unexpected("the end of the definition")
                .note("the next top-level definition must start at column 0 with `type`, `function`, `law`, or `extern`"))
        }
    }

    fn preamble(&mut self, pre: &mut Preamble) -> PResult<()> {
        if !self.eat(Tok::Kw(Kw::Module)) {
            return Err(Diag::error(
                "SYN006",
                "a file must start with `module <name>`",
                self.tok().span,
            ));
        }
        let m = self.ident("a module name")?;
        pre.insert_at = m.span.end;
        pre.module = Some(m);
        // `proved` and `profile <app|system>` are contextual directives right after `module`,
        // in either order, so normal programs may still use `proved` and `profile` as names.
        loop {
            if self.at(Tok::Ident) && self.src(self.tok()) == "proved" {
                let t = self.bump();
                if pre.proved.is_some() {
                    return Err(Diag::error(
                        "SYN007",
                        "duplicate `proved` directive in file preamble",
                        t.span,
                    ));
                }
                pre.insert_at = t.span.end;
                pre.proved = Some(t.span);
            } else if self.at(Tok::Ident) && self.src(self.tok()) == "profile" {
                let kw = self.bump();
                if pre.profile_span.is_some() {
                    return Err(Diag::error(
                        "SYN007",
                        "duplicate `profile` directive in file preamble",
                        kw.span,
                    ));
                }
                let val = self.ident("a profile name (`app` or `system`)")?;
                pre.profile = match &*val.text {
                    "app" => Profile::App,
                    "system" => Profile::System,
                    other => {
                        return Err(Diag::error(
                            "SYN007",
                            format!("unknown profile `{other}`; expected `app` or `system`"),
                            val.span,
                        ));
                    }
                };
                pre.insert_at = val.span.end;
                pre.profile_span = Some(Span::new(kw.span.start as usize, val.span.end as usize));
            } else {
                break;
            }
        }
        self.imports(pre)?;
        if !self.at(Tok::Eof) {
            return Err(self.unexpected(
                "`import`, `proved` or `profile` after the module name, or a definition at column 0",
            ));
        }
        Ok(())
    }

    fn imports(&mut self, pre: &mut Preamble) -> PResult<()> {
        while self.at(Tok::Kw(Kw::Import)) {
            let start = self.tok().span.start;
            self.bump();
            let i = self.ident("a module name")?;
            pre.insert_at = i.span.end;
            pre.import_spans
                .push(Span::new(start as usize, i.span.end as usize));
            pre.imports.push(i);
        }
        Ok(())
    }

    fn def(&mut self) -> PResult<Def> {
        match self.peek() {
            Tok::Kw(Kw::Type) => self.type_def(),
            Tok::Kw(Kw::Function) => self.fn_def(false, None),
            Tok::Kw(Kw::Law) => self.law_def(),
            Tok::Kw(Kw::Extern) => {
                self.bump();
                if self.at(Tok::Text) {
                    let abi_tok = self.bump();
                    let abi = unescape(self.src(abi_tok), abi_tok.span)?;
                    if &*abi != "C" {
                        return Err(Diag::error(
                            "SYN007",
                            format!("unsupported extern ABI `{abi}`; only `\"C\"` is supported"),
                            abi_tok.span,
                        ));
                    }
                    if !self.at(Tok::Text) {
                        return Err(self.unexpected("a library name string after `extern \"C\"`"));
                    }
                    let lib_tok = self.bump();
                    let lib = unescape(self.src(lib_tok), lib_tok.span)?;
                    let sym = if self.at(Tok::Text) {
                        let sym_tok = self.bump();
                        Some(unescape(self.src(sym_tok), sym_tok.span)?)
                    } else {
                        None
                    };
                    if !self.at(Tok::Kw(Kw::Function)) {
                        return Err(self.unexpected("`function` in `extern \"C\"` declaration"));
                    }
                    self.fn_def(true, Some((lib, sym)))
                } else if self.at(Tok::Kw(Kw::Function)) {
                    self.fn_def(true, None)
                } else {
                    Err(self.unexpected("`function` or `\"C\"` after `extern`"))
                }
            }
            _ => Err(self.unexpected("`type`, `function`, `law`, or `extern`")),
        }
    }

    fn tparams(&mut self) -> PResult<Vec<Ident>> {
        let mut out = Vec::new();
        if self.eat(Tok::Lt) {
            while !self.at(Tok::Gt) {
                self.room_for(out.len())?;
                out.push(self.ident("a type parameter name")?);
                if !self.eat(Tok::Comma) {
                    break;
                }
            }
            self.expect(Tok::Gt, "`,` or `>`")?;
        }
        Ok(out)
    }

    fn range_bound(&mut self) -> PResult<i64> {
        let negative = self.eat(Tok::Minus);
        let token = self.expect(Tok::Int, "an integer bound")?;
        let magnitude = i128::from(self.int_value(token)?);
        i64::try_from(if negative { -magnitude } else { magnitude })
            .map_err(|_| Diag::error("SYN004", "bound does not fit I64", token.span))
    }

    fn type_def(&mut self) -> PResult<Def> {
        self.bump();
        let name = self.ident("a type name")?;
        self.name = Some(name.clone());
        let params = self.tparams()?;
        self.shape = Some(Shape::Type(params.len()));
        self.expect(Tok::Eq, "`=`")?;
        let linear = self.at(Tok::Ident) && self.src(self.tok()) == "linear";
        if linear {
            self.bump();
        }
        let kind = match self.peek() {
            Tok::Kw(Kw::Nominal) => {
                self.bump();
                if !params.is_empty() {
                    return Err(Diag::error(
                        "SYN007",
                        "a nominal type cannot have type parameters",
                        name.span,
                    ));
                }
                DefKind::Nominal {
                    inner: self.type_expr()?,
                    range: None,
                }
            }
            Tok::Ident if self.src(self.tok()) == "refined" => {
                self.bump();
                let inner = self.type_expr()?;
                if linear
                    || !params.is_empty()
                    || inner.module.is_some()
                    || !inner.args.is_empty()
                    || !matches!(&*inner.name.text, "I64" | "I32" | "U32" | "U8")
                {
                    return Err(Diag::error(
                        "SYN007",
                        "a refined type needs an I64, I32, U32 or U8 base and no type parameters or linear modifier",
                        inner.span,
                    ));
                }
                let open = self.expect(Tok::LParen, "`(` before the inclusive bounds")?;
                let lo = self.range_bound()?;
                self.expect(Tok::Comma, "`,` between the bounds")?;
                let hi = self.range_bound()?;
                let close = self.expect(Tok::RParen, "`)` after the bounds")?;
                if lo > hi {
                    return Err(Diag::error(
                        "SYN007",
                        "the lower bound exceeds the upper bound",
                        open.span.to(close.span),
                    ));
                }
                let fits = |n| match &*inner.name.text {
                    "I32" => i32::try_from(n).is_ok(),
                    "U32" => u32::try_from(n).is_ok(),
                    "U8" => u8::try_from(n).is_ok(),
                    _ => true,
                };
                if !fits(lo) || !fits(hi) {
                    return Err(Diag::error(
                        "SYN007",
                        format!("both bounds must fit in {}", inner.name.text),
                        open.span.to(close.span),
                    ));
                }
                DefKind::Nominal {
                    inner,
                    range: Some(IntRange { lo, hi }),
                }
            }
            Tok::Ident if self.src(self.tok()) == "repr" => {
                let repr_tok = self.bump();
                self.expect(Tok::LParen, "`(` after `repr`")?;
                let abi = self.ident("a representation name (`C`)")?;
                if &*abi.text != "C" {
                    return Err(Diag::error(
                        "SYN007",
                        format!(
                            "unsupported representation `{}`; only `repr(C)` is supported",
                            abi.text
                        ),
                        abi.span,
                    ));
                }
                self.expect(Tok::RParen, "`)` after `repr(C`")?;
                if !self.eat(Tok::Kw(Kw::Record)) {
                    return Err(Diag::error(
                        "SYN007",
                        "`repr(C)` is only allowed on `record` types",
                        repr_tok.span,
                    ));
                }
                self.expect(Tok::LBrace, "`{`")?;
                let mut fields = Vec::new();
                while !self.at(Tok::RBrace) {
                    let n = self.ident("a field name")?;
                    self.expect(Tok::Colon, "`:` and a type")?;
                    self.room_for(fields.len())?;
                    fields.push((n, self.type_expr()?));
                    self.list_sep(Tok::RBrace, "`,`, a newline, or `}`")?;
                }
                self.bump();
                DefKind::Record {
                    repr_c: true,
                    params,
                    fields,
                }
            }
            Tok::Kw(Kw::Record) => {
                self.bump();
                self.expect(Tok::LBrace, "`{`")?;
                let mut fields = Vec::new();
                while !self.at(Tok::RBrace) {
                    let n = self.ident("a field name")?;
                    self.expect(Tok::Colon, "`:` and a type")?;
                    self.room_for(fields.len())?;
                    fields.push((n, self.type_expr()?));
                    self.list_sep(Tok::RBrace, "`,`, a newline, or `}`")?;
                }
                self.bump();
                DefKind::Record {
                    repr_c: false,
                    params,
                    fields,
                }
            }
            Tok::Kw(Kw::Union) => {
                self.bump();
                self.expect(Tok::LBrace, "`{`")?;
                let mut variants = Vec::new();
                while !self.at(Tok::RBrace) {
                    let n = self.ident("a variant name")?;
                    let mut payload = Vec::new();
                    if self.eat(Tok::LParen) {
                        while !self.at(Tok::RParen) {
                            self.room_for(payload.len())?;
                            payload.push(self.type_expr()?);
                            if !self.eat(Tok::Comma) {
                                break;
                            }
                        }
                        self.expect(Tok::RParen, "`,` or `)`")?;
                    }
                    self.room_for(variants.len())?;
                    variants.push((n, payload));
                    self.list_sep(Tok::RBrace, "`,`, a newline, or `}`")?;
                }
                self.bump();
                DefKind::Union { params, variants }
            }
            _ => return Err(self.unexpected("`record`, `union`, `nominal`, or `refined`")),
        };
        self.end()?;
        Ok(Def {
            name,
            kind,
            linear,
            iface_hash: 0,
            body_hash: 0,
        })
    }

    fn fn_def(
        &mut self,
        is_extern: bool,
        extern_c_spec: Option<(Box<str>, Option<Box<str>>)>,
    ) -> PResult<Def> {
        self.bump();
        let name = self.ident("a function name")?;
        self.name = Some(name.clone());
        self.shape = Some(Shape::Function);
        let tparams = self.tparams()?;
        let (params, inout_params, _) = self.params(true)?;
        if is_extern && !inout_params.is_empty() {
            return Err(Diag::error(
                "SYS006",
                "`extern` functions cannot have `inout` parameters",
                name.span,
            ));
        }
        self.expect(Tok::Arrow, "`->` and a return type")?;
        let ret = self.type_expr()?;
        let effects_insert = ret.span.end;
        let mut effects = Vec::new();
        let mut effect_spreads = Vec::new();
        let mut effects_close = None;
        if self.eat(Tok::Kw(Kw::Effects)) {
            self.expect(Tok::LBrace, "`{`")?;
            while !self.at(Tok::RBrace) {
                if self.at(Tok::Dot) {
                    self.bump();
                    self.expect(Tok::Dot, "`..` and a parameter name")?;
                    effect_spreads.push(self.ident("a parameter name")?);
                } else {
                    effects.push(self.ident("an effect name")?);
                }
                if !self.eat(Tok::Comma) {
                    break;
                }
            }
            effects_close = Some(self.expect(Tok::RBrace, "`,` or `}`")?.span);
        }
        let mut handlers = Vec::new();
        while self.at(Tok::Ident) && self.src(self.tok()) == "handle" {
            let kw = self.bump();
            if is_extern {
                return Err(Diag::error(
                    "SYN007",
                    "an external function has no calls to handle",
                    kw.span,
                ));
            }
            let name = self.ident("an effect operation")?;
            let (operation_module, operation) = if self.eat(Tok::Dot) {
                (Some(name), self.ident("an effect operation")?)
            } else {
                (None, name)
            };
            self.expect(Tok::Eq, "`=` before the handler")?;
            let name = self.ident("a handler function")?;
            let (module, target) = if self.eat(Tok::Dot) {
                (Some(name), self.ident("a handler function")?)
            } else {
                (None, name)
            };
            handlers.push(Handler {
                operation_module,
                operation,
                module,
                target,
            });
        }
        let mut requires = Vec::new();
        while self.eat(Tok::Kw(Kw::Requires)) {
            requires.push(self.expr(true)?);
        }
        let mut ensures = Vec::new();
        while self.eat(Tok::Kw(Kw::Ensures)) {
            ensures.push(self.expr(true)?);
        }
        let mut examples = Vec::new();
        while self.at(Tok::Kw(Kw::Example)) {
            let kw = self.bump().span;
            if is_extern {
                return Err(Diag::error(
                    "SYN007",
                    "an `extern` function cannot have examples",
                    kw,
                ));
            }
            examples.push(self.expr(true)?);
        }
        let replaced_by = if self.eat(Tok::Kw(Kw::ReplacedBy)) {
            Some(self.ident("the name of the new version")?)
        } else {
            None
        };
        if matches!(
            self.peek(),
            Tok::Kw(Kw::Effects | Kw::Requires | Kw::Ensures | Kw::Example | Kw::ReplacedBy)
        ) {
            return Err(self.unexpected("the function body").note(
                "write `effects`, then `handle`, then `requires`, then `ensures`, then `example`, then `replaced_by`",
            ));
        }
        let body = if is_extern {
            None
        } else {
            let remaining = self.toks.len().saturating_sub(self.pos);
            self.exprs.reserve(remaining / 4 + 4);
            self.body_start = Some(self.pos);
            Some(self.function_body()?)
        };
        self.end()?;
        let extern_c = extern_c_spec.map(|(lib, sym)| ExternC {
            lib,
            symbol: sym.unwrap_or_else(|| name.text.clone()),
        });
        let f = FnDef {
            is_extern,
            extern_c,
            tparams,
            params,
            inout_params,
            ret,
            effects,
            effect_spreads,
            effects_close,
            effects_insert,
            handlers,
            requires,
            ensures,
            examples,
            replaced_by,
            body,
            exprs: Vec::new(),
        };
        Ok(Def {
            name,
            kind: DefKind::Function(Box::new(f)),
            linear: false,
            iface_hash: 0,
            body_hash: 0,
        })
    }

    /// `([inout] name: Type, ...)`, the `inout` parameter positions, and the span of `)`.
    #[allow(clippy::type_complexity)]
    fn params(&mut self, allow_inout: bool) -> PResult<(Vec<(Ident, TypeExpr)>, Vec<u16>, Span)> {
        self.expect(Tok::LParen, "`(`")?;
        let mut params = Vec::new();
        let mut inout_params = Vec::new();
        while !self.at(Tok::RParen) {
            if self.at(Tok::Ident)
                && self.src(self.tok()) == "inout"
                && self
                    .toks
                    .get(self.pos + 1)
                    .is_some_and(|t| t.tok == Tok::Ident)
            {
                let kw = self.bump();
                if !allow_inout {
                    return Err(Diag::error(
                        "SYN007",
                        "a law cannot have `inout` parameters",
                        kw.span,
                    ));
                }
                inout_params.push(params.len() as u16);
            }
            let n = self.ident("a parameter name")?;
            self.expect(Tok::Colon, "`:` and a type")?;
            self.room_for(params.len())?;
            params.push((n, self.type_expr()?));
            if !self.eat(Tok::Comma) {
                break;
            }
        }
        let close = self.expect(Tok::RParen, "`,` or `)`")?;
        Ok((params, inout_params, close.span))
    }

    /// `law name(params)`, then `requires` lines, then the body, which returns `Bool`.
    fn law_def(&mut self) -> PResult<Def> {
        self.bump();
        let name = self.ident("a law name")?;
        self.name = Some(name.clone());
        self.shape = Some(Shape::Law);
        if self.at(Tok::Lt) {
            let at = self.tok().span;
            return Err(Diag::error(
                "SYN007",
                "a law cannot have type parameters",
                at,
            ));
        }
        let (params, _, close) = self.params(false)?;
        if self.at(Tok::Arrow) {
            let at = self.tok().span;
            return Err(Diag::error(
                "SYN007",
                "a law has no return type; its body returns `Bool`",
                at,
            ));
        }
        let mut requires = Vec::new();
        loop {
            let t = self.tok();
            match t.tok {
                Tok::Kw(Kw::Requires) => {
                    self.bump();
                    requires.push(self.expr(true)?);
                }
                Tok::Kw(Kw::Effects | Kw::Ensures | Kw::Example | Kw::ReplacedBy) => {
                    let msg = format!("a law cannot have `{}`", self.src(t));
                    return Err(Diag::error("SYN007", msg, t.span));
                }
                _ => break,
            }
        }
        if !self.at(Tok::LBrace) {
            return Err(self.unexpected("`{` to start the law body"));
        }
        self.body_start = Some(self.pos);
        let body = self.block()?;
        self.end()?;
        // A law returns `Bool`. The type has no text of its own, so it points at the `)`.
        let ret = TypeExpr {
            module: None,
            name: Ident {
                text: "Bool".into(),
                span: close,
            },
            args: Vec::new(),
            span: close,
            func: None,
        };
        let f = FnDef {
            is_extern: false,
            extern_c: None,
            tparams: Vec::new(),
            params,
            inout_params: Vec::new(),
            ret,
            effects: Vec::new(),
            effect_spreads: Vec::new(),
            effects_close: None,
            effects_insert: close.end,
            handlers: Vec::new(),
            requires,
            ensures: Vec::new(),
            examples: Vec::new(),
            replaced_by: None,
            body: Some(body),
            exprs: Vec::new(),
        };
        Ok(Def {
            name,
            kind: DefKind::Law(Box::new(f)),
            linear: false,
            iface_hash: 0,
            body_hash: 0,
        })
    }

    fn type_expr(&mut self) -> PResult<TypeExpr> {
        self.nested(Self::type_expr_inner)
    }

    fn type_expr_inner(&mut self) -> PResult<TypeExpr> {
        if self.at(Tok::Kw(Kw::Fn)) {
            return self.fn_type();
        }
        let first = self.ident("a type")?;
        let (module, name) = if self.eat(Tok::Dot) {
            (Some(first), self.ident("a type name")?)
        } else {
            (None, first)
        };
        let mut args = Vec::new();
        let mut end = name.span;
        if self.eat(Tok::Lt) {
            while !self.at(Tok::Gt) {
                self.room_for(args.len())?;
                args.push(self.type_expr()?);
                if !self.eat(Tok::Comma) {
                    break;
                }
            }
            end = self.expect(Tok::Gt, "`,` or `>`")?.span;
        }
        let start = module.as_ref().map_or(name.span, |m| m.span);
        Ok(TypeExpr {
            module,
            name,
            args,
            span: start.to(end),
            func: None,
        })
    }

    /// `fn(I64, Text) -> Bool`, with `effects { ... }` on the same line.
    fn fn_type(&mut self) -> PResult<TypeExpr> {
        let kw = self.bump();
        self.expect(Tok::LParen, "`(`")?;
        let mut params = Vec::new();
        while !self.at(Tok::RParen) {
            self.room_for(params.len())?;
            params.push(self.type_expr()?);
            if !self.eat(Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen, "`,` or `)`")?;
        self.expect(Tok::Arrow, "`->` and a return type")?;
        let ret = self.type_expr()?;
        let mut end = ret.span;
        let effects = match self.inline_effects()? {
            Some((effects, close)) => {
                end = close;
                effects
            }
            None => Vec::new(),
        };
        Ok(TypeExpr {
            module: None,
            name: Ident {
                text: "fn".into(),
                span: kw.span,
            },
            args: Vec::new(),
            span: kw.span.to(end),
            func: Some(Box::new(FnTypeExpr {
                params,
                ret,
                effects,
            })),
        })
    }

    /// `effects { a, b }` on the current line, and the span of its `}`. A clause on the
    /// next line belongs to the enclosing function signature, not to a function type.
    fn inline_effects(&mut self) -> PResult<Option<(Vec<Ident>, Span)>> {
        let t = self.tok();
        if t.tok != Tok::Kw(Kw::Effects) || t.nl_before {
            return Ok(None);
        }
        self.bump();
        self.expect(Tok::LBrace, "`{`")?;
        let mut effects = Vec::new();
        while !self.at(Tok::RBrace) {
            if self.at(Tok::Dot) {
                return Err(Diag::error(
                    "SYN001",
                    "a spread (`..name`) is allowed only in a function's own effects clause",
                    self.tok().span,
                ));
            }
            self.room_for(effects.len())?;
            effects.push(self.ident("an effect name")?);
            if !self.eat(Tok::Comma) {
                break;
            }
        }
        let close = self.expect(Tok::RBrace, "`,` or `}`")?.span;
        Ok(Some((effects, close)))
    }

    /// `fn(x: I64) -> Bool { ... }`, with `effects { ... }` after the return type.
    fn lambda(&mut self) -> PResult<ExprId> {
        let kw = self.bump();
        self.expect(Tok::LParen, "`(`")?;
        let mut params = Vec::new();
        while !self.at(Tok::RParen) {
            let n = self.ident("a parameter name")?;
            self.expect(Tok::Colon, "`:` and a type")?;
            self.room_for(params.len())?;
            params.push((n, self.type_expr()?));
            if !self.eat(Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen, "`,` or `)`")?;
        self.expect(Tok::Arrow, "`->` and a return type")?;
        let ret = self.type_expr()?;
        let effects = match self.inline_effects()? {
            Some((effects, _)) => effects,
            None => Vec::new(),
        };
        let first = self.exprs.len();
        let body = self.function_body()?;
        let span = kw.span.to(body.span);
        // Every expression in the body was pushed after `first`.
        let tallest = self.heights[first..].iter().copied().max().unwrap_or(0);
        self.push_with_height(
            ExprKind::Lambda(Box::new(Lambda {
                params,
                ret,
                effects,
                body,
            })),
            span,
            tallest,
        )
    }

    /// Parses `<T, U>` after a name. Restores the position and returns `None` when the
    /// tokens are a comparison instead.
    fn try_type_args(&mut self) -> Option<Vec<TypeExpr>> {
        let saved = self.pos;
        self.bump();
        let mut args = Vec::new();
        let ok = loop {
            match self.type_expr() {
                Ok(t) => args.push(t),
                Err(_) => break false,
            }
            if self.eat(Tok::Comma) {
                continue;
            }
            break self.eat(Tok::Gt);
        };
        if ok {
            Some(args)
        } else {
            self.pos = saved;
            None
        }
    }

    /// Both forms use the same return checks, contracts and code generation.
    /// Keep the arrow in the body span so a body edit keeps the signature.
    fn function_body(&mut self) -> PResult<Block> {
        if self.at(Tok::LBrace) {
            return self.block();
        }
        if !self.at(Tok::FatArrow) {
            return Err(self.unexpected("`{` or `=>` to start the function body"));
        }
        let arrow = self.bump();
        let value = self.expr(false)?;
        let span = arrow.span.to(self.toks[self.pos - 1].span);
        Ok(Block {
            span,
            stmts: vec![Stmt::Return {
                value: Some(value),
                span,
            }],
        })
    }

    fn block(&mut self) -> PResult<Block> {
        self.nested(Self::block_inner)
    }

    fn block_inner(&mut self) -> PResult<Block> {
        let open = self.expect(Tok::LBrace, "`{`")?;
        let stmts = self.statements_until(Tok::RBrace)?;
        let close = self.bump();
        Ok(Block {
            stmts,
            span: open.span.to(close.span),
        })
    }

    fn statements_until(&mut self, end: Tok) -> PResult<Vec<Stmt>> {
        let mut stmts = Vec::new();
        while !self.at(end) {
            if self.at(Tok::Eof) {
                return Err(self.unexpected("`}`"));
            }
            stmts.push(self.stmt()?);
            self.eat(Tok::Semi);
        }
        Ok(stmts)
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let start = self.tok().span;
        match self.peek() {
            Tok::Ident
                if self.src(self.tok()) == "let"
                    && self.peek_at(1) == Tok::Ident
                    && !self.toks[(self.pos + 1).min(self.toks.len() - 1)].nl_before
                    && (matches!(self.peek_at(2), Tok::Eq | Tok::Colon)
                        || (self.src(self.toks[(self.pos + 1).min(self.toks.len() - 1)])
                            == "mut"
                            && self.peek_at(2) == Tok::Ident
                            && matches!(self.peek_at(3), Tok::Eq | Tok::Colon))) =>
            {
                let next = self.toks[(self.pos + 1).min(self.toks.len() - 1)];
                if self.src(next) == "mut"
                    && self.peek_at(2) == Tok::Ident
                    && matches!(self.peek_at(3), Tok::Eq | Tok::Colon)
                {
                    let bad = start.to(next.span);
                    return Err(Diag::error(
                        "SYN001",
                        "Rift uses `var` for mutable bindings, not `let mut`",
                        bad,
                    )
                    .repair(Repair::new(
                        "replace_let_mut",
                        "Replace `let mut` with `var`",
                        vec![Edit::def(bad, "var")],
                    )));
                }
                Err(Diag::error(
                    "SYN001",
                    "Rift uses `const` (or `var` for mutable bindings), not `let`",
                    start,
                )
                .repair(Repair::new(
                    "replace_let",
                    "Replace `let` with `const`",
                    vec![Edit::def(start, "const")],
                )))
            }
            Tok::Kw(Kw::Const | Kw::Var) => {
                let mutable = self.peek() == Tok::Kw(Kw::Var);
                self.bump();
                let name = self.ident("a variable name")?;
                let ty = if self.eat(Tok::Colon) {
                    Some(Box::new(self.type_expr()?))
                } else {
                    None
                };
                self.expect(Tok::Eq, "`=`")?;
                let value = self.expr(false)?;
                Ok(Stmt::Let {
                    name,
                    ty,
                    value,
                    mutable,
                    span: start.to(self.span_of(value)),
                })
            }
            Tok::Kw(Kw::If) => self.if_stmt(),
            Tok::Kw(Kw::While) => {
                self.bump();
                let cond = self.expr(true)?;
                let body = self.block()?;
                Ok(Stmt::While {
                    cond,
                    span: start.to(body.span),
                    body,
                })
            }
            Tok::Kw(Kw::For) => {
                self.bump();
                let name = self.ident("a variable name")?;
                self.expect(Tok::Kw(Kw::In), "`in`")?;
                let iter = self.expr(true)?;
                let body = self.block()?;
                Ok(Stmt::For {
                    name,
                    iter,
                    span: start.to(body.span),
                    body,
                })
            }
            Tok::Kw(Kw::Break) => {
                self.bump();
                Ok(Stmt::Break { span: start })
            }
            Tok::Kw(Kw::Continue) => {
                self.bump();
                Ok(Stmt::Continue { span: start })
            }
            Tok::Kw(Kw::Match) => {
                self.bump();
                let scrut = self.expr(true)?;
                self.expect(Tok::LBrace, "`{` to start the match arms")?;
                let mut arms = Vec::new();
                while !self.at(Tok::RBrace) {
                    if self.at(Tok::Eof) {
                        return Err(self.unexpected("`}`"));
                    }
                    let pat = self.pattern()?;
                    self.expect(Tok::FatArrow, "`=>`")?;
                    let body = if self.at(Tok::LBrace) {
                        self.block()?
                    } else {
                        // A one-statement arm nests like a block.
                        let s = self.nested(Self::stmt)?;
                        Block {
                            span: s.span(),
                            stmts: vec![s],
                        }
                    };
                    arms.push(Arm { pat, body });
                    self.eat(Tok::Comma);
                }
                let close = self.bump().span;
                Ok(Stmt::Match {
                    scrut,
                    arms,
                    close,
                    span: start.to(close),
                })
            }
            Tok::Kw(Kw::Select) => {
                let select = self.select(|p| {
                    if p.at(Tok::LBrace) {
                        return p.block();
                    }
                    // A one-statement arm nests like a block.
                    let s = p.nested(Self::stmt)?;
                    Ok(Block {
                        span: s.span(),
                        stmts: vec![s],
                    })
                })?;
                Ok(Stmt::Select {
                    span: start.to(select.close),
                    select,
                })
            }
            Tok::Kw(Kw::Return) => {
                self.bump();
                let next = self.tok();
                if next.nl_before || matches!(next.tok, Tok::RBrace | Tok::Semi | Tok::Eof) {
                    Ok(Stmt::Return {
                        value: None,
                        span: start,
                    })
                } else {
                    let value = self.expr(false)?;
                    Ok(Stmt::Return {
                        value: Some(value),
                        span: start.to(self.span_of(value)),
                    })
                }
            }
            Tok::Ident
                if self.src(self.tok()) == "consume"
                    && self.peek_at(1) == Tok::Ident
                    && !self.toks[(self.pos + 1).min(self.toks.len() - 1)].nl_before =>
            {
                self.bump();
                let name = self.ident("a variable name")?;
                let span = start.to(name.span);
                Ok(Stmt::Consume { name, span })
            }
            Tok::Ident if self.starts_lemma_stmt() => {
                self.bump();
                let first = self.ident("a law name")?;
                let (module, name) = if self.eat(Tok::Dot) {
                    (Some(first), self.ident("a law name")?)
                } else {
                    (None, first)
                };
                self.expect(Tok::LParen, "`(`")?;
                let mut args = Vec::new();
                while !self.at(Tok::RParen) {
                    self.room_for(args.len())?;
                    args.push(self.expr(false)?);
                    if !self.eat(Tok::Comma) {
                        break;
                    }
                }
                let close = self.expect(Tok::RParen, "`,` or `)`")?;
                Ok(Stmt::Lemma {
                    module,
                    name,
                    args,
                    span: start.to(close.span),
                })
            }
            Tok::Ident
                if matches!(
                    self.peek_at(1),
                    Tok::Eq | Tok::PlusEq | Tok::MinusEq | Tok::StarEq
                ) =>
            {
                let target = self.ident("a variable name")?;
                let op_tok = self.bump();
                let rhs = self.expr(false)?;
                let span = start.to(self.span_of(rhs));
                let value = match op_tok.tok {
                    Tok::Eq => rhs,
                    Tok::PlusEq | Tok::MinusEq | Tok::StarEq => {
                        let op = match op_tok.tok {
                            Tok::PlusEq => BinOp::Add,
                            Tok::MinusEq => BinOp::Sub,
                            Tok::StarEq => BinOp::Mul,
                            _ => unreachable!(),
                        };
                        let lhs = self.push(ExprKind::Name(target.clone()), target.span)?;
                        self.push(ExprKind::Binary(op, lhs, rhs), span)?
                    }
                    _ => unreachable!(),
                };
                Ok(Stmt::Assign {
                    target,
                    value,
                    span,
                })
            }
            _ => {
                let expr = self.expr(false)?;
                Ok(Stmt::Expr {
                    expr,
                    span: self.span_of(expr),
                })
            }
        }
    }

    fn starts_lemma_stmt(&self) -> bool {
        if self.src(self.tok()) != "lemma" || self.peek_at(1) != Tok::Ident {
            return false;
        }
        let next = self.toks[(self.pos + 1).min(self.toks.len() - 1)];
        if next.nl_before {
            return false;
        }
        if self.peek_at(2) == Tok::LParen {
            return !self.toks[(self.pos + 2).min(self.toks.len() - 1)].nl_before;
        }
        self.peek_at(2) == Tok::Dot
            && self.peek_at(3) == Tok::Ident
            && self.peek_at(4) == Tok::LParen
            && !self.toks[(self.pos + 4).min(self.toks.len() - 1)].nl_before
    }

    fn if_stmt(&mut self) -> PResult<Stmt> {
        self.nested(Self::if_stmt_inner)
    }

    fn if_stmt_inner(&mut self) -> PResult<Stmt> {
        let start = self.bump().span;
        let cond = self.expr(true)?;
        let then = self.block()?;
        let mut end = then.span;
        let els = if self.eat(Tok::Kw(Kw::Else)) {
            let e = if self.at(Tok::Kw(Kw::If)) {
                Else::If(self.if_stmt()?)
            } else {
                Else::Block(self.block()?)
            };
            end = match &e {
                Else::If(s) => s.span(),
                Else::Block(b) => b.span,
            };
            Some(Box::new(e))
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then,
            els,
            span: start.to(end),
        })
    }

    /// A pattern, or alternatives separated by `|`.
    fn pattern(&mut self) -> PResult<Pattern> {
        self.nested(|p| {
            let first = p.pattern_inner()?;
            if !p.at(Tok::Pipe) {
                return Ok(first);
            }
            let start = first.span;
            let mut alts = vec![first];
            while p.eat(Tok::Pipe) {
                p.room_for(alts.len())?;
                alts.push(p.pattern_inner()?);
            }
            let end = alts.last().expect("not empty").span;
            Ok(Pattern {
                kind: PatKind::Or(alts),
                span: start.to(end),
            })
        })
    }

    fn pattern_inner(&mut self) -> PResult<Pattern> {
        let t = self.tok();
        let literal = |kind| Ok(Pattern { kind, span: t.span });
        match t.tok {
            Tok::Int => {
                self.bump();
                return literal(PatKind::Int {
                    value: self.int_value(t)?,
                    negative: false,
                });
            }
            Tok::Minus => {
                self.bump();
                let n = self.tok();
                if n.tok != Tok::Int {
                    return Err(self.unexpected("an integer right after `-`"));
                }
                self.bump();
                return Ok(Pattern {
                    kind: PatKind::Int {
                        value: self.int_value(n)?,
                        negative: true,
                    },
                    span: t.span.to(n.span),
                });
            }
            Tok::Text => {
                self.bump();
                return literal(PatKind::Text(unescape(self.src(t), t.span)?));
            }
            // `b'%'` matches the byte, as the integer `37` does.
            Tok::Byte => {
                self.bump();
                return literal(PatKind::Int {
                    value: u64::from(byte_value(self.src(t), t.span)?),
                    negative: false,
                });
            }
            Tok::Kw(Kw::True) => {
                self.bump();
                return literal(PatKind::Bool(true));
            }
            Tok::Kw(Kw::False) => {
                self.bump();
                return literal(PatKind::Bool(false));
            }
            _ => {}
        }
        let first = self.ident("a pattern such as `Some(x)`, `Kind.Empty`, `name`, `0`, or `_`")?;
        if &*first.text == "_" {
            return Ok(Pattern {
                kind: PatKind::Wild,
                span: first.span,
            });
        }
        if !self.at(Tok::Dot) && !self.at(Tok::LParen) && !is_upper(&first.text) {
            return Ok(Pattern {
                span: first.span,
                kind: PatKind::Bind(first),
            });
        }
        let start = first.span;
        let mut path = vec![first];
        while self.eat(Tok::Dot) {
            path.push(self.ident("a variant name")?);
        }
        let mut end = path.last().expect("path is not empty").span;
        let mut args = Vec::new();
        if self.eat(Tok::LParen) {
            while !self.at(Tok::RParen) {
                self.room_for(args.len())?;
                args.push(self.pattern()?);
                if !self.eat(Tok::Comma) {
                    break;
                }
            }
            end = self.expect(Tok::RParen, "`,` or `)`")?.span;
        }
        Ok(Pattern {
            kind: PatKind::Ctor { path, args },
            span: start.to(end),
        })
    }

    /// `no_record` is true in `if`, `while`, `match`, `requires`, `ensures`, and `example`,
    /// where a `{` after a name starts a block, not a record literal.
    fn expr(&mut self, no_record: bool) -> PResult<ExprId> {
        self.nested(|p| p.binary(1, no_record))
    }

    fn binary(&mut self, min: u8, nr: bool) -> PResult<ExprId> {
        let mut lhs = self.unary(nr)?;
        loop {
            let t = self.tok();
            if t.nl_before {
                break;
            }
            let Some((op, prec, width)) = self.binop_here() else {
                break;
            };
            if prec < min {
                break;
            }
            for _ in 0..width {
                self.bump();
            }
            let rhs = self.binary(prec + 1, nr)?;
            let span = self.span_of(lhs).to(self.span_of(rhs));
            self.bit_rule(op, lhs, rhs, span)?;
            lhs = self.push(ExprKind::Binary(op, lhs, rhs), span)?;
        }
        Ok(lhs)
    }

    /// The binary operator at the current token, its precedence, and how many tokens it
    /// takes. The lexer makes one token of each `<` and `>`, so that `>>` can close two
    /// lists of type arguments, as in `Channel<List<I64>>`; in an expression, two that
    /// touch are a shift.
    fn binop_here(&self) -> Option<(BinOp, u8, usize)> {
        let t = self.tok();
        if matches!(t.tok, Tok::Lt | Tok::Gt) {
            let n = self.toks[(self.pos + 1).min(self.toks.len() - 1)];
            if n.tok == t.tok && crate::lexer::touching(&t, &n) {
                let op = if t.tok == Tok::Lt {
                    BinOp::Shl
                } else {
                    BinOp::Shr
                };
                return Some((op, SHIFT_PREC, 2));
            }
        }
        binop(t.tok).map(|(op, prec)| (op, prec, 1))
    }

    /// A bit operator next to another bit operator, or next to `+ - * / %`, needs
    /// parentheses: `a & b | c` and `a + b << 2` have two readings. A chain of one of
    /// `&`, `|`, `^`, `<<`, or `>>` does not.
    fn bit_rule(&self, op: BinOp, lhs: ExprId, rhs: ExprId, span: Span) -> PResult<()> {
        if !op.is_bit() {
            return Ok(());
        }
        let clash = |e: ExprId| match self.exprs[e.0 as usize].kind {
            ExprKind::Binary(inner, a, b) if !self.grouped[e.0 as usize] => {
                (inner.is_arith() || (inner.is_bit() && inner != op)).then_some((inner, a, b))
            }
            _ => None,
        };
        let text = |e: ExprId| {
            let s = self.span_of(e);
            &self.text[s.start as usize..s.end as usize]
        };
        let (x, op1, y, op2, z) = if let Some((inner, a, b)) = clash(lhs) {
            (a, inner, b, op, rhs)
        } else if let Some((inner, a, b)) = clash(rhs) {
            (lhs, op, a, inner, b)
        } else {
            return Ok(());
        };
        let (x, y, z) = (text(x), text(y), text(z));
        let (s1, s2) = (op1.symbol(), op2.symbol());
        Err(Diag::error(
            "SYN009",
            format!(
                "`{x} {s1} {y} {s2} {z}` can be read as `({x} {s1} {y}) {s2} {z}` or as `{x} {s1} ({y} {s2} {z})`; add parentheses to pick one"
            ),
            span,
        )
        .note("a bit operator next to another bit operator, or next to `+`, `-`, `*`, `/`, or `%`, needs parentheses"))
    }

    fn unary(&mut self, nr: bool) -> PResult<ExprId> {
        let op = match self.peek() {
            Tok::Minus => UnOp::Neg,
            Tok::Bang => UnOp::Not,
            Tok::Tilde => UnOp::BitNot,
            Tok::Kw(Kw::Spawn) => return self.spawn(nr),
            _ => return self.postfix(nr),
        };
        let start = self.bump().span;
        let x = self.nested(|p| p.unary(nr))?;
        let span = start.to(self.span_of(x));
        self.push(ExprKind::Unary(op, x), span)
    }

    /// `spawn f(args)`: the operand is a call.
    fn spawn(&mut self, nr: bool) -> PResult<ExprId> {
        let start = self.bump().span;
        let next = self.tok();
        let call = self.nested(|p| p.postfix(nr))?;
        if !matches!(self.exprs[call.0 as usize].kind, ExprKind::Call { .. }) {
            return Err(Diag::error(
                "SYN001",
                "expected a call of a function after `spawn`, such as `spawn total(items)`",
                next.span.to(self.span_of(call)),
            ));
        }
        let span = start.to(self.span_of(call));
        self.push(ExprKind::Spawn(call), span)
    }

    /// The type that a record literal names, when `e` is `T` or `module.T`.
    fn record_type_of(&self, e: ExprId, args: Vec<TypeExpr>) -> Option<TypeExpr> {
        let ex = &self.exprs[e.0 as usize];
        let (module, name) = match &ex.kind {
            ExprKind::Name(n) => (None, n.clone()),
            ExprKind::Field(base, n) => match &self.exprs[base.0 as usize].kind {
                ExprKind::Name(m) if !is_upper(&m.text) => (Some(m.clone()), n.clone()),
                _ => return None,
            },
            _ => return None,
        };
        is_upper(&name.text).then_some(TypeExpr {
            module,
            name,
            args,
            span: ex.span,
            func: None,
        })
    }

    fn postfix(&mut self, nr: bool) -> PResult<ExprId> {
        let mut e = self.primary(nr)?;
        loop {
            let t = self.tok();
            if t.nl_before {
                break;
            }
            match t.tok {
                Tok::Dot => {
                    self.bump();
                    let f = self.ident("a field name")?;
                    let span = self.span_of(e).to(f.span);
                    e = self.push(ExprKind::Field(e, f), span)?;
                }
                Tok::LParen => {
                    e = self.call(e, Vec::new())?;
                }
                Tok::Question => {
                    let q = self.bump();
                    let span = self.span_of(e).to(q.span);
                    e = self.push(ExprKind::Try(e), span)?;
                }
                Tok::LBracket => {
                    self.bump();
                    let index = self.expr(false)?;
                    let close = self.expect(Tok::RBracket, "`]`")?;
                    let span = self.span_of(e).to(close.span);
                    e = self.push(ExprKind::Index(e, index), span)?;
                }
                Tok::LBrace if !nr => {
                    let Some(ty) = self.record_type_of(e, Vec::new()) else {
                        break;
                    };
                    e = self.record_lit(ty)?;
                }
                Tok::Lt => {
                    let saved = self.pos;
                    let Some(targs) = self.try_type_args() else {
                        break;
                    };
                    let next = self.tok();
                    if next.tok == Tok::LParen && !next.nl_before {
                        e = self.call(e, targs)?;
                    } else if next.tok == Tok::LBrace && !next.nl_before && !nr {
                        match self.record_type_of(e, targs) {
                            Some(ty) => e = self.record_lit(ty)?,
                            None => {
                                self.pos = saved;
                                break;
                            }
                        }
                    } else {
                        self.pos = saved;
                        break;
                    }
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn call(&mut self, callee: ExprId, targs: Vec<TypeExpr>) -> PResult<ExprId> {
        self.expect(Tok::LParen, "`(`")?;
        let mut args = Vec::new();
        let mut inout_args = Vec::new();
        while !self.at(Tok::RParen) {
            self.room_for(args.len())?;
            if self.at(Tok::Ident)
                && self.src(self.tok()) == "inout"
                && self
                    .toks
                    .get(self.pos + 1)
                    .is_some_and(|t| t.tok == Tok::Ident && !t.nl_before)
            {
                self.bump();
                inout_args.push(args.len() as u16);
            }
            args.push(self.expr(false)?);
            if !self.eat(Tok::Comma) {
                break;
            }
        }
        let close = self.expect(Tok::RParen, "`,` or `)`")?;
        let span = self.span_of(callee).to(close.span);
        self.push(
            ExprKind::Call {
                callee,
                targs: targs.into_boxed_slice(),
                args,
                inout_args: inout_args.into_boxed_slice(),
            },
            span,
        )
    }

    fn record_lit(&mut self, ty: TypeExpr) -> PResult<ExprId> {
        self.expect(Tok::LBrace, "`{`")?;
        // `..base` first: copy `base`, then change the written fields.
        let base = if self.at(Tok::Dot) {
            self.bump();
            self.expect(Tok::Dot, "`..` and a record to copy")?;
            let b = self.expr(false)?;
            self.list_sep(Tok::RBrace, "`,`, a newline, or `}`")?;
            Some(b)
        } else {
            None
        };
        let mut fields = Vec::new();
        while !self.at(Tok::RBrace) {
            let n = self.ident("a field name")?;
            self.expect(Tok::Colon, "`:` and a value")?;
            self.room_for(fields.len())?;
            fields.push((n, self.expr(false)?));
            self.list_sep(Tok::RBrace, "`,`, a newline, or `}`")?;
        }
        let close = self.bump();
        let span = ty.span.to(close.span);
        self.push(
            ExprKind::Record {
                ty: Box::new(ty),
                base,
                fields,
            },
            span,
        )
    }

    /// `if c { a } else { b }`. `else` is required; `else if` continues the chain. Each
    /// branch is a value block (`value_block`).
    fn if_expr(&mut self) -> PResult<ExprId> {
        let kw = self.bump();
        let cond = self.expr(true)?;
        if !self.at(Tok::LBrace) {
            return Err(self.unexpected("`{` and a value"));
        }
        let then = self.value_block()?;
        if !self.eat(Tok::Kw(Kw::Else)) {
            return Err(self
                .unexpected("`else`")
                .note("an `if` used as a value needs an `else` branch"));
        }
        let els = if self.at(Tok::Kw(Kw::If)) {
            self.nested(|p| p.if_expr())?
        } else if self.at(Tok::LBrace) {
            self.value_block()?
        } else {
            return Err(self.unexpected("`{` and a value"));
        };
        let end = self.span_of(els);
        self.push(ExprKind::If(cond, then, els), kw.span.to(end))
    }

    /// A branch of an `if` value or an arm of a `match` value written in braces: its
    /// statements, then its value, the expression on its last line. A block that holds
    /// only its value is that expression. When the last line is an `if` with an `else`
    /// or a `match`, that is the value, with each branch or arm a value block too.
    /// A block that ends in another statement has no value (`ExprKind::Block`).
    fn value_block(&mut self) -> PResult<ExprId> {
        let first = self.exprs.len();
        let b = self.block()?;
        self.block_value(b, first)
    }

    /// The value block of `b`, a block whose expressions were pushed from `first` on.
    fn block_value(&mut self, mut b: Block, first: usize) -> PResult<ExprId> {
        let value = match b.stmts.pop() {
            Some(Stmt::Expr { expr, .. }) => Some(expr),
            Some(Stmt::If {
                cond,
                then,
                els: Some(els),
                span,
            }) => Some(self.if_value(cond, then, *els, span, first)?),
            Some(Stmt::Match {
                scrut, arms, span, ..
            }) => {
                let mut values = Vec::with_capacity(arms.len());
                for arm in arms {
                    values.push((arm.pat, self.block_value(arm.body, first)?));
                }
                Some(self.push(ExprKind::Match(scrut, values), span)?)
            }
            Some(Stmt::Select { select, span }) => {
                let mut arms = Vec::with_capacity(select.arms.len());
                for arm in select.arms {
                    arms.push(SelectArm {
                        on: arm.on,
                        bind: arm.bind,
                        body: self.block_value(arm.body, first)?,
                        span: arm.span,
                    });
                }
                let select = Select {
                    kw: select.kw,
                    arms,
                    close: select.close,
                };
                Some(self.push(ExprKind::Select(Box::new(select)), span)?)
            }
            Some(other) => {
                b.stmts.push(other);
                None
            }
            None => None,
        };
        if let (true, Some(v)) = (b.stmts.is_empty(), value) {
            return Ok(v);
        }
        let tallest = self.heights[first..].iter().copied().max().unwrap_or(0);
        let span = b.span;
        self.push_with_height(ExprKind::Block(Box::new(b), value), span, tallest)
    }

    /// The `if` value of an `if` statement with an `else`, the last line of a value
    /// block.
    fn if_value(
        &mut self,
        cond: ExprId,
        then: Block,
        els: Else,
        span: Span,
        first: usize,
    ) -> PResult<ExprId> {
        let then = self.block_value(then, first)?;
        let els = match els {
            Else::Block(b) => self.block_value(b, first)?,
            Else::If(Stmt::If {
                cond,
                then,
                els: Some(els),
                span,
            }) => self.if_value(cond, then, *els, span, first)?,
            Else::If(s) => {
                // An `else if` without an `else`: a branch with no value.
                let span = s.span();
                let b = Block {
                    stmts: vec![s],
                    span,
                };
                self.block_value(b, first)?
            }
        };
        self.push(ExprKind::If(cond, then, els), span)
    }

    /// `match x { p => value ... }`, where each arm's value is one expression or a value
    /// block.
    fn match_expr(&mut self) -> PResult<ExprId> {
        let kw = self.bump();
        let scrut = self.expr(true)?;
        self.expect(Tok::LBrace, "`{` to start the match arms")?;
        let mut arms = Vec::new();
        while !self.at(Tok::RBrace) {
            if self.at(Tok::Eof) {
                return Err(self.unexpected("`}`"));
            }
            self.room_for(arms.len())?;
            let pat = self.pattern()?;
            self.expect(Tok::FatArrow, "`=>`")?;
            let value = if self.at(Tok::LBrace) {
                self.value_block()?
            } else {
                self.expr(false)?
            };
            arms.push((pat, value));
            self.eat(Tok::Comma);
        }
        let close = self.bump();
        self.push(ExprKind::Match(scrut, arms), kw.span.to(close.span))
    }

    /// `select { arm => body ... }` (plan 095), from its keyword: each arm's head, then
    /// its body, which `body` reads: a block or one statement for a statement, a value
    /// or a value block for a `select` used as a value. An arm's head is a call
    /// (`receive<T>(c)`, `send<T>(c, v)`, or `wait<T>(t)`, which the checker checks),
    /// `after` and a number of milliseconds, or `otherwise`, each with an optional
    /// `as name`. `after`, `otherwise`, and `as` are words only here, as the first word
    /// of a head (`after`, `otherwise`) or after it (`as`): anywhere else they are names.
    fn select<B>(&mut self, mut body: impl FnMut(&mut Self) -> PResult<B>) -> PResult<Select<B>> {
        let kw = self.bump().span;
        self.expect(Tok::LBrace, "`{` to start the arms of the `select`")?;
        let mut arms = Vec::new();
        while !self.at(Tok::RBrace) {
            if self.at(Tok::Eof) {
                return Err(self.unexpected("`}`"));
            }
            self.room_for(arms.len())?;
            let head = self.tok();
            let word = match head.tok {
                Tok::Ident => self.src(head),
                _ => "",
            };
            // `otherwise` and then `=>`, or `as`, which the checker refuses there.
            let after_word = self.toks.get(self.pos + 1).copied();
            let alone = after_word.is_some_and(|t| match t.tok {
                Tok::FatArrow => true,
                Tok::Ident => self.src(t) == "as",
                _ => false,
            });
            let (on, end) = if word == "otherwise" && alone {
                self.bump();
                (SelectOn::Otherwise, head.span)
            // `after` as the first word of a head is the time arm, whatever its
            // expression starts with: `after (limit)`, `after (a + b) * 2`, and
            // `after as`, the time in a name `as`. No arm is a call of a function named
            // `after`: an arm's call is one of three functions.
            } else if word == "after" && self.peek_at(1) != Tok::FatArrow {
                self.time_arms.push(head.span.start);
                self.bump();
                let ms = self.expr(false)?;
                (SelectOn::After(ms), self.span_of(ms))
            } else {
                let call = self.expr(false)?;
                if !matches!(self.exprs[call.0 as usize].kind, ExprKind::Call { .. }) {
                    return Err(select_arm_error(self.span_of(call)));
                }
                (SelectOn::Call(call), self.span_of(call))
            };
            let next = self.tok();
            let bind = if next.tok == Tok::Ident && self.src(next) == "as" && !next.nl_before {
                self.bump();
                Some(self.ident("a name for the arm's result")?)
            } else {
                None
            };
            self.expect(Tok::FatArrow, "`=>`")?;
            let body = body(self)?;
            arms.push(SelectArm {
                on,
                bind,
                body,
                span: head.span.to(end),
            });
            self.eat(Tok::Comma);
        }
        let close = self.bump().span;
        Ok(Select { kw, arms, close })
    }

    /// `select { ... }` used as a value, where each arm's body is one expression or a
    /// value block.
    fn select_expr(&mut self) -> PResult<ExprId> {
        let start = self.tok().span;
        let select = self.select(|p| match p.at(Tok::LBrace) {
            true => p.value_block(),
            false => p.expr(false),
        })?;
        let span = start.to(select.close);
        self.push(ExprKind::Select(Box::new(select)), span)
    }

    /// The value of an integer literal token.
    fn int_value(&self, t: Token) -> PResult<u64> {
        let digits: String = self.src(t).chars().filter(|c| *c != '_').collect();
        digits
            .parse::<u64>()
            .map_err(|_| Diag::error("SYN004", "integer literal is too large", t.span))
    }

    fn primary(&mut self, _nr: bool) -> PResult<ExprId> {
        let t = self.tok();
        let kind = match t.tok {
            Tok::Kw(Kw::Fn) => return self.lambda(),
            Tok::Kw(Kw::If) => return self.nested(|p| p.if_expr()),
            Tok::Kw(Kw::Match) => return self.nested(|p| p.match_expr()),
            Tok::Kw(Kw::Select) => return self.nested(|p| p.select_expr()),
            Tok::Int => ExprKind::Int(self.int_value(t)?),
            Tok::Float => {
                let digits: String = self.src(t).chars().filter(|c| *c != '_').collect();
                ExprKind::Float(digits.parse::<f64>().unwrap_or(0.0))
            }
            Tok::Text => ExprKind::Text(unescape(self.src(t), t.span)?),
            Tok::FText => {
                self.bump();
                let kind = self.parse_ftext(t.span)?;
                return self.push(kind, t.span);
            }
            Tok::Byte => ExprKind::Byte(byte_value(self.src(t), t.span)?),
            Tok::Bytes => ExprKind::Bytes(unescape_bytes(self.src(t), t.span)?.into()),
            Tok::Kw(Kw::True) => ExprKind::Bool(true),
            Tok::Kw(Kw::False) => ExprKind::Bool(false),
            Tok::LParen => {
                self.bump();
                if self.at(Tok::RParen) {
                    let close = self.bump();
                    return self.push(ExprKind::Unit, t.span.to(close.span));
                }
                let e = self.expr(false)?;
                let close = self.expect(Tok::RParen, "`)`")?.span;
                // The span covers the parentheses, so its text is still an expression.
                self.exprs[e.0 as usize].span = t.span.to(close);
                self.grouped[e.0 as usize] = true;
                return Ok(e);
            }
            Tok::LBracket => {
                self.bump();
                let mut items = Vec::new();
                while !self.at(Tok::RBracket) {
                    items.push(self.expr(false)?);
                    self.list_sep(Tok::RBracket, "`,`, a newline, or `]`")?;
                }
                let close = self.bump();
                return self.push(ExprKind::List(items), t.span.to(close.span));
            }
            Tok::Ident => ExprKind::Name(Ident {
                text: self.src(t).into(),
                span: t.span,
            }),
            _ => return Err(self.unexpected("an expression")),
        };
        self.bump();
        self.push(kind, t.span)
    }

    fn parse_ftext(&mut self, span: Span) -> PResult<ExprKind> {
        let raw = &self.text[span.start as usize..span.end as usize];
        let body_start = (span.start as usize) + 2;
        let body_end = if raw.len() >= 3 && raw.ends_with('"') {
            (span.end as usize) - 1
        } else {
            span.end as usize
        };
        if body_start >= body_end {
            return Ok(ExprKind::Text("".into()));
        }
        let bytes = self.text.as_bytes();
        let mut parts: Vec<FormatPart> = Vec::new();
        let mut lit = String::new();
        let mut has_expr = false;
        let mut i = body_start;
        while i < body_end {
            match bytes[i] {
                b'\\' => {
                    i += 1;
                    let esc = self.text[i..body_end].chars().next();
                    let ch = match esc {
                        Some('n') => '\n',
                        Some('t') => '\t',
                        Some('r') => '\r',
                        Some('0') => '\0',
                        Some('\\') => '\\',
                        Some('"') => '"',
                        other => {
                            let shown = other.map_or(String::new(), |c| c.to_string());
                            let end = i + other.map_or(0, char::len_utf8);
                            return Err(Diag::error(
                                "SYN005",
                                format!(
                                    "unknown escape `\\{shown}`; use \\n, \\t, \\r, \\0, \\\\, or \\\""
                                ),
                                Span::new(i.saturating_sub(1), end.min(body_end)),
                            ));
                        }
                    };
                    lit.push(ch);
                    i += esc.map_or(0, char::len_utf8);
                }
                b'{' if i + 1 < body_end && bytes[i + 1] == b'{' => {
                    lit.push('{');
                    i += 2;
                }
                b'}' if i + 1 < body_end && bytes[i + 1] == b'}' => {
                    lit.push('}');
                    i += 2;
                }
                b'}' => {
                    return Err(Diag::error(
                        "SYN001",
                        "unmatched `}` in formatted text literal; write `}}` for a literal `}`",
                        Span::new(i, i + 1),
                    ));
                }
                b'{' => {
                    if !lit.is_empty() {
                        parts.push(FormatPart::Literal(std::mem::take(&mut lit).into()));
                    }
                    let open = i;
                    let expr_start = i + 1;
                    #[derive(Clone, Copy)]
                    enum Scan {
                        Brace,
                        FStr,
                        Str(u8),
                    }
                    let mut stack = vec![Scan::Brace];
                    let mut j = expr_start;
                    let mut expr_end = None;
                    while j < body_end {
                        let Some(&mode) = stack.last() else {
                            break;
                        };
                        let c = bytes[j];
                        match mode {
                            Scan::Brace => match c {
                                b'"' => {
                                    stack.push(Scan::Str(b'"'));
                                    j += 1;
                                }
                                b'b' if j + 1 < body_end
                                    && matches!(bytes[j + 1], b'"' | b'\'')
                                    && (j == expr_start
                                        || !(bytes[j - 1].is_ascii_alphanumeric()
                                            || bytes[j - 1] == b'_')) =>
                                {
                                    stack.push(Scan::Str(bytes[j + 1]));
                                    j += 2;
                                }
                                b'f' if j + 1 < body_end
                                    && bytes[j + 1] == b'"'
                                    && (j == expr_start
                                        || !(bytes[j - 1].is_ascii_alphanumeric()
                                            || bytes[j - 1] == b'_')) =>
                                {
                                    stack.push(Scan::FStr);
                                    j += 2;
                                }
                                b'{' => {
                                    stack.push(Scan::Brace);
                                    j += 1;
                                }
                                b'}' => {
                                    stack.pop();
                                    if stack.is_empty() {
                                        expr_end = Some(j);
                                        break;
                                    }
                                    j += 1;
                                }
                                _ => j += 1,
                            },
                            Scan::FStr => match c {
                                b'\\' => j += 2,
                                b'"' => {
                                    stack.pop();
                                    j += 1;
                                }
                                b'{' if j + 1 < body_end && bytes[j + 1] == b'{' => j += 2,
                                b'}' if j + 1 < body_end && bytes[j + 1] == b'}' => j += 2,
                                b'{' => {
                                    stack.push(Scan::Brace);
                                    j += 1;
                                }
                                _ => j += 1,
                            },
                            Scan::Str(q) => match c {
                                b'\\' => j += 2,
                                x if x == q => {
                                    stack.pop();
                                    j += 1;
                                }
                                _ => j += 1,
                            },
                        }
                    }
                    let Some(end) = expr_end else {
                        return Err(Diag::error(
                            "SYN002",
                            "unterminated `{` in formatted text literal",
                            Span::new(open, body_end),
                        ));
                    };
                    let inner = &self.text[expr_start..end];
                    if inner.trim().is_empty() {
                        return Err(Diag::error(
                            "SYN001",
                            "empty interpolation `{}` in formatted text literal",
                            Span::new(open, end + 1),
                        ));
                    }
                    let (mut sub_toks, sub_diags) = lex(inner);
                    let shift = expr_start as u32;
                    if let Some(mut d) = sub_diags.into_iter().next() {
                        d.span.start += shift;
                        d.span.end += shift;
                        return Err(d);
                    }
                    for tok in &mut sub_toks {
                        tok.span.start += shift;
                        tok.span.end += shift;
                    }
                    let saved_pos = self.pos;
                    std::mem::swap(&mut self.toks, &mut sub_toks);
                    self.pos = 0;
                    let parsed = self.nested(|p| {
                        let e = p.expr(false)?;
                        if !p.at(Tok::Eof) {
                            return Err(p.unexpected("`}`"));
                        }
                        Ok(e)
                    });
                    std::mem::swap(&mut self.toks, &mut sub_toks);
                    self.pos = saved_pos;
                    let sub_expr = parsed?;
                    parts.push(FormatPart::Expr(sub_expr));
                    has_expr = true;
                    i = end + 1;
                }
                _ => {
                    let ch = self.text[i..body_end].chars().next().expect("inside slice");
                    lit.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        if !has_expr {
            return Ok(ExprKind::Text(lit.into()));
        }
        if !lit.is_empty() {
            parts.push(FormatPart::Literal(lit.into()));
        }
        Ok(ExprKind::Format(parts.into_boxed_slice()))
    }
}

/// `SEL001` for an arm of a `select` at `span` that is none of the forms an arm has. The
/// parser reports an arm that is no call, and the checker a call of another function.
pub fn select_arm_error(span: Span) -> Diag {
    Diag::error(
        "SEL001",
        "an arm of `select` is `receive<T>(channel)`, `send<T>(channel, value)`, `wait<T>(task)`, `net_accept(listener)`, `net_read(conn, max)`, `udp_recv(socket, max)`, `after MS`, or `otherwise`",
        span,
    )
}

/// The bytes of a byte literal (`b'%'`) or a bytes literal (`b"\r\n"`), `raw` with its
/// `b` and quotes: each character as its UTF-8 bytes, and the escapes of text, `\'`,
/// and `\xNN`, one byte of two hex digits.
fn unescape_bytes(raw: &str, span: Span) -> PResult<Vec<u8>> {
    // `b`, the quote, the bytes, and the same quote, which an unterminated literal (an
    // error of the lexer already) lacks.
    let quote = if raw.as_bytes().get(1) == Some(&b'"') {
        '"'
    } else {
        '\''
    };
    let body = raw.get(2..).unwrap_or("");
    let inner = body.strip_suffix(quote).unwrap_or(body);
    let mut out = Vec::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buf = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        out.push(match chars.next() {
            Some('n') => b'\n',
            Some('t') => b'\t',
            Some('r') => b'\r',
            Some('0') => 0,
            Some('\\') => b'\\',
            Some('"') => b'"',
            Some('\'') => b'\'',
            Some('x') => {
                let digits: String = chars.by_ref().take(2).collect();
                match u8::from_str_radix(&digits, 16) {
                    Ok(b) if digits.len() == 2 => b,
                    _ => {
                        return Err(Diag::error(
                            "SYN005",
                            format!("`\\x{digits}` is not a byte; write `\\x` and two hex digits, such as `\\x0d` or `\\xFF`"),
                            span,
                        ));
                    }
                }
            }
            other => {
                let shown = other.map_or(String::new(), |c| c.to_string());
                return Err(Diag::error(
                    "SYN005",
                    format!(
                        "unknown escape `\\{shown}`; use \\n, \\t, \\r, \\0, \\\\, \\\", \\', or \\x and two hex digits"
                    ),
                    span,
                ));
            }
        });
    }
    Ok(out)
}

/// The value of a byte literal: one ASCII character or one escape.
fn byte_value(raw: &str, span: Span) -> PResult<u8> {
    match unescape_bytes(raw, span)?.as_slice() {
        [b] => Ok(*b),
        _ => Err(Diag::error(
            "SYN005",
            format!(
                "`{raw}` is not one byte; a byte literal holds one ASCII character or one escape, such as `b'%'` or `b'\\xff'`; write more bytes as `b\"...\"`"
            ),
            span,
        )),
    }
}

fn unescape(raw: &str, span: Span) -> PResult<Box<str>> {
    let inner = raw.strip_prefix('"').unwrap_or(raw);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next() {
            Some('n') => '\n',
            Some('t') => '\t',
            Some('r') => '\r',
            Some('0') => '\0',
            Some('\\') => '\\',
            Some('"') => '"',
            other => {
                let shown = other.map_or(String::new(), |c| c.to_string());
                return Err(Diag::error(
                    "SYN005",
                    format!("unknown escape `\\{shown}`; use \\n, \\t, \\r, \\0, \\\\, or \\\""),
                    span,
                ));
            }
        });
    }
    Ok(out.into())
}

#[cfg(test)]
mod tests {
    use super::split_file;

    #[test]
    fn empty_lines_end_a_doc_comment_and_move_no_definition() {
        let text =
            "module m\n\n\n/// Far.\n\n/// Near.\nfunction f() -> Unit {}\n\n\nlaw l() {\n\n}\n\n";
        let split = split_file(text);
        let defs: Vec<&str> = split.defs.iter().map(|d| &text[d.clone()]).collect();
        assert_eq!(&text[split.preamble], "module m\n\n\n/// Far.\n\n");
        assert_eq!(
            defs,
            [
                "/// Near.\nfunction f() -> Unit {}\n\n\n",
                "law l() {\n\n}\n\n"
            ]
        );
        assert_eq!(split_file("\n\n").preamble, 0..2);
        assert!(split_file("").defs.is_empty());
    }
}
