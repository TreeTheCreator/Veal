// The Review view's pure parts (plan-23): what can be reviewed, which agent
// gets the comments, and the one prompt they become. Vitest-tested.
import { panes, type LayoutNode } from "../layout/tree";
import { basename, samePath } from "../paths";
import type { WorktreeInfo } from "../pty";
import type { Changed } from "./api";

/** A folder to review: the active project, or an agent's worktree. */
export interface Target {
  root: string;
  label: string;
  /** The main checkout, for a worktree: its base is where it forked. */
  repo: string | null;
  /** The session the daemon says uses the worktree. */
  session: string | null;
  /** The agent the worktree was made for. */
  agent: string | null;
}

/** An inline comment on line `line` (1-based) of the current `path`. */
export interface Comment {
  id: string;
  path: string;
  line: number;
  /** The line's text when the comment was made. */
  code: string;
  text: string;
}

/** The project first, then the worktrees made from its repo. */
export function targetsFor(project: { name: string; path: string } | null, worktrees: WorktreeInfo[]): Target[] {
  if (!project) return [];
  const out: Target[] = [{ root: project.path, label: project.name, repo: null, session: null, agent: null }];
  for (const w of worktrees) {
    if (!samePath(w.repo, project.path)) continue;
    out.push({ root: w.path, label: `${basename(w.path)} · ${w.branch}`, repo: w.repo, session: w.key, agent: w.agent });
  }
  return out;
}

export interface Owner {
  /** Session key to prompt. */
  key: string;
  /** What to call it: the agent's name or kind. */
  label: string;
}

/**
 * The agent the comments go to: the worktree's own session, else a pane in
 * the target's folder with an agent detected, the focused pane first.
 */
export function ownerFor(
  target: Target | null,
  tree: LayoutNode | null,
  agents: Map<number, string>,
  focused: number | null,
): Owner | null {
  if (!target) return null;
  if (target.session) return { key: target.session, label: target.agent ?? "the agent" };
  const here = panes(tree).filter((p) => agents.has(p.id) && samePath(p.cwd, target.root));
  const pane = here.find((p) => p.id === focused) ?? here[0];
  return pane ? { key: pane.session, label: agents.get(pane.id)! } : null;
}

export function sortComments(comments: Comment[]): Comment[] {
  return [...comments].sort((a, b) => (a.path === b.path ? a.line - b.line : a.path < b.path ? -1 : 1));
}

const CODE_MAX = 200;

/** Every comment in one prompt: `path:line`, the code, the comment. */
export function buildPrompt(comments: Comment[]): string {
  const parts = sortComments(comments).map((c) => {
    let code = c.code.replace(/\s+$/, "");
    if (code.length > CODE_MAX) code = `${code.slice(0, CODE_MAX)}…`;
    return `${c.path}:${c.line}\n    ${code.trim() ? code : "(empty line)"}\n${c.text.trim()}`;
  });
  return `Review comments on your changes (${comments.length}):\n\n${parts.join("\n\n")}\n\nPlease address each comment.`;
}

/** Sum of the +/- counts; binary files count as nothing. */
export function totals(files: Changed[]): { added: number; removed: number } {
  return files.reduce((t, f) => ({ added: t.added + (f.added ?? 0), removed: t.removed + (f.removed ?? 0) }), { added: 0, removed: 0 });
}

/** Comments that still point at a changed file; the rest are kept but not shown. */
export function commentsFor(comments: Comment[], path: string): Comment[] {
  return comments.filter((c) => c.path === path);
}
