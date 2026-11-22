// Usage per utility meter, worked out from counter readings.
//
// A meter is a device with a counter of 4 to 7 digits. The counter only goes
// up, and after its highest value (9999 for 4 digits) it starts again at 0.
//
// Rules
//
// 1. The usage between two readings of a device is the new counter minus the
//    old one. When the new counter is lower, the counter has passed its highest
//    value and started again, and the usage is the new counter minus the old
//    one plus the size of the counter's range (10000 for 4 digits).
// 2. A reading that would mean a usage of more than half the counter's range
//    since the last accepted reading is not believable (it is a typing error or
//    a reading of the wrong meter). It is refused as implausible and changes
//    nothing.
// 3. A counter value must fit the device: 0 up to the highest value of its
//    digits. Anything else is refused as out_of_range.
// 4. `swap` replaces the device of a meter with a new one, which may have
//    another number of digits and starts at the counter given. Usage up to the
//    swap stays with the meter. Readings after the swap are readings of the
//    new device.
// 5. Each meter keeps its usage since the last bill and its usage in total.
//    `bill` reports the first for every meter and sets it back to 0.
// 6. `audit` compares the total usage of a meter with the figure from the
//    utility's own records, which is taken as correct. A difference means this
//    program has a fault, and stops it.

export type Reason = "duplicate" | "unknown_meter" | "out_of_range" | "implausible";

export type Outcome = { ok: true } | { ok: false; reason: Reason };

const OK: Outcome = { ok: true };
const refuse = (reason: Reason): Outcome => ({ ok: false, reason });

interface Meter {
  id: string;
  digits: number;
  // Size of the counter's range: 10 to the power of the number of digits.
  range: number;
  lastCounter: number;
  sinceBill: number;
  total: number;
  accepted: number;
  refused: number;
}

export interface MeterSummary {
  id: string;
  total: number;
  accepted: number;
  refused: number;
}

export class AuditError extends Error {}

export class MeterBook {
  private readonly meters = new Map<string, Meter>();

  register(id: string, digits: number, counter: number): Outcome {
    if (this.meters.has(id)) {
      return refuse("duplicate");
    }
    const range = 10 ** digits;
    if (counter >= range) {
      return refuse("out_of_range");
    }
    this.meters.set(id, { id, digits, range, lastCounter: counter, sinceBill: 0, total: 0, accepted: 0, refused: 0 });
    return OK;
  }

  read(id: string, counter: number): Outcome {
    const meter = this.meters.get(id);
    if (meter === undefined) {
      return refuse("unknown_meter");
    }
    if (counter >= 10 ** meter.digits) {
      meter.refused += 1;
      return refuse("out_of_range");
    }
    let usage = counter - meter.lastCounter;
    if (usage < 0) {
      usage += meter.range;
    }
    if (usage * 2 > meter.range) {
      meter.refused += 1;
      return refuse("implausible");
    }
    meter.lastCounter = counter;
    meter.sinceBill += usage;
    meter.total += usage;
    meter.accepted += 1;
    return OK;
  }

  swap(id: string, digits: number, counter: number): Outcome {
    const meter = this.meters.get(id);
    if (meter === undefined) {
      return refuse("unknown_meter");
    }
    if (counter >= 10 ** digits) {
      return refuse("out_of_range");
    }
    meter.digits = digits;
    meter.range = 10 ** digits;
    meter.lastCounter = counter;
    return OK;
  }

  // The usage of every meter since the last bill, in order of meter id. Sets
  // the usage since the last bill back to 0.
  bill(): Array<{ id: string; usage: number }> {
    const result: Array<{ id: string; usage: number }> = [];
    for (const id of [...this.meters.keys()].sort()) {
      const meter = this.meters.get(id);
      if (meter !== undefined) {
        result.push({ id, usage: meter.sinceBill });
        meter.sinceBill = 0;
      }
    }
    return result;
  }

  audit(id: string, recordedTotal: number): Outcome {
    const meter = this.meters.get(id);
    if (meter === undefined) {
      return refuse("unknown_meter");
    }
    if (meter.total !== recordedTotal) {
      throw new AuditError(`audit failed for ${id}: this program has ${meter.total}, the utility's records have ${recordedTotal}`);
    }
    return OK;
  }

  summaries(): MeterSummary[] {
    return [...this.meters.keys()].sort().map((id) => {
      const meter = this.meters.get(id);
      return { id, total: meter?.total ?? 0, accepted: meter?.accepted ?? 0, refused: meter?.refused ?? 0 };
    });
  }
}
