# Benchmark

The phase 4 decision gate (see `docs/plan.md`): the same tasks, solved by agents in Rift
and in other languages, scored by hidden checks.

## Layout

```
tasks/<name>/
  task.md            The request, the same for every language.
  NOTES.md           The task author's notes: the faults and what the check covers.
                     The agent never sees them.
  <lang>/            The starter project the agent gets: ts, rift.
  oracle/<lang>/     Added after the agent finishes: check.sh and test code.
  oracle/expected.txt
  solution/<lang>/   A reference solution, laid over the starter to test the oracle.
measured.txt         The 36 tasks of the measurement, for `--list`.
measured-v4.txt      Four tasks for planning, storage, testing, and API integration.
measured-v2.txt      The 4 harder Bench v2 tasks (proofs, channel races, HTTP service, 32-module refactor).
groups.txt           Which way each measured task leans, for the analysis.
smoke.txt            Three of the tasks, for a first run with a model.
harness/harness.rift The runner, written in Rift.
analysis/analysis.rift  Reads the runner's results file and prints the measurement.
```

`tests/bench_tasks.rs` checks that each oracle fails on the starter and passes on the
solution, in each language. `tests/bench_harness.rs` tests the runner and the analysis
with a script in place of Claude Code.

## The tasks

`measured.txt` lists 36 tasks in three kinds, 12 of each: a bug to fix from a report
(`fix-`), a change to an interface that many callers use (`change-`), and a fault to
find from a failing run (`trace-`). Each was written in TypeScript, with its description
and hidden check, by an author who had seen no Rift, outside this repository. The
starter, the check, and the reference solution were ported to Rift afterwards. The
description is unchanged but for one last paragraph, `In Rift: ...`, which gives the
Rift names of the files, commands, and interface that the text above it names in
TypeScript. `expected.txt` is the output of the TypeScript reference solution, and the
Rift check must print the same bytes.

A trace task gives the agent `failing-input.txt` in both languages. The Rift starter
also has `failing.trace`, a recording of the starter's run on that input.

`fix-pricing`, `migrate-quantity`, and `replay-ledger` are older tasks written by the
language's author. They are not in `measured.txt`.

`measured-v2.txt` adds 4 harder, non-saturated tasks designed to exercise capabilities that
small 150-350 line tasks saturate on:
- `prove-contract`: settlement math with overflow/bounds/conservation hazards; Rift's oracle
  also runs `rift check --deny-open` (zero open stop sites) and verifies `law`s.
- `trace-channel-race`: concurrent producer/dedup/ledger pipeline with a real multi-threaded
  `failing.trace` (`--tasks 4 --record`) capturing channel drops, duplicate application, and
  balance overdrafts.
- `build-http-service`: greenfield HTTP/1.1 TCP server implementing HMAC-SHA256 signed webhooks
  (constant-time compare, replay window, idempotency 200 vs conflict 409, overdraft 422) and
  JSON-RPC 2.0 queries, verified black-box over loopback HTTP.
- `change-cross-module-refactor-large`: 32-module billing & fulfillment refactor from untagged
  cents to currency-tagged `Money` (`USD`/`EUR`/`JPY`), including zero-decimal JPY handling and
  mixed-currency aggregation traps in payouts and merchant rollups.

## Compare local tools

[agent_matrix.py](agent_matrix.py) runs each task in strict TypeScript with
the base tools, Rift with the base tools, and Rift with the base tools plus
MCP. Both Rift setups receive the brief guide. The TypeScript setup has no
Rift guide. Each task and repetition uses a seeded random order. Every setup
gets the same time limit, low reasoning setting, and 25 turns.

Start Ollama with a local model. Build Rift in release mode. Install the
TypeScript and Node tools the [harness](harness) needs. Run

```sh
python3 -B bench/agent_matrix.py --model inkling-2-mini:latest \
  --list bench/smoke.txt --runs 2 --timeout 90 --out target/bench/pilot
```

