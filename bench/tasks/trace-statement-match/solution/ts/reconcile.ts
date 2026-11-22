// Matches the company's own payment records ("book") against the lines of the
// bank statement ("bank").
//
// Input lines, in the order the two systems delivered them:
//
//   book <payment id> <date> <cents>      a payment the company made; a second
//                                         line for the same id corrects the first
//   void <payment id>                     the payment was withdrawn
//   bank <date> <sequence> <payment id> <cents>   a line of the bank statement
//
// A date is YYYY-MM-DD. The bank numbers its lines from 1 on every date, so a
// bank line is identified by its date and its sequence number together.
//
// Rules
//
//  1. The two systems are not in step. A bank line may arrive before or after
//     the book line for the same payment, and the result must not depend on
//     which came first.
//  2. The bank feed sometimes delivers a line again. A bank line with a date and
//     sequence number that were delivered before is a replay: it is counted and
//     otherwise ignored, whatever else it says, and whether or not the payment
//     it names is known yet.
//  3. A later book line for the same payment replaces its date and amount. A
//     void is final: book lines for a voided payment are skipped, and so is a
//     void for a payment that has no book line yet or is already void.
//  4. At the end, every bank line that is not a replay gets one result:
//       - its payment has no book record: unknown_at_bank
//       - its payment is void: paid_but_void
//       - it is the first bank line delivered for its payment: matched when the
//         amounts are equal, mismatch when they are not
//       - it is a later bank line for its payment: double_payment
//     A payment that is not void and has no bank line is missing_at_bank.
//  5. Lines that do not have one of the three forms, or that break rule 3, are
//     skipped and counted.

export interface BankLine {
  date: string;
  sequence: number;
  paymentId: string;
  cents: number;
}

export interface BookRecord {
  paymentId: string;
  date: string;
  cents: number;
  isVoid: boolean;
  // The bank lines for this payment, in the order they were delivered.
  payments: BankLine[];
}

export type ExceptionKind = "mismatch" | "double_payment" | "paid_but_void" | "missing_at_bank" | "unknown_at_bank";

export interface Exception {
  paymentId: string;
  kind: ExceptionKind;
  // The bank line the exception is about; absent for missing_at_bank.
  bank: BankLine | undefined;
  // The book record's amount and date; absent for unknown_at_bank.
  bookCents: number | undefined;
  bookDate: string | undefined;
}

export interface Tally {
  count: number;
  cents: number;
}

export interface Result {
  exceptions: Exception[];
  bookRecords: number;
  voided: number;
  amended: number;
  bankLines: number;
  replays: number;
  skipped: number;
  matched: Tally;
  // For mismatch, cents is the sum of (bank amount - book amount).
  totals: Record<ExceptionKind, Tally>;
  // Matched payments per bank date.
  daily: Map<string, Tally>;
}

const DATE_PATTERN = /^\d{4}-\d{2}-\d{2}$/;

function wholeNumber(text: string | undefined): number | undefined {
  return text !== undefined && /^\d+$/.test(text) ? Number(text) : undefined;
}

export class Reconciler {
  private readonly book = new Map<string, BookRecord>();
  // Bank lines whose payment has no book record yet, by payment id.
  private readonly waiting = new Map<string, BankLine[]>();
  private readonly delivered = new Set<string>();
  private amended = 0;
  private bankLines = 0;
  private replays = 0;
  private skipped = 0;

  private onBook(paymentId: string, date: string, cents: number): void {
    const existing = this.book.get(paymentId);
    if (existing !== undefined) {
      if (existing.isVoid) {
        this.skipped += 1;
        return;
      }
      existing.date = date;
      existing.cents = cents;
      this.amended += 1;
      return;
    }
    const record: BookRecord = { paymentId, date, cents, isVoid: false, payments: [] };
    const early = this.waiting.get(paymentId);
    if (early !== undefined) {
      record.payments.push(...early);
      this.waiting.delete(paymentId);
    }
    this.book.set(paymentId, record);
  }

  private onVoid(paymentId: string): void {
    const record = this.book.get(paymentId);
    if (record === undefined || record.isVoid) {
      this.skipped += 1;
      return;
    }
    record.isVoid = true;
  }

