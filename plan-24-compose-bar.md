# Veal — plan for step 24: The compose bar

Status: approved 2026-12-04, built on branch `compose-bar`. Builds on
step 22 (agent status per pane) and step 23 (the window's `agent_prompt`
call). The look and behaviour were agreed on a clickable mockup (two agents,
resizable panes) before the build.

## Goal

An agent's prompt box is just the last rows of the xterm buffer, so it
scrolls away the moment the user scrolls up to read what the agent did.
After this step each pane can show a real text box pinned under the
terminal: the user scrolls the scrollback freely, reads any point of it,
and types the next prompt at the same time. Enter sends the text to the
pane's program as one paste followed by Enter; Shift+Enter is a new line.

Agent panes show the bar by default; any pane can open or hide it with
Ctrl+Shift+E.

## Decisions

| # | Question | Decision |
|---|---|---|
| 1 | When it shows | A setting "Compose bar" (key `compose_bar`, off by default since 2026-12-06: Claude Code now pins its own prompt box) is the master switch: off, no pane has a bar and Ctrl+Shift+E reaches the terminal as ^E. On: panes with an agent detected (plan-08) show it by default; shell panes are hidden until asked for. A per-pane override (shown / hidden) wins over that default and lasts while the pane lives. The bar never shows while the pane has no session (lost, failed, exited). |
| 2 | Shortcut | **Ctrl+Shift+E** from the terminal or the bar: terminal focused → show the bar if hidden and focus it; bar focused → focus the terminal. Hiding is the bar's × button (sets the override to hidden). Ctrl+Shift+E is otherwise ^E in xterm (end of line), which plain Ctrl+E still sends. New `"compose"` action in `terminalKeyAction`, so xterm drops the key and the pane handles it. |
| 3 | Send path | **Agent pane:** the existing `agent_prompt` bridge call (moved from `review/api.ts` to a shared `agents/api.ts`). The daemon wraps the text in bracketed paste when the child has mode 2004 on, else uses the kind's soft newline or refuses a multi-line prompt (plan-21 §2), then writes CR after `submit_gap`, and marks the agent `working`. **Shell pane:** the window writes to the PTY with `pty_write`: `ESC[200~ text ESC[201~` when `term.modes.bracketedPasteMode`, else the text with line breaks as CR; then `\r` 80 ms later as its own write. It writes straight to the session, not through `term.paste`/`term.input`, so xterm doesn't count it as typing. |
| 4 | Prompt rate limit | The daemon's `PROMPTS_PER_MIN` (10/min) applied to `Caller::User` and was shared by every pane, so a person working in a few panes would hit it. User-role prompts are exempt; agents keep the limit. |
| 5 | Enter / Shift+Enter | Enter sends (Ctrl+Enter too). Shift+Enter inserts a new line. Enter during IME composition does nothing special. Empty or whitespace-only text doesn't send. |
| 6 | While the agent waits for the user | When the pane's status is `waiting for you` (plan-22: a permission prompt or a question), Enter doesn't send. The bar says "Answer the prompt in the terminal first — Ctrl+Shift+E". Pasted text plus CR would otherwise pick a menu option. `working` sends as usual: Claude Code queues the message. |
| 7 | Scroll on send | Sending does **not** move the view: reading scrollback while prompting is the point of the bar. Neither send path is xterm user input, so `scrollOnUserInput` (left at its default, true) doesn't fire; typing in the terminal itself still snaps as today. While the view is scrolled up, the bar shows a **↓** button that calls `term.scrollToBottom()`. Shift+PageUp / Shift+PageDown in the bar scroll the terminal by a page. |
| 8 | Keys when the terminal is focused | Unchanged: Ctrl+C, arrows, Esc, Tab, everything still goes to xterm. The only new key is Ctrl+Shift+E. The bar has no window-level listener. |
| 9 | Keys when the bar is focused | It acts as a normal text box: Ctrl+C/V/X/A, arrows and Home/End edit the text. Esc moves focus to the terminal and keeps the draft; it is **not** sent to the agent (to interrupt, Esc again in the terminal). Ctrl+1–4 still switch views (the window listener sees them). |
| 10 | Focus between bar and terminal | Each pane remembers where its input was last (`"term"` or `"bar"`). Where `focused` used to always call `term.focus()`, it now focuses whichever was last. The bar records `"bar"` on pointer-down, before the pane's `onFocus`, so the first click into another pane's bar isn't taken back by xterm. After a send, focus stays in the bar. Notification clicks (plan-22) land wherever that pane was last. New panes start at `"term"`. |
| 11 | Drafts | Per session key in a small store (`compose/store.ts`): text, override, last focus. They survive hiding the bar, view switches and the Restart remount (`generation`). Kept in memory only: they're gone after an app restart, and dropped when the pane closes. A send that fails keeps the draft and shows the error as a toast; a send that succeeds clears it. |
| 12 | Size | A textarea that grows from 1 line up to a cap (decision 15), then scrolls. Each change of height refits the terminal through the existing ResizeObserver → `createResizeScheduler`, so the PTY is resized once the height settles. |
| 13 | Look | `.pane-compose` sits under `.pane-term` and above any `.pane-footer`. It uses the same strip styling: `border-top: 1px solid var(--line)`, `background: var(--panel)`, mono 12.5px, `var(--text)` on `var(--bg-sunk)` inside the field, rounded 6px like `.close`. The field's focus ring is the pane's accent (`--agent` / `--shell`). Placeholder: "Message claude — Enter to send, Shift+Enter for a new line" (the agent's name, or "shell"). Small Send button (`btn`), **↓** (decision 7) and × (hide). |
| 14 | Narrow panes | Under 420 px wide (a ResizeObserver on the bar), the placeholder shortens to "Message claude" and Send becomes an up-arrow icon, so the field keeps its room. ↓ and × stay. |
| 15 | Short panes | The textarea's cap follows the pane's height: 6 lines, 3 under 380 px, 2 under 260 px, so a short stacked pane doesn't lose its terminal to the bar. |

## What stays where

| Piece | Where |
|---|---|
| Pure helpers: bar key action, shell paste bytes, can-send, visibility, row cap | `src/compose/model.ts` (new) |
| Drafts, overrides, last focus per session key | `src/compose/store.ts` (new) |
| `agent_prompt` wrapper | `src/agents/api.ts` (new; `review/api.ts` re-uses it) |
| The bar | `src/components/ComposeBar.tsx` (new) |
| Wiring: session ref for `pty_write`, focus, scroll state, Ctrl+Shift+E | `TerminalPane.tsx` |
| `"compose"` key action | `src/ui.ts` |
| Setting | `settings/store.ts` (`composeBar`), `AgentSettings.tsx` |
| User role exempt from the prompt limit | `daemon/src/orch.rs` (`agent_prompt`) |
| Styles | appended at the end of `styles.css` |

## Tasks

### Task 1 — Daemon: no prompt limit for the user

1. In `agent_prompt`, check `limits.allow` only for `Caller::Agent`.
2. Test: more than `PROMPTS_PER_MIN` user-role prompts in a row all get
   past the limit.

### Task 2 — Model and store

1. `model.ts`:
   - `composeKeyAction(e)` → `send | newline | blur | pageUp | pageDown | toggle | pass`
   - `shellPasteBytes(text, bracketed)`: strips `ESC[201~` inside the text, CRLF/LF → CR when not bracketed (mirrors `screens::prompt_bytes`)
   - `canSend(text, status)` → `ok | empty | blocked`
   - `barVisible(agent, override, setting, hasSession)`
   - `maxRows(paneHeight)`
2. `store.ts`: `useCompose` with `byKey: Map<string, { draft, override, lastFocus }>`,
   setters, `drop(key)` when the pane goes.
3. `ui.ts`: Ctrl+Shift+E → `"compose"` ahead of the newline rule.

### Task 3 — The bar and the pane

1. `ComposeBar.tsx`: textarea with auto-height, Send / ↓ / ×, the blocked
   hint, narrow mode, disabled while a send is pending.
2. `TerminalPane.tsx`:
   - keep `session` in a ref the bar can use
   - `"compose"` in the key handler toggles focus
   - `term.onScroll` / `onWriteParsed` track "scrolled up" (`buffer.active.viewportY < baseY`) for ↓
   - the focus effect honours `lastFocus`
   - the bar renders under `.pane-term`
3. Send: agent → `agentPrompt(sessionKey, text)`; shell →
   `shellPasteBytes` + delayed `\r` via the session. Clear or toast.
4. Setting row in `AgentSettings.tsx`.
5. README: the compose bar, Ctrl+Shift+E.

## Tests

- `cargo test --workspace`: task 1 plus the existing suite.
- `pnpm test`:
  - `compose/model.test.ts`:
    - every key mapping, including Shift+Enter, Ctrl+Enter, Enter while composing, Esc, Shift+PgUp/PgDn
    - `shellPasteBytes` with and without bracketed paste, CRLF, and an embedded `ESC[201~`
    - `canSend` empty, whitespace and blocked
    - `barVisible` default / override / setting off (hides overrides too) / no session
    - `maxRows` at each height
  - `compose/store.test.ts`: drafts are per key, survive a hide, and are dropped on close.
  - `ui.test.ts`: Ctrl+Shift+E → `compose`; Shift+Enter stays `newline`.
- By hand in `pnpm tauri dev` (not automatable here):
  1. In `claude`, scroll up 200 lines, type a two-line prompt in the bar, press Enter. It arrives as one message with the line break, the view stays put, and ↓ returns to the bottom.
  2. Trigger a permission prompt. Enter in the bar is refused with the hint.
  3. Ctrl+C and Esc in the terminal still interrupt.
  4. Click into an unfocused pane's bar. Focus stays in the bar.
  5. In a pwsh pane, send `echo a`. It runs.
  6. Drag a pane narrow: Send turns into an arrow.

## Known unknowns

- PTY resizes as the textarea grows make Claude Code redraw its screen;
  the resize scheduler debounces them, but a 1→6-line growth is up to five
  redraws. If that flickers, fix the bar at 3 lines and let it scroll.
- Focus reporting (mode 1004): moving focus to the bar tells the agent the
  terminal lost focus. Claude Code only uses it for cosmetic hints, as far
  as is known.
- Shells without bracketed paste (cmd.exe) run a multi-line paste line by
  line, exactly as a Ctrl+V paste does today.
- Agents with no bracketed paste and no soft newline (plan-21 §2) refuse a
  multi-line prompt; the error comes back as a toast and the draft stays.
- Nothing on screen says a shell pane can have a bar; Ctrl+Shift+E is in the
  README. A header button can follow if that proves a problem.

## Rejected

- `pty_write` from the window for agent panes: it would skip the
  daemon's per-kind soft newline, `submit_gap` and the `working` mark
  (plan-23 rejected it for the same reason).
- `term.paste()` for shells: it counts as user input and snaps the view
  to the bottom (`scrollOnUserInput`), defeating decision 7.
- Setting `scrollOnUserInput: false`: typing straight into the terminal
  while scrolled up should still snap, as every terminal does.
- Overlaying the bar on the terminal's last rows: it would hide the agent's
  own status line.
- Forwarding Esc / Ctrl+C from the bar to the agent: the bar is a text
  box; one key (Ctrl+Shift+E or Esc) gets back to the terminal.
- Persisting drafts across restarts, and prompt history on ↑: small, can
  follow if wanted.
