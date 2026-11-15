//! The facts the engine keeps at one program point: for every pair of terms `a` and
//! `b`, an upper bound of `a - b`. A term is an integer variable, the length of a
//! container variable, or the constant zero (term 0), so a bound against term 0 is a
//! range. Rift integers never wrap (an operation whose result does not fit stops the
//! program), so a term is a mathematical integer and the bounds are kept in `i128`.
//!
//! The matrix is kept closed: when `a - b <= x` and `b - c <= y` are known, `a - c <=
//! x + y` is stored too, so one lookup answers a question. `add` keeps it closed in
//! `n * n` steps. A widened matrix (`widen`) may not be closed; every entry is still a
//! true bound, and `close` closes it again.

/// No bound.
pub(super) const INF: i128 = i128::MAX / 4;

/// The constant zero.
pub(super) const ZERO: usize = 0;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Zone {
    n: usize,
    /// `d[a * n + b]` is an upper bound of `term a - term b`.
    d: Vec<i128>,
    /// No run reaches this point.
    dead: bool,
}

impl Zone {
    pub(super) fn new() -> Zone {
        Zone {
            n: 1,
            d: vec![0],
            dead: false,
        }
    }

    pub(super) fn is_dead(&self) -> bool {
        self.dead
    }

    pub(super) fn kill(&mut self) {
        self.dead = true;
    }

    /// Makes room for terms `0 .. n`. A new term has no bound.
    pub(super) fn grow(&mut self, n: usize) {
        if n <= self.n {
            return;
        }
        let mut d = vec![INF; n * n];
        for a in 0..n {
            d[a * n + a] = 0;
        }
        for a in 0..self.n {
            for b in 0..self.n {
                d[a * n + b] = self.d[a * self.n + b];
            }
        }
        self.n = n;
        self.d = d;
    }

    /// The upper bound of `term a - term b`, or `INF`.
    pub(super) fn upper(&self, a: usize, b: usize) -> i128 {
        if a == b {
            return 0;
        }
        if a >= self.n || b >= self.n {
            return INF;
        }
        self.d[a * self.n + b]
    }

    /// The largest value of term `a`, or `INF`.
    pub(super) fn hi(&self, a: usize) -> i128 {
        self.upper(a, ZERO)
    }

    /// The smallest value of term `a`, or `-INF`.
    pub(super) fn lo(&self, a: usize) -> i128 {
        let u = self.upper(ZERO, a);
        if u >= INF { -INF } else { -u }
    }

    /// Adds the fact `term a - term b <= c`. The point is dead when the fact
    /// contradicts what is known.
    pub(super) fn add(&mut self, a: usize, b: usize, c: i128) {
        if self.dead || c >= INF {
            return;
        }
        if a == b {
            if c < 0 {
                self.dead = true;
            }
            return;
        }
        self.grow(a.max(b) + 1);
        let n = self.n;
        if c >= self.d[a * n + b] {
            return;
        }
        let back = self.d[b * n + a];
        if back < INF && back + c < 0 {
            self.dead = true;
            return;
        }
        // Every pair (x, y) gets the path x -> a -> b -> y when it is shorter.
        for x in 0..n {
            let xa = self.d[x * n + a];
            if xa >= INF {
                continue;
            }
            let through = xa + c;
            for y in 0..n {
                let by = self.d[b * n + y];
                if by >= INF {
                    continue;
                }
                let v = through + by;
                if v < self.d[x * n + y] {
                    self.d[x * n + y] = v;
                }
            }
        }
    }

    /// Drops every fact about term `a`. The facts between the other terms stay: the
    /// matrix is closed, so each was stored on its own.
    pub(super) fn forget(&mut self, a: usize) {
        if a >= self.n {
            return;
        }
        let n = self.n;
        for x in 0..n {
            if x != a {
                self.d[a * n + x] = INF;
                self.d[x * n + a] = INF;
            }
        }
    }

    /// Makes term `to` equal to term `from` and drops what was known about `to`.
    pub(super) fn copy_term(&mut self, from: usize, to: usize) {
        self.forget(to);
        self.add(to, from, 0);
        self.add(from, to, 0);
    }

