//! Generates large, well-typed Rift programs for latency measurements. Every module has
//! the same layout, so code can call the same-named function in the module it imports.

use std::fmt::Write;

pub const UNIONS: usize = 10;
pub const RECORDS: usize = 10;
pub const NOMINALS: usize = 5;
pub const FUNCTIONS: usize = 175;
pub const PER_MODULE: usize = UNIONS + RECORDS + NOMINALS + FUNCTIONS;

/// Deterministic xorshift64*.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number in `lo..hi`.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next_u64() % (hi - lo)
    }
}

/// Files named `m0.rift`, `m1.rift`, ... with about `defs` definitions in total.
pub fn generate(defs: usize, seed: u64) -> Vec<(String, String)> {
    let modules = defs.div_ceil(PER_MODULE).max(1);
    let mut rng = Rng::new(seed);
    (0..modules)
        .map(|m| (format!("m{m}.rift"), module_text(m, &mut rng)))
        .collect()
}

pub fn union_text(u: usize, extra_variant: bool) -> String {
    let extra = if extra_variant { "  Extra\n" } else { "" };
    format!("type Kind{u} = union {{\n  Empty\n  Count(I64)\n  Named(Text, I64)\n{extra}}}\n\n")
}

/// The record a `g` function at index `i` takes.
fn record_of(i: usize) -> usize {
    (i / 5) % RECORDS
}

pub fn module_text(m: usize, rng: &mut Rng) -> String {
    let mut s = String::with_capacity(PER_MODULE * 200);
    let _ = writeln!(s, "module m{m}");
    if m > 0 {
        let _ = writeln!(s, "import m{}", m - 1);
    }
    s.push('\n');
    for u in 0..UNIONS {
        s.push_str(&union_text(u, false));
    }
    for r in 0..RECORDS {
        let _ = write!(
            s,
            "type Rec{r} = record {{\n  id: Id{}\n  label: Text\n  size: I64\n  kind: Kind{r}\n}}\n\n",
            r % NOMINALS
        );
    }
    for n in 0..NOMINALS {
        let _ = write!(s, "type Id{n} = nominal I64\n\n");
    }
    for i in 0..FUNCTIONS {
        match i % 5 {
            0 => {
                let mut calls = String::new();
                if i >= 5 {
                    let _ = write!(calls, " + f{}(x, total)", i - 5);
                }
                if m > 0 {
                    let _ = write!(calls, " + m{}.f{i}(total, y)", m - 1);
                }
                let _ = write!(
                    s,
                    "function f{i}(x: I64, y: I64) -> I64\n{{\n  const base: I64 = x * {} + y\n  var total = base\n  if total > {} {{\n    total = total - {}\n  }} else {{\n    total = total + 1\n  }}\n  return total{calls}\n}}\n\n",
                    rng.range(2, 10),
                    rng.range(10, 500),
                    rng.range(1, 10)
                );
            }
            1 => {
                let r = record_of(i);
                let _ = write!(
                    s,
                    "function g{i}(r: Rec{r}) -> I64\n{{\n  var score = r.id.value + r.size\n  match r.kind {{\n    Kind{r}.Empty => {{\n      score = score + 1\n    }}\n    Kind{r}.Count(n) => {{\n      score = score + n\n    }}\n    Kind{r}.Named(label, n) => {{\n      score = score - n\n    }}\n  }}\n  return f{}(score, {})\n}}\n\n",
                    i - 1,
                    rng.range(1, 100)
                );
            }
            2 => {
                let a = rng.range(1, 100);
                let _ = write!(
                    s,
                    "function h{i}(x: I64) -> Option<I64>\n{{\n  if x > {a} {{\n    return Some(x - {a})\n  }}\n  return None\n}}\n\n"
                );
            }
            3 => {
                let _ = write!(
                    s,
                    "function k{i}(x: I64) -> Result<I64, Text>\n{{\n  match h{}(x) {{\n    Some(v) => {{\n      return Ok(v)\n    }}\n    None => {{\n      return Err(\"too small\")\n    }}\n  }}\n}}\n\n",
                    i - 1
                );
            }
            _ => {
                let r = record_of(i - 3);
                let _ = write!(
                    s,
                    "function p{i}(x: I64) -> Unit\neffects {{ io }}\n{{\n  const rec = Rec{r} {{ id: Id{}(x), label: \"item\", size: x, kind: Kind{r}.Count(x) }}\n  const score = g{}(rec)\n  match k{}(score) {{\n    Ok(v) => {{\n      print(text_of_int(v))\n    }}\n    Err(message) => {{\n      print(message)\n    }}\n  }}\n}}\n\n",
                    r % NOMINALS,
                    i - 3,
                    i - 1
                );
            }
        }
    }
    // Formatted text ends with one newline.
    s.truncate(s.trim_end().len());
    s.push('\n');
    s
}
