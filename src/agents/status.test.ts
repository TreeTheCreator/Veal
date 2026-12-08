import { beforeEach, describe, expect, it } from "vitest";
import type { Project } from "../db";
import type { LayoutNode, PaneNode } from "../layout/tree";
import {
  nextStatus,
  notificationText,
  pillFor,
  projectStatus,
  projectStatuses,
  seenStatus,
  shouldNotify,
  useAgentStatus,
  type NotifyContext,
} from "./status";

beforeEach(() => {
  useAgentStatus.setState({ byKey: new Map() });
});

describe("status from the daemon's state (plan-22)", () => {
  it("maps the plain states", () => {
    expect(nextStatus(undefined, "working")).toBe("working");
    expect(nextStatus("ready", "blocked")).toBe("waiting");
    expect(nextStatus("working", "starting")).toBe("starting");
    expect(nextStatus("working", "exited")).toBe("exited");
    expect(nextStatus("working", "unknown")).toBe("unknown");
  });

  it("calls idle after a turn done, and idle with nothing new ready", () => {
    expect(nextStatus("working", "idle")).toBe("done");
    expect(nextStatus("waiting", "idle")).toBe("done");
    expect(nextStatus("done", "idle")).toBe("done");
    expect(nextStatus(undefined, "idle")).toBe("ready");
    expect(nextStatus("starting", "idle")).toBe("ready");
    expect(nextStatus("ready", "idle")).toBe("ready");
  });

  it("forgets a finished turn once the pane is looked at", () => {
    expect(seenStatus("done")).toBe("ready");
    expect(seenStatus("waiting")).toBe("waiting");
    expect(seenStatus("working")).toBe("working");
  });
});

describe("the store", () => {
  it("reports each change with the status before it", () => {
    const s = useAgentStatus.getState();
    expect(s.apply("k", "working")).toEqual({ prev: undefined, next: "working" });
    expect(s.apply("k", "idle")).toEqual({ prev: "working", next: "done" });
    s.seen("k");
    expect(useAgentStatus.getState().byKey.get("k")).toBe("ready");
    s.forget("k");
    expect(useAgentStatus.getState().byKey.has("k")).toBe(false);
  });

  it("seeds without inventing a finished turn", () => {
    useAgentStatus.getState().seed([
      { key: "a", state: "idle" },
      { key: "b", state: "blocked" },
    ]);
    const m = useAgentStatus.getState().byKey;
    expect([m.get("a"), m.get("b")]).toEqual(["ready", "waiting"]);
  });
});

describe("the sidebar dot", () => {
  it("shows the most urgent status", () => {
    expect(projectStatus(["working", "done", "ready"])).toBe("done");
    expect(projectStatus(["done", "waiting"])).toBe("waiting");
    expect(projectStatus(["ready", "working"])).toBe("working");
    expect(projectStatus([])).toBeNull();
  });

  it("rolls up the agent panes in each project", () => {
    const pane = (id: number, cwd: string, session: string): PaneNode => ({ type: "pane", id, cwd, session });
    const tree: LayoutNode = {
      type: "split",
      dir: "row",
      weights: [1, 1, 1, 1],
      children: [pane(1, "C:\\a", "s1"), pane(2, "C:\\a", "s2"), pane(3, "C:\\b", "s3"), pane(4, "C:\\a", "s4")],
    };
    const projects = [
      { id: 10, name: "a", path: "C:\\a" },
      { id: 20, name: "b", path: "C:\\b" },
    ] as Project[];
    // Pane 4 is a plain shell: its stale status doesn't count.
    const agents = new Map([
      [1, "claude"],
      [2, "codex"],
      [3, "claude"],
    ]);
    const statuses = new Map([
      ["s1", "working"],
      ["s2", "waiting"],
      ["s4", "done"],
    ] as const);
    const out = projectStatuses(tree, projects, agents, new Map(statuses));
    expect(out.get(10)).toEqual({ status: "waiting", agent: "codex" });
    expect(out.get(20)).toEqual({ status: "unknown", agent: "claude" });
  });
});

describe("when to notify", () => {
  const away: NotifyContext = { enabled: true, windowFocused: false, paneFocused: false };

  it("on a turn ending in a question or an answer", () => {
    expect(shouldNotify("working", "waiting", away)).toBe(true);
    expect(shouldNotify("working", "done", away)).toBe(true);
    expect(shouldNotify("working", "exited", away)).toBe(false);
    expect(shouldNotify("ready", "waiting", away)).toBe(false);
    expect(shouldNotify(undefined, "done", away)).toBe(false);
    expect(shouldNotify("waiting", "done", away)).toBe(false);
  });

  it("only while the user looks elsewhere, and only when on", () => {
    expect(shouldNotify("working", "done", { ...away, windowFocused: true })).toBe(true);
    expect(shouldNotify("working", "done", { ...away, paneFocused: true })).toBe(true);
    expect(shouldNotify("working", "done", { ...away, windowFocused: true, paneFocused: true })).toBe(false);
    expect(shouldNotify("working", "done", { ...away, enabled: false })).toBe(false);
  });

  it("says who and where", () => {
    expect(notificationText("claude", "veal", "waiting").title).toBe("claude is waiting for you");
    expect(notificationText("claude", "veal", "done")).toEqual({ title: "claude is done", body: "In veal: its turn has ended." });
  });
});

describe("the pane header pill", () => {
  it("shows the status while an agent runs", () => {
    expect(pillFor("waiting", "claude", undefined)).toMatchObject({ status: "waiting", label: "waiting for you" });
    expect(pillFor("done", "claude", undefined)?.label).toBe("done");
  });

  it("shows nothing for a shell, an unread state or no state", () => {
    expect(pillFor("done", null, undefined)).toBeNull();
    expect(pillFor("unknown", "aider", undefined)).toBeNull();
    expect(pillFor(undefined, "claude", undefined)).toBeNull();
  });

  it("tells an error exit from a clean one", () => {
    expect(pillFor("exited", null, 0)?.status).toBe("exited");
    expect(pillFor("exited", null, null)?.status).toBe("exited");
    expect(pillFor("working", null, 7)).toMatchObject({ status: "error", title: "Exited with code 7" });
  });
});

describe("runningAgents", () => {
  it("lists agent panes most urgent first, with their project and task", async () => {
    const { runningAgents } = await import("./status");
    const tree = {
      type: "split",
      dir: "row",
      weights: [1, 1, 1],
      children: [
        { type: "pane", id: 1, cwd: "C:/a", session: "s1" },
        { type: "pane", id: 2, cwd: "C:/elsewhere/x", session: "s2" },
        { type: "pane", id: 3, cwd: "C:/c", session: "s3" },
      ],
    } as never;
    const projects = [{ id: 1, name: "A", path: "C:/a" }] as never;
    const agents = new Map([[1, "claude"], [2, "codex"]]);
    const statuses = new Map([["s1", "working" as const], ["s2", "waiting" as const]]);
    const rows = runningAgents(tree, projects, agents, statuses, new Map([["s1", "Fix the sidebar"]]));
    expect(rows.map((r) => [r.agent, r.where, r.status, r.task])).toEqual([
      ["codex", "x", "waiting", null],
      ["claude", "A", "working", "Fix the sidebar"],
    ]);
  });
});
