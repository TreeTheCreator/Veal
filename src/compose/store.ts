// Per-pane compose bar state (plan-24), keyed by session key so it outlives a
// Restart remount. In memory only: an unsent draft is gone after a restart.
import { create } from "zustand";
import type { Override } from "./model";

export type Where = "term" | "bar";

export interface Compose {
  draft: string;
  override: Override;
  /** Where the pane's input was last, so focusing the pane returns there. */
  lastFocus: Where;
}

export const EMPTY: Compose = { draft: "", override: null, lastFocus: "term" };

interface ComposeState {
  byKey: Map<string, Compose>;
  setDraft(key: string, draft: string): void;
  setOverride(key: string, override: Override): void;
  setLastFocus(key: string, where: Where): void;
  /** The pane closed. */
  drop(key: string): void;
}

export const useCompose = create<ComposeState>((set, get) => {
  const patch = (key: string, p: Partial<Compose>) => {
    const had = get().byKey.get(key) ?? EMPTY;
    if (Object.entries(p).every(([k, v]) => had[k as keyof Compose] === v)) return;
    set({ byKey: new Map(get().byKey).set(key, { ...had, ...p }) });
  };
  return {
    byKey: new Map(),
    setDraft: (key, draft) => patch(key, { draft }),
    setOverride: (key, override) => patch(key, { override }),
    setLastFocus: (key, lastFocus) => patch(key, { lastFocus }),
    drop(key) {
      if (!get().byKey.has(key)) return;
      const byKey = new Map(get().byKey);
      byKey.delete(key);
      set({ byKey });
    },
  };
});
