# prove-contract notes

Tests static stop proofs (`rift check --deny-open .` + `law`s) against TypeScript runtime/exact-integer defensive coding on 1,000+ adversarial boundary inputs.
- Starter fails because of: (1) `amount * bps` overflow / float precision loss at `1e12`, (2) zero weight sum / empty weights / overflow / missing remainder conservation, (3) empty fills / zero qty division by zero / notional overflow, (4) unchecked `fee > gross` and `gross - fee + rebate` overflow, and in Rift open stop sites.
