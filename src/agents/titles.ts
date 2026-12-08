// What each agent is working on, from its terminal title (OSC 0/2). Claude
// Code sets the title to a short summary of the current task, behind a
// spinner glyph; when idle it is just its own name. Runtime only.
import { create } from "zustand";

/** Titles that name the program, not a task. */
const GENERIC = /^(claude( code)?|codex|opencode|gemini|aider|amp|cursor-agent)$/i;

/**
 * The task a terminal title describes, or null when it describes none: a
 * leading spinner/status glyph is dropped, as are program names and shell
 * titles (paths, `pwsh`, `cmd.exe`).
 */
export function taskFromTitle(raw: string): string | null {
  const trimmed = raw.trim();
  if (/^([a-z]:[\\/]|~|\/|\\\\)/i.test(trimmed) || /\.exe$/i.test(trimmed)) return null;
  const t = trimmed.replace(/^[^\p{L}\p{N}]+/u, "").trim();
  if (!t || GENERIC.test(t) || /^(pwsh|powershell|cmd|bash|zsh|sh|fish)$/i.test(t)) return null;
  return t;
}

interface TitleState {
  byKey: Map<string, string>;
  /** From xterm's `onTitleChange`. */
  set(key: string, title: string): void;
  forget(key: string): void;
}

export const useTerminalTitles = create<TitleState>((set, get) => ({
  byKey: new Map(),

  set(key, title) {
    const task = taskFromTitle(title);
    const byKey = get().byKey;
    if ((byKey.get(key) ?? null) === task) return;
    const next = new Map(byKey);
    if (task === null) next.delete(key);
    else next.set(key, task);
    set({ byKey: next });
  },

  forget(key) {
    if (!get().byKey.has(key)) return;
    const next = new Map(get().byKey);
    next.delete(key);
    set({ byKey: next });
  },
}));
