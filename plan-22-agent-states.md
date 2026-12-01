# Veal — plan for step 22: Agent states and notifications

Status: built 2026-12-01 on branch `agent-states`. Depends on step 21
(`plan-21-agent-orchestration.md`): its state machine (`agents/state.rs`),
screen rules (`agents/screens.rs`), hooks (`vl hook`) and the `agent_state`
event. A diff review view is being built in parallel, so App.tsx,
SettingsView.tsx and other shared files change by a line or two at most.

## Goal

Today a pane turns red when an agent is detected, and that is all. After
this step every agent pane, including one where the user typed `claude` in a
shell, shows what the agent is doing:

| Shown | Means | From the daemon's state |
|---|---|---|
| working | busy with a turn | `working` |
| waiting for you | a permission prompt or a question | `blocked` |
| done | idle after doing work, not looked at yet | `idle` after `working`/`blocked` |
| ready | idle, nothing new | `idle` otherwise |
| starting | launched, nothing recognisable yet | `starting` |
| exited / error | the agent's process ended (error: non-zero code) | `exited` |

`unknown` (a kind with no screen rules and no hooks) shows nothing beyond
today's red badge.

The pane header shows it next to the agent's name. The sidebar dot of each
project shows the most urgent state among its agent panes (waiting > done >
working > anything else), so the user sees which project needs them.

When an agent goes from working to waiting or done while its pane isn't the
focused one or the Veal window isn't focused, Windows shows a desktop
notification. Clicking it brings Veal forward and focuses that pane. A
setting turns notifications off.

## Decisions

| # | Question | Decision |
|---|---|---|
| 1 | Where state is worked out | In the daemon, by the same `state::next` and tick as step 21. One source of truth, and it keeps running while the window is closed. |
| 2 | Which sessions get state | Orchestrated agents (as today) **and** any session whose pane has an agent detected by process (`agents::start`). The detected kind picks the screen rules. |
| 3 | `done` vs `ready` | Worked out in the window, not the daemon: `done` is `idle` reached from `working` or `blocked`. It turns into `ready` when the user focuses the pane (window focused). The daemon's states and protocol stay as they are. |
| 4 | Protocol | No new message. `agent_state` is already broadcast with the whole `AgentInfo`; it now also fires for detected agents, whose `kind` is the detected one and `name` is null. `agent_list` for the user role lists them too, so a reload reseeds. `PROTOCOL` stays 2: an old window ignores rows it doesn't place. |
| 5 | Notification API | `tauri-winrt-notification` (the crate the Tauri notification plugin uses on Windows) called directly from a small command in `src-tauri/src/notify.rs`. The plugin's desktop API has no click callback, and a click must focus the pane. Windows only; elsewhere the command does nothing. |
| 6 | When to notify | Only on `working → blocked` and `working → idle` (the window's `done`), and only if the window isn't focused or the pane isn't the focused one. One toast per transition, never on reseed. |
| 7 | Setting | "Desktop notifications when an agent needs you", on by default, key `notify_agents`. Lives in the Agents section (`AgentSettings.tsx`), not as a new section. |
| 8 | OSC 7501 | Not read. Claude Code only sends its program status after the terminal answers the probe `OSC 7501 ; ?`, and the payload format isn't documented (found only in the minified binary). The hooks already give exact state; revisit if the format is published. |
| 9 | Hooks for typed agents | Already work: every pane has `VEAL_TOKEN`, so a `claude` the user typed runs `vl hook …` with its pane's token and the daemon records it on that session. Nothing new needed. |

## What stays where

| Piece | Where |
|---|---|
| Detected kind on a session | `core/orchestra.rs` (`Entry.detected`, `Entry::agent_kind`) |
| Detection → state reset / exit | `daemon/src/orch.rs` (`State::detected`), called from `start_agents` |
| Tick over detected agents | `daemon/src/orch.rs` (`tick` uses `agent_kind`) |
| Status, done/ready, project roll-up, when to notify | `src/agents/status.ts` (new, pure + a small store) |
| Notifications and click → focus | `src/agents/notify.ts` (new), `src-tauri/src/notify.rs` (new) |
| Pane header pill | `TerminalPane.tsx` |
| Sidebar dot | `Sidebar.tsx` |
| Setting | `settings/store.ts` (`notifyAgents`), `AgentSettings.tsx` |

## Tasks

### Task 1 — Daemon: state for detected agents

1. `Entry.detected: Option<String>`, set while process detection sees an
   agent in a session that `agent_start` didn't launch. `agent_kind()` is
   `kind` else `detected`. `info()` reports `kind: agent_kind()`.
2. `State::detected(key, agent)` from the `start_agents` callback:
   - an agent appears: `detected = Some`, state `starting`, hook and
     screen bookkeeping reset, announce.
   - it goes: state `exited`, announce, wake waits, then clear `detected`
     and the hook, so the next agent in that shell starts clean.
   - Ignored for an orchestrated entry (`kind` set); its state already
     follows the pane's program.
3. `tick` and `announce` use `agent_kind()`; `agent_list` for the user role
   includes detected agents.
4. Tests: a detected agent gets announced and its screen classified; its
   exit is announced as `exited` and the entry is reset; an orchestrated
   entry ignores detection.

### Task 2 — Window: status

1. `status.ts`: `Status` type, `nextStatus(prev, state)`, `seen(status)`,
   `projectStatus(list)`, `shouldNotify(prev, next, ctx)`, label text.
2. `useAgentStatus` store (`byKey`), fed from the `agent_state` handler in
   `events.ts` and seeded from `agent_list` (seeding never notifies).
3. Focusing a pane (layout `focused` changes, or the window regains focus)
   turns that pane's `done` into `ready`.
4. Tests: every transition, the roll-up order, the notify rule.

### Task 3 — Window: pane header and sidebar

1. A pill after the agent badge: `working` (pulsing), `waiting for you`
   (amber), `done` (green), `ready`/`starting` (muted), `exited`/`error`.
   Shown while an agent is detected, or after the pane's program exited.
2. Sidebar dot: class by the project's rolled-up status, title says which
   agent and what state.

### Task 4 — Notifications

1. `notify.rs`: `agent_notify(title, body, key)` shows a toast on a
   thread of its own. AUMID: the app's identifier when installed, else
   PowerShell's (as the notification plugin does in dev). On activation:
   unminimize, show, focus the window, emit `agent-notification` with the
   key.
2. `notify.ts`: on a transition that `shouldNotify` accepts, call it with
   "<agent> in <project> is waiting for you" / "… is done". On the event,
   switch to the terminal view and focus the pane holding that session.
3. Setting row with a checkbox.

## Tests

- `cargo test --workspace`: task 1's cases plus the existing suite.
- `pnpm test`: `status.test.ts`.
- By hand (not automatable here): type `claude` in a pane, give it a task,
  switch to another app; a toast appears when it finishes or asks for
  permission; clicking it focuses the pane.

## Known unknowns

- A toast clicked from the Action Center after Veal restarted, or once
  Windows dropped the in-process toast object, may launch Veal instead of
  calling back; the single-instance handler then just brings the window
  forward, without focusing the pane.
- In dev (`pnpm tauri dev`) toasts show under PowerShell's name and icon.
- Codex and the six other kinds: as accurate as their screen rules and
  hooks (plan-21 known unknowns).

## Rejected

- Working out state in the window from xterm's buffer: the daemon already
  has the emulator, the rules and the hooks, and keeps running with the
  window closed.
- A `done` state in the daemon: it's about what the user has seen, which
  only the window knows.
- `tauri-plugin-notification`: no click callback on desktop.
