"use client";

import React, { useState } from "react";
import { RiftCode } from "@/components/rift-code";
import { Cmd, Terminal, Tone } from "@/components/terminal";

const REPO = "https://github.com/stack0dev/rift";

export const FEATURE_SNIPPETS = {
  stats: `module stats

function average(xs: List<I64>) -> I64
requires list_length<I64>(xs) > 0
example average([2, 4, 6]) == 4
{
  var total = 0
  for x in xs {
    total = total + x
  }
  return total / list_length<I64>(xs)
}

function report(xs: List<I64>) -> Unit
effects { io }
{
  print("average: " + text_of_int(average(xs)))
}`,

  bounds: `module bounds
proved

function clamp(value: I64, low: I64, high: I64) -> I64
requires low <= high
ensures result >= low && result <= high
example clamp(15, 0, 10) == 10
example clamp(-4, 0, 10) == 0
{
  if value < low {
    return low
  }
  if value > high {
    return high
  }
  return value
}

law clamp_stays_in_range(value: I64, low: I64, high: I64)
requires low <= high
{
  const r = clamp(value, low, high)
  return r >= low && r <= high
}`,

  workers: `module workers

function compute(n: I64, out: Channel<I64>) -> Unit
{
  send<I64>(out, n * n)
}

function first_result(timeout_ms: I64) -> Option<I64>
effects { clock }
requires timeout_ms >= 0
{
  const out = channel<I64>(2)
  const a = spawn compute(7, out)
  const b = spawn compute(12, out)
  const got = select {
    receive<I64>(out) as v => v
    after timeout_ms => None
  }
  wait<Unit>(a)
  wait<Unit>(b)
  return got
}

function main() -> Unit
effects { io, clock }
{
  match first_result(500) {
    Some(v) => print("result: " + text_of_int(v))
    None => print("timed out")
  }
}`,

  dice: `module dice

type Roll = record {
  value: I64
  at_ms: I64
}

function roll() -> Roll
effects { random, clock }
{
  return Roll { value: random_below(6) + 1, at_ms: now_ms() }
}

function main() -> Unit
effects { io, random, clock }
{
  var total = 0
  var i = 0
  while i < 3 {
    const r = roll()
    total = total + r.value
    print("roll " + text_of_int(i) + ": " + text_of_int(r.value))
    i = i + 1
  }
  print("total: " + text_of_int(total))
}`,

  packet: `module packet
profile system
proved

type PacketHeader = repr(C) record {
  magic: U32
  version: U8
  flags: U8
  payload_len: U32
  seq: U64
}

function parse_header(data: Bytes) -> Option<PacketHeader>
example parse_header(b"short") == None
{
  if bytes_length(data) < 18 {
    return None
  }
  const magic: U32 = bytes_u32_be(data, 0)
  if magic != 1380533844 {
    return None
  }
  return Some(PacketHeader {
    magic: magic,
    version: data[4],
    flags: data[5],
    payload_len: bytes_u32_be(data, 6),
    seq: bytes_u64_be(data, 10),
  })
}`,
} as const;

type FeatureId = "checks" | "proofs" | "concurrency" | "replay" | "system";

interface FeatureTab {
  id: FeatureId;
  label: string;
  file: string;
  source: string;
  summary: React.ReactNode;
  output: React.ReactNode;
  note: React.ReactNode;
}

