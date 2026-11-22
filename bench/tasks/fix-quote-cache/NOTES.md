# fix-quote-cache

Kind: fix a bug from a report. Domain: caching of shipping quotes. Difficulty: hard.

Faults in `QuoteCache` in `quotes.ts`:

1. The cache key is the four request fields joined with nothing between them, so `N1`+`12` and `N11`+`2` share a key, and so do a weight and a destination that trade a digit (`A`,`B1`,2 g and `A`,`B`,12 g).
2. A cache hit does not move the entry to the most recently used position, so eviction is by insertion order.
3. `store` evicts the oldest entry whenever the cache is full, even when the key being stored is already present (a `refresh`). It must replace in place, evict nothing, and make the entry the most recently used.

Why it is hard: the obvious fix for fault 1 is to join with a separator. Location codes may contain "-" (rule 1), so a "-" separator still collides (`A-`,`B` against `A`,`-B`). The check has several such pairs. Any separator outside letters, digits and "-" passes, and so does a structured key.

The check quotes 45 distinct tricky requests twice and compares each price with `computePrice`, then prints the cache order and the counters after sequences of `quote` and `refresh` at capacities 3, 1 and 2, checks that `has` is not a use and that stored and returned requests are copies, and checks that 9 invalid calls are refused.

Porting: the starter relies on a map that keeps insertion order. In a language without one, keep the same faults with whatever ordered structure is idiomatic (a list of keys plus a map, or a use counter).