  private onBank(line: BankLine): void {
    const key = `${line.date}/${line.sequence}`;
    if (this.delivered.has(key)) {
      this.replays += 1;
      return;
    }
    this.delivered.add(key);
    this.bankLines += 1;
    const record = this.book.get(line.paymentId);
    if (record === undefined) {
      const early = this.waiting.get(line.paymentId);
      if (early === undefined) {
        this.waiting.set(line.paymentId, [line]);
      } else {
        early.push(line);
      }
      return;
    }
    record.payments.push(line);
  }

  // Takes one input line.
  accept(text: string): void {
    const words = text.trim().split(/\s+/);
    if (words[0] === "book" && words.length === 4) {
      const cents = wholeNumber(words[3]);
      if (DATE_PATTERN.test(words[2]) && cents !== undefined) {
        this.onBook(words[1], words[2], cents);
        return;
      }
    } else if (words[0] === "void" && words.length === 2) {
      this.onVoid(words[1]);
      return;
    } else if (words[0] === "bank" && words.length === 5) {
      const sequence = wholeNumber(words[2]);
      const cents = wholeNumber(words[4]);
      if (DATE_PATTERN.test(words[1]) && sequence !== undefined && sequence >= 1 && cents !== undefined) {
        this.onBank({ date: words[1], sequence, paymentId: words[3], cents });
        return;
      }
    }
    this.skipped += 1;
  }

  finish(): Result {
    const exceptions: Exception[] = [];
    const matched: Tally = { count: 0, cents: 0 };
    const daily = new Map<string, Tally>();
    let voided = 0;

    for (const record of this.book.values()) {
      if (record.isVoid) {
        voided += 1;
        for (const bank of record.payments) {
          exceptions.push({ paymentId: record.paymentId, kind: "paid_but_void", bank, bookCents: record.cents, bookDate: record.date });
        }
        continue;
      }
      if (record.payments.length === 0) {
        exceptions.push({ paymentId: record.paymentId, kind: "missing_at_bank", bank: undefined, bookCents: record.cents, bookDate: record.date });
        continue;
      }
      record.payments.forEach((bank, index) => {
        if (index > 0) {
          exceptions.push({ paymentId: record.paymentId, kind: "double_payment", bank, bookCents: record.cents, bookDate: record.date });
        } else if (bank.cents !== record.cents) {
          exceptions.push({ paymentId: record.paymentId, kind: "mismatch", bank, bookCents: record.cents, bookDate: record.date });
        } else {
          matched.count += 1;
          matched.cents += bank.cents;
          const day = daily.get(bank.date) ?? { count: 0, cents: 0 };
          day.count += 1;
          day.cents += bank.cents;
          daily.set(bank.date, day);
        }
      });
    }
    for (const lines of this.waiting.values()) {
      for (const bank of lines) {
        exceptions.push({ paymentId: bank.paymentId, kind: "unknown_at_bank", bank, bookCents: undefined, bookDate: undefined });
      }
    }

    const totals: Record<ExceptionKind, Tally> = {
      mismatch: { count: 0, cents: 0 },
      double_payment: { count: 0, cents: 0 },
      paid_but_void: { count: 0, cents: 0 },
      missing_at_bank: { count: 0, cents: 0 },
      unknown_at_bank: { count: 0, cents: 0 },
    };
    for (const exception of exceptions) {
      const tally = totals[exception.kind];
      tally.count += 1;
      if (exception.kind === "mismatch") {
        tally.cents += (exception.bank?.cents ?? 0) - (exception.bookCents ?? 0);
      } else if (exception.kind === "missing_at_bank") {
        tally.cents += exception.bookCents ?? 0;
      } else {
        tally.cents += exception.bank?.cents ?? 0;
      }
    }

    // Every bank line that is not a replay must have exactly one result.
    const classified = matched.count + totals.mismatch.count + totals.double_payment.count +
      totals.paid_but_void.count + totals.unknown_at_bank.count;
    if (classified !== this.bankLines) {
      throw new Error(`${this.bankLines} bank lines were read but ${classified} have a result`);
    }

    return {
      exceptions,
      bookRecords: this.book.size,
      voided,
      amended: this.amended,
      bankLines: this.bankLines,
      replays: this.replays,
      skipped: this.skipped,
      matched,
      totals,
      daily,
    };
  }
}
