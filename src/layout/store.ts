// Layout state: the split tree plus which pane has focus. Persistence to
// SQLite (reopen where you left off) is step 4.
import { create } from "zustand";
import {
  insert,
  PANE_CAP,
  panes,
  remove,
  setWeights,
  splitBeside,
  type Dir,
  type LayoutNode,
  type PaneNode,
  type Path,
} from "./tree";

interface LayoutState {
  tree: LayoutNode | null;
  focused: number | null;
  nextId: number;
  /** Detected agent per pane id (plan-08); runtime only, never in the snapshot. */
  agents: Map<number, string>;
  /** Returns the new pane's id, or null when the soft cap is reached. */
  addPane(cwd: string): number | null;
  /**
   * A pane for a session that is already running, split beside the pane of
   * `besideSession` (or the focused one). Focus stays where it was (plan-21
   * section 7). Returns the pane's id: an existing one if the session has a
   * pane already, null at the cap.
   */
  addSessionPane(session: string, cwd: string, besideSession: string | null, dir: Dir): number | null;
  closePane(id: number): void;
  /** Close the pane showing `session`, if any. */
  closeSession(session: string): void;
  /** From `pty-agent`: `null` clears. */
  setAgent(id: number, agent: string | null): void;
  focus(id: number): void;
  setWeights(path: Path, index: number, a: number): void;
}

export const useLayout = create<LayoutState>((set, get) => ({
  tree: null,
  focused: null,
  nextId: 1,
  agents: new Map(),

  addPane(cwd) {
    const { tree, nextId } = get();
    if (panes(tree).length >= PANE_CAP) return null;
    const pane: PaneNode = { type: "pane", id: nextId, cwd, session: crypto.randomUUID() };
    set({ tree: insert(tree, pane), focused: nextId, nextId: nextId + 1 });
    return nextId;
  },

  addSessionPane(session, cwd, besideSession, dir) {
    const { tree, nextId, focused } = get();
    const leaves = panes(tree);
    const have = leaves.find((p) => p.session === session);
    if (have) return have.id;
    if (leaves.length >= PANE_CAP) return null;
    const pane: PaneNode = { type: "pane", id: nextId, cwd, session };
    const target = leaves.find((p) => p.session === besideSession)?.id ?? focused;
    const next = target === null ? insert(tree, pane) : splitBeside(tree, target, pane, dir);
    set({ tree: next, focused: focused ?? nextId, nextId: nextId + 1 });
    return nextId;
  },

  closeSession(session) {
    const pane = panes(get().tree).find((p) => p.session === session);
    if (pane) get().closePane(pane.id);
  },

  closePane(id) {
    const { tree, focused, agents } = get();
    const next = remove(tree, id);
    if (next === tree) return;
    const rest = new Map(agents);
    rest.delete(id);
    set({
      tree: next,
      focused: focused === id ? (panes(next)[0]?.id ?? null) : focused,
      agents: rest,
    });
  },

  setAgent(id, agent) {
    const { agents } = get();
    if ((agents.get(id) ?? null) === agent) return;
    const next = new Map(agents);
    if (agent === null) next.delete(id);
    else next.set(id, agent);
    set({ agents: next });
  },

  focus(id) {
    if (get().focused !== id) set({ focused: id });
  },

  setWeights(path, index, a) {
    set({ tree: setWeights(get().tree, path, index, a) });
  },
}));

export const selectPaneCount = (s: LayoutState) => panes(s.tree).length;
