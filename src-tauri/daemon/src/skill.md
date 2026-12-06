# Driving other agents from a Veal pane

You are in a Veal terminal pane ($VEAL_SESSION is set). `vl` lets you start
other coding agents in panes next to yours, give them tasks, wait for them,
read what they wrote, and stop them. The user sees every pane you start.

## When to delegate

- Do: a second opinion from another agent, work that runs in parallel with
  yours (tests in one pane while you write code in another), or a long task
  you can check on later.
- Don't: anything you can do in a minute yourself. Each agent costs the user
  money and a pane (Veal allows 6 in all).
- An agent you start cannot start agents of its own.

## Commands

    vl agent start reviewer --kind codex
    vl agent start fixer --kind claude --worktree fix-login
    vl agent prompt reviewer "Review the diff on this branch for bugs" --wait
    vl agent wait reviewer --until idle,blocked --timeout 600000
    vl agent read reviewer --source recent --lines 200
    vl agent list
    vl agent stop reviewer

Kinds: any agent CLI on PATH (claude, codex, gemini, kimi, ...), or the full
path to one if it isn't on PATH. Arguments for it go after `--`:
`vl agent start k --kind kimi -- --some-flag`. Veal passes permission flags
only to the kinds it knows (claude, codex, aider, gemini, copilot, amp,
goose, opencode); any other starts in its own default mode.
Names: a lowercase letter, then up to 31 of a-z 0-9 _ -.

- `--worktree <branch>` gives the agent its own git worktree on that branch.
  Use it whenever the agent will edit files, so it never edits under you.
  When it is stopped, a worktree with nothing in it is removed; one with
  commits keeps its branch; one with uncommitted changes is kept whole and
  shows in `vl worktree list`.
- The agent gets your permission mode or a stricter one
  (`--permission-mode plan` for read-only review). You cannot loosen it.
  Loose to strict: bypass, accept-edits, default, plan. Only claude and
  codex have a plan (read-only) mode; other kinds are refused it.
- `--wait` on prompt waits for the agent to be idle or blocked; it exits 2
  on timeout. `blocked` means it is asking for permission: tell the user,
  or read its screen to see what it wants.

## Wait before you read

Read after the agent is done, not while it works:

    vl agent prompt helper "..." --wait && vl agent read helper --source recent

Full state (idle, working, blocked) is known for claude, codex and opencode.
For any other kind, waiting for idle ends when the agent has printed nothing
for 5 seconds after your prompt, and reports `unknown (quiet)`. An agent that
thinks silently for longer can look done early, so if the answer looks cut
short, wait for text in its output instead:

    vl pane wait-output helper "\$ $" --timeout 300000

## Plain shells

    vl pane run <target> <command>       type a command into a shell pane
    vl pane read . --lines 50            your own pane, `.` is you

## Clean up

Stop every agent you started when you are done with it. They keep running
after you exit, and only the user can stop them then.

## Exit codes and denials

0 ok, 1 error, 2 timed out, 3 denied, 4 not found.

- denied: "Agents may start agents" is off: the user must turn it on in
  Veal's Settings. Reading panes still works.
- denied: pane limit: stop an agent first.
- denied: too many requests: 6 starts and 10 prompts a minute.
- denied: only this pane and the agents it started: you named another
  pane, or asked for a looser permission mode.
- denied: not inside a git repository: `--worktree` needs one.
