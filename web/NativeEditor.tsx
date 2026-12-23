// The same cell in Trame's desktop app: its native CodeInput has the highlighting, folding, carets and search,
// and gets the folded imports, kernel completion, cell help and PyCharm keymap from here.
import * as webApi from "@trame/web-api";
import { type ReactElement, type Ref, useEffect, useMemo, useRef, useState } from "react";
import { type Diagnostic, leadingImports, toCodePoints, toUtf16 } from "./analysis";
import { complete, formatCode, inspect, optimizeImports, preferredKernel, useCellKeymap } from "./api";
import { KIND, nameEnd, openParen, plain, signature } from "./cell-help";
import { editorFocus, type HostElement, registerEditor } from "./cell-mode";
import type { CodeEditorProps } from "./CodeEditor";
import { notebookSources, useCellDiagnostics } from "./notebook";
import { toCodeMirrorKey } from "./pycharm-keymap";

type Range = { from: number; to: number };
type State = Range & { value: string };
/** One of the host's commands by name, or our own: true once handled. */
type Command = string | ((state: State) => boolean);
type Input = HostElement & { blur(): void };
type Key = { key: string; shiftKey: boolean; ctrlKey: boolean; metaKey: boolean; preventDefault(): void };
// the desktop app's web API only (crates/trame-desktop/ui/src/plugins/web-api-code.tsx in Trame)
const { CodeInput } = webApi as unknown as {
  CodeInput: (props: {
    id: string;
    ref: Ref<Input>;
    value: string;
    language: string;
    placeholder: string;
    marks: Diagnostic[];
    folds: Range[];
    foldedAtStart: Range[];
    keymap: Record<string, Command>;
    tip: string | null;
    onTip: (tip: string | null) => void;
    complete: (at: { value: string; pos: number; explicit: boolean }) => Promise<Range & { options: { label: string; type?: string; detail?: string }[] } | null>;
    onChange: (value: string) => void;
    onFocus: () => void;
    onBlur: () => void;
    onKeyDown: (e: Key) => void;
  }) => ReactElement;
};

// PyCharm actions → the host's commands
const NATIVE: Record<string, string> = {
  CommentByLineComment: "toggleLineComment", CommentByBlockComment: "toggleLineComment",
  EditorDuplicate: "copyLineDown", EditorDuplicateLines: "copyLineDown", EditorDuplicateUp: "copyLineUp",
  EditorDeleteLine: "deleteLine", MoveLineUp: "moveLineUp", MoveLineDown: "moveLineDown",
  MoveStatementUp: "moveLineUp", MoveStatementDown: "moveLineDown", EditorSelectWord: "extendSelection",
  EditorSelectLine: "selectLine", EditorIndentSelection: "indentMore", EditorUnindentSelection: "indentLess",
  EditorStartNewLine: "insertBlankLine", EditorJoinLines: "joinLines", EditorToggleCase: "toggleCase",
  EditorMatchBrace: "matchBrace", CollapseRegion: "foldCode", ExpandRegion: "unfoldCode", CodeCompletion: "startCompletion",
  SelectNextOccurrence: "selectNextOccurrence", SelectAllOccurrences: "selectAllOccurrences",
  EditorCloneCaretAbove: "addCaretAbove", EditorCloneCaretBelow: "addCaretBelow",
  Find: "openSearch", Replace: "openSearch", FindNext: "findNext", FindPrevious: "findPrevious",
};

