use crate::span::Span;

/// One text replacement. Spans are relative to the definition chunk, or to the file
/// preamble (`module` and `import` lines) when `preamble` is true.
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub span: Span,
    pub text: String,
    pub preamble: bool,
}

impl Edit {
    pub fn def(span: Span, text: impl Into<String>) -> Edit {
        Edit {
            span,
            text: text.into(),
            preamble: false,
        }
    }

    pub fn preamble(span: Span, text: impl Into<String>) -> Edit {
        Edit {
            span,
            text: text.into(),
            preamble: true,
        }
    }
}

/// A fix that an agent can apply as is. `kind` is stable and machine-readable.
#[derive(Clone, Debug, PartialEq)]
pub struct Repair {
    pub kind: &'static str,
    pub title: String,
    pub edits: Vec<Edit>,
}

impl Repair {
    pub fn new(kind: &'static str, title: impl Into<String>, edits: Vec<Edit>) -> Repair {
        Repair {
            kind,
            title: title.into(),
            edits,
        }
    }
}

/// Whether a diagnostic code names a lint. Lints point at code that works but should
/// change; they never block a commit or a run.
pub fn is_lint(code: &str) -> bool {
    code.starts_with("LNT")
}

/// Whether a diagnostic code reports an example that is false or that stopped. These do
/// not block a commit or a run, but `rift check` fails on them.
pub fn is_example(code: &str) -> bool {
    matches!(code, "EXA001" | "EXA002")
}

/// Whether a diagnostic code reports a law that is false, that stopped, or whose
/// `requires` rejected almost every input. Like examples, these do not block a commit or
/// a run, but `rift check` fails on them.
pub fn is_law(code: &str) -> bool {
    matches!(code, "LAW001" | "LAW002" | "LAW006")
}

/// Whether a diagnostic code reports a site (`crate::stops`): `STP001`, a site that is
/// not proved, where the check or the module asks for proof, and `STP002`, a site that
/// stops every run that reaches it. Like examples and laws, these do not block a commit
/// or a run, because they change nothing a run does, but `rift check` fails on them.
pub fn is_stop(code: &str) -> bool {
    matches!(code, "STP001" | "STP002")
}

/// Whether a diagnostic code names an error: not a lint, an example result, a law
/// result, or a site.
pub fn is_error(code: &str) -> bool {
    !is_lint(code) && !is_example(code) && !is_law(code) && !is_stop(code)
}

/// The severity of a diagnostic code: `error`, `lint`, `example`, `law`, or `stop`.
pub fn severity(code: &str) -> &'static str {
    if is_lint(code) {
        "lint"
    } else if is_example(code) {
        "example"
    } else if is_law(code) {
        "law"
    } else if is_stop(code) {
        "stop"
    } else {
        "error"
    }
}

/// A compiler error or lint. `code` is stable across versions; the message can change.
#[derive(Clone, Debug, PartialEq)]
pub struct Diag {
    pub code: &'static str,
    pub message: String,
    pub span: Span,
    pub notes: Vec<String>,
    pub repairs: Vec<Repair>,
}

impl Diag {
    pub fn error(code: &'static str, message: impl Into<String>, span: Span) -> Diag {
        Diag {
            code,
            message: message.into(),
            span,
            notes: Vec::new(),
            repairs: Vec::new(),
        }
    }

    pub fn note(mut self, note: impl Into<String>) -> Diag {
        self.notes.push(note.into());
        self
    }

    pub fn repair(mut self, repair: Repair) -> Diag {
        self.repairs.push(repair);
        self
    }
}