    /// Adds `c` to term `a`: the facts of `a := a + c`.
    pub(super) fn shift(&mut self, a: usize, c: i128) {
        if a >= self.n || self.dead {
            return;
        }
        let n = self.n;
        for x in 0..n {
            if x == a {
                continue;
            }
            if self.d[a * n + x] < INF {
                self.d[a * n + x] += c;
            }
            if self.d[x * n + a] < INF {
                self.d[x * n + a] -= c;
            }
        }
    }

    /// The facts that hold at a point reached from either of two points.
    pub(super) fn join(&mut self, other: &Zone) {
        if other.dead {
            return;
        }
        if self.dead {
            *self = other.clone();
            return;
        }
        let n = self.n.max(other.n);
        self.grow(n);
        for a in 0..n {
            for b in 0..n {
                let o = other.upper(a, b);
                if o > self.d[a * n + b] {
                    self.d[a * n + b] = o;
                }
            }
        }
    }

    /// The widening step of a loop: `self` is the loop head of the last pass and
    /// `next` the head the pass gave. A bound that `next` does not keep is dropped for
    /// good, so each bound changes at most once and the passes end.
    pub(super) fn widen(&mut self, next: &Zone) {
        if next.dead {
            return;
        }
        if self.dead {
            *self = next.clone();
            return;
        }
        let n = self.n.max(next.n);
        self.grow(n);
        for a in 0..n {
            for b in 0..n {
                if a != b && next.upper(a, b) > self.d[a * n + b] {
                    self.d[a * n + b] = INF;
                }
            }
        }
        self.close();
    }

    /// Closes the matrix (Floyd and Warshall).
    pub(super) fn close(&mut self) {
        let n = self.n;
        for k in 0..n {
            for a in 0..n {
                let ak = self.d[a * n + k];
                if ak >= INF {
                    continue;
                }
                for b in 0..n {
                    let kb = self.d[k * n + b];
                    if kb < INF && ak + kb < self.d[a * n + b] {
                        self.d[a * n + b] = ak + kb;
                    }
                }
            }
        }
        for a in 0..n {
            if self.d[a * n + a] < 0 {
                self.dead = true;
            }
            self.d[a * n + a] = 0;
        }
    }

    /// Whether every fact of `other` is a fact of `self`: `self` allows no value that
    /// `other` does not.
    pub(super) fn within(&self, other: &Zone) -> bool {
        if self.dead {
            return true;
        }
        if other.dead {
            return false;
        }
        let n = self.n.max(other.n);
        for a in 0..n {
            for b in 0..n {
                if self.upper(a, b) > other.upper(a, b) {
                    return false;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fact_added_to_a_closed_matrix_reaches_every_pair() {
        let mut z = Zone::new();
        // i <= n - 1, n <= 10
        z.add(1, 2, -1);
        z.add(2, ZERO, 10);
        assert_eq!(z.hi(1), 9);
        // 0 <= i
        z.add(ZERO, 1, 0);
        assert_eq!(z.lo(1), 0);
        assert_eq!(z.lo(2), 1);
        assert!(!z.is_dead());
        // n <= 0 contradicts 1 <= n
        z.add(2, ZERO, 0);
        assert!(z.is_dead());
    }

    #[test]
    fn forgetting_a_term_keeps_what_was_known_through_it() {
        let mut z = Zone::new();
        z.add(1, 2, 0);
        z.add(2, 3, 0);
        z.forget(2);
        assert_eq!(z.upper(1, 3), 0);
        assert_eq!(z.upper(1, 2), INF);
    }

    #[test]
    fn a_join_keeps_the_weaker_bound_and_a_widening_drops_a_bound_that_grew() {
        let mut a = Zone::new();
        a.add(1, ZERO, 0);
        a.add(ZERO, 1, 0);
        let mut b = Zone::new();
        b.add(1, ZERO, 1);
        b.add(ZERO, 1, -1);
        let mut j = a.clone();
        j.join(&b);
        assert_eq!((j.lo(1), j.hi(1)), (0, 1));
        assert!(a.within(&j) && b.within(&j) && !j.within(&a));
        let mut w = a.clone();
        w.widen(&j);
        assert_eq!((w.lo(1), w.hi(1)), (0, INF));
    }

    #[test]
    fn a_shift_moves_a_term_against_every_other() {
        let mut z = Zone::new();
        z.add(1, 2, -1);
        z.add(1, ZERO, 5);
        z.shift(1, 1);
        assert_eq!(z.upper(1, 2), 0);
        assert_eq!(z.hi(1), 6);
    }
}
