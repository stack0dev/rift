//! Exhaustiveness and redundancy of `match` arms.
//!
//! This is the usefulness algorithm from Maranget, "Warnings for pattern matching"
//! (2007). A pattern row is useful when some value matches it and no earlier row. An
//! arm whose pattern is not useful can never run; a `match` is exhaustive when a
//! wildcard after the last arm is not useful. Witnesses are the values that make the
//! wildcard useful: the cases the `match` misses.

use std::collections::HashMap;

use crate::check::Ty;

/// A pattern reduced to what matters for coverage.
#[derive(Clone, Debug, PartialEq)]
pub enum Pat {
    /// `_`, a binding, or a pattern with an error.
    Any,
    /// Case `n` of the type's cases, with one pattern per value.
    Ctor(usize, Vec<Pat>),
    /// An integer or text literal. Their types have too many values to list.
    Lit(Lit),
    /// Alternatives: matches what any of them matches.
    Or(Vec<Pat>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Lit {
    Int(i64),
    Text(TextLit),
}

/// A text literal with its hash, so two different texts almost always compare in
/// constant time, however long they are.
#[derive(Clone, Debug)]
pub struct TextLit {
    hash: u64,
    text: Box<str>,
}

impl TextLit {
    pub fn new(text: &str) -> TextLit {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        TextLit {
            hash: h.finish(),
            text: text.into(),
        }
    }
}

impl From<&str> for TextLit {
    fn from(text: &str) -> TextLit {
        TextLit::new(text)
    }
}

impl PartialEq for TextLit {
    fn eq(&self, other: &TextLit) -> bool {
        self.hash == other.hash && self.text == other.text
    }
}

/// One case of a type: its name as a pattern writes it, and the types of its values.
#[derive(Clone, Debug)]
pub struct Case {
    pub name: String,
    pub fields: Vec<Ty>,
}

/// A value the arms miss, as pattern text: a case name with values, or `_`.
#[derive(Clone, Debug, PartialEq)]
pub enum Witness {
    Any,
    Ctor(String, Vec<Witness>),
}

impl Witness {
    pub fn text(&self) -> String {
        match self {
            Witness::Any => "_".into(),
            Witness::Ctor(name, args) if args.is_empty() => name.clone(),
            Witness::Ctor(name, args) => {
                let parts: Vec<String> = args.iter().map(Witness::text).collect();
                format!("{name}({})", parts.join(", "))
            }
        }
    }
}

/// The search ran out of steps. Coverage is exponential in the worst case.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TooComplex {
    /// One `match` passed its own limits.
    Match,
    /// The matches of one definition passed their shared limits.
    Definition,
}

/// How much work one question, `useful` or `missing`, may do, counted in pattern cells
/// visited. Each step copies the rows it narrows, so steps alone do not bound the time.
const STEP_LIMIT: u64 = 2_000_000;

/// How much work all the questions about one `match` may do together.
const TOTAL_LIMIT: u64 = 20_000_000;

/// How many pattern comparisons one `match` may make when dropping rows that cannot
/// overlap an arm: under half a second. A 6,000-arm dispatch on nested literals takes
/// about a third of it.
const COMPARE_LIMIT: u64 = 200_000_000;

/// How much work all the matches of one definition may do together: twice what one
/// `match` may do, so one `match` can still use a full budget.
const DEF_TOTAL_LIMIT: u64 = 2 * TOTAL_LIMIT;
const DEF_COMPARE_LIMIT: u64 = 2 * COMPARE_LIMIT;

/// The work all the matches of one definition have done so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DefBudget {
    total: u64,
    compares: u64,
}

impl DefBudget {
    /// Whether the definition has used up its work.
    pub fn spent(&self) -> bool {
        self.total > DEF_TOTAL_LIMIT || self.compares > DEF_COMPARE_LIMIT
    }

    /// The pattern cells the matches visited, as `STEP_LIMIT` and `TOTAL_LIMIT` count
    /// them. The tests of the checker's speed read it.
    #[doc(hidden)]
    pub fn cells(&self) -> u64 {
        self.total
    }

    /// The pattern comparisons the matches made, as `COMPARE_LIMIT` counts them.
    #[doc(hidden)]
    pub fn compares(&self) -> u64 {
        self.compares
    }
}

