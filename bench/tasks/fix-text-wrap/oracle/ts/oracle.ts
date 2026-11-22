import { wrapText, breakLines, justifyLine, splitParagraphs } from "./wrap.ts";

function show(name: string, text: string, width: number, justify: boolean): void {
  console.log(`== ${name} (width ${width}${justify ? ", justify" : ""})`);
  const lines = wrapText(text, { width, justify });
  for (const line of lines) {
    console.log(`|${line}|`);
  }
  const tooLong = lines.filter((line) => line.length > width).length;
  console.log(`lines=${lines.length} too long=${tooLong}`);
}

const fox = "The quick brown fox jumps over the lazy dog and then\nruns back to the den before the rain starts.";
const link = "See https://example.com/a/very/long/path/that/does/not/fit for details.";

show("exact fit", "aaaa bbbbb cc", 10, false);
show("exact fit, three lines", "aaaa bbbbb cc ddddddd e ffffffff g", 10, false);
show("one over", "aaaa bbbbbb cc", 10, false);
show("fox", fox, 20, false);
show("fox", fox, 20, true);
show("fox narrow", fox, 5, false);
show("fox wide", fox, 200, true);
show("long word in the middle", link, 20, false);
show("long word in the middle", link, 20, true);
show("long word first", "abcdefghijklmnopqrstuvwxyz ab cd", 10, false);
show("long word last", "ab cd abcdefghijklmnopqrstuvwxyz", 10, false);
show("long word exact multiple", "xy abcdefghijklmnopqrst uv", 10, false);
show("two long words", "one abcdefghijklm two nopqrstuvwxyzabc three", 6, false);
show("only a long word", "abcdefghijklmnopqrstuvwxy", 10, true);
show("word of exactly the width", "ab abcdefghij cd", 10, false);
show("width 1", "ab c def", 1, false);
show("paragraphs", `${fox}\n\n${link}\n\nShort one.\n\n${fox}`, 24, true);
show("paragraphs", `${fox}\n\n${link}\n\nShort one.\n\n${fox}`, 24, false);
show("many blank lines", "\n\n  \nfirst paragraph here\n\n\n\t\n \nsecond   paragraph\twith\tgaps\n\n\n", 12, false);
show("many blank lines", "\n\n  \nfirst paragraph here\n\n\n\t\n \nsecond   paragraph\twith\tgaps\n\n\n", 12, true);
show("empty", "", 10, true);
show("blank only", " \n\t\n  \n", 10, false);
show("single words", "a\n\nb\n\nc", 10, true);
show("justify uneven", "aa bb cc dd ee ff gg hh ii jj kk ll mm nn oo pp", 11, true);
show("justify two-line paragraphs", "aaa bbb ccc ddd\n\neee fff ggg hhh\n\niii jjj kkk lll", 9, true);
show("justify long word then words", "a b abcdefghijklmnop q r s t u v w x y z", 7, true);

console.log("== parts");
console.log(JSON.stringify(splitParagraphs("a b\nc\n \nd\n\n\ne f")));
console.log(JSON.stringify(breakLines(["aaa", "bbb", "cc", "d"], 6)));
console.log(JSON.stringify(breakLines(["aaa", "bbb", "cc", "d"], 7)));
console.log(JSON.stringify(breakLines([], 7)));
console.log(JSON.stringify(breakLines(["x", "abcdefgh", "y"], 3)));
console.log(`|${justifyLine(["a", "b", "c"], 10)}|`);
console.log(`|${justifyLine(["a", "b", "c", "d"], 10)}|`);
console.log(`|${justifyLine(["solo"], 10)}|`);
console.log(`|${justifyLine(["ab", "cd"], 5)}|`);

console.log("== invalid");
for (const width of [0, -3, 2.5]) {
  try {
    wrapText("a b", { width });
    console.log(`${width}: accepted`);
  } catch {
    console.log(`${width}: refused`);
  }
}