const FEATURES: FeatureTab[] = [
  {
    id: "checks",
    label: "Checks & repairs",
    file: "stats.rift",
    source: FEATURE_SNIPPETS.stats,
    summary: (
      <>
        Functions declare the effects they call, and contracts and examples sit in the signature.{" "}
        <code>rift check</code> runs every example alongside type and effect checking. When an edit misses an effect or
        misspells a name, <code>rift check --json</code> emits a file, line, column, and replacement edit, and{" "}
        <code>rift fix</code> applies every repair with one answer.
      </>
    ),
    output: (
      <>
        <Tone tone="dim"># Before adding `effects {"{"} io {"}"}` to report:</Tone>
        {"\n"}
        <Cmd>rift check .</Cmd>
        ./stats.rift:16:3: <Tone tone="err">error[EFF001]</Tone> `print` uses effect `io`, which `report` does not
        declare{"\n"}
        {"  "}in: report{"\n"}
        {"  "}fix: Add `io` to the effects of `report`{"\n"}
        <Tone tone="dim">1 error(s), 0 lint(s), 0 of 1 example(s) failed, 1.0 ms</Tone>
        {"\n\n"}
        <Cmd>rift fix .</Cmd>
        stats.rift:16:3: applied [EFF001] Add `io` to the effects of `report`{"\n"}
        <Tone tone="ok">1 repair(s) applied, 0 error(s) remaining</Tone>
      </>
    ),
    note: (
      <>
        The extension for VS Code and Grok Build runs <code>rift lsp</code> for diagnostics, hover, go-to-definition,
        quick fixes, and formatting. Coding agents share one daemon through <code>rift mcp</code>.
      </>
    ),
  },
  {
    id: "proofs",
    label: "Proofs & laws",
    file: "bounds.rift",
    source: FEATURE_SNIPPETS.bounds,
    summary: (
      <>
        Overflow, division by zero, shifts, indexes, ranges, and contracts are stop sites. <code>rift stops</code>{" "}
        grades each site as proved, open with the missing condition, or fails. Proved sites drop their runtime check in
        the JIT and in C99 or freestanding builds, and <code>law</code> definitions test 200 deterministic inputs while
        proving integer and length properties for every input.
      </>
    ),
    output: (
      <>
        <Cmd>rift check --deny-open .</Cmd>
        <Tone tone="ok">0 error(s), 0 lint(s), 0 of 2 example(s) failed, 0 of 1 law(s) failed,</Tone>
        {"\n"}
        <Tone tone="ok">1 law(s) proved for every input</Tone> <Tone tone="dim">in 276 definition(s), 1.3 ms</Tone>
        {"\n"}
        <Tone tone="dim">stops: 3 sites, 3 proved, 0 open, 0 fail</Tone>
        {"\n\n"}
        <Cmd>rift stops .</Cmd>
        bounds.clamp{"                 "}./bounds.rift:6:9{"   "}ensures `ensures`{"  "}
        <Tone tone="ok">proved</Tone>
        {"\n"}
        bounds.clamp_stays_in_range{"  "}./bounds.rift:22:13 requires `clamp`{"   "}
        <Tone tone="ok">proved</Tone>
        {"\n"}
        bounds.clamp_stays_in_range{"  "}./bounds.rift:23:10 law `return`{"       "}
        <Tone tone="ok">proved</Tone>
      </>
    ),
    note: (
      <>
        Run <code>rift policy init</code> to create <code>.rift/policy.json</code> and enforce it with{" "}
        <code>rift check --policy</code> in CI. Policy gates can lock existing laws and reject commits with failing
        laws, unproved laws, or open stops.
      </>
    ),
  },
  {
    id: "concurrency",
    label: "Concurrency",
    file: "workers.rift",
    source: FEATURE_SNIPPETS.workers,
    summary: (
      <>
        Tasks run with <code>spawn</code>, <code>wait</code>, typed channels, and <code>select</code> with timeouts.
        Functions keep one calling convention instead of splitting into sync and async variants, and a task waiting on a
        channel, timer, file, or socket leaves its OS thread so other work runs. When every task blocks, the runtime
        stops and prints each waiting task with its source line.
      </>
    ),
    output: (
      <>
        <Cmd>rift check .</Cmd>
        <Tone tone="ok">0 error(s), 0 lint(s)</Tone> <Tone tone="dim">in 277 definition(s), 1 file(s), 0.8 ms</Tone>
        {"\n"}
        <Tone tone="dim">stops: 3 sites, 2 proved, 1 open, 0 fail</Tone>
        {"\n\n"}
        <Cmd>rift run . --tasks 4</Cmd>
        result: 49
      </>
    ),
    note: (
      <>
        TCP (<code>net_*</code>), UDP (<code>udp_*</code>), Unix sockets (<code>unix_*</code>), and TLS 1.2/1.3 (
        <code>tls_*</code>, preferring hybrid post-quantum <code>X25519MLKEM768</code> with <code>tls_protocol</code>{" "}
        and <code>tls_group</code> inspection) use non-blocking sockets over <code>kqueue</code> on macOS,{" "}
        <code>epoll</code> on Linux, and <code>WSAPoll</code> on Windows.
      </>
    ),
  },
  {
    id: "replay",
    label: "Record & replay",
    file: "dice.rift",
    source: FEATURE_SNIPPETS.dice,
    summary: (
      <>
        Every effect passes through the runtime: stdio, files, sockets, TLS, the clock, random numbers, environment
        variables, child processes, C FFI, task spawns, channels, and <code>select</code>. Passing{" "}
        <code>--record</code> saves a trace; passing <code>--replay</code> reproduces the run offline on any thread
        count with the same outputs and schedule.
      </>
    ),
    output: (
      <>
        <Cmd>rift run . --record run.trace</Cmd>
        roll 0: 1{"\n"}
        roll 1: 2{"\n"}
        roll 2: 2{"\n"}
        total: 5{"\n\n"}
        <Cmd>rift run . --replay run.trace</Cmd>
        roll 0: 1{"\n"}
        roll 1: 2{"\n"}
        roll 2: 2{"\n"}
        total: 5{"\n\n"}
        <Cmd>rift trace . --replay run.trace --effect random_below --format text</Cmd>
        {"  "}1{"  "}-{"  "}dice.main{"  "}effect{"  "}random_below(6) -&gt; 0{"  "}
        <Tone tone="dim">at dice.roll (./dice.rift:11)</Tone>
        {"\n"}
        {"  "}4{"  "}-{"  "}dice.main{"  "}effect{"  "}random_below(6) -&gt; 1{"  "}
        <Tone tone="dim">at dice.roll (./dice.rift:11)</Tone>
        {"\n"}
        {"  "}7{"  "}-{"  "}dice.main{"  "}effect{"  "}random_below(6) -&gt; 1{"  "}
        <Tone tone="dim">at dice.roll (./dice.rift:11)</Tone>
      </>
    ),
    note: (
      <>
        In <a href={`${REPO}/blob/main/docs/showcase.md`}>examples/kv</a>, a load client triggers a race in{" "}
        <code>/transfer</code>, and the recorded trace replays that failure identically on 1 thread and on 8 with no
        network.
      </>
    ),
  },
  {
    id: "system",
    label: "Systems",
    file: "packet.rift",
    source: FEATURE_SNIPPETS.packet,
    summary: (
      <>
        Modules marked <code>profile system</code> restrict themselves to stack and borrowed values, fixed-width
        integers, <code>repr(C)</code> records, <code>linear</code> resources, and <code>inout</code> references.
        Combined with <code>proved</code>, every byte-index check in <code>parse_header</code> discharges statically and
        compiles with <code>--freestanding</code> to C11 with no libc and no heap allocator.
      </>
    ),
    output: (
      <>
        <Cmd>rift stops .</Cmd>
        packet.parse_header ./packet.rift:19:22 index `bytes_u32_be` <Tone tone="ok">proved</Tone>
        {"\n"}
        packet.parse_header ./packet.rift:25:14 index `[]`{"           "}
        <Tone tone="ok">proved</Tone>
        {"\n"}
        packet.parse_header ./packet.rift:26:12 index `[]`{"           "}
        <Tone tone="ok">proved</Tone>
        {"\n"}
        packet.parse_header ./packet.rift:27:18 index `bytes_u32_be` <Tone tone="ok">proved</Tone>
        {"\n"}
        packet.parse_header ./packet.rift:28:10 index `bytes_u64_be` <Tone tone="ok">proved</Tone>
        {"\n"}
        <Tone tone="dim">stops: 5 sites, 5 proved, 0 open, 0 fail</Tone>
        {"\n\n"}
        <Cmd>rift build packet.rift --freestanding --deny-open --emit-c packet.c -o packet.o</Cmd>
        <Tone tone="ok">built packet.o (freestanding C11, 1 system function(s))</Tone>
      </>
    ),
    note: (
      <>
        Generated freestanding C11 includes only <code>&lt;stdint.h&gt;</code>, <code>&lt;stdbool.h&gt;</code>, and{" "}
        <code>&lt;stddef.h&gt;</code>, with <code>_Static_assert</code> checks on <code>sizeof</code>,{" "}
        <code>_Alignof</code>, and every field <code>offsetof</code>.
      </>
    ),
  },
];

