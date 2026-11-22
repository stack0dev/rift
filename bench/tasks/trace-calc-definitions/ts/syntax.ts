// The syntax of the calculator language: tokens, the expression tree, and the
// parser.
//
//   expression  :=  term (("+" | "-") term)*
//   term        :=  factor (("*" | "/" | "%") factor)*
//   factor      :=  "-" factor | primary
//   primary     :=  number | name | name "(" [expression ("," expression)*] ")" | "(" expression ")"
//
// A number is a run of digits. A name starts with a letter and continues with
// letters, digits and "_".

export type Expr =
  | { kind: "number"; value: number }
  | { kind: "name"; name: string }
  | { kind: "negate"; operand: Expr }
  | { kind: "binary"; op: "+" | "-" | "*" | "/" | "%"; left: Expr; right: Expr }
  | { kind: "call"; name: string; args: Expr[] };

export type Statement =
  | { kind: "let"; name: string; value: Expr }
  | { kind: "fn"; name: string; params: string[]; body: Expr }
  | { kind: "print"; value: Expr }
  | { kind: "unset"; name: string };

export class SyntaxError_ extends Error {}

type Token =
  | { kind: "number"; value: number }
  | { kind: "name"; name: string }
  | { kind: "symbol"; text: string };

const SYMBOLS = "+-*/%(),=";

export function tokenize(text: string): Token[] {
  const tokens: Token[] = [];
  let i = 0;
  while (i < text.length) {
    const ch = text[i];
    if (ch === " " || ch === "\t") {
      i += 1;
    } else if (ch >= "0" && ch <= "9") {
      let j = i;
      while (j < text.length && text[j] >= "0" && text[j] <= "9") {
        j += 1;
      }
      tokens.push({ kind: "number", value: Number(text.slice(i, j)) });
      i = j;
    } else if (/[A-Za-z]/.test(ch)) {
      let j = i;
      while (j < text.length && /[A-Za-z0-9_]/.test(text[j])) {
        j += 1;
      }
      tokens.push({ kind: "name", name: text.slice(i, j) });
      i = j;
    } else if (SYMBOLS.includes(ch)) {
      tokens.push({ kind: "symbol", text: ch });
      i += 1;
    } else {
      throw new SyntaxError_(`unexpected character "${ch}"`);
    }
  }
  return tokens;
}

class Parser {
  private readonly tokens: Token[];
  private position = 0;

  constructor(tokens: Token[]) {
    this.tokens = tokens;
  }

  private peek(): Token | undefined {
    return this.tokens[this.position];
  }

  private isSymbol(text: string): boolean {
    const token = this.peek();
    return token !== undefined && token.kind === "symbol" && token.text === text;
  }

  private takeSymbol(text: string): void {
    if (!this.isSymbol(text)) {
      throw new SyntaxError_(`expected "${text}"`);
    }
    this.position += 1;
  }

  takeName(): string {
    const token = this.peek();
    if (token === undefined || token.kind !== "name") {
      throw new SyntaxError_("expected a name");
    }
    this.position += 1;
    return token.name;
  }

  atEnd(): boolean {
    return this.position >= this.tokens.length;
  }

  expression(): Expr {
    let left = this.term();
    while (this.isSymbol("+") || this.isSymbol("-")) {
      const op = this.isSymbol("+") ? "+" : "-";
      this.position += 1;
      left = { kind: "binary", op, left, right: this.term() };
    }
    return left;
  }

  private term(): Expr {
    let left = this.factor();
    while (this.isSymbol("*") || this.isSymbol("/") || this.isSymbol("%")) {
      const op = this.isSymbol("*") ? "*" : this.isSymbol("/") ? "/" : "%";
      this.position += 1;
      left = { kind: "binary", op, left, right: this.factor() };
    }
    return left;
  }

  private factor(): Expr {
    if (this.isSymbol("-")) {
      this.position += 1;
      return { kind: "negate", operand: this.factor() };
    }
    return this.primary();
  }

  private primary(): Expr {
    const token = this.peek();
    if (token === undefined) {
      throw new SyntaxError_("unexpected end of line");
    }
    if (token.kind === "number") {
      this.position += 1;
      return { kind: "number", value: token.value };
    }
    if (token.kind === "name") {
      this.position += 1;
      if (!this.isSymbol("(")) {
        return { kind: "name", name: token.name };
      }
      this.position += 1;
      const args: Expr[] = [];
      if (!this.isSymbol(")")) {
        args.push(this.expression());
        while (this.isSymbol(",")) {
          this.position += 1;
          args.push(this.expression());
        }
      }
      this.takeSymbol(")");
      return { kind: "call", name: token.name, args };
    }
    if (token.text === "(") {
      this.position += 1;
      const inner = this.expression();
      this.takeSymbol(")");
      return inner;
    }
    throw new SyntaxError_(`unexpected "${token.text}"`);
  }

  parameters(): string[] {
    this.takeSymbol("(");
    const params: string[] = [];
    if (!this.isSymbol(")")) {
      params.push(this.takeName());
      while (this.isSymbol(",")) {
        this.position += 1;
        params.push(this.takeName());
      }
    }
    this.takeSymbol(")");
    return params;
  }

  equals(): void {
    this.takeSymbol("=");
  }
}

// Parses one line. Raises SyntaxError_ when the line is not a statement.
export function parseStatement(line: string): Statement {
  const parser = new Parser(tokenize(line));
  const keyword = parser.takeName();
  let statement: Statement;
  if (keyword === "let") {
    const name = parser.takeName();
    parser.equals();
    statement = { kind: "let", name, value: parser.expression() };
  } else if (keyword === "fn") {
    const name = parser.takeName();
    const params = parser.parameters();
    parser.equals();
    statement = { kind: "fn", name, params, body: parser.expression() };
  } else if (keyword === "print") {
    statement = { kind: "print", value: parser.expression() };
  } else if (keyword === "unset") {
    statement = { kind: "unset", name: parser.takeName() };
  } else {
    throw new SyntaxError_(`unknown statement "${keyword}"`);
  }
  if (!parser.atEnd()) {
    throw new SyntaxError_("unexpected text after the statement");
  }
  return statement;
}