This short run tests the harness. The harness grades the files on disk even
when the model times out. The `pass` and `timed_out` fields are independent.
See the [pilot data](pilot.csv) and [results](../docs/scorecard.md#local-tooling-pilot).
For an evaluation, use an idle host, a fresh output directory, and a time limit
that allows the model to finish. Repeat `--model` to include more local
models. Use `--list bench/measured.txt` for the 36 paired tasks.
Repeat the exact command to resume. The runner checks the saved configuration
before it resumes. It writes one row per counted attempt to `summary.csv` and a
paired 2×2 factorial analysis to `report.md`.
Keep the transcripts and full logs local. They can contain paths and file contents.

To run the same 4-way 2×2 factorial matrix (`ts`, `ts-mcp`, `rift`, `rift-mcp`)
with frontier Claude Code models using a dedicated clean `--config-dir`:

```sh
python3 -B bench/agent_matrix.py --agent claude --config-dir ~/.claude-bench \
  --model sonnet --list bench/smoke.txt --runs 2 --timeout 300 \
  --out target/bench/frontier-sonnet
```

## Running

```
rift run bench/harness -- --tasks bench/tasks --rift-bin "$PWD/target/release" \
  [--list bench/measured.txt] [--task NAME] [--langs rift,ts] \
  [--agent claude|openai|solution|none] [--config-dir DIR] [--model sonnet] \
  [--api-base http://127.0.0.1:11434/v1] [--api-key-env OPENAI_API_KEY] \
  [--rift-mcp true|false] [--brief-guide true|false] [--guide-in-system true|false]
  [--max-turns 40] [--price-in USD] [--price-cache USD] [--price-out USD] \
  [--runs N] [--timeout SECONDS] [--out results.jsonl] \
  [--transcripts target/bench/transcripts] [--mode run|check-env|probe]
```

For each run, task, and language, the harness copies the starter to a new directory
under `$TMPDIR/rift-bench`, runs the agent there with a time limit, adds the oracle, and
runs `check.sh`. It appends one JSON line per run and prints a summary per language.
Run 1 of every task comes before run 2, and the languages take turns. A run that is in
the results file already is not run again, so a stopped harness goes on from where it
stopped when it is started with the same command.

A task with no starter in a language was not ported to it. Its runs in that language
are recorded as failed, without an agent.

Agents:

- `claude`: Claude Code in print mode on the owner's subscription, in the clean
  environment below.
- `openai`: a zero-dependency tool-calling agent (`bench/harness/openai_agent.py`) for
  any OpenAI-compatible `/v1/chat/completions` endpoint—local Ollama (the default
  `--api-base http://127.0.0.1:11434/v1`), vLLM, OpenRouter, Together, Fireworks, Groq,
  or OpenAI. Exposes the same 6 sandboxed file/command tools as `claude` (confining
  `rift run` via `--fs-root` and `node` via `--permission --allow-fs-read/write`,
  disallowing `node -e` / `bun`, and stripping repo paths from `PATH`), and with
  `--rift-mcp true` attaches the project's live `rift mcp` server over stdio so you can
  measure Rift CLI vs. Rift MCP on the same model. Pass `--price-in`, `--price-cache`,
  and `--price-out` (USD per 1M tokens) to record exact `cost_usd` for tasks-per-dollar
  comparisons (`--price-cache` applies to provider-reported `usage.prompt_tokens_details.cached_tokens`,
  which Modal Model APIs and vLLM >= 0.11 with `--enable-prefix-caching` emit), and
  `--brief-guide true --guide-in-system true` to place the compact guide in the system
  prompt for cross-turn prefix caching.
- `solution`: copies in the reference solution. It tests the harness without a model.
- `none`: changes nothing, so every check fails. It tests the harness too.

Example — local open model via Ollama on the 3-task smoke suite:

```
ollama pull qwen2.5-coder:14b
rift run bench/harness -- --tasks bench/tasks --rift-bin "$PWD/target/release" \
  --list bench/smoke.txt --agent openai --model qwen2.5-coder:14b \
  --out target/bench/ollama-smoke.jsonl
rift run bench/analysis -- target/bench/ollama-smoke.jsonl --agent openai --groups bench/groups.txt
```

Example — hosted cheap/frontier model via OpenRouter with Rift MCP enabled:

```
OPENROUTER_API_KEY=... rift run bench/harness -- --tasks bench/tasks \
  --rift-bin "$PWD/target/release" --list bench/measured.txt --runs 3 \
  --agent openai --api-base https://openrouter.ai/api/v1 --api-key-env OPENROUTER_API_KEY \
  --model qwen/qwen3-coder --rift-mcp true --price-in 0.20 --price-out 0.80 \
  --out target/bench/openrouter-mcp.jsonl
rift run bench/analysis -- target/bench/openrouter-mcp.jsonl --agent openai --groups bench/groups.txt
```

One line of the results file has: `task`, `kind`, `lang`, `run`, `agent`, `model`,
`pass`, `counted`, `env_ok`, `seconds` (wall time of the agent), `model_seconds` (time
in the model's API, as Claude Code reports it), `turns`, `tokens_in`,
`tokens_cache_write`, `tokens_cache_read`, `tokens_out`, `cost_usd`, `timed_out`,
`guide_bytes`, `note`, `work` (the work directory), `transcript` (the stream of JSON
events that Claude Code wrote, kept under `target/bench/transcripts`), and `given` (what
Claude Code says the run was given: its version, the model, the tools, MCP servers,
skills, commands, agents, and plugins).

A run of `claude` gets:

- the task text, and a note that names the language's commands;
- the starter, and for Rift `guide.md`, the guide of the installed compiler
  (`rift guide`), in the work directory and named in the note. Nothing is added for
  TypeScript. `guide_bytes` is its size; a full read costs about a quarter of that in
  tokens;
- the tools `Read`, `Edit`, `Write`, `Glob`, `Grep`, and `Bash`, with shell commands
  allowed only for the language's own tools: `rift` for Rift, `tsc` and `node` for
  TypeScript. Anything else is refused. The Rift runs use the `rift` command line, not
  the MCP tools of the daemon.

## The clean environment

A measured run must be given nothing but the task. The runs use a Claude Code
configuration folder of their own, which the owner logs in to once:

```
mkdir -p "$HOME/.claude-rift-bench"
CLAUDE_CONFIG_DIR="$HOME/.claude-rift-bench" claude auth login
```

The harness starts Claude Code with `env -i`: `CLAUDE_CONFIG_DIR`, `PATH`, and the
variables a program needs to start (`HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `TERM`,
`TMPDIR`), and with `--strict-mcp-config`, `--disable-slash-commands`,
`--no-session-persistence`, and `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`.

Before every run the harness looks for anything else the run would be given, and runs
nothing when it finds something:

- `CLAUDE.md`, `rules`, `skills`, `agents`, `commands`, `output-styles`, `hooks`, or
  `workflows` in the configuration folder; MCP servers in its `.claude.json`; installed
  plugins; settings that change a run (`hooks`, `env`, `permissions`, `model`, and
  others); memory kept for the work directory;
- files managed for the whole machine (`/Library/Application Support/ClaudeCode`,
  `/etc/claude-code`);
- `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `.mcp.json`, or `.claude` in the work
  directory or any directory above it. So `TMPDIR` must not be inside a project or the
  home directory; the default on macOS (`/var/folders/...`) is not.

The harness also looks once before the first run, before it makes the results file. A
harness that refuses to start writes no results file and no transcript.

After every run it reads the first event of the transcript, in which Claude Code lists
what the run was given. An MCP server, a plugin, a skill, a command, or a tool outside
the six makes the run not count (`counted` and `env_ok` false) and stops the harness. So
does a run that Claude Code ended with an error of its own, such as a usage limit
(`counted` false). A run that reached the time limit counts as a failed run.

`--mode check-env --config-dir DIR` does the first check alone. `--mode probe
--config-dir DIR --rift-bin DIR` also starts Claude Code once, in an empty directory,
with the flags of a measured run, and prints what it was given and the model's own list
of it. Run the probe before a measurement.

## The analysis

```
rift run bench/analysis -- results.jsonl
```

It reads the runs of the agent `claude` that count and prints, per language and kind
of task: the runs, the passes, the pass rate with its 95% interval (Wilson), correct
tasks per agent-hour (passes per hour of wall time of all the runs), tokens per correct
task, and the runs that timed out. Then the ratio of Rift to TypeScript in correct tasks
per agent-hour, what the guide costs, the pass rate of each task in each language with
a two-sided sign test over the tasks, and every Rift run that failed with its
transcript.

The comparison to report first is the one over the 24 tasks of the group `neutral` in
`groups.txt`. With those 24 tasks and 5 runs of each, a measurement can show a
difference of about 25 points in pass rate and not much less. Over all 36 tasks the
figure is about 20 points by the same reckoning (it falls with the square root of the
number of tasks), but 12 of the 36 lean to one language. Both figures are estimates,
not computed powers.

Several of the first 24 tasks are hard in TypeScript for reasons that do not exist in
Rift (see `groups.txt`). The last 12 (the second set in `measured.txt`) have faults that are
errors in a rule or an algorithm, in programs written as functions over records, lists,
and whole numbers.

`--groups bench/groups.txt` prints the tables again for the tasks of each group, after
the tables for all tasks. `groups.txt` gives each measured task a group and a reason:
`neutral` (the same work in both languages), `rift-favored` (easier in Rift, mostly
because the TypeScript task turns on comparison by identity or on a number that goes
into text unseen), and `rift-hindered` (harder in Rift: a trace task whose crash does not
say where it began, where TypeScript prints a call stack). A group has fewer tasks than the whole set and
shows less.

## 4-Way Factorial Evaluation (Language vs. Structured Tooling)

To separate the effect of the Rift language from the effect of structured MCP tooling,
`bench/agent_matrix.py` runs a randomized 2×2 factorial matrix across four paired arms:

| Arm | Language | Tooling |
|---|---|---|
| `ts` | TypeScript | Standard 6-tool CLI (`tsc`, `node`, file read/edit) |
| `ts-mcp` | TypeScript | Standard tools + `bench/harness/ts_mcp.py` (`ts_status`, `ts_symbols`, `ts_read`, `ts_edit` with optimistic revisions & instant `tsc` diagnostics, `ts_diagnostics`, `ts_run`) |
| `rift` | Rift | Standard 6-tool CLI (`rift check`, `rift run`, file read/edit) |
| `rift-mcp` | Rift | Standard tools + `rift mcp` |

Run across one or more models (local Ollama or any OpenAI-compatible `--api-base`):

```sh
python3 bench/agent_matrix.py \
  --model qwen3-coder --model gpt-5.3-codex \
  --list bench/measured.txt --runs 3 \
  --api-base http://127.0.0.1:11434/v1 \
  --out target/bench/factorial-4way
```

`bench/agent_matrix.py` automatically invokes `bench/analysis/factorial_4way.py` to write
`report.md` with per-arm Wilson 95% intervals, exact two-sided McNemar p-values, paired
bootstrap 95% CIs for the pure language effects (`rift - ts`, `rift-mcp - ts-mcp`), pure
tooling effects (`ts-mcp - ts`, `rift-mcp - rift`), and the Diff-in-Diff interaction
`(rift-mcp - rift) - (ts-mcp - ts)`.

## Coverage

The [scorecard](../docs/scorecard.md#cheap-model-success) reports a local model
on the 36 paired tasks. Typed Python, Vercel Zero, and a controlled frontier
model comparison remain open.

## Search result migration and ranking

Run the separate `build-search-merge` task with `--task build-search-merge`.
It asks an agent to combine updates from several indexes. It checks deletion
order, version conflicts, group quotas and score ties over 45 inputs.
The largest has 100,000 updates. Both languages use the same expected IDs.
Regenerate them with `python3 -B bench/tasks/build-search-merge/oracle/reference.py`.
Keep this task separate from historical agent scores. The reference solutions
are public. A solution run checks the harness and gives no model score.
