"use client";

import React, { useState } from "react";
import { ExampleTabs } from "@/components/example-tabs";
import { RepairExample } from "@/components/repair-example";
import { RiftCode } from "@/components/rift-code";
import { Cmd, Terminal, Tone } from "@/components/terminal";

const REPO = "https://github.com/stack0dev/rift";

export const FEATURE_SNIPPETS = {
  ledger: `module ledger

type Receipt = record {
  remaining: I64
  debited: I64
}

type DebitErr = union {
  InsufficientFunds(I64)
}

function debit(balance: I64, amount: I64) -> Result<Receipt, DebitErr>
requires balance >= 0 && amount > 0
example debit(100, 40) == Ok(Receipt { remaining: 60, debited: 40 })
example debit(25, 40) == Err(DebitErr.InsufficientFunds(25))
{
  if balance < amount {
    return Err(DebitErr.InsufficientFunds(balance))
  }
  return Ok(Receipt { remaining: balance - amount, debited: amount })
}

function report(balance: I64, amount: I64) -> Unit
effects { io }
requires balance >= 0 && amount > 0
{
  match debit(balance, amount) {
    Ok(r) => print("remaining: " + text_of_int(r.remaining))
    Err(DebitErr.InsufficientFunds(have)) => print("short: " + text_of_int(have))
  }
}`,

  workershare: `module workershare

type Workers = refined I64(1, 64)

function share(n: I64) -> Option<I64>
example share(0) == None
example share(65) == None
{
  match Workers(n) {
    Some(w) => return Some(1024 / w.value)
    None => return None
  }
}

function config(key: Text) -> Option<Text> {
  if key == "WORKERS" { return Some("4") }
  return None
}

function test_share() -> Option<I64>
handle env_get = config
example test_share() == Some(256)
{
  const raw = env_get("WORKERS")?
  return share(int_of_text(raw)?)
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

type FeatureId = "ranges" | "contracts" | "checks" | "proofs" | "concurrency" | "replay" | "system";

type FeatureTab = { id: "checks"; label: string } | {
  id: Exclude<FeatureId, "checks">;
  label: string;
  file: string;
  source: string;
  summary: React.ReactNode;
  output: React.ReactNode;
  note: React.ReactNode;
};

const FEATURES: FeatureTab[] = [
  { id: "checks", label: "Compiler repairs" },
  {
    id: "contracts",
    label: "Contracts",
    file: "ledger.rift",
    source: FEATURE_SNIPPETS.ledger,
    summary: (
      <>
        The <code>requires</code> clause defines valid inputs. Rift checks the caller and proves that
        the subtraction cannot overflow.
      </>
    ),
    output: (
      <>
        <Cmd>rift check --deny-open .</Cmd>
        <Tone tone="ok">0 error(s), 0 lint(s), 0 of 2 example(s) failed</Tone>
        {"\n\n"}
        <Cmd>rift stops .</Cmd>
        ledger.debit ./ledger.rift:20:34 overflow `-` <Tone tone="ok">proved</Tone>
        {"\n"}
        ledger.report ./ledger.rift:27:9 requires `debit` <Tone tone="ok">proved</Tone>
        {"\n"}
        <Tone tone="dim">stops: 2 sites, 2 proved, 0 open, 0 fail</Tone>
      </>
    ),
    note: "The examples cover a successful debit and a payment with insufficient funds.",
  },
  {
    id: "ranges",
    label: "Ranges & effects",
    file: "workershare.rift",
    source: FEATURE_SNIPPETS.workershare,
    summary: (
      <>
        Split 1,024 jobs among 1 to 64 workers. Once <code>Workers(n)</code> succeeds,
        Rift can prove that the divisor is positive.
      </>
    ),
    output: (
      <>
        <Cmd>rift check --deny-open .</Cmd>
        <Tone tone="ok">0 error(s), 0 lint(s), 0 of 3 example(s) failed</Tone>
        {"\n\n"}
        <Cmd>rift stops .</Cmd>
        workershare.share ./workershare.rift:10:28 overflow `/` <Tone tone="ok">proved</Tone>
        {"\n"}
        workershare.share ./workershare.rift:10:28 zero_division `/` <Tone tone="ok">proved</Tone>
      </>
    ),
    note: (
      <span>
        The <code>handle</code> clause replaces <code>env_get</code> in this test.
        Four workers get 256 jobs each. The test reads no environment variables.
      </span>
    ),
  },
  {
    id: "proofs",
    label: "Proofs & laws",
    file: "bounds.rift",
    source: FEATURE_SNIPPETS.bounds,
    summary: <>Rift proves that clamp returns a value inside the requested range. The law covers every valid input.</>,
    output: (
      <>
        <Cmd>rift check --deny-open .</Cmd>
        <Tone tone="ok">0 error(s), 0 lint(s), 0 of 2 example(s) failed, 0 of 1 law(s) failed,</Tone>
        {"\n"}
        <Tone tone="ok">1 law(s) proved for every input</Tone>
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
    note: <>Use <code>rift check --deny-open .</code> in CI to reject any check that Rift cannot prove.</>,
  },
  {
    id: "concurrency",
    label: "Concurrency",
    file: "workers.rift",
    source: FEATURE_SNIPPETS.workers,
    summary: <>Start a worker with <code>spawn</code>. Send the result through a typed channel while the caller waits.</>,
    output: (
      <>
        <Cmd>rift check .</Cmd>
        <Tone tone="ok">0 error(s), 0 lint(s)</Tone>
        {"\n"}
        <Tone tone="dim">stops: 3 sites, 2 proved, 1 open, 0 fail</Tone>
        {"\n\n"}
        <Cmd>rift run . --tasks 4</Cmd>
        result: 49
      </>
    ),
    note: <>A waiting task gives up its thread. Other tasks can use it until the result arrives.</>,
  },
  {
    id: "replay",
    label: "Record & replay",
    file: "dice.rift",
    source: FEATURE_SNIPPETS.dice,
    summary: <>Record three random rolls. Replay the trace to reproduce the same values and inspect where each roll came from.</>,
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
    note: <>See how a <a href={REPO + "/blob/main/docs/showcase.md"}>bank transfer race</a> replays on one or eight threads without a network connection.</>,
  },
  {
    id: "system",
    label: "Systems",
    file: "packet.rift",
    source: FEATURE_SNIPPETS.packet,
    summary: <>Read a packet header. Rift proves that all five byte accesses stay inside the buffer.</>,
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
    note: <>The generated C11 code runs without a heap or a C runtime library.</>,
  },
];

export function FeatureShowcase() {
  const [activeId, setActiveId] = useState<FeatureId>("checks");
  const active = FEATURES.find((f) => f.id === activeId) ?? FEATURES[0];

  return (
    <div>
      <ExampleTabs label="Language examples" tabs={FEATURES} active={activeId} onSelect={setActiveId} />
      <div role="tabpanel" id={`panel-${active.id}`} aria-labelledby={`tab-${active.id}`}>
        {active.id === "checks" ? <RepairExample /> : (
          <div className="example-stack">
            <p className="lead">{active.summary}</p>
            <RiftCode name={active.file} source={active.source} className="my-0" />
            <Terminal className="my-0">{active.output}</Terminal>
            <p className="foot">{active.note}</p>
          </div>
        )}
      </div>
    </div>
  );
}