pub struct Coverage<'u> {
    /// The cases of a type, or `None` for a type whose values cannot be listed: an
    /// integer, `Text`, or a type with an error.
    cases_of: &'u mut dyn FnMut(&Ty) -> Option<Vec<Case>>,
    cache: HashMap<Ty, Option<Vec<Case>>>,
    steps: u64,
    total: u64,
    compares: u64,
    /// The work of the whole definition, when the caller tracks it.
    def: Option<&'u mut DefBudget>,
    /// How many missing values `missing` collects.
    limit: usize,
}

impl<'u> Coverage<'u> {
    pub fn new(cases_of: &'u mut dyn FnMut(&Ty) -> Option<Vec<Case>>) -> Coverage<'u> {
        Coverage {
            cases_of,
            cache: HashMap::new(),
            steps: 0,
            total: 0,
            compares: 0,
            def: None,
            limit: 1,
        }
    }

    /// A `Coverage` whose work also counts against `def`, which the matches of one
    /// definition share.
    pub fn with_budget(
        cases_of: &'u mut dyn FnMut(&Ty) -> Option<Vec<Case>>,
        def: &'u mut DefBudget,
    ) -> Coverage<'u> {
        let mut cov = Coverage::new(cases_of);
        cov.def = Some(def);
        cov
    }

    /// Charges `n` pattern comparisons to this `match` and to its definition.
    fn compare(&mut self, n: u64) -> Result<(), TooComplex> {
        self.compares += n;
        if self.compares > COMPARE_LIMIT {
            return Err(TooComplex::Match);
        }
        if let Some(def) = self.def.as_deref_mut() {
            def.compares += n;
            if def.compares > DEF_COMPARE_LIMIT {
                return Err(TooComplex::Definition);
            }
        }
        Ok(())
    }

    fn cases(&mut self, t: &Ty) -> Option<Vec<Case>> {
        if let Some(c) = self.cache.get(t) {
            return c.clone();
        }
        let c = (self.cases_of)(t);
        self.cache.insert(t.clone(), c.clone());
        c
    }

    /// Charges one step over `rows`, each `width` cells wide. Rows that a step copied
    /// cost their cells; the caller's own rows are only scanned, which costs far less,
    /// so a long list of literal arms stays cheap.
    fn step(&mut self, rows: usize, width: usize, copied: bool) -> Result<(), TooComplex> {
        let cost = if copied {
            (rows as u64 + 1) * (width as u64 + 1)
        } else {
            rows as u64 / 64 + 1
        };
        self.steps += cost;
        self.total += cost;
        if self.steps > STEP_LIMIT || self.total > TOTAL_LIMIT {
            return Err(TooComplex::Match);
        }
        if let Some(def) = self.def.as_deref_mut() {
            def.total += cost;
            if def.total > DEF_TOTAL_LIMIT {
                return Err(TooComplex::Definition);
            }
        }
        Ok(())
    }

    /// Whether a value matches `q` and none of `rows`. All rows have the types `tys`.
    pub fn useful(&mut self, rows: &[Vec<Pat>], q: &[Pat], tys: &[Ty]) -> Result<bool, TooComplex> {
        self.steps = 0;
        // A row that cannot match any value `q` matches does not affect the answer.
        // Dropping those first keeps a long dispatch, like many `Some("name")` arms,
        // from copying every earlier row for each arm.
        self.step(rows.len(), 0, false)?;
        let mut overlapping: Vec<Vec<Pat>> = Vec::new();
        for r in rows {
            let mut apart = false;
            for (a, b) in r.iter().zip(q) {
                if self.disjoint(a, b)? {
                    apart = true;
                    break;
                }
            }
            if !apart {
                overlapping.push(r.clone());
            }
        }
        self.useful_from(&overlapping, q, tys, true)
    }

