//! The tables with which a compiled program changes the case of text, for its `text_upper`
//! and `text_lower`. They are read from the standard library, whose `str::to_uppercase` and
//! `str::to_lowercase` the interpreter calls, so both follow the same version of Unicode.

/// A run of characters `first`, `first + step`, .. up to `last` whose other case is `delta`
/// away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub first: u32,
    pub last: u32,
    pub step: u32,
    pub delta: i32,
}

/// The characters that one direction changes, each table in the order of the characters.
#[derive(Default)]
pub(crate) struct Mapping {
    pub runs: Vec<Run>,
    /// The characters that become two or three. Zeros fill the rest.
    pub several: Vec<(u32, [u32; 3])>,
}

/// What decides whether a capital sigma ends a word, where it becomes `ς`: the nearest
/// character on each side that is not ignorable has case before it, and none after it.
/// Each is a list of ranges with both ends in them.
#[derive(Default)]
pub(crate) struct Sigma {
    pub ignorable: Vec<(u32, u32)>,
    /// The characters with case. One that is ignorable too is only in `ignorable`.
    pub cased: Vec<(u32, u32)>,
}

pub(crate) const SIGMA: char = 'Σ';

/// The upper case, the lower case, and what decides a sigma.
pub(crate) fn all() -> (Mapping, Mapping, Sigma) {
    // Each reads every character, which takes some 30 ms.
    std::thread::scope(|s| {
        let upper = s.spawn(Mapping::upper);
        let lower = s.spawn(Mapping::lower);
        let sigma = Sigma::new();
        let joined = "a table is made without a panic";
        (
            upper.join().expect(joined),
            lower.join().expect(joined),
            sigma,
        )
    })
}

impl Mapping {
    fn upper() -> Self {
        Self::of(|c| c.to_uppercase())
    }

    fn lower() -> Self {
        Self::of(|c| c.to_lowercase())
    }

    fn of<I: Iterator<Item = char>>(map: impl Fn(char) -> I) -> Self {
        let mut out = Self::default();
        for c in '\0'..=char::MAX {
            let mut to = map(c);
            let first = to.next().map_or(0, u32::from);
            let rest = [to.next(), to.next()].map(|c| c.map_or(0, u32::from));
            if rest[0] != 0 {
                out.several.push((c.into(), [first, rest[0], rest[1]]));
            } else if first != u32::from(c) {
                out.add(c.into(), first as i32 - c as i32);
            }
        }
        out
    }

    fn add(&mut self, c: u32, delta: i32) {
        if let Some(run) = self.runs.last_mut()
            && run.delta == delta
        {
            let step = c - run.last;
            if step == run.step || (run.first == run.last && step <= 2) {
                (run.last, run.step) = (c, step);
                return;
            }
        }
        self.runs.push(Run {
            first: c,
            last: c,
            step: 1,
            delta,
        });
    }
}

impl Sigma {
    /// The standard library does not give these properties, but its `to_lowercase` shows
    /// them. A sigma after `A` ends the word unless a character with case follows, and a
    /// space ends the search for one.
    fn new() -> Self {
        let mut out = Self::default();
        let sigmas = |after: &str| -> Vec<bool> {
            let probes: String = ('\0'..=char::MAX)
                .flat_map(|c| ['A', SIGMA, c].into_iter().chain(after.chars()))
                .collect();
            let lower = probes.to_lowercase();
            let mut words = lower.chars().peekable();
            let mut ends = Vec::new();
            // The `a` and the sigma of a probe are followed by the character, which can be
            // a sigma or an `a` itself, so each probe is walked by its known length.
            for c in '\0'..=char::MAX {
                words.next();
                ends.push(words.next() == Some('ς'));
                let changed = c.to_lowercase().count() + after.chars().count();
                words.by_ref().take(changed).for_each(drop);
            }
            ends
        };
        let (alone, before_cased) = std::thread::scope(|s| {
            let alone = s.spawn(|| sigmas(" "));
            let before_cased = sigmas("A ");
            (alone.join().expect("the probes do not panic"), before_cased)
        });
        for (i, c) in ('\0'..=char::MAX).enumerate() {
            let ranges = match (alone[i], before_cased[i]) {
                // `c` ends no word: it has case itself.
                (false, _) => &mut out.cased,
                // The letter after `c` is seen through it.
                (true, false) => &mut out.ignorable,
                (true, true) => continue,
            };
            let c = u32::from(c);
            match ranges.last_mut() {
                Some((_, last)) if *last + 1 == c => *last = c,
                _ => ranges.push((c, c)),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped(m: &Mapping, c: char) -> String {
        let code = u32::from(c);
        if let Some((_, to)) = m.several.iter().find(|(from, _)| *from == code) {
            let to = to.iter().filter(|&&c| c != 0);
            return to.filter_map(|&c| char::from_u32(c)).collect();
        }
        let run = m.runs.iter().find(|r| {
            (r.first..=r.last).contains(&code) && (code - r.first).is_multiple_of(r.step)
        });
        let to = run.map_or(code, |r| code.wrapping_add_signed(r.delta));
        char::from_u32(to).into_iter().collect()
    }

    #[test]
    fn the_tables_give_the_case_of_every_character() {
        let (upper, lower) = (Mapping::upper(), Mapping::lower());
        for c in ('\0'..='\u{2ffff}').chain('\u{e0000}'..='\u{e01ff}') {
            assert_eq!(mapped(&upper, c), c.to_uppercase().collect::<String>());
            assert_eq!(mapped(&lower, c), c.to_lowercase().collect::<String>());
        }
        assert!(upper.runs.len() + lower.runs.len() < 500);
    }

    #[test]
    fn the_ranges_decide_every_sigma_as_the_standard_library_does() {
        let sigma = Sigma::new();
        let within = |ranges: &[(u32, u32)], c: char| {
            ranges.iter().any(|&(a, b)| (a..=b).contains(&c.into()))
        };
        let cased = |mut chars: Box<dyn Iterator<Item = char>>| {
            chars
                .find(|&c| !within(&sigma.ignorable, c))
                .is_some_and(|c| within(&sigma.cased, c))
        };
        let some = [
            'a', 'Z', ' ', '.', '\'', '\u{301}', 'ß', '1', SIGMA, 'ʰ', '中', '\u{ad}',
        ];
        for (i, a) in some.into_iter().enumerate() {
            for b in some {
                for c in &some[i..] {
                    for d in some {
                        let text: String = [a, b, SIGMA, *c, d].into_iter().collect();
                        let ends = cased(Box::new([b, a].into_iter()))
                            && !cased(Box::new([*c, d].into_iter()));
                        let before = [a, b].iter().collect::<String>();
                        let at = before.chars().flat_map(char::to_lowercase).count();
                        let got = text.to_lowercase().chars().nth(at);
                        assert_eq!(got == Some('ς'), ends, "{text:?}");
                    }
                }
            }
        }
    }
}
