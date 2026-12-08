// What each agent pane shows about its agent (plan-22): working, waiting for
// you, done, and so on. The daemon sends its state (`agent_state`); `done`
// is worked out here, since only the window knows what the user has looked at.
import { create } from "zustand";
import type { Project } from "../db";
import { panes, type LayoutNode } from "../layout/tree";
import { projectForCwd } from "../projects/store";
import type { AgentState } from "./store";

/**
 * `waiting`: blocked on a permission prompt or a question. `done`: idle after
 * a turn, not looked at since. `ready`: idle with nothing new.
 */
export type Status = "starting" | "working" | "waiting" | "done" | "ready" | "exited" | "unknown";

export const STATUS_LABEL: Record<Status, string> = {
  starting: "starting",
  working: "working",
  waiting: "waiting for you",
  done: "done",
  ready: "ready",
  exited: "exited",
  unknown: "",
};

/** The status after the daemon reports `state`, given the last one. */
export function nextStatus(prev: Status | undefined, state: AgentState): Status {
  switch (state) {
    case "working":
      return "working";
    case "blocked":
      return "waiting";
    case "idle":
      return prev === "working" || prev === "waiting" || prev === "done" ? "done" : "ready";
    default:
      return state;
  }
}

/** The user has looked at the pane: a finished turn is no longer news. */
export function seenStatus(s: Status): Status {
  return s === "done" ? "ready" : s;
}

/** Most urgent first: what a project's sidebar dot shows. */
const URGENCY: Status[] = ["waiting", "done", "working", "starting", "ready", "unknown", "exited"];

/** The most urgent of several panes' statuses; null for none. */
export function projectStatus(list: Status[]): Status | null {
  for (const s of URGENCY) if (list.includes(s)) return s;
  return null;
}

/**
 * For each project with an agent pane (an agent detected, as the dot has
 * always meant): the most urgent status among them and that pane's agent.
 * A pane with no status yet counts as `unknown`.
 */
export function projectStatuses(
  tree: LayoutNode | null,
  projects: Project[],
  agents: Map<number, string>,
  statuses: Map<string, Status>,
): Map<number, { status: Status; agent: string }> {
  const out = new Map<number, { status: Status; agent: string }>();
  for (const p of panes(tree)) {
    const agent = agents.get(p.id);
    const project = agent ? projectForCwd(projects, p.cwd) : null;
    if (!agent || !project) continue;
    const status = statuses.get(p.session) ?? "unknown";
    const had = out.get(project.id);
    if (!had || projectStatus([had.status, status]) === status) out.set(project.id, { status, agent });
  }
  return out;
}

export interface NotifyContext {
  enabled: boolean;
  /** The Veal window has focus. */
  windowFocused: boolean;
  /** The agent's pane is the focused one, in the terminal view. */
  paneFocused: boolean;
}

/**
 * A desktop notification when a turn ends in a question or an answer and the
 * user isn't looking at that pane.
 */
export function shouldNotify(prev: Status | undefined, next: Status, ctx: NotifyContext): boolean {
  if (!ctx.enabled || prev !== "working") return false;
  if (next !== "waiting" && next !== "done") return false;
  return !(ctx.windowFocused && ctx.paneFocused);
}

/** The notification's title and body. */
export function notificationText(agent: string, where: string, next: Status): { title: string; body: string } {
  const title = next === "waiting" ? `${agent} is waiting for you` : `${agent} is done`;
  const body = next === "waiting" ? `In ${where}: it needs an answer or a permission.` : `In ${where}: its turn has ended.`;
  return { title, body };
}

interface StatusState {
  byKey: Map<string, Status>;
  /** Records a state from the daemon; returns the status before and after. */
  apply(key: string, state: AgentState): { prev: Status | undefined; next: Status };
  seed(rows: { key: string; state: AgentState }[]): void;
  seen(key: string): void;
  forget(key: string): void;
}

export const useAgentStatus = create<StatusState>((set, get) => ({
  byKey: new Map(),

  apply(key, state) {
    const prev = get().byKey.get(key);
    const next = nextStatus(prev, state);
    if (next !== prev) set({ byKey: new Map(get().byKey).set(key, next) });
    return { prev, next };
  },

  seed(rows) {
    const byKey = new Map(get().byKey);
    for (const r of rows) byKey.set(r.key, nextStatus(byKey.get(r.key), r.state));
    set({ byKey });
  },

  seen(key) {
    const prev = get().byKey.get(key);
    if (prev && seenStatus(prev) !== prev) set({ byKey: new Map(get().byKey).set(key, seenStatus(prev)) });
  },

  forget(key) {
    if (!get().byKey.has(key)) return;
    const byKey = new Map(get().byKey);
    byKey.delete(key);
    set({ byKey });
  },
}));

/** The pill in a pane's header: its class, text and tooltip. */
export interface Pill {
  status: Status | "error";
  label: string;
  title: string;
}

/**
 * What the pane header shows: the status while an agent is detected, or how
 * an agent's pane program ended (`exitCode` set once it has; null when the
 * code is unknown). Nothing for a plain shell or a state Veal can't read.
 */
export function pillFor(status: Status | undefined, agent: string | null, exitCode: number | null | undefined): Pill | null {
  if (!status) return null;
  if (exitCode !== undefined) {
    if (exitCode !== null && exitCode !== 0) return { status: "error", label: "error", title: `Exited with code ${exitCode}` };
    return { status: "exited", label: "exited", title: "The agent has exited" };
  }
  if (!agent || status === "unknown") return null;
  const title: Record<Status, string> = {
    starting: `${agent} is starting`,
    working: `${agent} is working`,
    waiting: `${agent} is waiting for an answer or a permission`,
    done: `${agent} finished its turn`,
    ready: `${agent} is ready for a prompt`,
    exited: `${agent} has exited`,
    unknown: "",
  };
  return { status, label: STATUS_LABEL[status], title: title[status] };
}

/** One row of the sidebar's agents list. */
export interface AgentRow {
  paneId: number;
  session: string;
  agent: string;
  /** The pinned project's name, or the folder's when it isn't pinned. */
  where: string;
  status: Status;
  /** From the terminal title; null when the agent hasn't named a task. */
  task: string | null;
}

/**
 * Every pane with an agent detected, most urgent first (layout order within
 * a status), for the sidebar's agents list.
 */
export function runningAgents(
  tree: LayoutNode | null,
  projects: Project[],
  agents: Map<number, string>,
  statuses: Map<string, Status>,
  tasks: Map<string, string>,
): AgentRow[] {
  const out: AgentRow[] = [];
  for (const p of panes(tree)) {
    const agent = agents.get(p.id);
    if (!agent) continue;
    const where = projectForCwd(projects, p.cwd)?.name ?? (p.cwd.split(/[\\/]/).filter(Boolean).pop() || p.cwd);
    out.push({
      paneId: p.id,
      session: p.session,
      agent,
      where,
      status: statuses.get(p.session) ?? "unknown",
      task: tasks.get(p.session) ?? null,
    });
  }
  const rank = (s: Status) => URGENCY.indexOf(s);
  return out.map((a, i) => ({ a, i })).sort((x, y) => rank(x.a.status) - rank(y.a.status) || x.i - y.i).map((x) => x.a);
}
