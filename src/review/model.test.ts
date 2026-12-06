import { describe, expect, it } from "vitest";
import type { LayoutNode, PaneNode } from "../layout/tree";
import type { WorktreeInfo } from "../pty";
import { buildPrompt, ownerFor, sortComments, targetsFor, totals, type Comment, type Target } from "./model";

const pane = (id: number, cwd: string): PaneNode => ({ type: "pane", id, cwd, session: `s${id}` });
const tree = (...p: PaneNode[]): LayoutNode => ({ type: "split", dir: "row", weights: p.map(() => 1), children: p });

const project: Target = { root: "C:\\code\\veal", label: "veal", repo: null, session: null, agent: null };

const wt = (over: Partial<WorktreeInfo>): WorktreeInfo => ({
  path: "C:\\Local\\Veal\\worktrees\\veal-1\\helper",
  repo: "C:\\code\\veal",
  branch: "fix",
  agent: "helper",
  key: "k1",
  dirty: [],
  ahead: 0,
  ...over,
});

const c = (path: string, line: number, text = "x", code = "code"): Comment => ({ id: `${path}${line}`, path, line, code, text });

describe("targetsFor", () => {
  it("lists the project, then its own repo's worktrees", () => {
    const list = targetsFor({ name: "veal", path: "c:/code/veal/" }, [wt({}), wt({ repo: "C:\\other", path: "C:\\x\\y" })]);
    expect(list.map((t) => t.label)).toEqual(["veal", "helper · fix"]);
    expect(list[1]).toMatchObject({ repo: "C:\\code\\veal", session: "k1", agent: "helper" });
  });

  it("is empty with no project", () => {
    expect(targetsFor(null, [wt({})])).toEqual([]);
  });
});

describe("ownerFor", () => {
  const agents = new Map([[2, "claude"], [3, "codex"]]);
  const t = tree(pane(1, "C:\\code\\veal"), pane(2, "C:\\code\\veal"), pane(3, "c:/code/veal"), pane(4, "C:\\elsewhere"));

  it("a worktree goes to the session using it", () => {
    const target = targetsFor({ name: "veal", path: "C:\\code\\veal" }, [wt({})])[1];
    expect(ownerFor(target, t, agents, null)).toEqual({ key: "k1", label: "helper" });
  });

  it("a folder goes to an agent pane there, the focused one first", () => {
    expect(ownerFor(project, t, agents, null)).toEqual({ key: "s2", label: "claude" });
    expect(ownerFor(project, t, agents, 3)).toEqual({ key: "s3", label: "codex" });
    // The focused pane runs no agent: the first that does.
    expect(ownerFor(project, t, agents, 1)).toEqual({ key: "s2", label: "claude" });
  });

  it("no agent in the folder, or no target: nobody", () => {
    expect(ownerFor({ ...project, root: "C:\\elsewhere" }, t, agents, null)).toBeNull();
    expect(ownerFor(project, t, new Map(), null)).toBeNull();
    expect(ownerFor(null, t, agents, null)).toBeNull();
    const kept = targetsFor({ name: "veal", path: "C:\\code\\veal" }, [wt({ key: null })])[1];
    expect(ownerFor(kept, t, agents, null)).toBeNull();
  });
});

describe("buildPrompt", () => {
  it("orders by file then line, with the code indented under path:line", () => {
    const text = buildPrompt([c("src/b.ts", 3, "Second file"), c("src/a.ts", 40, "Later", "  return null;  "), c("src/a.ts", 12, " Rename x ", "const x = 1;")]);
    expect(text).toBe(
      [
        "Review comments on your changes (3):",
        "",
        "src/a.ts:12",
        "    const x = 1;",
        "Rename x",
        "",
        "src/a.ts:40",
        "      return null;",
        "Later",
        "",
        "src/b.ts:3",
        "    code",
        "Second file",
        "",
        "Please address each comment.",
      ].join("\n"),
    );
  });

  it("cuts long lines and names empty ones", () => {
    const text = buildPrompt([c("a", 1, "t", "y".repeat(300)), c("a", 2, "t", "   ")]);
    expect(text).toContain(`    ${"y".repeat(200)}…\n`);
    expect(text).toContain("a:2\n    (empty line)\nt");
  });
});

describe("helpers", () => {
  it("sortComments leaves the input alone", () => {
    const list = [c("b", 1), c("a", 2), c("a", 1)];
    expect(sortComments(list).map((x) => x.id)).toEqual(["a1", "a2", "b1"]);
    expect(list[0].id).toBe("b1");
  });

  it("totals skips binary files", () => {
    expect(
      totals([
        { path: "a", status: "M", added: 3, removed: 1 },
        { path: "b", status: "M", added: null, removed: null },
        { path: "c", status: "?", added: 2, removed: 0 },
      ]),
    ).toEqual({ added: 5, removed: 1 });
  });
});
