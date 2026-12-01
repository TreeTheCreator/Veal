# Veal — plan for step 23: Reviewing an agent's changes

Status: built 2026-12-01 on branch `diff-review`. Not checked live in the
app yet (see Known unknowns).

## Goal

The user sees what an agent changed, comments on lines the way a reviewer
does on a pull request, and hands every comment back to that agent in one
prompt. Small fixes need no agent: a file can be discarded, and the whole
change committed, from the same view.

Reference: Orca's diff review (file list with +/- counts, a diff per file,
inline comments sent back to the agent). Veal copies that shape on top of
what it already has: the watcher (plan-07), CodeMirror (plan-04) and the
daemon's `agent_prompt` (plan-21 section 2).

## Decisions (2026-12-01)

| # | Question | Decision |
|---|---|---|
| 1 | Where | A fourth tab, **Review**, after Tasks. Ctrl+4. `TAB_VIEWS` gains `review`, so the shortcut and xterm's key filter follow on their own. |
| 2 | What it reviews | A *target*: the active project's folder, or one of the agent worktrees (plan-21 section 9) made from that project's repo. A select in the toolbar switches. |
| 3 | Base | Project: `HEAD`, so the view shows uncommitted work. Worktree: `git merge-base HEAD <repo HEAD>`, the commit it forked from, so an agent's commits show too. Falls back to `HEAD`; a repo with no commits diffs against the empty tree. No protocol change: the app knows the worktree's `repo` from `worktrees_list`. |
| 4 | Changed files | `git diff --numstat` and `--name-status` against the base (staged and unstaged together, renames off), plus untracked files from `git ls-files --others --exclude-standard` counted as all-added. Binary files show `bin` and no diff. |
| 5 | The diff | `@codemirror/merge`'s `unifiedMergeView`, read-only, the current file as the document and the base as `original`. Unchanged stretches collapse. One column fits next to the file list at the minimum window size; side by side would not. Merge controls off. |
| 6 | Comments | Click a line of the current file (a number or the text) → a box opens under it. Ctrl+Enter or Save keeps the comment, Esc drops it. Comments show as notes under their line, with ×. Removed lines (the widgets) take no comments: the agent edits the current file. Runtime only, per target; not persisted. |
| 7 | Send to agent | One prompt with every comment of the target: `path:line`, the line's code, the comment. Through a new bridge call `agent_prompt` → the daemon's `agent_prompt` (bracketed paste, then CR), as the user role. |
| 8 | Which agent | Worktree: the session the daemon says uses it (`WorktreeInfo.key`). Project: a pane whose cwd is the project root with an agent detected, the focused one first. None → Send is disabled and says why. |
| 9 | The setting | `agent_prompt` is no longer gated by "Agents may start agents" for the user role. That setting is about agents driving agents; the user typing into their own agent's pane through Veal is not that. Agents are still denied `disabled` when it is off. |
| 10 | Discard | Per file, asks first. A file present at the base is restored from it (`git restore --source <base> --staged --worktree`); a file added since goes to the Recycle Bin and out of the index. So "discard" always means "this file shows no change". |
| 11 | Commit | A message box and **Stage all and commit**: `git add -A`, `git commit -m`. Commits in the target (for a worktree, on its branch). Hooks run; their error comes back as a toast. |
| 12 | Refresh | Project target: the watcher's `fs-changed` for that project (a separate listener in the view; `watch.ts` untouched). Worktrees are not watched (they are outside every pinned root), so they poll every 4 s while the view shows. Both refresh on showing the view and after every action. `.git` traffic is filtered by the watcher, so a commit made in a terminal shows at the next file change or switch. |
| 13 | Confinement | Every review command takes the target root, which must be under a pinned project root or under Veal's worktrees folder, and a path relative to it with no `..`, no root, no drive. |

## What stays where

| Piece | Where |
|---|---|
| git calls, parsing, confinement | `src-tauri/src/review.rs` (new), Tauri commands in `lib.rs` |
| Prompting the agent | `bridge.rs::agent_prompt`; daemon gate in `daemon/src/orch.rs` |
| Pure helpers: prompt text, owner lookup, counts | `src/review/model.ts` (new) |
| Invoke wrappers and types | `src/review/api.ts` (new) |
| Comments and the selected target | `src/review/store.ts` (new) |
| The view | `src/components/ReviewView.tsx`, `src/components/DiffViewer.tsx` (new) |
| Styles | appended at the end of `styles.css` |

`App.tsx` gets one import and one `<section>`; `ui.ts` one view name. The
sidebar is untouched, so the parallel agent-states branch merges cleanly.

## The prompt

```
Review comments on your changes (3):

src/app.ts:12
    const x = compute(a, b);
Rename x to something that says what it holds.

src/app.ts:40
    return null;
Throw instead; callers never check for null.

Please address each comment.
```

Each comment's code line is indented four spaces, trimmed of trailing
spaces and cut at 200 characters. Comments are ordered by file, then line.
After a successful send the target's comments are cleared and a toast names
the agent.

## Build order

1. `review.rs`: `status`, `file`, `discard`, `commit`, parsers and `safe_rel`;
   tests on the parsers and in a temp repo (status with modified, added,
   deleted and untracked files; base for a worktree; discard both kinds;
   commit).
2. Commands `review_status`, `review_file`, `review_discard`,
   `review_commit`, `agent_prompt` in `lib.rs`; `bridge.rs::agent_prompt`.
3. Daemon: `agent_prompt` gate for agents only (decision 9), with a test.
4. `@codemirror/merge` (pinned like the other CodeMirror packages).
5. `model.ts` with tests: `buildPrompt`, `ownerFor`, `totals`, `sortComments`.
6. `store.ts`, `api.ts`, `DiffViewer.tsx`, `ReviewView.tsx`, styles.
7. `ui.ts` and `App.tsx`; `ui.test.ts` covers Ctrl+4.
8. README: the Review feature and Ctrl+4.

## Tests

- Parsers: numstat with a binary file and a path with spaces; name-status
  with A/M/D; NUL-separated paths.
- `safe_rel` refuses `..`, absolute paths and drive paths.
- Temp repo: `status` lists modified (+/−), added, deleted and untracked;
  in a worktree with a commit the base is the fork point and the commit's
  file shows; discard restores a modified file and removes an added one;
  commit leaves a clean status.
- Daemon: with the setting off, the user role's `agent_prompt` is not
  refused `disabled`; an agent's still is.
- `buildPrompt` format and order; `ownerFor` picks the worktree's session,
  else the focused agent pane in the folder, else null.
- Ctrl+4 → `review`.

## Known unknowns

- Not run live: the CodeMirror widgets, the click targets and the prompt
  reaching a real `claude` pane need a check in `pnpm tauri dev`.
- Very large diffs: files over 1 MB are not shown; the merge view's diff
  is capped by its own scan limit.
- Kinds without bracketed paste and no soft newline (plan-21 section 2)
  refuse a multi-line prompt; the error comes back as a toast.

## Rejected

- Side-by-side `MergeView`: too narrow beside the file list at the
  minimum width, and two editors to keep in sync for comments.
- Watching worktrees with the plan-07 watcher: its batches are keyed by
  project id, and a fake project for each worktree would leak into the
  Files and Tasks stores. A 4 s `git status` poll while the view shows is
  cheap.
- Typing the prompt with `pty_write` from the window: it would skip the
  daemon's bracketed-paste and submit-gap handling per kind.
- Persisting comments: they are a review in progress, sent within minutes.