export function FeatureShowcase() {
  const [activeId, setActiveId] = useState<FeatureId>("checks");
  const active = FEATURES.find((f) => f.id === activeId) ?? FEATURES[0];

  const onKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const idx = FEATURES.findIndex((f) => f.id === activeId);
    if (e.key === "ArrowRight") {
      e.preventDefault();
      setActiveId(FEATURES[(idx + 1) % FEATURES.length].id);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      setActiveId(FEATURES[(idx - 1 + FEATURES.length) % FEATURES.length].id);
    }
  };

  return (
    <div>
      <div
        role="tablist"
        aria-label="Rift language features"
        onKeyDown={onKeyDown}
        className="border-rule mb-6 flex flex-wrap gap-1 border-b pb-3"
      >
        {FEATURES.map((f) => {
          const isSelected = f.id === activeId;
          return (
            <button
              key={f.id}
              type="button"
              role="tab"
              id={`tab-${f.id}`}
              aria-selected={isSelected}
              aria-controls={`panel-${f.id}`}
              onClick={() => setActiveId(f.id)}
              className={`cursor-pointer rounded-md px-3 py-1.5 text-[13.5px] font-medium transition-colors ${
                isSelected ? "bg-fg text-bg" : "text-muted hover:bg-code hover:text-fg"
              }`}
            >
              {f.label}
            </button>
          );
        })}
      </div>

      <div role="tabpanel" id={`panel-${active.id}`} aria-labelledby={`tab-${active.id}`}>
        <p className="mb-5 max-w-[66ch]">{active.summary}</p>
        <div className="grid grid-cols-1 items-start gap-4 lg:grid-cols-[1.08fr_0.92fr]">
          <RiftCode name={active.file} source={active.source} className="my-0" />
          <Terminal className="my-0">{active.output}</Terminal>
        </div>
        <p className="text-muted mt-4 max-w-[66ch] text-[14px]">{active.note}</p>
      </div>
    </div>
  );
}
