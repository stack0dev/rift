export interface LedgerEvent {
  event_id: string;
  kind: "credit" | "debit";
  account: string;
  amount: number;
}

export type ApplyOutcome =
  | { tag: "accepted"; balance: number }
  | { tag: "duplicate"; balance: number }
  | { tag: "conflict" }
  | { tag: "insufficient_funds"; balance: number }
  | { tag: "overflow" };

export class Ledger {
  private balances = new Map<string, number>();
  private byId = new Map<string, LedgerEvent>();
  private history = new Map<string, LedgerEvent[]>();
  public acceptedCount = 0;
  private totalBal = 0;

  getBalance(account: string): number {
    return this.balances.get(account) ?? 0;
  }

  applyEvent(ev: LedgerEvent): ApplyOutcome {
    const cur = this.getBalance(ev.account);
    const prev = this.byId.get(ev.event_id);
    if (prev !== undefined) {
      if (prev.kind === ev.kind && prev.account === ev.account && prev.amount === ev.amount) {
        return { tag: "duplicate", balance: cur };
      }
      return { tag: "conflict" };
    }
    let nextBal = cur;
    let nextTotal = this.totalBal;
    if (ev.kind === "credit") {
      if (
        !Number.isSafeInteger(ev.amount) ||
        ev.amount > Number.MAX_SAFE_INTEGER - cur ||
        ev.amount > Number.MAX_SAFE_INTEGER - this.totalBal
      ) {
        return { tag: "overflow" };
      }
      nextBal = cur + ev.amount;
      nextTotal = this.totalBal + ev.amount;
    } else {
      if (cur < ev.amount) {
        return { tag: "insufficient_funds", balance: cur };
      }
      nextBal = cur - ev.amount;
      nextTotal = this.totalBal - ev.amount;
    }
    this.balances.set(ev.account, nextBal);
    this.totalBal = nextTotal;
    this.byId.set(ev.event_id, ev);
    const list = this.history.get(ev.account) ?? [];
    list.push(ev);
    this.history.set(ev.account, list);
    this.acceptedCount += 1;
    return { tag: "accepted", balance: nextBal };
  }

  accountHistory(account: string, limit?: number): LedgerEvent[] {
    const full = this.history.get(account) ?? [];
    if (limit === undefined || limit >= full.length) {
      return full.slice();
    }
    return full.slice(full.length - limit);
  }

  accountCount(): number {
    return this.balances.size;
  }

  totalBalance(): number {
    return this.totalBal;
  }
}
