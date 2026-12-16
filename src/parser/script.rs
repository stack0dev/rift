//! A standalone script has a module and a main function only in the syntax tree.
//! Parse the original bytes so diagnostics, stops and traces share source positions.
use super::*;

fn first_word(line: &str) -> &str {
    line.trim_start()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or_default()
}

/// Leave ordinary modules and missing-module errors on definitions to the file parser.
pub(crate) fn is_script(text: &str) -> bool {
    let first = text
        .lines()
        .map(str::trim_start)
        .find(|line| !line.is_empty() && !line.starts_with("//"));
    !matches!(
        first.map(first_word),
        Some("module" | "function" | "type" | "law" | "extern")
    )
}

fn implicit(name: &str) -> Ident {
    Ident {
        text: name.into(),
        span: Span::default(),
    }
}

pub(crate) struct ParsedScript {
    pub preamble_text: String,
    pub preamble: Preamble,
    pub preamble_diags: Vec<Diag>,
    pub body: String,
    pub main: ParsedDef,
}

pub(crate) fn parse(text: String) -> ParsedScript {
    // Imports occupy whole lines. Split only at a line boundary so columns stay local.
    let start = text
        .split_inclusive('\n')
        .take_while(|line| {
            let line = line.trim_start();
            line.is_empty() || line.starts_with("//") || first_word(line) == "import"
        })
        .map(str::len)
        .sum::<usize>();
    let mut body = text;
    let header = body[..start].to_owned();
    body.drain(..start);
    let mut pre = Preamble {
        module: Some(implicit("script")),
        ..Preamble::default()
    };
    let (tokens, mut diags) = lex(&header);
    let mut parser = P::new(&header, tokens);
    if diags.is_empty() {
        if let Err(d) = parser.imports(&mut pre) {
            diags.push(d);
        } else if !parser.at(Tok::Eof) {
            diags.push(parser.unexpected("a newline after a script import"));
        }
    }
    let (tokens, mut errors) = lex(&body);
    let mut parser = P::new(&body, tokens);
    let name = implicit("main");
    let def = if errors.is_empty() {
        match parser.statements_until(Tok::Eof) {
            Ok(stmts) => Some(Def {
                name: name.clone(),
                linear: false,
                iface_hash: 0,
                body_hash: hash_tokens(&body, &parser.toks),
                kind: DefKind::Function(Box::new(FnDef {
                    is_extern: false,
                    extern_c: None,
                    tparams: vec![],
                    params: vec![],
                    inout_params: vec![],
                    ret: TypeExpr {
                        module: None,
                        name: implicit("Unit"),
                        args: vec![],
                        span: Span::default(),
                        func: None,
                    },
                    effects: crate::check::EFFECT_NAMES
                        .into_iter()
                        .filter(|&name| name != "ffi")
                        .map(implicit)
                        .collect(),
                    effect_spreads: vec![],
                    effects_close: None,
                    effects_insert: 0,
                    handlers: vec![],
                    requires: vec![],
                    ensures: vec![],
                    examples: vec![],
                    replaced_by: None,
                    body: Some(Block {
                        stmts,
                        span: Span::new(0, body.len()),
                    }),
                    exprs: parser.exprs,
                })),
            }),
            Err(d) => {
                errors.push(d);
                None
            }
        }
    } else {
        None
    };
    let parsed = ParsedDef {
        def,
        name: Some(name),
        shape: Some(Shape::Function),
        diags: errors,
    };
    ParsedScript {
        preamble_text: header,
        preamble: pre,
        preamble_diags: diags,
        body,
        main: parsed,
    }
}
