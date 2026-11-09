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
