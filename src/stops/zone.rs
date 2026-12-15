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
        for (row, old) in d.chunks_exact_mut(n).zip(self.d.chunks_exact(self.n)) {
            row[..self.n].copy_from_slice(old);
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
        // The new path b -> a -> b costs at least zero. Row b cannot
        // improve, so use it as the fixed suffix of every new path.
        let (before, rest) = self.d.split_at_mut(b * n);
        let (suffix, after) = rest.split_at_mut(n);
        for row in before.chunks_exact_mut(n).chain(after.chunks_exact_mut(n)) {
            if row[a] >= INF {
                continue;
            }
            let through = row[a] + c;
            // Closure already accounts for every path through b. If
            // x -> a -> b cannot improve x -> b, no suffix can help.
            if row[b] < INF && through >= row[b] {
                continue;
            }
            for (bound, &by) in row.iter_mut().zip(suffix.iter()) {
                if by < INF {
                    *bound = (*bound).min(through + by);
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
        if self.dead || from == to {
            self.forget(to);
            return;
        }
        self.grow(from.max(to) + 1);
        // Closure has already propagated all bounds through the source.
        // Equality copies its row and column, including both zero bounds.
        let n = self.n;
        for x in 0..n {
            if x != to {
                self.d[to * n + x] = self.d[from * n + x];
                self.d[x * n + to] = self.d[x * n + from];
            }
        }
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
        if n == other.n {
            for (d, &o) in self.d.iter_mut().zip(&other.d) {
                *d = (*d).max(o);
            }
            return;
        }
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
        if self.n == other.n {
            return self.d.iter().zip(&other.d).all(|(a, b)| a <= b);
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
    fn incremental_updates_match_full_closure() {
        let mut seed = 73_u32;
        let mut pick = |n: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % n
        };
        for limit in 2..=12 {
            let mut z = Zone::new();
            for _ in 0..512 {
                let a = pick(limit);
                let b = 1 + pick(limit - 1);
                let c = pick(31) as i128 - 15;
                let mut expected = z.clone();
                match pick(8) {
                    0 => {
                        z.shift(b, c);
                        expected.shift(b, c);
                    }
                    1 => {
                        z.forget(b);
                        expected.forget(b);
                    }
                    2 | 3 => {
                        z.copy_term(a, b);
                        expected.forget(b);
                        if a != b {
                            expected.grow(a.max(b) + 1);
                            expected.d[a * expected.n + b] = 0;
                            expected.d[b * expected.n + a] = 0;
                        }
                    }
                    _ => {
                        z.add(a, b, c);
                        if a != b || c < 0 {
                            expected.grow(a.max(b) + 1);
                            let d = &mut expected.d[a * expected.n + b];
                            *d = (*d).min(c);
                        }
                    }
                }
                expected.close();
                assert_eq!(z.is_dead(), expected.is_dead());
                if z.is_dead() {
                    z = Zone::new();
                } else {
                    assert_eq!(z, expected);
                }
            }
        }
    }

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
