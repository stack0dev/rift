# Show HN draft

**Show HN: Rift, a language with compiler repairs and deterministic replay for coding agents**

I built Rift to see how much of a coding agent's work a compiler can do.
When a function uses an undeclared effect, the checker returns a proposed
source edit in JSON. An agent can inspect the edit and apply it with the CLI
or through MCP.

The [demo](../bench/lang/demo.py) starts with a missing effect declaration.
It checks the proposed repair, applies it, and compiles the program through C.
It then checks seven possible runtime errors in a sieve. Finally, it replays
a recorded overdraft with one worker and eight workers. Both runs print
`BAL alice -165`. The demo checks that the full outputs match.

Run these commands from the repository root with Rust, Python 3, and a C compiler.

```sh
cargo build --release --locked
python3 -B bench/lang/demo.py
```

The [scorecard](scorecard.md) covers agent tasks, run times, memory, HTTP,
and replay. The main agent comparison used one local model and one attempt
per task. Rift had extra tools. The result cannot separate the effect of the
language from the effect of those tools. The [benchmark sources](../bench/lang)
include both original and tuned Rust and Go versions. Rift loses several
comparisons, including word counting and station aggregation.

Which task would you use to test whether a compiler repair saves an agent time?
