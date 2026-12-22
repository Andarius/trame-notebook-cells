// Jupyter-style command mode shared by a page's cells: which cell is selected, and moving focus.
import { store } from "./store";

const selected = store<string | null>(null);

// The desktop app has no DOM to query: there, cells and their editors register themselves.
export type HostElement = { focus(): void; getBoundingClientRect(): { top: number } };
const dom = typeof document !== "undefined";
const cells = new Map<string, HostElement>();
const editors = new Map<string, HostElement>();
let editing: string | null = null;

function register(map: Map<string, HostElement>, id: string, el: HostElement | null) {
  if (el) map.set(id, el);
  return () => {
    if (map.get(id) === el) map.delete(id);
  };
}
export const registerCellElement = (id: string, el: HostElement | null) => register(cells, id, el);
export const registerEditor = (id: string, el: HostElement | null) => register(editors, id, el);

/** A native editor took or lost the keyboard. */
export function editorFocus(id: string, on: boolean) {
  if (on) selected.set(id);
  if (on || editing === id) editing = on ? id : null;
}

export function selectCell(id: string | null) {
  selected.set(id);
  // a click in a native editor reaches its cell too: the editor keeps the keyboard
  if (id) requestAnimationFrame(() => editing !== id && cellEl(id)?.focus());
}

/** Mark the cell current without moving focus (its editor just took it). */
export const markCell = (id: string) => selected.set(id);

export const useSelectedCell = selected.use;

/** The mounted cells, top to bottom. */
export function pageOrder(): string[] {
  if (dom) return [...document.querySelectorAll<HTMLElement>("[data-cell-id]")].map((el) => el.dataset.cellId ?? "");
  // equal before the first layout: they stay in mount order
  const top = new Map([...cells].map(([id, el]) => [id, el.getBoundingClientRect().top]));
  return [...top.keys()].sort((a, b) => top.get(a)! - top.get(b)!);
}
const cellEl = (id: string): HostElement | null | undefined =>
  dom ? document.querySelector<HTMLElement>(`[data-cell-id="${CSS.escape(id)}"]`) : cells.get(id);
const editorEl = (id: string): HostElement | null | undefined =>
  dom ? document.querySelector<HTMLElement>(`[data-cell-id="${CSS.escape(id)}"] .cm-content`) : editors.get(id);

/** Edit mode: focus the cell's editor. */
export function editCell(id: string) {
  selected.set(id);
  requestAnimationFrame(() => editorEl(id)?.focus());
}

/** The cell id `step` cells away in page order, or null past either end. */
export function neighbourCell(id: string, step: number): string | null {
  const ids = pageOrder();
  const at = ids.indexOf(id);
  return at < 0 ? null : ids[at + step] ?? null;
}

// What the page toolbar can ask of each mounted cell.
type CellActions = { run: () => Promise<void>; clear: () => void };
const actions = new Map<string, CellActions>();

/** A cell offers its run/clear to the toolbar; returns the unregister. */
export function registerCell(id: string, a: CellActions) {
  actions.set(id, a);
  return () => {
    if (actions.get(id) === a) actions.delete(id);
  };
}

const nextFrame = () => new Promise((r) => requestAnimationFrame(r));

/** Runs every cell top to bottom, one at a time; `cancelled` stops between cells. */
export async function runAll(cancelled: () => boolean) {
  for (const id of pageOrder()) {
    if (cancelled()) return;
    await actions.get(id)?.run();
    await nextFrame(); // the cell's result patch re-renders the next cell's closure
  }
}

export async function clearAll() {
  for (const id of pageOrder()) {
    actions.get(id)?.clear();
    await nextFrame(); // each clear patches the page; the next must see it
  }
}
