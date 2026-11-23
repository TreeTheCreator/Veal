import { beforeEach, describe, expect, it, vi } from "vitest";

const listSessions = vi.fn();
vi.mock("../pty", () => ({
  listSessions: () => listSessions(),
  listAgents: vi.fn(async () => []),
  onAgentState: vi.fn(async () => () => {}),
  onSessionAdded: vi.fn(async () => () => {}),
  onSessionRemoved: vi.fn(async () => () => {}),
  setAgentsMayStart: vi.fn(async () => {}),
}));

const { placeSession, labelFor } = await import("./events");
const { useAgents } = await import("./store");
const { useLayout } = await import("../layout/store");
const { setPaneCols } = await import("../layout/cols");
const { useUi } = await import("../ui");
const { PANE_CAP, panes } = await import("../layout/tree");
import type { LayoutNode } from "../layout/tree";

const A = "C:\\Users\\user\\veal";

function shape(node: LayoutNode | null): unknown {
  if (!node) return null;
  if (node.type === "pane") return node.session;
  return [node.dir, ...node.children.map(shape)];
}

const child = (over = {}) => ({
  key: "c1",
  name: "helper",
  kind: "codex",
  state: "starting" as const,
  quiet: false,
  mode: "default" as const,
  parent: "p1",
  parent_ended: null,
  worktree: null,
  ...over,
});

beforeEach(() => {
  useLayout.setState({ tree: null, focused: null, nextId: 1, agents: new Map() });
  useAgents.setState({ byKey: new Map(), splits: new Map(), parentLabels: new Map() });
  useUi.setState({ toast: null });
  listSessions.mockResolvedValue([
    { key: "p1", cwd: A, exited: false, code: null },
    { key: "c1", cwd: "C:\\wt\\helper", exited: false, code: null },
  ]);
});

/** Two panes side by side: p1 (focused) and p2. */
function twoPanes() {
  useLayout.setState({
    tree: {
      type: "split",
      dir: "row",
      weights: [1, 1],
      children: [
        { type: "pane", id: 1, cwd: A, session: "p1" },
        { type: "pane", id: 2, cwd: A, session: "p2" },
      ],
    },
    focused: 2,
    nextId: 3,
  });
}

describe("placing a pane for a session an agent started (plan-21 section 7)", () => {
  it("splits right beside the parent, without taking focus, and says who started it", async () => {
    twoPanes();
    useLayout.getState().setAgent(1, "claude");
    setPaneCols(1, 200);
    useAgents.getState().set(child(), null, "claude");
    await placeSession("c1");
    const s = useLayout.getState();
    expect(shape(s.tree)).toEqual(["row", "p1", "c1", "p2"]);
    expect(s.focused).toBe(2);
    expect(panes(s.tree).find((p) => p.session === "c1")?.cwd).toBe("C:\\wt\\helper");
    expect(useUi.getState().toast).toBe("claude started helper (codex)");
  });

  it("splits down when right would be too narrow, or when asked", async () => {
    twoPanes();
    setPaneCols(1, 90);
    useAgents.getState().set(child(), null);
    await placeSession("c1");
    expect(shape(useLayout.getState().tree)).toEqual(["row", ["col", "p1", "c1"], "p2"]);

    twoPanes();
    setPaneCols(1, 300);
    useAgents.setState({ byKey: new Map(), splits: new Map(), parentLabels: new Map() });
    useAgents.getState().set(child(), "down");
    await placeSession("c1");
    expect(shape(useLayout.getState().tree)).toEqual(["row", ["col", "p1", "c1"], "p2"]);
  });

  it("splits the focused pane when the parent has none", async () => {
    twoPanes();
    setPaneCols(2, 200);
    useAgents.getState().set(child({ parent: null, parent_ended: "lead" }), null);
    await placeSession("c1");
    expect(shape(useLayout.getState().tree)).toEqual(["row", "p1", "p2", "c1"]);
  });

  it("leaves a session the window already shows, or one that exited, alone", async () => {
    twoPanes();
    const before = useLayout.getState().tree;
    await placeSession("p2");
    expect(useLayout.getState().tree).toBe(before);
    listSessions.mockResolvedValue([{ key: "c1", cwd: A, exited: true, code: 1 }]);
    await placeSession("c1");
    expect(useLayout.getState().tree).toBe(before);
  });

  it("adds no pane at the cap, and says so", async () => {
    for (let i = 0; i < PANE_CAP; i++) useLayout.getState().addPane(A);
    useAgents.getState().set(child(), null);
    await placeSession("c1");
    expect(panes(useLayout.getState().tree)).toHaveLength(PANE_CAP);
    expect(useUi.getState().toast).toMatch(/cap/);
  });
});

describe("labels", () => {
  it("prefer the agent's name, then the detected agent, then a shell", () => {
    twoPanes();
    useAgents.getState().set(child({ key: "p2", name: "lead", parent: null }));
    useLayout.getState().setAgent(1, "claude");
    expect(labelFor("p2")).toBe("lead");
    expect(labelFor("p1")).toBe("claude");
    useLayout.getState().setAgent(1, null);
    expect(labelFor("p1")).toBe("a shell");
    expect(labelFor("nowhere")).toBeUndefined();
  });
});

describe("a stopped session", () => {
  it("closeSession removes its pane only", () => {
    twoPanes();
    useLayout.getState().closeSession("p1");
    expect(shape(useLayout.getState().tree)).toBe("p2");
    useLayout.getState().closeSession("nope");
    expect(shape(useLayout.getState().tree)).toBe("p2");
  });
});
