// Agents that agents started (plan-21): each one's row from the daemon, kept
// for the pane badge, the toast and placement. Runtime only: on a reload the
// rows come back from `agents_list`.
import { create } from "zustand";
import type { WorktreeInfo } from "../pty";

/** Mirrors `AgentStateKind` in core/src/protocol.rs. */
export type AgentState = "starting" | "working" | "blocked" | "idle" | "exited" | "unknown";
/** Mirrors `Level`: loosest first. */
export type Level = "bypass" | "accept-edits" | "plan" | "default";
export type Split = "right" | "down";

/** One row of `agent_list`, as the daemon sends it. */
export interface AgentInfo {
  key: string;
  name: string | null;
  kind: string | null;
  state: AgentState;
  quiet: boolean;
  mode: Level;
  /** The parent's session key while it runs. */
  parent: string | null;
  /** The parent's name, or key, once it has ended. */
  parent_ended: string | null;
  worktree: string | null;
}

export const LEVEL_LABEL: Record<Level, string> = {
  bypass: "bypass",
  "accept-edits": "accept edits",
  plan: "plan",
  default: "default",
};

interface AgentsState {
  byKey: Map<string, AgentInfo>;
  /** What the parent was called while it ran: the badge keeps it after. */
  parentLabels: Map<string, string>;
  set(info: AgentInfo, parentLabel?: string): void;
  seed(rows: AgentInfo[]): void;
  forget(key: string): void;
}

export const useAgents = create<AgentsState>((set, get) => ({
  byKey: new Map(),
  parentLabels: new Map(),

  set(info, parentLabel) {
    const s = get();
    const byKey = new Map(s.byKey).set(info.key, info);
    const parentLabels =
      parentLabel && !s.parentLabels.has(info.key) ? new Map(s.parentLabels).set(info.key, parentLabel) : s.parentLabels;
    set({ byKey, parentLabels });
  },

  seed(rows) {
    const byKey = new Map(get().byKey);
    for (const r of rows) byKey.set(r.key, r);
    set({ byKey });
  },

  forget(key) {
    const s = get();
    if (!s.byKey.has(key)) return;
    const byKey = new Map(s.byKey);
    byKey.delete(key);
    set({ byKey });
  },
}));

/**
 * The badge on a child's pane (plan-21 section 6): who started it, whether
 * that one has ended, and the permission level it got. Null for a pane no
 * agent started.
 */
export function badgeText(info: AgentInfo | undefined, parentLabel: string | undefined): string | null {
  if (!info || (!info.parent && !info.parent_ended)) return null;
  const who = parentLabel ?? (info.parent_ended && !isKey(info.parent_ended) ? info.parent_ended : "an agent");
  const ended = info.parent ? "" : " (ended)";
  return `started by ${who}${ended} · ${LEVEL_LABEL[info.mode]}`;
}

/** The toast when an agent starts a child. */
export function startedToast(info: AgentInfo, parentLabel: string | undefined): string {
  const name = info.name ?? "an agent";
  const kind = info.kind ? ` (${info.kind})` : "";
  return `${parentLabel ?? "An agent"} started ${name}${kind}`;
}

const isKey = (s: string) => /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(s);

/** What removing a worktree costs, in words. */
export function removalCost(w: WorktreeInfo): string {
  const parts: string[] = [];
  if (w.dirty.length) {
    parts.push(`${w.dirty.length} uncommitted file${w.dirty.length === 1 ? "" : "s"} will be lost`);
  }
  if (w.ahead) {
    parts.push(`${w.ahead} commit${w.ahead === 1 ? "" : "s"} stay on branch ${w.branch}`);
  }
  return parts.length ? `${parts.join("; ")}.` : "Nothing in it is lost.";
}
