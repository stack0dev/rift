// Replays queue commands from standard input, one per line:
//
//   enqueue <job> <priority>
//   lease <worker>
//   ack <worker> <job>
//   fail <worker> <job>
//   tick <ms>
//   cancel <job>
//   retry <job>
//   drain <worker>
//   stats
//
// Output, with the number of the input line first:
//
//   <line>: refused <reason>                 a command the queue refuses
//   <line>: refused bad_command              a line that is not a command
//   <line>: lease <worker> <job> <attempt>   a lease that was given
//   <line>: lease <worker> none              nothing was waiting
//   <line>: expired <job> <worker>           a lease timed out at this tick
//   <line>: dead <job>                       the job is dead (after fail or expired)
//   <line>: released <job>                   after drain
//   <line>: stats waiting <n> delayed <n> leased <n> done <n> dead <n> cancelled <n>
//
// `stats` checks the queue's invariants before it prints. After the last line
// the program checks them once more and prints
//
//   end: stats ...
//   dead: <ids of dead jobs in alphabetical order, or "none">
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { JobQueue } from "./queue.ts";

function wholeNumber(text: string | undefined): number | undefined {
  return text !== undefined && /^\d+$/.test(text) ? Number(text) : undefined;
}

function statsText(queue: JobQueue): string {
  queue.checkInvariants();
  const c = queue.counts();
  return `stats waiting ${c.waiting} delayed ${c.delayed} leased ${c.leased} done ${c.done} dead ${c.dead} cancelled ${c.cancelled}`;
}

function run(input: string): string[] {
  const queue = new JobQueue();
  const out: string[] = [];
  const lines = input.split("\n");

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (line === "") {
      continue;
    }
    const n = i + 1;
    const words = line.split(/\s+/);
    const [command, a, b] = words;
    const refused = (reason: string): void => {
      out.push(`${n}: refused ${reason}`);
    };

    if (command === "enqueue" && words.length === 3) {
      const priority = wholeNumber(b);
      if (priority === undefined || priority > 9) {
        refused("bad_command");
        continue;
      }
      const result = queue.enqueue(a, priority);
      if (!result.ok) {
        refused(result.reason);
      }
    } else if (command === "lease" && words.length === 2) {
      const result = queue.lease(a);
      if (!result.ok) {
        refused(result.reason);
      } else if (result.job === undefined) {
        out.push(`${n}: lease ${a} none`);
      } else {
        out.push(`${n}: lease ${a} ${result.job.id} ${result.attempt}`);
      }
    } else if (command === "ack" && words.length === 3) {
      const result = queue.ack(a, b);
      if (!result.ok) {
        refused(result.reason);
      }
    } else if (command === "fail" && words.length === 3) {
      const result = queue.fail(a, b);
      if (!result.ok) {
        refused(result.reason);
      } else if (result.dead) {
        out.push(`${n}: dead ${b}`);
      }
    } else if (command === "tick" && words.length === 2) {
      const ms = wholeNumber(a);
      if (ms === undefined || ms < 1) {
        refused("bad_command");
        continue;
      }
      for (const expired of queue.tick(ms)) {
        out.push(`${n}: expired ${expired.job} ${expired.worker}`);
        if (expired.dead) {
          out.push(`${n}: dead ${expired.job}`);
        }
      }
    } else if (command === "cancel" && words.length === 2) {
      const result = queue.cancel(a);
      if (!result.ok) {
        refused(result.reason);
      }
    } else if (command === "retry" && words.length === 2) {
      const result = queue.retry(a);
      if (!result.ok) {
        refused(result.reason);
      }
    } else if (command === "drain" && words.length === 2) {
      const result = queue.drain(a);
      if (!result.ok) {
        refused(result.reason);
      } else {
        out.push(`${n}: released ${result.job}`);
      }
    } else if (command === "stats" && words.length === 1) {
      out.push(`${n}: ${statsText(queue)}`);
    } else {
      refused("bad_command");
    }
  }

  out.push(`end: ${statsText(queue)}`);
  const dead = queue.deadJobs();
  out.push(`dead: ${dead.length === 0 ? "none" : dead.join(" ")}`);
  return out;
}

console.log(run(readFileSync(0, "utf8")).join("\n"));
