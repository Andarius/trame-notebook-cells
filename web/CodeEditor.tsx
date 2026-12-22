import * as webApi from "@trame/web-api";
import { CodeMirrorEditor } from "./CodeMirrorEditor";
import { NativeEditor } from "./NativeEditor";

export type CodeEditorProps = {
  cellId: string;
  value: string;
  onChange: (v: string) => void;
  onBlur: () => void;
  onRun: () => void;
  onRunNext: () => void;
  onEscape: () => void;
  placeholder?: string;
};

// only the desktop app has a native editor, and no DOM for CodeMirror
export const CodeEditor = "CodeInput" in webApi ? NativeEditor : CodeMirrorEditor;
