//! Syntax tree for one top-level definition. Expressions live in a flat array per
//! function and refer to each other by `ExprId`.

use crate::span::Span;

#[derive(Clone, Debug, PartialEq)]
pub struct Ident {
    pub text: Box<str>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeExpr {
    pub module: Option<Ident>,
    pub name: Ident,
    pub args: Vec<TypeExpr>,
    pub span: Span,
    /// A function type, `fn(I64) -> Bool effects { io }`. `name` is then `fn`.
    pub func: Option<Box<FnTypeExpr>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FnTypeExpr {
    pub params: Vec<TypeExpr>,
    pub ret: TypeExpr,
    pub effects: Vec<Ident>,
}

/// `fn(x: I64) -> Bool { return x > 0 }`: a function value.
#[derive(Clone, Debug, PartialEq)]
pub struct Lambda {
    pub params: Vec<(Ident, TypeExpr)>,
    pub ret: TypeExpr,
    pub effects: Vec<Ident>,
    pub body: Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

/// What other definitions need to know about a definition before its signature resolves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shape {
    /// A type with this many type parameters.
    Type(usize),
    Function,
    /// A law: a property that the checker tests with generated inputs. It cannot be
    /// called.
    Law,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Def {
    pub name: Ident,
    pub kind: DefKind,
    /// Whether this type definition is a `linear` resource that must be consumed exactly once.
    pub linear: bool,
    /// Hash of the signature tokens. A type definition is all signature.
    pub iface_hash: u64,
    /// Hash of the body tokens. Zero for types and extern functions.
    pub body_hash: u64,
}

/// Module execution profile: `app` (default) or `system` (no GC/runtime-managed heap,
/// explicit C layout, freestanding AOT target).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Profile {
    #[default]
    App,
    System,
}

/// Inclusive bounds on a nominal integer type. Construction returns Option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntRange {
    pub lo: i64,
    pub hi: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DefKind {
    Nominal {
        inner: TypeExpr,
        range: Option<IntRange>,
    },
    Record {
        repr_c: bool,
        params: Vec<Ident>,
        fields: Vec<(Ident, TypeExpr)>,
    },
    Union {
        params: Vec<Ident>,
        variants: Vec<(Ident, Vec<TypeExpr>)>,
    },
    Function(Box<FnDef>),
    /// `law name(params) requires ... { body }`. The body returns `Bool`; `ret` is `Bool`
    /// and there are no type parameters, effects, `ensures`, or examples. Each `requires`
    /// picks the inputs the law is tested on.
    Law(Box<FnDef>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ExternC {
    pub lib: Box<str>,
    pub symbol: Box<str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Handler {
    pub operation_module: Option<Ident>,
    pub operation: Ident,
    pub module: Option<Ident>,
    pub target: Ident,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FnDef {
    pub handlers: Vec<Handler>,
    pub is_extern: bool,
    pub extern_c: Option<ExternC>,
    pub tparams: Vec<Ident>,
    pub params: Vec<(Ident, TypeExpr)>,
    /// Parameter positions declared with `inout` (second-class exclusive mutable reference).
    pub inout_params: Vec<u16>,
    pub ret: TypeExpr,
    pub effects: Vec<Ident>,
    /// The parameters named with `..` in the `effects { ... }` clause.
    pub effect_spreads: Vec<Ident>,
    /// The closing `}` of the `effects { ... }` clause, if there is one.
    pub effects_close: Option<Span>,
    /// Where to insert an `effects` clause when there is none: the end of the return type.
    pub effects_insert: u32,
    pub requires: Vec<ExprId>,
    pub ensures: Vec<ExprId>,
    /// `example` conditions: `Bool` expressions that call the function. The checker runs
    /// them.
    pub examples: Vec<ExprId>,
    /// `replaced_by name`: this function is an old version of `name`.
    pub replaced_by: Option<Ident>,
    pub body: Option<Block>,
    pub exprs: Vec<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Let {
        name: Ident,
        ty: Option<Box<TypeExpr>>,
        value: ExprId,
        mutable: bool,
        span: Span,
    },
    Assign {
        target: Ident,
        value: ExprId,
        span: Span,
    },
    If {
        cond: ExprId,
        then: Block,
        els: Option<Box<Else>>,
        span: Span,
    },
    While {
        cond: ExprId,
        body: Block,
        span: Span,
    },
    /// `for item in items { ... }`: runs the body once per list element, in order.
    For {
        name: Ident,
        iter: ExprId,
        body: Block,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Match {
        scrut: ExprId,
        arms: Vec<Arm>,
        close: Span,
        span: Span,
    },
    Return {
        value: Option<ExprId>,
        span: Span,
    },
    Expr {
        expr: ExprId,
        span: Span,
    },
    /// `select { receive<T>(c) as v => { ... } ... }`: waits for the first of its arms
    /// that can go on and runs that arm's block (plan 095).
    Select {
        select: Select<Block>,
        span: Span,
    },
    /// `consume name`: discharges a `linear` resource binding inside its defining module.
    /// Zero runtime cost (compile-time linearity discharge only).
    Consume {
        name: Ident,
        span: Span,
    },
    /// `lemma [module.]name(args)`: introduces a proved `law`'s proven postcondition into
    /// the static prover at this point. Zero runtime cost (compile-time proof hint only).
    Lemma {
        module: Option<Ident>,
        name: Ident,
        args: Vec<ExprId>,
        span: Span,
    },
}

/// A `select`: its arms, each with a block in a statement and a value in a `select` used
/// as a value.
#[derive(Clone, Debug, PartialEq)]
pub struct Select<B> {
    /// The keyword: where a task is when it waits in the `select`.
    pub kw: Span,
    pub arms: Vec<SelectArm<B>>,
    /// The closing `}`.
    pub close: Span,
}

impl<B> Select<B> {
    /// The arms that are an operation, in written order: the calls of `receive`, `send`,
    /// and `wait`, each with its place among all the arms.
    pub fn calls(&self) -> impl Iterator<Item = (usize, ExprId)> + '_ {
        self.arms
            .iter()
            .enumerate()
            .filter_map(|(i, a)| match a.on {
                SelectOn::Call(call) => Some((i, call)),
                SelectOn::After(_) | SelectOn::Otherwise => None,
            })
    }

    /// The `after` or `otherwise` arm, with its place among the arms. The checker allows
    /// one at most.
    pub fn last(&self) -> Option<(usize, &SelectArm<B>)> {
        self.arms
            .iter()
            .enumerate()
            .find(|(_, a)| !matches!(a.on, SelectOn::Call(_)))
    }
}

/// One arm of a `select`: what it waits for, the name its result is bound to, and its
/// body, a block in a statement and a value in a `select` used as a value.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectArm<B> {
    pub on: SelectOn,
    /// `as name`: the `Option` a `receive` got, or the result of the task of a `wait`.
    pub bind: Option<Ident>,
    pub body: B,
    /// The arm's head, from its first token to the end of its call, its time, or
    /// `otherwise`.
    pub span: Span,
}

/// What an arm of a `select` waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectOn {
    /// `receive<T>(c)`, `send<T>(c, v)`, or `wait<T>(t)`: the call, an `ExprKind::Call`.
    Call(ExprId),
    /// `after ms`: taken when no other arm could go on in `ms` milliseconds.
    After(ExprId),
    /// `otherwise`: taken at once when no other arm can go on.
    Otherwise,
}

impl Stmt {
    pub fn span(&self) -> Span {
        match self {
            Stmt::Let { span, .. }
            | Stmt::Assign { span, .. }
            | Stmt::If { span, .. }
            | Stmt::While { span, .. }
            | Stmt::For { span, .. }
            | Stmt::Break { span }
            | Stmt::Continue { span }
            | Stmt::Match { span, .. }
            | Stmt::Return { span, .. }
            | Stmt::Expr { span, .. }
            | Stmt::Select { span, .. }
            | Stmt::Consume { span, .. }
            | Stmt::Lemma { span, .. } => *span,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Else {
    Block(Block),
    If(Stmt),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Arm {
    pub pat: Pattern,
    pub body: Block,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PatKind {
    Wild,
    /// A lower-case name: matches any value and binds it.
    Bind(Ident),
    /// An integer literal, written with an optional `-`.
    Int {
        value: u64,
        negative: bool,
    },
    Text(Box<str>),
    Bool(bool),
    /// `Some(p)`, `Kind.Empty`, `Kind.Named(a, _)`, or `other.Kind.Empty`. Each value of
    /// the case matches its own pattern.
    Ctor {
        path: Vec<Ident>,
        args: Vec<Pattern>,
    },
    /// `a | b`: matches when any alternative matches. Alternatives bind no names.
    Or(Vec<Pattern>),
}

impl Pattern {
    /// The names this pattern binds, in written order.
    pub fn binds(&self) -> Vec<&Ident> {
        let mut out = Vec::new();
        let mut todo = vec![self];
        while let Some(p) = todo.pop() {
            match &p.kind {
                PatKind::Bind(n) => out.push(n),
                PatKind::Ctor { args, .. } | PatKind::Or(args) => todo.extend(args.iter().rev()),
                _ => {}
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

/// One piece of an interpolated `f"..."` text literal.
#[derive(Clone, Debug, PartialEq)]
pub enum FormatPart {
    Literal(Box<str>),
    Expr(ExprId),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Int(u64),
    Float(f64),
    Text(Box<str>),
    /// `f"hi {name}"`: interpolated text built from literal pieces and expressions.
    Format(Box<[FormatPart]>),
    /// `b'%'`: a `U8`.
    Byte(u8),
    /// `b"\r\n"`: a `Bytes`.
    Bytes(Box<[u8]>),
    Bool(bool),
    Name(Ident),
    Field(ExprId, Ident),
    Call {
        callee: ExprId,
        targs: Box<[TypeExpr]>,
        args: Vec<ExprId>,
        /// Argument positions passed with `inout`.
        inout_args: Box<[u16]>,
    },
    /// `Item { id: i, name: n }`, or `Item { ..item, name: n }`: a copy of `base` with
    /// the written fields changed.
    Record {
        ty: Box<TypeExpr>,
        base: Option<ExprId>,
        fields: Vec<(Ident, ExprId)>,
    },
    /// `if c { a } else { b }`: one of two values.
    If(ExprId, ExprId, ExprId),
    /// `match x { p => value ... }`: the value of the first arm whose pattern matches.
    Match(ExprId, Vec<(Pattern, ExprId)>),
    /// `{ statements; value }`: an arm of a `match` value or a branch of an `if` value
    /// with statements before its value. The value is `None` when the block ends in a
    /// statement: the block then gives `()`, or never ends when that statement returns.
    Block(Box<Block>, Option<ExprId>),
    Unary(UnOp, ExprId),
    Binary(BinOp, ExprId, ExprId),
    /// `[a, b, c]`. The element type comes from the context or the first element.
    List(Vec<ExprId>),
    /// `items[i]`.
    Index(ExprId, ExprId),
    Lambda(Box<Lambda>),
    /// `()`: the one value of type `Unit`.
    Unit,
    /// `x?`: the value inside an `Ok` or `Some`; an `Err` or `None` returns from the
    /// function.
    Try(ExprId),
    /// `spawn f(args)`: a task that runs the call, which is an `ExprKind::Call`.
    Spawn(ExprId),
    /// `select { ... }` used as a value: the value of the arm it takes (`Stmt::Select`).
    Select(Box<Select<ExprId>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    /// `~x`: every bit of an integer flipped.
    BitNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    /// `&`, `|`, and `^` on two integers of one type.
    BitAnd,
    BitOr,
    BitXor,
    /// `<<` and `>>`: an integer of any type shifted by an `I64` count.
    Shl,
    Shr,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Or => "||",
            BinOp::And => "&&",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }

    /// `&`, `|`, `^`, `<<`, and `>>`.
    pub fn is_bit(self) -> bool {
        matches!(
            self,
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr
        )
    }

    /// `+`, `-`, `*`, `/`, and `%`.
    pub fn is_arith(self) -> bool {
        matches!(
            self,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
        )
    }
}

/// Type and variant names start with an uppercase letter. Values and modules do not.
pub fn is_upper(s: &str) -> bool {
    s.as_bytes().first().is_some_and(|b| b.is_ascii_uppercase())
}

pub fn is_upper_camel(s: &str) -> bool {
    is_upper(s) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub fn is_lower_snake(s: &str) -> bool {
    s.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_lowercase() || *b == b'_')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
