// Runs statements of the calculator language.
//
//   let <name> = <expression>          sets a variable (again, if it exists)
//   fn <name>(<parameters>) = <expression>   defines a function (again, if it exists)
//   print <expression>                 prints a value
//   unset <name>                       removes a variable
//
// Values are whole numbers. "/" divides and drops the fraction (7 / 2 is 3,
// -7 / 2 is -3). "%" is the remainder of that division (-7 % 2 is -1). The
// built-in functions are min(a, b), max(a, b) and abs(a).
//
// Rules
//
// 1. An expression in a let or a print may use the variables that exist at that
//    moment and the functions defined at that moment. A name that is not a
//    variable is unknown_name; a call to something that is not a function is
//    unknown_function; a call with the wrong number of arguments is wrong_arity.
// 2. A function is checked when it is defined, not when it is called. Its body
//    may use its own parameters, the variables that exist at the moment of the
//    definition, the built-in functions, and the functions defined before it.
//    It may not call itself. Any other name, any other call, or a call with the
//    wrong number of arguments refuses the definition with the same codes as in
//    rule 1. Two parameters with the same name refuse it with
//    duplicate_parameter.
// 3. A definition that is refused defines nothing: if the name had an earlier
//    definition, that one stays; if not, the name stays undefined.
// 4. A function may not be defined again while the body of another function
//    calls it (in_use), and a variable may not be unset while the body of a
//    function uses it (in_use). A parameter of the same name does not count as
//    a use of the variable. Unsetting a variable that does not exist is
//    unknown_name.
// 5. Rules 2 to 4 mean that a call of a defined function can fail in one way
//    only: a division by zero (division_by_zero). The same goes for let and
//    print. A statement that fails changes nothing and prints its error.
// 6. A variable used in a function body is read when the function is called,
//    so a later `let` of that variable changes what the function returns.
// 7. A line that is not a statement is a syntax error.
//
// Every error is reported as "<line>: error <code>".

import type { Expr, Statement } from "./syntax.ts";

export type ErrorCode =
  | "syntax" | "unknown_name" | "unknown_function" | "wrong_arity" | "duplicate_parameter"
  | "in_use" | "division_by_zero";

export class RunError extends Error {
  readonly code: ErrorCode;

  constructor(code: ErrorCode) {
    super(code);
    this.code = code;
  }
}

interface FunctionDef {
  name: string;
  params: string[];
  body: Expr;
}

const BUILTIN_ARITY = new Map<string, number>([["min", 2], ["max", 2], ["abs", 1]]);

// Calls visit for every node of the expression.
function walk(expr: Expr, visit: (node: Expr) => void): void {
  visit(expr);
  switch (expr.kind) {
    case "negate":
      walk(expr.operand, visit);
      break;
    case "binary":
      walk(expr.left, visit);
      walk(expr.right, visit);
      break;
    case "call":
      for (const arg of expr.args) {
        walk(arg, visit);
      }
      break;
    default:
      break;
  }
}

export class Interpreter {
  private readonly variables = new Map<string, number>();
  private readonly functions = new Map<string, FunctionDef>();

  // Checks the names and calls of an expression (rules 1 and 2). `locals` are
  // parameter names; `self` is the function being defined, if any.
  private check(expr: Expr, locals: string[], self: string | undefined): void {
    walk(expr, (node) => {
      if (node.kind === "name") {
        if (!locals.includes(node.name) && !this.variables.has(node.name)) {
          throw new RunError("unknown_name");
        }
      } else if (node.kind === "call") {
        const builtin = BUILTIN_ARITY.get(node.name);
        const defined = node.name === self ? undefined : this.functions.get(node.name);
        const arity = builtin ?? defined?.params.length;
        if (arity === undefined) {
          throw new RunError("unknown_function");
        }
        if (arity !== node.args.length) {
          throw new RunError("wrong_arity");
        }
      }
    });
  }

  // The variables (not parameters) that a function body reads.
  private variablesUsedBy(def: FunctionDef): Set<string> {
    const used = new Set<string>();
    walk(def.body, (node) => {
      if (node.kind === "name" && !def.params.includes(node.name)) {
        used.add(node.name);
      }
    });
    return used;
  }

  private functionsCalledBy(def: FunctionDef): Set<string> {
    const called = new Set<string>();
    walk(def.body, (node) => {
      if (node.kind === "call") {
        called.add(node.name);
      }
    });
    return called;
  }

  private evaluate(expr: Expr, locals: Map<string, number>): number {
    switch (expr.kind) {
      case "number":
        return expr.value;
      case "name": {
        const value = locals.get(expr.name) ?? this.variables.get(expr.name);
        if (value === undefined) {
          throw new Error(`internal error: no value for "${expr.name}"`);
        }
        return value;
      }
      case "negate":
        return -this.evaluate(expr.operand, locals);
      case "binary": {
        const left = this.evaluate(expr.left, locals);
        const right = this.evaluate(expr.right, locals);
        switch (expr.op) {
          case "+":
            return left + right;
          case "-":
            return left - right;
          case "*":
            return left * right;
          case "/":
          case "%": {
            if (right === 0) {
              throw new RunError("division_by_zero");
            }
            const quotient = Math.trunc(left / right);
            return expr.op === "/" ? quotient : left - quotient * right;
          }
        }
        break;
      }
      case "call": {
        const args = expr.args.map((arg) => this.evaluate(arg, locals));
        if (expr.name === "min") {
          return Math.min(args[0], args[1]);
        }
        if (expr.name === "max") {
          return Math.max(args[0], args[1]);
        }
        if (expr.name === "abs") {
          return Math.abs(args[0]);
        }
        const def = this.functions.get(expr.name);
        if (def === undefined) {
          throw new Error(`internal error: no function "${expr.name}"`);
        }
        const frame = new Map<string, number>();
        def.params.forEach((param, index) => frame.set(param, args[index]));
        return this.evaluate(def.body, frame);
      }
    }
    throw new Error("internal error: unknown expression");
  }

  // Runs one statement. Returns the value to print, or undefined. Raises
  // RunError for an error in the program being run.
  run(statement: Statement): number | undefined {
    switch (statement.kind) {
      case "let": {
        this.check(statement.value, [], undefined);
        const value = this.evaluate(statement.value, new Map());
        this.variables.set(statement.name, value);
        return undefined;
      }
      case "print":
        this.check(statement.value, [], undefined);
        return this.evaluate(statement.value, new Map());
      case "fn": {
        if (new Set(statement.params).size !== statement.params.length) {
          throw new RunError("duplicate_parameter");
        }
        this.check(statement.body, statement.params, statement.name);
        for (const other of this.functions.values()) {
          if (other.name !== statement.name && this.functionsCalledBy(other).has(statement.name)) {
            throw new RunError("in_use");
          }
        }
        this.functions.set(statement.name, { name: statement.name, params: statement.params, body: statement.body });
        return undefined;
      }
      case "unset": {
        if (!this.variables.has(statement.name)) {
          throw new RunError("unknown_name");
        }
        for (const def of this.functions.values()) {
          if (this.variablesUsedBy(def).has(statement.name)) {
            throw new RunError("in_use");
          }
        }
        this.variables.delete(statement.name);
        return undefined;
      }
    }
  }
}
