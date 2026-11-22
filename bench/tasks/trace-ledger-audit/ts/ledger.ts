// A ledger of accounts, kept in whole cents.
//
// Rules
//
//  1. An account must be opened before it is used and can be opened only once
//     while it is open. A closed account may be opened again later; it starts
//     again at 0.
//  2. An account can be closed only when its balance is 0 and it has no holds.
//  3. An amount is a whole number of cents, 1 or more.
//  4. A hold reserves part of a balance for a card payment that is not final
//     yet. The available amount of an account is its balance minus its holds.
//     A hold needs that much available. A hold ends by being released (nothing
//     moves) or captured (the amount leaves the account for good), once.
//  5. A withdrawal or a transfer needs the amount to be available in the
//     account it takes from.
//  6. Every transfer and every hold has a reference. A reference can be used
//     only once in the whole run, even after its transfer is reversed or its
//     hold has ended.
//  7. A transfer can be reversed once: the amount moves back from the account
//     that received it to the account that sent it. The reversal is refused
//     when either account is closed (unknown_account), when the receiving
//     the transfer was reversed before (already_reversed), or when the
//     receiving account does not have the amount available
//     (insufficient_funds), checked in that order. A reversal that was refused
//     for lack of funds can be tried again later.
//  8. A refused command changes nothing at all.
//
// The ledger also keeps a journal of what happened, and `audit` rebuilds every
// balance from the journal alone and compares it with the balance the ledger
// carries. A difference means the ledger has a fault, and stops the program.

export type Reason =
  | "unknown_account" | "account_exists" | "not_empty" | "bad_amount" | "insufficient_funds"
  | "duplicate_ref" | "unknown_ref" | "already_reversed" | "hold_ended";

export type Outcome = { ok: true } | { ok: false; reason: Reason };

const OK: Outcome = { ok: true };
const refuse = (reason: Reason): Outcome => ({ ok: false, reason });

interface Account {
  name: string;
  balance: number;
  held: number;
  // Counts the times the name has been opened, to tell apart two lives of one name.
  generation: number;
}

interface Transfer {
  ref: string;
  from: string;
  to: string;
  amount: number;
  fromGeneration: number;
  toGeneration: number;
  reversed: boolean;
}

interface Hold {
  ref: string;
  account: string;
  amount: number;
  state: "active" | "released" | "captured";
  generation: number;
}

type JournalEntry =
  | { kind: "open"; account: string; generation: number }
  | { kind: "deposit"; account: string; generation: number; amount: number }
  | { kind: "withdraw"; account: string; generation: number; amount: number }
  | { kind: "transfer"; ref: string }
  | { kind: "capture"; ref: string };

export class AuditError extends Error {}

export class Ledger {
  private readonly accounts = new Map<string, Account>();
  private readonly generations = new Map<string, number>();
  private readonly transfers = new Map<string, Transfer>();
  private readonly holds = new Map<string, Hold>();
  private readonly journal: JournalEntry[] = [];

  private isAmount(amount: number): boolean {
    return Number.isInteger(amount) && amount >= 1;
  }

  private available(account: Account): number {
    return account.balance - account.held;
  }

  open(name: string): Outcome {
    if (this.accounts.has(name)) {
      return refuse("account_exists");
    }
    const generation = (this.generations.get(name) ?? 0) + 1;
    this.generations.set(name, generation);
    this.accounts.set(name, { name, balance: 0, held: 0, generation });
    this.journal.push({ kind: "open", account: name, generation });
    return OK;
  }

  close(name: string): Outcome {
    const account = this.accounts.get(name);
    if (account === undefined) {
      return refuse("unknown_account");
    }
    if (account.balance !== 0 || account.held !== 0) {
      return refuse("not_empty");
    }
    this.accounts.delete(name);
    return OK;
  }

  deposit(name: string, amount: number): Outcome {
    const account = this.accounts.get(name);
    if (account === undefined) {
      return refuse("unknown_account");
    }
    if (!this.isAmount(amount)) {
      return refuse("bad_amount");
    }
    account.balance += amount;
    this.journal.push({ kind: "deposit", account: name, generation: account.generation, amount });
    return OK;
  }

  withdraw(name: string, amount: number): Outcome {
    const account = this.accounts.get(name);
    if (account === undefined) {
      return refuse("unknown_account");
    }
    if (!this.isAmount(amount)) {
      return refuse("bad_amount");
    }
    if (this.available(account) < amount) {
      return refuse("insufficient_funds");
    }
    account.balance -= amount;
    this.journal.push({ kind: "withdraw", account: name, generation: account.generation, amount });
    return OK;
  }

  private refInUse(ref: string): boolean {
    return this.transfers.has(ref) || this.holds.has(ref);
  }

