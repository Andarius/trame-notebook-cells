import { expect, test } from "bun:test";
import { asNumber, compareCells, isNumeric, parseFrame, shapeNote } from "./dataframe";

test.each([
  ["thousands", "1,234.5", 1234.5],
  ["negative", "-3", -3],
  ["blank", " ", null],
  ["NaN is no value", "NaN", null],
  ["text", "github", null],
])("asNumber: %s", (_id, s, want) => {
  expect(asNumber(s)).toBe(want);
});

test.each([
  ["numbers with a NaN", ["1", "NaN", "2.5"], true],
  ["mixed", ["1", "a"], false],
  ["all blank", ["", "NaN"], false],
])("isNumeric: %s", (_id, values, want) => {
  expect(isNumeric(values)).toBe(want);
});

test.each([
  ["numbers by value", ["10", "9", "100"], 1, ["9", "10", "100"]],
  ["descending", ["10", "9", "100"], -1, ["100", "10", "9"]],
  ["text naturally", ["a10", "a2"], 1, ["a2", "a10"]],
  ["blanks last ascending", ["", "2", "1"], 1, ["1", "2", ""]],
  ["blanks last descending", ["NaN", "1", "2"], -1, ["2", "1", "NaN"]],
] as const)("compareCells: %s", (_id, values, dir, want) => {
  expect([...values].sort((a, b) => compareCells(a, b, dir))).toEqual([...want]);
});

test.each([
  ["html note", "<p>100 rows × 3 columns</p>", [100, 3]],
  ["text repr", "[100 rows x 3 columns]", [100, 3]],
  ["none", "2 rows", null],
])("shapeNote: %s", (_id, text, want) => {
  expect(shapeNote(text)).toEqual(want);
});

// bun has no DOMParser, like the desktop app
const frame = (body: string, head = "<tr><th></th><th>os</th><th>n</th></tr>", note = "") =>
  `<div><style scoped>.dataframe tbody tr th { x: y }</style><table border="1" class="dataframe"><thead>${head}</thead><tbody>${body}</tbody></table>${note}</div>`;
const ROW = "<tr><th>0</th><td>a &amp; <b>b</b> &lt;c&gt;</td><td>1</td></tr>";
test.each([
  ["cells and entities", frame(ROW), { columns: ["os", "n"], indexName: "", index: ["0"], rows: [["a & b <c>", "1"]], shape: [1, 2] }],
  [
    "a named index and a truncated table",
    frame(`${ROW}<tr><th>...</th><td>...</td><td>...</td></tr>`, "<tr><th></th><th>os</th><th>n</th></tr><tr><th>id</th><th></th><th></th></tr>", "<p>90 rows × 2 columns</p>"),
    { columns: ["os", "n"], indexName: "id", index: ["0", "..."], rows: [["a & b <c>", "1"], ["...", "..."]], shape: [90, 2] },
  ],
  ["a MultiIndex spans cells", frame(ROW.replace("<th>", '<th rowspan="2">')), null],
  ["two tables", frame(ROW) + frame(ROW), null],
  ["another table", frame(ROW).replace('class="dataframe"', 'class="x"'), null],
])("parseFrame without a DOM: %s", (_id, html, want) => {
  expect(parseFrame(html)).toEqual(want as ReturnType<typeof parseFrame>);
});
