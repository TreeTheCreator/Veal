# Veal — plan for step 21: Agents drive the daemon

Status: tasks 1–10 built 2026-11-23 on branch `agent-orchestration`
(merged with `main` at v0.1.3, which has the daemon); task 11 done for
`opencode` only. Not done yet: the live end-to-end runs with real `claude`
and `codex` (6.10), a `codex` fixture (it isn't installed here), the 6-pane
check at the minimum window size (8.7), the `vl --skill` manual check (10.4),
and the other five kinds. Depends on step 20 (`plan-19-daemon.md`) sections 4–7: the protocol,
session keys, the pipe and `core/client.rs`. Step 20 section 4 lists the new
messages and points here.

### Progress notes (2026-11-23)

What changed from the plan while building tasks 1–2, and why:

- **Protocol 2, not "before it is frozen".** v0.1.3 shipped the daemon with
  protocol 1, so decision 10 could not hold. `PROTOCOL` is now 2. An update
  stops the daemon first (plan-19 7.4), so installs stay in step; a stray
  old daemon gets plan-19's mismatch prompt.
- **Roles.** `hello.role` stays a string, read by `protocol::Role::of`:
  `desktop` (the window) and `user` (plan-20 remotes) are the user role,
  `agent` needs a live token, and anything else gets `list` **and
  `shutdown`**, not `list` only, because the installer's `veal-daemon --stop`
  says hello as `installer` and must still stop the daemon. An agent may send
  `list` and the orchestration messages only; anything else gets
  `denied: scope`. Only a user-role client can attach, so only it can type.
- **Denials are replies.** `ReplyBody::Denied { reason }`, an `Ok` reply, so
  `Err(String)` stays free text. Reply bodies for later tasks are fixed now:
  `agent_started`, `agent_list`, `agent_state`, `text`, `timeout`.
- **Level order.** Loose to strict is `bypass`, `accept-edits`, `plan`,
  `default`, as in task 5, so "plan falls back to default" is the stricter
  fallback that section 8 asks for.
- **Token lifetime.** A token is minted only when a shell really starts
  (`PtyRegistry::open_with`), never on an attach. It stops working when the
  process exits, and the session's children are orphaned then too
  (`Orchestra::ended`, ahead of task 4.7). The entry itself stays while the
  pane shows the tombstone, and goes on `kill` or `forget`.
- **`PATH`.** `SpawnOptions::path_front` puts the daemon's own folder in
  front of the pane's fresh `PATH`, so plan-19's "new PATH entries reach new
  panes" still holds. `vl.exe` must be bundled next to `veal-daemon.exe`
  (task 3).
- **The token isn't a security boundary.** The pipe is the user's, so code
  in a pane can still claim `desktop`. Tokens keep a well-behaved agent to
  its own children, which is what this plan needs. Said so in `orchestra.rs`.

Task 3:

- **`vl` is a library module plus a thin bin.** Parsing, the request, the
  printed reply and the exit code live in `daemon/src/vl.rs` (unit tested);
  `daemon/src/bin/vl.rs` does the I/O. No `clap`: it isn't in the lock file,
  and the hand-rolled parser is about 80 lines. `vl agent …` says "not in this
  version yet" until task 4.
- **`.` is this pane.** `vl pane read .` uses `VEAL_SESSION`. A pattern or
  command with options of its own goes after `--`.
- **Text for `pane_wait_output`.** `waiters.rs` strips escapes from the raw
  stream (it always runs, so a waiter never starts mid-sequence). CR goes,
  a CSI move to another row (`H f d E F`) reads as a newline and `CSI C` as a
  space, because ConPTY draws line breaks and runs of spaces that way.
  Patterns are compiled multi-line (`^`/`$` per line) with a 1 MB size limit,
  so a short pattern can't compile into a huge program. Waits are capped at
  a day.
- **`pane_read`.** `screen` returns the visible rows (the bottom `--lines` of
  them); `recent` returns the last `--lines` rows (default 120) of scrollback
  and screen. A read covers at most the scrollback plus 500 rows.
- **`pane_run`** needs "Agents may start agents" (`State::agents_may_start`,
  off; task 4 reads it from the settings file, task 8 adds the toggle). It
  takes one line, and it's refused with `scope` while an agent is detected
  in the target.
- **Names resolve per caller.** An agent's name is looked up among its
  children; for the user role, among all named sessions, and only if exactly
  one has it. A key that isn't live is `not-found`; a live key outside the
  caller's scope is `scope`.
- **A refused token** comes back from `Client::connect_as` as
  `PermissionDenied`; `vl` prints why and exits 3.
- **Bundling.** `build-daemon.mjs --sidecar` copies `vl.exe` too,
  `tauri.bundle.conf.json` lists it in `externalBin`, and `release.mjs` fails
  if the installer doesn't install it. No release bundle has been built
  with it yet.

Tasks 4–11:

- **The setting comes by message, not from a file.** The window sends
  `settings { agents_may_start }` on every connect and on change. Off denies
  `agent_start`, `agent_prompt`, `agent_stop` and `pane_run` (`disabled`) for
  every caller. `worktree_remove` is off for agents only, and reads still
  work.
- **The agent is the pane's program.** `SpawnOptions.shell` is the kind,
  with the flags and `args` as arguments. An argument containing any of
  `"%^&|<>!`, CR or LF is refused, because `claude.cmd` and the like run
  through `cmd.exe`. Detection (`agents::root_and_descendants`) now counts
  the pane's root process, so the badge and `CloseGuard` see these panes.
- **The level comes from three places.** In order: a mode a hook reported,
  then an orchestrated entry's own level, then the parent's command line
  (`agents::agent_process`). A plain shell may ask for any level; an agent may
  ask only for the same level or a stricter one.
- **State.** A 250 ms tick thread in the daemon runs `state::next`: hook beats
  screen beats quiet. After a submit, `idle` is held back until output moves
  plus 500 ms, or for 10 s if nothing moves, so a wait doesn't return on the
  screen from before the prompt. Waits are oneshot channels woken after
  every change. An exited agent answers every wait, and `vl` exits 1 when a
  wait ended in `exited` without asking for it.
- **`agent_state` carries the whole `AgentInfo`** plus the requested split,
  and attach does not carry state. The window seeds from `agent_list` when it
  connects and follows the events after that.
- **Worktrees.** Cleanup cases are `Removed`, `KeptBranch` and `Kept`. The
  kept list is `kept.json` in the worktrees folder, beside the worktrees
  themselves (`%LOCALAPPDATA%\Veal\worktrees`). A child's worktree is tidied
  on `agent_stop` unless `--keep-worktree`, and when its session goes. The
  Files panel's Open button opens a terminal pane there.
- **Hooks.** Claude gets `UserPromptSubmit`, `Stop` and `Notification` hooks
  in `settings.json`, each running `"<vl.exe>" hook <Event>`. The mode comes
  from `permission_mode`. Codex has no per-event hooks, only `notify`, so it
  gets `notify = ['<vl>', 'hook', 'codex'] # added by Veal` (turn complete →
  idle). Remove restores the backup byte for byte if the file hasn't changed
  since install, and otherwise takes out only Veal's entries. `serde_json`'s
  `preserve_order` is on so a user's key order survives. That feature is
  workspace-wide, so `tasks.json` extra fields now keep their file order too.
- **Teaching.** `vl --skill` is `daemon/src/skill.md`. Settings appends the
  one line to `~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md` or the open
  project's file, and only those.
- **Flags check.** `check-agent-flags.mjs` reads the table from the
  `agent_flags` cargo example and reads `--help` from stdout and stderr,
  since opencode prints to stderr. Here it passes for claude and opencode;
  the other kinds aren't installed.
- **opencode.** Rules: `esc interrupt` → working, `ctrl+p commands` → idle.
  No fixture has a permission prompt, so blocked has no rule. The recording
  (opencode 1.17.18) got an "OpenCode 1.18.0 or newer is required to use the
  free tier" reply instead of an answer, so the working stretch is short.
  Worth recording again after an upgrade. Line breaks without bracketed paste
  are still refused.
- **Any CLI is a kind (2026-11-24).** `--kind` takes any program name on
  the pane's PATH (letters, digits, `.`, `_`, `-`) or an absolute path; `vl`
  makes a relative path absolute. The kind is the file name without its
  extension, lower-cased. A kind not among the eight gets no permission flags
  (it runs in its own default mode, reported as `default`). Detection can't
  see it by process, so the daemon labels its pane with the kind until it
  exits. A wait for `idle` on a kind with no screen rules settles once the
  agent is `unknown` and quiet (5 s with no output) after the last prompt,
  since such a kind can never read as idle.
- **Balanced placement, not split-beside (2026-11-24).** Starting three
  children beside one parent left a 3 | 1 grid. Now every new pane, the
  user's or an agent's, goes through `insert`: two columns, the new pane in
  the one with fewer panes, every divider evened out afterwards. A child sits
  just under its parent when the parent's column is one of the emptiest.
  `--split` is still parsed but ignored, and gone from the usage. The
  60-column rule and the per-pane width tracking (`layout/cols.ts`) went
  with it.

## Goal

An agent running in a Veal pane can start other agents in new panes, give them
a task, wait for them to finish or get stuck, and read what they wrote. The
user sees every one of these panes and can take over or kill any of them.

Reference: Herdr does this with a local socket plus a `herdr` CLI that agents
call from their shell (`herdr agent start/prompt/wait/read/list`,
`herdr pane split/run/read/wait-output`), state found from the foreground
process and the bottom of the screen, and `herdr --skill` to teach the agent.
It has no authentication or limits. Veal copies the shape and adds the safety.
Sources: herdr README, flaviocopes.com/herdr (third party; socket format unverified).

## Decisions (2026-11-23)

| # | Question | Decision |
|---|---|---|
| 1 | Which agents | All eight kinds in `agents::AGENTS` (`claude`, `codex`, `aider`, `gemini`, `copilot`, `amp`, `goose`, `opencode`). |
| 2 | Who triggers | Any process in a pane with a token: agents, and the user's own shell or scripts. |
| 3 | Folder | Shared cwd by default; `--worktree <branch>` gives a child its own git worktree (section 9). The skill tells agents to use it when the child will edit files. |
| 4 | Results | Parent reads the child's screen text. No structured report. |
| 5 | Cap | `PANE_CAP` 4 → 6, UI and daemon together. |
| 6 | Depth / default | Depth 1 (children cannot spawn). Feature off by default. |
| 7 | Permissions | Child inherits the parent's permission mode (section 8). |
| 8 | Placement | Split next to the parent. |
| 9 | Lifetime | Child pane stays open after it finishes. Parent may `agent stop` it. Parent dying leaves children running. |
| 10 | Protocol | Messages go into step 20's protocol before it is frozen. |
| 11 | Remote | plan-20 remote clients may orchestrate, with the same scope rules. |
| 12 | Hooks | Screen matching always on; hooks are an optional extra installed with one click in Settings. Never written silently. |
| 13 | Kinds without a screen table | Work, with reduced state (section 3). |
| 14 | Permission flags drift | Table per kind with a stricter-fallback rule (section 8). |
| 17 | CLI name | `vl`, not `veal`: `veal.exe` is the GUI app in the same folder, so `veal` on `PATH` would launch the app. `vl.exe` is a console-subsystem binary so its output reaches the pane. |
| 15 | Worktree cleanup | Automatic when nothing would be lost, otherwise kept and listed (section 9). |
| 16 | Submitting a prompt | Bracketed paste when enabled, then CR after a short gap (section 2). |

## What stays where

| Piece | Where |
|---|---|
| Orchestration messages | `core/protocol.rs`, next to step 20's messages |
| Parent links, tokens, scope, limits | `core/orchestra.rs` (new), owned by the daemon |
| Agent state machine | `core/agents.rs` (extended) + `core/agents/screens.rs` |
| Permission mapping | `core/agents/perms.rs` |
| Worktrees | `core/worktree.rs` (shells out to `git`) |
| `veal` CLI | new bin `vl` (console subsystem) in the `veal-daemon` crate, uses `core/client.rs` |
| Showing spawned panes | app, through step 20's `session_added` |

## 1. Identity in each pane

Every session gets these at spawn, through `spawn_with_env`:

- `VEAL_PIPE` — the pipe name from step 20 section 6.
- `VEAL_SESSION` — the session key (UUID).
- `VEAL_TOKEN` — 32 random bytes, hex, made per session by the daemon.

The CLI sends `hello { role: "agent", token }`. The daemon maps the token to
the calling session, so every request knows who asked. The app and plan-20
remote clients use `role: "user"`. A client with neither gets `list` only.

Tokens die with the session. Child processes inherit them; that is accepted,
since anything in the pane can already type into it.

## 2. Protocol additions

| Message | Notes |
|---|---|
| `agent_start { name, kind, cwd?, worktree?, args?, split?, permission_mode? }` | Spawns a session running the agent and records `parent = caller`. `name` is `[a-z][a-z0-9_-]{0,31}`, unique among the caller's children. Reply: key, the permission flags used, the worktree path if any. |
| `agent_prompt { target, text, submit }` | See "Submitting" below. |
| `agent_wait { target, until: [states], timeout_ms }` | Replies when state is in `until`, or `timeout` with the last state. |
| `pane_read { target, lines, source: screen\|recent }` | Text from the emulator grid, unwrapped, no escapes. |
| `pane_wait_output { target, regex, timeout_ms }` | Matches new output only, from the time of the call. |
| `pane_run { target, command }` | Writes `command` + CR into a plain-shell child. Refused if the target is running an agent (use `agent_prompt`). |
| `agent_list` | Caller's children with state, mode, worktree. User role sees all, with parents. |
| `agent_stop { target }` | Kill the session; worktree handled per section 9. |

`target` is a name (looked up among the caller's children) or a key.
An agent may act only on its own children. The user role may act on any.

Daemon to client: `agent_state { key, state, parent, mode }` alongside `agent`.

**Submitting.** If the child has bracketed paste on (mode 2004, read from the
emulator), the text is wrapped in `ESC[200~ … ESC[201~`; otherwise it is sent
raw with any CR/LF in it turned into the kind's soft newline, or rejected if
the kind has none. Then, if `submit`, a CR is sent 80 ms later as its own
write, so TUIs that treat a fast CR as part of the paste still submit. The gap
is per kind in `screens.rs` and checked by the end-to-end test for each kind.

## 3. Agent state

States: `starting`, `working`, `blocked` (waiting for the user or a
permission), `idle` (prompt shown, ready for input), `exited`, `unknown`.

Sources, best first:
1. **Hooks.** Optional. `vl integration install claude` (and the Codex
   equivalent) adds hooks (`Stop`, `Notification`, `UserPromptSubmit`) that run
   `vl hook <event>`, which tells the daemon with the pane's token. Exact.
   Offered in Settings with a preview of the lines it adds.
2. **Screen.** Match the bottom rows of the step 20 emulator grid against a
   table per agent kind (spinner/"esc to interrupt" → working; permission
   prompt → blocked; empty input box → idle). Kept in `core/agents/screens.rs`
   with recorded fixtures from `scripts/gate`.
3. **Process.** Existing `agents::detect`: agent gone → `exited`.
4. **Quiet fallback.** For a kind with no screen table: no output for 5 s
   after output → `unknown-quiet`, reported as `unknown` with a `quiet` flag.

Screen tables ship in this order: `claude` and `codex` with step 21, then the
other six as fixtures are recorded. A kind without a table still works:
`agent_start`, `prompt`, `read`, `stop` and `pane_wait_output` all work, but
`agent_wait --until idle` only succeeds through hooks. Without hooks it times
out with `state: unknown, quiet: true`, and the skill tells the agent to use
`pane_wait_output` for those kinds. `unknown` never satisfies `idle`.

## 4. The `vl` CLI

```
vl agent start <name> --kind claude [--cwd .] [--worktree <branch>] [--split right|down] [--permission-mode m] [-- args]
vl agent prompt <name> "<task>" [--wait] [--timeout 600000]
vl agent wait <name> --until idle,blocked [--timeout ms]
vl agent read <name> [--lines 120] [--source screen|recent]
vl agent list [--json]
vl agent stop <name> [--keep-worktree]
vl pane read|wait-output|run <target> …
vl worktree list|remove <path>
vl integration install|remove claude|codex
vl --skill
```

Output is JSON with `--json`, short text otherwise. Exit codes: 0 ok, 2
timeout, 3 denied, 4 not found. Runs outside Veal → clear error, exit 1.

Installed next to `veal.exe`; the daemon prepends that folder to `PATH` in
each pane so `vl` resolves without a global install.

## 5. Teaching agents

`vl --skill` prints a short guide: when to delegate, the commands, use
`--worktree` when the child will edit files, wait before reading, use
`pane wait-output` for kinds without full state, don't spawn for small tasks,
stop children when done. The Settings page offers to add one line to the
user's `CLAUDE.md` / `AGENTS.md` ("Inside Veal (`$VEAL_SESSION` set) run
`vl --skill` for orchestration"). Never written without the user's click.

## 6. Limits and safety

- Pipe stays user-only (step 20 section 6). Tokens scope each agent to its
  own children.
- `PANE_CAP` rises to 6 in `tree.ts` and the daemon; `agent_start` at the cap
  returns `denied: cap`.
- Depth 1: a session started by `agent_start` has a token that may read and
  use `pane_*` on itself, but `agent_start` returns `denied: depth`.
- Setting "Agents may start agents": off by default. Off → `agent_start`,
  `agent_prompt`, `pane_run`, `agent_stop` return `denied: disabled`; reads
  still work.
- New panes from an agent get a badge naming the parent and the permission
  mode, and a toast. Close guard counts them.
- Children outlive their parent. When a parent exits, its children keep
  running, the badge reads "started by <name> (ended)", and from then on only
  the user role can prompt or stop them.
- Rate limits per caller: 10 `agent_prompt` and 6 `agent_start` per minute;
  over → `denied: rate`.
- Remote clients (plan-20) hello as the user role over the WebSocket with
  plan-20's own pairing; once in, the same scope and limits apply.

## 7. Placement in the layout

Always a split next to the parent (decision 8): `right` by default, `down` if
a right split would leave either pane under 60 columns. `--split` overrides the direction. The new pane does
not take focus. At the cap the call is refused, never moved to a tab. Uses
step 20's "no pane for a live session → add a pane" path, plus the parent
link. If the parent's pane was closed (parent ended), the user-role
`agent_start` splits the focused pane.

## 8. Inheriting the permission mode

At `agent_start` the daemon reads the parent agent's command line
(`agents::Proc::cmd`) and maps it to a level, then to the child kind's flags:

| Level | Claude | Codex | Others |
|---|---|---|---|
| `bypass` | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` | kind's own flag if listed, else `default` |
| `accept-edits` | `--permission-mode acceptEdits` | `--ask-for-approval on-request` | else `default` |
| `plan` / read-only | `--permission-mode plan` | `--sandbox read-only` | else `default` |
| `default` | none | none | none |

Rules:
- The table lives in `core/agents/perms.rs`, one entry per kind, with the
  flag spellings each kind accepts. A parent flag that is not in the table
  reads as `default`.
- A level the child kind cannot express falls back to the stricter one, never
  the looser.
- A mode changed inside the parent's session (Shift+Tab in Claude) is not on
  the command line; hooks report it when installed, otherwise the launch mode
  is used.
- A plain-shell caller (decision 2) gives `default` unless
  `--permission-mode` is passed. An agent caller may pass
  `--permission-mode` only to go stricter than its own level.
- The reply and the badge show the level and flags used.
- Flag drift: before each release, `release.mjs` runs
  `<kind> --help` for installed kinds and compares with the table
  (`scripts/check-agent-flags.mjs`). A mismatch fails the release script, not
  the app.

## 9. Worktrees

`--worktree <branch>` runs `git worktree add` from the caller's repo:

- Location: `%LOCALAPPDATA%\Veal\worktrees\<repo-name>-<hash>\<agent-name>`,
  outside the repo so nothing needs gitignoring. Branch is created from the
  caller's current `HEAD` if it does not exist.
- Not in a git repo → `denied: no-repo`.
- On `agent stop`, pane close, or the child exiting with its pane closed:
  - Clean tree and the branch has no commits beyond its start → remove the
    worktree and delete the branch.
  - Clean tree with commits → remove the worktree, keep the branch.
  - Uncommitted changes → keep everything.
- Kept worktrees appear in the Files panel under "Agent worktrees" with Open,
  Remove (asks first, shows what would be lost) and in `vl worktree list`.
- `--keep-worktree` on stop skips cleanup.

## Build order

Each task leaves `cargo test --workspace`, clippy and `tsc` green. Tasks 1
and 2 happen during step 20 (they change its protocol and spawn); task 1
before step 20 task 5, task 2 alongside it. Tasks 3 onward need step 20
through its task 5 (the daemon, pipe and client) and are built here. No
release ships the "Agents may start agents" setting until task 8 is in, and
it stays off by default after that.

### Task 1 — Protocol messages (in step 20 section 4, before it is frozen)

1. In step 20's `core/protocol.rs`, add `role: user | agent` and an optional
   `token` to `hello`.
2. Add the client→daemon messages from section 2 as enum variants with serde
   derives: `AgentStart`, `AgentPrompt`, `AgentWait`, `PaneRead`,
   `PaneWaitOutput`, `PaneRun`, `AgentList`, `AgentStop`.
3. Add the daemon→client `AgentState { key, state, parent, mode }` and the
   `AgentStateKind` enum (`starting`, `working`, `blocked`, `idle`, `exited`,
   `unknown`, with a `quiet` flag).
4. Add one `Denied { reason }` reply with reasons `cap`, `depth`, `disabled`,
   `rate`, `scope`, `no-repo`, `not-found`.
5. Add the `Target` type: a name matching `[a-z][a-z0-9_-]{0,31}` or a UUID,
   parsed and validated in one place.
6. Have the daemon answer every new message with `Denied { disabled }` for
   now, so step 20 ships with the wire format fixed and the feature off.
7. Round-trip tests: every message encodes and decodes unchanged; bad names
   and over-long names are rejected.
8. Update `plan-19-daemon.md` section 4 to list the new messages and point
   here.

### Task 2 — Identity in each pane and the cap

1. `core/orchestra.rs`: an `Orchestra` struct holding, per session key, its
   token, `parent: Option<key>`, `name`, `depth`, `kind`, `mode`, worktree.
   One mutex, owned by the daemon next to the session table.
2. Token: 32 bytes from `getrandom`, hex. Map both ways (token→key,
   key→entry). Remove an entry and its token when the session ends.
3. In the daemon's spawn path, add `VEAL_PIPE`, `VEAL_SESSION`, `VEAL_TOKEN`
   to the `env` it passes to `spawn_with_env` (`pty.rs:205`). Keep
   `VEAL_PANE=1` (`pty.rs:229`) as it is.
4. Prepend the folder holding `veal.exe` / `vl.exe` to `PATH` in that same
   env (read `PATH` from the daemon's own environment block, from step 20
   section 2).
5. `hello` handling: `role: agent` with an unknown token → reply `Denied
   { scope }` and close. `role: user` keeps step 20's checks. Neither → list only.
6. `PANE_CAP` 4 → 6 in `src/layout/tree.ts:26` and the daemon's copy. Check
   the topbar count, `Sidebar.tsx:48`/`:69` and `SettingsView.tsx:59`
   still read right with 6. Update step 20's sync test.
7. Tests: token maps to the right session; tokens differ per session; a
   dead session's token is refused; the 7th spawn is refused.

### Task 3 — Reading panes and the `vl` skeleton

1. New bin `vl` in the `veal-daemon` crate, console subsystem. Argument
   parsing with `clap` (check it adds little to the lock file; else hand-roll).
2. `vl` reads `VEAL_PIPE` and `VEAL_TOKEN`; missing → print "vl only works
   inside a Veal pane" and exit 1. Connects with step 20's `core/client.rs`
   and sends `hello { role: agent, token }`.
3. Output helpers: `--json` prints the reply as is; otherwise short text.
   Exit codes 0/2/3/4/1 as in section 4, mapped from `Denied` reasons.
4. `pane_read`: in `core/session.rs`, a function that turns the emulator grid
   into plain text — `screen` (visible rows) or `recent` (last N lines of
   scrollback + screen), joining soft-wrapped lines, trimming trailing spaces.
5. `pane_wait_output`: each session keeps a list of waiters (`regex`,
   deadline, reply channel). The reader appends new text to a per-waiter
   buffer (capped at 64 KB) and tests the regex; first match or deadline
   replies and removes the waiter. Compile the regex once with the `regex`
   crate; reject patterns over 1 KB.
6. `pane_run`: write `command` + CR; refused with `scope` if
   `agents::detect` says an agent is running in the target.
7. Scope check helper in `orchestra.rs`: `can_act(caller, target)` → true for
   the user role, or when `target.parent == caller`. Reading your own pane is
   allowed too. Use it in every handler from here on.
8. `vl pane read|wait-output|run` wired to these.
9. Tests: soft-wrapped line comes back joined; waiter ignores text from before
   the call; timeout gives exit 2; a sibling's pane gives exit 3.

### Task 4 — Starting, prompting and stopping agents

1. `agent_start` handler:
   1. Check the setting (task 8 adds the toggle; until then a daemon flag
      read from the settings file, default off) → `disabled`.
   2. Caller depth ≥ 1 → `depth`. Name taken among caller's children → error.
   3. Rate limit: a per-caller token bucket, 6 starts/min → `rate`.
   4. Cap → `cap`.
   5. Resolve cwd: given cwd, else the caller's cwd. Worktree is task 7 (for
      now `--worktree` returns "not yet").
   6. Build the command line: the kind's exe (`claude`, `codex`, …) + the
      permission flags (task 5; for now none) + `args`.
   7. Spawn through the normal spawn path with a new UUID key, so the app
      gets `session_added` like any other session. Record parent, name,
      depth = caller depth + 1, kind.
   8. Reply with key, flags used.
2. Launching through the user's shell or directly: spawn the agent exe as the
   pane's program (`SpawnOptions.shell`), resolved with the same `on_path`
   check as `check_shell`. When the agent exits the pane shows the step 20
   "process exited" footer and stays open (decision 9).
3. `agent_prompt` handler: scope check; rate limit 10/min; read mode 2004
   from the emulator; write the text bracketed or raw (section 2); if
   `submit`, schedule a CR 80 ms later on a timer thread as a separate
   `write`.
4. Per-kind submit gap and soft-newline table in `core/agents/screens.rs`
   (start with 80 ms and no soft newline for every kind; tuned in task 6/11).
5. `agent_stop`: scope check, then the same kill as step 20's `kill`.
6. `agent_list`: the caller's children with name, key, kind, state, mode,
   worktree; user role gets everything with parents.
7. Orphans: when a session ends, for each child set `parent = None`,
   `parent_ended = Some(name)`. `can_act` then only lets the user role act.
8. Broadcast `agent_state` on start, on state change and when re-parented.
9. `vl agent start|prompt|stop|list` wired up; `vl agent prompt --wait` sends
   `agent_prompt` then `agent_wait --until idle,blocked`.
10. Tests: each denial; name clash; child of a child refused; orphan can't be
    prompted by a former sibling but can by the user; CR arrives as a
    separate write; bracketed vs raw chosen by mode 2004.

### Task 5 — Permission mapping

1. `core/agents/perms.rs`: `enum Level { Bypass, AcceptEdits, Plan, Default }`
   ordered loose→strict.
2. Per kind: the parent flags that read as each level, and the flags to pass
   for each level. Fill in `claude` and `codex` from their `--help`; for the
   other six, look up their flags and add what exists; missing level → none.
3. `level_of(kind, cmd) -> Level`: unknown flags → `Default`.
4. `flags_for(kind, level) -> (Level, Vec<String>)`: if the kind can't express
   the level, step stricter until one it can; return the level actually used.
5. In `agent_start`: caller is an agent → find its agent process (walk the
   caller session's descendants with `agents::agent_of`, as `detect` does)
   and take `level_of`. Caller is a plain shell → `Default`. Explicit
   `permission_mode` → accept only if same or stricter, else `scope`.
6. If hooks are installed (task 9) and have reported a mode change, prefer
   that over the command line.
7. Record the level in `orchestra.rs`; include it in the reply and
   `agent_state`.
8. `scripts/check-agent-flags.mjs`: for each installed kind, run
   `<kind> --help`, check every flag in the table appears; print mismatches.
   Call it from `release.mjs`; fail the release on a mismatch, skip kinds not
   installed with a note.
9. Tests: the full level × kind matrix; unknown flag; looser override refused;
   stricter fallback picks the next level up.

### Task 6 — Agent state for `claude` and `codex`

1. Record fixtures with the `scripts/gate` harness: real `claude` and `codex`
   sessions covering starting, working (with tool use), a permission prompt,
   idle, and exit. Save as stream files under `scripts/gate/fixtures/`, and
   copy the small ones into `core` test data.
2. Hand-label frames: for each fixture, the byte offsets where the state
   changes.
3. `screens.rs`: per kind, rules over the bottom ~8 rows of the grid
   (substring or regex) in priority order: blocked, working, idle.
4. State machine in `agents.rs`, per orchestrated session: inputs are screen
   classification (on each output burst, throttled to 4/s), process
   exit, hook events (task 9), quiet timer. Hook beats screen beats quiet.
5. Quiet fallback for kinds without rules: 5 s with no output after output →
   `unknown` with `quiet: true`.
6. `agent_wait`: waiters like task 3's, keyed on state; reply immediately if
   the state already matches; `unknown` never matches `idle`.
7. Make `attach` include the current state (as step 20 does for `agent`).
8. `vl agent wait` wired up.
9. Tests: every labelled frame in each fixture classifies as labelled; quiet
   flag after 5 s on a kind with no rules; `wait --until idle` on `unknown`
   times out.
10. Repeat the end-to-end test from Tests for `claude` and `codex`.

### Task 7 — Worktrees

1. `core/worktree.rs`, shelling out to `git` with the caller's cwd.
2. `add(repo_cwd, agent_name, branch)`: find the repo root
   (`git rev-parse --show-toplevel`; fail → `no-repo`); folder
   `%LOCALAPPDATA%\Veal\worktrees\<repo-name>-<8-char hash of root>\<agent-name>`;
   `git worktree add <folder> -b <branch>` if the branch is new, else without
   `-b`. Record the start commit.
3. `agent_start` with `worktree` uses the new folder as cwd and records it.
4. `cleanup(entry)`: run on `agent_stop` (unless `keep_worktree`), and when an
   exited child's pane is closed:
   1. `git status --porcelain` non-empty → keep, mark as kept.
   2. Else `git rev-list <start>..<branch>` empty → `git worktree remove`
      then `git branch -d <branch>`.
   3. Else → `git worktree remove`, keep the branch.
5. Kept worktrees: persist a small list (path, repo, branch, agent name) in
   the daemon's data folder so it survives restarts. `vl worktree list` and
   `vl worktree remove <path>` (asks for `--force` if dirty).
6. Add a `worktrees` message (list/remove) for the app.
7. Tests in a temp repo: the three cleanup cases; not a repo → `no-repo`;
   existing branch is reused.

### Task 8 — The app

1. Setting "Agents may start agents" (off) in the settings store and
   `SettingsView.tsx`; the daemon reads it on change. Explain the depth and
   cap limits next to it.
2. Placement: on `session_added` with a parent, find the parent's pane and
   split it — right, or down if a right split leaves either side under 60
   columns, or the requested direction. No focus change. If the parent pane
   is gone, split the focused pane. Use the layout helpers in
   `src/layout/tree.ts`.
3. Badge on child panes in `TerminalPane.tsx`'s header: "started by <name>"
   or "started by <name> (ended)", plus the permission level; clicking it
   focuses the parent.
4. Toast via `Toast.tsx` when an agent starts a child: "<parent> started
   <name> (<kind>)".
5. `CloseGuard.tsx`: count child agents like any other agent.
6. Files panel (`FilesView.tsx`): "Agent worktrees" group with Open and
   Remove; Remove shows what would be lost (uncommitted files, unmerged
   commits) and asks first.
7. Check at 6 panes that the layout and topbar still fit at the minimum
   window size.
8. Tests: placement direction rule; at the cap no pane is added (the daemon
   refused); badge text for parent alive/ended.

### Task 9 — Optional hooks

1. `vl hook <event>`: reads `VEAL_TOKEN`, sends a `hook` message (add it to
   the protocol); does nothing and exits 0 outside Veal, so a hook never
   breaks an agent run elsewhere.
2. Map Claude Code hooks: `UserPromptSubmit` → working, `Stop` → idle,
   `Notification` (permission) → blocked. Read the mode from the hook input
   if it carries one.
3. Find Codex's hook mechanism and config path; map what exists. If it has
   none, Codex stays screen-only.
4. `vl integration install|remove claude|codex`: show the exact lines, edit
   `~/.claude/settings.json` (or Codex's file) preserving everything else,
   and keep a backup. `remove` takes out only Veal's lines.
5. Settings: one button per kind with a preview of the lines, and status
   (installed / not).
6. Tests: install then remove leaves the file byte-identical; existing hooks
   kept; `vl hook` outside Veal exits 0 silently.

### Task 10 — Teaching agents

1. Write the `vl --skill` text (under ~80 lines): when to delegate and when
   not, the commands with one example each, `--worktree` for editing work,
   wait before read, `pane wait-output` for kinds without full state, stop
   children when done, the limits and what each denial means.
2. Embed it in `vl` with `include_str!`.
3. Settings: "Add to CLAUDE.md / AGENTS.md" button: shows the one line, asks
   which file (user-level or the open project's), appends it only on click.
4. Manual check: a fresh `claude` pane told only "use vl to get a second
   opinion from codex" finds `vl --skill` and completes the task.

### Task 11 — The remaining six kinds

For each of `aider`, `gemini`, `copilot`, `amp`, `goose`, `opencode`, one at
a time:

1. Install it and record fixtures as in task 6.
2. Add its screen rules, submit gap and soft newline to `screens.rs`.
3. Confirm its permission flags in `perms.rs`; add to
   `check-agent-flags.mjs`.
4. Labelled-frame test and the end-to-end test.
5. Remove it from Known unknowns.

## Tests

- Scope: a child cannot prompt or stop a sibling or its parent; the user can.
  After a parent ends, only the user can act on its children.
- Cap, depth, disabled setting, rate limit each return the right denial.
- Permission mapping: every parent level × child kind gives the expected flags;
  an unknown flag reads as `default`; a stricter override is accepted, a looser
  one refused.
- State fixtures: recorded streams classify at every frame as expected;
  `unknown` never matches `idle`; quiet fallback sets the flag.
- `pane_wait_output` ignores output from before the call.
- Submitting: bracketed and raw paths; CR arrives as a separate write.
- Worktrees: each of the three cleanup cases; no repo → denied.
- Placement: split direction rule; at the cap refused, not tabbed.
- End to end per kind with a table: a pane runs `vl agent start helper
  --kind <kind>`, prompts it, waits for `idle`, reads the answer.

## Known unknowns

- Screen patterns for `aider`, `gemini`, `copilot`, `amp`, `goose` until
  fixtures are recorded; `opencode`'s blocked screen.
- `codex`'s screen rules are unverified (no fixture yet).
- Exact permission flag spellings per kind and version (checked by the script).
- Herdr's actual socket format (not needed, but worth comparing).

## Rejected

- MCP server per pane instead of a CLI: ties it to agents that support MCP;
  a CLI works for all of them. Could be added later as a thin wrapper.
- No authentication (Herdr's way): anything in any pane could kill or drive
  every other agent.
- Overflow into a new tab at the cap: decision 8 is split only; a refusal is
  clearer to the calling agent than a pane it cannot see.
- Worktrees inside the repo (`.veal/worktrees`): needs gitignore edits and
  confuses tools that walk the tree.
