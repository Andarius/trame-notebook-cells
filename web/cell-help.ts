// What both editors do with the kernel's help: completion kinds, IPython's inspect text, the call around the cursor.

/** IPython's completion types as editor ones. */
export const KIND: Record<string, string> = {
  function: "function", class: "class", module: "namespace", keyword: "keyword", instance: "variable",
  statement: "variable", param: "variable", property: "property", path: "text", magic: "keyword",
};

// oxlint-disable-next-line no-control-regex -- ANSI escapes in IPython's inspect text
export const plain = (text: string) => text.replace(/\u001b\[[0-9;?]*[A-Za-z]/g, "");

/** Only the signature lines of IPython's inspect text, for parameter info. */
export function signature(text: string): string {
  const lines = plain(text).split("\n");
  const start = lines.findIndex((l) => /^(Init )?[Ss]ignature:/.test(l));
  if (start < 0) return lines.slice(0, 3).join("\n");
  const end = lines.findIndex((l, i) => i > start && /^[A-Z][\w ]*:/.test(l));
  return lines.slice(start, end < 0 ? undefined : end).join("\n");
}

/** The end of the dotted name around `pos`, where IPython looks the object up. */
export function nameEnd(text: string, pos: number): number | null {
  const after = /^[\w.]*/.exec(text.slice(pos))?.[0].length ?? 0;
  return after || /[\w.]/.test(text[pos - 1] ?? "") ? pos + after : null;
}

/** The unmatched `(` before `pos`: the call whose parameters it is in. */
export function openParen(text: string, pos: number): number | null {
  let depth = 0;
  for (let i = pos - 1; i >= Math.max(0, pos - 2000); i--) {
    if (text[i] === ")") depth++;
    else if (text[i] === "(" && depth-- === 0) return i;
  }
  return null;
}