    /// Whether no value matches both `a` and `b`. Each comparison counts against
    /// `COMPARE_LIMIT`, since alternatives multiply them.
    fn disjoint(&mut self, a: &Pat, b: &Pat) -> Result<bool, TooComplex> {
        self.compare(1)?;
        Ok(match (a, b) {
            (Pat::Or(alts), other) | (other, Pat::Or(alts)) => {
                for x in alts {
                    if !self.disjoint(x, other)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Pat::Ctor(c, xs), Pat::Ctor(d, ys)) => {
                if c != d {
                    return Ok(true);
                }
                for (x, y) in xs.iter().zip(ys) {
                    if self.disjoint(x, y)? {
                        return Ok(true);
                    }
                }
                false
            }
            (Pat::Lit(x), Pat::Lit(y)) => {
                // Texts with the same hash are compared in full; charge for their length.
                if let (Lit::Text(a), Lit::Text(b)) = (x, y)
                    && a.hash == b.hash
                {
                    self.compare(a.text.len().min(b.text.len()) as u64 / 64)?;
                }
                x != y
            }
            _ => false,
        })
    }

    fn useful_from(
        &mut self,
        rows: &[Vec<Pat>],
        q: &[Pat],
        tys: &[Ty],
        copied: bool,
    ) -> Result<bool, TooComplex> {
        self.step(rows.len(), q.len(), copied)?;
        let expanded = expand(rows);
        let rows = expanded.as_deref().unwrap_or(rows);
        let Some((head, rest)) = q.split_first() else {
            return Ok(rows.is_empty());
        };
        if let Pat::Or(alts) = head {
            // Useful when some alternative is.
            for alt in alts {
                let q: Vec<Pat> = std::iter::once(alt.clone())
                    .chain(rest.iter().cloned())
                    .collect();
                if self.useful_from(rows, &q, tys, true)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let (t, rest_tys) = tys.split_first().expect("a type for each column");
        match head {
            Pat::Or(_) => unreachable!("handled above"),
            Pat::Ctor(c, args) => {
                let fields = self.fields(t, *c, args.len());
                let rows = specialize(rows, *c, fields.len());
                let q: Vec<Pat> = args.iter().cloned().chain(rest.iter().cloned()).collect();
                self.useful_from(&rows, &q, &concat(&fields, rest_tys), true)
            }
            Pat::Lit(l) => {
                let rows = specialize_lit(rows, l);
                self.useful_from(&rows, rest, rest_tys, true)
            }
            Pat::Any => match self.complete(rows, t) {
                Some(cases) => {
                    for (c, case) in cases.iter().enumerate() {
                        let n = case.fields.len();
                        let rows = specialize(rows, c, n);
                        let q: Vec<Pat> = std::iter::repeat_n(Pat::Any, n)
                            .chain(rest.iter().cloned())
                            .collect();
                        if self.useful_from(&rows, &q, &concat(&case.fields, rest_tys), true)? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                }
                None => self.useful_from(&default_rows(rows), rest, rest_tys, true),
            },
        }
    }

    /// The values of types `tys` that no row matches, up to `limit` of them.
    pub fn missing(
        &mut self,
        rows: &[Vec<Pat>],
        tys: &[Ty],
        limit: usize,
    ) -> Result<Vec<Vec<Witness>>, TooComplex> {
        self.steps = 0;
        self.limit = limit.max(1);
        self.missing_from(rows, tys, false)
    }

    fn missing_from(
        &mut self,
        rows: &[Vec<Pat>],
        tys: &[Ty],
        copied: bool,
    ) -> Result<Vec<Vec<Witness>>, TooComplex> {
        self.step(rows.len(), tys.len(), copied)?;
        let expanded = expand(rows);
        let rows = expanded.as_deref().unwrap_or(rows);
        let Some((t, rest_tys)) = tys.split_first() else {
            return Ok(if rows.is_empty() {
                vec![Vec::new()]
            } else {
                Vec::new()
            });
        };
        if rows.is_empty() {
            // Nothing matches here, so `_` stands for every missing value.
            return Ok(vec![vec![Witness::Any; tys.len()]]);
        }
        // Stop where the rows already cover every value. Usefulness answers that
        // without listing anything, so covered branches are not explored.
        let any = vec![Pat::Any; tys.len()];
        if !self.useful_from(rows, &any, tys, true)? {
            return Ok(Vec::new());
        }
        let used = head_cases(rows);
        let cases = match self.cases(t) {
            Some(cases) if !used.is_empty() => cases,
            // No row names a case: one `_` stands for every value of this column.
            _ => {
                let tails = self.missing_from(&default_rows(rows), rest_tys, true)?;
                return Ok(tails
                    .into_iter()
                    .take(self.limit)
                    .map(|tail| std::iter::once(Witness::Any).chain(tail).collect())
                    .collect());
            }
        };
        let mut out = Vec::new();
        // The values of a case no row names, which only rows with `_` here can match.
        let mut absent_tails: Option<Vec<Vec<Witness>>> = None;
        for (c, case) in cases.iter().enumerate() {
            let n = case.fields.len();
            let found: Vec<Vec<Witness>> = if used.contains(&c) {
                // A row names this case: look for missing values inside it.
                let rows = specialize(rows, c, n);
                self.missing_from(&rows, &concat(&case.fields, rest_tys), true)?
                    .into_iter()
                    .map(|w| {
                        let (args, tail) = w.split_at(n);
                        std::iter::once(Witness::Ctor(case.name.clone(), args.to_vec()))
                            .chain(tail.iter().cloned())
                            .collect()
                    })
                    .collect()
            } else {
                if absent_tails.is_none() {
                    absent_tails = Some(self.missing_from(&default_rows(rows), rest_tys, true)?);
                }
                let head = Witness::Ctor(case.name.clone(), vec![Witness::Any; n]);
                absent_tails
                    .iter()
                    .flatten()
                    .map(|tail| {
                        std::iter::once(head.clone())
                            .chain(tail.iter().cloned())
                            .collect()
                    })
                    .collect()
            };
            for w in found {
                out.push(w);
                if out.len() >= self.limit {
                    return Ok(out);
                }
            }
        }
        Ok(out)
    }

    /// The cases of `t` when the rows' first column names every one of them.
    fn complete(&mut self, rows: &[Vec<Pat>], t: &Ty) -> Option<Vec<Case>> {
        let cases = self.cases(t)?;
        let used = head_cases(rows);
        (!cases.is_empty() && (0..cases.len()).all(|c| used.contains(&c))).then_some(cases)
    }

    /// The value types of case `c` of `t`, or `n` unknown types when `t` has no cases.
    fn fields(&mut self, t: &Ty, c: usize, n: usize) -> Vec<Ty> {
        match self.cases(t) {
            Some(cases) if c < cases.len() => cases[c].fields.clone(),
            _ => vec![Ty::Error; n],
        }
    }
}

/// The rows with each alternative of a first-column `|` pattern as its own row, or
/// `None` when no first column has one.
fn expand(rows: &[Vec<Pat>]) -> Option<Vec<Vec<Pat>>> {
    if !rows.iter().any(|r| matches!(r.first(), Some(Pat::Or(_)))) {
        return None;
    }
    let mut out = Vec::new();
    let mut todo: Vec<Vec<Pat>> = rows.iter().rev().cloned().collect();
    while let Some(row) = todo.pop() {
        match row.split_first() {
            Some((Pat::Or(alts), rest)) => {
                for alt in alts.iter().rev() {
                    todo.push(
                        std::iter::once(alt.clone())
                            .chain(rest.iter().cloned())
                            .collect(),
                    );
                }
            }
            _ => out.push(row),
        }
    }
    Some(out)
}

fn head_cases(rows: &[Vec<Pat>]) -> Vec<usize> {
    rows.iter()
        .filter_map(|r| match r.first() {
            Some(Pat::Ctor(c, _)) => Some(*c),
            _ => None,
        })
        .collect()
}

fn concat(a: &[Ty], b: &[Ty]) -> Vec<Ty> {
    a.iter().chain(b).cloned().collect()
}

/// The rows that can match case `c`, with its `n` values in place of the first column.
fn specialize(rows: &[Vec<Pat>], c: usize, n: usize) -> Vec<Vec<Pat>> {
    rows.iter()
        .filter_map(|r| {
            let (head, rest) = r.split_first()?;
            let args: Vec<Pat> = match head {
                Pat::Ctor(d, args) if *d == c => args.clone(),
                Pat::Ctor(..) | Pat::Lit(_) => return None,
                Pat::Any => vec![Pat::Any; n],
                Pat::Or(_) => unreachable!("rows are expanded before they are specialized"),
            };
            Some(args.into_iter().chain(rest.iter().cloned()).collect())
        })
        .collect()
}

/// The rows that can match literal `l`, without the first column.
fn specialize_lit(rows: &[Vec<Pat>], l: &Lit) -> Vec<Vec<Pat>> {
    rows.iter()
        .filter_map(|r| {
            let (head, rest) = r.split_first()?;
            match head {
                Pat::Lit(m) if m != l => None,
                Pat::Ctor(..) => None,
                _ => Some(rest.to_vec()),
            }
        })
        .collect()
}

/// The rows whose first column matches anything, without that column.
fn default_rows(rows: &[Vec<Pat>]) -> Vec<Vec<Pat>> {
    rows.iter()
        .filter_map(|r| match r.split_first()? {
            (Pat::Any, rest) => Some(rest.to_vec()),
            _ => None,
        })
        .collect()
}
