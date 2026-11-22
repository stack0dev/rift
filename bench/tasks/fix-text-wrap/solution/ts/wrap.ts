// Word wrapping for plain text.
//
// Rules
//
// 1. The text is a sequence of paragraphs. Paragraphs are separated by one or more
//    blank lines; a line that holds only spaces or tabs is blank. Inside a
//    paragraph, words are separated by any run of spaces, tabs and line breaks.
// 2. Every output line is at most `width` characters long. Each line takes as
//    many of the next words as fit, with one space between words. A line may be
//    exactly `width` characters long.
// 3. A word longer than `width` starts on a new line and is cut into pieces of
//    exactly `width` characters; the last piece may be shorter. Words before it
//    stay before it. The last piece starts a line that later words may join if
//    they fit.
// 4. Output paragraphs are separated by exactly one empty line. There is no empty
//    line at the start or the end, no line ends with a space, and a text without
//    words gives no lines at all.
// 5. With `justify`, a line is padded to exactly `width` characters by adding
//    spaces between its words. The extra spaces are shared as evenly as possible,
//    and when they cannot be shared evenly the gaps on the left get one more.
//    The last line of each paragraph is not padded, and neither is a line with
//    only one word.

export interface WrapOptions {
  width: number;
  justify?: boolean;
}

export class WrapError extends Error {}

export function splitParagraphs(text: string): string[][] {
  const paragraphs: string[][] = [];
  let current: string[] = [];
  for (const line of text.split("\n")) {
    const words = line.split(/[ \t\r]+/).filter((word) => word !== "");
    if (words.length === 0) {
      if (current.length > 0) {
        paragraphs.push(current);
        current = [];
      }
    } else {
      current.push(...words);
    }
  }
  if (current.length > 0) {
    paragraphs.push(current);
  }
  return paragraphs;
}

// Breaks the words of one paragraph into lines. Each line is a list of words.
export function breakLines(words: string[], width: number): string[][] {
  const lines: string[][] = [];
  let current: string[] = [];
  let currentLength = 0;

  for (const word of words) {
    if (word.length > width) {
      if (current.length > 0) {
        lines.push(current);
      }
      let rest = word;
      while (rest.length > width) {
        lines.push([rest.slice(0, width)]);
        rest = rest.slice(width);
      }
      current = [rest];
      currentLength = rest.length;
      continue;
    }
    if (current.length === 0) {
      current = [word];
      currentLength = word.length;
    } else if (currentLength + 1 + word.length <= width) {
      current.push(word);
      currentLength += 1 + word.length;
    } else {
      lines.push(current);
      current = [word];
      currentLength = word.length;
    }
  }
  if (current.length > 0) {
    lines.push(current);
  }
  return lines;
}

export function justifyLine(words: string[], width: number): string {
  if (words.length === 1) {
    return words[0];
  }
  const letters = words.reduce((sum, word) => sum + word.length, 0);
  const gaps = words.length - 1;
  const spaces = width - letters;
  const each = Math.floor(spaces / gaps);
  const extra = spaces % gaps;
  let line = "";
  for (let i = 0; i < words.length; i++) {
    line += words[i];
    if (i < gaps) {
      line += " ".repeat(each + (i < extra ? 1 : 0));
    }
  }
  return line;
}

export function wrapText(text: string, options: WrapOptions): string[] {
  const { width } = options;
  if (!Number.isInteger(width) || width < 1) {
    throw new WrapError("width must be a whole number, 1 or more");
  }
  const justify = options.justify === true;
  const paragraphs = splitParagraphs(text);

  const allLines: string[][] = [];
  const paragraphEnds: number[] = [];
  for (const words of paragraphs) {
    allLines.push(...breakLines(words, width));
    paragraphEnds.push(allLines.length);
  }

  const output: string[] = [];
  let paragraph = 0;
  for (let i = 0; i < allLines.length; i++) {
    const isLastLine = i === allLines.length - 1;
    const endsParagraph = i + 1 === paragraphEnds[paragraph];
    if (justify && !endsParagraph) {
      output.push(justifyLine(allLines[i], width));
    } else {
      output.push(allLines[i].join(" "));
    }
    if (i + 1 === paragraphEnds[paragraph]) {
      paragraph += 1;
      if (!isLastLine) {
        output.push("");
      }
    }
  }
  return output;
}