  transfer(ref: string, fromName: string, toName: string, amount: number): Outcome {
    const from = this.accounts.get(fromName);
    const to = this.accounts.get(toName);
    if (from === undefined || to === undefined) {
      return refuse("unknown_account");
    }
    if (!this.isAmount(amount)) {
      return refuse("bad_amount");
    }
    if (this.refInUse(ref)) {
      return refuse("duplicate_ref");
    }
    if (this.available(from) < amount) {
      return refuse("insufficient_funds");
    }
    from.balance -= amount;
    to.balance += amount;
    this.transfers.set(ref, {
      ref, from: fromName, to: toName, amount,
      fromGeneration: from.generation, toGeneration: to.generation, reversed: false,
    });
    this.journal.push({ kind: "transfer", ref });
    return OK;
  }

  reverse(ref: string): Outcome {
    const transfer = this.transfers.get(ref);
    if (transfer === undefined) {
      return refuse("unknown_ref");
    }
    const from = this.accounts.get(transfer.from);
    const to = this.accounts.get(transfer.to);
    if (from === undefined || from.generation !== transfer.fromGeneration ||
        to === undefined || to.generation !== transfer.toGeneration) {
      return refuse("unknown_account");
    }
    if (transfer.reversed) {
      return refuse("already_reversed");
    }
    transfer.reversed = true;
    if (this.available(to) < transfer.amount) {
      return refuse("insufficient_funds");
    }
    to.balance -= transfer.amount;
    from.balance += transfer.amount;
    return OK;
  }

  hold(ref: string, name: string, amount: number): Outcome {
    const account = this.accounts.get(name);
    if (account === undefined) {
      return refuse("unknown_account");
    }
    if (!this.isAmount(amount)) {
      return refuse("bad_amount");
    }
    if (this.refInUse(ref)) {
      return refuse("duplicate_ref");
    }
    if (this.available(account) < amount) {
      return refuse("insufficient_funds");
    }
    account.held += amount;
    this.holds.set(ref, { ref, account: name, amount, state: "active", generation: account.generation });
    return OK;
  }

  private endHold(ref: string, state: "released" | "captured"): Outcome {
    const hold = this.holds.get(ref);
    if (hold === undefined) {
      return refuse("unknown_ref");
    }
    if (hold.state !== "active") {
      return refuse("hold_ended");
    }
    const account = this.accounts.get(hold.account);
    if (account === undefined || account.generation !== hold.generation) {
      return refuse("unknown_account");
    }
    account.held -= hold.amount;
    hold.state = state;
    if (state === "captured") {
      account.balance -= hold.amount;
      this.journal.push({ kind: "capture", ref });
    }
    return OK;
  }

  release(ref: string): Outcome {
    return this.endHold(ref, "released");
  }

  capture(ref: string): Outcome {
    return this.endHold(ref, "captured");
  }

  balanceOf(name: string): { balance: number; available: number } | undefined {
    const account = this.accounts.get(name);
    return account === undefined ? undefined : { balance: account.balance, available: this.available(account) };
  }

  openAccounts(): Array<{ name: string; balance: number }> {
    return [...this.accounts.values()]
      .map((account) => ({ name: account.name, balance: account.balance }))
      .sort((a, b) => (a.name < b.name ? -1 : 1));
  }

  // Rebuilds the balance of every life of every account from the journal and
  // compares the open accounts with what the ledger carries.
  audit(): { accounts: number; total: number } {
    const rebuilt = new Map<string, number>();
    const key = (account: string, generation: number): string => `${account}#${generation}`;
    const add = (account: string, generation: number, amount: number): void => {
      rebuilt.set(key(account, generation), (rebuilt.get(key(account, generation)) ?? 0) + amount);
    };
    for (const entry of this.journal) {
      switch (entry.kind) {
        case "open":
          add(entry.account, entry.generation, 0);
          break;
        case "deposit":
          add(entry.account, entry.generation, entry.amount);
          break;
        case "withdraw":
          add(entry.account, entry.generation, -entry.amount);
          break;
        case "transfer": {
          const transfer = this.transfers.get(entry.ref);
          if (transfer !== undefined && !transfer.reversed) {
            add(transfer.from, transfer.fromGeneration, -transfer.amount);
            add(transfer.to, transfer.toGeneration, transfer.amount);
          }
          break;
        }
        case "capture": {
          const hold = this.holds.get(entry.ref);
          if (hold !== undefined) {
            add(hold.account, hold.generation, -hold.amount);
          }
          break;
        }
      }
    }
    let total = 0;
    for (const account of this.accounts.values()) {
      const expected = rebuilt.get(key(account.name, account.generation)) ?? 0;
      if (expected !== account.balance) {
        throw new AuditError(
          `audit failed for ${account.name}: the journal gives ${expected}, the ledger carries ${account.balance}`);
      }
      total += account.balance;
    }
    return { accounts: this.accounts.size, total };
  }
}
