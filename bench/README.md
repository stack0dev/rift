# Benchmark

The phase 4 decision gate (see `docs/plan.md`): the same tasks, solved by agents in Rift
and in other languages, scored by hidden checks.

## Layout

```
tasks/<name>/
  task.md            The request, the same for every language.
  <lang>/            The starter project the agent gets: ts, rift.
  oracle/<lang>/     Added after the agent finishes: check.sh and test code.
  oracle/expected.txt
  solution/<lang>/   A reference solution, laid over the starter to test the oracle.
harness/harness.rift The runner, written in Rift.
```

`tests/bench_tasks.rs` checks that each oracle fails on the starter and passes on the
solution, in each language.

## Running

```
rift run bench/harness -- --tasks bench/tasks --rift-bin "$PWD/target/release" \
  [--task NAME] [--langs rift,ts] [--agent claude] [--model sonnet] \
  [--runs N] [--timeout SECONDS] [--out results.jsonl]
```

For each task, language, and run, the harness copies the starter to a new directory,
runs the agent there with a time limit, adds the oracle, and runs `check.sh`. It
appends one JSON line per run (pass, seconds, cost, turns, whether it timed out, and the
work directory) and prints a summary per language.

Agents:

- `claude`: Claude Code in print mode on the owner's subscription. File tools are
  allowed, and shell commands only for the language's own tools: `rift` for Rift,
  `tsc` and `node` for TypeScript. Anything else is refused.
- `solution`: copies in the reference solution. It tests the harness without a model.

## Not yet in place

- Typed Python and Vercel Zero tasks. Neither toolchain is installed here.
- Open models. Ollama is installed but has no models, and how to run open models is not
  decided.
- A clean agent environment. Claude Code loads the user's global instructions and
  settings in print mode; a fair run needs them off. `--bare` turns them off but only
  accepts an API key.
- Rift through MCP. Agents use the `rift` command line for now.
- More tasks: replay debugging, larger migrations, and held-out tasks nobody tuned the
  language on. Two tasks are a smoke test, not a measurement.
