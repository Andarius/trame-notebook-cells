import { expect, test } from "bun:test";
import { nameEnd, openParen, signature } from "./cell-help";

// `|` marks the cursor
const at = (marked: string): [string, number] => [marked.replace("|", ""), marked.indexOf("|")];

test.each([
  ["inside a dotted name", "pd.Dat|aFrame(x)", 12],
  ["right after a name", "pd| + 1", 2],
  ["on nothing", "a + | b", null],
  ["at a line start, after a name's line", "a\n| b", null],
])("nameEnd: %s", (_id, marked, want) => {
  expect(nameEnd(...at(marked))).toBe(want);
});

test.each([
  ["the innermost call", "f(a, g(b|", 6],
  ["past a closed call", "f(g(b), |", 1],
  ["no call", "f(a) |", null],
])("openParen: %s", (_id, marked, want) => {
  expect(openParen(...at(marked))).toBe(want);
});

test.each([
  ["the signature over several lines", "\u001b[0;31mSignature:\u001b[0m\nf(\n  a,\n)\nDocstring: x", "Signature:\nf(\n  a,\n)"],
  ["no signature: the first lines", "Type: int\nb\nc\nd", "Type: int\nb\nc"],
])("signature: %s", (_id, text, want) => {
  expect(signature(text)).toBe(want);
});