export function NativeEditor({ cellId, value, onChange, onBlur, onRun, onRunNext, onEscape, placeholder = "python…" }: CodeEditorProps) {
  const input = useRef<Input | null>(null);
  const diagnostics = useCellDiagnostics(cellId);
  const imported = useCellKeymap();
  const [tip, setTip] = useState<string | null>(null);
  // an answer computed on an older text is dropped
  const latest = useRef(value);
  latest.current = value;
  useEffect(() => registerEditor(cellId, input.current), [cellId]);

  // PyCharm opens a file with its leading imports folded to `import ...`
  const imports = useMemo(() => {
    const r = leadingImports(value);
    return r ? [{ from: r.from + (value.startsWith("from", r.from) ? 4 : 6), to: r.to }] : [];
    // oxlint-disable-next-line react-hooks/exhaustive-deps -- the cell's text when it opened
  }, []);

  const help = (code: string, at: number, text: (doc: string) => string) => {
    const kernel = preferredKernel();
    if (!kernel) return setTip("no kernel: run a cell first");
    inspect(kernel, code, toCodePoints(code, at))
      .then((r) => latest.current === code && setTip(r.found && r.text ? text(r.text) : "no documentation found"))
      .catch((e: Error) => setTip(e.message));
  };
  const replace = (code: string, next: Promise<string>) => {
    next.then((text) => text !== code && latest.current === code && onChange(text)).catch((e: Error) => setTip(e.message));
  };
  const actions: Record<string, (state: State) => boolean> = {
    ReformatCode: (s) => (replace(s.value, formatCode(s.value)), true),
    OptimizeImports: (s) => {
      const { ids, cells } = notebookSources();
      const index = ids.indexOf(cellId);
      if (index < 0) return false;
      cells[index] = s.value;
      return replace(s.value, optimizeImports(cells, index)), true;
    },
    QuickJavaDoc: (s) => {
      const end = nameEnd(s.value, s.to);
      if (end != null) help(s.value, end, plain);
      return true;
    },
    ParameterInfo: (s) => {
      const paren = openParen(s.value, s.to);
      if (paren == null) return false;
      return help(s.value, paren, signature), true;
    },
  };
  // PyCharm's defaults for the cell-help actions, then the imported keymap's own keys
  const keymap: Record<string, Command> = {
    "Mod-Alt-l": actions.ReformatCode, "Mod-Alt-o": actions.OptimizeImports,
    "Ctrl-q": actions.QuickJavaDoc, F1: actions.QuickJavaDoc, "Mod-p": actions.ParameterInfo,
  };
  for (const [action, strokes] of Object.entries(imported?.actions ?? {})) {
    const command = NATIVE[action] ?? actions[action];
    if (!command) continue;
    for (const stroke of strokes) {
      const key = toCodeMirrorKey(stroke);
      if (key && !(key in keymap)) keymap[key] = command;
    }
  }

  return (
    <CodeInput
      id={`cell-editor-${cellId}`}
      ref={input}
      value={value}
      language="python"
      placeholder={placeholder}
      marks={diagnostics?.source === value ? diagnostics.items : []}
      folds={imports}
      foldedAtStart={imports}
      keymap={keymap}
      tip={tip}
      onTip={setTip}
      complete={async ({ value: code, pos, explicit }) => {
        const kernel = preferredKernel();
        if (!kernel || (!explicit && !/[\w.]$/.test(code.slice(0, pos)))) return null;
        // a busy kernel, or no kernel yet
        const r = await complete(kernel, code, toCodePoints(code, pos)).catch(() => null);
        if (!r?.matches.length) return null;
        return {
          from: toUtf16(code, r.from),
          to: toUtf16(code, r.to),
          options: r.matches.map((m) => ({ label: m.text, type: KIND[m.type ?? ""], detail: m.signature || undefined })),
        };
      }}
      onChange={(next) => {
        setTip(null);
        onChange(next);
      }}
      onFocus={() => editorFocus(cellId, true)}
      onBlur={() => {
        editorFocus(cellId, false);
        onBlur();
      }}
      onKeyDown={(e) => {
        const run = e.key === "Enter" && (e.ctrlKey || e.metaKey) ? onRun : e.key === "Enter" && e.shiftKey ? onRunNext : null;
        if (run) {
          e.preventDefault();
          run();
        } else if (e.key === "Escape" && !tip) {
          e.preventDefault();
          input.current?.blur();
          onEscape();
        }
      }}
    />
  );
}
