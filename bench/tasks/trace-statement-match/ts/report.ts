// The reconciliation report as text.
//
//   exceptions
//     <payment id> mismatch book <cents> bank <cents> <date>/<sequence>
//     <payment id> double_payment <cents> <date>/<sequence>
//     <payment id> paid_but_void <cents> <date>/<sequence>
//     <payment id> missing_at_bank <cents> <book date>
//     <payment id> unknown_at_bank <cents> <date>/<sequence>
//   summary
//     book records <n> void <n> amended <n>
//     bank lines <n> replays <n>
//     matched <count> <cents>
//     mismatch <count> <sum of bank amount minus book amount>
//     double_payment <count> <cents>
//     paid_but_void <count> <cents>
//     missing_at_bank <count> <cents>
//     unknown_at_bank <count> <cents>
//     skipped <n>
//   daily
//     <bank date> matched <count> <cents>
//
// Exceptions are in order of payment id, then bank date, then sequence number.
// The daily lines are in order of date. A section with nothing in it prints
// only its heading.

import type { Exception, ExceptionKind, Result } from "./reconcile.ts";

function compareText(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function compareExceptions(a: Exception, b: Exception): number {
  if (a.paymentId !== b.paymentId) {
    return compareText(a.paymentId, b.paymentId);
  }
  const dateA = a.bank?.date ?? "";
  const dateB = b.bank?.date ?? "";
  if (dateA !== dateB) {
    return compareText(dateA, dateB);
  }
  return (a.bank?.sequence ?? 0) - (b.bank?.sequence ?? 0);
}

function exceptionLine(exception: Exception): string {
  const where = exception.bank === undefined ? "" : `${exception.bank.date}/${exception.bank.sequence}`;
  switch (exception.kind) {
    case "mismatch":
      return `${exception.paymentId} mismatch book ${exception.bookCents} bank ${exception.bank?.cents} ${where}`;
    case "missing_at_bank":
      return `${exception.paymentId} missing_at_bank ${exception.bookCents} ${exception.bookDate}`;
    default:
      return `${exception.paymentId} ${exception.kind} ${exception.bank?.cents} ${where}`;
  }
}

const KIND_ORDER: ExceptionKind[] = ["mismatch", "double_payment", "paid_but_void", "missing_at_bank", "unknown_at_bank"];

export function renderReport(result: Result): string[] {
  const out: string[] = [];
  out.push("exceptions");
  for (const exception of [...result.exceptions].sort(compareExceptions)) {
    out.push(`  ${exceptionLine(exception)}`);
  }
  out.push("summary");
  out.push(`  book records ${result.bookRecords} void ${result.voided} amended ${result.amended}`);
  out.push(`  bank lines ${result.bankLines} replays ${result.replays}`);
  out.push(`  matched ${result.matched.count} ${result.matched.cents}`);
  for (const kind of KIND_ORDER) {
    out.push(`  ${kind} ${result.totals[kind].count} ${result.totals[kind].cents}`);
  }
  out.push(`  skipped ${result.skipped}`);
  out.push("daily");
  for (const date of [...result.daily.keys()].sort()) {
    const day = result.daily.get(date);
    if (day !== undefined) {
      out.push(`  ${date} matched ${day.count} ${day.cents}`);
    }
  }
  return out;
}
