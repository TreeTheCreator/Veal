import { beforeEach, describe, expect, it } from "vitest";
import { badgeText, removalCost, startedToast, useAgents, type AgentInfo } from "./store";

const KEY = "0f8fad5b-d9cb-469f-a165-70867728950e";

const row = (over: Partial<AgentInfo> = {}): AgentInfo => ({
  key: "c1",
  name: "helper",
  kind: "codex",
  state: "working",
  quiet: false,
  mode: "plan",
  parent: "p1",
  parent_ended: null,
  worktree: null,
  ...over,
});

beforeEach(() => {
  useAgents.setState({ byKey: new Map(), parentLabels: new Map() });
});

describe("the badge on a child's pane (plan-21 section 6)", () => {
  it("names the parent and the level", () => {
    expect(badgeText(row(), "claude")).toBe("started by claude · plan");
    expect(badgeText(row({ mode: "accept-edits" }), "lead")).toBe("started by lead · accept edits");
  });

  it("says when the parent has ended, keeping its name", () => {
    expect(badgeText(row({ parent: null, parent_ended: "lead" }), undefined)).toBe("started by lead (ended) · plan");
    expect(badgeText(row({ parent: null, parent_ended: KEY }), "claude")).toBe("started by claude (ended) · plan");
    // A bare session key is no name to show.
    expect(badgeText(row({ parent: null, parent_ended: KEY }), undefined)).toBe("started by an agent (ended) · plan");
  });

  it("is absent on a pane no agent started", () => {
    expect(badgeText(undefined, "x")).toBeNull();
    expect(badgeText(row({ parent: null, parent_ended: null }), "x")).toBeNull();
  });
});

describe("the toast", () => {
  it("names parent, child and kind", () => {
    expect(startedToast(row(), "claude")).toBe("claude started helper (codex)");
    expect(startedToast(row({ name: null, kind: null }), undefined)).toBe("An agent started an agent");
  });
});

describe("the agents store", () => {
  it("keeps the first parent label, and the latest row", () => {
    const s = useAgents.getState();
    s.set(row(), "claude");
    s.set(row({ state: "idle" }), "someone else");
    const now = useAgents.getState();
    expect(now.byKey.get("c1")?.state).toBe("idle");
    expect(now.parentLabels.get("c1")).toBe("claude");
  });

  it("seeds from agent_list and forgets", () => {
    useAgents.getState().seed([row(), row({ key: "c2" })]);
    expect(useAgents.getState().byKey.size).toBe(2);
    useAgents.getState().forget("c1");
    expect([...useAgents.getState().byKey.keys()]).toEqual(["c2"]);
    const map = useAgents.getState().byKey;
    useAgents.getState().forget("nope");
    expect(useAgents.getState().byKey).toBe(map);
  });
});

describe("removing a kept worktree", () => {
  const wt = { path: "C:\\wt", repo: "C:\\r", branch: "try", agent: "h", key: null };
  it("says what is lost and what stays", () => {
    expect(removalCost({ ...wt, dirty: [], ahead: 0 })).toBe("Nothing in it is lost.");
    expect(removalCost({ ...wt, dirty: ["a.txt"], ahead: 0 })).toBe("1 uncommitted file will be lost.");
    expect(removalCost({ ...wt, dirty: ["a", "b"], ahead: 3 })).toBe("2 uncommitted files will be lost; 3 commits stay on branch try.");
  });
});
