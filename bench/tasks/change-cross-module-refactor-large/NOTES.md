# change-cross-module-refactor-large notes

32-module cross-module type-driven refactor (~160+ call sites) from untagged integer cents to currency-tagged Money (`USD`/`EUR`/`JPY`).
- Tests compiler-guided multi-file refactoring speed & accuracy (`rift check .` vs `tsc -p .`), plus two subtle domain traps (mixed-currency aggregation in `payout` and `report_merchant`) and zero-decimal `JPY` formatting/parsing.
