// A sheet of cells holding whole numbers.
//
// Rules
//
// 1. A cell has a name and a definition. A definition is a number; or an
//    operation (add, sub, mul, min, max) on two cells; or the sum of one or
//    more cells. A cell may be named more than once in a definition.
// 2. Defining a cell that exists replaces its definition.
// 3. Every cell named in a definition must exist (unknown_cell).
// 4. No cell may depend on itself, directly or through other cells. A
//    definition that would make it so is refused (cycle).
// 5. A refused definition changes nothing.
// 6. The value of a cell with an operation or a sum is what the operation
//    gives for the present values of the cells it names. This holds for every
//    cell at all times: after any definition, every cell that depends on the
//    changed cell, directly or through other cells, has its new value.
//
// Each cell carries its value, so that reading a cell needs no calculation.
// After a definition only the cells that depend on the changed cell are worked
// out again. `recalculateAll` works every value out from the definitions alone;
// the carried values must always agree with it.

export type Operation = "add" | "sub" | "mul" | "min" | "max";

export type Definition =
  | { kind: "number"; value: number }
  | { kind: "operation"; operation: Operation; left: string; right: string }
  | { kind: "sum"; cells: string[] };

export interface Cell {
  name: string;
  definition: Definition;
  value: number;
}

export type Sheet = Cell[];

export type DefineResult = { ok: true; sheet: Sheet } | { ok: false; reason: "unknown_cell" | "cycle" };

function listed(list: string[], item: string): boolean {
  for (const entry of list) {
    if (entry === item) {
      return true;
    }
  }
  return false;
}

// The cells a definition names.
export function inputsOf(definition: Definition): string[] {
  switch (definition.kind) {
    case "number":
      return [];
    case "operation":
      return [definition.left, definition.right];
    case "sum":
      return definition.cells;
  }
}

export function has(sheet: Sheet, name: string): boolean {
  for (const cell of sheet) {
    if (cell.name === name) {
      return true;
    }
  }
  return false;
}

// The carried value of a cell; 0 for a cell that does not exist.
export function valueOf(sheet: Sheet, name: string): number {
  for (const cell of sheet) {
    if (cell.name === name) {
      return cell.value;
    }
  }
  return 0;
}

function evaluate(sheet: Sheet, definition: Definition): number {
  switch (definition.kind) {
    case "number":
      return definition.value;
    case "operation": {
      const left = valueOf(sheet, definition.left);
      const right = valueOf(sheet, definition.right);
      switch (definition.operation) {
        case "add":
          return left + right;
        case "sub":
          return left - right;
        case "mul":
          return left * right;
        case "min":
          return left < right ? left : right;
        case "max":
          return left > right ? left : right;
      }
      break;
    }
    case "sum": {
      let total = 0;
      for (const name of definition.cells) {
        total += valueOf(sheet, name);
      }
      return total;
    }
  }
  return 0;
}

// The cells whose definition names the given cell, in the order of the sheet.
function directDependents(sheet: Sheet, name: string): string[] {
  return sheet.filter((cell) => listed(inputsOf(cell.definition), name)).map((cell) => cell.name);
}

// Whether `from` depends on `target`, directly or through other cells, with the
// definitions of the sheet.
function dependsOn(sheet: Sheet, from: string, target: string): boolean {
  let seen: string[] = [];
  let pending: string[] = [from];
  while (pending.length > 0) {
    const current = pending[0];
    pending = pending.slice(1);
    if (listed(seen, current)) {
      continue;
    }
    seen = [...seen, current];
    for (const cell of sheet) {
      if (cell.name !== current) {
        continue;
      }
      for (const input of inputsOf(cell.definition)) {
        if (input === target) {
          return true;
        }
        pending = [...pending, input];
      }
    }
  }
  return false;
}

function withValue(sheet: Sheet, name: string, value: number): Sheet {
  return sheet.map((cell) => (cell.name === name ? { name, definition: cell.definition, value } : cell));
}

// Works out again the cells that depend on the changed cell.
function refreshDependents(sheet: Sheet, changed: string): Sheet {
  // First find every cell that depends on the changed one, at any distance.
  let affected: string[] = [];
  let pending: string[] = directDependents(sheet, changed);
  while (pending.length > 0) {
    const name = pending[0];
    pending = pending.slice(1);
    if (listed(affected, name)) {
      continue;
    }
    affected = [...affected, name];
    pending = [...pending, ...directDependents(sheet, name)];
  }
  // Then work them out so that each comes after every affected cell it names.
  let result = sheet;
  let waiting = affected;
  while (waiting.length > 0) {
    let progressed = false;
    for (const cell of sheet) {
      if (!listed(waiting, cell.name)) {
        continue;
      }
      let ready = true;
      for (const input of inputsOf(cell.definition)) {
        if (listed(waiting, input)) {
          ready = false;
        }
      }
      if (ready) {
        result = withValue(result, cell.name, evaluate(result, cell.definition));
        const finished = cell.name;
        waiting = waiting.filter((name) => name !== finished);
        progressed = true;
      }
    }
    if (!progressed) {
      break;
    }
  }
  return result;
}

export function define(sheet: Sheet, name: string, definition: Definition): DefineResult {
  const inputs = inputsOf(definition);
  for (const input of inputs) {
    if (input !== name && !has(sheet, input)) {
      return { ok: false, reason: "unknown_cell" };
    }
  }
  for (const input of inputs) {
    if (input === name || dependsOn(sheet, input, name)) {
      return { ok: false, reason: "cycle" };
    }
  }
  const cell: Cell = { name, definition, value: evaluate(sheet, definition) };
  const placed = has(sheet, name) ? sheet.map((existing) => (existing.name === name ? cell : existing)) : [...sheet, cell];
  return { ok: true, sheet: refreshDependents(placed, name) };
}

// Every value worked out from the definitions alone. Returns the cells in the
// order of the sheet with their values worked out afresh.
export function recalculateAll(sheet: Sheet): Sheet {
  let done: string[] = [];
  let result = sheet;
  while (done.length < sheet.length) {
    for (const cell of sheet) {
      if (listed(done, cell.name)) {
        continue;
      }
      let ready = true;
      for (const input of inputsOf(cell.definition)) {
        if (!listed(done, input)) {
          ready = false;
        }
      }
      if (ready) {
        result = withValue(result, cell.name, evaluate(result, cell.definition));
        done = [...done, cell.name];
      }
    }
  }
  return result;
}
